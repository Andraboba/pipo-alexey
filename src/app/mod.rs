//! Состояние приложения и оболочка окна: шапка с лампами, меню вкладок, баннеры, уведомления,
//! диалог подтверждения, гайд. Вкладки — в `pages`.
//!
//! Всё, что ходит в систему или сеть, выполняется в фоновом потоке (`App::run`), а результат
//! возвращается в поток окна через почтовый ящик (`post`).

mod background;
pub mod pages;

use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::core::autopilot::Autopilot;
use crate::core::jobs::{self, Job, Kind, Output, State};
use crate::core::{api, logfile, settings, split, updater, Res};
use crate::ui::gfx::{Color, Icon, Rect};
use crate::ui::ui::{id, id2, Btn, Id, Ui};

// ---------- почтовый ящик фоновых задач ----------

pub type Done = Box<dyn FnOnce(&mut App) + Send>;

static MAILBOX: Mutex<Vec<Done>> = Mutex::new(Vec::new());
static WAKE: Mutex<Option<fn()>> = Mutex::new(None);

/// Окно задаёт, как разбудить свой поток (PostMessage).
pub fn set_waker(f: fn()) {
    *WAKE.lock().unwrap() = Some(f);
}

pub fn post(f: Done) {
    MAILBOX.lock().unwrap_or_else(|e| e.into_inner()).push(f);
    if let Some(w) = *WAKE.lock().unwrap() {
        w();
    }
}

pub fn take_mail() -> Vec<Done> {
    std::mem::take(&mut *MAILBOX.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Поток с маленьким стеком: память для фоновой работы выделяется только на её время.
pub fn spawn(f: impl FnOnce() + Send + 'static) {
    let _ = std::thread::Builder::new().stack_size(1024 * 1024).spawn(f);
}

// ---------- вкладки ----------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Panel,
    Scan,
    Telegram,
    Services,
    Games,
    Split,
    Diag,
    Evolve,
    Updates,
    Settings,
}

pub const TABS: [(Tab, &str, Icon); 10] = [
    (Tab::Panel, "Пульт", Icon::Panel),
    (Tab::Scan, "Подбор", Icon::Scan),
    (Tab::Telegram, "Прокси Telegram", Icon::Telegram),
    (Tab::Services, "Сервисы", Icon::Services),
    (Tab::Games, "Игры", Icon::Games),
    (Tab::Split, "Сплит", Icon::Split),
    (Tab::Diag, "Диагностика", Icon::Diag),
    (Tab::Evolve, "Эволюция", Icon::Evolve),
    (Tab::Updates, "Обновления", Icon::Updates),
    (Tab::Settings, "Настройки", Icon::Settings),
];

/// Ключ, под которым помнится прокрутка вкладки.
pub fn page_id(t: Tab) -> Id {
    id2(id("page"), tab_label(t))
}

pub fn tab_label(t: Tab) -> &'static str {
    TABS.iter().find(|x| x.0 == t).map(|x| x.1).unwrap_or("")
}

// ---------- уведомления и диалог ----------

pub struct Toast {
    pub text: String,
    pub error: bool,
    pub until: Instant,
}

pub struct Dialog {
    pub title: String,
    pub body: String,
    pub ok: String,
    pub danger: bool,
    pub on_ok: Box<dyn FnOnce(&mut App)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Lamp {
    Zapret,
    Tg,
}

pub struct App {
    pub settings: settings::Settings,
    pub status: Option<api::Status>,
    /// Rc: вкладки берут снимок каждый кадр — копировать тысячи правил незачем
    pub split: Option<std::rc::Rc<split::Snapshot>>,
    pub updates: Option<updater::Updates>,
    /// задача, за которой следим (уведомление по окончании)
    pub job: Option<Job>,
    /// каким был запрет перед задачей: «Подбор», «Эволюция» и обновления меняют его на время
    pub before_job: Option<crate::core::zapret::Status>,
    job_reported: Option<u64>,
    pub restart_needed: bool,
    pub tab: Tab,
    pub toasts: Vec<Toast>,
    pub dialog: Option<Dialog>,
    busy: Vec<&'static str>,
    pub lamp_menu: Option<(Lamp, Rect)>,
    pub pages: pages::Pages,
    /// итог проверки связи: закрытое окно и другие задачи его не стирают
    pub link: pages::link::State,
    /// что сейчас работает: прежний итог виден и после того, как окно закрыли и открыли
    pub lights: pages::lights::State,
    /// закрытые сайты, которые заметил запрет
    pub closed: pages::closed::State,
    pub tour: Option<usize>,
    status_inflight: bool,
    /// запрет поменяли мы: состояние, снятое до этого, уже не про него
    epoch: u64,
    pub autopilot: Autopilot,
    /// события для трея: покажет уведомлением Windows, если окна не видно
    pub notices: Vec<background::Notice>,
    updates_asked: Option<Instant>,
    started: Instant,
    /// на месте программы уже новая версия — перезапуститься
    pub relaunch: bool,
    /// окно открыто: заполняются кеши вкладок
    pub window_open: bool,
    /// нужно перерисовать окно
    pub dirty: bool,
}

/// Действия, которые запускают или останавливают запрет: с «Пульта», из полосы вверху, из меню лампы или трея и
/// кнопки-починки.
const ZAPRET_KEYS: [&str; 5] = ["zapret", "restart", "lamp", "cover-games", "site-fix"];

/// Где смотреть, чем кончилась задача.
fn tab_of(kind: Kind) -> Tab {
    match kind {
        Kind::Scan => Tab::Scan,
        Kind::Evolve => Tab::Evolve,
        Kind::Zapret | Kind::Kinlay0 | Kind::Tg | Kind::Program | Kind::Ipset => Tab::Updates,
        Kind::Asn | Kind::GameCheck | Kind::GameLink => Tab::Games,
        Kind::Recover | Kind::Migrate => Tab::Panel,
    }
}

impl App {
    pub fn new() -> Self {
        let settings = settings::load();
        App {
            autopilot: Autopilot::new(false, settings.places.clone()),
            settings,
            status: None,
            split: None,
            updates: None,
            job: jobs::current(),
            before_job: None,
            job_reported: None,
            restart_needed: false,
            tab: Tab::Panel,
            toasts: Vec::new(),
            dialog: None,
            busy: Vec::new(),
            lamp_menu: None,
            pages: Default::default(),
            link: Default::default(),
            lights: Default::default(),
            closed: Default::default(),
            tour: None,
            status_inflight: false,
            epoch: 0,
            notices: Vec::new(),
            updates_asked: None,
            started: Instant::now(),
            relaunch: false,
            window_open: false,
            dirty: true,
        }
    }

    // ---------- фоновые действия ----------

    pub fn is_busy(&self, key: &str) -> bool {
        self.busy.contains(&key)
    }

    /// Выполнить work в фоне; ошибка — уведомлением, результат — в done в потоке окна.
    pub fn run<T: Send + 'static>(
        &mut self,
        key: &'static str,
        work: impl FnOnce() -> Res<T> + Send + 'static,
        done: impl FnOnce(&mut App, T) + Send + 'static,
    ) {
        if self.is_busy(key) {
            return;
        }
        self.busy.push(key);
        self.dirty = true;
        spawn(move || {
            let res = work();
            post(Box::new(move |app: &mut App| {
                app.busy.retain(|k| *k != key);
                if ZAPRET_KEYS.contains(&key) {
                    app.zapret_changed();
                }
                match res {
                    Ok(v) => done(app, v),
                    Err(e) => app.failed(if key == "tg" { Tab::Telegram } else { Tab::Panel }, e.0),
                }
                app.dirty = true;
            }));
        });
    }

    pub fn toast(&mut self, text: impl Into<String>) {
        self.push_toast(text.into(), false);
    }

    pub fn toast_err(&mut self, text: impl Into<String>) {
        self.failed(Tab::Panel, text.into());
    }

    /// Без окна ошибку было бы не видно: её покажет трей.
    fn failed(&mut self, tab: Tab, text: String) {
        if !self.window_open {
            self.notify(tab, text.clone());
        }
        self.push_toast(text, true);
    }

    /// Запрет запустили или остановили мы.
    fn zapret_changed(&mut self) {
        self.epoch += 1;
        self.autopilot.changed();
    }

    fn push_toast(&mut self, text: String, error: bool) {
        logfile::add(if error { jobs::Level::Error } else { jobs::Level::Info }, &text);
        // длинный текст (например, вывод winws) нужно успеть прочитать
        let read = 60 * text.chars().count() as u64;
        let ms = if error { (7000 + read).min(30_000) } else { read.clamp(3500, 30_000) };
        self.toasts.push(Toast { text, error, until: Instant::now() + Duration::from_millis(ms) });
        if self.toasts.len() > 4 {
            self.toasts.remove(0);
        }
        self.dirty = true;
    }

    pub fn confirm(&mut self, title: impl Into<String>, body: impl Into<String>, ok: impl Into<String>, danger: bool, on_ok: impl FnOnce(&mut App) + 'static) {
        self.dialog = Some(Dialog { title: title.into(), body: body.into(), ok: ok.into(), danger, on_ok: Box::new(on_ok) });
        self.dirty = true;
    }

    // ---------- данные ----------

    /// Обновить состояние запрета и прокси (в фоне; второй запрос, пока идёт первый, не шлём).
    pub fn refresh_status(&mut self) {
        if self.status_inflight {
            return;
        }
        self.status_inflight = true;
        let epoch = self.epoch;
        spawn(move || {
            let s = api::status();
            post(Box::new(move |app: &mut App| {
                app.status_inflight = false;
                if app.epoch != epoch {
                    return app.refresh_status(); // пока смотрели, запрет запустили или остановили
                }
                let running = s.zapret.service.as_deref() == Some("running") || s.zapret.winws_running;
                if !running {
                    app.restart_needed = false;
                }
                if app.status.as_ref().is_none_or(|old| !same_status(old, &s)) {
                    app.dirty = true;
                }
                let was_vpn = app.status.as_ref().map(|old| old.scene.vpn);
                app.status = Some(s);
                app.on_status(was_vpn);
            }));
        });
    }

    pub fn load_split(&mut self) {
        self.run("split-load", api::split_get, |app, s| app.split = Some(std::rc::Rc::new(s)));
    }

    pub fn check_updates(&mut self, force: bool) {
        self.updates_asked = Some(Instant::now());
        self.run("updates", move || Ok(api::updates(force)), |app, u| app.on_updates(u));
    }

    /// Ответ изменений сплита: снимок и флаг «нужен перезапуск».
    pub fn apply_split(&mut self, (snap, restart): (split::Snapshot, bool)) {
        self.split = Some(std::rc::Rc::new(snap));
        if restart {
            self.restart_needed = true;
        }
    }

    pub fn set_zapret(&mut self, z: crate::core::zapret::Status) {
        if let Some(s) = &mut self.status {
            s.zapret = z;
        }
        self.dirty = true;
    }

    pub fn set_tg(&mut self, t: crate::core::tgproxy::Status) {
        if let Some(s) = &mut self.status {
            s.tg = t;
        }
        self.dirty = true;
    }

    pub fn watch(&mut self, job: Job) {
        self.before_job = self.status.as_ref().map(|s| s.zapret.clone());
        self.job = Some(job);
        self.on_job_event(); // задача могла кончиться раньше, чем мы начали следить
    }

    /// Идёт ли фоновая задача — изменения всё равно отклонятся, кнопки гасим заранее. Пока кнопка-починка
    /// перезапускает запрет, тоже: правка в эти секунды не дошла бы до него, а просьба перезапустить стёрлась бы.
    pub fn job_running(&self) -> bool {
        self.is_busy("cover-games") || self.is_busy("site-fix") || self.job.as_ref().is_some_and(|j| j.state() == State::Running)
    }

    /// Запрет сейчас запускают или останавливают.
    pub fn zapret_busy(&self) -> bool {
        ZAPRET_KEYS.iter().any(|key| self.is_busy(key))
    }

    /// Задача изменилась (журнал, прогресс или конец).
    pub fn on_job_event(&mut self) {
        self.dirty = true;
        if self.job.is_none() {
            self.job = jobs::current();
        }
        let Some(job) = self.job.clone() else { return };
        let state = job.state();
        if state == State::Running || self.job_reported == Some(job.id()) {
            return;
        }
        self.job_reported = Some(job.id());
        self.zapret_changed();
        let kind = job.kind();
        let error = job.lock().log.iter().rev().find(|l| l.level == jobs::Level::Error).map(|l| l.text.clone());
        // итог проверки связи и так перед глазами
        let seen = kind == Kind::GameLink && (job.cancelled() || self.window_open && self.tab == Tab::Games);
        if state == State::Done {
            self.relaunch |= kind == Kind::Program;
            match error {
                // дело сделано, но не всё вернулось на место: например, не запустился запрет
                Some(e) => self.announce(tab_of(kind), format!("{}. {e}", Self::outcome(&job)), true),
                None if seen => {}
                // остановил сам — уведомлять не о чем
                None if job.cancelled() => self.toast(Self::outcome(&job)),
                None => self.announce(tab_of(kind), Self::outcome(&job), false),
            }
            if matches!(job.lock().result, Some(Output::Update(_)) | Some(Output::Count(_))) {
                self.check_updates(true);
            }
        } else {
            self.announce(tab_of(kind), format!("{}: {}", kind.title(), error.unwrap_or_else(|| "ошибка — подробности в журнале".into())), true);
        }
        if self.window_open {
            self.load_split();
        }
        self.refresh_status();
        pages::on_job_finished(self, &job);
    }

    /// Окно открылось: загрузить то, что показывают вкладки.
    pub fn on_open(&mut self) {
        self.window_open = true;
        self.settings = settings::load();
        self.lights.ask();
        self.refresh_status();
        self.load_split();
        if self.updates.is_none() {
            self.check_updates(false);
        }
        if !self.settings.ui_tour_done && self.tour.is_none() {
            self.tour = Some(0);
        }
        pages::on_tab(self);
    }

    /// Окно закрыто: отпустить всё, что нужно только ему. Статус и уведомление об обновлениях остаются для трея.
    pub fn on_close(&mut self) {
        self.window_open = false;
        self.split = None;
        self.pages = Default::default();
        self.toasts.clear();
        self.dialog = None;
        self.lamp_menu = None;
        self.tour = None;
    }

    pub fn go(&mut self, t: Tab) {
        if self.tab != t {
            self.tab = t;
            self.lamp_menu = None;
            pages::on_tab(self);
        }
        self.dirty = true;
    }

    pub fn has_update(&self) -> bool {
        self.updates.as_ref().is_some_and(|u| u.zapret.newer || !u.news().is_empty())
    }

    pub fn save_ui(&mut self, f: impl FnOnce(&mut settings::Settings) + Send + 'static) {
        spawn(move || {
            let r = settings::update(f);
            post(Box::new(move |app: &mut App| match r {
                Ok(s) => {
                    app.settings = s;
                    app.dirty = true;
                }
                Err(e) => app.toast_err(e.0),
            }));
        });
    }
}

fn same_status(a: &api::Status, b: &api::Status) -> bool {
    a.admin == b.admin && a.zapret == b.zapret && a.tg == b.tg && a.scene == b.scene && a.vpn == b.vpn && a.network == b.network
}

// ---------- человеческое состояние ----------

pub struct View {
    pub label: String,
    pub lamp: &'static str,
    pub sub: String,
    pub on: bool,
}

pub fn zapret_view(z: &crate::core::zapret::Status) -> View {
    let on = z.service.as_deref() == Some("running") || z.winws_running;
    if !z.exists {
        if z.packs.iter().any(|p| p.legacy) {
            return View { label: "Нужно обновление".into(), lamp: "amber", sub: "В папке ещё zapret 1. Flowseal перешёл на zapret2, обновите его во вкладке «Обновления»".into(), on };
        }
        return View { label: "Не найден".into(), lamp: "red", sub: "Нет ни одного набора стратегий с bin\\winws2.exe. Проверьте «Настройки» или установите во вкладке «Обновления»".into(), on };
    }
    match z.service.as_deref() {
        None if z.winws_running => View { label: "Работает (.bat)".into(), lamp: "green", sub: "winws запущен из .bat-файла, не как служба".into(), on },
        None => View { label: "Служба не установлена".into(), lamp: "", sub: "Выберите стратегию и нажмите «Установить службу»".into(), on },
        Some(st) => {
            let (label, lamp) = match st {
                "running" => ("Работает", "green"),
                "stopped" => ("Остановлен", ""),
                "start_pending" => ("Запускается…", "amber"),
                "stop_pending" => ("Останавливается…", "amber"),
                "paused" => ("Пауза", "amber"),
                other => (other, ""),
            };
            View { label: label.into(), lamp, sub: format!("Стратегия: {}", z.strategy.as_deref().unwrap_or("—")), on }
        }
    }
}

pub fn tg_view(tg: &crate::core::tgproxy::Status) -> View {
    if !tg.installed {
        return View { label: "Не установлен".into(), lamp: "", sub: "Можно установить во вкладке «Обновления»".into(), on: false };
    }
    if tg.running && tg.listening {
        let sub = if tg.phone.on { format!("Слушает и домашнюю сеть, порт {}", tg.port) } else { format!("Слушает {}:{}", tg.host, tg.port) };
        return View { label: "Работает".into(), lamp: "green", sub, on: true };
    }
    if tg.running {
        return View { label: "Запускается…".into(), lamp: "amber", sub: format!("Порт {} пока не отвечает", tg.port), on: true };
    }
    View { label: "Остановлен".into(), lamp: "", sub: "Telegram с этим прокси подключаться не будет".into(), on: false }
}

// ---------- кадр ----------

pub const TOPBAR: f32 = 56.0;

/// Нарисовать всё окно. Возвращает true, если нужен таймер (уведомления исчезают сами).
pub fn draw(app: &mut App, ui: &mut Ui) {
    app.toasts.retain(|t| t.until > Instant::now());
    let modal = app.dialog.is_some() || app.tour.is_some();
    if modal || app.lamp_menu.is_some() {
        ui.blocked = true;
    }
    let th = ui.th;
    let (w, h) = (ui.width, ui.height);
    let top = ui.px(TOPBAR);

    // шапка и баннеры
    let banners_h = banners_height(app, ui, w);
    let header_h = top + banners_h;

    // меню слева
    let collapsed = app.settings.ui_nav_collapsed;
    let nav_w = ui.px(if collapsed { 64.0 } else { 240.0 });
    // внизу длинных вкладок закреплена полоса с главной кнопкой
    let foot_h = if app.status.is_some() { pages::footer_h(app, ui) } else { 0 };
    let content = Rect::new(nav_w, header_h, w - nav_w, h - header_h - foot_h);

    // страница — первой, чтобы шапка и меню рисовались поверх прокрученного содержимого
    ui.push_clip(content);
    let pad_x = ui.px(32.0);
    let max_w = ui.px(1280.0);
    let cw = (content.w - 2 * pad_x).min(max_w);
    let cx = content.x + (content.w - cw) / 2;
    let sid = page_id(app.tab);
    let off = *ui.st.scroll.get(&sid).unwrap_or(&0);
    let y0 = content.y + ui.px(24.0) - off;
    let end = if app.status.is_some() {
        pages::draw(app, ui, cx, y0, cw)
    } else {
        let f = ui.font(14.0, false);
        ui.text_center(Rect::new(cx, y0, cw, ui.px(60.0)), f, th.faint, "Загрузка…");
        y0 + ui.px(60.0)
    };
    let content_h = end + off - content.y + ui.px(96.0);
    ui.pop_clip();
    ui.scrollbar(sid, content, content_h);
    if foot_h > 0 {
        let r = Rect::new(content.x, content.b(), content.w, foot_h);
        ui.rect(r, th.panel);
        ui.hline(r.x, r.y, r.w, th.line2);
        ui.under = th.panel;
        pages::footer(app, ui, cx, r.y + (r.h - ui.btn_h(false)) / 2, cw);
        ui.under = th.bg;
    }

    // меню вкладок
    nav(app, ui, Rect::new(0, header_h, nav_w, h - header_h), collapsed);
    // шапка
    topbar(app, ui, Rect::new(0, 0, w, top));
    banners(app, ui, Rect::new(0, top, w, banners_h));

    if let Some((kind, anchor)) = app.lamp_menu {
        ui.blocked = modal;
        lamp_menu(app, ui, kind, anchor);
    }
    if app.dialog.is_some() {
        ui.blocked = false;
        dialog(app, ui);
    } else if app.tour.is_some() {
        ui.blocked = false;
        tour(app, ui, nav_w, header_h);
    }
    ui.blocked = false;
    toasts(app, ui, foot_h);
    if !app.toasts.is_empty() {
        let next = app.toasts.iter().map(|t| t.until).min().unwrap();
        let ms = next.saturating_duration_since(Instant::now()).as_millis() as u32 + 20;
        ui.st.wake_ms = Some(ui.st.wake_ms.map_or(ms, |w| w.min(ms)));
    }
}

fn topbar(app: &mut App, ui: &mut Ui, r: Rect) {
    let th = ui.th;
    ui.rect(r, th.sunk);
    ui.hline(r.x, r.b() - ui.px(1.0).max(1), r.w, th.line);
    ui.under = th.sunk;
    let pad = ui.px(24.0);
    let isz = ui.px(28.0);
    ui.app_icon(r.x + pad, r.y + (r.h - isz) / 2, isz);
    let f = ui.font(16.0, true);
    let ty = r.y + (r.h - ui.lh(f)) / 2;
    let x = r.x + pad + isz + ui.px(12.0);
    let wa = ui.text(x, ty, f, th.text, "Пипо");
    ui.text(x + wa + ui.px(6.0), ty, f, th.faint, "Алексей");

    let mut rx = r.r() - pad;
    if let Some(s) = app.status.clone() {
        let lamps = [(Lamp::Tg, "Прокси TG", tg_view(&s.tg)), (Lamp::Zapret, "Запрет", zapret_view(&s.zapret))];
        let fl = ui.font(13.0, false);
        let fb = ui.font(13.0, true);
        for (kind, label, view) in lamps {
            let state = if view.on { "вкл" } else { "выкл" };
            let w = ui.px(12.0) * 2 + ui.px(8.0) + ui.px(8.0) + ui.tw(fl, label) + ui.px(8.0) + ui.tw(fb, state);
            let br = Rect::new(rx - w, r.y + (r.h - ui.px(32.0)) / 2, w, ui.px(32.0));
            rx = br.x - ui.px(8.0);
            let key = id2(id("lamp"), label);
            let open = app.lamp_menu.is_some_and(|m| m.0 == kind);
            if ui.click(key, br) {
                app.lamp_menu = None;
                app.go(if kind == Lamp::Zapret { Tab::Panel } else { Tab::Telegram });
            }
            if ui.right_click(br) && !open {
                app.lamp_menu = if open { None } else { Some((kind, br)) };
                app.dirty = true;
            }
            let hot = ui.hover(br) || open;
            ui.rrect(br, 8.0, if hot { th.raised } else { Color(0) }, Some(if open { th.line2 } else { th.line }));
            ui.under = if hot { th.raised } else { th.sunk };
            let cy = br.y + br.h / 2;
            ui.lamp(br.x + ui.px(16.0), cy, view.lamp, true);
            let tx = br.x + ui.px(28.0);
            let ly = br.y + (br.h - ui.lh(fl)) / 2;
            let lw = ui.text(tx, ly, fl, th.muted, label);
            ui.text(tx + lw + ui.px(8.0), ly, fb, th.text, state);
            ui.tooltip(key, br, "Клик открывает вкладку, правая кнопка: запустить или остановить");
            ui.under = th.sunk;
        }
    }
    if app.has_update() {
        let f = ui.font(13.0, false);
        let label = "Есть обновление";
        let w = ui.tw(f, label) + ui.px(38.0);
        let br = Rect::new(rx - w, r.y + (r.h - ui.px(32.0)) / 2, w, ui.px(32.0));
        if ui.click(id("update-pill"), br) {
            app.go(Tab::Updates);
        }
        ui.rrect(br, 8.0, th.raised, Some(th.line2));
        ui.under = th.raised;
        ui.circle(br.x + ui.px(15.0), br.y + br.h / 2, ui.px(3.0), th.text);
        ui.text(br.x + ui.px(26.0), br.y + (br.h - ui.lh(f)) / 2, f, th.text, label);
    }
    ui.under = th.bg;
}

struct Banner {
    text: &'static str,
    /// с кнопкой «Перезапустить запрет» (иначе — предупреждение красным)
    action: bool,
}

fn banner_list(app: &App) -> Vec<Banner> {
    let mut out = Vec::new();
    if let Some(s) = &app.status {
        if !s.admin {
            out.push(Banner { text: "Пипо Алексей запущен без прав администратора: можно смотреть, но не управлять запретом. Запустите его заново и разрешите запрос прав администратора", action: false });
        }
    }
    if app.restart_needed {
        out.push(Banner { text: "Списки обновлены, а запрет работает со старыми. Перезапустите его, чтобы применить новые", action: true });
    }
    out
}

fn banners_height(app: &App, ui: &Ui, w: i32) -> i32 {
    let f = ui.font(13.0, false);
    banner_list(app)
        .iter()
        .map(|b| {
            let tw = w - ui.px(48.0) - if b.action { ui.px(260.0) } else { 0 };
            ui.para_h(tw, f, b.text).max(ui.px(28.0)) + ui.px(24.0)
        })
        .sum()
}

fn banners(app: &mut App, ui: &mut Ui, r: Rect) {
    let th = ui.th;
    let f = ui.font(13.0, false);
    let mut y = r.y;
    for b in banner_list(app) {
        let tw = r.w - ui.px(48.0) - if b.action { ui.px(260.0) } else { 0 };
        let h = ui.para_h(tw, f, b.text).max(ui.px(28.0)) + ui.px(24.0);
        // янтарный занят маршрутом «через запрет», поэтому напоминание — нейтральное
        let bg = if b.action { th.raised } else { th.red_soft };
        ui.rect(Rect::new(r.x, y, r.w, h), th.bg);
        ui.rect(Rect::new(r.x, y, r.w, h), bg);
        ui.hline(r.x, y + h - ui.px(1.0).max(1), r.w, th.line);
        ui.under = bg.over(th.bg);
        let th_ = ui.para_h(tw, f, b.text);
        ui.para(r.x + ui.px(24.0), y + (h - th_) / 2, tw, f, th.text, b.text);
        if b.action {
            let by = y + (h - ui.btn_h(true)) / 2;
            let bx = r.r() - ui.px(24.0) - ui.btn_w("Позже", true) - ui.px(8.0) - ui.btn_w("Перезапустить запрет", true);
            let busy = app.is_busy("restart");
            let (rr, go) = ui.button(id("banner-restart"), bx, by, if busy { "Перезапуск…" } else { "Перезапустить запрет" }, Btn::Solid, !busy, true);
            if go {
                app.run("restart", || api::zapret_action(api::ZAction::Restart), |app, z| {
                    app.set_zapret(z);
                    app.restart_needed = false;
                    app.toast("Запрет перезапущен");
                });
            }
            if ui.button(id("banner-later"), rr.r() + ui.px(8.0), by, "Позже", Btn::Ghost, true, true).1 {
                app.restart_needed = false;
            }
        }
        y += h;
    }
    ui.under = th.bg;
}

fn nav(app: &mut App, ui: &mut Ui, r: Rect, collapsed: bool) {
    let th = ui.th;
    ui.rect(r, th.sunk);
    ui.rect(Rect::new(r.r() - ui.px(1.0).max(1), r.y, ui.px(1.0).max(1), r.h), th.line);
    ui.under = th.sunk;
    let pad = ui.px(if collapsed { 10.0 } else { 12.0 });
    let ih = ui.px(36.0);
    let mut y = r.y + ui.px(16.0);
    let f = ui.font(14.0, false);
    let has_update = app.has_update();
    let tour_tab = app.tour.and_then(pages::tour_tab);
    for (t, label, glyph) in TABS {
        let ir = Rect::new(r.x + pad, y, r.w - 2 * pad, ih);
        let key = id2(id("nav"), label);
        if ui.click(key, ir) {
            app.go(t);
        }
        let active = app.tab == t;
        let hot = ui.hover(ir);
        // в светлой теме raised и sunk совпадают: выбранный пункт там белый с рамкой
        let on_bg = if th.dark { th.raised } else { th.panel };
        if active {
            ui.rrect(ir, 8.0, on_bg, Some(if th.dark { th.line } else { th.line2 }));
        } else if hot {
            ui.rrect(ir, 8.0, th.panel, None);
        }
        if tour_tab == Some(t) {
            ui.rrect(ir.inset(-ui.px(3.0)), 10.0, Color(0), Some(th.text));
        }
        ui.under = if active { on_bg } else if hot { th.panel } else { th.sunk };
        let gc = if active || hot { th.text } else { th.muted };
        let gx = if collapsed { ir.x + (ir.w - ui.px(20.0)) / 2 } else { ir.x + ui.px(10.0) };
        ui.icon(gx, ir.y + (ih - ui.px(20.0)) / 2, 20.0, gc, glyph);
        if !collapsed {
            ui.text_fit(ir.x + ui.px(38.0), ir.y + (ih - ui.lh(f)) / 2, ir.w - ui.px(50.0), f, if active || hot { th.text } else { th.muted }, label);
        } else {
            ui.tooltip(key, ir, label);
        }
        if (t == Tab::Updates && has_update) || (t == Tab::Split && app.closed.waiting()) {
            let (dx, dy) = if collapsed { (ir.r() - ui.px(10.0), ir.y + ui.px(9.0)) } else { (ir.r() - ui.px(14.0), ir.y + ih / 2) };
            ui.circle(dx, dy, ui.px(3.0), th.text);
        }
        y += ih + ui.px(2.0);
    }
    // свернуть/развернуть — внизу
    let tr = Rect::new(r.x + pad, r.b() - ui.px(16.0) - ih, r.w - 2 * pad, ih);
    let label = if collapsed { "Развернуть меню" } else { "Свернуть" };
    let key = id("nav-toggle");
    if ui.click(key, tr) {
        let v = !collapsed;
        app.settings.ui_nav_collapsed = v;
        app.save_ui(move |s| s.ui_nav_collapsed = v);
    }
    let hot = ui.hover(tr);
    if hot {
        ui.rrect(tr, 8.0, th.panel, None);
    }
    ui.under = if hot { th.panel } else { th.sunk };
    let gx = if collapsed { tr.x + (tr.w - ui.px(20.0)) / 2 } else { tr.x + ui.px(10.0) };
    ui.icon(gx, tr.y + (ih - ui.px(20.0)) / 2, 20.0, if hot { th.text } else { th.muted }, if collapsed { Icon::NavExpand } else { Icon::NavCollapse });
    if !collapsed {
        ui.text(tr.x + ui.px(38.0), tr.y + (ih - ui.lh(f)) / 2, f, if hot { th.text } else { th.muted }, label);
    } else {
        ui.tooltip(key, tr, label);
    }
    ui.under = th.bg;
}

fn lamp_menu(app: &mut App, ui: &mut Ui, kind: Lamp, anchor: Rect) {
    let Some(s) = app.status.clone() else { return };
    let th = ui.th;
    let w = ui.px(260.0);
    let x = (anchor.r() - w).max(ui.px(8.0));
    let y = anchor.b() + ui.px(6.0);
    let f = ui.font(13.0, false);
    let fb = ui.font(13.0, true);
    let row = ui.px(32.0);
    struct It {
        label: &'static str,
        enabled: bool,
        act: u8,
    }
    let (title, view, items, hint): (&str, View, Vec<It>, Option<&str>) = match kind {
        Lamp::Zapret => {
            let z = &s.zapret;
            let installed = z.service.is_some();
            let running = z.service.as_deref() == Some("running");
            (
                "Запрет",
                zapret_view(z),
                vec![
                    It { label: "Запустить", enabled: installed && !running, act: 1 },
                    It { label: "Остановить", enabled: running || z.winws_running, act: 2 },
                    It { label: "Перезапустить", enabled: running, act: 3 },
                ],
                (!installed).then_some("Служба не установлена. Выберите стратегию на «Пульте»"),
            )
        }
        Lamp::Tg => {
            let t = &s.tg;
            (
                "Прокси Telegram",
                tg_view(t),
                vec![It { label: "Запустить", enabled: t.installed && !t.running, act: 4 }, It { label: "Остановить", enabled: t.running, act: 5 }],
                (!t.installed).then_some("Прокси не установлен. Его можно поставить во вкладке «Обновления»"),
            )
        }
    };
    let hint_h = hint.map(|h| ui.para_h(w - ui.px(32.0), ui.font(12.0, false), h) + ui.px(10.0)).unwrap_or(0);
    let head_h = ui.px(54.0);
    let h = ui.px(6.0) * 2 + head_h + items.len() as i32 * row + hint_h + ui.px(9.0) + row;
    let r = Rect::new(x, y, w, h);
    ui.rrect(Rect::new(r.x, r.y + ui.px(4.0), r.w, r.h), 12.0, Color::rgba(0, 0, 0, 0.3), None);
    ui.rrect(r, 12.0, th.panel, Some(th.line2));
    ui.under = th.panel;
    let busy = app.is_busy(if kind == Lamp::Zapret { "lamp" } else { "tg" });
    let mut cy = r.y + ui.px(6.0);
    ui.lamp(r.x + ui.px(20.0), cy + head_h / 2, view.lamp, true);
    ui.text(r.x + ui.px(34.0), cy + ui.px(8.0), fb, th.text, title);
    ui.text(r.x + ui.px(34.0), cy + ui.px(8.0) + ui.lh(fb), f, th.muted, &view.label);
    cy += head_h;
    ui.hline(r.x + ui.px(6.0), cy - ui.px(4.0), r.w - ui.px(12.0), th.line);
    let mut chosen = None;
    for it in &items {
        let ir = Rect::new(r.x + ui.px(6.0), cy, r.w - ui.px(12.0), row);
        let en = it.enabled && !busy;
        if en && ui.click(id2(id("lampmenu"), it.label), ir) {
            chosen = Some(it.act);
        }
        if en && ui.hover(ir) {
            ui.rrect(ir, 8.0, th.raised, None);
        }
        ui.under = if en && ui.hover(ir) { th.raised } else { th.panel };
        ui.text(ir.x + ui.px(10.0), ir.y + (row - ui.lh(f)) / 2, f, if en { th.text } else { th.faint.with_alpha(0.6) }, it.label);
        ui.under = th.panel;
        cy += row;
    }
    if let Some(hn) = hint {
        let fh = ui.font(12.0, false);
        ui.para(r.x + ui.px(16.0), cy + ui.px(4.0), w - ui.px(32.0), fh, th.faint, hn);
        cy += hint_h;
    }
    ui.hline(r.x + ui.px(6.0), cy + ui.px(4.0), r.w - ui.px(12.0), th.line);
    cy += ui.px(9.0);
    let open_label = if kind == Lamp::Zapret { "Открыть вкладку «Пульт»" } else { "Открыть вкладку «Прокси Telegram»" };
    let ir = Rect::new(r.x + ui.px(6.0), cy, r.w - ui.px(12.0), row);
    if ui.click(id("lampmenu-open"), ir) {
        app.lamp_menu = None;
        app.go(if kind == Lamp::Zapret { Tab::Panel } else { Tab::Telegram });
    }
    if ui.hover(ir) {
        ui.rrect(ir, 8.0, th.raised, None);
        ui.under = th.raised;
    }
    ui.text(ir.x + ui.px(10.0), ir.y + (row - ui.lh(f)) / 2, f, th.text, open_label);
    ui.under = th.bg;

    // щелчок мимо меню и мимо его лампы — закрыть. Лампу исключаем: правый клик по ней меню и открыл,
    // а без этого оно закрывалось в том же кадре и казалось, что кнопка не работает.
    let (mx, my) = (ui.inp.mx, ui.inp.my);
    if (ui.inp.pressed || ui.inp.right) && !r.contains(mx, my) && !anchor.contains(mx, my) {
        app.lamp_menu = None;
        app.dirty = true;
    }
    if ui.inp.keys.iter().any(|k| k.vk == 0x1B) {
        app.lamp_menu = None;
    }
    if let Some(act) = chosen {
        app.lamp_menu = None;
        match act {
            1..=3 => {
                let (a, msg) = match act {
                    1 => (api::ZAction::Start, "Запрет запущен"),
                    2 => (api::ZAction::Stop, "Запрет остановлен"),
                    _ => (api::ZAction::Restart, "Запрет перезапущен"),
                };
                app.run("lamp", move || api::zapret_action(a), move |app, z| {
                    app.set_zapret(z);
                    if a != api::ZAction::Stop {
                        app.restart_needed = false;
                    }
                    app.toast(msg);
                });
            }
            4 => app.run("tg", || api::tg_action(api::TgAction::Start), |app, t| {
                app.set_tg(t);
                app.toast("Прокси Telegram запущен");
                app.refresh_status();
            }),
            _ => app.run("tg", || api::tg_action(api::TgAction::Stop), |app, t| {
                app.set_tg(t);
                app.toast("Прокси Telegram остановлен");
            }),
        }
    }
}

fn dialog(app: &mut App, ui: &mut Ui) {
    let th = ui.th;
    let (w, h) = (ui.width, ui.height);
    ui.rect(Rect::new(0, 0, w, h), Color::rgba(0, 0, 0, 0.5));
    let Some(d) = &app.dialog else { return };
    let dw = ui.px(460.0).min(w - ui.px(32.0));
    let ft = ui.font(16.0, true);
    let fb = ui.font(14.0, false);
    let inner = dw - ui.px(48.0);
    let body_h = ui.para_h(inner, fb, &d.body);
    let dh = ui.px(24.0) + ui.lh(ft) + ui.px(8.0) + body_h + ui.px(24.0) + ui.btn_h(false) + ui.px(24.0);
    let r = Rect::new((w - dw) / 2, (h - dh) / 2, dw, dh);
    ui.rrect(r, 14.0, th.panel, Some(th.line2));
    ui.under = th.panel;
    let mut y = r.y + ui.px(24.0);
    ui.text(r.x + ui.px(24.0), y, ft, th.text, &d.title.clone());
    y += ui.lh(ft) + ui.px(8.0);
    let body = d.body.clone();
    ui.para(r.x + ui.px(24.0), y, inner, fb, th.muted, &body);
    let by = r.b() - ui.px(24.0) - ui.btn_h(false);
    let ok_label = d.ok.clone();
    let danger = d.danger;
    let okw = ui.btn_w(&ok_label, false);
    let (_, ok) = ui.button(id("dlg-ok"), r.r() - ui.px(24.0) - okw, by, &ok_label, if danger { Btn::Danger } else { Btn::Solid }, true, false);
    let cw = ui.btn_w("Отмена", false);
    let (_, cancel) = ui.button(id("dlg-cancel"), r.r() - ui.px(24.0) - okw - ui.px(8.0) - cw, by, "Отмена", Btn::Ghost, true, false);
    ui.under = th.bg;
    let esc = ui.inp.keys.iter().any(|k| k.vk == 0x1B);
    let enter = ui.inp.keys.iter().any(|k| k.vk == 0x0D);
    if cancel || esc {
        app.dialog = None;
        app.dirty = true;
    } else if ok || enter {
        if let Some(d) = app.dialog.take() {
            (d.on_ok)(app);
        }
        app.dirty = true;
    }
}

fn toasts(app: &mut App, ui: &mut Ui, foot_h: i32) {
    let th = ui.th;
    let f = ui.font(13.0, false);
    let maxw = ui.px(420.0);
    let mut y = ui.height - foot_h - ui.px(24.0);
    for t in app.toasts.iter().rev() {
        let tw = maxw - ui.px(32.0);
        let lines_h = ui.para_h(tw, f, &t.text);
        let w = (ui.fonts.wrap(f, &t.text, tw).iter().map(|l| ui.tw(f, l)).max().unwrap_or(0) + ui.px(32.0)).min(maxw);
        let h = lines_h + ui.px(20.0);
        y -= h;
        let r = Rect::new(ui.width - ui.px(24.0) - w, y, w, h);
        ui.rrect(Rect::new(r.x, r.y + ui.px(3.0), r.w, r.h), 10.0, Color::rgba(0, 0, 0, 0.25), None);
        ui.rrect(r, 10.0, th.raised, Some(if t.error { th.red.with_alpha(0.5) } else { th.line2 }));
        ui.under = th.raised;
        ui.para(r.x + ui.px(16.0), r.y + ui.px(10.0), tw, f, if t.error { th.red } else { th.text }, &t.text);
        y -= ui.px(8.0);
    }
    ui.under = th.bg;
}

fn tour(app: &mut App, ui: &mut Ui, nav_w: i32, header_h: i32) {
    let th = ui.th;
    let steps = pages::TOUR;
    let Some(i) = app.tour else { return };
    let i = i.min(steps.len() - 1);
    let step = &steps[i];
    // затемнение всего, кроме меню (там подсвечен пункт вкладки)
    ui.rect(Rect::new(nav_w, header_h, ui.width - nav_w, ui.height - header_h), Color::rgba(0, 0, 0, 0.35));
    let cw = ui.px(380.0);
    let ft = ui.font(16.0, true);
    let fb = ui.font(14.0, false);
    let inner = cw - ui.px(40.0);
    let body_h = ui.para_h(inner, fb, step.text);
    let ch = ui.px(20.0) + ui.lh(ui.font(12.0, false)) + ui.px(4.0) + ui.lh(ft) + ui.px(8.0) + body_h + ui.px(20.0) + ui.btn_h(true) + ui.px(20.0);
    let x = nav_w + ui.px(32.0);
    let y = ui.height - ch - ui.px(32.0);
    let r = Rect::new(x, y, cw, ch);
    ui.rrect(Rect::new(r.x, r.y + ui.px(4.0), r.w, r.h), 14.0, Color::rgba(0, 0, 0, 0.3), None);
    ui.rrect(r, 14.0, th.panel, Some(th.line2));
    ui.under = th.panel;
    let mut cy = r.y + ui.px(20.0);
    let fs = ui.font(12.0, false);
    ui.text(r.x + ui.px(20.0), cy, fs, th.faint, &format!("{} из {}", i + 1, steps.len()));
    cy += ui.lh(fs) + ui.px(4.0);
    ui.text(r.x + ui.px(20.0), cy, ft, th.text, step.title);
    cy += ui.lh(ft) + ui.px(8.0);
    ui.para(r.x + ui.px(20.0), cy, inner, fb, th.muted, step.text);
    let by = r.b() - ui.px(20.0) - ui.btn_h(true);
    let last = i + 1 == steps.len();
    let next_label = if last { "Готово" } else { "Далее" };
    let nw = ui.btn_w(next_label, true);
    let (_, next) = ui.button(id("tour-next"), r.r() - ui.px(20.0) - nw, by, next_label, Btn::Solid, true, true);
    let mut back = false;
    if i > 0 {
        let bw = ui.btn_w("Назад", true);
        back = ui.button(id("tour-back"), r.r() - ui.px(20.0) - nw - ui.px(8.0) - bw, by, "Назад", Btn::Ghost, true, true).1;
    }
    let skip = !last && ui.button(id("tour-skip"), r.x + ui.px(8.0), by, "Пропустить", Btn::Ghost, true, true).1;
    ui.under = th.bg;
    let esc = ui.inp.keys.iter().any(|k| k.vk == 0x1B);
    if next && !last {
        app.tour = Some(i + 1);
        if let Some(t) = pages::tour_tab(i + 1) {
            app.go(t);
        }
    } else if back {
        app.tour = Some(i - 1);
        if let Some(t) = pages::tour_tab(i - 1) {
            app.go(t);
        }
    } else if next || skip || esc {
        app.tour = None;
        app.settings.ui_tour_done = true;
        app.save_ui(|s| s.ui_tour_done = true);
        if last {
            app.go(Tab::Panel);
        }
    }
    if next || back || skip || esc {
        app.dirty = true;
    }
}

#[cfg(test)]
mod perf_tests {
    use super::*;
    use crate::ui::gfx::{self, Fonts};
    use crate::ui::theme;
    use crate::ui::ui::{Input, Persist, Ui};
    use std::time::Instant;

    /// Во что обходится взгляд на систему: без окна он повторяется каждые несколько секунд.
    #[test]
    #[ignore]
    fn status_time() {
        for _ in 0..5 {
            let t = Instant::now();
            let s = api::status();
            let all = t.elapsed();
            let t = Instant::now();
            let scene = crate::core::lights::Scene::now();
            eprintln!("состояние {all:?}, из них обстановка {:?}; стратегий {}, VPN {}", t.elapsed(), s.zapret.strategies.len(), scene.vpn);
        }
    }

    /// Время кадра вкладки «Сплит» на настоящих данных пользователя.
    #[test]
    #[ignore]
    fn split_frame_time() {
        let mut app = App::new();
        app.split = Some(std::rc::Rc::new(api::split_get().expect("сплит")));
        app.status = Some(api::status());
        let rules = &app.split.as_ref().unwrap().rules;
        let mut kinds = std::collections::BTreeMap::new();
        for r in rules.iter() {
            *kinds.entry((r.rule.kind.clone(), r.rule.route.clone(), r.rule.note.clone())).or_insert(0) += 1;
        }
        eprintln!("правил: {} {:?}", rules.len(), kinds);
        for r in rules.iter().take(3) {
            eprintln!("  {:?}", r.rule);
        }
        app.tab = Tab::Split;
        let fonts = Fonts::new();
        let mut st = Persist::default();
        let (w, h) = (1360, 900);
        for scroll in [0, 200, 400] {
            let mut layout = std::time::Duration::ZERO;
            let mut paint = std::time::Duration::ZERO;
            let mut paint_nt = std::time::Duration::ZERO;
            let mut ncmd = 0;
            for _ in 0..5 {
                let inp = Input { wheel: if scroll > 0 { -120 } else { 0 }, mx: 700, my: 500, inside: true, ..Default::default() };
                let t = Instant::now();
                let mut ui = Ui::new(&fonts, theme::DARK, 1.0, &inp, &mut st, w, h);
                draw(&mut app, &mut ui);
                let cmds = ui.finish().cmds;
                layout += t.elapsed();
                ncmd = cmds.len();
                let t = Instant::now();
                gfx::render_offscreen(&cmds, &fonts, w, h, theme::DARK.bg);
                paint += t.elapsed();
                let no_text: Vec<_> = cmds.iter().filter(|c| !matches!(c, gfx::Cmd::Text(..))).cloned().collect();
                let t = Instant::now();
                gfx::render_offscreen(&no_text, &fonts, w, h, theme::DARK.bg);
                paint_nt += t.elapsed();
            }
            eprintln!("scroll {scroll}: команд {ncmd}, разметка {:?}/кадр, отрисовка {:?}/кадр, без текста {:?}", layout / 5, paint / 5, paint_nt / 5);
        }
    }
}

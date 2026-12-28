//! «Что сейчас работает» на «Пульте»: YouTube, Discord, игры и свои сайты. Когда проверять и что написать.

use crate::app::{post, spawn, App, Tab};
use crate::core::gamelink::{Report, Verdict};
use crate::core::jobs::{Kind, State as JState};
use crate::core::lights::{Fact, Got, Part, Scene, Site, Via, What, SITES_MAX};
use crate::core::{api, local_from_unix, now, split};
use crate::ui::gfx::{Icon, Rect};
use crate::ui::ui::{id, id2, Btn, Ui};

use super::panel::big_lamp;
use super::{hint, title, Row as Line};

/// За чем следим: сервисы и сайты, которые выбрал пользователь.
fn watched(sites: &[String]) -> Vec<What> {
    let own = sites.iter().take(SITES_MAX).cloned().map(What::Site);
    [What::Youtube, What::Discord, What::Games].into_iter().chain(own).collect()
}

fn name(what: &What) -> String {
    match what {
        What::Youtube => "YouTube".into(),
        What::Discord => "Discord".into(),
        What::Games => "Игры".into(),
        What::Site(host) if host.ends_with("steampowered.com") => "Steam".into(),
        What::Site(host) => host.strip_prefix("www.").unwrap_or(host).into(),
    }
}

/// Живёт дольше окна: пока идёт новая проверка, на виду прежний итог.
#[derive(Default)]
pub struct State {
    /// с чем проверяли
    scene: Option<Scene>,
    /// проверить всё, даже если ничего не сменилось
    asked: bool,
    /// номер последней проверки
    run: u64,
    rows: Vec<Row>,
    /// открыт список своих сайтов
    edit: bool,
    text: String,
}

struct Row {
    what: What,
    /// номер идущей проверки
    checking: Option<u64>,
    fact: Option<Fact>,
}

impl Row {
    fn new(what: What) -> Row {
        Row { what, checking: None, fact: None }
    }
}

impl State {
    /// Открыли окно или нажали кнопку.
    pub fn ask(&mut self) {
        self.asked = true;
    }

    /// Пришло свежее состояние. hold — запрет сейчас запускают, останавливают или подменяют. Возвращает, что пора
    /// проверить: номер проверки и что.
    fn update(&mut self, watched: Vec<What>, scene: Scene, hold: bool, now: f64) -> Vec<(u64, What)> {
        // добавили или убрали сайт — остальные строки на месте
        let mut old = std::mem::take(&mut self.rows);
        self.rows = watched.into_iter().map(|w| old.iter().position(|r| r.what == w).map(|i| old.remove(i)).unwrap_or_else(|| Row::new(w))).collect();
        if self.scene != Some(scene) {
            self.scene = Some(scene);
            self.start_over();
            self.rows.iter_mut().for_each(|r| r.fact = None); // прежние итоги были не про это
        }
        if hold {
            self.start_over();
            return Vec::new();
        }
        if self.rows.iter().any(|r| r.checking.is_some()) {
            self.asked = false; // идущая проверка и ответит
        }
        if scene.warming_up(now) {
            return Vec::new();
        }
        let all = std::mem::take(&mut self.asked);
        let mut out = Vec::new();
        for r in self.rows.iter_mut().filter(|r| r.checking.is_none() && (all || r.fact.is_none())) {
            self.run += 1;
            r.checking = Some(self.run);
            out.push((self.run, r.what.clone()));
        }
        out
    }

    /// Идущая проверка уже не годится: проверить заново, как только можно будет.
    fn start_over(&mut self) {
        self.asked = true;
        self.rows.iter_mut().for_each(|r| r.checking = None);
    }

    /// Проверка run закончилась. None — пока проверяли, обстановка сменилась.
    fn finish(&mut self, run: u64, fact: Option<Fact>) {
        let Some(row) = self.rows.iter_mut().find(|r| r.checking == Some(run)) else { return };
        match fact {
            Some(_) => (row.checking, row.fact) = (None, fact),
            None => self.start_over(),
        }
    }

    /// Свой сайт, который сейчас не открывается.
    fn broken(&self) -> Option<&str> {
        self.rows.iter().find_map(|r| match (&r.what, r.fact.as_ref().map(|f| &f.got)) {
            (What::Site(host), Some(Got::Sites(s))) if s.iter().any(|(_, s)| *s != Site::Open) => Some(host.as_str()),
            _ => None,
        })
    }
}

/// Пришло свежее состояние запрета: если пора, проверить. Кнопки «Пульта» проверка не занимает, запрет не трогает.
pub fn on_status(app: &mut App) {
    let Some(scene) = app.status.as_ref().filter(|_| app.window_open).map(|s| s.scene) else { return };
    // запрет ещё работает со старыми настройками: через что идёт трафик, узнали бы по новым и соврали
    let hold = held_by(app).is_some() || app.zapret_busy() || app.restart_needed;
    let due = app.lights.update(watched(&app.settings.sites), scene, hold, now());
    for (run, what) in due {
        spawn(move || {
            let fact = api::light(what, scene);
            post(Box::new(move |app: &mut App| {
                app.lights.finish(run, fact);
                app.dirty = true;
            }));
        });
    }
}

/// Задача, которая сейчас держит запрет на паузе.
fn held_by(app: &App) -> Option<Kind> {
    let job = app.job.as_ref().filter(|j| j.state() == JState::Running)?;
    Some(job.kind()).filter(|k| k.stops_zapret())
}

pub fn draw(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let held = held_by(app);
    let wait = held.is_some() || app.restart_needed;
    let checking = !wait && (app.lights.asked || app.lights.rows.iter().any(|r| r.checking.is_some()));
    let label = if checking { "Проверяю…" } else { "Проверить" };
    let bx = x + w - ui.icon_btn_w(label, true);
    if ui.icon_button(id("lights-run"), bx, y - ui.px(3.0), Icon::Refresh, label, Btn::Normal, !checking && !wait, true).1 {
        app.lights.ask();
        app.refresh_status(); // проверка начнётся, когда придёт свежее состояние
    }
    let mut y = title(ui, x, y, "Что сейчас работает", "");
    let (scene, filter) = app.status.as_ref().map(|s| (s.scene, s.zapret.game_filter.mode.as_str())).unwrap_or_default();
    let note = if app.restart_needed {
        "Запрет работает со старыми настройками. Перезапустите его, и проверю заново"
    } else if scene.opened_by_vpn() {
        "Включён VPN. Справляется ли запрет, проверю, когда выключите VPN"
    } else if scene.proxy {
        "В Windows включён прокси: браузер ходит через него, а эта проверка мимо"
    } else {
        ""
    };
    if !note.is_empty() {
        y = hint(ui, x, y - ui.px(2.0), w, note) - ui.px(4.0);
    }
    y += ui.px(8.0);
    if app.lights.rows.is_empty() {
        app.lights.rows = watched(&app.settings.sites).into_iter().map(Row::new).collect(); // состояние ещё не пришло
    }
    for (i, row) in app.lights.rows.iter().enumerate() {
        let what = &row.what;
        if i > 0 {
            ui.hline(x, y, w, ui.th.line);
        }
        let quiet = |state, text: String| Say { lamp: "", state, text, via: None };
        let (s, when) = match (held, &row.fact) {
            (Some(kind), _) => (quiet("Жду", format!("Идёт {}. Проверю, когда закончится", kind.busy_name())), String::new()),
            (None, Some(fact)) if checking && (row.checking.is_some() || app.lights.asked) => (say(what, fact, filter), "проверяю…".into()),
            (None, Some(fact)) => (say(what, fact, filter), format!("проверено {}", clock(fact.at))),
            (None, None) if wait => (quiet("Жду", String::new()), String::new()),
            (None, None) => {
                let text = if *what == What::Games { "15–30 секунд. Запрет и игры работают как обычно" } else { "" };
                (quiet("Проверяю…", text.into()), String::new())
            }
        };
        y = line(ui, x, y + ui.px(12.0), w, &name(what), &s, &when) + ui.px(12.0);
    }
    // остальные сайты
    ui.hline(x, y, w, ui.th.line);
    let (f, l) = (ui.font(13.0, false), "Найти причину");
    let edit = if app.lights.edit { "Готово" } else { "Свои сайты" };
    let (bw, ew, bh) = (ui.btn_w(l, true), ui.btn_w(edit, true), ui.btn_h(true));
    y += ui.px(12.0);
    let broken = app.lights.broken().map(str::to_owned);
    let about = broken.as_ref().map_or("Не открывается другой сайт?".into(), |host| format!("Не открывается {}?", name(&What::Site(host.clone()))));
    let left = x + w - bw - ui.px(8.0) - ew;
    ui.text_fit(x + ui.px(48.0), y + (bh - ui.lh(f)) / 2, left - x - ui.px(60.0), f, ui.th.muted, &about);
    if ui.button(id("lights-edit"), left, y, edit, Btn::Normal, true, true).1 {
        app.lights.edit = !app.lights.edit;
        if app.lights.edit {
            ui.st.focus = Some(id("lights-new"));
        }
    }
    if ui.button(id("lights-site"), x + w - bw, y, l, Btn::Normal, true, true).1 {
        match broken {
            Some(host) => super::site::open(app, &host),
            None => {
                app.go(Tab::Diag);
                ui.st.focus = Some(id("site"));
            }
        }
    }
    if app.lights.edit { own_sites(app, ui, x + ui.px(48.0), y + bh + ui.px(12.0), w - ui.px(48.0)) } else { y + bh }
}

/// Какие сайты проверять вместе с YouTube и Discord.
fn own_sites(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let mut sites = app.settings.sites.clone();
    let mut y = y;
    if !sites.is_empty() {
        let mut row = Line::new(ui, x, y, w);
        let mut gone = None;
        for (i, host) in sites.iter().enumerate() {
            let label = name(&What::Site(host.clone()));
            let (bx, by) = row.place(ui, ui.icon_btn_w(&label, true), ui.btn_h(true));
            let key = id2(id("lights-del"), host);
            let (r, go) = ui.icon_button(key, bx, by, Icon::Trash, &label, Btn::Normal, true, true);
            ui.tooltip(id2(key, "tip"), r, &format!("Больше не проверять {host}"));
            if go {
                gone = Some(i);
            }
        }
        if let Some(i) = gone {
            sites.remove(i);
        }
        y = row.bottom() + ui.px(12.0);
    }
    let (l, h, g) = ("Следить за сайтом", ui.px(36.0), ui.px(8.0));
    let bw = ui.btn_w(l, false);
    let fw = (w - bw - g).min(ui.px(360.0));
    let room = sites.len() < SITES_MAX;
    let (_, enter) = ui.edit(id("lights-new"), Rect::new(x, y, fw, h), &mut app.lights.text, "example.com", room);
    let can = room && !app.lights.text.trim().is_empty();
    let add = ui.button(id("lights-add"), x + fw + g, y, l, Btn::Normal, can, false).1;
    if (add || enter) && can {
        match split::normalize(&app.lights.text) {
            Ok((kind, host)) if kind == "domain" => {
                app.lights.text.clear();
                if !sites.contains(&host) {
                    sites.push(host);
                }
            }
            Ok(_) => app.toast_err("Нужен сайт: например, example.com"),
            Err(e) => app.toast_err(e.0),
        }
    }
    if sites != app.settings.sites {
        app.settings.sites = sites.clone();
        app.save_ui(move |s| s.sites = sites);
        app.refresh_status(); // новый сайт проверится сразу
    }
    let about = if room { "Проверю их вместе с YouTube и Discord: когда откроете окно, переключите запрет или VPN" } else { "Больше шести сайтов не проверяю. Уберите лишний, чтобы добавить новый" };
    hint(ui, x, y + h, w, about) - ui.px(12.0)
}

/// Строка: лампа и имя слева, пояснение, справа дорога и время. В тесном окне пояснение ниже, во всю ширину.
fn line(ui: &mut Ui, x: i32, y: i32, w: i32, name: &str, s: &Say, when: &str) -> i32 {
    let th = ui.th;
    let (fb, f, fs) = (ui.font(14.0, true), ui.font(13.0, false), ui.font(12.0, false));
    let side = w >= ui.px(500.0);
    let nx = x + ui.px(48.0);
    let (tx, tw) = if side { (x + ui.px(168.0), w - ui.px(304.0)) } else { (nx, x + w - nx) };
    let text_h = if s.text.is_empty() { 0 } else { ui.para_h(tw, f, &s.text) };
    let head_h = ui.lh(fb) + ui.lh(f);
    let (head_y, text_y, h) = if side {
        let h = head_h.max(text_h);
        (y + (h - head_h) / 2, y + (h - text_h) / 2, h)
    } else {
        let gap = if text_h > 0 { ui.px(4.0) } else { 0 };
        (y, y + head_h + gap, head_h + gap + text_h)
    };
    big_lamp(ui, x, head_y + (head_h - ui.px(32.0)) / 2, s.lamp, true);
    ui.text(nx, head_y, fb, th.text, name);
    let color = match s.lamp {
        "green" => th.green,
        "red" => th.red,
        _ => th.muted,
    };
    ui.text(nx, head_y + ui.lh(fb), f, color, s.state);
    ui.para(tx, text_y, tw, f, th.muted, &s.text);
    if let Some(via) = s.via {
        road(ui, x + w, head_y, via);
    }
    ui.text_right(x + w, head_y + ui.lh(fb) + ui.px(1.0), fs, th.faint, when);
    y + h
}

/// Какой дорогой идёт трафик: цветная метка и подпись, прижатые к правому краю. Возвращает левый край.
pub fn road(ui: &mut Ui, right: i32, y: i32, via: Via) -> i32 {
    let th = ui.th;
    let f = ui.font(13.0, false);
    let (road, mark) = match via {
        Via::Vpn => ("через VPN", th.faint),
        Via::Zapret => ("через запрет", th.amber),
        Via::Past | Via::Direct => ("напрямую", th.teal),
    };
    let d = ui.px(8.0);
    let left = right - ui.tw(f, road) - 2 * d;
    ui.rrect(Rect::new(left, y + (ui.lh(f) - d) / 2 + ui.px(1.0), d, d), 2.0, mark, None);
    ui.text_right(right, y, f, th.muted, road);
    left
}

/// «в 22:41», а если не сегодня — «24.12».
fn clock(at: f64) -> String {
    let (d, m, y, h, min) = local_from_unix(at);
    let today = local_from_unix(now());
    if (d, m, y) == (today.0, today.1, today.2) { format!("в {h:02}:{min:02}") } else { format!("{d:02}.{m:02}") }
}

/// Что написать в строке.
#[derive(Debug, PartialEq, Eq)]
struct Say {
    /// green | half | red | пусто — судить не о чем
    lamp: &'static str,
    state: &'static str,
    text: String,
    via: Option<Via>,
}

/// Итог проверки человеческими словами. filter — режим игрового фильтра.
fn say(what: &What, fact: &Fact, filter: &str) -> Say {
    let via = fact.via;
    let ((lamp, state), text) = match &fact.got {
        Got::Sites(sites) => about_sites(what, sites, via),
        Got::Games(r) => about_games(r, via, filter),
        Got::Offline => (OFFLINE, format!("Не отвечают и ya.ru, и vk.com. Проверьте {}", if via == Some(Via::Vpn) { "VPN" } else { "подключение" })),
        Got::Failed(why) => (UNKNOWN, why.clone()),
    };
    Say { lamp, state, text: capital(&text), via }
}

/// Лампа и состояние.
type Mark = (&'static str, &'static str);
const WORKS: Mark = ("green", "Работает");
const PARTLY: Mark = ("half", "Частично");
const BROKEN: Mark = ("red", "Не работает");
const OFFLINE: Mark = ("", "Нет интернета");
const UNKNOWN: Mark = ("", "Не проверено");

pub(super) const OTHER_VPN: &str = "Попробуйте другой сервер VPN";

fn about_sites(what: &What, sites: &[(Part, Site)], via: Option<Via>) -> (Mark, String) {
    let bad: Vec<&Part> = sites.iter().filter(|(_, s)| *s != Site::Open).map(|(p, _)| p).collect();
    if let What::Site(host) = what {
        return about_own(host, sites.first().map_or(Site::Closed, |(_, s)| *s), via);
    }
    if bad.is_empty() {
        let calls = if *what == What::Discord { ". Звонки так не проверить" } else { "" };
        return (WORKS, format!("Открываются {}{calls}", listed(sites.iter().map(|(p, _)| p.name))));
    }
    let dead = sites.iter().all(|(_, s)| *s == Site::Closed);
    let trouble = if dead { "не открывается".into() } else { trouble(sites) };
    let text = match via {
        Some(Via::Vpn) => format!("{trouble}. {OTHER_VPN}"),
        Some(Via::Zapret) => format!("{trouble}. Другую стратегию найдёт «Подбор»"),
        Some(Via::Past) => format!("{trouble}. Запрет {} не трогает: проверьте правила в «Сплите»", if dead || single(&bad) { "его" } else { "их" }),
        Some(Via::Direct) => format!("без запрета {trouble}"),
        None => trouble,
    };
    (if dead { BROKEN } else { PARTLY }, text)
}

/// О сайте пользователя: он один, поэтому без «сайт, чат и картинки». Причину скажет «Диагностика».
fn about_own(host: &str, site: Site, via: Option<Via>) -> (Mark, String) {
    let Some((_, how, _)) = HOW.iter().find(|(s, _, _)| *s == site) else { return (WORKS, format!("открывается {host}")) };
    let text = match via {
        Some(Via::Vpn) => format!("{how}. {OTHER_VPN}"),
        Some(Via::Zapret) => format!("{how}. Другую стратегию найдёт «Подбор»"),
        Some(Via::Past) => format!("{how}, а запрет его не трогает"),
        Some(Via::Direct) => format!("без запрета {how}"),
        None => (*how).into(),
    };
    (if site == Site::Closed { BROKEN } else { PARTLY }, text)
}

const HOW: [(Site, &str, &str); 4] = [
    (Site::Closed, "не открывается", "не открываются"),
    (Site::Stuck, "в браузере зависает", "в браузере зависают"),
    (Site::Shaky, "не всегда открывается", "не всегда открываются"),
    (Site::Slow, "медленно открывается", "медленно открываются"),
];

/// «не открывается видео, в браузере зависают сайт и чат»
fn trouble(sites: &[(Part, Site)]) -> String {
    let group = |(how, one, many): &(Site, &str, &str)| {
        let parts: Vec<&Part> = sites.iter().filter(|(_, s)| s == how).map(|(p, _)| p).collect();
        let verb = if single(&parts) { one } else { many };
        (!parts.is_empty()).then(|| format!("{verb} {}", listed(parts.iter().map(|p| p.name))))
    };
    HOW.iter().filter_map(group).collect::<Vec<_>>().join(", ")
}

fn single(parts: &[&Part]) -> bool {
    matches!(parts, [p] if !p.many)
}

fn about_games(r: &Report, via: Option<Via>, filter: &str) -> (Mark, String) {
    const LINK: &str = "Что делать, подскажет «Проверить связь» на вкладке «Игры»";
    const WOBBLES: &str = "связь с серверами Amazon то держится, то рвётся";
    let silent = r.silent();
    match r.verdict() {
        Verdict::Reaches if silent.is_empty() && !r.unknown.is_empty() => {
            (PARTLY, format!("Не нашёлся адрес: {}. С остальными серверами Amazon связь держится", listed(r.unknown.iter().copied())))
        }
        Verdict::Reaches if silent.is_empty() => (WORKS, "Связь с серверами Amazon держится: на них iRacing и Fortnite".into()),
        Verdict::Reaches => {
            let verb = if silent.len() == 1 { "отвечает" } else { "отвечают" };
            (PARTLY, format!("Не {verb} {}. С остальными серверами Amazon связь держится", listed(silent)))
        }
        Verdict::Lossy => {
            let why = if via == Some(Via::Vpn) { OTHER_VPN } else { "Чаще виноват Wi-Fi или загрузка в фоне" };
            (PARTLY, format!("Связь с серверами Amazon есть, но теряется {}% ответов. {why}", r.loss()))
        }
        Verdict::Cut { always: true, .. } => (BROKEN, match via {
            Some(Via::Vpn) => format!("Связь с серверами Amazon обрывается. {OTHER_VPN}"),
            Some(Via::Direct) => "Без запрета провайдер обрывает связь с серверами Amazon".into(),
            Some(Via::Past) if filter == "disabled" => "Провайдер обрывает связь с Amazon, а игровой фильтр выключен. Включите его на вкладке «Игры»".into(),
            Some(Via::Past) => format!("Провайдер обрывает связь с Amazon, а запрет игры не прикрывает. {LINK}"),
            Some(Via::Zapret) | None => format!("Провайдер обрывает связь с Amazon и с запретом. {LINK}"),
        }),
        Verdict::Cut { always: false, .. } => (PARTLY, match via {
            Some(Via::Vpn) => format!("{WOBBLES}. {OTHER_VPN}"),
            Some(Via::Direct) => format!("без запрета {WOBBLES}"),
            _ => format!("{WOBBLES}. {LINK}"),
        }),
        Verdict::Silent if via == Some(Via::Vpn) => (UNKNOWN, "Серверы Amazon не ответили. Возможно, VPN не пропускает игровой трафик".into()),
        Verdict::Silent => (UNKNOWN, "Серверы Amazon не ответили. Сама игра при этом может работать".into()),
        Verdict::Lost => (OFFLINE, "Связь пропала во время проверки. Проверьте ещё раз".into()),
    }
}

/// «сайт, чат и картинки»
fn listed<'a>(names: impl IntoIterator<Item = &'a str>) -> String {
    let names: Vec<&str> = names.into_iter().collect();
    match names.as_slice() {
        [] => String::new(),
        [one] => one.to_string(),
        [rest @ .., last] => format!("{} и {last}", rest.join(", ")),
    }
}

/// С большой буквы.
fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or(String::new(), |first| first.to_uppercase().chain(c).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::gamelink::{Cover, Flow, Server, Setup};
    use std::time::Duration;

    const OFF: Scene = Scene { winws: None, cards: [Some(1); 3], vpn: false, work: false, proxy: false };

    /// Запрет работает с этой секунды.
    fn zapret(pid: u32, since: u64) -> Scene {
        Scene { winws: Some((pid, since * 1000)), ..OFF }
    }

    fn fact(at: f64) -> Option<Fact> {
        Some(Fact { via: None, got: Got::Offline, at })
    }

    /// Время итогов, которые сейчас на виду.
    fn seen(s: &State) -> Vec<Option<f64>> {
        s.rows.iter().map(|r| r.fact.as_ref().map(|f| f.at)).collect()
    }

    /// Номера проверок, которые пора начать.
    fn due(s: &mut State, scene: Scene, hold: bool, now: f64) -> Vec<u64> {
        s.update(watched(&[]), scene, hold, now).into_iter().map(|(run, _)| run).collect()
    }

    /// Окно открыли, всё проверено к моменту at.
    fn checked(scene: Scene, at: f64) -> State {
        let mut s = State::default();
        s.ask();
        let runs = due(&mut s, scene, false, at - 9.0);
        assert_eq!(runs.len(), 3, "пора проверять");
        runs.into_iter().for_each(|run| s.finish(run, fact(at)));
        s
    }

    /// Сайты по порядку: «+» открыт, «s» медленно, «~» не всегда, «h» зависает, «x» закрыт.
    fn sites(what: What, s: &str) -> Got {
        let site = |c| match c {
            '+' => Site::Open,
            's' => Site::Slow,
            '~' => Site::Shaky,
            'h' => Site::Stuck,
            _ => Site::Closed,
        };
        assert_eq!(s.chars().count(), what.parts().len());
        Got::Sites(what.parts().into_iter().zip(s.chars().map(site)).collect())
    }

    /// Три города Amazon, по букве на каждый: «+» держится, «x» рвётся, «~» рвётся один разговор из двух,
    /// «l» теряет каждый девятый ответ, «.» молчит.
    fn games(cities: &str, online: bool) -> Got {
        let flow = |answers: &dyn Fn(usize) -> bool| -> Flow { (0..40).map(|i| answers(i).then_some(Duration::from_millis(40))).collect() };
        let (full, cut, none) = (flow(&|_| true), flow(&|i| i < 25), flow(&|_| false));
        let lossy = flow(&|i| i % 9 != 5);
        let server = |(city, c)| {
            let (a, b, faked) = match c {
                '+' => (&full, &full, &full),
                'x' => (&cut, &cut, if online { &full } else { &cut }),
                '~' => (&full, &cut, &full),
                'l' => (&lossy, &lossy, &lossy),
                _ => (&none, &none, &none),
            };
            Server { city, plain: vec![a.clone(), b.clone()], faked: faked.clone() }
        };
        let servers = ["Франкфурт", "Стокгольм", "Дублин"].into_iter().zip(cities.chars()).map(server).collect();
        let setup = Setup { running: false, filter: false, ipset: String::new(), strategy: None };
        Got::Games(Report { servers, unknown: Vec::new(), setup, cover: Cover::Stopped, online, vpn: false, at: 0.0 })
    }

    fn says(what: What, via: Option<Via>, got: Got, filter: &str) -> (&'static str, &'static str, String) {
        let s = say(&what, &Fact { via, got, at: 0.0 }, filter);
        (s.lamp, s.state, s.text)
    }

    #[test]
    fn what_is_said_about_sites() {
        use What::{Discord as D, Youtube as Y};
        let (vpn, on, past, off) = (Some(Via::Vpn), Some(Via::Zapret), Some(Via::Past), Some(Via::Direct));
        let (green, half, red) = (("green", "Работает"), ("half", "Частично"), ("red", "Не работает"));
        for (what, answers, via, (lamp, state), text) in [
            (Y, "+++", on, green, "Открываются сайт, обложки и видео"),
            (Y, "+++", vpn, green, "Открываются сайт, обложки и видео"),
            (Y, "+++", off, green, "Открываются сайт, обложки и видео"),
            (D, "++++", on, green, "Открываются сайт, чат, картинки и обновления. Звонки так не проверить"),
            // открывается не всё
            (Y, "++x", on, half, "Не открывается видео. Другую стратегию найдёт «Подбор»"),
            (Y, "+x+", on, half, "Не открываются обложки. Другую стратегию найдёт «Подбор»"),
            (Y, "+xx", on, half, "Не открываются обложки и видео. Другую стратегию найдёт «Подбор»"),
            (D, "xxx+", on, half, "Не открываются сайт, чат и картинки. Другую стратегию найдёт «Подбор»"),
            (Y, "h+x", on, half, "Не открывается видео, в браузере зависает сайт. Другую стратегию найдёт «Подбор»"),
            (Y, "hhh", on, half, "В браузере зависают сайт, обложки и видео. Другую стратегию найдёт «Подбор»"),
            (Y, "~+s", on, half, "Не всегда открывается сайт, медленно открывается видео. Другую стратегию найдёт «Подбор»"),
            (Y, "++x", vpn, half, "Не открывается видео. Попробуйте другой сервер VPN"),
            (Y, "++x", off, half, "Без запрета не открывается видео"),
            (D, "+x++", past, half, "Не открывается чат. Запрет его не трогает: проверьте правила в «Сплите»"),
            (D, "xx++", past, half, "Не открываются сайт и чат. Запрет их не трогает: проверьте правила в «Сплите»"),
            // не открывается ничего
            (Y, "xxx", on, red, "Не открывается. Другую стратегию найдёт «Подбор»"),
            (Y, "xxx", vpn, red, "Не открывается. Попробуйте другой сервер VPN"),
            (Y, "xxx", off, red, "Без запрета не открывается"),
            (D, "xxxx", past, red, "Не открывается. Запрет его не трогает: проверьте правила в «Сплите»"),
        ] {
            assert_eq!(says(what.clone(), via, sites(what, answers), "all"), (lamp, state, text.to_string()), "{answers} {via:?}");
        }
        let own = || What::Site("rutracker.org".into());
        for (answer, via, (lamp, state), text) in [
            ("+", past, green, "Открывается rutracker.org"),
            ("x", past, red, "Не открывается, а запрет его не трогает"),
            ("x", on, red, "Не открывается. Другую стратегию найдёт «Подбор»"),
            ("h", off, half, "Без запрета в браузере зависает"),
            ("s", vpn, half, "Медленно открывается. Попробуйте другой сервер VPN"),
        ] {
            assert_eq!(says(own(), via, sites(own(), answer), "all"), (lamp, state, text.to_string()), "{answer} {via:?}");
        }
        let offline = |via| says(Y, via, Got::Offline, "all");
        assert_eq!(offline(None), ("", "Нет интернета", "Не отвечают и ya.ru, и vk.com. Проверьте подключение".into()));
        assert_eq!(offline(vpn), ("", "Нет интернета", "Не отвечают и ya.ru, и vk.com. Проверьте VPN".into()));
        assert_eq!(says(Y, None, Got::Failed("не удалось создать файл".into()), "all"), ("", "Не проверено", "Не удалось создать файл".into()));
    }

    #[test]
    fn what_is_said_about_games() {
        let (vpn, on, past, off) = (Some(Via::Vpn), Some(Via::Zapret), Some(Via::Past), Some(Via::Direct));
        let (green, half, red) = (("green", "Работает"), ("half", "Частично"), ("red", "Не работает"));
        const HOLDS: &str = "Связь с серверами Amazon держится: на них iRacing и Fortnite";
        for (cities, via, filter, (lamp, state), text) in [
            ("+++", on, "all", green, HOLDS),
            ("+++", vpn, "disabled", green, HOLDS),
            ("+++", off, "disabled", green, HOLDS),
            ("++.", on, "all", half, "Не отвечает Дублин. С остальными серверами Amazon связь держится"),
            ("+..", on, "all", half, "Не отвечают Стокгольм и Дублин. С остальными серверами Amazon связь держится"),
            ("lll", on, "all", half, "Связь с серверами Amazon есть, но теряется 11% ответов. Чаще виноват Wi-Fi или загрузка в фоне"),
            ("lll", vpn, "all", half, "Связь с серверами Amazon есть, но теряется 11% ответов. Попробуйте другой сервер VPN"),
            ("xxx", off, "disabled", red, "Без запрета провайдер обрывает связь с серверами Amazon"),
            ("xxx", past, "disabled", red, "Провайдер обрывает связь с Amazon, а игровой фильтр выключен. Включите его на вкладке «Игры»"),
            ("xxx", past, "all", red, "Провайдер обрывает связь с Amazon, а запрет игры не прикрывает. Что делать, подскажет «Проверить связь» на вкладке «Игры»"),
            ("xxx", on, "all", red, "Провайдер обрывает связь с Amazon и с запретом. Что делать, подскажет «Проверить связь» на вкладке «Игры»"),
            ("xxx", vpn, "all", red, "Связь с серверами Amazon обрывается. Попробуйте другой сервер VPN"),
            ("~~~", off, "disabled", half, "Без запрета связь с серверами Amazon то держится, то рвётся"),
            ("~~~", on, "all", half, "Связь с серверами Amazon то держится, то рвётся. Что делать, подскажет «Проверить связь» на вкладке «Игры»"),
            ("~~~", vpn, "all", half, "Связь с серверами Amazon то держится, то рвётся. Попробуйте другой сервер VPN"),
            ("...", on, "all", ("", "Не проверено"), "Серверы Amazon не ответили. Сама игра при этом может работать"),
            ("...", vpn, "all", ("", "Не проверено"), "Серверы Amazon не ответили. Возможно, VPN не пропускает игровой трафик"),
        ] {
            assert_eq!(says(What::Games, via, games(cities, true), filter), (lamp, state, text.to_string()), "{cities} {via:?}");
        }
        let Got::Games(r) = games("++", true) else { unreachable!() };
        let part = Got::Games(Report { unknown: vec!["Дублин"], ..r });
        assert_eq!(says(What::Games, on, part, "all"), ("half", "Частично", "Не нашёлся адрес: Дублин. С остальными серверами Amazon связь держится".into()));
        assert_eq!(says(What::Games, off, games("xxx", false), "all"), ("", "Нет интернета", "Связь пропала во время проверки. Проверьте ещё раз".into()));
    }

    #[test]
    fn checks_on_open_and_by_button() {
        let old = zapret(1, 0);
        let mut s = checked(old, 100.0);
        assert_eq!(seen(&s), [Some(100.0); 3]);
        assert!(due(&mut s, old, false, 103.0).is_empty(), "ничего не сменилось");
        s.ask();
        let run = due(&mut s, old, false, 106.0);
        assert_eq!(run.len(), 3, "нажали кнопку");
        assert_eq!(seen(&s), [Some(100.0); 3], "прежний итог на виду, пока нет нового");
        s.finish(run[1], fact(108.0));
        assert_eq!(seen(&s), [Some(100.0), Some(108.0), Some(100.0)]);
        s.ask();
        assert!(due(&mut s, old, false, 109.0).is_empty(), "проверка уже идёт");
        assert!(due(&mut s, old, false, 112.0).is_empty());
        s.finish(run[0], fact(110.0));
        s.finish(run[2], fact(113.0));
        assert!(due(&mut s, old, false, 115.0).is_empty(), "просили, пока проверка шла, — она и ответила");
    }

    #[test]
    fn new_site_is_checked_alone() {
        let steam = "store.steampowered.com".to_string();
        let mut s = checked(OFF, 100.0);
        let got = s.update(watched(std::slice::from_ref(&steam)), OFF, false, 103.0);
        assert_eq!(got.iter().map(|(_, w)| w.clone()).collect::<Vec<_>>(), [What::Site(steam.clone())]);
        let closed = Fact { via: None, got: sites(What::Site(steam.clone()), "x"), at: 105.0 };
        s.finish(got[0].0, Some(closed));
        assert_eq!(seen(&s), [Some(100.0), Some(100.0), Some(100.0), Some(105.0)]);
        assert_eq!(s.broken(), Some(steam.as_str()));
        assert!(s.update(watched(&[]), OFF, false, 106.0).is_empty(), "сайт убрали");
        assert_eq!((seen(&s), s.broken()), (vec![Some(100.0); 3], None));
    }

    #[test]
    fn started_zapret_is_checked_when_it_is_ready() {
        let mut s = checked(OFF, 100.0);
        let young = zapret(7, 109);
        assert!(due(&mut s, young, false, 110.0).is_empty(), "ещё грузит драйвер и списки");
        assert_eq!(seen(&s), [None; 3], "прежний итог был без запрета");
        assert_eq!(due(&mut s, young, false, 113.0).len(), 3);
    }

    #[test]
    fn stopped_zapret_and_vpn_are_checked_at_once() {
        for scene in [OFF, Scene { cards: [Some(72); 3], ..zapret(1, 0) }, zapret(2, 50)] {
            let mut s = checked(zapret(1, 0), 100.0);
            assert_eq!(due(&mut s, scene, false, 103.0).len(), 3, "{scene:?}");
            assert_eq!(seen(&s), [None; 3]);
        }
    }

    #[test]
    fn answers_of_the_previous_check_are_ignored() {
        let mut s = State::default();
        s.ask();
        let first = due(&mut s, OFF, false, 100.0);
        let second = due(&mut s, zapret(1, 0), false, 103.0);
        assert_eq!(second.len(), 3, "обстановка сменилась посреди проверки");
        s.finish(first[0], fact(104.0));
        s.finish(first[1], None);
        assert_eq!(seen(&s), [None; 3]);
        s.finish(second[0], fact(105.0));
        assert_eq!(seen(&s), [Some(105.0), None, None]);
    }

    /// Запрет перезапустился между двумя опросами или VPN моргнул: опрос этого не видел, а проверка заметила.
    #[test]
    fn check_that_lost_its_scene_is_repeated() {
        let mut s = checked(OFF, 100.0);
        s.ask();
        let run = due(&mut s, OFF, false, 103.0);
        s.finish(run[0], fact(105.0));
        s.finish(run[1], None);
        assert_eq!(due(&mut s, OFF, false, 106.0).len(), 3);
    }

    #[test]
    fn nothing_is_checked_while_zapret_is_held() {
        let mut s = checked(OFF, 100.0);
        s.ask();
        let run = due(&mut s, OFF, false, 103.0);
        assert!(due(&mut s, OFF, true, 106.0).is_empty(), "начался подбор");
        s.finish(run[0], fact(107.0));
        assert_eq!(seen(&s), [Some(100.0); 3], "проверяли уже под чужой стратегией");
        assert_eq!(due(&mut s, OFF, false, 200.0).len(), 3, "подбор кончился: проверить, даже если запрет как был выключен, так и есть");
    }
}

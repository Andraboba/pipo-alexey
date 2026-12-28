//! Вкладки окна и общие для них кусочки раскладки (карточки, заголовки, подсказки).

pub mod closed;
mod diag;
mod evolve;
mod games;
pub mod lights;
mod lineage;
pub mod link;
mod panel;
mod scan;
mod services;
mod settings;
mod site;
mod split;
mod telegram;
mod updates;

use crate::core::jobs::Job;
use crate::core::vpns::Vpn;
use crate::ui::gfx::{Color, Rect};
use crate::ui::ui::{id, id2, Ui};

use super::{App, Tab};

/// Формы и кеши вкладок. Сбрасываются, когда окно закрывают.
#[derive(Default)]
pub struct Pages {
    pub panel: panel::State,
    pub scan: scan::State,
    pub telegram: telegram::State,
    pub services: services::State,
    pub games: games::State,
    pub split: split::State,
    pub diag: diag::State,
    pub site: site::State,
    pub evolve: evolve::State,
    pub updates: updates::State,
    pub settings: settings::State,
}

/// Нарисовать текущую вкладку с (x, y) шириной w. Возвращает нижнюю границу содержимого.
pub fn draw(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    match app.tab {
        Tab::Panel => panel::draw(app, ui, x, y, w),
        Tab::Scan => scan::draw(app, ui, x, y, w),
        Tab::Telegram => telegram::draw(app, ui, x, y, w),
        Tab::Services => services::draw(app, ui, x, y, w),
        Tab::Games => games::draw(app, ui, x, y, w),
        Tab::Split => split::draw(app, ui, x, y, w),
        Tab::Diag => diag::draw(app, ui, x, y, w),
        Tab::Evolve => evolve::draw(app, ui, x, y, w),
        Tab::Updates => updates::draw(app, ui, x, y, w),
        Tab::Settings => settings::draw(app, ui, x, y, w),
    }
}

/// Высота закреплённой внизу полосы текущей вкладки (0 — полосы нет).
/// Главная кнопка длинных вкладок живёт в ней, чтобы её не искать прокруткой.
pub fn footer_h(app: &App, ui: &Ui) -> i32 {
    let has = match app.tab {
        Tab::Scan => scan::has_footer(app),
        Tab::Evolve => evolve::has_footer(app),
        Tab::Services => services::has_footer(app),
        _ => false,
    };
    if has { ui.btn_h(false) + 2 * ui.px(14.0) } else { 0 }
}

/// Содержимое закреплённой полосы: (x, y) — левый верх ряда кнопок.
pub fn footer(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) {
    match app.tab {
        Tab::Scan => scan::footer(app, ui, x, y, w),
        Tab::Evolve => evolve::footer(app, ui, x, y, w),
        Tab::Services => services::footer(app, ui, x, y, w),
        _ => {}
    }
}

/// Открыли вкладку — подгрузить её данные.
pub fn on_tab(app: &mut App) {
    match app.tab {
        Tab::Scan => scan::load(app),
        Tab::Services => services::load(app),
        Tab::Split => split::load(app),
        Tab::Diag => diag::load(app),
        Tab::Evolve => evolve::load(app),
        Tab::Settings => settings::load(app),
        _ => {}
    }
}

pub fn on_job_finished(app: &mut App, job: &Job) {
    scan::on_job_finished(app, job);
    evolve::on_job_finished(app, job);
}

// ---------- гайд ----------

pub struct Step {
    pub tab: Option<Tab>,
    pub title: &'static str,
    pub text: &'static str,
}

pub const TOUR: &[Step] = &[
    Step { tab: None, title: "Привет, это Пипо Алексей", text: "Он включает обход блокировок (zapret), поднимает прокси для Telegram и решает, какой трафик пускать через обход, а какой напрямую. Покажу за минуту, где что лежит." },
    Step { tab: Some(Tab::Panel), title: "Пульт: служба запрета", text: "Лампа показывает, работает ли обход. Выберите стратегию, нажмите «Установить службу», потом «Запустить». Стратегий много, из двух наборов: Flowseal и kinlay0. Какая лучше у вас, покажет «Подбор». Ниже видно, что на самом деле работает: YouTube, Discord и игры." },
    Step { tab: Some(Tab::Panel), title: "Маршруты", text: "Что идёт через запрет (жёлтым) и что напрямую (бирюзовым). Правила для своих сайтов и игр добавляются во вкладках «Сплит» и «Игры»." },
    Step { tab: Some(Tab::Panel), title: "Лампы вверху", text: "Состояние запрета и прокси Telegram видно с любой вкладки. Клик открывает нужную вкладку, а правая кнопка открывает меню, где их можно сразу включить или выключить." },
    Step { tab: Some(Tab::Scan), title: "Подбор стратегии", text: "Не знаете, какую стратегию выбрать, или сайт не открывается? Запустите подбор. Он проверит все стратегии на нужных сайтах и покажет, какие работают." },
    Step { tab: Some(Tab::Telegram), title: "Прокси Telegram", text: "Запустите прокси и нажмите «Открыть в Telegram»: Telegram Desktop сам добавит его в настройки. Телефон в той же сети подключается по QR-коду. Автозапуск включит прокси при входе в Windows." },
    Step { tab: Some(Tab::Services), title: "Сервисы", text: "ChatGPT, Gemini и другие сами закрыли доступ из России, тут запрет не поможет. Эта вкладка направляет их через обратные прокси с помощью файла hosts." },
    Step { tab: Some(Tab::Games), title: "Игры", text: "Заблокированную игру пустите через запрет, незаблокированную напрямую, чтобы обход не трогал её пинг. Игра всё равно не подключается? Нажмите «Проверить связь», потом в карточке игры «Проверить подсети»." },
    Step { tab: Some(Tab::Split), title: "Сплит", text: "Свои правила для сайтов, стран и программ: что пускать через запрет, а что напрямую. Можно вставить сразу целый список. Домен охватывает все поддомены." },
    Step { tab: Some(Tab::Diag), title: "Диагностика", text: "Сайт не открывается? Впишите его адрес: программа найдёт, что мешает, и предложит кнопку, которая это чинит. Здесь же включается шифрованный DNS и проверяется, не подменяет ли провайдер обычный." },
    Step { tab: Some(Tab::Evolve), title: "Эволюция", text: "Сам ищет новую стратегию под вашего провайдера: скрещивает и мутирует лучшие. Видно, кто от кого произошёл и что поменялось. Это долго, удобно запустить на ночь." },
    Step { tab: Some(Tab::Updates), title: "Обновления", text: "Новые версии самого Пипо Алексея, запрета (Flowseal и стратегий kinlay0), прокси Telegram и списков блокировок. Когда что-то вышло, на пункте меню появится точка." },
    Step { tab: None, title: "Значок в трее", text: "Крестик не закрывает Пипо Алексея, а прячет его в трей, к часам. Правая кнопка по значку включает и выключает запрет и прокси Telegram, «Выход» там же закрывает программу совсем." },
    Step { tab: Some(Tab::Settings), title: "Готово", text: "Здесь можно выбрать тёмную или светлую тему, масштаб интерфейса и пройти этот гайд ещё раз. Начать стоит с «Пульта»: выбрать стратегию и запустить запрет." },
];

pub fn tour_tab(i: usize) -> Option<Tab> {
    TOUR.get(i).and_then(|s| s.tab)
}

// ---------- раскладка ----------

pub const GAP: f32 = 16.0;

/// Карточка: фон под содержимым, которое рисует f(app, ui, x, y, w) и возвращает свой низ.
pub fn card(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32, f: impl FnOnce(&mut App, &mut Ui, i32, i32, i32) -> i32) -> i32 {
    let pad = ui.px(20.0);
    let idx = ui.begin_card();
    let bottom = f(app, ui, x + pad, y + pad, w - 2 * pad);
    let r = Rect::new(x, y, w, bottom - y + pad);
    ui.end_card(idx, r);
    r.b()
}

/// Две карточки рядом с общей нижней границей; в узком окне — одна под другой.
#[allow(clippy::too_many_arguments)]
pub fn card_pair(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32, left: fn(&mut App, &mut Ui, i32, i32, i32) -> i32, right: fn(&mut App, &mut Ui, i32, i32, i32) -> i32) -> i32 {
    let gap = ui.px(GAP);
    if !two_cols(ui, w) {
        let y = card(app, ui, x, y, w, left) + gap;
        return card(app, ui, x, y, w, right);
    }
    let pad = ui.px(20.0);
    let (c, _) = cols2(ui, w);
    let x2 = x + c + gap;
    let li = ui.begin_card();
    let a = left(app, ui, x + pad, y + pad, c - 2 * pad);
    let ri = ui.begin_card();
    let b = right(app, ui, x2 + pad, y + pad, c - 2 * pad);
    let h = a.max(b) + pad - y;
    ui.end_card(li, Rect::new(x, y, c, h));
    ui.end_card(ri, Rect::new(x2, y, c, h));
    y + h
}

/// Заголовок карточки (15 px) и необязательная подпись мельче справа. Возвращает низ.
pub fn title(ui: &mut Ui, x: i32, y: i32, text: &str, sub: &str) -> i32 {
    let f = ui.font(15.0, true);
    let w = ui.text(x, y, f, ui.th.text, text);
    if !sub.is_empty() {
        let fs = ui.font(13.0, false);
        ui.text(x + w + ui.px(8.0), y + (ui.lh(f) - ui.lh(fs)) / 2, fs, ui.th.faint, sub);
    }
    y + ui.lh(f) + ui.px(4.0)
}

/// Подсказка серым мелким текстом с переносом. Возвращает низ (с отступом снизу).
pub fn hint(ui: &mut Ui, x: i32, y: i32, w: i32, text: &str) -> i32 {
    let f = ui.font(13.0, false);
    y + ui.px(4.0) + ui.para(x, y + ui.px(4.0), w, f, ui.th.muted, text) + ui.px(12.0)
}

/// Подпись поля (12 px, бледная).
pub fn label(ui: &mut Ui, x: i32, y: i32, text: &str) -> i32 {
    let f = ui.font(12.0, false);
    ui.text(x, y, f, ui.th.faint, text);
    y + ui.lh(f) + ui.px(8.0)
}

/// Вступление вкладки: заголовок и абзац.
pub fn intro(ui: &mut Ui, x: i32, y: i32, w: i32, h: &str, p: &str) -> i32 {
    let f = ui.font(20.0, true);
    ui.text(x, y, f, ui.th.text, h);
    let mut y = y + ui.lh(f) + ui.px(4.0);
    if !p.is_empty() {
        let fp = ui.font(14.0, false);
        y += ui.para(x, y, w.min(ui.px(720.0)), fp, ui.th.muted, p);
    }
    y
}

/// Таблица «ключ — значение» (как dl.kv).
pub fn kv(ui: &mut Ui, x: i32, y: i32, w: i32, rows: &[(&str, String)]) -> i32 {
    let f = ui.font(13.0, false);
    let kw = rows.iter().map(|(k, _)| ui.tw(f, k)).max().unwrap_or(0) + ui.px(16.0);
    let mut y = y + ui.px(12.0);
    for (k, v) in rows {
        ui.text(x, y, f, ui.th.text, k);
        let h = ui.para(x + kw, y, w - kw, f, ui.th.muted, v);
        y += h.max(ui.lh(f)) + ui.px(4.0);
    }
    y
}

/// Баннер внутри страницы (полоса с фоном).
pub fn inline_banner(ui: &mut Ui, x: i32, y: i32, w: i32, text: &str, bg: Color) -> i32 {
    let f = ui.font(13.0, false);
    let inner = w - ui.px(32.0);
    let h = ui.para_h(inner, f, text) + ui.px(24.0);
    let r = Rect::new(x, y, w, h);
    ui.rrect(r, 12.0, bg, Some(ui.th.line));
    let under = ui.under;
    ui.under = bg.over(under);
    ui.para(x + ui.px(16.0), y + ui.px(12.0), inner, f, ui.th.text, text);
    ui.under = under;
    r.b()
}

/// Две колонки: ширины.
pub fn cols2(ui: &Ui, w: i32) -> (i32, i32) {
    let gap = ui.px(GAP);
    if w < ui.px(760.0) {
        (w, w)
    } else {
        ((w - gap) / 2, (w - gap) / 2)
    }
}

pub fn two_cols(ui: &Ui, w: i32) -> bool {
    w >= ui.px(760.0)
}

pub use crate::core::plural;

pub fn nets(n: usize) -> &'static str {
    plural(n, "подсеть", "подсети", "подсетей")
}

pub fn domains(n: usize) -> &'static str {
    plural(n, "домен", "домена", "доменов")
}

/// 12345 → «12 345».
pub fn fmt(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push('\u{202F}');
        }
        out.push(ch);
    }
    out
}

/// Дата и время по метке: «09.12.2026 15:30».
pub fn when(ts: f64) -> String {
    let (d, m, y, h, mi) = crate::core::local_from_unix(ts);
    format!("{d:02}.{m:02}.{y} {h:02}:{mi:02}")
}

/// Ряд кнопок слева направо с переносом. items: (ключ, подпись, вид, доступна).
pub struct Row {
    pub x0: i32,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Row {
    pub fn new(ui: &Ui, x: i32, y: i32, w: i32) -> Self {
        let _ = ui;
        // высоту задают сами элементы: заранее взятая высота кнопки раздувала первую строку
        Row { x0: x, x, y, w, h: 0 }
    }
    /// Место под элемент шириной iw (перенос, если не влезает).
    pub fn place(&mut self, ui: &Ui, iw: i32, ih: i32) -> (i32, i32) {
        if self.x > self.x0 && self.x + iw > self.x0 + self.w {
            self.x = self.x0;
            self.y += self.h + ui.px(8.0);
            self.h = 0;
        }
        let at = (self.x, self.y);
        self.x += iw + ui.px(8.0);
        self.h = self.h.max(ih);
        at
    }
    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }
}

/// Для чего этот VPN: выбирает пользователь. → где стоит переключатель
pub fn vpn_kind(app: &mut App, ui: &mut Ui, x: i32, y: i32, vpn: &Vpn, small: bool) -> Rect {
    let now = if app.settings.vpns.is_work(vpn) { "work" } else { "net" };
    let (r, v) = ui.seg_sized(id2(id("vpn-kind"), &vpn.id), x, y, &VPN_KINDS, now, true, small);
    if let Some(v) = v {
        app.mark_vpn(vpn.clone(), v == "work");
    }
    r
}

pub const VPN_KINDS: [(&str, &str); 2] = [("net", "Для выхода в сеть"), ("work", "Рабочий")];

/// Кнопка в ряду.
pub fn row_btn(ui: &mut Ui, row: &mut Row, key: crate::ui::ui::Id, label: &str, kind: crate::ui::ui::Btn, enabled: bool) -> bool {
    let small = false;
    let (x, y) = row.place(ui, ui.btn_w(label, small), ui.btn_h(small));
    ui.button(key, x, y, label, kind, enabled, small).1
}

/// Журнал фоновой задачи: заголовок, прогресс, строки (прокрутка, прилипает к концу).
pub fn job_console(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32, job: &Job) -> i32 {
    use crate::core::jobs::{Level, State as JState};
    card(app, ui, x, y, w, |_, ui, x, y, w| {
        let th = ui.th;
        let g = job.lock();
        let running = g.state == JState::Running;
        let suffix = match g.state {
            JState::Running => "…",
            JState::Done => ": готово",
            JState::Error => ": ошибка",
        };
        let y = title(ui, x, y, &format!("{}{}", g.kind.title(), suffix), "");
        let pw = ui.px(200.0);
        ui.progress(Rect::new(x + w - pw, y - ui.px(16.0), pw, ui.px(6.0)), if running { g.progress } else { Some(1.0) });
        let f = ui.mono(12.0);
        let lh = ui.lh(f) + ui.px(2.0);
        let view = Rect::new(x, y + ui.px(8.0), w, ui.px(300.0).min(lh * g.log.len().max(3) as i32 + ui.px(20.0)));
        ui.rrect(view, 8.0, th.sunk, Some(th.line));
        let content = g.log.len() as i32 * lh + ui.px(20.0);
        let key = crate::ui::ui::id2(crate::ui::ui::id("job-console"), &job.id().to_string());
        let mkey = crate::ui::ui::id2(key, "max");
        let prev_max = *ui.st.scroll.get(&mkey).unwrap_or(&0);
        let prev = *ui.st.scroll.get(&key).unwrap_or(&i32::MAX);
        if prev >= prev_max {
            ui.set_scroll(key, i32::MAX);
        }
        let off = (*ui.st.scroll.get(&key).unwrap_or(&0)).clamp(0, (content - view.h).max(0));
        ui.push_clip(view.inset(ui.px(1.0)));
        let under = ui.under;
        ui.under = th.sunk;
        let first = (off - ui.px(10.0)).max(0) / lh;
        for (i, l) in g.log.iter().enumerate().skip(first as usize) {
            let ly = view.y + ui.px(10.0) + i as i32 * lh - off;
            if ly > view.b() {
                break;
            }
            let c = match l.level {
                Level::Ok => th.green,
                Level::Warn => th.text,
                Level::Error => th.red,
                Level::Debug => th.faint,
                Level::Info => th.muted,
            };
            let (_, _, _, h, mi) = crate::core::local_from_unix(l.t);
            let s = format!("{h:02}:{mi:02}:{:02}  {}", (l.t as i64).rem_euclid(60), l.text);
            ui.text(view.x + ui.px(12.0), ly, f, c, &s);
        }
        ui.under = under;
        ui.pop_clip();
        drop(g);
        ui.scrollbar(key, view, content);
        ui.set_scroll(mkey, (content - view.h).max(0));
        view.b()
    })
}

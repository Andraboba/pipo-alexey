//! «Связь с серверами Amazon» на вкладке «Игры»: не обрывает ли провайдер игровой трафик и помогает ли запрет.

use crate::app::{App, Tab};
use crate::core::gamelink::{Cover, Flow, Report, Setup, Verdict, PACKETS, WARMUP};
use crate::core::jobs::{Job, Output, State as JState};
use crate::core::{api, zapret};
use crate::ui::gfx::{Color, Icon, Rect};
use crate::ui::theme::Theme;
use crate::ui::ui::{id, id2, Btn, Ui};

use super::{hint, title, when, Row};

#[derive(Default)]
pub struct State {
    /// последняя проверка: другая задача её не стирает
    job: Option<Job>,
    /// проверка пошла сама, после кнопки-починки
    after_fix: bool,
}

/// Что сделает кнопка рядом с итогом.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fix {
    /// прикрыть игры запретом и проверить ещё раз
    Cover,
    Open(Tab),
}

#[derive(Debug, PartialEq, Eq)]
struct Say {
    title: &'static str,
    body: String,
    fix: Option<(&'static str, Fix)>,
}

fn text(title: &'static str, body: impl Into<String>, fix: Option<(&'static str, Fix)>) -> Say {
    Say { title, body: body.into(), fix }
}

const CUT: &str = "Провайдер обрывает связь с Amazon";
const UNCOVERED: &str = "Запрет работает, но игры не прикрывает";
const LOOK_FURTHER: &str = "Выберите в её карточке «Через запрет» и нажмите «Проверить подсети»";
const PANEL: Option<(&str, Fix)> = Some(("Открыть «Пульт»", Fix::Open(Tab::Panel)));
const UPDATES: Option<(&str, Fix)> = Some(("Открыть «Обновления»", Fix::Open(Tab::Updates)));

/// Итог человеческими словами и что нажать. after_fix — проверяем после кнопки-починки: второй раз её не предлагаем.
fn say(r: &Report, z: &zapret::Status, after_fix: bool) -> Say {
    let covered = r.cover == Cover::On;
    let silent = r.silent();
    match r.verdict() {
        Verdict::Cut { after, always, fake_helps } => cut(r, z, after_fix, always.then_some(after), fake_helps),
        Verdict::Reaches if !silent.is_empty() => {
            let verb = if silent.len() == 1 { "отвечает" } else { "отвечают" };
            let body = format!("Не {verb} {}, даже с пробным обходом. Если игра идёт именно там, может помочь VPN. С остальными серверами связь держится", silent.join(" и "));
            text("Часть серверов Amazon не отвечает", body, None)
        }
        Verdict::Reaches if covered && after_fix => {
            let go = if r.vpn { "Можно выключить VPN и зайти в игру" } else { "Зайдите в игру заново" };
            text("Помогло: связь с Amazon держится", format!("{go}. Не подключается? {LOOK_FURTHER}"), None)
        }
        Verdict::Reaches if covered => text("Связь с Amazon держится", format!("Запрет прикрывает эти серверы. Игра всё равно не подключается? {LOOK_FURTHER}"), None),
        // запрет работает, но, судя по настройкам, не прикрывает. Он мог остаться со старыми — о провайдере молчим
        Verdict::Reaches if r.setup.running => text("Связь с Amazon держится", "Игра всё равно не подключается? Нажмите в её карточке «Проверить подсети»", None),
        Verdict::Reaches => {
            text("Провайдер не обрывает связь с Amazon", "Играм на этих серверах обход сейчас не нужен. Игра всё равно не подключается? Нажмите в её карточке «Проверить подсети»", None)
        }
        Verdict::Lossy => {
            let body = format!("Потерялось {}% ответов. На блокировку не похоже: чаще виноват Wi-Fi или загрузка в фоне. Остановите загрузки и повторите", r.loss());
            text("Связь с Amazon есть, но с потерями", body, None)
        }
        Verdict::Lost => text("Интернет пропал во время проверки", "Все серверы замолчали разом. Подождите минуту и проверьте ещё раз", None),
        Verdict::Silent if r.vpn => {
            text("Проверить мимо VPN не вышло", "Похоже, VPN ничего не выпускает мимо себя. Выключите его и проверьте ещё раз. Если VPN у вас нет, проверьте, открываются ли сайты", None)
        }
        Verdict::Silent if covered => {
            text("Серверы Amazon не ответили", "Помешать мог и сам запрет. Остановите его на «Пульте» и проверьте ещё раз: станет ясно, дело в нём или в связи", PANEL)
        }
        Verdict::Silent => {
            text("Серверы Amazon не ответили", "Проверьте, открываются ли сайты. Если да, проверку мог не пустить роутер, антивирус или провайдер. Сама игра при этом может работать", None)
        }
    }
}

/// Связь обрывается: почему запрет её не удержал и что включить. after — номер пакета, после которого тишина;
/// None — рвутся не все разговоры.
fn cut(r: &Report, z: &zapret::Status, after_fix: bool, after: Option<usize>, fake_helps: bool) -> Say {
    let filter = z.game_filter.mode.as_str();
    let udp = matches!(filter, "all" | "udp");
    // «Никакие» мог выбрать сам человек: молча не меняем
    let list = if z.ipset_mode == "none" && z.lists_problem.is_none() { ". Режим IPSet станет «По списку»" } else { "" };
    let cities = r.cut_cities().join(" и ");
    let kinlay = z.strategy.as_deref().is_some_and(|s| s.ends_with(zapret::KINLAY_TAG));
    match r.cover {
        Cover::Stopped => {
            let (title, how) = match after {
                None if !cities.is_empty() => ("Связь с частью серверов Amazon рвётся", format!("{cities}: связь обрывается, игра там зависнет")),
                None => ("Связь с Amazon то держится, то рвётся", "Обрывается часть соединений: игра то подключается, то зависает на загрузке".into()),
                Some(0) => (CUT, "Сервер не отвечает совсем".into()),
                Some(_) => (CUT, "Сервер сначала отвечает, потом пропадает. Так игра зависает на загрузке".into()),
            };
            if !z.exists {
                return text(title, format!("{how}. Нужен запрет: установите его во вкладке «Обновления»"), UPDATES);
            }
            if z.service.is_none() {
                return text(title, format!("{how}. Служба запрета не установлена. Выберите на «Пульте» стратегию и нажмите «Установить службу»"), PANEL);
            }
            // из посторонней папки: кнопка молча перевела бы службу на наш набор и списки
            if z.lists_problem.is_some() && !kinlay {
                return text(title, format!("{how}. Служба берёт списки не из программы. Что с этим сделать, написано на «Пульте»"), PANEL);
            }
            let trial = if fake_helps { "С пробным обходом связь держится, запрет должен помочь" } else { "Пробный обход связь не удержал, но у запрета может получиться" };
            let label = match filter {
                "all" | "udp" => "Запустить запрет",
                "tcp" => "Запустить запрет с TCP + UDP",
                _ => "Включить запрет и игровой фильтр",
            };
            text(title, format!("{how}. {trial}{list}"), Some((label, Fix::Cover)))
        }
        Cover::On if !fake_helps && !cities.is_empty() => {
            text("Связь с частью серверов Amazon рвётся", format!("{cities}: связь обрывается даже с обходом. Если игра идёт именно там, может помочь VPN"), None)
        }
        Cover::On if !fake_helps => {
            text("Обход не удержал связь с Amazon", "Провайдер обрывает её и с запретом. Другая стратегия вряд ли поможет: все прикрывают игры почти одинаково. Остаётся VPN", None)
        }
        // zapret 1: команду для него программа не соберёт, и на «Пульте» выбрать нечего
        _ if !z.exists => text(CUT, "Настроить этот запрет отсюда нельзя. Установите или обновите его во вкладке «Обновления»", UPDATES),
        // остановить такой запрет программа может, а запустить заново — нет; у службы рядом своя стратегия
        _ if z.service.as_deref() != Some("running") => {
            let start = if z.service.is_none() { ", установите службу и запустите её" } else { " и запустите службу" };
            text(CUT, format!("Запрет запущен из .bat-файла, настроить его отсюда нельзя. На «Пульте» остановите его{start}. Потом проверьте ещё раз"), PANEL)
        }
        // у службы чужие списки, а если она из посторонней папки, то и чужой фильтр: по нашим причину не узнать
        c if z.lists_problem.is_some() && (matches!(c, Cover::NotListed | Cover::Excluded) || !kinlay) => {
            text(UNCOVERED, "Провайдер обрывает связь с Amazon, а служба берёт списки не из программы. Что с этим сделать, написано на «Пульте»", PANEL)
        }
        // порты вписал сам человек: молча их не меняем
        Cover::NoFilter if udp => text(CUT, "В игровом фильтре свои порты, порта проверки 7770 среди них нет. Прикрыта ли ваша игра, эта проверка не скажет", None),
        Cover::NoFilter if filter == "tcp" => {
            text(UNCOVERED, format!("Провайдер обрывает связь с Amazon. Игровой фильтр сейчас «Только TCP», а игры идут по UDP{list}"), Some(("Включить TCP + UDP", Fix::Cover)))
        }
        Cover::NoFilter => {
            text(UNCOVERED, format!("Провайдер обрывает связь с Amazon, а игровой фильтр выключен. Включу его и перезапущу запрет{list}"), Some(("Включить игровой фильтр", Fix::Cover)))
        }
        Cover::NotListed if z.ipset_mode == "none" => {
            text(UNCOVERED, "Провайдер обрывает связь с Amazon, а режим IPSet стоит «Никакие». Включу «По списку» и перезапущу запрет", Some(("Включить список IPSet", Fix::Cover)))
        }
        Cover::NotListed => {
            text(UNCOVERED, "Провайдер обрывает связь с Amazon, а в списке IPSet этих адресов нет. Обновите списки и проверьте ещё раз", UPDATES)
        }
        Cover::Excluded => {
            text(UNCOVERED, "Провайдер обрывает связь с Amazon, а эти адреса идут напрямую. Найдите в «Сплите» страну, подсеть или игру «Напрямую», уберите её или смените маршрут и проверьте ещё раз", Some(("Открыть «Сплит»", Fix::Open(Tab::Split))))
        }
        Cover::On if after_fix => {
            text("Запрет не удержал связь с Amazon", "Пробный обход её держит, а запрет нет. Смените на «Пульте» стратегию, перезапустите запрет и проверьте ещё раз", PANEL)
        }
        Cover::On => {
            text("Запрет работает, но связь обрывается", "Возможно, запрет работает со старыми настройками. Перезапущу его и проверю ещё раз", Some(("Перезапустить запрет", Fix::Cover)))
        }
    }
}

/// Запрет с тех пор включили, выключили или перенастроили: итог уже не про то, что сейчас. Если он стоял и стоит,
/// связь идёт мимо него, и его настройки ни на что не влияют.
fn outdated(r: &Report, z: &zapret::Status) -> bool {
    let now = Setup::of(z);
    (r.setup.running || now.running) && r.setup != now
}

pub fn draw(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let th = ui.th;
    let f = ui.font(13.0, false);
    let y = title(ui, x, y, "Связь с серверами Amazon", "");
    let y = hint(ui, x, y - ui.px(4.0), w, "На них идут гонки iRacing и матчи Fortnite. Проверю без запуска игры, не обрывает ли провайдер связь. У CS2 и Dota 2 серверы свои, вывод не про них");
    // после ошибки (компьютер уснул посреди проверки) в задаче остаётся начало отчёта, а его провайдер пропускает всегда
    let job = app.link.job.clone().filter(|j| !j.cancelled() && j.state() != JState::Error);
    let running = job.as_ref().filter(|j| j.state() == JState::Running);
    let report = job.as_ref().and_then(|j| if let Some(Output::GameLink(r)) = &j.lock().result { Some(r.clone()) } else { None });
    let (fixing, checking) = (app.is_busy("cover-games"), running.is_some() || app.is_busy("game-link"));
    if !fixing && !checking && report.is_none() {
        return buttons(app, ui, x, y, w, None, ("Проверить связь", Btn::Solid));
    }
    ui.hline(x, y + ui.px(4.0), w, th.line);
    let mut y = y + ui.px(20.0);
    if fixing {
        y = title(ui, x, y, "Запускаю запрет", "");
        return y + ui.para(x, y, w, f, th.muted, "Потом проверю связь ещё раз");
    }
    if checking {
        let (t, b) = if app.link.after_fix {
            ("Запрет запущен, проверяю ещё раз", "15–30 секунд. Если связь не удержится, подскажу, что делать дальше")
        } else {
            ("Проверяю связь", "15–30 секунд. Запрет и игры работают как обычно")
        };
        y = title(ui, x, y, t, "");
        y += ui.para(x, y, w, f, th.muted, b) + ui.px(12.0);
        // на это место попадает второй щелчок двойного по «Проверить ещё раз»
        let ready = running.is_some_and(|j| crate::core::now() - j.lock().started > 0.5);
        if ui.button(id("link-stop"), x, y, "Остановить", Btn::Normal, ready, false).1 {
            running.inspect(|j| j.cancel());
        }
        return strips(ui, x, y + ui.btn_h(false) + ui.px(16.0), w, report.filter(|_| running.is_some()).as_deref(), true);
    }
    // «Подбор» и «Эволюция» меняют запрет на время, а в конце вернут как было: пока идёт задача, судим по тому, что было до неё
    let before = app.before_job.clone().filter(|_| app.job_running());
    let (Some(r), Some(z)) = (report, before.or_else(|| app.status.as_ref().map(|s| s.zapret.clone()))) else { return y };
    let relisted = r.setup.running && app.split.as_ref().and_then(|s| s.applied_at).is_some_and(|t| t > r.at);
    let old = relisted || outdated(&r, &z);
    let s = if old {
        let why = match (r.setup.running, Setup::of(&z).running) {
            (true, false) => "Запрет с тех пор остановился",
            (false, true) => "Запрет с тех пор включили",
            _ => "Настройки запрета с тех пор изменились",
        };
        text("Проверка устарела", format!("{why}. Проверьте ещё раз"), None)
    } else {
        say(&r, &z, app.link.after_fix)
    };
    let silent = r.verdict() == Verdict::Silent;
    if r.vpn && !old && !silent && r.verdict() != Verdict::Lost {
        y += ui.para(x, y, w, f, th.text, "Похоже, при проверке был включён VPN. Без него было бы так:") + ui.px(4.0);
    }
    y = title(ui, x, y, s.title, "");
    y += ui.para(x, y, w, f, th.muted, &s.body) + ui.px(12.0);
    // при VPN игры и так идут: чинить не срочно
    let fix = s.fix.map(|(label, fix)| (label, fix, if r.vpn { Btn::Normal } else { Btn::Solid }));
    y = buttons(app, ui, x, y, w, fix, ("Проверить ещё раз", if old { Btn::Solid } else { Btn::Normal })) + ui.px(16.0);
    let mut foot = format!("Проверено {}", when(r.at));
    if !old && !silent {
        y = strips(ui, x, y, w, Some(&r), false) + ui.px(8.0);
        let ping = r.servers.iter().map(|s| s.ping().map_or(format!("{} не ответил", s.city), |ms| format!("{} {ms} мс", s.city)));
        foot += &format!(". Пинг: {}", ping.collect::<Vec<_>>().join(", "));
        if !r.unknown.is_empty() {
            foot += &format!(". Не проверено, адрес не нашёлся: {}", r.unknown.join(", "));
        }
    }
    let fs = ui.font(12.0, false);
    y + ui.para(x, y, w, fs, th.faint, &foot)
}

/// Кнопка-починка, если есть что чинить, и кнопка проверки.
fn buttons(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32, fix: Option<(&str, Fix, Btn)>, (check, kind): (&str, Btn)) -> i32 {
    let busy = app.job_running();
    let mut row = Row::new(ui, x, y, w);
    if let Some((label, fix, kind)) = fix {
        let (bx, by) = row.place(ui, ui.btn_w(label, false), ui.btn_h(false));
        if ui.button(id("link-fix"), bx, by, label, kind, !busy || matches!(fix, Fix::Open(_)), false).1 {
            match fix {
                Fix::Open(tab) => app.go(tab),
                Fix::Cover => app.run("cover-games", api::cover_games, |app, (z, on)| {
                    app.set_zapret(z);
                    app.restart_needed = false;
                    app.toast(if on.is_empty() { "Запрет запущен".into() } else { format!("Запрет запущен. Включено: {}", on.join(", ")) });
                    start(app, true);
                }),
            }
        }
    }
    let (bx, by) = row.place(ui, ui.icon_btn_w(check, false), ui.btn_h(false));
    // запрет ещё работает со старыми настройками: проверили бы не то, что включено
    let wait = app.restart_needed;
    if ui.icon_button(id("link-run"), bx, by, Icon::Check, check, kind, !busy && !wait, false).1 {
        start(app, false);
    }
    if !wait {
        return row.bottom();
    }
    let f = ui.font(13.0, false);
    let y = row.bottom() + ui.px(8.0);
    y + ui.para(x, y, w, f, ui.th.muted, "Сначала перезапустите запрет: он работает со старыми настройками")
}

fn start(app: &mut App, after_fix: bool) {
    app.link = State { job: None, after_fix };
    app.run("game-link", api::game_link, |app, j| {
        app.link.job = Some(j.clone());
        app.watch(j);
    });
}

/// Полосы пакетов: на какие сервер ответил, а на какие нет. Пробный обход показываем, только когда без него рвётся.
fn strips(ui: &mut Ui, x: i32, y: i32, w: i32, r: Option<&Report>, running: bool) -> i32 {
    let th = ui.th;
    let f = ui.font(12.0, false);
    let (cs, step, lw, lh) = (ui.px(12.0), ui.px(14.0), ui.px(108.0), ui.lh(f));
    let cut = r.map(Report::verdict).and_then(|v| if let Verdict::Cut { after, .. } = v { Some(after) } else { None }).filter(|_| !running);
    let heard: Vec<_> = r.iter().flat_map(|r| &r.servers).filter(|s| s.ping().is_some()).collect();
    let mut rows = vec![(r.map_or("", |r| if r.vpn { "Без VPN" } else { "Сейчас" }), heard.iter().flat_map(|s| &s.plain).collect::<Vec<_>>())];
    if cut.is_some() {
        rows.push(("Пробный обход", heard.iter().map(|s| &s.faked).collect()));
    }
    // в узком окне подпись встаёт над полосой
    let side = w >= lw + step * PACKETS as i32;
    let (sx, step) = if side { (x + lw, step) } else { (x, step.min(w / PACKETS as i32)) };
    let cs = cs.min(step - ui.px(2.0));
    let square = |ui: &mut Ui, x: i32, y: i32, c: Cell| ui.rrect(Rect::new(x, y + (lh - cs) / 2, cs, cs), 3.0, c.color(&th), None);
    let mut y = y;
    let mut seen = Vec::new();
    for (i, (name, flows)) in rows.iter().enumerate() {
        ui.text(x, y, f, th.muted, name);
        if !side {
            y += lh + ui.px(4.0);
        }
        for p in 0..PACKETS {
            let c = cell(flows, p, running);
            square(ui, sx + p as i32 * step, y, c);
            seen.push(c);
        }
        if let (0, Some(after)) = (i, cut) {
            let tip = if after == 0 { "Ни одного ответа".into() } else { format!("Связь пропадает после {after}-го пакета из {PACKETS}") };
            ui.tooltip(id2(id("link-strip"), name), Rect::new(sx, y, step * PACKETS as i32, lh), &tip);
        }
        y += lh + ui.px(8.0);
    }
    // пока идёт проверка или всё проходит, объяснять цвета незачем
    if running || !seen.iter().any(|c| matches!(c, Cell::Partly | Cell::Lost)) {
        return y - ui.px(8.0);
    }
    let mut lx = sx;
    for (c, l) in [(Cell::Got, "проходит"), (Cell::Partly, "частично"), (Cell::Lost, "не проходит")] {
        if seen.contains(&c) {
            square(ui, lx, y, c);
            lx += cs + ui.px(6.0);
            lx += ui.text(lx, y, f, th.muted, l) + ui.px(16.0);
        }
    }
    y + lh
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cell {
    Got,
    Partly,
    Lost,
    /// ещё не отправлен, ещё в пути или не в счёт: первые пакеты сервер пропускает, пока летят подделки
    Quiet,
}

impl Cell {
    fn color(self, th: &Theme) -> Color {
        match self {
            Cell::Got => th.green,
            Cell::Partly => th.green.with_alpha(0.4),
            Cell::Lost => th.red,
            Cell::Quiet => th.line2,
        }
    }
}

/// Что стало с пакетом номер i во всех разговорах сразу.
fn cell(flows: &[&Flow], i: usize, running: bool) -> Cell {
    let answers: Vec<bool> = flows.iter().filter_map(|f| f.get(i)).map(Option::is_some).collect();
    let got = answers.iter().filter(|a| **a).count();
    // ответ мог ещё не прийти, а в начале его может и не быть
    let early = i < WARMUP || running && flows.iter().any(|f| f.len() < i + 4);
    match got {
        0 if answers.is_empty() || early => Cell::Quiet,
        0 => Cell::Lost,
        n if n == answers.len() || early => Cell::Got,
        _ => Cell::Partly,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::gamelink::Server;
    use crate::core::jobs::Kind;
    use crate::ui::gfx::{Cmd, Fonts};
    use crate::ui::ui::{Input, Persist};
    use std::sync::Arc;
    use std::time::Duration;

    fn flow(answered: usize) -> Flow {
        (0..PACKETS).map(|i| (i < answered).then_some(Duration::from_millis(24))).collect()
    }

    fn report(plain: usize, faked: usize, cover: Cover, z: &zapret::Status) -> Report {
        let servers = vec![Server { city: "Франкфурт", plain: vec![flow(plain); 2], faked: flow(faked) }; 3];
        Report { servers, unknown: Vec::new(), setup: Setup::of(z), cover, online: true, vpn: false, at: 0.0 }
    }

    fn zapret(service: Option<&str>, filter: &str, ipset: &str) -> zapret::Status {
        let game_filter = zapret::GameFilter { mode: filter.into(), ..Default::default() };
        zapret::Status { exists: true, service: service.map(Into::into), game_filter, ipset_mode: ipset.into(), ..Default::default() }
    }

    /// Запрет запущен двойным щелчком по .bat, службы нет.
    fn bat(filter: &str) -> zapret::Status {
        zapret::Status { winws_running: true, ..zapret(None, filter, "loaded") }
    }

    fn foreign(filter: &str) -> zapret::Status {
        zapret::Status { lists_problem: Some("служба берёт списки из C:\\Other\\lists".into()), ..zapret(Some("running"), filter, "loaded") }
    }

    #[test]
    fn result_goes_stale_when_zapret_changes() {
        let was = zapret(Some("running"), "all", "loaded");
        let r = report(PACKETS, PACKETS, Cover::On, &was);
        for (name, now, want) in [
            ("ничего не меняли", was, false),
            ("тот же запрет, запущенный из .bat", bat("all"), false),
            ("остановили", zapret(Some("stopped"), "all", "loaded"), true),
            ("выключили фильтр", zapret(Some("running"), "disabled", "loaded"), true),
            ("оставили в фильтре только TCP", zapret(Some("running"), "tcp", "loaded"), true),
            ("выключили список IPSet", zapret(Some("running"), "all", "none"), true),
            ("сменили стратегию", zapret::Status { strategy: Some("general (ALT2)".into()), ..zapret(Some("running"), "all", "loaded") }, true),
        ] {
            assert_eq!(outdated(&r, &now), want, "{name}");
        }
        // запрет стоял и стоит: его настройки на связь не влияют
        let r = report(25, PACKETS, Cover::Stopped, &zapret(None, "disabled", "none"));
        assert!(!outdated(&r, &zapret(Some("stopped"), "all", "loaded")));
        assert!(outdated(&r, &zapret(Some("running"), "all", "loaded")));
    }

    /// Каждое состояние: что случилось и какая кнопка это чинит.
    #[test]
    fn every_result_says_what_to_do() {
        const ALL: usize = PACKETS;
        let (off, on) = (Some("stopped"), Some("running"));
        for (plain, faked, cover, z, after_fix, title, fix) in [
            (25, ALL, Cover::Stopped, zapret(off, "all", "loaded"), false, CUT, Some("Запустить запрет")),
            (25, ALL, Cover::Stopped, zapret(off, "disabled", "loaded"), false, CUT, Some("Включить запрет и игровой фильтр")),
            (25, ALL, Cover::Stopped, zapret(off, "disabled", "none"), false, CUT, Some("Включить запрет и игровой фильтр")), // Flowseal из коробки
            (25, 25, Cover::Stopped, zapret(off, "disabled", "none"), false, CUT, Some("Включить запрет и игровой фильтр")),
            (25, 25, Cover::Stopped, zapret(off, "all", "loaded"), false, CUT, Some("Запустить запрет")),
            (25, ALL, Cover::Stopped, zapret(off, "tcp", "none"), false, CUT, Some("Запустить запрет с TCP + UDP")),
            (25, ALL, Cover::Stopped, zapret::Status { exists: false, ..zapret(None, "disabled", "any") }, false, CUT, Some("Открыть «Обновления»")),
            (25, ALL, Cover::Stopped, zapret(None, "all", "loaded"), false, CUT, Some("Открыть «Пульт»")),
            (25, ALL, Cover::NoFilter, zapret(on, "disabled", "loaded"), false, UNCOVERED, Some("Включить игровой фильтр")),
            (25, ALL, Cover::NoFilter, zapret(on, "disabled", "none"), false, UNCOVERED, Some("Включить игровой фильтр")),
            (25, ALL, Cover::NoFilter, zapret(on, "tcp", "none"), false, UNCOVERED, Some("Включить TCP + UDP")),
            (25, ALL, Cover::NoFilter, zapret(on, "udp", "loaded"), false, CUT, None), // свои порты
            (25, ALL, Cover::NotListed, zapret(on, "all", "none"), false, UNCOVERED, Some("Включить список IPSet")),
            (25, ALL, Cover::NotListed, zapret(on, "all", "loaded"), false, UNCOVERED, Some("Открыть «Обновления»")),
            (25, ALL, Cover::Excluded, zapret(on, "all", "loaded"), false, UNCOVERED, Some("Открыть «Сплит»")),
            (25, ALL, Cover::On, zapret(on, "all", "loaded"), false, "Запрет работает, но связь обрывается", Some("Перезапустить запрет")),
            (25, ALL, Cover::On, zapret(on, "all", "loaded"), true, "Запрет не удержал связь с Amazon", Some("Открыть «Пульт»")),
            (25, 25, Cover::On, zapret(on, "all", "loaded"), true, "Обход не удержал связь с Amazon", None),
            (ALL, ALL, Cover::On, zapret(on, "all", "loaded"), true, "Помогло: связь с Amazon держится", None),
            (ALL, ALL, Cover::On, zapret(on, "all", "loaded"), false, "Связь с Amazon держится", None),
            // запрет работает, но, судя по настройкам, не прикрывает: может, он ещё со старыми — про «не обрывает» молчим
            (ALL, ALL, Cover::NoFilter, zapret(on, "disabled", "loaded"), false, "Связь с Amazon держится", None),
            (ALL, ALL, Cover::Stopped, zapret(off, "all", "loaded"), false, "Провайдер не обрывает связь с Amazon", None),
            (0, 0, Cover::Stopped, zapret(off, "all", "loaded"), false, "Серверы Amazon не ответили", None),
            // молчать может и из-за самого запрета
            (0, 0, Cover::On, zapret(on, "all", "loaded"), false, "Серверы Amazon не ответили", Some("Открыть «Пульт»")),
            // запрет запущен из .bat: остановить его можем, а запустить заново — нет
            (25, ALL, Cover::NoFilter, bat("disabled"), false, CUT, Some("Открыть «Пульт»")),
            (25, ALL, Cover::On, bat("all"), false, CUT, Some("Открыть «Пульт»")),
            // то же, а рядом стоит остановленная служба со своей стратегией
            (25, ALL, Cover::NoFilter, zapret::Status { winws_running: true, ..zapret(off, "disabled", "loaded") }, false, CUT, Some("Открыть «Пульт»")),
            // работает zapret 1: настроить его программа не может
            (25, ALL, Cover::NoFilter, zapret::Status { exists: false, ..zapret(on, "disabled", "loaded") }, false, CUT, Some("Открыть «Обновления»")),
            // служба читает чужие списки: наши настройки до неё не дойдут
            (25, ALL, Cover::Stopped, zapret::Status { service: off.map(Into::into), ..foreign("disabled") }, false, CUT, Some("Открыть «Пульт»")),
            (25, ALL, Cover::NotListed, foreign("all"), false, UNCOVERED, Some("Открыть «Пульт»")),
            (25, ALL, Cover::NoFilter, foreign("disabled"), false, UNCOVERED, Some("Открыть «Пульт»")),
            (25, ALL, Cover::On, foreign("all"), false, UNCOVERED, Some("Открыть «Пульт»")),
        ] {
            let s = say(&report(plain, faked, cover, &z), &z, after_fix);
            assert_eq!((s.title, s.fix.map(|f| f.0)), (title, fix), "{plain}/{faked} {cover:?} {} {}", z.game_filter.mode, z.ipset_mode);
            assert!(s.title.chars().count() <= 45 && s.body.chars().count() <= 175, "длинно: {}", s.body);
        }
    }

    /// У службы из service.bat kinlay0 свои списки: режим IPSet основной папки ей ничего не меняет, обещать его незачем.
    #[test]
    fn ipset_mode_is_not_promised_to_kinlay0() {
        let z = zapret::Status { strategy: Some("general [kinlay0]".into()), ipset_mode: "none".into(), ..foreign("disabled") };
        let s = say(&report(25, PACKETS, Cover::NoFilter, &z), &z, false);
        assert_eq!(s.fix, Some(("Включить игровой фильтр", Fix::Cover)));
        assert!(!s.body.contains("IPSet"), "{}", s.body);
    }

    /// Окно с итогом проверки: задача кончилась так, запрет сейчас такой.
    fn app(r: Report, state: JState, z: &zapret::Status) -> App {
        let job = Job::detached(Kind::GameLink);
        job.set_result(Output::GameLink(Arc::new(r)));
        job.lock().state = state;
        let mut app = App::new();
        app.status = Some(api::Status { admin: true, zapret: z.clone(), ..Default::default() });
        app.link.job = Some(job);
        app
    }

    /// Что написано в карточке.
    fn shown(app: &mut App) -> String {
        let (fonts, inp, mut st) = (Fonts::new(), Input::default(), Persist::default());
        let mut ui = Ui::new(&fonts, crate::ui::theme::DARK, 1.0, &inp, &mut st, 1000, 900);
        draw(app, &mut ui, 0, 0, 900);
        let text = |c| if let Cmd::Text(.., s) = c { Some(s) } else { None };
        ui.finish().cmds.into_iter().filter_map(text).collect::<Vec<_>>().join(" ")
    }

    /// Компьютер уснул посреди проверки: в задаче осталось начало отчёта, а его провайдер пропускает всегда.
    #[test]
    fn broken_check_gives_no_verdict() {
        let z = zapret(Some("stopped"), "all", "loaded");
        let mut r = report(PACKETS, PACKETS, Cover::Stopped, &z);
        r.servers.iter_mut().flat_map(|s| s.plain.iter_mut().chain([&mut s.faked])).for_each(|f| f.truncate(12));
        let text = shown(&mut app(r, JState::Error, &z));
        assert!(text.contains("Проверить связь") && !text.contains("не обрывает связь"), "{text}");
    }

    /// «Подбор» останавливает запрет на время: пока идёт задача, карточка говорит то же, что до неё.
    #[test]
    fn running_job_does_not_change_the_card() {
        let (off, on) = (zapret(Some("stopped"), "all", "loaded"), zapret(Some("running"), "disabled", "loaded"));
        for r in [report(25, PACKETS, Cover::NoFilter, &on), report(25, PACKETS, Cover::Stopped, &off)] {
            let mut app = app(r, JState::Done, &on);
            let before = shown(&mut app);
            app.watch(Job::detached(Kind::Scan));
            app.status.as_mut().unwrap().zapret = zapret(Some("stopped"), "disabled", "any");
            assert_eq!(shown(&mut app), before);
        }
    }

    /// Починили при включённом VPN: игра пока идёт через него, поэтому «зайдите заново» ничего бы не дало.
    #[test]
    fn after_fix_vpn_can_be_turned_off() {
        let z = zapret(Some("running"), "all", "loaded");
        let mut r = report(PACKETS, PACKETS, Cover::On, &z);
        assert!(say(&r, &z, true).body.starts_with("Зайдите в игру заново."));
        r.vpn = true;
        assert!(say(&r, &z, true).body.starts_with("Можно выключить VPN и зайти в игру."));
    }

    /// Франкфурт рвётся всегда, остальные держатся: «то подключается, то зависает» было бы неправдой.
    #[test]
    fn cut_city_is_named() {
        let z = zapret(Some("stopped"), "all", "none");
        let mut r = report(PACKETS, PACKETS, Cover::Stopped, &z);
        r.servers[0].plain = vec![flow(25); 2];
        r.servers[1].city = "Стокгольм";
        let s = say(&r, &z, false);
        assert_eq!(s.title, "Связь с частью серверов Amazon рвётся");
        assert!(s.body.starts_with("Франкфурт: связь обрывается"), "{}", s.body);
        r.servers[1].plain = vec![flow(25), flow(PACKETS)]; // а тут вразнобой
        assert_eq!(say(&r, &z, false).title, "Связь с Amazon то держится, то рвётся");
        r.servers[1].plain = vec![flow(25); 2];
        assert!(say(&r, &z, false).body.chars().count() <= 175);
    }

    /// Франкфурт молчит, остальные держатся: «обход не нужен» было бы неправдой, гонки iRacing идут именно там.
    #[test]
    fn silent_city_is_named() {
        let z = zapret(Some("stopped"), "all", "loaded");
        let mut r = report(PACKETS, PACKETS, Cover::Stopped, &z);
        r.servers[0] = Server { city: "Франкфурт", plain: vec![flow(0); 2], faked: flow(0) };
        r.servers[1].city = "Стокгольм";
        let s = say(&r, &z, false);
        assert_eq!(s.title, "Часть серверов Amazon не отвечает");
        assert!(s.body.starts_with("Не отвечает Франкфурт,"), "{}", s.body);
        r.servers[1] = Server { city: "Стокгольм", ..r.servers[0].clone() };
        assert!(say(&r, &z, false).body.starts_with("Не отвечают Франкфурт и Стокгольм,"));
    }
}

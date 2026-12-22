//! «Подбор»: прогон стратегий по целям и таблица результатов.

use std::collections::BTreeSet;

use crate::app::App;
use crate::core::api::{self, ScanInfo};
use crate::core::jobs::{Job, Kind, Output, State as JState};
use crate::core::scan::{CheckRes, Meta, ScanResult, Target};
use crate::core::zapret::KINLAY_TAG;
use crate::ui::gfx::{Color, Icon, Rect};
use crate::ui::theme::Theme;
use crate::ui::ui::{id, id2, Btn, Ui};

use super::{card, cols2, fmt, hint, intro, plural, title, two_cols, when, Row, GAP};

const DPI_SUITE_SIZE: usize = 36;

#[derive(Default)]
pub struct State {
    info: Option<ScanInfo>,
    picked: BTreeSet<String>,
    strategies: BTreeSet<String>,
    custom: String,
    dpi: bool,
    open: Option<String>,
}

pub fn load(app: &mut App) {
    app.run("scan-load", || Ok(api::scan_info()), |app, info| {
        let st = &mut app.pages.scan;
        if st.picked.is_empty() {
            st.picked = info.targets.iter().filter(|t| default_group(&t.group)).map(|t| t.id.clone()).collect();
        }
        if st.strategies.is_empty() {
            st.strategies = info.strategies.iter().cloned().collect();
        }
        st.info = Some(info);
    });
}

pub fn on_job_finished(app: &mut App, job: &Job) {
    if job.kind() == Kind::Scan && app.window_open {
        load(app);
    }
}

fn default_group(g: &str) -> bool {
    g.starts_with("Discord") || g.starts_with("YouTube") || g.starts_with("Игра:")
}

fn scan_job(app: &App) -> Option<Job> {
    app.job.clone().filter(|j| j.kind() == Kind::Scan)
}

pub fn draw(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let gap = ui.px(GAP);
    let mut y = intro(
        ui,
        x,
        y,
        w,
        "Подбор стратегии",
        "Запускаю каждую стратегию по очереди и проверяю, доходят ли данные до выбранных сайтов, IP и сетей. Первый прогон идёт без запрета, чтобы было видно, что вообще заблокировано",
    ) + ui.px(20.0);
    if app.pages.scan.info.is_none() {
        let f = ui.font(14.0, false);
        ui.text(x, y, f, ui.th.faint, "Загрузка…");
        return y + ui.lh(f);
    }
    let job = scan_job(app);
    let running = job.as_ref().is_some_and(|j| j.state() == JState::Running);

    let two = two_cols(ui, w);
    let (c1, _) = cols2(ui, w);
    let a = card(app, ui, x, y, c1, |app, ui, x, y, w| targets(app, ui, x, y, w, running)) + gap;
    let mut col_y = if two { [a, card(app, ui, x + c1 + gap, y, c1, |app, ui, x, y, w| own_targets(app, ui, x, y, w, running)) + gap] } else { [card(app, ui, x, a, c1, |app, ui, x, y, w| own_targets(app, ui, x, y, w, running)) + gap; 2] };
    // дальше — в более короткую колонку, чтобы под ней не оставалась дыра
    let ci = usize::from(two && col_y[1] < col_y[0]);
    col_y[ci] = card(app, ui, x + ci as i32 * (c1 + gap), col_y[ci], c1, |app, ui, x, y, w| freeze(app, ui, x, y, w, running)) + gap;
    y = col_y[0].max(col_y[1]);
    y = card(app, ui, x, y, w, |app, ui, x, y, w| strategies(app, ui, x, y, w, running)) + gap;

    let partial = job.as_ref().and_then(|j| match &j.lock().result {
        Some(Output::Scan(r)) => Some(r.clone()),
        _ => None,
    });
    let result = partial.or_else(|| app.pages.scan.info.as_ref().and_then(|i| i.last.clone()));
    if let Some(r) = result {
        let progress = job.as_ref().filter(|_| running).and_then(|j| j.lock().progress);
        y = card(app, ui, x, y, w, |app, ui, x, y, w| results(app, ui, x, y, w, &r, running, progress));
    }
    y
}

fn own_targets(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32, running: bool) -> i32 {
    let y = title(ui, x, y, "Свои цели", "");
    let y = hint(ui, x, y, w, "Домен, ссылка, IP или IP:порт, по одной цели в строке");
    let r = Rect::new(x, y, w, ui.px(120.0));
    ui.textarea(id("scan-custom"), r, &mut app.pages.scan.custom, "chatgpt.com\n185.40.64.65:443\n[2a03:2880::1]:443", !running);
    r.b()
}

fn freeze(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32, running: bool) -> i32 {
    let (_, v) = ui.switch(id("scan-dpi"), x, y, app.pages.scan.dpi, !running, "Проверка заморозки 16–20 КБ");
    if let Some(v) = v {
        app.pages.scan.dpi = v;
    }
    let f = ui.font(13.0, false);
    let yy = y + ui.px(32.0);
    yy + ui.para(x, yy, w, f, ui.th.muted, "36 серверов из набора hyperion-cs. Отправляю 64 КБ и смотрю, не замерло ли соединение: так выглядит замедление YouTube и Cloudflare")
}

fn targets(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32, running: bool) -> i32 {
    let st = &mut app.pages.scan;
    let Some(info) = &st.info else { return y };
    target_picker(ui, x, y, w, &info.targets, &mut st.picked, running)
}

/// Цели по группам с галочками (и для «Эволюции»).
pub fn target_picker(ui: &mut Ui, x: i32, y: i32, w: i32, all: &[Target], picked: &mut BTreeSet<String>, running: bool) -> i32 {
    let th = ui.th;
    let mut y = title(ui, x, y, "Цели", &picked.len().to_string());
    y = hint(ui, x, y, w, "Список сборки запрета (utils\\targets.txt) и ваши игры. У игр проверяются сайт, лаунчер и API. Сам игровой UDP-трафик так не проверить: если в матче лагает, а сайт открывается, это видно только в игре");
    let mut groups: Vec<(&str, Vec<&Target>)> = Vec::new();
    for t in all {
        match groups.iter_mut().find(|g| g.0 == t.group) {
            Some(g) => g.1.push(t),
            None => groups.push((&t.group, vec![t])),
        }
    }
    let mut toggles: Vec<(Vec<String>, bool)> = Vec::new();
    let fk = ui.mono(11.0);
    for (g, items) in &groups {
        let all = items.iter().all(|t| picked.contains(&t.id));
        let (r, c) = ui.checkbox(id2(id("tg-group"), g), x, y, all, g, !running);
        if c {
            toggles.push((items.iter().map(|t| t.id.clone()).collect(), !all));
        }
        y = r.b() + ui.px(6.0);
        // элементы — в две колонки
        let colw = (w - ui.px(24.0)) / 2;
        for (i, t) in items.iter().enumerate() {
            let cx = x + ui.px(24.0) + (i as i32 % 2) * colw;
            let on = picked.contains(&t.id);
            let kind = match t.kind.as_str() {
                "url" => "", // сайт — обычный случай, подписываем только остальные
                "ip" => "IP",
                "dpi" => "16–20 КБ",
                k => k,
            };
            let room = if kind.is_empty() { colw - ui.px(40.0) } else { colw - ui.px(80.0) };
            let name = ui.fonts.ellipsize(ui.font(14.0, false), &t.name, room);
            let (r, c) = ui.checkbox(id2(id("tgt"), &t.id), cx, y, on, &name, !running);
            if !kind.is_empty() {
                ui.text(r.r() + ui.px(6.0), r.y + ui.px(2.0), fk, th.faint, kind);
            }
            ui.tooltip(id2(id("tgt-tip"), &t.id), r, t.url.as_deref().or(t.host.as_deref()).unwrap_or(""));
            if c {
                toggles.push((vec![t.id.clone()], !on));
            }
            if i % 2 == 1 || i + 1 == items.len() {
                y = r.b() + ui.px(4.0);
            }
        }
        y += ui.px(10.0);
    }
    for (ids, on) in toggles {
        for i in ids {
            if on {
                picked.insert(i);
            } else {
                picked.remove(&i);
            }
        }
    }
    y
}

/// Стратегии двумя наборами: набор целиком включается галочкой, стратегия — щелчком по ней.
fn strategies(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32, running: bool) -> i32 {
    let th = ui.th;
    let st = &mut app.pages.scan;
    let Some(info) = &st.info else { return y };
    let sub = format!("{} из {}", st.strategies.len(), info.strategies.len());
    title(ui, x, y, "Стратегии", &sub);
    let by = y - ui.px(4.0);
    let bx = x + w - ui.btn_w("Ни одной", true);
    if ui.button(id("st-none"), bx, by, "Ни одной", Btn::Normal, !running, true).1 {
        st.strategies.clear();
    }
    if ui.button(id("st-all"), bx - ui.px(8.0) - ui.btn_w("Все", true), by, "Все", Btn::Normal, !running, true).1 {
        st.strategies = info.strategies.iter().cloned().collect();
    }
    let mut y = y + ui.px(40.0);
    let f = ui.font(12.0, false);
    let fs = ui.font(11.0, false);
    let ch = ui.px(28.0);
    let mut toggles: Vec<(String, bool)> = Vec::new();
    for (gname, kin) in [("Flowseal", false), ("kinlay0", true)] {
        let items: Vec<&String> = info.strategies.iter().filter(|s| s.ends_with(KINLAY_TAG) == kin).collect();
        if items.is_empty() {
            continue;
        }
        let n = items.iter().filter(|s| st.strategies.contains(**s)).count();
        let (r, c) = ui.checkbox(id2(id("st-group"), gname), x, y, n == items.len(), gname, !running);
        ui.text(r.r() + ui.px(8.0), y + ui.px(2.0), f, th.faint, &format!("{n} из {}", items.len()));
        if c {
            toggles.extend(items.iter().map(|s| (s.to_string(), n < items.len())));
        }
        let mut row = Row::new(ui, x + ui.px(24.0), r.b() + ui.px(10.0), w - ui.px(24.0));
        for s in items {
            let short = chip_label(s.strip_suffix(KINLAY_TAG).unwrap_or(s));
            let cur = info.current.as_deref() == Some(s.as_str());
            let cw = ui.tw(f, &short) + ui.px(20.0) + if cur { ui.tw(fs, "в службе") + ui.px(8.0) } else { 0 };
            let (cx, cy) = row.place(ui, cw, ch);
            let r = Rect::new(cx, cy, cw, ch);
            let on = st.strategies.contains(s);
            if !running && ui.click(id2(id("chip"), s), r) {
                toggles.push((s.clone(), !on));
            }
            let hot = !running && ui.hover(r);
            let (bg, fg, line) = if on { (th.raised, th.text, th.text.with_alpha(0.24)) } else { (Color(0), th.muted, if hot { th.line2 } else { th.line }) };
            ui.rrect(r, 8.0, bg, Some(line));
            let under = ui.under;
            ui.under = bg.over(th.panel);
            let tx = ui.text(cx + ui.px(10.0), cy + (ch - ui.lh(f)) / 2, f, fg.with_alpha(if running { 0.5 } else { 1.0 }), &short);
            if cur {
                ui.text(cx + ui.px(10.0) + tx + ui.px(8.0), cy + (ch - ui.lh(fs)) / 2, fs, th.faint, "в службе");
            }
            ui.under = under;
        }
        y = row.bottom() + ui.px(16.0);
    }
    for (s, on) in toggles {
        if on {
            st.strategies.insert(s);
        } else {
            st.strategies.remove(&s);
        }
    }
    y - ui.px(16.0)
}

pub fn has_footer(app: &App) -> bool {
    app.pages.scan.info.is_some()
}

pub fn footer(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) {
    let job = scan_job(app);
    let running = job.as_ref().is_some_and(|j| j.state() == JState::Running);
    bar(app, ui, x, y, w, job.as_ref(), running);
}

fn bar(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32, job: Option<&Job>, running: bool) -> i32 {
    let th = ui.th;
    let st = &app.pages.scan;
    let custom_n = st.custom.lines().filter(|l| !l.trim().is_empty() && !l.trim().starts_with('#')).count();
    let n_t = st.picked.len() + custom_n + if st.dpi { DPI_SUITE_SIZE } else { 0 };
    let n_s = st.strategies.len();
    let minutes = (((n_s.max(1) + 1) * if st.dpi { 9 } else { 7 }) as f64 / 60.0).round().max(1.0) as usize;
    let f = ui.font(14.0, false);
    let line = format!(
        "{} {} · {} {} · около {} мин",
        n_t,
        plural(n_t, "цель", "цели", "целей"),
        n_s,
        plural(n_s, "стратегия", "стратегии", "стратегий"),
        minutes
    );
    let bh = ui.btn_h(false);
    ui.text(x, y + (bh - ui.lh(f)) / 2, f, th.text, &line);
    if running {
        let cancelled = job.is_some_and(|j| j.cancelled());
        let label = if cancelled { "Останавливаю…" } else { "Остановить" };
        if ui.button(id("scan-stop"), x + w - ui.btn_w(label, false), y, label, Btn::Normal, !cancelled, false).1 {
            if let Some(j) = job {
                j.cancel();
            }
        }
    } else {
        let admin = app.status.as_ref().is_some_and(|s| s.admin);
        let en = n_t > 0 && n_s > 0 && admin && !app.job_running();
        let label = "Начать подбор";
        if ui.button(id("scan-start"), x + w - ui.btn_w(label, false), y, label, Btn::Solid, en, false).1 {
            start(app, n_t, n_s, minutes);
        }
    }
    y + bh
}

fn start(app: &mut App, n_t: usize, n_s: usize, minutes: usize) {
    let z = app.status.as_ref().map(|s| s.zapret.clone());
    let running = z.as_ref().is_some_and(|z| z.service.as_deref() == Some("running"));
    let bat = z.as_ref().is_some_and(|z| !running && z.winws_running);
    let mut body = format!("• Займёт около {minutes} мин. Всё это время интернет может подтормаживать.\n• Запрет остановится; каждая стратегия запустится на пару секунд, IPSet временно станет «Все».\n");
    if bat {
        body += "• winws запущен через .bat. Подбор его закроет, и вернуть его сам не сможет: после подбора запустите .bat снова.\n";
    } else if running {
        body += "• В конце всё вернётся как было, служба запустится снова.\n";
    } else {
        body += "• В конце всё вернётся как было, служба останется выключенной.\n";
    }
    body += "• Ничего не применяется само: лучшую стратегию вы выберете кнопкой «Применить».";
    let title = format!(
        "Проверить {} {} на {} {}?",
        n_s,
        plural(n_s, "стратегию", "стратегии", "стратегий"),
        n_t,
        plural(n_t, "цели", "целях", "целях")
    );
    app.confirm(title, body, "Начать подбор", false, |app| {
        let st = &app.pages.scan;
        let strategies: Vec<String> = st.strategies.iter().cloned().collect();
        let ids: Vec<String> = st.picked.iter().cloned().collect();
        let (custom, dpi) = (st.custom.clone(), st.dpi);
        app.run("scan-start", move || api::scan_run(strategies, &ids, &custom, dpi), |app, job| app.watch(job));
    });
}

// ---------- результаты ----------

fn cell_state(r: Option<&CheckRes>, meta: Option<&Meta>) -> &'static str {
    if meta.is_some_and(|m| m.status == "dead") {
        return "dead";
    }
    let Some(r) = r else { return "" };
    let cap = meta.map(|m| m.cap).filter(|c| *c > 0.0).unwrap_or(1.0);
    let part = r.score / cap;
    if part >= 1.0 {
        "ok"
    } else if part > 0.0 {
        "half"
    } else {
        "bad"
    }
}

fn cell_color(th: &Theme, s: &str) -> Color {
    match s {
        "ok" => th.green,
        "half" => th.green.with_alpha(0.4),
        "bad" => th.red,
        "dead" => th.faint.with_alpha(0.5),
        _ => th.line2,
    }
}

fn curl_error(code: &str) -> String {
    let what = match code {
        "6" => "адрес не найден в DNS",
        "7" => "сервер не принял подключение",
        "28" => "нет ответа, вышло время",
        "35" => "обрыв на TLS-рукопожатии",
        "52" => "сервер закрыл соединение без ответа",
        "56" => "соединение сброшено",
        _ => "ошибка соединения",
    };
    format!("{what} (код {code})")
}

fn part(s: &str) -> String {
    if s.len() == 3 && s.chars().all(|c| c.is_ascii_digit()) {
        return format!("сервер ответил {s}");
    }
    if let Some(c) = s.strip_prefix("ошибка ").filter(|c| c.chars().all(|x| x.is_ascii_digit())) {
        return curl_error(c);
    }
    if s == "не поддерживается" {
        return "клиент не поддерживает".into();
    }
    s.to_string()
}

/// Сырые итоги проверок («TLS1.2 404; TLS1.3 ошибка 28») — в понятный текст.
pub fn human_detail(detail: &str) -> String {
    if detail.is_empty() {
        return String::new();
    }
    let chunks: Vec<&str> = detail.split(';').map(str::trim).collect();
    let tls: Vec<(char, String)> = chunks
        .iter()
        .filter_map(|c| c.strip_prefix("TLS1.").and_then(|r| r.split_once(' ')).and_then(|(v, rest)| v.chars().next().map(|v| (v, part(rest)))))
        .collect();
    if !tls.is_empty() {
        let head = if tls.len() == 2 && tls[0].1 == tls[1].1 {
            format!("TLS 1.2 и 1.3: {}", tls[0].1)
        } else {
            tls.iter().map(|(v, t)| format!("TLS 1.{v}: {t}")).collect::<Vec<_>>().join(" · ")
        };
        let freeze = chunks.iter().find_map(|c| c.strip_prefix("заморозка: отправлено ").and_then(|r| r.strip_suffix(" КБ, ответа нет")));
        return match freeze {
            Some(kb) => format!("{head}, но соединение замерзло: {kb} КБ ушли, ответа нет"),
            None => head,
        };
    }
    if let Some(c) = detail.strip_prefix("ошибка ").filter(|c| c.chars().all(|x| x.is_ascii_digit())) {
        return curl_error(c);
    }
    match detail.strip_prefix("HTTP ") {
        Some(rest) if rest.len() >= 3 && rest[..3].chars().all(|c| c.is_ascii_digit()) => format!("сервер ответил {rest}"),
        _ => detail.to_string(),
    }
}

const STATE_TEXT: [(&str, &str); 5] = [("ok", "проходит"), ("half", "частично"), ("bad", "не проходит"), ("dead", "не отвечает"), ("", "ещё не проверено")];

fn state_text(s: &str) -> &'static str {
    STATE_TEXT.iter().find(|x| x.0 == s).map(|x| x.1).unwrap_or("")
}

fn cell_tip(t: &Target, r: Option<&CheckRes>, base: Option<&CheckRes>, is_base: bool, meta: Option<&Meta>) -> String {
    let mut s = format!("{}\n{}\n{}", t.name, t.about.as_deref().unwrap_or(&t.group), t.url.clone().unwrap_or_else(|| format!("{}{}", t.host.as_deref().unwrap_or(""), t.port.map(|p| format!(":{p}")).unwrap_or_default())));
    let st = cell_state(r, meta);
    if let Some(r) = r {
        s += &format!("\n{}: {} · {}", if is_base { "Без запрета" } else { "Здесь" }, state_text(st), human_detail(&r.detail));
    }
    if let (Some(b), false) = (base, is_base) {
        s += &format!("\nБез запрета: {}", human_detail(&b.detail));
        if let Some(m) = meta {
            if m.status == "open" && st != "ok" && r.is_some() {
                s += "\nБез запрета проходит, эта стратегия ломает соединение";
            } else if m.status == "blocked" && st == "ok" {
                s += "\nБез запрета не проходит, эта стратегия починила";
            }
        }
    }
    if let Some(m) = meta {
        s += "\n";
        s += match m.status.as_str() {
            "blocked" => "Заблокирована: без запрета не проходит",
            "open" => "Открыта: проходит и без запрета",
            _ => "Не отвечает ни без запрета, ни с одной стратегией. Это не блокировка, или её ничто не пробивает. В оценке не учитывается",
        };
    }
    s
}

fn grade_text(g: &str) -> &'static str {
    match g {
        "ideal" => "Идеальная",
        "partial" => "Частично",
        "broken" => "Не работает",
        "failed" => "Не запустилась",
        _ => "",
    }
}

#[allow(clippy::too_many_arguments)]
fn results(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32, res: &ScanResult, running: bool, progress: Option<f64>) -> i32 {
    let th = ui.th;
    let sub = match (res.finished_at, running) {
        (Some(t), false) => format!("от {}", when(t)),
        _ => String::new(),
    };
    let mut y = title(ui, x, y, "Результаты", &sub);
    if running {
        ui.progress(Rect::new(x + w - ui.px(240.0), y - ui.px(16.0), ui.px(240.0), ui.px(6.0)), progress);
    }
    // легенда
    let f = ui.font(12.0, false);
    let cs = ui.px(12.0);
    let mut lx = x;
    y += ui.px(6.0);
    for (s, l) in [("ok", "проходит"), ("half", "частично"), ("bad", "не проходит"), ("dead", "не отвечает нигде, не учитывается")] {
        ui.rrect(Rect::new(lx, y + (ui.lh(f) - cs) / 2, cs, cs), 3.0, cell_color(&th, s), None);
        lx += cs + ui.px(6.0);
        lx += ui.text(lx, y, f, th.muted, l) + ui.px(16.0);
    }
    ui.text(lx, y, f, th.faint, "Наведите на клетку, чтобы увидеть адрес");
    y += ui.lh(f) + ui.px(10.0);
    let n = if res.counted > 0 { res.counted } else { res.targets.len() };
    if !res.meta.is_empty() && !running {
        let mut t = format!("Заблокировано без запрета: {} из {}", res.blocked, res.targets.len());
        if res.targets.len() > n {
            t += &format!(". Не отвечают нигде и не учитываются: {}", res.targets.len() - n);
        }
        y = hint(ui, x, y, w, &t);
    }

    // раскладка колонок
    let name_w = ui.px(260.0).min(w / 3);
    let act_w = ui.btn_w("Применить", true);
    let score_w = ui.px(80.0);
    let cells_x = x + name_w + ui.px(12.0);
    let cells_w = w - name_w - score_w - act_w - ui.px(36.0);
    let step = ui.px(14.0);
    let ggap = ui.px(8.0);
    // группы целей подряд
    let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
    for (i, t) in res.targets.iter().enumerate() {
        match groups.last_mut() {
            Some(g) if g.0 == t.group => g.1.push(i),
            _ => groups.push((t.group.clone(), vec![i])),
        }
    }
    // координаты клеток с переносом, если не влезают
    let mut pos = vec![(0, 0); res.targets.len()];
    let (mut cx, mut line) = (0, 0);
    let mut glabels = Vec::new();
    for (g, items) in &groups {
        let gw = items.len() as i32 * step - ui.px(2.0);
        if cx > 0 && cx + gw > cells_w {
            cx = 0;
            line += 1;
        }
        glabels.push((g.trim_start_matches("Игра:").trim().to_string(), cx, line, gw));
        for &i in items {
            if cx + step > cells_w + ui.px(2.0) {
                cx = 0;
                line += 1;
            }
            pos[i] = (cx, line);
            cx += step;
        }
        cx += ggap;
    }
    let lines = line + 1;
    let cells_h = lines * step;

    // подписи групп
    let fg = ui.font(11.0, false);
    if lines == 1 {
        for (g, gx, _, gw) in &glabels {
            let s = ui.fonts.ellipsize(fg, g, *gw);
            ui.text(cells_x + gx, y, fg, th.faint, &s);
        }
        y += ui.lh(fg) + ui.px(4.0);
    }

    let fn_ = ui.font(13.0, true);
    let fs = ui.font(12.0, false);
    let row_h = (ui.lh(fn_) + ui.lh(fs)).max(cells_h) + ui.px(12.0);
    let meta = &res.meta;
    let is_admin = app.status.as_ref().is_some_and(|s| s.admin);

    // строка «без запрета» и стратегии
    let base_ok = res.baseline.values().filter(|r| r.score >= 1.0).count();
    let mut rows: Vec<&crate::core::scan::Row> = res.rows.iter().collect();
    if !running {
        rows.sort_by(|a, b| {
            (b.state == "done")
                .cmp(&(a.state == "done"))
                .then(b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal))
                .then(a.avg_ms.unwrap_or(u64::MAX).cmp(&b.avg_ms.unwrap_or(u64::MAX)))
        });
    }
    let current = app.pages.scan.info.as_ref().and_then(|i| i.current.clone());
    let mut apply_s = None;
    let mut direct_host = None;
    let mut toggle_open = None;

    let draw_cells = |ui: &mut Ui, y: i32, results: &std::collections::BTreeMap<String, CheckRes>, is_base: bool, key: &str| {
        let cy0 = y + (row_h - cells_h) / 2;
        for (i, t) in res.targets.iter().enumerate() {
            let (px_, ln) = pos[i];
            let r = Rect::new(cells_x + px_, cy0 + ln * step, step - ui.px(2.0), step - ui.px(2.0));
            let st = cell_state(results.get(&t.id), meta.get(&t.id));
            ui.rrect(r, 3.0, cell_color(&ui.th, st), None);
            if ui.hover(r) {
                let tip = cell_tip(t, results.get(&t.id), res.baseline.get(&t.id), is_base, meta.get(&t.id));
                ui.tooltip(id2(id2(id("cell"), key), &t.id), r, &tip);
            }
        }
    };

    // без запрета
    ui.hline(x, y, w, th.line);
    ui.text(x + ui.px(24.0), y + ui.px(6.0), fn_, th.text, "Без запрета");
    ui.text(x + ui.px(24.0), y + ui.px(6.0) + ui.lh(fn_), fs, th.faint, &format!("проходит {} из {}", base_ok, res.targets.len()));
    draw_cells(ui, y, &res.baseline, true, "base");
    y += row_h;

    let open = app.pages.scan.open.clone();
    for r in rows {
        ui.hline(x, y, w, th.line);
        let best = res.best.as_deref() == Some(r.strategy.as_str()) && !running;
        if best {
            ui.rect(Rect::new(x - ui.px(8.0), y + ui.px(1.0), w + ui.px(16.0), row_h - ui.px(1.0)), th.green.with_alpha(0.07));
        }
        let is_open = open.as_deref() == Some(r.strategy.as_str());
        let nr = Rect::new(x, y, name_w, row_h);
        if ui.click(id2(id("srow"), &r.strategy), nr) {
            toggle_open = Some(r.strategy.clone());
        }
        let hot = ui.hover(nr);
        let fade = if r.state == "done" || r.state == "running" { 1.0 } else { 0.6 };
        // шеврон: строка раскрывается и показывает ответ каждой цели
        let tx = x + ui.px(24.0);
        let tw = name_w - ui.px(24.0);
        ui.icon(x, y + ui.px(6.0) + (ui.lh(fn_) - ui.px(16.0)) / 2, 16.0, if hot { th.text } else { th.muted }, if is_open { Icon::ChevronDown } else { Icon::ChevronRight });
        let nm = ui.fonts.ellipsize(fn_, &r.strategy, tw);
        ui.text(tx, y + ui.px(6.0), fn_, th.text.with_alpha(fade), &nm);
        let mut sub = match r.state.as_str() {
            "running" => "проверяю…".to_string(),
            "pending" => "в очереди".to_string(),
            "skipped" => "пропущена".to_string(),
            _ => grade_text(r.grade.as_deref().unwrap_or("")).to_string(),
        };
        if let Some(fx) = r.fixed.filter(|v| *v > 0) {
            sub += &format!(" · чинит {fx} из {}", res.blocked);
        }
        if let Some(b) = r.broke.filter(|v| *v > 0) {
            sub += &format!(" · ломает {b}");
        }
        if current.as_deref() == Some(r.strategy.as_str()) {
            sub += " · сейчас в службе";
        }
        let gc = match r.grade.as_deref().filter(|_| r.state != "skipped") {
            Some("ideal") => th.green,
            Some("broken") | Some("failed") => th.red,
            Some("partial") => th.muted,
            _ => th.faint,
        };
        let sub = ui.fonts.ellipsize(fs, sub.trim_start_matches(" · "), tw);
        ui.text(tx, y + ui.px(6.0) + ui.lh(fn_), fs, gc, &sub);
        draw_cells(ui, y, &r.results, false, &r.strategy);
        let sx = x + w - act_w - score_w - ui.px(12.0);
        if r.state == "done" {
            let fsc = ui.font(13.0, true);
            ui.text(sx, y + ui.px(6.0), fsc, th.text, &format!("{} / {}", fmt_score(r.score), r.of.unwrap_or(n)));
            if let Some(ms) = r.avg_ms {
                ui.text(sx, y + ui.px(6.0) + ui.lh(fsc), fs, th.faint, &format!("{} мс", fmt(ms as usize)));
            }
            if r.score > 0.0 && !running {
                let by = y + (row_h - ui.btn_h(true)) / 2;
                if ui.button(id2(id("apply"), &r.strategy), x + w - act_w, by, "Применить", if best { Btn::Solid } else { Btn::Normal }, is_admin, true).1 {
                    apply_s = Some(r.strategy.clone());
                }
            }
        }
        y += row_h;

        if is_open {
            let fd = ui.font(12.0, false);
            y += ui.px(4.0);
            if let Some(e) = &r.error {
                y += ui.para(x + ui.px(16.0), y, w - ui.px(16.0), fd, th.red, e) + ui.px(4.0);
            }
            let dn = ui.px(200.0);
            for t in &res.targets {
                let xr = r.results.get(&t.id);
                let m = meta.get(&t.id);
                let st = cell_state(xr, m);
                let nm = ui.fonts.ellipsize(fd, &t.name, dn - ui.px(8.0));
                let mut tail = String::new();
                let mut tail_c = th.faint;
                let mut can_direct = false;
                match m.map(|m| m.status.as_str()) {
                    Some("blocked") if st == "ok" => {
                        tail = "починила".into();
                        tail_c = th.green;
                    }
                    Some("dead") => tail = "не отвечает нигде".into(),
                    Some("open") if xr.is_some() && t.kind == "url" && st != "ok" => {
                        tail = "сломала".into();
                        tail_c = th.red;
                        can_direct = true;
                    }
                    _ => {}
                }
                let tail_w = if tail.is_empty() { 0 } else { ui.tw(fd, &tail) + ui.px(12.0) } + if can_direct { ui.btn_w("Пустить напрямую", true) } else { 0 };
                // строка с кнопкой выше остальных: текст в ней по центру
                let line_h = if can_direct { ui.btn_h(true) } else { ui.lh(fd) };
                let ty = y + (line_h - ui.lh(fd)) / 2;
                let det = xr.map(|v| human_detail(&v.detail)).unwrap_or_else(|| "—".into());
                let dw = w - ui.px(36.0) - dn - tail_w;
                let det_s = ui.fonts.ellipsize(fd, &det, dw);
                ui.rrect(Rect::new(x + ui.px(16.0), y + (line_h - cs) / 2, cs, cs), 3.0, cell_color(&th, st), None);
                ui.text(x + ui.px(36.0), ty, fd, th.text, &nm);
                ui.text(x + ui.px(36.0) + dn, ty, fd, th.muted, &det_s);
                let mut tx = x + w - tail_w;
                if !tail.is_empty() {
                    tx += ui.text(tx, ty, fd, tail_c, &tail) + ui.px(12.0);
                }
                if can_direct && ui.button(id2(id("direct"), &t.id), tx, y, "Пустить напрямую", Btn::Normal, is_admin, true).1 {
                    direct_host = t.url.as_deref().and_then(host_of);
                }
                y += line_h + ui.px(4.0);
            }
            y += ui.px(8.0);
        }
    }

    if let Some(s) = toggle_open {
        let st = &mut app.pages.scan;
        st.open = if st.open.as_deref() == Some(s.as_str()) { None } else { Some(s) };
    }
    if let Some(s) = apply_s {
        apply(app, s);
    }
    if let Some(h) = direct_host {
        let h2 = h.clone();
        app.run("scan-direct", move || api::rule_add(&h2, "direct", "ломает стратегия", None), move |app, r| {
            app.apply_split(r);
            app.toast(format!("{h} теперь идёт напрямую. Перезапустите запрет"));
        });
    }
    let _ = Color(0);
    y
}

fn fmt_score(v: f64) -> String {
    if (v - v.round()).abs() < 0.05 {
        format!("{}", v.round() as i64)
    } else {
        format!("{v:.1}")
    }
}

fn host_of(url: &str) -> Option<String> {
    let rest = url.split_once("://").map(|x| x.1).unwrap_or(url);
    let host = rest.split(['/', '?', '#']).next()?;
    let host = host.rsplit_once('@').map(|x| x.1).unwrap_or(host);
    let host = if host.starts_with('[') { host.split(']').next()?.trim_start_matches('[') } else { host.split(':').next()? };
    (!host.is_empty()).then(|| host.to_lowercase())
}

fn apply(app: &mut App, strategy: String) {
    let installed = app.status.as_ref().is_some_and(|s| s.zapret.service.is_some());
    let body = if installed {
        "Служба переключится на эту стратегию. Если запрет работает, перезапустите его после этого.".to_string()
    } else {
        format!("Служба будет создана со стратегией «{strategy}» без автозапуска и не запустится сама.")
    };
    app.confirm(format!("Применить «{strategy}»?"), body, "Применить", false, move |app| {
        let s = strategy.clone();
        app.run("scan-apply", move || api::zapret_install(&s, false), move |app, z| {
            if z.service.as_deref() == Some("running") {
                app.restart_needed = true;
            }
            app.set_zapret(z);
            app.toast(format!("Стратегия применена: {strategy}"));
            load(app);
        });
    });
}

/// «general (ALT14) [kinlay0]» → «ALT14 [kinlay0]», «general» остаётся как есть.
fn chip_label(s: &str) -> String {
    let rest = s.strip_prefix("general").unwrap_or(s).trim();
    if rest.is_empty() {
        return s.to_string();
    }
    match rest.strip_prefix('(').and_then(|r| r.find(')').map(|i| (r, i))) {
        Some((r, i)) => format!("{}{}", &r[..i], &r[i + 1..]).trim().to_string(),
        None => rest.to_string(),
    }
}

#[cfg(test)]
mod chip_tests {
    #[test]
    fn chip_label_drops_general_and_its_brackets() {
        assert_eq!(super::chip_label("general"), "general");
        assert_eq!(super::chip_label("general (ALT14)"), "ALT14");
        assert_eq!(super::chip_label("general (ALT14) [kinlay0]"), "ALT14 [kinlay0]");
        assert_eq!(super::chip_label("general (FAKE TLS AUTO ALT2)"), "FAKE TLS AUTO ALT2");
    }
}

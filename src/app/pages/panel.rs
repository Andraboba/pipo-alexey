//! «Пульт»: служба запрета, схема маршрутов, игры, режим IPSet, прокси Telegram.

use crate::app::{tg_view, zapret_view, App, Tab};
use crate::core::api;
use crate::core::vpns::Vpn;
use crate::core::zapret::KINLAY_TAG;
use crate::ui::gfx::{Icon, Rect};
use crate::ui::ui::{id, Btn, Item, Ui};

use super::{card, card_pair, cols2, domains, fmt, hint, inline_banner, kv, label, lights, nets, plural, settings, title, two_cols, vpn_kind, GAP};

#[derive(Default)]
pub struct State {
    /// выбранная в списке стратегия (пусто — установленная или первая)
    pub strategy: String,
}

pub fn draw(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let gap = ui.px(GAP);
    let mut y = card(app, ui, x, y, w, engine) + gap;
    y = card(app, ui, x, y, w, lights::draw) + gap;
    y = card(app, ui, x, y, w, routes) + gap;
    y = card_pair(app, ui, x, y, w, games, ipset) + gap;
    card(app, ui, x, y, w, tg_mini)
}

/// Большая лампа 44 px, small — 32. half — «частично»: бледно-зелёная, как в «Подборе».
pub fn big_lamp(ui: &mut Ui, x: i32, y: i32, state: &str, small: bool) {
    let th = ui.th;
    let c = match state {
        "green" | "half" => th.green,
        "amber" => th.amber,
        "red" => th.red,
        _ => th.faint,
    };
    let dot = if state == "half" { c.with_alpha(0.4) } else { c };
    let d = ui.px(if small { 32.0 } else { 44.0 });
    let r = d / 2;
    ui.circle(x + r, y + r, r, c.with_alpha(0.32).over(th.line.over(th.panel)));
    ui.circle(x + r, y + r, r - ui.px(1.0).max(1), dot.with_alpha(0.12).over(th.raised));
    ui.circle(x + r, y + r, ui.px(if small { 6.0 } else { 8.0 }), dot);
}

fn engine(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let th = ui.th;
    let Some(z) = app.status.as_ref().map(|s| s.zapret.clone()) else { return y };
    let view = zapret_view(&z);
    let installed = z.service.is_some();
    let running = z.service.as_deref() == Some("running");
    let busy = app.is_busy("zapret") || app.job_running();

    // голова: лампа, состояние, кнопки
    big_lamp(ui, x, y + ui.px(6.0), view.lamp, false);
    let tx = x + ui.px(60.0);
    let fe = ui.font(12.0, false);
    let fh = ui.font(28.0, true);
    let fs = ui.font(13.0, false);
    ui.text(tx, y, fe, th.faint, "Служба zapret · ядро zapret2");
    ui.text(tx, y + ui.lh(fe), fh, th.text, &view.label);
    let btns = [("Запустить", Btn::Solid, installed && !running, api::ZAction::Start, "Запрет запущен"),
        ("Остановить", Btn::Normal, running || z.winws_running, api::ZAction::Stop, "Запрет остановлен"),
        ("Перезапустить", Btn::Normal, running, api::ZAction::Restart, "Запрет перезапущен")];
    let bw: i32 = btns.iter().map(|b| ui.btn_w(b.0, false) + ui.px(8.0)).sum();
    let wide = w - ui.px(60.0) > bw + ui.px(240.0);
    let sub_w = if wide { w - ui.px(60.0) - bw - ui.px(16.0) } else { w - ui.px(60.0) };
    // стратегия и так стоит в поле ниже — здесь только то, чего там не видно
    let sub_h = if installed { ui.px(4.0) } else { ui.para(tx, y + ui.lh(fe) + ui.px(34.0), sub_w, fs, th.faint, &view.sub) };
    let head_b = y + ui.lh(fe) + ui.px(34.0) + sub_h;
    let mut bx = if wide { x + w - bw + ui.px(8.0) } else { tx };
    let by = if wide { y + (head_b - y - ui.btn_h(false)) / 2 } else { head_b + ui.px(12.0) };
    for (label_, kind, en, act, msg) in btns {
        let (r, go) = ui.button(id(label_), bx, by, label_, kind, en && !busy, false);
        bx = r.r() + ui.px(8.0);
        if go {
            app.run("zapret", move || api::zapret_action(act), move |app, z| {
                app.set_zapret(z);
                if act != api::ZAction::Stop {
                    app.restart_needed = false;
                }
                app.toast(msg);
            });
        }
    }
    let mut y = if wide { head_b } else { by + ui.btn_h(false) } + ui.px(20.0);

    // стратегия и автозапуск
    let st = &mut app.pages.panel;
    if st.strategy.is_empty() || !z.strategies.contains(&st.strategy) {
        st.strategy = z.strategy.clone().filter(|s| z.strategies.contains(s)).or_else(|| z.strategies.first().cloned()).unwrap_or_default();
    }
    let strategy = st.strategy.clone();
    let (c1, c2) = cols2(ui, w);
    let two = two_cols(ui, w);
    let ly = match z.strategy.as_deref().filter(|s| installed && *s != strategy) {
        Some(s) => label(ui, x, y, &format!("Стратегия · в службе сейчас {s}")),
        None => label(ui, x, y, "Стратегия"),
    };
    let mut items = Vec::new();
    let flow: Vec<&String> = z.strategies.iter().filter(|s| !s.ends_with(KINLAY_TAG)).collect();
    let kin: Vec<&String> = z.strategies.iter().filter(|s| s.ends_with(KINLAY_TAG)).collect();
    for (g, list) in [("Flowseal", flow), ("kinlay0", kin)] {
        if !list.is_empty() {
            items.push(Item::Group(g.into()));
            items.extend(list.into_iter().map(|s| Item::Value(s.clone(), s.clone())));
        }
    }
    let inst_label = if installed { "Сменить стратегию" } else { "Установить службу" };
    let b1 = ui.btn_w(inst_label, false);
    let b2 = ui.btn_w("Подбор", false);
    // тесно — кнопки под списком: в одной строке «Подбор» налезал на автозапуск
    let rest = c1 - b1 - b2 - ui.px(16.0);
    let (sel_w, bx, by) = if rest < ui.px(220.0) { (c1, x, ly + ui.px(44.0)) } else { (rest, x + rest + ui.px(8.0), ly) };
    let sr = Rect::new(x, ly, sel_w, ui.px(36.0));
    if let Some(v) = ui.select(id("strategy"), sr, &items, &strategy, !z.strategies.is_empty()) {
        app.pages.panel.strategy = v;
    }
    let (r1, inst) = ui.button(id("install"), bx, by, inst_label, if installed { Btn::Normal } else { Btn::Solid }, !strategy.is_empty() && !busy, false);
    if ui.button(id("to-scan"), r1.r() + ui.px(8.0), by, "Подбор", Btn::Normal, true, false).1 {
        app.go(Tab::Scan);
    }
    if inst {
        let s = strategy.clone();
        let (t, body, ok) = if installed {
            (format!("Переключить службу на «{s}»?"), "Аргументы службы пересоберутся из выбранного .bat. Если запрет работает, перезапустите его после этого.".to_string(), "Переключить")
        } else {
            (format!("Установить службу со стратегией «{s}»?"), "Служба будет создана без автозапуска и не запустится сама. Включите её кнопкой «Запустить», когда понадобится.".to_string(), "Установить")
        };
        app.confirm(t, body, ok, false, move |app| {
            let s2 = s.clone();
            app.run("zapret", move || api::zapret_install(&s2, false), move |app, nz| {
                if nz.service.as_deref() == Some("running") {
                    app.restart_needed = true;
                }
                app.set_zapret(nz);
                app.toast(format!("Служба настроена: {s}"));
            });
        });
    }
    let left_b = hint(ui, x, by + ui.px(36.0) + ui.px(4.0), c1, "Не знаете, какую выбрать? «Подбор» проверит все стратегии на нужных сайтах");
    let old = app.settings.strategy_before.clone().filter(|s| installed && z.strategy.as_ref() != Some(s) && z.strategies.contains(s));
    let left_b = old.map_or(left_b, |old| previous(app, ui, x, left_b, c1, old, !busy));
    let (ax, ay) = if two { (x + c1 + ui.px(GAP), y) } else { (x, left_b) };
    let ay2 = label(ui, ax, ay, "Автозапуск запрета");
    let sw_label = if !installed { "Служба не установлена" } else if z.autostart { "Включён" } else { "Выключен" };
    let (_, sw) = ui.switch(id("autostart"), ax, ay2, z.autostart, installed && !busy, sw_label);
    if let Some(on) = sw {
        app.run("zapret", move || api::zapret_autostart(on), move |app, z| {
            app.set_zapret(z);
            app.toast(if on { "Автозапуск запрета включён" } else { "Автозапуск запрета выключен" });
        });
    }
    let ay = hint(ui, ax, ay2 + ui.px(28.0), c2, if z.autostart { "Запрет запускается вместе с Windows" } else { "Запрет стартует только по кнопке «Запустить»" }) + ui.px(4.0);
    let follow = app.settings.vpn_switch;
    let (r, sw) = ui.switch(id("follow-vpn"), ax, ay, follow, installed, settings::VPN_SWITCH);
    if let Some(on) = sw {
        settings::follow_vpn(app, on);
    }
    let about = "VPN включился — запрет выключится, VPN выключился — запустится снова. Рабочий VPN не в счёт. Пипо Алексей при этом должен быть запущен, хотя бы в трее";
    let right_b = hint(ui, ax, r.b(), c2, about);
    let right_b = match app.status.as_ref().and_then(|s| s.vpn.clone()) {
        Some(vpn) => current_vpn(app, ui, ax, right_b, c2, &vpn, follow && !view.on),
        None => right_b,
    };
    y = if two { left_b.max(right_b) } else { right_b };
    for why in [&z.lists_problem, &z.youtube_ws_problem].into_iter().flatten() {
        y = inline_banner(ui, x, y, w, why, th.red_soft) + ui.px(GAP);
    }

    // низ: наборы и удаление службы
    ui.hline(x, y, w, th.line);
    y += ui.px(12.0);
    let packs: Vec<String> = z
        .packs
        .iter()
        .filter(|p| p.installed || p.legacy)
        .map(|p| format!("{} {} · {}", p.title, if p.legacy { "(zapret 1)".to_string() } else { p.version.clone().unwrap_or("?".into()) }, p.dir))
        .collect();
    let foot = if packs.is_empty() { z.dir.clone() } else { packs.join("  |  ") };
    let fm = ui.mono(12.0);
    let del_w = if installed { ui.icon_btn_w("Удалить службу", true) + ui.px(16.0) } else { 0 };
    let foot_h = ui.para_h(w - del_w, fm, &foot);
    let row_h = foot_h.max(if installed { ui.btn_h(true) } else { 0 });
    ui.para(x, y + (row_h - foot_h) / 2, w - del_w, fm, th.faint, &foot);
    if installed {
        let lx = x + w - ui.icon_btn_w("Удалить службу", true);
        let (br, del) = ui.icon_button(id("remove"), lx, y + (row_h - ui.btn_h(true)) / 2, Icon::Trash, "Удалить службу", Btn::Normal, !busy, true);
        // остановленная служба всё равно зарегистрирована в Windows — поэтому кнопка видна и тогда
        ui.tooltip(id("remove"), br, "Убирает службу zapret из Windows (она есть, даже когда запрет выключен) и драйвер WinDivert.
Папки запрета и ваши списки остаются. Чтобы вернуть — выберите стратегию.");
        if del {
            app.confirm(
                "Удалить службу zapret?",
                "Запрет остановится, служба и драйвер WinDivert будут удалены. Файлы в папке запрета и ваши списки останутся.",
                "Удалить",
                true,
                |app| {
                    app.run("zapret", || api::zapret_action(api::ZAction::Remove), |app, z| {
                        app.set_zapret(z);
                        app.toast("Служба удалена");
                    });
                },
            );
        }
    }
    y + row_h
}

/// VPN, через который сейчас всё идёт. paused — запрет выключен из-за него.
fn current_vpn(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32, vpn: &Vpn, paused: bool) -> i32 {
    let f = ui.font(12.0, false);
    ui.text_fit(x, y, w, f, ui.th.faint, &format!("Сейчас включён VPN: {}", vpn.name()));
    let r = vpn_kind(app, ui, x, y + ui.lh(f) + ui.px(8.0), vpn, false);
    let about = if app.settings.vpns.is_work(vpn) {
        "Закрытых сайтов он не открывает, поэтому запрет при нём не выключаю, а подбор и эволюция работают как обычно"
    } else if paused {
        "Через него открыто всё, поэтому запрет выключен, а подбор и эволюция не начнутся. Выключите VPN, и запрет запустится снова"
    } else {
        "Через него открыто всё, поэтому подбор и эволюция при нём не начнутся"
    };
    hint(ui, x, r.b(), w, about)
}

/// Стратегия, которая стояла до нынешней: новая могла оказаться хуже.
fn previous(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32, old: String, can: bool) -> i32 {
    let (f, l) = (ui.font(13.0, false), "Вернуть прежнюю");
    let (bw, bh) = (ui.btn_w(l, true), ui.btn_h(true));
    let about = format!("До этого стояла {old}");
    let tw = ui.tw(f, &about).min(w - bw - ui.px(12.0));
    ui.text_fit(x, y + (bh - ui.lh(f)) / 2, tw, f, ui.th.muted, &about);
    if ui.button(id("previous"), x + tw + ui.px(12.0), y, l, Btn::Normal, can, true).1 {
        app.switch_strategy(old.clone(), move |app| app.toast(format!("Снова стоит {old}")));
    }
    y + bh + ui.px(16.0)
}

// ---------- маршруты ----------

pub struct Flow {
    pub what: String,
    pub sub: String,
    pub n: usize,
    pub unit: Unit,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Unit {
    Nets,
    Domains,
    Programs,
}

/// Потоки одного маршрута: что и сколько идёт через запрет / напрямую.
pub fn flows_for(split: &crate::core::split::Snapshot, route: &str, ipset_mode: &str) -> Vec<Flow> {
    let mut out = Vec::new();
    if route == "zapret" && split.base_size > 0 {
        let on = ipset_mode == "loaded";
        out.push(Flow { what: "Списки Flowseal".into(), sub: if on { String::new() } else { "IPSet выключен".into() }, n: if on { split.base_size } else { 0 }, unit: Unit::Nets });
    }
    for p in split.profiles.iter().filter(|p| p.profile.route == route) {
        let nd = p.profile.domains.len();
        out.push(Flow { what: p.profile.name.clone(), sub: if nd > 0 { format!("+ {nd} {}", domains(nd)) } else { String::new() }, n: p.total, unit: Unit::Nets });
    }
    for r in split.rules.iter().filter(|r| r.rule.enabled && r.rule.kind == "geo" && r.rule.route == route) {
        out.push(Flow { what: country(&r.rule.value), sub: "GeoIP".into(), n: r.size.unwrap_or(0), unit: Unit::Nets });
    }
    let own: Vec<_> = split.rules.iter().filter(|r| r.rule.enabled && r.rule.route == route && r.rule.kind != "geo").collect();
    let dom = own.iter().filter(|r| r.rule.kind == "domain").count();
    let ip = own.iter().filter(|r| r.rule.kind == "ip").count();
    if dom > 0 {
        out.push(Flow { what: "Свои домены".into(), sub: String::new(), n: dom, unit: Unit::Domains });
    }
    if ip > 0 {
        out.push(Flow { what: "Свои IP".into(), sub: String::new(), n: ip, unit: Unit::Nets });
    }
    let apps = own.iter().filter(|r| r.rule.kind == "app").count();
    if apps > 0 {
        out.push(Flow { what: "Свои программы".into(), sub: String::new(), n: apps, unit: Unit::Programs });
    }
    out
}

pub fn net_total(f: &[Flow]) -> usize {
    f.iter().filter(|x| x.unit == Unit::Nets).map(|x| x.n).sum()
}

pub fn country(cc: &str) -> String {
    super::split::COUNTRIES.iter().find(|c| c.0 == cc).map(|c| c.1.to_string()).unwrap_or_else(|| cc.to_string())
}

fn routes(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let th = ui.th;
    let (Some(split), Some(st)) = (app.split.as_ref(), app.status.as_ref()) else {
        return title(ui, x, y, "Маршруты", "загрузка…");
    };
    let mode = st.zapret.ipset_mode.clone();
    let z = flows_for(split, "zapret", &mode);
    let d = flows_for(split, "direct", &mode);
    let (nz, nd) = (net_total(&z), net_total(&d));
    let dom_z = split.rules.iter().filter(|r| r.rule.enabled && r.rule.kind == "domain" && r.rule.route == "zapret").count()
        + split.profiles.iter().filter(|p| p.profile.route == "zapret").map(|p| p.profile.domains.len()).sum::<usize>();
    let sub = format!("через запрет {} {} и {} {} · напрямую {}", fmt(nz), nets(nz), fmt(dom_z), domains(dom_z), fmt(nd));
    let mut y = title(ui, x, y, "Маршруты", &sub) + ui.px(12.0);
    // полоса долей: янтарное — через запрет, бирюзовое — напрямую
    let bar = Rect::new(x, y, w, ui.px(12.0));
    let gap = ui.px(3.0);
    let total = (nz + nd) as f64;
    if nz + nd == 0 {
        ui.rrect(bar, 4.0, th.raised, None);
    } else {
        let min = ui.px(6.0);
        let zw = if nd == 0 { w } else if nz == 0 { 0 } else { ((w - gap) as f64 * nz as f64 / total).round().clamp(min as f64, (w - gap - min) as f64) as i32 };
        let dx = if zw > 0 { zw + gap } else { 0 };
        for (sx, sw, n, c, name) in [(0, zw, nz, th.amber, "Через запрет"), (dx, w - dx, nd, th.teal, "Напрямую")] {
            if n > 0 {
                let seg = Rect::new(x + sx, y, sw, bar.h);
                ui.rrect(seg, 4.0, c, None);
                ui.tooltip(id(name), seg, &format!("{name}: {} {}", fmt(n), nets(n)));
            }
        }
    }
    y += bar.h + ui.px(20.0);
    let (c1, _) = cols2(ui, w);
    if two_cols(ui, w) {
        let gap = ui.px(32.0);
        let a = lane(ui, x, y, c1 - (gap - ui.px(GAP)) / 2, "zapret", "Через запрет", &z);
        let x2 = x + c1 + ui.px(GAP) + (gap - ui.px(GAP)) / 2;
        let b = lane(ui, x2, y, x + w - x2, "direct", "Напрямую", &d);
        a.max(b)
    } else {
        let a = lane(ui, x, y, w, "zapret", "Через запрет", &z);
        lane(ui, x, a + ui.px(20.0), w, "direct", "Напрямую", &d)
    }
}

/// Один маршрут: цветная метка, название, итог и строки «что — сколько».
fn lane(ui: &mut Ui, x: i32, y: i32, w: i32, route: &str, name: &str, flows: &[Flow]) -> i32 {
    let th = ui.th;
    let c = if route == "zapret" { th.amber } else { th.teal };
    let fb = ui.font(14.0, true);
    let f = ui.font(13.0, false);
    let fs = ui.font(12.0, false);
    let d = ui.px(8.0);
    ui.rrect(Rect::new(x, y + (ui.lh(fb) - d) / 2, d, d), 2.0, c, None);
    ui.text(x + d + ui.px(8.0), y, fb, th.text, name);
    let total = net_total(flows);
    if total > 0 {
        ui.text_right(x + w, y, fb, th.text, &format!("{} {}", fmt(total), nets(total)));
    }
    let mut y = y + ui.lh(fb) + ui.px(8.0);
    ui.hline(x, y, w, th.line2);
    y += ui.px(8.0);
    if flows.is_empty() {
        return y + ui.para(x, y, w, f, th.faint, "Пока пусто. Добавьте правило во вкладке «Сплит»");
    }
    for fl in flows {
        let unit = match fl.unit {
            Unit::Nets => nets(fl.n),
            Unit::Domains => domains(fl.n),
            Unit::Programs => plural(fl.n, "программа", "программы", "программ"),
        };
        let n = format!("{} {unit}", fmt(fl.n));
        let nw = ui.tw(f, &n);
        let ww = ui.text(x, y, f, th.text, &ui.fonts.ellipsize(f, &fl.what, w - nw - ui.px(80.0)));
        if !fl.sub.is_empty() {
            ui.text(x + ww + ui.px(8.0), y + (ui.lh(f) - ui.lh(fs)) / 2, fs, th.faint, &fl.sub);
        }
        ui.text_right(x + w, y, f, th.muted, &n);
        y += ui.lh(f) + ui.px(8.0);
    }
    y - ui.px(8.0)
}

// ---------- игры, IPSet, TG ----------

fn games(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let Some(st) = app.status.as_ref() else { return y };
    let gf = match st.zapret.game_filter.mode.as_str() {
        "all" => "TCP + UDP",
        "tcp" => "только TCP",
        "udp" => "только UDP",
        _ => "выключен",
    };
    let profiles = app.split.as_ref().map(|s| s.profiles.clone()).unwrap_or_default();
    let by = |r: &str| profiles.iter().filter(|p| p.profile.route == r).map(|p| p.profile.name.clone()).collect::<Vec<_>>();
    let mut parts = Vec::new();
    if !by("zapret").is_empty() {
        parts.push(format!("через запрет: {}", by("zapret").join(", ")));
    }
    if !by("direct").is_empty() {
        parts.push(format!("напрямую: {}", by("direct").join(", ")));
    }
    let prof = if !parts.is_empty() { parts.join("; ") } else if profiles.is_empty() { "нет".into() } else { "все «не трогать»".into() };
    let y = title(ui, x, y, "Игры", "");
    let y = kv(ui, x, y, w, &[("Игровой фильтр", gf.into()), ("Профили", prof)]);
    let by_ = y + ui.px(12.0);
    if ui.button(id("to-games"), x, by_, "Настроить игры", Btn::Normal, true, false).1 {
        app.go(Tab::Games);
    }
    by_ + ui.btn_h(false)
}

fn ipset(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let Some(mode) = app.status.as_ref().map(|s| s.zapret.ipset_mode.clone()) else { return y };
    let y = title(ui, x, y, "Режим IPSet", "");
    let y = hint(ui, x, y, w, "Какие IP-адреса запрет обрабатывает по списку ipset-all.txt");
    let busy = app.is_busy("ipset") || app.job_running();
    let (r, v) = ui.seg(id("ipset-mode"), x, y, &[("loaded", "По списку"), ("none", "Никакие"), ("any", "Все")], &mode, !busy);
    if let Some(m) = v {
        app.run("ipset", move || api::ipset_mode(&m), |app, (z, restart)| {
            app.set_zapret(z);
            if restart {
                app.restart_needed = true;
            }
            app.load_split();
            app.toast("Режим IPSet изменён");
        });
    }
    kv(ui, x, r.b(), w, &[
        ("По списку", "база Flowseal и ваши «через запрет»".into()),
        ("Никакие", "IP-обход выключен, работают только домены".into()),
        ("Все", "любой IP, кроме исключений (для отладки)".into()),
    ])
}

fn tg_mini(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let th = ui.th;
    let Some(tg) = app.status.as_ref().map(|s| s.tg.clone()) else { return y };
    let view = tg_view(&tg);
    let h = ui.px(36.0);
    big_lamp(ui, x, y + (h - ui.px(32.0)) / 2, view.lamp, true);
    let fe = ui.font(12.0, false);
    let f = ui.font(14.0, false);
    ui.text(x + ui.px(48.0), y, fe, th.faint, "TG WS Proxy");
    let line = match &tg.version {
        Some(v) => format!("{} · {v}", view.label),
        None => view.label.clone(),
    };
    ui.text(x + ui.px(48.0), y + ui.lh(fe) - ui.px(2.0), f, th.text, &line);
    let bw = ui.btn_w("Открыть", false);
    if ui.button(id("to-tg"), x + w - bw, y, "Открыть", Btn::Normal, true, false).1 {
        app.go(Tab::Telegram);
    }
    y + h
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::zapret;
    use crate::ui::gfx::Fonts;
    use crate::ui::theme;
    use crate::ui::ui::{Input, Persist};

    /// На экране 1920×1080 с масштабом 150 % окно открывается шириной 1240: «Подбор» там налезал на автозапуск.
    #[test]
    fn buttons_do_not_overlap() {
        let (fonts, inp) = (Fonts::new(), Input::default());
        let mut app = App::new();
        let general = "general".to_string();
        let z = zapret::Status { exists: true, service: Some("stopped".into()), strategy: Some(general.clone()), strategies: vec![general], ..Default::default() };
        app.status = Some(api::Status { zapret: z, ..Default::default() });
        for scale in [1.0, 1.1, 1.25] {
            for w in (960..=1400).step_by(20) {
                let mut st = Persist::default();
                let mut ui = Ui::new(&fonts, theme::DARK, scale, &inp, &mut st, w, 900);
                crate::app::draw(&mut app, &mut ui);
                for (i, a) in ui.zones.iter().enumerate() {
                    for b in &ui.zones[i + 1..] {
                        assert!(a.intersect(b).is_empty(), "окно {w}, масштаб {scale}: {a:?} и {b:?}");
                    }
                }
            }
        }
    }
}

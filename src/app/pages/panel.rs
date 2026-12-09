//! «Пульт»: служба запрета, схема маршрутов, игры, режим IPSet, прокси Telegram.

use crate::app::{tg_view, zapret_view, App, Tab};
use crate::core::api;
use crate::core::zapret::KINLAY_TAG;
use crate::ui::gfx::Rect;
use crate::ui::ui::{id, Btn, Item, Ui};

use super::{card, cols2, domains, fmt, hint, kv, label, nets, title, two_cols, GAP};

#[derive(Default)]
pub struct State {
    /// выбранная в списке стратегия (пусто — установленная или первая)
    strategy: String,
}

pub fn draw(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let gap = ui.px(GAP);
    let mut y = card(app, ui, x, y, w, engine) + gap;
    y = card(app, ui, x, y, w, routes) + gap;
    let (c1, c2) = cols2(ui, w);
    if two_cols(ui, w) {
        let a = card(app, ui, x, y, c1, games);
        let b = card(app, ui, x + c1 + gap, y, c2, ipset);
        y = a.max(b) + gap;
    } else {
        y = card(app, ui, x, y, w, games) + gap;
        y = card(app, ui, x, y, w, ipset) + gap;
    }
    card(app, ui, x, y, w, tg_mini)
}

/// Большая лампа 44 px.
pub fn big_lamp(ui: &mut Ui, x: i32, y: i32, state: &str, small: bool) {
    let th = ui.th;
    let c = match state {
        "green" => th.green,
        "amber" => th.amber,
        "red" => th.red,
        _ => th.faint,
    };
    let d = ui.px(if small { 32.0 } else { 44.0 });
    let r = d / 2;
    ui.circle(x + r, y + r, r, c.with_alpha(0.32).over(th.line.over(th.panel)));
    ui.circle(x + r, y + r, r - ui.px(1.0).max(1), c.with_alpha(0.12).over(th.raised));
    ui.circle(x + r, y + r, ui.px(if small { 6.0 } else { 8.0 }), c);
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
    let sub_h = ui.para(tx, y + ui.lh(fe) + ui.px(34.0), sub_w, fs, th.faint, &view.sub);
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
    let ly = label(ui, x, y, "Стратегия");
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
    let sel_w = (c1 - b1 - b2 - ui.px(16.0)).max(ui.px(220.0));
    let sr = Rect::new(x, ly, sel_w, ui.px(36.0));
    if let Some(v) = ui.select(id("strategy"), sr, &items, &strategy, !z.strategies.is_empty()) {
        app.pages.panel.strategy = v;
    }
    let (r1, inst) = ui.button(id("install"), sr.r() + ui.px(8.0), ly, inst_label, Btn::Normal, !strategy.is_empty() && !busy, false);
    if ui.button(id("to-scan"), r1.r() + ui.px(8.0), ly, "Подбор", Btn::Normal, true, false).1 {
        app.go(Tab::Scan);
    }
    if inst {
        let s = strategy.clone();
        let (t, body, ok) = if installed {
            (format!("Переключить службу на «{s}»?"), "Аргументы службы пересоберутся из выбранного .bat. Если запрет работает — перезапустите его после этого.".to_string(), "Переключить")
        } else {
            (format!("Установить службу со стратегией «{s}»?"), "Служба будет создана без автозапуска и не запустится сама — включите её кнопкой «Запустить», когда понадобится.".to_string(), "Установить")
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
    let left_b = hint(ui, x, ly + ui.px(36.0) + ui.px(4.0), c1, "Стратегии двух наборов: Flowseal и kinlay0 (если установлен). Не знаете, какую выбрать, или сайт не открывается — «Подбор» проверит все на нужных сайтах");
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
    let right_b = hint(ui, ax, ay2 + ui.px(28.0), c2, "Выключен — запрет стартует только по кнопке «Запустить»");
    y = if two { left_b.max(right_b) } else { right_b };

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
    let del_w = if installed { ui.tw(ui.font(12.0, true), "Удалить службу") + ui.px(16.0) } else { 0 };
    let fh_ = ui.para(x, y, w - del_w, fm, th.faint, &foot);
    if installed {
        let fl = ui.font(12.0, true);
        let lx = x + w - ui.tw(fl, "Удалить службу");
        let (br, del) = ui.button(id("remove"), lx, y, "Удалить службу", Btn::LinkDanger, !busy, true);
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
    y + fh_
}

// ---------- маршруты ----------

pub struct Flow {
    pub key: String,
    pub what: String,
    pub sub: String,
    pub n: usize,
    pub nets: bool,
}

/// Потоки одного маршрута: что и сколько идёт через запрет / напрямую.
pub fn flows_for(split: &crate::core::split::Snapshot, route: &str, ipset_mode: &str) -> Vec<Flow> {
    let mut out = Vec::new();
    if route == "zapret" && split.base_size > 0 {
        let on = ipset_mode == "loaded";
        out.push(Flow { key: "base".into(), what: "Списки Flowseal".into(), sub: if on { String::new() } else { "IPSet выключен".into() }, n: if on { split.base_size } else { 0 }, nets: true });
    }
    for p in split.profiles.iter().filter(|p| p.profile.route == route) {
        let nd = p.profile.domains.len();
        out.push(Flow { key: format!("p{}", p.profile.id), what: p.profile.name.clone(), sub: if nd > 0 { format!("+ {nd} {}", domains(nd)) } else { String::new() }, n: p.total, nets: true });
    }
    for r in split.rules.iter().filter(|r| r.rule.enabled && r.rule.kind == "geo" && r.rule.route == route) {
        out.push(Flow { key: format!("g{}", r.rule.id), what: country(&r.rule.value), sub: "GeoIP".into(), n: r.size.unwrap_or(0), nets: true });
    }
    let own: Vec<_> = split.rules.iter().filter(|r| r.rule.enabled && r.rule.route == route && r.rule.kind != "geo").collect();
    let dom = own.iter().filter(|r| r.rule.kind == "domain").count();
    let ip = own.iter().filter(|r| r.rule.kind == "ip").count();
    if dom > 0 {
        out.push(Flow { key: "dom".into(), what: "Свои домены".into(), sub: String::new(), n: dom, nets: false });
    }
    if ip > 0 {
        out.push(Flow { key: "ip".into(), what: "Свои IP".into(), sub: String::new(), n: ip, nets: true });
    }
    out
}

pub fn net_total(f: &[Flow]) -> usize {
    f.iter().filter(|x| x.nets).map(|x| x.n).sum()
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
    let base = z.iter().find(|f| f.key == "base").map(|f| f.n).unwrap_or(0);
    let dom_z = split.rules.iter().filter(|r| r.rule.enabled && r.rule.kind == "domain" && r.rule.route == "zapret").count()
        + split.profiles.iter().filter(|p| p.profile.route == "zapret").map(|p| p.profile.domains.len()).sum::<usize>();
    let sub = format!("через запрет {} {} и {} {} · напрямую {}", fmt(nz), nets(nz), fmt(dom_z), domains(dom_z), fmt(nd));
    let mut y = title(ui, x, y, "Маршруты", &sub) + ui.px(12.0);
    // полоса долей
    let bar = Rect::new(x, y, w, ui.px(8.0));
    ui.rrect(bar, 4.0, th.raised, None);
    let total = (nz + nd).max(1) as f64;
    let mut bx = x;
    for (n, c, tip) in [(base, th.amber, "Списки Flowseal"), (nz - base, th.amber.with_alpha(0.55), "Игры и ваши правила через запрет"), (nd, th.teal, "Напрямую")] {
        if n == 0 {
            continue;
        }
        let bw = ((w as f64) * n as f64 / total).round() as i32;
        let seg = Rect::new(bx, y, bw.max(ui.px(2.0)), bar.h);
        ui.rect(seg, c);
        ui.tooltip(id(tip), seg, tip);
        bx += bw;
    }
    y += bar.h + ui.px(16.0);
    let (c1, c2) = cols2(ui, w);
    if two_cols(ui, w) {
        let a = lane(ui, x, y, c1, "zapret", "Через запрет", &z);
        let b = lane(ui, x + c1 + ui.px(GAP), y, c2, "direct", "Напрямую", &d);
        a.max(b)
    } else {
        let a = lane(ui, x, y, w, "zapret", "Через запрет", &z);
        lane(ui, x, a + ui.px(12.0), w, "direct", "Напрямую", &d)
    }
}

fn lane(ui: &mut Ui, x: i32, y: i32, w: i32, route: &str, name: &str, flows: &[Flow]) -> i32 {
    let th = ui.th;
    let c = if route == "zapret" { th.amber } else { th.teal };
    let idx = ui.reserve();
    let pad = ui.px(14.0);
    let (ix, iw) = (x + pad, w - 2 * pad);
    let mut cy = y + pad;
    let fb = ui.font(13.0, true);
    let f = ui.font(13.0, false);
    let fs = ui.font(12.0, false);
    let under = ui.under;
    ui.under = th.panel;
    ui.text(ix, cy, fb, c, name);
    let total = net_total(flows);
    if total > 0 {
        ui.text_right(ix + iw, cy, f, th.muted, &format!("{} {}", fmt(total), nets(total)));
    }
    cy += ui.lh(fb) + ui.px(10.0);
    let max = flows.iter().filter(|f| f.nets).map(|f| f.n).max().unwrap_or(1).max(1);
    if flows.is_empty() {
        cy += ui.para(ix, cy, iw, f, th.faint, "Ничего — добавьте правило во вкладке «Сплит»");
    }
    for fl in flows {
        let n = format!("{} {}", fmt(fl.n), if fl.nets { nets(fl.n) } else { domains(fl.n) });
        let nw = ui.tw(f, &n);
        let ww = ui.text(ix, cy, f, th.text, &ui.fonts.ellipsize(f, &fl.what, iw - nw - ui.px(80.0)));
        if !fl.sub.is_empty() {
            ui.text(ix + ww + ui.px(8.0), cy + (ui.lh(f) - ui.lh(fs)) / 2, fs, th.faint, &fl.sub);
        }
        ui.text_right(ix + iw, cy, f, th.muted, &n);
        cy += ui.lh(f) + ui.px(4.0);
        if fl.nets {
            let mr = Rect::new(ix, cy, iw, ui.px(4.0));
            ui.rrect(mr, 2.0, th.line, None);
            let mw = ((iw as f64) * fl.n as f64 / max as f64).max(1.0) as i32;
            ui.rrect(Rect::new(ix, cy, mw.max(ui.px(4.0)), mr.h), 2.0, c, None);
            cy += mr.h + ui.px(8.0);
        } else {
            cy += ui.px(4.0);
        }
    }
    let r = Rect::new(x, y, w, cy - y + pad - ui.px(4.0));
    let rad = ui.px(10.0);
    // 60-30-10: карточка нейтральная, акцент — только полоска слева и шкалы
    ui.fill_reserved(idx, crate::ui::gfx::Cmd::RRect(r, rad, th.panel, Some((th.line, ui.px(1.0).max(1)))));
    ui.rrect(Rect::new(r.x, r.y + rad, ui.px(3.0).max(2), r.h - 2 * rad), 1.5, c, None);
    ui.under = under;
    r.b()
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
        ("Все", "любой IP кроме исключений — для отладки".into()),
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

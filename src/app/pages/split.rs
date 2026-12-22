//! «Сплит»: свои правила — домены, IP и страны — через запрет или напрямую.

use crate::app::App;
use crate::core::api;
use crate::core::net::HostCheck;
use crate::core::split::{RulePatch, RuleView};
use crate::ui::gfx::{Icon, Rect};
use crate::ui::ui::{id, id2, Btn, Ui};

use super::{card, fmt, hint, intro, nets, title, GAP};

pub const COUNTRIES: &[(&str, &str)] = &[
    ("RU", "Россия"), ("BY", "Беларусь"), ("KZ", "Казахстан"), ("UA", "Украина"), ("AM", "Армения"), ("GE", "Грузия"), ("AZ", "Азербайджан"),
    ("UZ", "Узбекистан"), ("KG", "Киргизия"), ("TJ", "Таджикистан"), ("MD", "Молдова"), ("TR", "Турция"), ("FI", "Финляндия"), ("EE", "Эстония"),
    ("LV", "Латвия"), ("LT", "Литва"), ("PL", "Польша"), ("DE", "Германия"), ("NL", "Нидерланды"), ("FR", "Франция"), ("GB", "Великобритания"),
    ("SE", "Швеция"), ("US", "США"), ("CN", "Китай"), ("JP", "Япония"),
];

pub const ROUTES: [(&str, &str); 2] = [("direct", "Напрямую"), ("zapret", "Через запрет")];

pub struct State {
    value: String,
    note: String,
    route: String,
    cc: String,
    geo_route: String,
    filter: String,
    check: Option<(HostCheck, bool)>,
    map_open: bool,
}

impl Default for State {
    fn default() -> Self {
        State { value: String::new(), note: String::new(), route: "direct".into(), cc: String::new(), geo_route: "direct".into(), filter: "all".into(), check: None, map_open: false }
    }
}

/// Проверка доступа к домену (в фоне), результат — в карточку.
fn check(app: &mut App, host: String) {
    if host.trim().is_empty() {
        app.toast_err("Введите домен");
        return;
    }
    app.run("check-host", move || api::check_host(host.trim()), |app, r| app.pages.split.check = Some(r));
}

pub fn draw(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let gap = ui.px(GAP);
    let mut y = intro(
        ui,
        x,
        y,
        w,
        "Сплит: что через запрет, а что напрямую",
        "Незаблокированным сайтам обход не нужен, пустите их напрямую. Заблокированное, чего нет в списках Flowseal, пустите через запрет. Домен охватывает все поддомены",
    ) + ui.px(20.0);
    let busy = app.is_busy("split") || app.job_running();

    // правило
    y = card(app, ui, x, y, w, |app, ui, x, y, w| {
        let h = ui.px(36.0);
        let (sw, _) = (ui.px(240.0), 0);
        let b1 = ui.icon_btn_w("Добавить", false);
        let b2 = ui.btn_w("Проверить доступ", false);
        // точная ширина переключателя: иначе ряд не доходит до правого края
        let seg_w = {
            let f = ui.font(13.0, false);
            ROUTES.iter().map(|(_, l)| ui.tw(f, l) + ui.px(24.0)).sum::<i32>() + ui.px(6.0)
        };
        let note_w = ui.px(160.0);
        let wide = w > seg_w + note_w + b1 + b2 + sw + ui.px(40.0);
        let st = &mut app.pages.split;
        let vw = if wide { w - seg_w - note_w - b1 - b2 - 4 * ui.px(8.0) } else { w };
        let (_, enter) = ui.edit(id("sp-value"), Rect::new(x, y, vw, h), &mut st.value, "example.com, https://site.ru/page или 1.2.3.0/24", true);
        let (mut cx, mut cy) = if wide { (x + vw + ui.px(8.0), y) } else { (x, y + h + ui.px(8.0)) };
        let (r, v) = ui.seg(id("sp-route"), cx, cy - ui.px(1.0), &ROUTES, &st.route, true);
        if let Some(v) = v {
            st.route = v;
        }
        cx = r.r() + ui.px(8.0);
        ui.edit(id("sp-note"), Rect::new(cx, cy, note_w, h), &mut st.note, "Заметка", true);
        cx += note_w + ui.px(8.0);
        if !wide && cx + b1 + b2 + ui.px(8.0) > x + w {
            cx = x;
            cy += h + ui.px(8.0);
        }
        let can = !st.value.trim().is_empty() && !busy;
        let (r1, add) = ui.icon_button(id("sp-add"), cx, cy, Icon::Plus, "Добавить", Btn::Solid, can, false);
        let (r2, chk) = ui.button(id("sp-check"), r1.r() + ui.px(8.0), cy, "Проверить доступ", Btn::Normal, !app.is_busy("check-host"), false);
        if (add || (enter && can)) && !busy {
            let st = &app.pages.split;
            let (value, route, note) = (st.value.trim().to_string(), st.route.clone(), st.note.clone());
            app.run("split", move || api::rule_add(&value, &route, &note, None), move |app, r| {
                app.apply_split(r);
                let st = &mut app.pages.split;
                let label = if st.route == "direct" { "Напрямую" } else { "Через запрет" };
                let v = std::mem::take(&mut st.value);
                st.note.clear();
                app.toast(format!("{label}: {v}"));
            });
        }
        if chk {
            let v = app.pages.split.value.clone();
            check(app, v);
        }
        r2.b()
    }) + gap;

    // страна
    y = card(app, ui, x, y, w, |app, ui, x, y, w| {
        let th = ui.th;
        let h = ui.px(36.0);
        let fb = ui.font(14.0, true);
        let fs = ui.font(12.0, false);
        ui.text(x, y, fb, th.text, "GeoIP");
        ui.text(x, y + ui.lh(fb), fs, th.faint, "страна целиком");
        // узкое окно: сначала сжимаем список стран, потом кнопка уходит на вторую строку
        let g = ui.px(8.0);
        let left = ui.px(110.0);
        let bw = ui.icon_btn_w("Добавить страну", false);
        let segw = {
            let f = ui.font(13.0, false);
            ROUTES.iter().map(|(_, l)| ui.tw(f, l) + ui.px(24.0)).sum::<i32>() + ui.px(6.0)
        };
        let room = w - left - segw - bw - 2 * g;
        let wrap = room < ui.px(130.0);
        let sel_w = if wrap { w - left - segw - g } else { room }.clamp(ui.px(100.0), ui.px(200.0));
        let mut cx = x + left;
        let st = &mut app.pages.split;
        let items: Vec<crate::ui::ui::Item> = COUNTRIES.iter().map(|(c, n)| crate::ui::ui::Item::Value(c.to_string(), format!("{c} · {n}"))).collect();
        if let Some(v) = ui.select(id("geo-cc"), Rect::new(cx, y, sel_w, h), &items, &st.cc, true) {
            st.cc = v;
        }
        if st.cc.is_empty() {
            let f = ui.font(14.0, false);
            ui.text(cx + ui.px(12.0), y + (h - ui.lh(f)) / 2, f, th.faint, "Страна");
        }
        cx += sel_w + g;
        let (r, v) = ui.seg(id("geo-route"), cx, y - ui.px(1.0), &ROUTES, &st.geo_route, true);
        if let Some(v) = v {
            st.geo_route = v;
        }
        let (bx, by) = if wrap { (x + left, y + h + g) } else { (x + w - bw, y) };
        let can = st.cc.len() == 2 && !busy;
        if ui.icon_button(id("geo-add"), bx, by, Icon::Plus, "Добавить страну", Btn::Solid, can, false).1 {
            let (cc, route) = (st.cc.clone(), st.geo_route.clone());
            app.run("split", move || api::rule_add(&cc, &route, "", Some("geo")), move |app, r| {
                app.apply_split(r);
                let st = &mut app.pages.split;
                let name = super::panel::country(&st.cc);
                let route = if st.geo_route == "direct" { "напрямую" } else { "через запрет" };
                st.cc.clear();
                app.toast(format!("{name}: {route}"));
            });
        }
        let hx = r.r() + ui.px(16.0);
        let f = ui.font(13.0, false);
        let note = "Заблокированное из списков Flowseal и ваши игры «через запрет» из страны вычитаются автоматически";
        let hw = bx - ui.px(16.0) - hx;
        if !wrap && hw >= ui.px(200.0) {
            y + h.max(ui.para(hx, y, hw, f, th.muted, note))
        } else {
            let ny = by + h + ui.px(12.0);
            ny + ui.para(x, ny, w, f, th.muted, note)
        }
    }) + gap;

    // результат проверки
    if let Some((r, zapret_on)) = app.pages.split.check.clone() {
        y = card(app, ui, x, y, w, |app, ui, x, y, w| {
            let th = ui.th;
            let fb = ui.font(15.0, true);
            let mut cx = x + ui.text(x, y, fb, th.text, &format!("{}  ", r.host));
            cx += ui.text(cx, y, fb, if r.ok { th.teal } else { th.red }, if r.ok { "открывается" } else { "не открывается" });
            ui.text(cx + ui.px(10.0), y + ui.px(2.0), ui.mono(12.0), th.faint, &format!("{} мс", r.ms));
            let fl = ui.font(12.0, true);
            let cw = ui.tw(fl, "Скрыть");
            if ui.button(id("chk-close"), x + w - cw, y + ui.px(2.0), "Скрыть", Btn::Link, true, true).1 {
                app.pages.split.check = None;
            }
            let mut row = super::Row::new(ui, x, y + ui.lh(fb) + ui.px(10.0), w);
            row.h = ui.px(24.0);
            let f = ui.font(12.0, false);
            for s in &r.steps {
                let name = match s.step.as_str() {
                    "dns" => "DNS",
                    "tcp" => "TCP 443",
                    "tls" => "TLS",
                    "http" => "HTTP",
                    o => o,
                };
                let text = ui.fonts.ellipsize(f, &format!("{name}: {}", s.detail), w);
                let tw = ui.tw(f, &text) + ui.px(16.0);
                let (sx, sy) = row.place(ui, tw, ui.px(24.0));
                let rr = Rect::new(sx, sy, tw, ui.px(24.0));
                let c = if s.ok { th.green } else { th.red };
                ui.rrect(rr, 6.0, c.with_alpha(0.12), Some(c.with_alpha(0.35)));
                let under = ui.under;
                ui.under = c.with_alpha(0.12).over(th.panel);
                ui.text(sx + ui.px(8.0), sy + (rr.h - ui.lh(f)) / 2, f, th.text, &text);
                ui.under = under;
                ui.tooltip(id2(id("step"), &s.step), rr, &s.detail);
            }
            let verdict = if zapret_on {
                "Запрет сейчас работает, проверка шла через него, если домен в его списках"
            } else if r.ok {
                "Запрет выключен, а сайт открывается. Он не заблокирован, его можно пустить напрямую"
            } else {
                "Запрет выключен, и сайт не открывается. Вероятно, он заблокирован: отправьте его через запрет"
            };
            hint(ui, x, row.bottom() + ui.px(6.0), w, verdict) - ui.px(12.0)
        }) + gap;
    }

    // список правил
    y = card(app, ui, x, y, w, |app, ui, x, y, w| rules(app, ui, x, y, w, busy)) + gap;

    // игры: их подсети и домены тоже идут через запрет или напрямую — показываем здесь же
    y = card(app, ui, x, y, w, |app, ui, x, y, w| games(app, ui, x, y, w, busy)) + gap;

    // куда записывается
    card(app, ui, x, y, w, |app, ui, x, y, w| {
        let th = ui.th;
        let open = app.pages.split.map_open;
        let f = ui.font(14.0, true);
        let r = Rect::new(x, y, w, ui.lh(f));
        if ui.click(id("sp-map"), r) {
            app.pages.split.map_open = !open;
        }
        ui.icon(x, y + ui.px(2.0), 16.0, th.muted, if open { Icon::ChevronDown } else { Icon::ChevronRight });
        ui.text(x + ui.px(20.0), y, f, th.text, "Куда это записывается");
        let mut y = r.b();
        if open {
            y += ui.px(12.0);
            let c1 = ui.px(180.0);
            let c2 = (w - c1) / 2;
            let fh = ui.font(13.0, true);
            let fm = ui.mono(12.0);
            ui.text(x + c1, y, fh, th.teal, "Напрямую");
            ui.text(x + c1 + c2, y, fh, th.amber, "Через запрет");
            y += ui.lh(fh) + ui.px(8.0);
            for (k, a, b) in [("Домен", "lists/list-exclude-user.txt", "lists/list-general-user.txt"), ("IP / подсеть / страна", "lists/ipset-exclude-user.txt", "добавляется в lists/ipset-all.txt")] {
                ui.hline(x, y - ui.px(4.0), w, th.line);
                ui.text(x, y, fh, th.text, k);
                ui.text_fit(x + c1, y, c2 - ui.px(8.0), fm, th.muted, a);
                ui.text_fit(x + c1 + c2, y, c2, fm, th.muted, b);
                y += ui.lh(fh) + ui.px(10.0);
            }
            y = hint(ui, x, y, w, "Исключение сильнее включения. Запрет читает списки при старте, поэтому после изменений его нужно перезапустить") - ui.px(12.0);
        }
        y
    })
}

fn rules(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32, busy: bool) -> i32 {
    let th = ui.th;
    let Some(split) = app.split.clone() else { return title(ui, x, y, "Правила", "загрузка…") };
    let n = split.rules.len();
    title(ui, x, y, "Правила", &if n > 0 { n.to_string() } else { String::new() });
    let filter = app.pages.split.filter.clone();
    let opts = [("all", "Все"), ROUTES[0], ROUTES[1]];
    let fw: i32 = {
        let f = ui.font(12.0, false);
        opts.iter().map(|(_, l)| ui.tw(f, l) + ui.px(16.0)).sum::<i32>() + ui.px(6.0)
    };
    let (sr, v) = ui.seg_sized(id("sp-filter"), x + w - fw, y - ui.px(4.0), &opts, &filter, true, true);
    if let Some(v) = v {
        app.pages.split.filter = v;
    }
    let mut y = sr.b() + ui.px(12.0);
    let list: Vec<&RuleView> = split.rules.iter().filter(|r| filter == "all" || r.rule.route == filter).collect();
    if list.is_empty() {
        let f = ui.font(14.0, false);
        let t = if n > 0 { "Под этот фильтр ничего не попадает" } else { "Правил пока нет. Добавьте незаблокированный сайт, и он пойдёт мимо запрета" };
        return y + ui.para(x, y, w, f, th.faint, t);
    }
    let fv = ui.mono(13.0);
    let fs = ui.font(12.0, false);
    let rh = ui.px(52.0);
    let mut action: Option<(String, u8, Option<String>)> = None;
    for r in list {
        let rule = &r.rule;
        let row = Rect::new(x, y, w, rh);
        // тысячи правил (страна, импорт) — рисуем только видимые строки
        if !ui.visible(row) {
            y += rh + ui.px(6.0);
            continue;
        }
        ui.rrect(row, 10.0, th.sunk, Some(th.line));
        let bar_c = if !rule.enabled { th.faint } else if rule.route == "direct" { th.teal } else { th.amber };
        ui.rrect(Rect::new(x + ui.px(6.0), y + ui.px(10.0), ui.px(3.0), rh - ui.px(20.0)), 2.0, bar_c, None);
        let under = ui.under;
        ui.under = th.sunk;
        let fade = if rule.enabled { 1.0 } else { 0.5 };
        // справа: сегменты и значки
        let ib = ui.px(28.0);
        // пауза и корзина у всех, плюс «проверить» у домена и «обновить» у страны
        let icons = if matches!(rule.kind.as_str(), "domain" | "geo") { 3 } else { 2 };
        let tools_w = icons * (ib + ui.px(4.0));
        let segw = {
            let f = ui.font(12.0, false);
            ROUTES.iter().map(|(_, l)| ui.tw(f, l) + ui.px(16.0)).sum::<i32>() + ui.px(6.0)
        };
        let sx = x + w - ui.px(10.0) - tools_w - ui.px(8.0) - segw;
        let (_, v) = ui.seg_sized(id2(id("rule-route"), &rule.id), sx, y + (rh - ui.px(32.0)) / 2, &ROUTES, &rule.route, !busy, true);
        if let Some(v) = v {
            action = Some((rule.id.clone(), 0, Some(v)));
        }
        let mut ix = x + w - ui.px(10.0) - tools_w;
        let iy = y + (rh - ib) / 2;
        let mut icon = |ui: &mut Ui, key: &str, glyph: Icon, tip: &str, danger: bool| -> bool {
            let ir = Rect::new(ix, iy, ib, ib);
            ix += ib + ui.px(4.0);
            let k = id2(id2(id("rule-ico"), key), &rule.id);
            let go = !busy && ui.click(k, ir);
            let hot = ui.hover(ir);
            if hot {
                ui.rrect(ir, 6.0, th.raised, None);
            }
            ui.under = if hot { th.raised } else { th.sunk };
            ui.icon(ir.x + (ib - ui.px(16.0)) / 2, ir.y + (ib - ui.px(16.0)) / 2, 16.0, if hot && danger { th.red } else if hot { th.text } else { th.muted }, glyph);
            ui.under = th.sunk;
            ui.tooltip(k, ir, tip);
            go
        };
        if rule.kind == "domain" && icon(ui, "check", Icon::Check, "Проверить доступ", false) {
            action = Some((rule.value.clone(), 3, None));
        }
        if rule.kind == "geo" && icon(ui, "geo-refresh", Icon::Refresh, "Обновить диапазоны страны", false) {
            action = Some((rule.value.clone(), 4, None));
        }
        if icon(ui, "toggle", if rule.enabled { Icon::Pause } else { Icon::Play }, if rule.enabled { "Выключить" } else { "Включить" }, false) {
            action = Some((rule.id.clone(), 1, Some((!rule.enabled).to_string())));
        }
        if icon(ui, "del", Icon::Trash, "Удалить", true) {
            action = Some((rule.id.clone(), 2, Some(rule.value.clone())));
        }
        // слева: значение и подробности
        let tx = x + ui.px(20.0);
        let tw = sx - tx - ui.px(12.0);
        let val = if rule.kind == "geo" { format!("GeoIP · {} {}", rule.value, super::panel::country(&rule.value)) } else { rule.value.clone() };
        ui.text_fit(tx, y + ui.px(8.0), tw, fv, th.text.with_alpha(fade), &val);
        let mut meta = match rule.kind.as_str() {
            "ip" => "IP".to_string(),
            "domain" => "домен".to_string(),
            _ => {
                let s = r.size.unwrap_or(0);
                let mut m = format!("{} {}", fmt(s), nets(s));
                if rule.route == "direct" {
                    if let Some(k) = r.kept_blocked.filter(|k| *k > 0) {
                        m += &format!(" · {k} заблокированных из списка Flowseal остаются через запрет");
                    }
                }
                m
            }
        };
        if !rule.note.is_empty() {
            meta += &format!(" · {}", rule.note);
        }
        if !rule.enabled {
            meta += " · выключено";
        }
        ui.text_fit(tx, y + ui.px(8.0) + ui.lh(fv), tw, fs, th.faint, &meta);
        ui.under = under;
        y += rh + ui.px(6.0);
    }
    if let Some((rid, kind, arg)) = action {
        match kind {
            0 => {
                let route = arg.unwrap_or_default();
                app.run("split", move || api::rule_patch(&rid, RulePatch { route: Some(route), ..Default::default() }), |app, r| app.apply_split(r));
            }
            1 => {
                let on = arg.as_deref() == Some("true");
                app.run("split", move || api::rule_patch(&rid, RulePatch { enabled: Some(on), ..Default::default() }), |app, r| app.apply_split(r));
            }
            2 => {
                let value = arg.unwrap_or_default();
                app.run("split", move || api::rule_delete(&rid), move |app, r| {
                    app.apply_split(r);
                    app.toast(format!("Удалено: {value}"));
                });
            }
            4 => {
                let cc = rid;
                let label = cc.clone();
                app.run("split", move || api::geo_refresh(&cc), move |app, (r, what)| {
                    app.apply_split(r);
                    app.toast(format!("GeoIP {label}: {what}"));
                });
            }
            _ => check(app, rid),
        }
    }
    y - ui.px(6.0)
}

/// Игровые профили: маршрут, подсети, домены. Маршрут меняется прямо здесь, остальное — во вкладке «Игры».
fn games(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32, busy: bool) -> i32 {
    use super::games::{patch, route_label, PROFILE_ROUTES};
    use crate::core::split::ProfilePatch;
    let th = ui.th;
    let Some(split) = app.split.clone() else { return title(ui, x, y, "Игры", "загрузка…") };
    let n = split.profiles.len();
    let lw = ui.btn_w("Настроить игры", true);
    let by = y - ui.px(4.0);
    let y0 = title(ui, x, y, "Игры", &if n > 0 { n.to_string() } else { String::new() });
    if ui.button(id("sp-games"), x + w - lw, by, "Настроить игры", Btn::Normal, true, true).1 {
        app.go(crate::app::Tab::Games);
    }
    let mut y = y0 + ui.px(12.0);
    if n == 0 {
        let f = ui.font(14.0, false);
        return y + ui.para(x, y, w, f, th.faint, "Игр пока нет. Добавьте их во вкладке «Игры», и их серверы с доменами появятся здесь");
    }
    let filter = app.pages.split.filter.clone();
    let fv = ui.font(14.0, true);
    let fs = ui.font(12.0, false);
    let rh = ui.px(52.0);
    let mut shown = 0;
    for p in split.profiles.iter().filter(|p| filter == "all" || p.profile.route == filter) {
        shown += 1;
        let pr = &p.profile;
        let row = Rect::new(x, y, w, rh);
        if !ui.visible(row) {
            y += rh + ui.px(6.0);
            continue;
        }
        ui.rrect(row, 10.0, th.sunk, Some(th.line));
        let bar_c = match pr.route.as_str() {
            "direct" => th.teal,
            "zapret" => th.amber,
            _ => th.faint,
        };
        ui.rrect(Rect::new(x + ui.px(6.0), y + ui.px(10.0), ui.px(3.0), rh - ui.px(20.0)), 2.0, bar_c, None);
        let under = ui.under;
        ui.under = th.sunk;
        let segw = {
            let f = ui.font(12.0, false);
            PROFILE_ROUTES.iter().map(|(_, l)| ui.tw(f, l) + ui.px(16.0)).sum::<i32>() + ui.px(6.0)
        };
        let sx = x + w - ui.px(10.0) - segw;
        let (_, v) = ui.seg_sized(id2(id("sp-prof-route"), &pr.id), sx, y + (rh - ui.px(32.0)) / 2, &PROFILE_ROUTES, &pr.route, !busy, true);
        if let Some(route) = v {
            let msg = format!("{}: {}", pr.name, route_label(&route));
            patch(app, pr.id.clone(), ProfilePatch { route: Some(route), ..Default::default() }, Some(msg));
        }
        let tx = x + ui.px(20.0);
        let tw = sx - tx - ui.px(12.0);
        ui.text_fit(tx, y + ui.px(8.0), tw, fv, th.text, &pr.name);
        let mut meta = format!("{} {}", fmt(p.total), nets(p.total));
        if !pr.domains.is_empty() {
            meta += &format!(" · {}", pr.domains.join(", "));
        }
        let fl = ui.lh(fv);
        let tip_r = Rect::new(tx, y + ui.px(8.0) + fl, tw, ui.lh(fs));
        ui.text_fit(tx, tip_r.y, tw, fs, th.faint, &meta);
        // полный список доменов — в подсказке, если не влез
        if !pr.domains.is_empty() && ui.tw(fs, &meta) > tw {
            ui.tooltip(id2(id("sp-prof-dom"), &pr.id), tip_r, &pr.domains.join("\n"));
        }
        ui.under = under;
        y += rh + ui.px(6.0);
    }
    if shown == 0 {
        let f = ui.font(14.0, false);
        return y + ui.para(x, y, w, f, th.faint, "Под этот фильтр игр не попадает");
    }
    y - ui.px(6.0)
}

//! «Сплит»: свои правила — домены, IP и страны — через запрет или напрямую.

use std::time::{Duration, Instant};

use crate::app::App;
use crate::core::programs::Online;
use crate::core::split::{self, RulePatch, RuleView};
use crate::core::{api, plural};
use crate::ui::gfx::{Icon, Rect};
use crate::ui::ui::{id, id2, Btn, Item, Ui};

use super::{card, closed, fmt, hint, intro, nets, title, GAP};

pub const COUNTRIES: &[(&str, &str)] = &[
    ("RU", "Россия"), ("BY", "Беларусь"), ("KZ", "Казахстан"), ("UA", "Украина"), ("AM", "Армения"), ("GE", "Грузия"), ("AZ", "Азербайджан"),
    ("UZ", "Узбекистан"), ("KG", "Киргизия"), ("TJ", "Таджикистан"), ("MD", "Молдова"), ("TR", "Турция"), ("FI", "Финляндия"), ("EE", "Эстония"),
    ("LV", "Латвия"), ("LT", "Литва"), ("PL", "Польша"), ("DE", "Германия"), ("NL", "Нидерланды"), ("FR", "Франция"), ("GB", "Великобритания"),
    ("SE", "Швеция"), ("US", "США"), ("CN", "Китай"), ("JP", "Япония"),
];

pub const ROUTES: [(&str, &str); 2] = [("direct", "Напрямую"), ("zapret", "Через запрет")];

pub struct State {
    value: String,
    /// что в поле, если вставили целый список: (вид, значение) и то, что разобрать не вышло
    list: (Vec<(String, String)>, Vec<String>),
    note: String,
    route: String,
    cc: String,
    geo_route: String,
    /// программы, которые сейчас в сети, и когда их смотрели
    online: Vec<Online>,
    online_at: Option<Instant>,
    exe: String,
    exe_route: String,
    filter: String,
    map_open: bool,
}

impl Default for State {
    fn default() -> Self {
        State {
            value: String::new(),
            list: Default::default(),
            note: String::new(),
            route: "direct".into(),
            cc: String::new(),
            geo_route: "direct".into(),
            online: Vec::new(),
            online_at: None,
            exe: String::new(),
            exe_route: "direct".into(),
            filter: "all".into(),
            map_open: false,
        }
    }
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
    if app.pages.split.online_at.is_none_or(|t| t.elapsed() > Duration::from_secs(15)) && !app.is_busy("programs") {
        load(app); // пока вкладка открыта, программы запускают и закрывают
    }

    // правило
    y = card(app, ui, x, y, w, |app, ui, x, y, w| {
        let h = ui.px(36.0);
        let (sw, _) = (ui.px(240.0), 0);
        let (found, odd) = (app.pages.split.list.0.len(), !app.pages.split.list.1.is_empty());
        let add_label = if found > 1 { format!("Добавить {}", fmt(found)) } else { "Добавить".into() };
        let b1 = ui.icon_btn_w(&add_label, false);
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
        let (typed, enter) = ui.edit(id("sp-value"), Rect::new(x, y, vw, h), &mut st.value, "Сайт, подсеть, game.exe или целый список", true);
        if typed {
            st.list = split::parse_values(&st.value);
        }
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
        let (r1, add) = ui.icon_button(id("sp-add"), cx, cy, Icon::Plus, &add_label, Btn::Solid, can, false);
        let named = found < 2 && !app.pages.split.value.trim().is_empty();
        let (r2, chk) = ui.button(id("sp-check"), r1.r() + ui.px(8.0), cy, "Проверить доступ", Btn::Normal, named && !app.is_busy("site"), false);
        if (add || (enter && can)) && !busy {
            add_list(app);
        }
        if chk {
            let st = &app.pages.split;
            let v = st.list.0.first().map_or(&st.value, |(_, v)| v).clone();
            super::site::open(app, &v);
        }
        if found < 2 && !(found == 1 && odd) {
            return r2.b();
        }
        let about = about_list(&app.pages.split.list);
        hint(ui, x, r2.b(), w, &about) - ui.px(12.0)
    }) + gap;

    y = card(app, ui, x, y, w, closed::draw) + gap;

    // страна и программа целиком
    y = card(app, ui, x, y, w, |app, ui, x, y, w| {
        let st = &app.pages.split;
        let country = Whole {
            name: "geo",
            title: "GeoIP",
            sub: "страна целиком",
            pick: "Страна",
            items: COUNTRIES.iter().map(|(c, n)| Item::Value(c.to_string(), format!("{c} · {n}"))).collect(),
            value: st.cc.clone(),
            route: st.geo_route.clone(),
            note: "Заблокированное из списков Flowseal и ваши игры «через запрет» из страны вычитаются автоматически".into(),
            add: "Добавить страну",
        };
        let (b, did) = whole(ui, x, y, w, &country, busy);
        match did {
            Some(Did::Pick(v)) => app.pages.split.cc = v,
            Some(Did::Route(v)) => app.pages.split.geo_route = v,
            Some(Did::Add) => {
                let (cc, route) = (country.value, country.route);
                let done = format!("{}: {}", super::panel::country(&cc), route_word(&route));
                app.run("split", move || api::rule_add(&cc, &route, "", Some("geo")), move |app, r| {
                    app.apply_split(r);
                    app.pages.split.cc.clear();
                    app.toast(done);
                });
            }
            None => {}
        }
        let y = b + ui.px(16.0);
        ui.hline(x, y, w, ui.th.line);
        let y = y + ui.px(16.0);

        let st = &app.pages.split;
        let z = app.status.as_ref().map(|s| &s.zapret);
        let why = z.and_then(|z| z.programs_problem.clone());
        let about = if st.exe_route == "zapret" && z.is_some_and(|z| z.game_filter.mode == "disabled") {
            "Игровой фильтр выключен, поэтому запрет тронет только порты 80 и 443. Для игры включите его на вкладке «Игры»"
        } else {
            "VPN-клиент пустите напрямую, и запрет не тронет его соединение. Игру через запрет: адреса её серверов не понадобятся"
        };
        let label = |o: &Online| if o.vpn() { format!("{} · VPN-клиент", o.exe) } else { o.exe.clone() };
        let program = Whole {
            name: "app",
            title: "Программа",
            sub: "со всеми адресами",
            pick: "Из запущенных",
            items: st.online.iter().map(|o| Item::Value(o.exe.clone(), label(o))).collect(),
            value: st.exe.clone(),
            route: st.exe_route.clone(),
            note: why.unwrap_or_else(|| about.into()),
            add: "Добавить программу",
        };
        let (b, did) = whole(ui, x, y, w, &program, busy);
        match did {
            Some(Did::Pick(v)) => app.pages.split.exe = v,
            Some(Did::Route(v)) => app.pages.split.exe_route = v,
            Some(Did::Add) => {
                let (exe, route) = (program.value, program.route);
                let done = format!("{exe}: {}", route_word(&route));
                app.run("split", move || api::rule_add(&exe, &route, "", None), move |app, r| {
                    app.apply_split(r);
                    app.pages.split.exe.clear();
                    app.toast(done);
                });
            }
            None => {}
        }
        b
    }) + gap;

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
            for (k, a, b) in [
                ("Домен", "lists/list-exclude-user.txt", "lists/list-general-user.txt"),
                ("IP / подсеть / страна", "lists/ipset-exclude-user.txt", "добавляется в lists/ipset-all.txt"),
                ("Программа", "lists/apps-exclude-user.txt", "lists/apps-general-user.txt"),
            ] {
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

/// Завести правила для всего списка. Чего не разобрали, то остаётся в поле.
fn add_list(app: &mut App) {
    let st = &app.pages.split;
    let ((mut values, bad), route, note) = (st.list.clone(), st.route.clone(), st.note.clone());
    if values.is_empty() {
        match split::normalize(&st.value) {
            Ok(v) => values.push(v),
            Err(e) => return app.toast_err(e.0),
        }
    }
    let (total, word) = (values.len(), route_word(&route));
    let one = values.first().filter(|_| total == 1).map(|(_, v)| format!("{v}: {word}"));
    app.run("split", move || api::rules_add(&values, &route, &note), move |app, (r, new)| {
        app.apply_split(r);
        let st = &mut app.pages.split;
        st.value = bad.join(", ");
        st.list = Default::default();
        st.note.clear();
        app.toast(one.unwrap_or_else(|| added(total, new, word)));
    });
}

/// «В списке 12 адресов. Не разобрал: 1.2.3»
fn about_list((good, bad): &(Vec<(String, String)>, Vec<String>)) -> String {
    const SHOWN: usize = 5;
    let n = good.len();
    let mut s = format!("В списке {} {}", fmt(n), plural(n, "адрес", "адреса", "адресов"));
    if !bad.is_empty() {
        s += &format!(". Не разобрал: {}", bad[..bad.len().min(SHOWN)].join(", "));
        if bad.len() > SHOWN {
            s += &format!(" и ещё {}", fmt(bad.len() - SHOWN));
        }
    }
    s
}

/// Что вышло из списка: total — сколько в нём адресов, new — для скольких правила не было.
fn added(total: usize, new: usize, route: &str) -> String {
    let rules = format!("{} {}", fmt(new), plural(new, "правило", "правила", "правил"));
    match total - new {
        0 => format!("Добавлено {rules}: {route}"),
        _ if new == 0 => format!("Эти правила уже были. Теперь все они {route}"),
        old => format!("Добавлено {rules}, ещё {} {} раньше. Теперь все {route}", fmt(old), plural(old, "было", "были", "было")),
    }
}

fn route_word(route: &str) -> &'static str {
    if route == "direct" { "напрямую" } else { "через запрет" }
}

/// Строка «целиком»: что выбрать, куда пустить, пояснение и кнопка.
struct Whole {
    name: &'static str,
    title: &'static str,
    sub: &'static str,
    /// что написать, пока ничего не выбрано
    pick: &'static str,
    items: Vec<Item>,
    value: String,
    route: String,
    note: String,
    add: &'static str,
}

enum Did {
    Pick(String),
    Route(String),
    Add,
}

fn whole(ui: &mut Ui, x: i32, y: i32, w: i32, it: &Whole, busy: bool) -> (i32, Option<Did>) {
    let th = ui.th;
    let h = ui.px(36.0);
    let g = ui.px(8.0);
    let fb = ui.font(14.0, true);
    let fs = ui.font(12.0, false);
    let key = |what: &str| id2(id(it.name), what);
    ui.text(x, y, fb, th.text, it.title);
    ui.text(x, y + ui.lh(fb), fs, th.faint, it.sub);
    // узкое окно: сначала сжимаем список, потом кнопка уходит на вторую строку
    let left = ui.px(128.0);
    // у обеих строк колонки одинаковые
    let bw = ["Добавить страну", "Добавить программу"].map(|l| ui.icon_btn_w(l, false)).into_iter().max().unwrap_or(0);
    let segw = {
        let f = ui.font(13.0, false);
        ROUTES.iter().map(|(_, l)| ui.tw(f, l) + ui.px(24.0)).sum::<i32>() + ui.px(6.0)
    };
    let room = w - left - segw - bw - 2 * g;
    let wrap = room < ui.px(130.0);
    let sel_w = if wrap { w - left - segw - g } else { room }.clamp(ui.px(100.0), ui.px(220.0));
    let mut cx = x + left;
    let mut did = ui.select(key("pick"), Rect::new(cx, y, sel_w, h), &it.items, &it.value, true).map(Did::Pick);
    if it.value.is_empty() {
        let f = ui.font(14.0, false);
        ui.text(cx + ui.px(12.0), y + (h - ui.lh(f)) / 2, f, th.faint, it.pick);
    }
    cx += sel_w + g;
    let (r, v) = ui.seg(key("route"), cx, y - ui.px(1.0), &ROUTES, &it.route, true);
    did = did.or(v.map(Did::Route));
    let own = ui.icon_btn_w(it.add, false);
    let (bx, by) = if wrap { (x + left, y + h + g) } else { (x + w - own, y) };
    if ui.icon_button(key("add"), bx, by, Icon::Plus, it.add, Btn::Normal, !it.value.is_empty() && !busy, false).1 {
        did = Some(Did::Add);
    }
    let hx = r.r() + ui.px(16.0);
    let f = ui.font(13.0, false);
    let hw = x + w - bw - ui.px(16.0) - hx;
    let b = if !wrap && hw >= ui.px(200.0) {
        y + h.max(ui.para(hx, y, hw, f, th.muted, &it.note))
    } else {
        let ny = by + h + ui.px(12.0);
        ny + ui.para(x, ny, w, f, th.muted, &it.note)
    };
    (b, did)
}

/// Свежий список программ, которые сейчас в сети.
pub fn load(app: &mut App) {
    app.pages.split.online_at = Some(Instant::now());
    app.run("programs", api::programs_online, |app, v| app.pages.split.online = v);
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
    let no_programs = app.status.as_ref().is_some_and(|s| s.zapret.programs_problem.is_some());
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
            "app" if no_programs => "программа · пока не действует: нужен winws2 1.0.9".to_string(),
            "app" => "программа".to_string(),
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
            _ => super::site::open(app, &rid),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_said_about_a_list() {
        let list = |text: &str| about_list(&split::parse_values(text));
        assert_eq!(list("a.com b.com"), "В списке 2 адреса");
        assert_eq!(list("a.com 1.2.3"), "В списке 1 адрес. Не разобрал: 1.2.3");
        assert_eq!(list("a.com b.com 1.2.3 x.y!z"), "В списке 2 адреса. Не разобрал: 1.2.3, x.y!z");
        assert_eq!(list("a.com b.com 1.1 1.2 1.3 1.4 1.5 1.6 1.7"), "В списке 2 адреса. Не разобрал: 1.1, 1.2, 1.3, 1.4, 1.5 и ещё 2");
    }

    #[test]
    fn what_is_said_when_a_list_is_added() {
        assert_eq!(added(12, 12, "через запрет"), "Добавлено 12 правил: через запрет");
        assert_eq!(added(12, 10, "напрямую"), "Добавлено 10 правил, ещё 2 были раньше. Теперь все напрямую");
        assert_eq!(added(3, 0, "напрямую"), "Эти правила уже были. Теперь все они напрямую");
    }
}

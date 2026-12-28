//! «Игры»: игровой фильтр, профили игр и каталог готовых.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::app::App;
use crate::core::gamecheck::{Findings, Missing};
use crate::core::lists::Way;
use crate::core::jobs::{Job, Kind, Output, State as JState};
use crate::core::{api, presets, Res};
use crate::core::split::{self, NewProfile, ProfilePatch, ProfileView};
use crate::ui::gfx::{Icon, Rect};
use crate::ui::ui::{id, id2, Btn, Item, Ui};

use super::{card, cols2, domains, fmt, hint, inline_banner, intro, label, nets, plural, title, two_cols, Row, GAP};

#[derive(Default)]
pub struct Form {
    domains: String,
    asns: String,
    networks: String,
    programs: String,
}

impl Form {
    fn of(p: &ProfileView) -> Form {
        let pr = &p.profile;
        Form {
            domains: pr.domains.join("\n"),
            asns: pr.asns.iter().map(|a| format!("AS{a}")).collect::<Vec<_>>().join(" "),
            networks: p.networks.join("\n"),
            programs: pr.programs.join(", "),
        }
    }

    fn read(&self) -> Res<ProfilePatch> {
        Ok(ProfilePatch {
            domains: Some(split::parse_domains(&self.domains)?),
            asns: Some(split::parse_asns(&self.asns)?),
            programs: Some(split::parse_programs(&self.programs)?),
            networks: Some(self.networks.clone()),
            ..Default::default()
        })
    }
}

/// Разбор проверки подсетей: что выбрали в карточке. Сам отчёт лежит в задаче.
#[derive(Default)]
struct Check {
    /// последняя проверка: другая задача её не стирает
    last: Option<Job>,
    job: u64,
    closed: bool,
    /// программа, выбранная вручную, и её разбор
    program: Option<usize>,
    found: Option<Arc<Findings>>,
    /// подсети, у которых галочку переключили
    flipped: BTreeSet<String>,
    show_sites: bool,
}

#[derive(Default)]
pub struct State {
    /// режим, выбранный в сегментах (пока фильтр выключен, запоминается здесь)
    mode: String,
    tcp: Option<String>,
    udp: Option<String>,
    ports_open: bool,
    /// открытые формы правки профилей
    forms: BTreeMap<String, Form>,
    check: Check,
    custom_open: bool,
    name: String,
    custom: Form,
}

const MODES: [(&str, &str); 3] = [("all", "TCP + UDP"), ("tcp", "Только TCP"), ("udp", "Только UDP")];
pub const PROFILE_ROUTES: [(&str, &str); 3] = [("off", "Не трогать"), ("direct", "Напрямую"), ("zapret", "Через запрет")];

pub fn route_label(r: &str) -> &'static str {
    match r {
        "direct" => "напрямую",
        "zapret" => "через запрет",
        _ => "не трогать",
    }
}

pub fn draw(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let gap = ui.px(GAP);
    let mut y = intro(
        ui,
        x,
        y,
        w,
        "Игры",
        "Заблокированную игру пустите через запрет и включите игровой фильтр. Незаблокированную пустите напрямую, тогда запрет не тронет её трафик и пинг",
    ) + ui.px(20.0);
    y = card(app, ui, x, y, w, game_filter) + gap;

    // предупреждения
    if let (Some(split), Some(st)) = (&app.split, &app.status) {
        let z = &st.zapret;
        let through: Vec<&ProfileView> = split.profiles.iter().filter(|p| p.profile.route == "zapret").collect();
        let mut msgs = Vec::new();
        if let Some(p) = through.first() {
            if z.game_filter.mode == "disabled" {
                msgs.push(format!("«{}» идёт через запрет, но игровой фильтр выключен. Обходиться будут только порты 80 и 443", p.profile.name));
            }
            if z.ipset_mode != "loaded" {
                msgs.push(format!("Режим IPSet «{}»: профили «через запрет» по IP сейчас не действуют", if z.ipset_mode == "none" { "Никакие" } else { "Все" }));
            }
        }
        if !msgs.is_empty() {
            y = inline_banner(ui, x, y, w, &msgs.join("\n"), ui.th.red_soft) + gap;
        }
    }
    y = card(app, ui, x, y, w, super::link::draw) + gap;

    // профили
    let profiles = app.split.as_ref().map(|s| s.profiles.clone()).unwrap_or_default();
    if profiles.is_empty() {
        y = card(app, ui, x, y, w, |_, ui, x, y, w| {
            let f = ui.font(14.0, false);
            y + ui.para(x, y, w, f, ui.th.faint, "Игр пока нет. Добавьте их из каталога ниже")
        }) + gap;
    } else {
        let (c1, _) = cols2(ui, w);
        let two = two_cols(ui, w);
        let mut col_y = [y, y];
        for p in &profiles {
            let ci = if two && col_y[1] < col_y[0] { 1 } else { 0 };
            let cx = x + ci as i32 * (c1 + gap);
            let b = card(app, ui, cx, col_y[ci], if two { c1 } else { w }, |app, ui, x, y, w| profile(app, ui, x, y, w, p));
            col_y[ci] = b + gap;
            if !two {
                col_y[1] = col_y[0];
            }
        }
        y = col_y[0].max(col_y[1]);
    }

    // каталог
    y += ui.px(16.0);
    let fh = ui.font(20.0, true);
    ui.text(x, y, fh, ui.th.text, "Каталог игр");
    let l = "Обновить подсети по ASN";
    let busy = app.job_running() || app.is_busy("asn");
    let bx = x + w - ui.icon_btn_w(l, false);
    if ui.icon_button(id("asn-refresh"), bx, y, Icon::Refresh, l, Btn::Normal, !busy, false).1 {
        app.run("asn", api::profiles_refresh, |app, j| app.watch(j));
    }
    let l = "Своя игра";
    if ui.icon_button(id("custom-toggle"), bx - ui.px(8.0) - ui.icon_btn_w(l, false), y, Icon::Plus, l, Btn::Normal, true, false).1 {
        app.pages.games.custom_open = !app.pages.games.custom_open;
    }
    y += ui.btn_h(false).max(ui.lh(fh)) + ui.px(4.0);
    y = hint(ui, x, y, w, "Подсети берутся из RIPEstat по номерам сетей (ASN) издателей и игровых хостингов. Облака AWS, Google, Azure и Cloudflare целиком не добавляются. Если игра в облаке, найдите её серверы кнопкой «Проверить подсети»");
    if app.pages.games.custom_open {
        y = card(app, ui, x, y, w, custom_game) + gap;
    }
    catalog(app, ui, x, y, w, &profiles)
}

fn game_filter(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let th = ui.th;
    let Some(gf) = app.status.as_ref().map(|s| s.zapret.game_filter.clone()) else { return y };
    let on = gf.mode != "disabled";
    let st = &mut app.pages.games;
    if on {
        st.mode = gf.mode.clone();
    } else if st.mode.is_empty() {
        st.mode = "all".into();
    }
    let tcp = st.tcp.get_or_insert_with(|| gf.tcp.clone()).clone();
    let udp = st.udp.get_or_insert_with(|| gf.udp.clone()).clone();
    let busy = app.is_busy("gf") || app.job_running();
    let sw_label = if on { "Включён" } else { "Выключен" };
    let sw_w = ui.px(52.0) + ui.tw(ui.font(14.0, true), sw_label);
    let ty = title(ui, x, y, "Игровой фильтр", "");
    let f = ui.font(13.0, false);
    let hb = ty + ui.para(x, ty, w - sw_w - ui.px(16.0), f, th.muted, "Обход на портах выше 1024 для адресов из IPSet. Без него игре помогают только порты 80 и 443");
    let (_, sw) = ui.switch(id("gf-on"), x + w - sw_w, y, on, !busy, sw_label);
    let mut save: Option<(String, String)> = None;
    if let Some(v) = sw {
        save = Some((if v { app.pages.games.mode.clone() } else { "disabled".into() }, if v { "Игровой фильтр включён".into() } else { "Игровой фильтр выключен".into() }));
    }
    let y = hb + ui.px(16.0);
    let (r, v) = ui.seg(id("gf-mode"), x, y, &MODES, &app.pages.games.mode, !busy);
    if let Some(m) = v {
        app.pages.games.mode = m.clone();
        if on {
            let l = MODES.iter().find(|x| x.0 == m).map(|x| x.1).unwrap_or("");
            save = Some((m, format!("Игровой фильтр: {l}")));
        }
    }
    let px_ = r.r() + ui.px(12.0);
    let open = app.pages.games.ports_open;
    if ui.button(id("gf-ports"), px_, y + (r.h - ui.btn_h(false)) / 2, if open { "Скрыть порты" } else { "Настроить порты" }, Btn::Normal, true, false).1 {
        app.pages.games.ports_open = !open;
    }
    let mut b = r.b();
    if open {
        let py = b + ui.px(10.0);
        let fm = ui.font(13.0, false);
        let iw = ui.px(160.0);
        let h = ui.px(32.0);
        let mut cx = x;
        for (lbl, key, which) in [("TCP", "gf-tcp", 0), ("UDP", "gf-udp", 1)] {
            let lw = ui.text(cx, py + (h - ui.lh(fm)) / 2, fm, th.muted, lbl);
            cx += lw + ui.px(8.0);
            let st = &mut app.pages.games;
            let s = if which == 0 { st.tcp.get_or_insert_with(String::new) } else { st.udp.get_or_insert_with(String::new) };
            ui.edit(id(key), Rect::new(cx, py, iw, h), s, "", true);
            cx += iw + ui.px(16.0);
        }
        if ui.button(id("gf-save-ports"), cx, py + (h - ui.btn_h(true)) / 2, "Сохранить порты", Btn::Normal, !busy, true).1 {
            save = Some((gf.mode.clone(), "Порты сохранены".into()));
        }
        b = py + h;
    }
    if let Some((mode, msg)) = save {
        let (t, u) = (app.pages.games.tcp.clone().unwrap_or(tcp), app.pages.games.udp.clone().unwrap_or(udp));
        app.run("gf", move || api::game_filter(&mode, &t, &u), move |app, (z, restart)| {
            app.set_zapret(z);
            if restart {
                app.restart_needed = true;
            }
            app.toast(msg);
        });
    }
    b
}

fn remove_profile(app: &mut App, p: &ProfileView) {
    let (pid, name, preset) = (p.profile.id.clone(), p.profile.name.clone(), p.profile.preset.is_some());
    let go = move |app: &mut App| {
        let (pid, name) = (pid.clone(), name.clone());
        app.run("split", move || api::profile_delete(&pid), move |app, r| {
            app.apply_split(r);
            app.toast(if preset { format!("Убрано: {name}. Вернуть можно из каталога ниже") } else { format!("Удалено: {name}") });
        });
    };
    if preset {
        go(app);
    } else {
        let body = if p.profile.created_by_app { "Файл со своими подсетями тоже будет удалён.".to_string() } else { format!("Профиль исчезнет из списка, файл lists/{} останется.", p.file) };
        app.confirm(format!("Удалить профиль «{}»?", p.profile.name), body, "Удалить", true, go);
    }
}

pub fn patch(app: &mut App, pid: String, patch: ProfilePatch, msg: Option<String>) {
    app.run("split", move || api::profile_patch(&pid, patch), move |app, r| {
        app.apply_split(r);
        if let Some(m) = msg {
            app.toast(m);
        }
    });
}

fn profile(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32, p: &ProfileView) -> i32 {
    let th = ui.th;
    let pr = &p.profile;
    let busy = app.is_busy("split") || app.job_running();
    let fh = ui.font(16.0, true);
    let ib = ui.px(28.0);
    // пресет обновился с новой версией — профиль можно привести к нему одной кнопкой
    let no_programs = app.status.as_ref().and_then(|s| s.zapret.programs_problem.clone());
    let drift = presets::drift(pr, &p.networks, no_programs.is_none());
    ui.text_fit(x, y, w - ib - ui.px(8.0), fh, th.text, &pr.name);
    let dr = Rect::new(x + w - ib, y - ui.px(2.0), ib, ib);
    let dk = id2(id("prof-del"), &pr.id);
    let hot = ui.hover(dr);
    if hot {
        ui.rrect(dr, 6.0, th.raised, None);
    }
    let under = ui.under;
    if hot {
        ui.under = th.raised;
    }
    ui.icon(dr.x + (ib - ui.px(16.0)) / 2, dr.y + (ib - ui.px(16.0)) / 2, 16.0, if hot { th.red } else { th.muted }, Icon::Trash);
    ui.under = under;
    ui.tooltip(dk, dr, "Убрать игру");
    if !busy && ui.click(dk, dr) {
        remove_profile(app, p);
    }
    let mut y = y + ui.lh(fh) + ui.px(4.0);
    let f = ui.font(13.0, false);
    let mut stat = format!("{} {}", fmt(p.total), nets(p.total));
    if !pr.domains.is_empty() {
        stat += &format!(" · {} {}", pr.domains.len(), domains(pr.domains.len()));
    }
    if !pr.asns.is_empty() {
        stat += &format!(" · {} ASN", pr.asns.len());
    }
    if !pr.programs.is_empty() {
        stat += &format!(" · {} {}", pr.programs.len(), plural(pr.programs.len(), "программа", "программы", "программ"));
    }
    ui.text(x, y, f, th.muted, &stat);
    y += ui.lh(f) + ui.px(8.0);
    if !pr.domains.is_empty() || !pr.asns.is_empty() || !pr.programs.is_empty() {
        let mut row = Row::new(ui, x, y, w);
        row.h = ui.px(20.0);
        for d in &pr.domains {
            let tw = (ui.tw(ui.mono(12.0), d) + ui.px(16.0)).min(w);
            let (tx, ty) = row.place(ui, tw, ui.px(20.0));
            ui.tag(tx, ty, d, None, None);
        }
        for a in &pr.asns {
            let n = p.asn_counts.get(a).copied().unwrap_or(0);
            let s = if n > 0 { format!("AS{a}") } else { format!("AS{a} · не загружен") };
            let tw = ui.tw(ui.mono(12.0), &s) + ui.px(16.0);
            let (tx, ty) = row.place(ui, tw, ui.px(20.0));
            let r = ui.tag(tx, ty, &s, None, None);
            ui.tooltip(id2(id2(id("asn"), &pr.id), &a.to_string()), r, &format!("{n} префиксов"));
        }
        for exe in &pr.programs {
            let tw = (ui.tw(ui.mono(12.0), exe) + ui.px(16.0)).min(w);
            let (tx, ty) = row.place(ui, tw, ui.px(20.0));
            let r = ui.tag(tx, ty, exe, None, None);
            if let Some(why) = &no_programs {
                ui.tooltip(id2(id2(id("exe"), &pr.id), exe), r, why);
            }
        }
        y = row.bottom() + ui.px(12.0);
    }
    if let Some(d) = &drift {
        let l = "Обновить список";
        let pad = ui.px(12.0);
        let bw = ui.icon_btn_w(l, true);
        let tw = w - bw - 3 * pad;
        let text = format!("Вышел новый список игры: {}", d.summary);
        let th_ = ui.para_h(tw, f, &text);
        let h = th_.max(ui.btn_h(true)) + ui.px(16.0);
        ui.rrect(Rect::new(x, y, w, h), 8.0, th.sunk, Some(th.line));
        let under = ui.under;
        ui.under = th.sunk;
        ui.para(x + pad, y + (h - th_) / 2, tw, f, th.text, &text);
        let (br, go) = ui.icon_button(id2(id("prof-sync"), &pr.id), x + w - pad - bw, y + (h - ui.btn_h(true)) / 2, Icon::Refresh, l, Btn::Normal, !busy, true);
        ui.under = under;
        ui.tooltip(id2(id("prof-sync-tip"), &pr.id), br, "Домены и ASN профиля заменятся списком из каталога.
Ваши подсети останутся");
        if go {
            let msg = format!("{}: {}", pr.name, d.summary);
            // свои подсети остаются, к ним добавляются новые из пресета
            let networks = (!d.networks.is_empty()).then(|| [p.networks.as_slice(), &d.networks].concat().join("\n"));
            let programs = (!d.programs.is_empty()).then(|| [pr.programs.as_slice(), &d.programs].concat());
            patch(app, pr.id.clone(), ProfilePatch { domains: Some(d.domains.clone()), asns: Some(d.asns.clone()), networks, programs, ..Default::default() }, Some(msg));
        }
        y += h + ui.px(12.0);
    }
    let (r, v) = ui.seg(id2(id("prof-route"), &pr.id), x, y, &PROFILE_ROUTES, &pr.route, !busy);
    if let Some(route) = v {
        let msg = format!("{}: {}", pr.name, route_label(&route));
        patch(app, pr.id.clone(), ProfilePatch { route: Some(route), ..Default::default() }, Some(msg));
    }
    y = r.b() + ui.px(10.0);
    let mut explain = match pr.route.as_str() {
        "direct" => "Запрет гарантированно не трогает трафик к этим серверам".to_string(),
        "zapret" => "Подсети в IPSet, домены в списке запрета. Для игровых портов нужен игровой фильтр".to_string(),
        _ => "Запрет поступает с этими адресами так, как решат общие списки".to_string(),
    };
    if pr.route != "off" && !pr.programs.is_empty() && no_programs.is_none() {
        explain += ". Игру он узнаёт и по программе, поэтому новые адреса серверов искать не нужно";
    }
    if pr.route == "off" && p.covered_by_base > 0 {
        let gf_on = app.status.as_ref().is_some_and(|s| s.zapret.game_filter.mode != "disabled");
        explain += &format!(" · {} из {} {} уже в общем IPSet{}", p.covered_by_base, p.total, plural(p.total, "подсети", "подсетей", "подсетей"), if gf_on { " и обрабатываются" } else { "" });
    }
    y += ui.para(x, y, w, f, th.muted, &explain) + ui.px(10.0);

    let open = app.pages.games.forms.contains_key(&pr.id);
    if !open {
        let mut row = Row::new(ui, x, y, w);
        let l = "Проверить подсети";
        let (bx, by) = row.place(ui, ui.icon_btn_w(l, false), ui.btn_h(false));
        let (r, go) = ui.icon_button(id2(id("prof-check"), &pr.id), bx, by, Icon::Check, l, Btn::Normal, !busy, false);
        ui.tooltip(id2(id("prof-check-tip"), &pr.id), r, "Послушаю, к каким серверам подключается игра,\nи покажу подсети, которых нет в профиле");
        if go {
            start_check(app, &pr.id);
        }
        let l = "Настроить вручную";
        let (bx, by) = row.place(ui, ui.icon_btn_w(l, false), ui.btn_h(false));
        let (r, go) = ui.icon_button(id2(id("prof-edit"), &pr.id), bx, by, Icon::Edit, l, Btn::Normal, !busy, false);
        ui.tooltip(id2(id("prof-edit-tip"), &pr.id), r, "Добавить или убрать домены, ASN, подсети и программы игры");
        if go {
            app.pages.games.forms.insert(pr.id.clone(), Form::of(p));
        }
        return check(app, ui, x, row.bottom(), w, p);
    }
    let form = app.pages.games.forms.get_mut(&pr.id).unwrap();
    y = label(ui, x, y, "Домены");
    let r = Rect::new(x, y, w, ui.px(72.0));
    ui.textarea(id2(id("pf-dom"), &pr.id), r, &mut form.domains, "", true);
    y = label(ui, x, r.b() + ui.px(10.0), "ASN");
    let r = Rect::new(x, y, w, ui.px(36.0));
    ui.edit(id2(id("pf-asn"), &pr.id), r, &mut form.asns, "", true);
    y = label(ui, x, r.b() + ui.px(10.0), &format!("Свои подсети · lists/{}", p.file));
    let r = Rect::new(x, y, w, ui.px(130.0));
    ui.textarea(id2(id("pf-nets"), &pr.id), r, &mut form.networks, "", true);
    y = programs_field(ui, id2(id("pf-exe"), &pr.id), x, r.b() + ui.px(10.0), w, form, no_programs.as_deref()) + ui.px(12.0);
    let mut row = Row::new(ui, x, y, w);
    let small = false;
    let mut act = 0;
    for (i, (l, k)) in [("Сохранить", Btn::Solid), ("Отмена", Btn::Ghost), ("Удалить профиль", Btn::Danger)].into_iter().enumerate() {
        let (bx, by) = row.place(ui, ui.btn_w(l, small), ui.btn_h(small));
        if ui.button(id2(id2(id("pf-btn"), &pr.id), l), bx, by, l, k, !busy || i == 1, small).1 {
            act = i + 1;
        }
    }
    match act {
        1 => {
            match app.pages.games.forms[&pr.id].read() {
                Ok(pp) => {
                    let pid = pr.id.clone();
                    let pid2 = pid.clone();
                    app.run("split", move || api::profile_patch(&pid, pp), move |app, r| {
                        app.apply_split(r);
                        app.pages.games.forms.remove(&pid2);
                        app.toast("Профиль сохранён");
                    });
                }
                Err(e) => app.toast_err(e.0),
            }
        }
        2 => {
            app.pages.games.forms.remove(&pr.id);
        }
        3 => remove_profile(app, p),
        _ => {}
    }
    row.bottom()
}

fn start_check(app: &mut App, pid: &str) {
    let pid = pid.to_owned();
    app.run("game-check", move || api::game_check(&pid), |app, j| {
        app.pages.games.check.last = Some(j.clone());
        app.watch(j);
    });
}

/// Проверка подсетей в карточке игры: ожидание, пока слушаем сеть, потом что нашлось.
fn check(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32, p: &ProfileView) -> i32 {
    let th = ui.th;
    let pr = &p.profile;
    let Some(job) = app.pages.games.check.last.clone().or_else(|| app.job.clone()).filter(|j| j.kind() == Kind::GameCheck) else { return y };
    let (state, report, last) = {
        let g = job.lock();
        let Some(Output::GameCheck(r)) = &g.result else { return y };
        (g.state, r.clone(), g.log.last().map(|l| l.text.clone()).unwrap_or_default())
    };
    if app.pages.games.check.job != job.id() {
        app.pages.games.check = Check { last: Some(job.clone()), job: job.id(), ..Default::default() };
    }
    if report.profile_id != pr.id || app.pages.games.check.closed || state == JState::Error {
        return y;
    }
    let f = ui.font(13.0, false);
    let fb = ui.font(14.0, true);
    let mut y = y + ui.px(14.0);
    ui.hline(x, y, w, th.line);
    y += ui.px(14.0);

    if state == JState::Running {
        ui.text(x, y, fb, th.text, "Слушаю сеть");
        y += ui.lh(fb) + ui.px(4.0);
        y += ui.para(x, y, w, f, th.muted, "Запустите игру и подключитесь к серверу. Когда загрузка пройдёт или застрянет, вернитесь сюда и нажмите «Готово»") + ui.px(8.0);
        ui.text_fit(x, y, w, f, th.text, &last);
        y += ui.lh(f) + ui.px(12.0);
        let stopping = job.cancelled();
        if ui.button(id("gc-stop"), x, y, if stopping { "Разбираю…" } else { "Готово" }, Btn::Solid, !stopping, false).1 {
            job.cancel();
        }
        return y + ui.btn_h(false);
    }

    let busy = app.is_busy("split") || app.is_busy("game-find") || app.job_running();
    ui.text(x, y, fb, th.text, "Проверка подсетей");
    y += ui.lh(fb) + ui.px(8.0);
    let picked = app.pages.games.check.program.or(report.sure.then_some(0));
    if report.programs.len() > 1 || !report.sure {
        if !report.sure {
            y += ui.para(x, y, w, f, th.muted, if report.programs.is_empty() { "Ни одна программа не подключалась к интернету" } else { "Не узнал игру по названию. Выберите её программу" }) + ui.px(8.0);
        }
        if !report.programs.is_empty() {
            let items: Vec<Item> = report.programs.iter().enumerate().map(|(i, c)| Item::Value(i.to_string(), c.label())).collect();
            let r = Rect::new(x, y, w, ui.px(36.0));
            let cur = picked.map_or_else(|| "Программа игры".to_string(), |i| i.to_string());
            if let Some(i) = ui.select(id("gc-prog"), r, &items, &cur, !busy).and_then(|v| v.parse::<usize>().ok()) {
                let c = &mut app.pages.games.check;
                (c.program, c.found) = (Some(i), None);
                c.flipped.clear();
                let (pid, peers, jid) = (pr.id.clone(), report.programs[i].peers.clone(), job.id());
                app.run("game-find", move || api::game_findings(&pid, &peers), move |app, r| {
                    let c = &mut app.pages.games.check;
                    if c.job == jid && c.program == Some(i) {
                        c.found = Some(Arc::new(r));
                    }
                });
            }
            y = r.b() + ui.px(12.0);
        }
    }
    let mut nets: Vec<String> = Vec::new();
    let chosen = app.pages.games.check.program;
    let found = match (chosen, app.pages.games.check.found.clone()) {
        (None, _) if report.sure => Some(Arc::new(report.first.clone())),
        (_, f) => f,
    };
    if let Some(fd) = &found {
        let (game, sites): (Vec<&Missing>, Vec<&Missing>) = fd.missing.iter().partition(|m| m.game);
        let text = if game.is_empty() && fd.known == 0 {
            "Игра не подключалась к игровым серверам. Повторите и зайдите на сервер, пока идёт проверка".to_string()
        } else if game.is_empty() {
            "Все игровые серверы, к которым подключалась игра, уже в профиле".to_string()
        } else {
            format!("Нет в профиле: {} {}. Адреса в облаках меняются, поэтому проверьте на нескольких серверах", game.len(), nets_word(game.len()))
        };
        y += ui.para(x, y, w, f, if game.is_empty() && fd.known > 0 { th.green } else { th.muted }, &text) + ui.px(10.0);
        for m in &game {
            y = missing_row(app, ui, x, y, w, m, &pr.route, !busy, &mut nets);
        }
        if !sites.is_empty() {
            let open = app.pages.games.check.show_sites;
            y += ui.para(x, y, w, f, th.muted, &format!("Ещё {} {} на портах 80 и 443. Обычно это сайты и загрузка, их покрывают домены", sites.len(), nets_word(sites.len()))) + ui.px(4.0);
            let (r, go) = ui.button(id("gc-sites"), x, y, if open { "Скрыть" } else { "Показать" }, Btn::Link, true, true);
            if go {
                app.pages.games.check.show_sites = !open;
            }
            y = r.b() + ui.px(10.0);
            if open {
                for m in &sites {
                    y = missing_row(app, ui, x, y, w, m, &pr.route, !busy, &mut nets);
                }
            }
        }
    } else if app.is_busy("game-find") {
        ui.text(x, y, f, th.muted, "Узнаю, чьи это подсети…");
        y += ui.lh(f) + ui.px(10.0);
    }

    let mut row = Row::new(ui, x, y + ui.px(2.0), w);
    let mut act = 0;
    if !nets.is_empty() {
        let l = format!("Добавить {} {}", nets.len(), nets_word(nets.len()));
        let (bx, by) = row.place(ui, ui.icon_btn_w(&l, false), ui.btn_h(false));
        if ui.icon_button(id("gc-add"), bx, by, Icon::Plus, &l, Btn::Solid, !busy, false).1 {
            act = 1;
        }
    }
    // программы игры, которых в профиле ещё нет
    let known = app.status.as_ref().is_some_and(|s| s.zapret.programs_problem.is_none());
    let game = picked.and_then(|i| report.programs.get(i)).filter(|_| known);
    let exes: Vec<String> = game.map(|c| c.programs.iter().map(|e| e.to_lowercase()).filter(|e| !pr.programs.contains(e)).collect()).unwrap_or_default();
    if !exes.is_empty() {
        let l = "Узнавать по программе";
        let (bx, by) = row.place(ui, ui.btn_w(l, false), ui.btn_h(false));
        let (r, go) = ui.button(id("gc-exe"), bx, by, l, Btn::Normal, !busy, false);
        ui.tooltip(id("gc-exe-tip"), r, &format!("Запрет узнает игру по {},\nк каким бы серверам она ни подключалась", exes.join(" и ")));
        if go {
            act = 4;
        }
    }
    for (i, (l, k)) in [("Проверить ещё раз", Btn::Normal), ("Закрыть", Btn::Ghost)].into_iter().enumerate() {
        let (bx, by) = row.place(ui, ui.btn_w(l, false), ui.btn_h(false));
        if ui.button(id2(id("gc-btn"), l), bx, by, l, k, !busy || i == 1, false).1 {
            act = i + 2;
        }
    }
    match act {
        1 => {
            let n = nets.len();
            let pp = ProfilePatch { networks: Some([p.networks.as_slice(), &nets].concat().join("\n")), ..Default::default() };
            let (pid, name) = (pr.id.clone(), pr.name.clone());
            app.run("split", move || api::profile_patch(&pid, pp), move |app, r| {
                app.apply_split(r);
                app.pages.games.check.closed = true;
                app.toast(format!("{name}: добавлено {n} {}", nets_word(n)));
            });
        }
        2 => start_check(app, &pr.id),
        3 => app.pages.games.check.closed = true,
        4 => {
            let msg = format!("{}: теперь запрет узнаёт игру по программе", pr.name);
            patch(app, pr.id.clone(), ProfilePatch { programs: Some([pr.programs.as_slice(), &exes].concat()), ..Default::default() }, Some(msg));
        }
        _ => {}
    }
    row.bottom()
}

fn nets_word(n: usize) -> &'static str {
    plural(n, "подсеть", "подсети", "подсетей")
}

/// Строка найденной подсети с галочкой; отмеченные складываются в picked.
#[allow(clippy::too_many_arguments)]
fn missing_row(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32, m: &Missing, route: &str, enabled: bool, picked: &mut Vec<String>) -> i32 {
    let th = ui.th;
    let flipped = app.pages.games.check.flipped.contains(&m.net);
    let on = m.game != flipped;
    if on {
        picked.push(m.net.clone());
    }
    let (r, click) = ui.checkbox(id2(id("gc-net"), &m.net), x, y, on, &m.net, enabled);
    let ips: Vec<String> = m.ips.iter().map(|i| i.to_string()).collect();
    ui.tooltip(id2(id("gc-net-tip"), &m.net), r, &ips.join("\n"));
    if click && !app.pages.games.check.flipped.remove(&m.net) {
        app.pages.games.check.flipped.insert(m.net.clone());
    }
    let ix = x + ui.px(24.0);
    let f = ui.font(12.0, false);
    // «AMAZON-02 - Amazon.com, Inc.» → «Amazon.com, Inc.»
    let owner = m.owner.as_deref().map_or("владелец неизвестен", |o| o.split_once(" - ").map_or(o, |x| x.1));
    let ports = m.ports.iter().take(4).cloned().collect::<Vec<_>>().join(", ");
    let more = if m.ports.len() > 4 { "…" } else { "" };
    let mut y = r.b() + ui.px(2.0);
    y += ui.para(ix, y, w - (ix - x), f, th.muted, &format!("{owner} · {ports}{more} · пакетов туда {}, обратно {}", fmt(m.sent as usize), fmt(m.recv as usize)));
    let note = match (route, m.way) {
        _ if m.recv == 0 && m.sent >= 5 => Some(("Сервер не отвечает", th.red)),
        ("zapret", Way::Untouched) => Some(("Сейчас идёт мимо запрета", th.text)),
        ("zapret", Way::Direct) => Some(("Сейчас в исключениях запрета", th.text)),
        ("direct", Way::Zapret) => Some(("Сейчас идёт через запрет", th.amber)),
        ("zapret", Way::Zapret) => Some(("Уже обходится по общему списку", th.faint)),
        _ => None,
    };
    if let Some((t, c)) = note {
        ui.text_fit(ix, y, w - (ix - x), f, c, t);
        y += ui.lh(f);
    }
    y + ui.px(10.0)
}

fn catalog(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32, profiles: &[ProfileView]) -> i32 {
    let th = ui.th;
    let list = api::presets_list(app.split.as_deref());
    let gap = ui.px(GAP);
    let cols = ((w + gap) / ui.px(300.0)).max(1);
    let cw = (w - (cols - 1) * gap) / cols;
    let mut col_y = vec![y; cols as usize];
    let busy = app.is_busy("split") || app.job_running();
    for (p, added) in list {
        let ci = (0..cols as usize).min_by_key(|&i| col_y[i]).unwrap_or(0);
        let cx = x + ci as i32 * (cw + gap);
        let b = card(app, ui, cx, col_y[ci], cw, |app, ui, x, y, w| {
            let fb = ui.font(14.0, true);
            let fs = ui.font(11.0, false);
            let conf = match p.confidence {
                "high" => "точный список",
                "medium" => "проверен частично",
                _ => "приблизительный",
            };
            let cwid = ui.tw(fs, conf);
            ui.text_fit(x, y, w - cwid - ui.px(12.0), fb, th.text, p.name);
            ui.text(x + w - cwid, y + ui.px(2.0), fs, th.faint, conf);
            let mut row = Row::new(ui, x, y + ui.lh(fb) + ui.px(8.0), w);
            row.h = ui.px(20.0);
            let shown = p.domains.len().min(3);
            let mut tags: Vec<(String, String)> = p.domains[..shown].iter().map(|d| (d.to_string(), String::new())).collect();
            if p.domains.len() > shown {
                tags.push((format!("+{}", p.domains.len() - shown), p.domains[shown..].join("\n")));
            }
            tags.extend(p.asns.iter().map(|a| (format!("AS{}", a.asn), a.holder.to_string())));
            for (t, tip) in &tags {
                let tw = (ui.tw(ui.mono(12.0), t) + ui.px(16.0)).min(w);
                let (tx, ty) = row.place(ui, tw, ui.px(20.0));
                let r = ui.tag(tx, ty, t, None, None);
                if !tip.is_empty() {
                    ui.tooltip(id2(id2(id("pre-tag"), p.id), t), r, tip);
                }
            }
            let mut y = row.bottom() + ui.px(10.0);
            if !p.note.is_empty() {
                let f = ui.font(13.0, false);
                y += ui.para(x, y, w, f, th.muted, p.note) + ui.px(10.0);
            }
            if added {
                let f = ui.font(13.0, false);
                ui.icon(x, y + (ui.btn_h(true) - ui.px(16.0)) / 2, 16.0, th.muted, Icon::Tick);
                ui.text(x + ui.px(22.0), y + (ui.btn_h(true) - ui.lh(f)) / 2, f, th.muted, "Добавлена");
                if let Some(pv) = profiles.iter().find(|v| v.profile.preset.as_deref() == Some(p.id)) {
                    let bw = ui.btn_w("Убрать", true);
                    if ui.button(id2(id("pre-rm"), p.id), x + w - bw, y, "Убрать", Btn::Normal, !busy, true).1 {
                        remove_profile(app, pv);
                    }
                }
            } else {
                let l = if p.default_route == "direct" { "Добавить напрямую" } else { "Добавить через запрет" };
                if ui.icon_button(id2(id("pre-add"), p.id), x, y, Icon::Plus, l, Btn::Normal, !busy, true).1 {
                    let (pid, route, name) = (p.id, p.default_route, p.name);
                    app.run("split", move || api::preset_add(pid, Some(route)), move |app, r| {
                        app.apply_split(r);
                        app.toast(format!("{name}: {}", route_label(route)));
                    });
                }
            }
            y + ui.btn_h(true)
        });
        col_y[ci] = b + gap;
    }
    col_y.into_iter().max().unwrap_or(y) - gap
}

/// Поле «Программы» с пояснением: с ними адреса серверов не нужны.
fn programs_field(ui: &mut Ui, key: u64, x: i32, y: i32, w: i32, form: &mut Form, problem: Option<&str>) -> i32 {
    let y = label(ui, x, y, "Программы игры через запятую");
    let r = Rect::new(x, y, w, ui.px(36.0));
    ui.edit(key, r, &mut form.programs, "game.exe, game launcher.exe", true);
    let about = "Запрет узнает игру по программе, к каким бы серверам она ни подключалась. Имя видно в диспетчере задач на вкладке «Подробности»";
    hint(ui, x, r.b() + ui.px(4.0), w, problem.unwrap_or(about))
}

fn custom_game(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let no_programs = app.status.as_ref().and_then(|s| s.zapret.programs_problem.clone());
    let y = title(ui, x, y, "Своя игра", "") + ui.px(8.0);
    let st = &mut app.pages.games;
    let mut y = label(ui, x, y, "Название");
    let r = Rect::new(x, y, w, ui.px(36.0));
    ui.edit(id("pf-name"), r, &mut st.name, "Например, Le Mans Ultimate", true);
    y = r.b() + ui.px(12.0);
    let (c1, c2) = cols2(ui, w);
    let two = two_cols(ui, w);
    let ly = label(ui, x, y, "Домены, по одному в строке");
    let dr = Rect::new(x, ly, c1, ui.px(96.0));
    ui.textarea(id("pf-domains"), dr, &mut st.custom.domains, "example-game.com", true);
    let (ax, ay) = if two { (x + c1 + ui.px(GAP), y) } else { (x, dr.b() + ui.px(12.0)) };
    let ay = label(ui, ax, ay, "ASN через пробел");
    let ar = Rect::new(ax, ay, c2, ui.px(36.0));
    ui.edit(id("pf-asns"), ar, &mut st.custom.asns, "AS49544 AS199524", true);
    y = dr.b().max(ar.b()) + ui.px(12.0);
    y = label(ui, x, y, "Подсети, по одной в строке");
    let nr = Rect::new(x, y, w, ui.px(120.0));
    ui.textarea(id("pf-networks"), nr, &mut st.custom.networks, "185.38.120.0/24\n2a05:d014::/32", true);
    y = programs_field(ui, id("pf-programs"), x, nr.b() + ui.px(12.0), w, &mut st.custom, no_programs.as_deref()) + ui.px(16.0);
    let can = !st.name.trim().is_empty() && !app.is_busy("split") && !app.job_running();
    let (r, go) = ui.icon_button(id("pf-create"), x, y, Icon::Plus, "Добавить игру", Btn::Solid, can, false);
    if ui.button(id("pf-cancel"), r.r() + ui.px(8.0), y, "Отмена", Btn::Ghost, true, false).1 {
        app.pages.games.custom_open = false;
    }
    if go {
        let st = &app.pages.games;
        match st.custom.read() {
            Ok(f) => {
                let new = NewProfile {
                    name: st.name.trim().to_string(),
                    route: "zapret".into(),
                    networks: st.custom.networks.clone(),
                    domains: f.domains.unwrap_or_default(),
                    asns: f.asns.unwrap_or_default(),
                    programs: f.programs.unwrap_or_default(),
                    preset: None,
                };
                app.run("split", move || api::profile_add(&new), |app, r| {
                    app.apply_split(r);
                    let st = &mut app.pages.games;
                    (st.name, st.custom, st.custom_open) = Default::default();
                    app.toast("Игра добавлена");
                });
            }
            Err(e) => app.toast_err(e.0),
        }
    }
    y + ui.btn_h(false)
}

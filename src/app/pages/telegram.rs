//! «Прокси Telegram»: TG WS Proxy — запуск, ссылка для Telegram Desktop, автозапуск, Telegram на телефоне.

use crate::app::{tg_view, App, Tab};
use crate::core::api::{self, TgAction};
use crate::core::qr::Qr;
use crate::core::tgproxy::Status;
use crate::ui::gfx::{Color, Rect};
use crate::ui::ui::{id, set_clipboard, Btn, Ui};

use super::panel::big_lamp;
use super::{card, cols2, hint, label, title, two_cols, Row, GAP};

#[derive(Default)]
pub struct State {
    /// показать код для телефона. В нём ключ, поэтому сам он появляется, только когда телефон включают
    code_shown: bool,
    /// нарисованный код и его ссылка
    code: Option<(String, Qr)>,
}

pub fn draw(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let y = card(app, ui, x, y, w, body) + ui.px(GAP);
    card(app, ui, x, y, w, phone)
}

fn body(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let th = ui.th;
    let Some(tg) = app.status.as_ref().map(|s| s.tg.clone()) else { return y };
    let view = tg_view(&tg);
    let busy = app.is_busy("tg");

    big_lamp(ui, x, y + ui.px(6.0), view.lamp, false);
    let tx = x + ui.px(60.0);
    let fe = ui.font(12.0, false);
    let fh = ui.font(28.0, true);
    let fs = ui.font(13.0, false);
    ui.text(tx, y, fe, th.faint, "TG WS Proxy");
    ui.text(tx, y + ui.lh(fe), fh, th.text, &view.label);
    let sy = y + ui.lh(fe) + ui.px(34.0);
    let sh = ui.para(tx, sy, w - ui.px(60.0) - ui.px(260.0), fs, th.faint, &view.sub);
    let head_b = sy + sh;
    let by = y + (head_b - y - ui.btn_h(false)) / 2;
    let (mut start, mut stop) = (false, false);
    if tg.installed {
        let bw = ui.btn_w("Запустить", false) + ui.px(8.0) + ui.btn_w("Остановить", false);
        let r1;
        (r1, start) = ui.button(id("tg-start"), x + w - bw, by, "Запустить", Btn::Solid, !tg.running && !busy, false);
        (_, stop) = ui.button(id("tg-stop"), r1.r() + ui.px(8.0), by, "Остановить", Btn::Normal, tg.running && !busy, false);
    } else if ui.button(id("tg-install"), x + w - ui.btn_w("Установить", false), by, "Установить", Btn::Solid, true, false).1 {
        app.go(Tab::Updates);
    }
    if start {
        app.run("tg", || api::tg_action(TgAction::Start), |app, t| {
            app.set_tg(t);
            app.refresh_status();
        });
    }
    if stop {
        app.run("tg", || api::tg_action(TgAction::Stop), |app, t| app.set_tg(t));
    }
    let mut y = head_b + ui.px(20.0);

    let (c1, c2) = cols2(ui, w);
    let two = two_cols(ui, w);
    // ссылка
    let ly = label(ui, x, y, "Подключение Telegram Desktop");
    let link = tg.link.clone().unwrap_or_else(|| "Ссылка появится после первого запуска прокси".into());
    let fm = ui.mono(12.0);
    let lh = ui.para_h(c1 - ui.px(24.0), fm, &link) + ui.px(20.0);
    let lr = Rect::new(x, ly, c1, lh);
    ui.rrect(lr, 8.0, th.sunk, Some(th.line2));
    let under = ui.under;
    ui.under = th.sunk;
    ui.para(x + ui.px(12.0), ly + ui.px(10.0), c1 - ui.px(24.0), fm, if tg.link.is_some() { th.text } else { th.faint }, &link);
    ui.under = under;
    let ry = lr.b() + ui.px(10.0);
    let has = tg.link.is_some();
    let (r2, open) = ui.button(id("tg-open"), x, ry, "Открыть в Telegram", Btn::Normal, has && !busy, false);
    let (_, copy) = ui.button(id("tg-copy"), r2.r() + ui.px(8.0), ry, "Скопировать ссылку", Btn::Normal, has, false);
    if open {
        app.run("tg", || api::tg_action(TgAction::OpenLink), |app, t| {
            app.set_tg(t);
            app.toast("Ссылка отправлена в Telegram Desktop");
        });
    }
    if copy {
        if let Some(l) = &tg.link {
            set_clipboard(l);
            app.toast("Ссылка скопирована");
        }
    }
    // слушает всю сеть — с этого компьютера всё равно идут на него самого
    let host = if matches!(tg.host.as_str(), "0.0.0.0" | "::") { "127.0.0.1" } else { &tg.host };
    let left_b = hint(
        ui,
        x,
        ry + ui.btn_h(false) + ui.px(4.0),
        c1,
        &format!("Вручную: Настройки → Продвинутые → Тип подключения → MTProto, сервер {host}:{}. В ссылке есть secret, никому её не отправляйте", tg.port),
    );

    // автозапуск
    let (ax, ay) = if two { (x + c1 + ui.px(GAP), y) } else { (x, left_b) };
    let ay2 = label(ui, ax, ay, "Автозапуск TG WS Proxy");
    let (_, sw) = ui.switch(id("tg-autostart"), ax, ay2, tg.autostart, tg.installed && !busy, if tg.autostart { "Включён" } else { "Выключен" });
    if let Some(on) = sw {
        app.run("tg", move || api::tg_autostart(on), move |app, t| {
            app.set_tg(t);
            app.toast(if on { "Автозапуск TG WS Proxy включён" } else { "Автозапуск TG WS Proxy выключен" });
        });
    }
    let right_b = hint(ui, ax, ay2 + ui.px(28.0), c2, "Запуск при входе в Windows. То же делает галочка в настройках самого прокси");
    y = if two { left_b.max(right_b) } else { right_b };

    if let Some(exe) = &tg.exe {
        ui.hline(x, y, w, th.line);
        y += ui.px(12.0);
        let s = format!("{exe} · {}", tg.version.as_deref().unwrap_or("?"));
        return y + ui.para(x, y, w, fm, th.faint, &s);
    }
    // hint оставляет отступ под следующий блок — в конце карточки он лишний
    y - ui.px(12.0)
}

// ---------- телефон ----------

/// Telegram на телефоне ходит через прокси этого компьютера.
fn phone(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let Some((tg, admin)) = app.status.as_ref().map(|s| (s.tg.clone(), s.admin)) else { return y };
    let busy = app.is_busy("tg");
    let on = tg.phone.on;
    let y = title(ui, x, y, "Telegram на телефоне", "") + ui.px(8.0);
    let can = admin && tg.installed && tg.link.is_some() && !busy;
    let (r, sw) = ui.switch(id("tg-phone"), x, y, on, can, "Пускать телефон через этот компьютер");
    if let Some(on) = sw {
        app.pages.telegram.code_shown = on; // включают, чтобы сразу отсканировать
        let_phone(app, on);
    }
    let y = hint(ui, x, r.b(), w, phone_about(&tg)) - ui.px(12.0);
    let Some(link) = tg.phone.link.clone().filter(|_| on) else { return y };
    let shown = app.pages.telegram.code_shown;
    let mut row = Row::new(ui, x, y + ui.px(12.0), w);
    let mut button = |ui: &mut Ui, label: &str, can: bool| {
        let (bx, by) = row.place(ui, ui.btn_w(label, false), ui.btn_h(false));
        ui.button(id(label), bx, by, label, Btn::Normal, can, false).1
    };
    if !tg.phone.let_in && button(ui, "Открыть доступ", can) {
        let_phone(app, true);
    }
    if button(ui, if shown { "Скрыть QR-код" } else { "Показать QR-код" }, true) {
        app.pages.telegram.code_shown = !shown;
    }
    if button(ui, "Скопировать ссылку для телефона", true) {
        set_clipboard(&link);
        app.toast("Ссылка для телефона скопирована");
    }
    let y = row.bottom();
    if !shown {
        return y;
    }
    let st = &mut app.pages.telegram;
    if st.code.as_ref().is_none_or(|(of, _)| *of != link) {
        st.code = Qr::new(&link).map(|q| (link, q));
    }
    let Some((_, code)) = &st.code else { return y };
    let y = y + ui.px(16.0);
    let side = draw_code(ui, x, y, code);
    let beside = w - side >= ui.px(320.0);
    let (tx, mut ty) = if beside { (x + side + ui.px(24.0), y) } else { (x, y + side + ui.px(16.0)) };
    let tw = x + w - tx;
    let f = ui.font(14.0, false);
    for step in [
        "1. Подключите телефон к той же сети, что и компьютер",
        "2. Наведите на код камеру телефона и откройте ссылку в Telegram",
        "3. Согласитесь включить прокси",
    ] {
        ty += ui.para(tx, ty, tw, f, ui.th.text, step) + ui.px(8.0);
    }
    let b = hint(
        ui,
        tx,
        ty,
        tw,
        "Уходя из дома, выключите прокси на телефоне: «Данные и память» → «Прокси». Дома перестал подключаться — отсканируйте код заново: у компьютера мог смениться адрес. Посторонним код не показывайте, в нём ключ",
    ) - ui.px(12.0);
    b.max(y + side)
}

fn let_phone(app: &mut App, on: bool) {
    app.run("tg", move || api::tg_phone(on), move |app, t| {
        app.set_tg(t);
        app.refresh_status();
    });
}

/// Что сейчас с телефоном.
fn phone_about(tg: &Status) -> &'static str {
    if !tg.installed {
        "Сначала установите прокси"
    } else if tg.link.is_none() {
        "Сначала запустите прокси: он создаст ключ для ссылки"
    } else if !tg.phone.on {
        "Телефон в вашей сети Wi-Fi пойдёт в Telegram через этот прокси. Прокси перезапустится, а брандмауэр Windows начнёт пускать к нему устройства из этой сети"
    } else if tg.phone.link.is_none() {
        "Компьютер сейчас подключён не через роутер, и телефону его не найти"
    } else if !tg.phone.let_in {
        "Брандмауэр Windows не пускает к прокси телефоны из этой сети. Дома откройте доступ, в чужой сети оставьте как есть"
    } else if !tg.running {
        "Прокси сейчас остановлен. Запустите его, иначе телефон не подключится"
    } else {
        "Работает в этой сети, пока включён компьютер и запущен прокси"
    }
}

/// Код на белом поле: камеры плохо читают светлое на тёмном. → сторона поля.
fn draw_code(ui: &mut Ui, x: i32, y: i32, code: &Qr) -> i32 {
    const QUIET: i32 = 4; // светлая кайма, без неё код не находят
    let cell = ui.px(5.0);
    let side = (code.size as i32 + 2 * QUIET) * cell;
    ui.rrect(Rect::new(x, y, side, side), 8.0, Color::rgb(255, 255, 255), None);
    for row in 0..code.size {
        let mut col = 0;
        while col < code.size {
            let run = (col..code.size).take_while(|c| code.dark(*c, row)).count();
            if run > 0 {
                let (cx, cy) = (x + (col as i32 + QUIET) * cell, y + (row as i32 + QUIET) * cell);
                ui.rect(Rect::new(cx, cy, run as i32 * cell, cell), Color::rgb(0, 0, 0));
            }
            col += run.max(1);
        }
    }
    side
}

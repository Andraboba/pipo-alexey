//! «Прокси Telegram»: TG WS Proxy — запуск, ссылка для Telegram Desktop, автозапуск.

use crate::app::{tg_view, App, Tab};
use crate::core::api::{self, TgAction};
use crate::ui::gfx::Rect;
use crate::ui::ui::{id, set_clipboard, Btn, Ui};

use super::panel::big_lamp;
use super::{card, cols2, hint, label, two_cols, GAP};

#[derive(Default)]
pub struct State;

pub fn draw(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    card(app, ui, x, y, w, body)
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
    let left_b = hint(
        ui,
        x,
        ry + ui.btn_h(false) + ui.px(4.0),
        c1,
        &format!("Вручную: Настройки → Продвинутые → Тип подключения → MTProto, сервер {}:{}. В ссылке есть secret, никому её не отправляйте", tg.host, tg.port),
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

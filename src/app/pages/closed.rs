//! Закрытые сайты в «Сплите»: запрет их замечает, программа проверяет, а решает пользователь.

use std::time::{Duration, Instant};

use crate::app::{post, spawn, App, Tab};
use crate::core::{api, now};
use crate::ui::gfx::Rect;
use crate::ui::ui::{id, id2, Btn, Ui};

use super::site::reroute;
use super::{fmt, hint, title};

/// Столько предложений видно сразу: остальные покажутся, когда решат с этими.
const SHOWN: usize = 8;

/// Живёт дольше окна: запрет замечает сайты, и когда окно закрыто.
#[derive(Default)]
pub struct State {
    /// что предложить; None — ещё не смотрели
    offers: Option<Vec<String>>,
    /// сейчас проверяется очередной сайт
    looking: bool,
    /// раньше не смотреть: в прошлый раз не вышло
    after: Option<Instant>,
    /// о находке уже сказали, а карточку ещё не видели
    told: bool,
}

impl State {
    /// Пришёл свежий список. Some — сайт, о котором сказать. О том, что лежит с прошлого запуска, и о следующих
    /// находках, пока не посмотрели на первую, молчим.
    fn update(&mut self, offers: Vec<String>) -> Option<String> {
        self.told &= !offers.is_empty();
        let new = self.offers.as_ref().and_then(|old| offers.iter().find(|h| !old.contains(h)).cloned());
        self.offers = Some(offers);
        new.filter(|_| !std::mem::replace(&mut self.told, true))
    }

    fn list(&self) -> &[String] {
        self.offers.as_deref().unwrap_or_default()
    }

    /// Есть что решать.
    pub fn waiting(&self) -> bool {
        !self.list().is_empty()
    }
}

/// Пришло свежее состояние запрета: проверить следующий замеченный сайт, если сейчас можно.
pub fn on_status(app: &mut App) {
    let Some(s) = &app.status else { return };
    if s.zapret.watching.is_none() {
        app.dirty |= app.closed.waiting();
        app.closed = State::default();
        return;
    }
    if app.closed.looking || app.closed.after.is_some_and(|t| Instant::now() < t) {
        return;
    }
    let steady = s.zapret.service.as_deref() == Some("running") && !s.scene.vpn && !s.scene.warming_up(now());
    let can = steady && !app.job_running() && !app.zapret_busy();
    app.closed.looking = true;
    spawn(move || {
        let r = api::closed_next(can);
        post(Box::new(move |app: &mut App| {
            app.closed.looking = false;
            match r {
                Ok(offers) => show(app, offers),
                Err(e) => {
                    app.closed.after = Some(Instant::now() + Duration::from_secs(3600));
                    app.toast_err(format!("Не вышло записать закрытые сайты: {}", e.0));
                }
            }
        }));
    });
}

fn show(app: &mut App, offers: Vec<String>) {
    app.dirty |= app.closed.list() != offers;
    if let Some(host) = app.closed.update(offers) {
        app.announce(Tab::Split, format!("Провайдер закрыл {host}. Пустить его через запрет можно в «Сплите»"), false);
    }
}

pub fn draw(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let th = ui.th;
    app.closed.told = false;
    let Some((since, service, scene)) = app.status.as_ref().map(|s| (s.zapret.watching, s.zapret.service.clone(), s.scene)) else { return y };
    let on = since.is_some();
    let busy = app.is_busy("split") || app.is_busy("closed") || app.job_running() || app.zapret_busy();
    let offers = app.closed.list().to_vec();
    let y = title(ui, x, y, "Закрытые сайты", &if offers.is_empty() { String::new() } else { fmt(offers.len()) }) + ui.px(8.0);
    let (r, sw) = ui.switch(id("closed-watch"), x, y, on, service.is_some() && !busy, "Замечать сайты, которые не открываются");
    if let Some(on) = sw {
        app.run("closed", move || api::closed_watch(on), move |app, z| {
            app.restart_needed |= z.service.as_deref() == Some("running");
            app.set_zapret(z);
        });
    }
    let about = if !on {
        "Запрет заметит сайт, который не отвечает, а Пипо Алексей проверит, провайдер ли его закрыл, и предложит пустить через запрет. Сам ничего не добавит"
    } else if offers.len() == 1 {
        "Этот сайт закрыл провайдер, а запрет его пока не трогает"
    } else if !offers.is_empty() {
        "Эти сайты закрыл провайдер, а запрет их пока не трогает"
    } else if scene.vpn {
        "Включён VPN, мимо него запрет ничего не видит. Продолжу, когда выключите VPN"
    } else if service.as_deref() != Some("running") {
        "Запрет сейчас выключен. Запустите его, и он начнёт следить"
    } else if !since.is_some_and(|t| scene.started_since(t)) {
        "Запрет начнёт следить, когда вы его перезапустите"
    } else {
        "Запрет следит. Закрытый сайт появится здесь, как только вы на него зайдёте"
    };
    let mut y = hint(ui, x, r.b(), w, about) - ui.px(12.0);

    let (go, hide) = ("Пустить через запрет", "Не предлагать");
    let (gw, hw, bh, gap) = (ui.btn_w(go, true), ui.btn_w(hide, true), ui.btn_h(true), ui.px(8.0));
    let (fv, rh) = (ui.mono(13.0), ui.px(44.0));
    for (i, host) in offers.iter().take(SHOWN).enumerate() {
        y += ui.px(if i == 0 { 12.0 } else { 6.0 });
        ui.rrect(Rect::new(x, y, w, rh), 10.0, th.sunk, Some(th.line));
        let under = std::mem::replace(&mut ui.under, th.sunk);
        let by = y + (rh - bh) / 2;
        let bx = x + w - ui.px(10.0) - hw - gap - gw;
        ui.text_fit(x + ui.px(16.0), y + (rh - ui.lh(fv)) / 2, bx - x - ui.px(28.0), fv, th.text, host);
        if ui.button(id2(id("closed-go"), host), bx, by, go, Btn::Normal, !busy, true).1 {
            through(app, vec![host.clone()]);
        }
        if ui.button(id2(id("closed-hide"), host), bx + gw + gap, by, hide, Btn::Normal, !busy, true).1 {
            let host = host.clone();
            app.run("closed", move || api::closed_hide(&host), |app, left| {
                app.closed.update(left);
            });
        }
        ui.under = under;
        y += rh;
    }
    if offers.len() > 1 {
        let l = format!("Пустить через запрет все {}", fmt(offers.len()));
        y += ui.px(12.0);
        let (r, all) = ui.button(id("closed-all"), x, y, &l, Btn::Normal, !busy, false);
        if all {
            through(app, offers.clone());
        }
        y = r.b();
    }
    y
}

fn through(app: &mut App, hosts: Vec<String>) {
    let ruled = hosts.clone();
    reroute(app, hosts, true, move |app, on| {
        let left = app.closed.list().iter().filter(|h| !ruled.contains(h)).cloned().collect();
        app.closed.update(left);
        app.toast(match (ruled.as_slice(), on) {
            ([one], true) => format!("{one} идёт через запрет. Обновите страницу в браузере"),
            ([one], false) => format!("{one} пойдёт через запрет, когда вы его запустите"),
            (all, true) => format!("Сайты идут через запрет: {}. Обновите страницы в браузере", fmt(all.len())),
            (all, false) => format!("Сайты пойдут через запрет, когда вы его запустите: {}", fmt(all.len())),
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_find_is_announced_and_the_rest_wait_on_the_card() {
        let list = |s: &str| -> Vec<String> { s.split_whitespace().map(String::from).collect() };
        let mut s = State::default();
        assert_eq!(s.update(list("old.com")), None, "лежит с прошлого запуска");
        assert_eq!(s.update(list("old.com")), None);
        assert_eq!(s.update(list("a.com old.com")).as_deref(), Some("a.com"));
        assert_eq!(s.update(list("b.com a.com old.com")), None, "на первую ещё не посмотрели");
        s.told = false; // открыли «Сплит»
        assert_eq!(s.update(list("c.com b.com")).as_deref(), Some("c.com"));
        assert_eq!(s.update(list("")), None);
        assert!(!s.waiting());
        assert_eq!(s.update(list("d.com")).as_deref(), Some("d.com"), "прежние решили — о новой скажем");
    }
}

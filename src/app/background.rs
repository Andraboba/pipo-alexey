//! Жизнь без окна: программа переключает запрет вслед за VPN, следит за ним и говорит о важном уведомлением Windows.

use std::time::Duration;

use super::{pages, App, Tab};
use crate::core::autopilot::{Event, Sight};
use crate::core::jobs::{self, Kind};
use crate::core::{api, logfile, updater};

/// О чём сказать, даже когда окна не видно.
pub struct Notice {
    pub text: String,
    /// какую вкладку открыть по щелчку
    pub tab: Tab,
}

/// Как часто сами смотрим, не вышли ли обновления. Не вышло посмотреть — пробуем чаще.
const UPDATES_EVERY: Duration = Duration::from_secs(12 * 3600);
const UPDATES_RETRY: Duration = Duration::from_secs(3600);
/// Сразу после входа в Windows сети часто ещё нет.
const UPDATES_DELAY: Duration = Duration::from_secs(60);

impl App {
    /// Сказать о событии: в окне — как обычно, а если его не видно — уведомлением Windows.
    pub fn announce(&mut self, tab: Tab, text: impl Into<String>, error: bool) {
        let text = text.into();
        self.notify(tab, text.clone());
        self.push_toast(text, error);
    }

    /// Только уведомление Windows. Окно перед глазами — трей его не покажет.
    pub(super) fn notify(&mut self, tab: Tab, text: String) {
        if self.settings.notify {
            self.notices.push(Notice { text, tab });
        }
    }

    /// Пришло свежее состояние системы, открыто окно или нет. was_vpn — работал ли VPN в прошлый раз.
    pub(super) fn on_status(&mut self, was_vpn: Option<bool>) {
        pages::lights::on_status(self);
        pages::closed::on_status(self);
        let strategy = self.status.as_ref().and_then(|s| s.zapret.strategy.clone());
        if let Some(now) = strategy.filter(|now| self.settings.saw_strategy(now)) {
            self.save_ui(move |s| {
                s.saw_strategy(&now);
            });
        }
        let Some(s) = &self.status else { return };
        let work = self.beside_work_vpn();
        if was_vpn.is_some_and(|was| was != s.scene.vpn) {
            logfile::info(if work { "Рабочий VPN включился" } else if s.scene.vpn { "VPN включился" } else { "VPN выключился" });
        }
        let on = s.zapret.service.as_deref() == Some("running") || s.zapret.winws_running;
        let sight = Sight {
            vpn: s.scene.vpn,
            work,
            running: s.zapret.service.as_ref().map(|_| on),
            busy: self.job_running() || self.zapret_busy(),
            follow: self.settings.vpn_switch && s.admin,
            net: s.network.as_ref(),
            strategy: s.zapret.strategy.as_deref(),
            by_network: self.settings.by_network && s.admin,
        };
        let event = self.autopilot.look(sight);
        if self.settings.by_network && self.settings.places != *self.autopilot.places() {
            let places = self.autopilot.places().clone();
            self.settings.places = places.clone();
            self.save_ui(move |s| s.places = places);
        }
        match event {
            Some(Event::Strategy(name)) => self.use_strategy(name),
            Some(Event::Start) => self.switch(api::ZAction::Start, "VPN выключен, запрет снова работает"),
            Some(Event::Stop) => self.switch(api::ZAction::Stop, "VPN включён, запрет выключен"),
            Some(Event::Work(on)) => self.work_vpn(on),
            Some(Event::Died) => self.announce(Tab::Panel, "Запрет остановился. Запустить его снова можно на «Пульте»", true),
            None => {}
        }
        self.look_for_updates();
    }

    /// Включён VPN, при котором запрет просили не выключать.
    pub fn beside_work_vpn(&self) -> bool {
        self.status.as_ref().is_some_and(|s| s.scene.work_vpn(&self.settings.work_vpns))
    }

    /// Включён VPN, через который открыто всё.
    pub fn opened_by_vpn(&self) -> bool {
        self.status.as_ref().is_some_and(|s| s.scene.opened_by_vpn(&self.settings.work_vpns))
    }

    fn vpn_id(&self) -> Option<String> {
        self.status.as_ref()?.scene.vpn_id()
    }

    /// При нынешнем VPN запрет запустили сами: значит, без запрета он не справляется. on: false — сами остановили.
    fn work_vpn(&mut self, on: bool) {
        const KEEP: usize = 20;
        let Some(id) = self.vpn_id() else { return };
        let mut all = self.settings.work_vpns.clone();
        all.retain(|v| *v != id);
        if on {
            all.insert(0, id);
            all.truncate(KEEP);
        }
        self.settings.work_vpns = all.clone();
        self.save_ui(move |s| s.work_vpns = all);
        self.toast(if on {
            "Запомнил: при этом VPN запрет не выключаю. Передумаете — остановите его, пока VPN включён"
        } else {
            "При этом VPN снова буду выключать запрет"
        });
    }

    /// Компьютер вернулся в сеть, где выбирали другую стратегию.
    fn use_strategy(&mut self, name: String) {
        let Some(s) = &self.status else { return };
        let net = s.network.as_ref().map(|n| n.name.clone()).unwrap_or_default();
        if !s.zapret.strategies.contains(&name) {
            let text = format!("В сети «{net}» работала стратегия «{name}», но в наборе её больше нет. Подберите другую");
            return self.announce(Tab::Scan, text, true);
        }
        let done = format!("Сеть «{net}»: включена её стратегия «{name}»");
        self.switch_strategy(name, move |app| app.announce(Tab::Panel, done, false));
    }

    /// Перевести службу на другую стратегию и, если запрет работал, запустить с ней.
    pub fn switch_strategy(&mut self, name: String, done: impl FnOnce(&mut App) + Send + 'static) {
        self.run("lamp", move || api::zapret_switch(&name), move |app, z| {
            app.restart_needed = false; // запрет только что запущен заново
            app.set_zapret(z);
            app.pages.panel.strategy.clear(); // в списке стратегий — та, что теперь в службе
            done(app);
        });
    }

    fn switch(&mut self, act: api::ZAction, done: &'static str) {
        self.run("lamp", move || api::zapret_action(act), move |app, z| {
            app.set_zapret(z);
            app.toast(done); // без уведомления: пользователь сам только что переключил VPN, а лампу видно в трее
        });
    }

    fn look_for_updates(&mut self) {
        let failed = self.updates.as_ref().is_some_and(updater::Updates::failed);
        let every = if failed { UPDATES_RETRY } else { UPDATES_EVERY };
        let due = match self.updates_asked {
            Some(at) => at.elapsed() >= every,
            None => self.started.elapsed() >= UPDATES_DELAY,
        };
        if due && !self.job_running() {
            self.check_updates(false);
        }
    }

    /// Пришёл ответ о версиях. О каждой новой говорим один раз.
    pub(super) fn on_updates(&mut self, u: updater::Updates) {
        let news = u.news();
        self.updates = Some(u);
        let fresh: Vec<String> = news.iter().filter(|n| !self.settings.told.contains(n)).cloned().collect();
        if fresh.is_empty() {
            return;
        }
        self.notify(Tab::Updates, format!("Вышло обновление: {}", fresh.join(", ")));
        let told = told_about(&self.settings.told, news);
        self.settings.told = told.clone();
        self.save_ui(move |s| s.told = told);
    }

    /// Чем кончилась задача, одной строкой.
    pub(super) fn outcome(job: &jobs::Job) -> String {
        let title = job.kind().title();
        if job.cancelled() {
            return format!("{title}: остановлено");
        }
        let best = matches!(job.kind(), Kind::Scan | Kind::Evolve)
            .then(|| job.lock().log.iter().rev().find(|l| l.level == jobs::Level::Ok).map(|l| l.text.clone()))
            .flatten();
        match best {
            Some(best) => format!("{title}: готово. {best}"),
            None => format!("{title}: готово"),
        }
    }

    /// Подсказка значка в трее: что сейчас происходит.
    pub fn tray_tip(&self) -> String {
        let mut out = vec!["Пипо Алексей".to_string()];
        if let Some(s) = &self.status {
            let v = super::zapret_view(&s.zapret);
            let vpn = self.settings.vpn_switch && s.scene.vpn && !v.on && s.zapret.service.is_some();
            out.push(match self.job.as_ref().filter(|_| self.job_running()) {
                Some(j) => format!("Идёт {}", j.kind().busy_name()),
                None if vpn => "Запрет выключен: работает VPN".into(),
                None if v.on => format!("Запрет работает: {}", s.zapret.strategy.as_deref().unwrap_or("запущен из .bat")),
                None => format!("Запрет: {}", v.label.to_lowercase()),
            });
            if s.tg.installed {
                out.push(format!("Прокси Telegram: {}", super::tg_view(&s.tg).label.to_lowercase()));
            }
        }
        out.join("\n")
    }
}

/// О каких версиях сказано. Что в этот раз проверить не вышло, о том помним прежнее, иначе потом сказали бы снова.
fn told_about(before: &[String], news: Vec<String>) -> Vec<String> {
    let name = |n: &str| n.rsplit_once(' ').map(|(name, _)| name.to_owned());
    let rest = before.iter().filter(|b| news.iter().all(|n| name(n) != name(b))).cloned().collect::<Vec<_>>();
    [rest, news].concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn news_are_told_once_even_if_some_checks_failed() {
        let own = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let told = |before: &[&str], news: &[&str]| told_about(&own(before), own(news));
        assert_eq!(told(&[], &["Flowseal 2.1.0", "TG WS Proxy 1.8"]), ["Flowseal 2.1.0", "TG WS Proxy 1.8"]);
        // GitHub ответил только про kinlay0
        assert_eq!(told(&["Flowseal 2.1.0", "kinlay0 1.2"], &["kinlay0 1.3"]), ["Flowseal 2.1.0", "kinlay0 1.3"]);
    }
}

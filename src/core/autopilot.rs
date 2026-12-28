//! Что программа решает сама, пока на неё не смотрят: переключить запрет вслед за VPN и сказать, что он погас.
//!
//! Запрет и VPN вместе не нужны: запрет меняет и то соединение, которым VPN ходит к своему серверу. Поэтому VPN включился —
//! запрет выключаем, выключился — включаем. Только в миг переключения: что пользователь сделал сам потом, остаётся.

/// Что видно при очередном взгляде на систему.
#[derive(Debug, Clone, Copy)]
pub struct Sight {
    pub vpn: bool,
    /// работает ли запрет; None — служба не установлена
    pub running: Option<bool>,
    /// запрет сейчас меняют: кнопкой, подбором или обновлением
    pub busy: bool,
    /// просили ли переключать вслед за VPN
    pub follow: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// VPN выключился — запустить запрет
    Start,
    /// VPN включился — остановить запрет
    Stop,
    /// запрет остановился сам
    Died,
}

pub struct Autopilot {
    /// VPN в прошлый раз. Верим двум одинаковым взглядам подряд: при переподключении он моргает
    seen: Option<bool>,
    /// VPN, под который уже подстроились; None — ещё ни под какой
    settled: Option<bool>,
    /// подстроиться и под первый увиденный, а не ждать, пока он переключится
    at_once: bool,
    /// запрет работал
    alive: bool,
    /// сколько взглядов подряд он уже не работает
    missed: u8,
}

impl Autopilot {
    /// at_once — программу запустила Windows при входе: подстроиться сразу. Пользователь открыл её сам — запрет таков,
    /// каким он его оставил.
    pub fn new(at_once: bool) -> Self {
        Autopilot { seen: None, settled: None, at_once, alive: false, missed: 0 }
    }

    pub fn look(&mut self, s: Sight) -> Option<Event> {
        let steady = self.seen.replace(s.vpn) == Some(s.vpn);
        let ours = if s.busy { None } else { self.follow(s, steady) };
        if s.busy || ours.is_some() {
            // что станет с запретом — наше дело, а не «сам остановился»; VPN досмотрим, когда закончат
            (self.alive, self.missed) = (false, 0);
            return ours;
        }
        self.guard(s)
    }

    fn follow(&mut self, s: Sight, steady: bool) -> Option<Event> {
        if !s.follow {
            (self.settled, self.at_once) = (None, true); // включат — подстроимся сразу
            return None;
        }
        if !steady || self.settled == Some(s.vpn) {
            return None;
        }
        let first = self.settled.replace(s.vpn).is_none();
        if first && !self.at_once {
            return None;
        }
        match (s.vpn, s.running?) {
            (true, true) => Some(Event::Stop),
            (false, false) => Some(Event::Start),
            _ => None,
        }
    }

    fn guard(&mut self, s: Sight) -> Option<Event> {
        if s.running == Some(true) {
            (self.alive, self.missed) = (true, 0);
            return None;
        }
        if !self.alive {
            return None;
        }
        // один раз — ещё не беда: так выглядит и перезапуск из service.bat
        self.missed += 1;
        if self.missed < 2 {
            return None;
        }
        self.alive = false;
        s.running.map(|_| Event::Died) // службу удалили — это не «остановился»
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CALM: Sight = Sight { vpn: false, running: Some(true), busy: false, follow: true };

    /// Прогнать взгляды и собрать события.
    fn watch(a: &mut Autopilot, sights: &[Sight]) -> Vec<Option<Event>> {
        sights.iter().map(|s| a.look(*s)).collect()
    }

    #[test]
    fn zapret_follows_vpn() {
        let mut a = Autopilot::new(false);
        let (vpn, off) = (Sight { vpn: true, ..CALM }, Sight { running: Some(false), ..CALM });
        assert_eq!(watch(&mut a, &[CALM, CALM, CALM]), [None; 3]);
        assert_eq!(watch(&mut a, &[vpn, vpn]), [None, Some(Event::Stop)]);
        // остановили — дальше тихо, а выключили VPN — запускаем
        let stopped = Sight { running: Some(false), ..vpn };
        assert_eq!(watch(&mut a, &[stopped, stopped]), [None; 2]);
        assert_eq!(watch(&mut a, &[off, off, CALM]), [None, Some(Event::Start), None]);
    }

    #[test]
    fn reconnecting_vpn_does_not_flip_zapret() {
        let mut a = Autopilot::new(false);
        let vpn = Sight { vpn: true, running: Some(false), ..CALM };
        let blink = Sight { vpn: false, ..vpn };
        assert_eq!(watch(&mut a, &[vpn, vpn, blink, vpn, blink, vpn, vpn]), [None; 7]);
    }

    #[test]
    fn what_the_user_did_after_the_switch_stays() {
        let mut a = Autopilot::new(false);
        let vpn = Sight { vpn: true, ..CALM };
        watch(&mut a, &[CALM, CALM, vpn, vpn]);
        // запустил запрет рядом с VPN сам — не спорим; без VPN остановил сам — тоже
        assert_eq!(watch(&mut a, &[vpn, vpn, vpn]), [None; 3]);
        let off = Sight { running: Some(false), ..CALM };
        assert_eq!(watch(&mut a, &[CALM, CALM]), [None; 2]);
        let busy = Sight { busy: true, ..off };
        assert_eq!(watch(&mut a, &[busy, off, off, off]), [None; 4]);
    }

    #[test]
    fn first_look_acts_only_when_asked() {
        let (vpn, off) = (Sight { vpn: true, ..CALM }, Sight { running: Some(false), ..CALM });
        // открыли программу сами: запрет такой, каким его оставили
        assert_eq!(watch(&mut Autopilot::new(false), &[off, off, off]), [None; 3]);
        // запустила Windows при входе
        assert_eq!(watch(&mut Autopilot::new(true), &[off, off]), [None, Some(Event::Start)]);
        // переключатель включили при работающем VPN
        let mut a = Autopilot::new(false);
        let idle = Sight { follow: false, ..vpn };
        assert_eq!(watch(&mut a, &[idle, idle, vpn]), [None, None, Some(Event::Stop)]);
    }

    #[test]
    fn switch_during_a_job_waits_for_its_end() {
        let mut a = Autopilot::new(false);
        let job = Sight { busy: true, running: Some(false), ..CALM };
        let vpn = Sight { vpn: true, ..CALM };
        assert_eq!(watch(&mut a, &[CALM, CALM, job, Sight { vpn: true, ..job }, Sight { vpn: true, ..job }]), [None; 5]);
        assert_eq!(a.look(vpn), Some(Event::Stop)); // подбор вернул службу, а VPN уже работает
    }

    #[test]
    fn says_when_zapret_dies_by_itself() {
        let mut a = Autopilot::new(false);
        let (on, off) = (Sight { follow: false, ..CALM }, Sight { follow: false, running: Some(false), ..CALM });
        assert_eq!(watch(&mut a, &[on, off, on]), [None; 3]); // перезапустили из service.bat
        assert_eq!(watch(&mut a, &[off, off, off, off]), [None, Some(Event::Died), None, None]); // один раз
        // остановили кнопкой, удалили службу — не «сам»
        assert_eq!(watch(&mut a, &[on, Sight { busy: true, ..off }, off, off, off]), [None; 5]);
        let gone = Sight { running: None, ..off };
        assert_eq!(watch(&mut a, &[on, gone, gone, gone]), [None; 4]);
    }

    #[test]
    fn without_a_service_there_is_nothing_to_switch() {
        let mut a = Autopilot::new(true);
        let none = Sight { running: None, ..CALM };
        let vpn = Sight { vpn: true, ..none };
        assert_eq!(watch(&mut a, &[none, none, vpn, vpn, none, none]), [None; 6]);
    }
}

//! Что программа решает сама, пока на неё не смотрят: переключить запрет вслед за VPN, вернуть стратегию этой сети и
//! сказать, что запрет погас.
//!
//! Запрет и VPN вместе не нужны: запрет меняет и то соединение, которым VPN ходит к своему серверу. Поэтому VPN включился —
//! запрет выключаем, выключился — включаем. Только в миг переключения: что пользователь сделал сам потом, остаётся.
//!
//! Рабочий VPN — другое дело: он пускает к серверам компании, а закрытых сайтов не открывает. Обычно он и трафик к ним
//! не забирает, и тогда его здесь вовсе не видно. А если забирает всё, отличить его может только пользователь: запустил
//! при этом VPN запрет сам — при нём больше не выключаем.

use super::places::{Network, Places};

/// Что видно при очередном взгляде на систему.
#[derive(Debug, Clone, Copy)]
pub struct Sight<'a> {
    /// запросы к закрытым сайтам идут через VPN
    pub vpn: bool,
    /// этот VPN — рабочий, запрет при нём нужен
    pub work: bool,
    /// работает ли запрет; None — служба не установлена
    pub running: Option<bool>,
    /// запрет сейчас меняют: кнопкой, подбором или обновлением
    pub busy: bool,
    /// просили ли переключать вслед за VPN
    pub follow: bool,
    /// сеть, к которой подключён компьютер
    pub net: Option<&'a Network>,
    /// стратегия службы
    pub strategy: Option<&'a str>,
    /// просили ли свою стратегию для каждой сети
    pub by_network: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// VPN выключился — запустить запрет
    Start,
    /// VPN включился — остановить запрет
    Stop,
    /// запрет остановился сам
    Died,
    /// компьютер в другой сети, и в ней выбирали эту стратегию
    Strategy(String),
    /// при этом VPN запрет запустили сами: VPN рабочий. false — сами остановили: уже нет
    Work(bool),
}

pub struct Autopilot {
    /// VPN в прошлый раз. Верим двум одинаковым взглядам подряд: при переподключении он моргает
    seen: Option<bool>,
    /// VPN, под который уже подстроились; None — ещё ни под какой. Рабочий — всё равно что никакого
    settled: Option<bool>,
    /// подстроиться и под первый увиденный, а не ждать, пока он переключится
    at_once: bool,
    /// запрет работал
    alive: bool,
    /// сколько взглядов подряд он уже не работает
    missed: u8,
    /// работал ли запрет в прошлый раз и меняла ли его с тех пор программа, сама или по кнопке
    was: Option<bool>,
    touched: bool,
    places: Places,
    /// сеть в прошлый раз: пока компьютер переподключается, они мелькают
    net: Option<String>,
}

impl Autopilot {
    /// at_once — программу запустила Windows при входе: подстроиться сразу. Пользователь открыл её сам — запрет таков,
    /// каким он его оставил.
    pub fn new(at_once: bool, places: Places) -> Self {
        Autopilot { seen: None, settled: None, at_once, alive: false, missed: 0, was: None, touched: false, places, net: None }
    }

    /// Какая стратегия в какой сети: это надо сохранить, чтобы помнить и после перезапуска.
    pub fn places(&self) -> &Places {
        &self.places
    }

    /// Запрет меняла сама программа. Если после этого он не работает — не «остановился сам».
    pub fn changed(&mut self) {
        (self.alive, self.missed, self.touched) = (false, 0, true);
    }

    pub fn look(&mut self, s: Sight) -> Option<Event> {
        let vpn = s.vpn && !s.work;
        let steady = self.seen.replace(vpn) == Some(vpn);
        // сперва стратегия: VPN, может, тоже переключился, но запускать надо уже с ней
        let ours = if s.busy { None } else { self.learn(s).or_else(|| self.place(s)).or_else(|| self.follow(s, vpn, steady)) };
        if s.busy || ours.is_some() {
            self.changed(); // VPN досмотрим, когда закончат
            return ours;
        }
        self.guard(s)
    }

    /// Подстроились под VPN, а пользователь запустил запрет или остановил его кнопкой.
    fn learn(&mut self, s: Sight) -> Option<Event> {
        let was = std::mem::replace(&mut self.was, s.running);
        let by_hand = std::mem::take(&mut self.touched) && was.is_some() && was != s.running;
        let on = s.running?;
        (by_hand && s.vpn && self.settled == Some(!s.work) && on != s.work).then_some(Event::Work(on))
    }

    fn place(&mut self, s: Sight) -> Option<Event> {
        let id = s.net.map(|n| n.id.clone());
        let steady = std::mem::replace(&mut self.net, id.clone()) == id;
        let (net, strategy) = (s.net.filter(|_| steady)?, s.strategy?);
        if !s.by_network {
            self.places.pass(net);
            return None;
        }
        self.places.look(net, strategy).map(Event::Strategy)
    }

    fn follow(&mut self, s: Sight, vpn: bool, steady: bool) -> Option<Event> {
        if !s.follow {
            (self.settled, self.at_once) = (None, true); // включат — подстроимся сразу
            return None;
        }
        if !steady || self.settled == Some(vpn) {
            return None;
        }
        let first = self.settled.replace(vpn).is_none();
        if first && !self.at_once {
            return None;
        }
        match (vpn, s.running?) {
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

    const CALM: Sight = Sight { vpn: false, work: false, running: Some(true), busy: false, follow: true, net: None, strategy: None, by_network: false };

    const NO: Option<Event> = None;

    fn new(at_once: bool) -> Autopilot {
        Autopilot::new(at_once, Places::default())
    }

    /// Прогнать взгляды и собрать события.
    fn watch(a: &mut Autopilot, sights: &[Sight]) -> Vec<Option<Event>> {
        sights.iter().map(|s| a.look(*s)).collect()
    }

    #[test]
    fn zapret_follows_vpn() {
        let mut a = new(false);
        let (vpn, off) = (Sight { vpn: true, ..CALM }, Sight { running: Some(false), ..CALM });
        assert_eq!(watch(&mut a, &[CALM, CALM, CALM]), [NO; 3]);
        assert_eq!(watch(&mut a, &[vpn, vpn]), [None, Some(Event::Stop)]);
        // остановили — дальше тихо, а выключили VPN — запускаем
        let stopped = Sight { running: Some(false), ..vpn };
        assert_eq!(watch(&mut a, &[stopped, stopped]), [NO; 2]);
        assert_eq!(watch(&mut a, &[off, off, CALM]), [None, Some(Event::Start), None]);
    }

    #[test]
    fn reconnecting_vpn_does_not_flip_zapret() {
        let mut a = new(false);
        let vpn = Sight { vpn: true, running: Some(false), ..CALM };
        let blink = Sight { vpn: false, ..vpn };
        assert_eq!(watch(&mut a, &[vpn, vpn, blink, vpn, blink, vpn, vpn]), [NO; 7]);
    }

    #[test]
    fn what_the_user_did_after_the_switch_stays() {
        let mut a = new(false);
        let vpn = Sight { vpn: true, ..CALM };
        watch(&mut a, &[CALM, CALM, vpn, vpn]);
        // запустил запрет рядом с VPN сам — не спорим; без VPN остановил сам — тоже
        assert_eq!(watch(&mut a, &[vpn, vpn, vpn]), [NO; 3]);
        let off = Sight { running: Some(false), ..CALM };
        assert_eq!(watch(&mut a, &[CALM, CALM]), [NO; 2]);
        let busy = Sight { busy: true, ..off };
        assert_eq!(watch(&mut a, &[busy, off, off, off]), [NO; 4]);
    }

    #[test]
    fn work_vpn_does_not_stop_zapret() {
        let mut a = new(false);
        let (vpn, stopped) = (Sight { vpn: true, ..CALM }, Sight { vpn: true, running: Some(false), ..CALM });
        assert_eq!(watch(&mut a, &[CALM, CALM, vpn, vpn, stopped]), [None, None, None, Some(Event::Stop), None]);
        // закрытые сайты через этот VPN не открылись, и запрет запустили кнопкой
        a.changed();
        assert_eq!(watch(&mut a, &[vpn, vpn]), [Some(Event::Work(true)), None]);
        let work = Sight { work: true, ..vpn };
        assert_eq!(watch(&mut a, &[work, work, CALM, CALM, work, work, work]), [NO; 7], "запомнили: он приходит и уходит, а запрет работает");
        // включили обычный VPN, потом опять рабочий
        assert_eq!(watch(&mut a, &[vpn, vpn, stopped]), [None, Some(Event::Stop), None]);
        let idle = Sight { work: true, ..stopped };
        assert_eq!(watch(&mut a, &[idle, idle, work]), [None, Some(Event::Start), None]);
        // остановили кнопкой при рабочем: значит, запрет при нём не нужен
        a.changed();
        assert_eq!(watch(&mut a, &[idle, stopped, stopped]), [Some(Event::Work(false)), None, None]);
        assert_eq!(watch(&mut a, &[Sight { running: Some(false), ..CALM }; 2]), [None, Some(Event::Start)]);
        assert_eq!(watch(&mut a, &[vpn, vpn]), [None, Some(Event::Stop)]);
    }

    #[test]
    fn only_the_users_own_start_makes_a_vpn_a_work_one() {
        let (vpn, stopped) = (Sight { vpn: true, ..CALM }, Sight { vpn: true, running: Some(false), ..CALM });
        // служба с автозапуском поднялась позже нас
        assert_eq!(watch(&mut new(true), &[stopped, stopped, vpn, vpn]), [NO; 4]);
        // подбор при включённом VPN останавливает запрет и запускает его снова
        let mut a = new(false);
        assert_eq!(watch(&mut a, &[vpn, vpn, Sight { busy: true, ..stopped }, vpn, vpn]), [NO; 5]);
        // вслед за VPN не просили
        let mut a = new(false);
        let (on, off) = (Sight { follow: false, ..vpn }, Sight { follow: false, ..stopped });
        watch(&mut a, &[off, off]);
        a.changed();
        assert_eq!(watch(&mut a, &[on, on]), [NO; 2]);
    }

    #[test]
    fn first_look_acts_only_when_asked() {
        let (vpn, off) = (Sight { vpn: true, ..CALM }, Sight { running: Some(false), ..CALM });
        // открыли программу сами: запрет такой, каким его оставили
        assert_eq!(watch(&mut new(false), &[off, off, off]), [NO; 3]);
        // запустила Windows при входе
        assert_eq!(watch(&mut new(true), &[off, off]), [None, Some(Event::Start)]);
        // переключатель включили при работающем VPN
        let mut a = new(false);
        let idle = Sight { follow: false, ..vpn };
        assert_eq!(watch(&mut a, &[idle, idle, vpn]), [None, None, Some(Event::Stop)]);
    }

    #[test]
    fn switch_during_a_job_waits_for_its_end() {
        let mut a = new(false);
        let job = Sight { busy: true, running: Some(false), ..CALM };
        let vpn = Sight { vpn: true, ..CALM };
        assert_eq!(watch(&mut a, &[CALM, CALM, job, Sight { vpn: true, ..job }, Sight { vpn: true, ..job }]), [NO; 5]);
        assert_eq!(a.look(vpn), Some(Event::Stop)); // подбор вернул службу, а VPN уже работает
    }

    #[test]
    fn says_when_zapret_dies_by_itself() {
        let mut a = new(false);
        let (on, off) = (Sight { follow: false, ..CALM }, Sight { follow: false, running: Some(false), ..CALM });
        assert_eq!(watch(&mut a, &[on, off, on]), [NO; 3]); // перезапустили из service.bat
        assert_eq!(watch(&mut a, &[off, off, off, off]), [None, Some(Event::Died), None, None]); // один раз
        // остановили кнопкой, удалили службу — не «сам»
        assert_eq!(watch(&mut a, &[on, Sight { busy: true, ..off }, off, off, off]), [NO; 5]);
        // остановили так быстро, что и не увидели
        a.look(on);
        a.changed();
        assert_eq!(watch(&mut a, &[off, off, off]), [NO; 3]);
        let gone = Sight { running: None, ..off };
        assert_eq!(watch(&mut a, &[on, gone, gone, gone]), [NO; 4]);
    }

    #[test]
    fn strategy_changes_with_the_network_before_zapret_starts() {
        let (home, work) = (Network { id: "1".into(), name: "Дом".into() }, Network { id: "2".into(), name: "Работа".into() });
        let at = |net, strategy, vpn, running| Sight { net: Some(net), strategy: Some(strategy), vpn, running: Some(running), by_network: true, ..CALM };
        let mut a = new(false);
        assert_eq!(watch(&mut a, &[at(&home, "ALT4", false, true), at(&home, "ALT4", false, true)]), [NO; 2]);
        // на работе включён VPN, запрет выключился, а стратегию выбрали другую
        let arrived = at(&work, "ALT4", true, true);
        assert_eq!(watch(&mut a, &[arrived, arrived]), [None, Some(Event::Stop)]);
        let there = at(&work, "ALT11", true, false);
        assert_eq!(watch(&mut a, &[there, there]), [NO; 2]);
        // дома VPN выключен: сперва прежняя стратегия, потом запуск. Сеть мелькнула один раз — ещё не переехали
        let back = at(&home, "ALT11", false, false);
        assert_eq!(watch(&mut a, &[back, there, back]), [NO; 3]);
        assert_eq!(a.look(back), Some(Event::Strategy("ALT4".into())));
        let ready = at(&home, "ALT4", false, false);
        assert_eq!(watch(&mut a, &[Sight { busy: true, ..ready }, ready, ready]), [None, Some(Event::Start), None]);
        // программу закрыли и открыли уже на работе
        let mut again = Autopilot::new(false, a.places().clone());
        let work = at(&work, "ALT4", false, true);
        assert_eq!(watch(&mut again, &[work, work]), [None, Some(Event::Strategy("ALT11".into()))]);
        assert_eq!(watch(&mut Autopilot::new(true, a.places().clone()), &[Sight { by_network: false, ..work }; 3]), [NO; 3], "не просили");
    }

    #[test]
    fn without_a_service_there_is_nothing_to_switch() {
        let mut a = new(true);
        let none = Sight { running: None, ..CALM };
        let vpn = Sight { vpn: true, ..none };
        assert_eq!(watch(&mut a, &[none, none, vpn, vpn, none, none]), [NO; 6]);
    }
}

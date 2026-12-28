//! Какие VPN включают на этом компьютере и который из них рабочий.
//!
//! VPN для выхода в сеть открывает всё сам: запрет при нём мешает, а стратегии не отличить одну от другой. Рабочий
//! пускает к серверам компании, закрытых сайтов не открывает, и запрет при нём нужен как обычно. По виду их не
//! различить, решает пользователь. Помним только те, что забирают весь трафик: остальные запрету не мешают.

use std::net::Ipv4Addr;

use serde::{Deserialize, Serialize};

use super::{gamelink, settings, winutil};

/// VPN, каким его видит Windows: сетевая карта, которую завёл клиент.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Vpn {
    /// номер карты: с ним VPN узнаётся и после переподключения
    pub id: String,
    /// как зовут карту и её драйвер
    pub alias: String,
    pub driver: String,
}

impl Vpn {
    pub fn of(card: u32) -> Option<Vpn> {
        winutil::card_name(card).map(|c| Vpn { id: format!("{:032x}", c.id), alias: c.alias, driver: c.driver })
    }

    /// Имя, по которому его узнает человек: без номера, который клиент дописал к имени карты. Безымянную карту Windows
    /// зовёт «Ethernet 3», и тогда понятнее драйвер.
    pub fn name(&self) -> &str {
        let nameless = ["Ethernet", "Подключение по локальной сети", "Local Area Connection"].iter().any(|n| self.alias.starts_with(n));
        let alias = self.alias.strip_suffix(&self.id).map_or(self.alias.as_str(), |a| a.trim_end_matches(['-', '_', ' ']));
        if (nameless || alias.is_empty()) && !self.driver.is_empty() { &self.driver } else { alias }
    }

    /// Тот же ли это VPN. Клиент мог завести карту заново: номер у неё другой, а имя прежнее.
    fn same(&self, other: &Vpn) -> bool {
        self.id == other.id || (&self.alias, &self.driver) == (&other.alias, &other.driver)
    }
}

/// VPN и для чего он.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Known {
    #[serde(flatten)]
    pub vpn: Vpn,
    #[serde(default)]
    pub work: bool,
}

/// Все, что включали. Последний — первый.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Vpns(Vec<Known>);

const KEEP: usize = 12;

impl Vpns {
    pub fn all(&self) -> &[Known] {
        &self.0
    }

    pub fn is_work(&self, vpn: &Vpn) -> bool {
        self.0.iter().any(|k| k.work && k.vpn.same(vpn))
    }

    /// Включён этот VPN. Незнакомый — для выхода в сеть, пока пользователь не скажет иначе. true — это новость.
    pub fn saw(&mut self, vpn: &Vpn) -> bool {
        if self.0.first().is_some_and(|k| k.vpn == *vpn) {
            return false;
        }
        self.put(vpn, self.is_work(vpn));
        true
    }

    pub fn mark(&mut self, vpn: &Vpn, work: bool) {
        match self.0.iter_mut().find(|k| k.vpn.same(vpn)) {
            Some(k) => k.work = work,
            None => self.put(vpn, work),
        }
    }

    fn put(&mut self, vpn: &Vpn, work: bool) {
        self.0.retain(|k| !k.vpn.same(vpn));
        self.0.insert(0, Known { vpn: vpn.clone(), work });
        if self.0.len() > KEEP {
            // забываем давний, а то, что отметили руками, бережём
            let out = self.0.iter().rposition(|k| !k.work).unwrap_or(KEEP);
            self.0.remove(out);
        }
    }
}

/// Отмечен ли рабочим VPN, чья это карта.
pub fn is_work(card: Option<u32>) -> bool {
    card.and_then(Vpn::of).is_some_and(|v| settings::load().vpns.is_work(&v))
}

/// Идёт ли к этому адресу всё через VPN, который сам открывает закрытое.
pub fn opens(ip: Ipv4Addr) -> bool {
    gamelink::through_vpn(ip) && !is_work(winutil::card_for(ip))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vpn(id: &str, alias: &str, driver: &str) -> Vpn {
        Vpn { id: id.into(), alias: alias.into(), driver: driver.into() }
    }

    #[test]
    fn mark_stays_with_the_vpn() {
        let (home, work) = (vpn("1", "happ-tun", "SocksTunnel Tunnel"), vpn("2", "Ethernet 5", "PANGP Virtual Ethernet Adapter"));
        let mut all = Vpns::default();
        assert!(all.saw(&home) && !all.saw(&home), "новость — только в первый раз");
        assert!(all.saw(&work) && !all.is_work(&work), "незнакомый — для выхода в сеть");
        all.mark(&work, true);
        // приходят и уходят по очереди, отметка на месте
        assert!(all.saw(&home) && all.saw(&work));
        assert_eq!((all.is_work(&home), all.is_work(&work), all.all().len()), (false, true, 2));
        // клиент завёл карту заново: имя прежнее, номер другой
        let again = Vpn { id: "3".into(), ..work.clone() };
        assert!(all.saw(&again) && all.is_work(&again));
        assert_eq!(all.all().len(), 2);
        // то же имя карты у другого клиента — уже не он
        assert!(!all.is_work(&Vpn { id: "4".into(), driver: "TAP-Windows Adapter V9".into(), ..work.clone() }));
        all.mark(&again, false);
        assert!(!all.is_work(&again));
    }

    #[test]
    fn marked_vpn_outlives_the_rest() {
        let mut all = Vpns::default();
        let work = vpn("w", "work", "WireGuard Tunnel");
        all.mark(&work, true);
        for i in 0..3 * KEEP {
            all.saw(&vpn(&i.to_string(), &format!("tun{i}"), "Wintun"));
        }
        assert_eq!((all.all().len(), all.is_work(&work)), (KEEP, true));
    }

    #[test]
    fn vpn_is_called_the_way_people_know_it() {
        let id = "6611ce8e60f04c2382796fa6f236d265";
        for (alias, driver, want) in [
            (format!("happ-default-tun-{id}"), "SocksTunnel Tunnel", "happ-default-tun"),
            ("Работа".into(), "Работа", "Работа"),
            ("Ethernet 5".into(), "PANGP Virtual Ethernet Adapter #2", "PANGP Virtual Ethernet Adapter #2"),
            ("Подключение по локальной сети 2".into(), "TAP-Windows Adapter V9", "TAP-Windows Adapter V9"),
            (id.into(), "Wintun Userspace Tunnel", "Wintun Userspace Tunnel"),
            ("Ethernet 5".into(), "", "Ethernet 5"),
        ] {
            assert_eq!(vpn(id, &alias, driver).name(), want);
        }
    }
}

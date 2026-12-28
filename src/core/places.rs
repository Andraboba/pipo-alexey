//! Своя стратегия для каждой сети. Что провайдер пропускает дома, на работе или с раздачей телефона может не пройти.
//! Какую стратегию выбрали в этой сети, к такой и возвращаемся, когда компьютер снова в ней.

use std::net::Ipv4Addr;

use serde::{Deserialize, Serialize};
use windows::Win32::Networking::NetworkListManager::{INetwork, INetworkConnection, INetworkListManager, NetworkListManager, NLM_ENUM_NETWORK_CONNECTED};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED};

use super::{gamelink, winutil};

/// Сеть, к которой подключён компьютер. Windows различает их по роутеру: проводом к нему подключились или по Wi-Fi, не
/// важно.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Network {
    pub id: String,
    pub name: String,
}

/// Сеть провайдера, даже если всё идёт через VPN. None — компьютер ни к чему не подключён или Windows не знает эту сеть.
pub fn network() -> Option<Network> {
    let card = winutil::card_id(gamelink::own_card(Ipv4Addr::new(8, 8, 8, 8))?.index)?;
    unsafe {
        let ours = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let found = network_of(card);
        if ours {
            CoUninitialize();
        }
        found.ok().flatten()
    }
}

unsafe fn network_of(card: u128) -> windows::core::Result<Option<Network>> {
    unsafe {
        let windows: INetworkListManager = CoCreateInstance(&NetworkListManager, None, CLSCTX_ALL)?;
        let networks = windows.GetNetworks(NLM_ENUM_NETWORK_CONNECTED)?;
        let mut net: [Option<INetwork>; 1] = [None];
        while let Some(n) = networks.Next(&mut net, None).ok().and_then(|()| net[0].take()) {
            let cards = n.GetNetworkConnections()?;
            let mut one: [Option<INetworkConnection>; 1] = [None];
            while let Some(c) = cards.Next(&mut one, None).ok().and_then(|()| one[0].take()) {
                if c.GetAdapterId()?.to_u128() == card {
                    return Ok(Some(Network { id: format!("{:?}", n.GetNetworkId()?), name: n.GetName()?.to_string() }));
                }
            }
        }
        Ok(None)
    }
}

/// Сеть и стратегия, которую в ней выбрали.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    pub id: String,
    pub name: String,
    pub strategy: String,
}

/// Память о сетях.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Places {
    /// сеть, под которую уже подстроились
    #[serde(default)]
    last: Option<String>,
    /// последняя — первая
    #[serde(default)]
    pub known: Vec<Place>,
}

/// Гостиницы и кафе помнить всю жизнь незачем.
const KEEP: usize = 20;

impl Places {
    /// Компьютер в сети net, у запрета стратегия strategy. В новой для нас сети и в той же, что была, запоминаем её: так
    /// выбор пользователя остаётся за ним. Вернулись в знакомую — вот стратегия, которую в ней выбрали.
    pub fn look(&mut self, net: &Network, strategy: &str) -> Option<String> {
        let moved = self.last.replace(net.id.clone()).is_none_or(|was| was != net.id);
        let known = self.known.iter().position(|p| p.id == net.id).map(|i| self.known.remove(i));
        let wanted = known.filter(|_| moved).map(|p| p.strategy).filter(|s| s != strategy);
        let strategy = wanted.clone().unwrap_or_else(|| strategy.into());
        self.known.insert(0, Place { id: net.id.clone(), name: net.name.clone(), strategy });
        self.known.truncate(KEEP);
        wanted
    }

    /// Стратегии по сетям не просили: только помним, где мы, чтобы потом не принять это за переезд.
    pub fn pass(&mut self, net: &Network) {
        self.last = Some(net.id.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn net(id: &str) -> Network {
        Network { id: id.into(), name: format!("Сеть {id}") }
    }

    fn known(p: &Places) -> Vec<(&str, &str)> {
        p.known.iter().map(|p| (p.id.as_str(), p.strategy.as_str())).collect()
    }

    #[test]
    fn strategy_returns_with_the_network() {
        let (home, work) = (net("дом"), net("работа"));
        let mut p = Places::default();
        assert_eq!(p.look(&home, "ALT4"), None);
        assert_eq!(p.look(&work, "ALT4"), None, "сеть новая: пока та же стратегия");
        assert_eq!(p.look(&work, "ALT11"), None, "на работе выбрали другую");
        assert_eq!(p.look(&home, "ALT11").as_deref(), Some("ALT4"));
        assert_eq!(p.look(&home, "ALT4"), None, "переключили");
        assert_eq!(p.look(&work, "ALT4").as_deref(), Some("ALT11"));
        assert_eq!(known(&p), [("работа", "ALT11"), ("дом", "ALT4")]);
    }

    #[test]
    fn choice_made_here_wins() {
        let (home, work) = (net("дом"), net("работа"));
        let mut p = Places::default();
        p.look(&home, "ALT4");
        p.look(&work, "ALT11");
        // переезд прошёл, пока функция была выключена, а включили её уже здесь
        p.pass(&home);
        assert_eq!(p.look(&home, "FAKE"), None);
        assert_eq!(known(&p)[0], ("дом", "FAKE"));
        // переключить не вышло — не спорим
        assert_eq!(p.look(&work, "FAKE").as_deref(), Some("ALT11"));
        assert_eq!(p.look(&work, "FAKE"), None);
        assert_eq!(known(&p)[0], ("работа", "FAKE"));
    }

    #[test]
    fn remembers_only_the_latest_networks() {
        let mut p = Places::default();
        for i in 0..50 {
            p.look(&net(&i.to_string()), "ALT");
        }
        assert_eq!((p.known.len(), p.known[0].id.as_str(), p.known[19].id.as_str()), (KEEP, "49", "30"));
        let back: Places = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(back, p);
    }

    /// К какой сети подключён этот компьютер: cargo test -- --ignored --nocapture live_network
    #[test]
    #[ignore]
    fn live_network() {
        for _ in 0..3 {
            let start = std::time::Instant::now();
            println!("{:?} за {:?}", network(), start.elapsed());
        }
        assert!(network().is_some());
    }
}

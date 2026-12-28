//! Шифрованный DNS Windows: включить на своих сетевых картах и вернуть как было.
//!
//! Обычные запросы DNS провайдер читает и может ответить на них сам: вместо адреса сайта приходит заглушка, и запрет
//! тут бессилен. Windows 11 умеет спрашивать по HTTPS. Серверы берём только те, что ответили сейчас из этой сети.
//! Включили — проверяем, что имена находятся; не находятся — сразу возвращаем прежнее, иначе человек остался бы без
//! интернета.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::{dnscheck, settings, winutil, Res};
use crate::bail;

/// Кого спрашивать об адресах сайтов.
struct Operator {
    name: &'static str,
    v4: [&'static str; 2],
    v6: [&'static str; 2],
    url: &'static str,
}

/// Те, кто не подменяет ответы сам. Российские обязаны выполнять блокировки, поэтому их тут нет. Quad9 говорит только
/// по HTTP/2, и проверить его отсюда нечем.
const OPERATORS: [Operator; 4] = [
    Operator {
        name: "Cloudflare",
        v4: ["1.1.1.1", "1.0.0.1"],
        v6: ["2606:4700:4700::1111", "2606:4700:4700::1001"],
        url: "https://cloudflare-dns.com/dns-query",
    },
    Operator {
        name: "Google",
        v4: ["8.8.8.8", "8.8.4.4"],
        v6: ["2001:4860:4860::8888", "2001:4860:4860::8844"],
        url: "https://dns.google/dns-query",
    },
    Operator {
        name: "AdGuard",
        v4: ["94.140.14.140", "94.140.14.141"],
        v6: ["2a10:50c0::1:ff", "2a10:50c0::2:ff"],
        url: "https://unfiltered.adguard-dns.com/dns-query",
    },
    Operator {
        name: "DNS.SB",
        v4: ["185.222.222.222", "45.11.45.11"],
        v6: ["2a09::", "2a11::"],
        url: "https://doh.dns.sb/dns-query",
    },
];

/// Сервер имён, вписанный в карту.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Server {
    ip: String,
    /// как спрашивать по HTTPS; None — открытым текстом
    doh: Option<Doh>,
}

/// То, что хранит Windows: адрес для HTTPS (None — из её собственного списка) и флаги DNS_DOH_SERVER_SETTINGS_*.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Doh {
    url: Option<String>,
    flags: u64,
}

/// Вписанные в карту серверы. Пусто — адреса даёт роутер или провайдер.
type Servers = Vec<Server>;

/// Сетевая карта.
#[derive(Debug, Clone, PartialEq, Default)]
struct Card {
    /// {GUID}
    id: String,
    name: String,
    /// через неё компьютер выходит или может выйти в интернет; остальные нарисованы программами
    own: bool,
    up: bool,
    /// у кого сейчас спрашивает
    asks: Vec<String>,
}

impl Card {
    /// Роутер раздаёт и серверы IPv6: не заменить их — Windows спрашивала бы и там.
    fn v6(&self) -> bool {
        self.asks.iter().any(|ip| ip.contains(':'))
    }
}

/// Что было на карте до нас.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Before {
    id: String,
    name: String,
    v4: Servers,
    v6: Servers,
}

/// Windows и сеть. Тесты подставляют свои.
trait World: Sync {
    /// Все карты, которые сейчас есть.
    fn cards(&self) -> Vec<Card>;
    fn get(&self, card: &str, v6: bool) -> Res<Servers>;
    fn set(&self, card: &str, v6: bool, servers: &Servers) -> Res<()>;
    /// Отвечает ли отсюда по HTTPS: за сколько мс.
    fn answers(&self, o: &Operator) -> Option<u64>;
    /// Находит ли Windows адреса сайтов.
    fn resolves(&self) -> bool;
}

/// Что сейчас с DNS.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct State {
    /// Windows умеет: 11 и новее
    pub can: bool,
    /// у кого спрашивает по HTTPS; пусто — запросы идут открытым текстом
    pub secure: Vec<String>,
    /// у кого спрашивает открытым текстом
    pub plain: Vec<String>,
    /// включила программа: есть что вернуть
    pub ours: bool,
    /// карты, которым прежние настройки не вернуть, пока их не подключат
    pub away: Vec<String>,
}

pub fn state() -> State {
    State { can: can(), ..state_of(&System, &before_file()) }
}

/// Включить: → у кого теперь спрашивает Windows. Не заработало — всё остаётся как было.
pub fn enable() -> Res<Vec<&'static str>> {
    if !can() {
        bail!("Windows 10 не умеет шифровать запросы DNS. Включите «Безопасный DNS» в настройках браузера");
    }
    turn_on(&System, &before_file())
}

/// Вернуть всё, как было до enable.
pub fn restore() -> Res<()> {
    turn_back(&System, &before_file())
}

fn before_file() -> PathBuf {
    settings::data_dir().join("dns-before.json")
}

fn can() -> bool {
    const KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let build = winutil::reg_get_string(true, KEY, "CurrentBuild").and_then(|b| b.parse::<u32>().ok());
    build.is_some_and(|b| b >= 22000)
}

fn state_of(w: &dyn World, file: &Path) -> State {
    let cards = w.cards();
    let (here, away) = split_by(&cards, load(file).unwrap_or_default());
    let mut s = State { ours: !here.is_empty(), away: away.into_iter().map(|b| b.name).collect(), ..State::default() };
    for c in cards.iter().filter(|c| c.own && c.up) {
        let mut own = w.get(&c.id, false).unwrap_or_default();
        if c.v6() {
            own.extend(w.get(&c.id, true).unwrap_or_default());
        }
        for ip in &c.asks {
            let secure = own.iter().any(|s| s.ip == *ip && s.doh.is_some());
            let (list, name) = if secure { (&mut s.secure, title(ip)) } else { (&mut s.plain, ip.clone()) };
            if !list.contains(&name) {
                list.push(name);
            }
        }
    }
    s
}

/// Чей это адрес: «Cloudflare», а не «1.1.1.1».
fn title(ip: &str) -> String {
    let own = |o: &&Operator| o.v4.contains(&ip) || o.v6.contains(&ip);
    OPERATORS.iter().find(own).map_or(ip, |o| o.name).into()
}

fn turn_on(w: &dyn World, file: &Path) -> Res<Vec<&'static str>> {
    let found = working(w);
    if found.is_empty() {
        bail!("ни один сервер шифрованного DNS не ответил: похоже, провайдер закрыл и их");
    }
    let cards: Vec<Card> = w.cards().into_iter().filter(|c| c.own).collect();
    if !cards.iter().any(|c| c.up) {
        bail!("не нашёл сетевую карту, через которую идёт интернет");
    }
    // включают второй раз — прежним остаётся то, что было до первого
    let mut before = load(file).unwrap_or_default();
    for c in &cards {
        if !before.iter().any(|b| b.id == c.id) {
            before.push(Before { id: c.id.clone(), name: c.name.clone(), v4: w.get(&c.id, false)?, v6: w.get(&c.id, true)? });
        }
    }
    settings::write_text_atomic(file, &serde_json::to_string_pretty(&before)?)?;
    let done = write_all(w, &cards, &found);
    if let Err(e) = done.and_then(|_| if w.resolves() { Ok(()) } else { bail!("с ним Windows не нашла ни одного сайта") }) {
        match turn_back(w, file) {
            Ok(()) => bail!("шифрованный DNS не заработал: {e}. Вернул как было"),
            Err(back) => bail!("шифрованный DNS не заработал: {e}. Вернуть прежний тоже не вышло: {back}"),
        }
    }
    Ok(found.iter().map(|o| o.name).collect())
}

fn write_all(w: &dyn World, cards: &[Card], found: &[&Operator]) -> Res<()> {
    for c in cards {
        let v6 = c.v6().then_some(true);
        for v6 in std::iter::once(false).chain(v6) {
            match w.set(&c.id, v6, &servers(found, v6)) {
                Err(e) if c.up => bail!("{}: {e}", c.name),
                _ => {} // выключенная карта подождёт: включат — предложим ещё раз
            }
        }
    }
    Ok(())
}

/// Два самых быстрых из тех, кто ответил: замолчит один — останется другой.
fn working(w: &dyn World) -> Vec<&'static Operator> {
    let mut found: Vec<(u64, &Operator)> = std::thread::scope(|s| {
        let asked: Vec<_> = OPERATORS.iter().map(|o| s.spawn(move || Some((w.answers(o)?, o)))).collect();
        asked.into_iter().filter_map(|t| t.join().ok().flatten()).collect()
    });
    found.sort_by_key(|(ms, _)| *ms);
    found.into_iter().map(|(_, o)| o).take(2).collect()
}

/// Что вписать в карту: по адресу от каждого, а если ответил один — оба его адреса.
fn servers(found: &[&Operator], v6: bool) -> Servers {
    const ENABLE: u64 = 2; // DNS_DOH_SERVER_SETTINGS_ENABLE: только по HTTPS, открытым текстом не переспрашивать
    let of = |o: &Operator| if v6 { o.v6 } else { o.v4 };
    let one = |o: &Operator, ip: &str| Server { ip: ip.into(), doh: Some(Doh { url: Some(o.url.into()), flags: ENABLE }) };
    match found {
        [o] => of(o).iter().map(|ip| one(o, ip)).collect(),
        many => many.iter().map(|o| one(o, of(o)[0])).collect(),
    }
}

fn load(file: &Path) -> Option<Vec<Before>> {
    serde_json::from_str(&settings::read_text(file).ok()?).ok()
}

/// Прежние настройки карт, которые сейчас есть, и тех, которых нет: док-станцию отключили, адаптер вынули.
fn split_by(cards: &[Card], before: Vec<Before>) -> (Vec<Before>, Vec<Before>) {
    before.into_iter().partition(|b| cards.iter().any(|c| c.id == b.id))
}

/// Кого сейчас нет, те настройки остаются в файле: подключат — можно будет вернуть и их.
fn turn_back(w: &dyn World, file: &Path) -> Res<()> {
    let Some(before) = load(file) else { bail!("прежние настройки DNS не сохранились. Верните их в «Параметрах» Windows") };
    let (here, away) = split_by(&w.cards(), before);
    for b in &here {
        for (v6, servers) in [(false, &b.v4), (true, &b.v6)] {
            if w.get(&b.id, v6)? == *servers {
                continue;
            }
            w.set(&b.id, v6, servers)?;
            if w.get(&b.id, v6)? != *servers {
                bail!("{}: Windows не приняла прежние настройки. Верните их в «Параметрах» Windows", b.name);
            }
        }
    }
    if away.is_empty() {
        Ok(std::fs::remove_file(file)?)
    } else {
        settings::write_text_atomic(file, &serde_json::to_string_pretty(&away)?)
    }
}

/// Настоящие Windows и сеть.
struct System;

impl World for System {
    fn cards(&self) -> Vec<Card> {
        win::cards()
    }
    fn get(&self, card: &str, v6: bool) -> Res<Servers> {
        win::get(card, v6)
    }
    fn set(&self, card: &str, v6: bool, servers: &Servers) -> Res<()> {
        win::set(card, v6, servers)
    }
    fn answers(&self, o: &Operator) -> Option<u64> {
        dnscheck::doh_at(o.v4[0], o.url, dnscheck::CONTROL_DOMAINS[0])
    }
    fn resolves(&self) -> bool {
        // Windows помнит старые ответы — пусть спросит заново
        let _ = winutil::run(&["ipconfig", "/flushdns"], Duration::from_secs(10));
        (0..3).any(|i| {
            std::thread::sleep(Duration::from_millis(500 * i));
            dnscheck::CONTROL_DOMAINS.iter().any(|d| !dnscheck::system(d).ips.is_empty())
        })
    }
}

/// Настройки DNS карт — вызовами Windows. Писать их может только администратор.
mod win {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    use windows_sys::core::GUID;
    use windows_sys::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_SUCCESS};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        DnsServerDohProperty, FreeInterfaceDnsSettings, GetAdaptersAddresses, GetIfEntry2, GetInterfaceDnsSettings, SetInterfaceDnsSettings,
        DNS_DOH_SERVER_SETTINGS, DNS_INTERFACE_SETTINGS3, DNS_INTERFACE_SETTINGS_VERSION3, DNS_SERVER_PROPERTY, DNS_SERVER_PROPERTY_TYPES,
        DNS_SERVER_PROPERTY_VERSION1, DNS_SETTING_DOH, DNS_SETTING_IPV6, DNS_SETTING_NAMESERVER, GAA_FLAG_SKIP_ANYCAST,
        GAA_FLAG_SKIP_MULTICAST, GAA_FLAG_SKIP_UNICAST, IP_ADAPTER_ADDRESSES_LH, IP_ADAPTER_DNS_SERVER_ADDRESS_XP, MIB_IF_ROW2,
    };
    use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR_IN, SOCKADDR_IN6, SOCKET_ADDRESS};

    use super::{Card, Doh, Server, Servers};
    use crate::bail;
    use crate::core::{winutil, Error, Res};

    /// Проводная, Wi-Fi и мобильная связь.
    const KINDS: [u32; 4] = [6, 71, 243, 244];

    /// Свои — железные и та, через которую интернет идёт сейчас: у Hyper-V и PPPoE она нарисована программой.
    pub fn cards() -> Vec<Card> {
        const FLAGS: u32 = GAA_FLAG_SKIP_UNICAST | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST;
        let used = winutil::card_for(Ipv4Addr::new(8, 8, 8, 8));
        let mut size = 32 * 1024;
        let mut buf: Vec<u64> = Vec::new();
        loop {
            buf.resize((size as usize).div_ceil(8), 0);
            match unsafe { GetAdaptersAddresses(AF_UNSPEC as u32, FLAGS, std::ptr::null(), buf.as_mut_ptr().cast(), &mut size) } {
                ERROR_SUCCESS => break,
                ERROR_BUFFER_OVERFLOW => {}
                _ => return Vec::new(),
            }
        }
        let mut out = Vec::new();
        let mut next: *const IP_ADAPTER_ADDRESSES_LH = buf.as_ptr().cast();
        while let Some(a) = unsafe { next.as_ref() } {
            next = a.Next;
            let index = unsafe { a.Anonymous1.Anonymous.IfIndex };
            let own = Some(index) == used || KINDS.contains(&a.IfType) && real(index);
            let id = unsafe { std::ffi::CStr::from_ptr(a.AdapterName.cast()) }.to_string_lossy().into_owned();
            out.push(Card { id, name: text(a.FriendlyName), own, up: a.OperStatus == IfOperStatusUp, asks: asks(a.FirstDnsServerAddress) });
        }
        out
    }

    /// Железная карта, а не нарисованная программой, и ей есть к чему подключаться: у Wi-Fi Direct сети нет.
    fn real(index: u32) -> bool {
        const HARDWARE: u8 = 1 << 0;
        const CONNECTOR: u8 = 1 << 2;
        let mut row = MIB_IF_ROW2 { InterfaceIndex: index, ..Default::default() };
        let known = unsafe { GetIfEntry2(&mut row) } == ERROR_SUCCESS;
        known && row.InterfaceAndOperStatusFlags._bitfield & (HARDWARE | CONNECTOR) == HARDWARE | CONNECTOR
    }

    fn asks(mut next: *const IP_ADAPTER_DNS_SERVER_ADDRESS_XP) -> Vec<String> {
        let mut out = Vec::new();
        while let Some(a) = unsafe { next.as_ref() } {
            next = a.Next;
            out.extend(ip(&a.Address).filter(|ip| !stub(ip)).map(|ip| ip.to_string()));
        }
        out
    }

    /// fec0:0:0:ffff::1…3 Windows показывает у карты, которой DNS никто не дал.
    fn stub(ip: &IpAddr) -> bool {
        matches!(ip, IpAddr::V6(a) if a.segments()[0] & 0xffc0 == 0xfec0)
    }

    fn ip(a: &SOCKET_ADDRESS) -> Option<IpAddr> {
        unsafe {
            match a.lpSockaddr.as_ref()?.sa_family {
                AF_INET => Some(Ipv4Addr::from((*a.lpSockaddr.cast::<SOCKADDR_IN>()).sin_addr.S_un.S_addr.to_ne_bytes()).into()),
                AF_INET6 => Some(Ipv6Addr::from((*a.lpSockaddr.cast::<SOCKADDR_IN6>()).sin6_addr.u.Byte).into()),
                _ => None,
            }
        }
    }

    fn text(p: *const u16) -> String {
        if p.is_null() {
            return String::new();
        }
        let len = (0..).take_while(|i| unsafe { *p.add(*i) } != 0).count();
        String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p, len) })
    }

    /// «{4D36E972-E325-11CE-BFC1-08002BE10318}»
    fn guid(id: &str) -> Res<GUID> {
        let hex: String = id.chars().filter(char::is_ascii_hexdigit).collect();
        match u128::from_str_radix(&hex, 16) {
            Ok(n) if hex.len() == 32 => Ok(GUID::from_u128(n)),
            _ => bail!("неизвестная сетевая карта {id}"),
        }
    }

    fn flags(v6: bool) -> u64 {
        if v6 { DNS_SETTING_IPV6 as u64 } else { 0 }
    }

    pub fn get(card: &str, v6: bool) -> Res<Servers> {
        let mut s = DNS_INTERFACE_SETTINGS3 { Version: DNS_INTERFACE_SETTINGS_VERSION3, Flags: flags(v6), ..Default::default() };
        let err = unsafe { GetInterfaceDnsSettings(guid(card)?, (&raw mut s).cast()) };
        if err != ERROR_SUCCESS {
            bail!("не прочитать настройки DNS: {}", winutil::win_error(err));
        }
        let mut out: Servers =
            text(s.NameServer).split([',', ' ']).filter(|ip| !ip.is_empty()).map(|ip| Server { ip: ip.into(), doh: None }).collect();
        for i in 0..s.cServerProperties as usize {
            unsafe {
                let p = &*s.ServerProperties.add(i);
                let doh = p.Property.DohSettings.as_ref().filter(|_| p.Type == DnsServerDohProperty);
                if let (Some(d), Some(server)) = (doh, out.get_mut(p.ServerIndex as usize)) {
                    let url = Some(text(d.Template)).filter(|u| !u.is_empty());
                    server.doh = Some(Doh { url, flags: d.Flags });
                }
            }
        }
        unsafe { FreeInterfaceDnsSettings((&raw mut s).cast()) };
        Ok(out)
    }

    /// Пусто — карта снова берёт серверы у роутера: так же их очищает и WireGuard.
    pub fn set(card: &str, v6: bool, servers: &Servers) -> Res<()> {
        let id = guid(card)?;
        let ips: Vec<&str> = servers.iter().map(|s| s.ip.as_str()).collect();
        let mut names = winutil::wide(ips.join(","));
        let mut urls: Vec<Option<Vec<u16>>> = servers.iter().map(|s| Some(winutil::wide(s.doh.as_ref()?.url.as_ref()?))).collect();
        let mut doh: Vec<(u32, DNS_DOH_SERVER_SETTINGS)> = servers
            .iter()
            .zip(&mut urls)
            .enumerate()
            .filter_map(|(i, (s, url))| {
                let template = url.as_mut().map_or(std::ptr::null_mut(), |u| u.as_mut_ptr());
                Some((i as u32, DNS_DOH_SERVER_SETTINGS { Template: template, Flags: s.doh.as_ref()?.flags }))
            })
            .collect();
        let mut props: Vec<DNS_SERVER_PROPERTY> = doh
            .iter_mut()
            .map(|(i, d)| DNS_SERVER_PROPERTY {
                Version: DNS_SERVER_PROPERTY_VERSION1,
                ServerIndex: *i,
                Type: DnsServerDohProperty,
                Property: DNS_SERVER_PROPERTY_TYPES { DohSettings: d },
            })
            .collect();
        let s = DNS_INTERFACE_SETTINGS3 {
            Version: DNS_INTERFACE_SETTINGS_VERSION3,
            Flags: flags(v6) | (DNS_SETTING_NAMESERVER | DNS_SETTING_DOH) as u64,
            NameServer: names.as_mut_ptr(),
            cServerProperties: props.len() as u32,
            ServerProperties: if props.is_empty() { std::ptr::null_mut() } else { props.as_mut_ptr() },
            ..Default::default()
        };
        match unsafe { SetInterfaceDnsSettings(id, (&raw const s).cast()) } {
            ERROR_SUCCESS => Ok(()),
            err => Err(Error(winutil::win_error(err))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::collections::{BTreeMap, HashMap};
    use std::sync::Mutex;

    fn plain(ips: &[&str]) -> Servers {
        ips.iter().map(|ip| Server { ip: ip.to_string(), doh: None }).collect()
    }

    /// Компьютер с картами: что в них вписано, кто отвечает по HTTPS и находятся ли имена с такими настройками.
    struct Fake {
        cards: Vec<Card>,
        written: Mutex<BTreeMap<(String, bool), Servers>>,
        answers: HashMap<&'static str, u64>,
        works: bool,
        /// карта, которая не даёт себя настроить
        locked: Option<&'static str>,
    }

    fn fake(cards: &[(&str, bool, &[&str])]) -> Fake {
        let card = |(id, up, asks): &(&str, bool, &[&str])| Card {
            id: id.to_string(),
            name: id.to_string(),
            own: true,
            up: *up,
            asks: asks.iter().map(|a| a.to_string()).collect(),
        };
        Fake {
            cards: cards.iter().map(card).collect(),
            written: Mutex::default(),
            answers: [("Google", 90), ("Cloudflare", 40), ("DNS.SB", 200)].into(),
            works: true,
            locked: None,
        }
    }

    impl Fake {
        fn on(&self, card: &str, v6: bool) -> Vec<String> {
            self.get(card, v6).unwrap().iter().map(|s| format!("{}{}", s.ip, if s.doh.is_some() { "+https" } else { "" })).collect()
        }
    }

    impl World for Fake {
        fn cards(&self) -> Vec<Card> {
            self.cards.clone()
        }
        fn get(&self, card: &str, v6: bool) -> Res<Servers> {
            Ok(self.written.lock().unwrap().get(&(card.into(), v6)).cloned().unwrap_or_default())
        }
        fn set(&self, card: &str, v6: bool, servers: &Servers) -> Res<()> {
            if self.locked == Some(card) {
                bail!("отказано в доступе");
            }
            self.written.lock().unwrap().insert((card.into(), v6), servers.clone());
            Ok(())
        }
        fn answers(&self, o: &Operator) -> Option<u64> {
            self.answers.get(o.name).copied()
        }
        fn resolves(&self) -> bool {
            self.works
        }
    }

    fn file() -> PathBuf {
        thread_local!(static N: Cell<u32> = const { Cell::new(0) });
        let n = N.replace(N.get() + 1);
        let dir = std::env::temp_dir().join(format!("pipo-dns-{}-{:?}-{n}", std::process::id(), std::thread::current().id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("dns-before.json")
    }

    #[test]
    fn two_fastest_operators_and_back() {
        let (w, f) = (fake(&[("сеть", true, &["192.168.1.1"]), ("wifi", false, &[])]), file());
        assert_eq!(state_of(&w, &f), State { plain: vec!["192.168.1.1".into()], ..State::default() });
        assert_eq!(turn_on(&w, &f).unwrap(), ["Cloudflare", "Google"]);
        assert_eq!(w.on("сеть", false), ["1.1.1.1+https", "8.8.8.8+https"]);
        assert_eq!(w.on("wifi", false), ["1.1.1.1+https", "8.8.8.8+https"], "и там, где сеть включат потом");
        assert!(w.on("сеть", true).is_empty(), "IPv6 роутер не раздаёт — и трогать нечего");
        turn_back(&w, &f).unwrap();
        assert!(w.on("сеть", false).is_empty() && w.on("wifi", false).is_empty());
        assert!(!f.exists());
        assert!(turn_back(&w, &f).unwrap_err().0.contains("не сохранились"));
    }

    #[test]
    fn own_servers_come_back_even_after_turning_on_twice() {
        let (w, f) = (fake(&[("сеть", true, &["9.9.9.9", "fd00::1"])]), file());
        w.set("сеть", false, &plain(&["9.9.9.9"])).unwrap();
        let old = vec![Server { ip: "fd00::1".into(), doh: Some(Doh { url: None, flags: 1 }) }];
        w.set("сеть", true, &old).unwrap();
        turn_on(&w, &f).unwrap();
        assert_eq!(w.on("сеть", true), ["2606:4700:4700::1111+https", "2001:4860:4860::8888+https"]);
        turn_on(&w, &f).unwrap();
        turn_back(&w, &f).unwrap();
        assert_eq!(w.get("сеть", false).unwrap(), plain(&["9.9.9.9"]));
        assert_eq!(w.get("сеть", true).unwrap(), old);
    }

    #[test]
    fn card_that_is_away_waits_for_its_settings() {
        let (mut w, f) = (fake(&[("сеть", true, &["192.168.1.1"]), ("док", true, &["192.168.1.1"])]), file());
        w.set("док", false, &plain(&["9.9.9.9"])).unwrap();
        turn_on(&w, &f).unwrap();
        let dock = w.cards.pop().unwrap(); // ноутбук сняли с док-станции
        assert_eq!((state_of(&w, &f).ours, state_of(&w, &f).away), (true, vec!["док".to_string()]));
        turn_back(&w, &f).unwrap();
        assert!(w.on("сеть", false).is_empty());
        assert_eq!((state_of(&w, &f).ours, state_of(&w, &f).away), (false, vec!["док".to_string()]), "больше возвращать нечего");
        // включили ещё раз без неё и вернули: её прежние настройки целы
        turn_on(&w, &f).unwrap();
        turn_back(&w, &f).unwrap();
        w.cards.push(dock);
        assert_eq!(w.on("док", false), ["1.1.1.1+https", "8.8.8.8+https"]);
        assert!(state_of(&w, &f).ours);
        turn_back(&w, &f).unwrap();
        assert_eq!(w.on("док", false), ["9.9.9.9"]);
        assert!(!f.exists() && !state_of(&w, &f).ours);
    }

    #[test]
    fn cards_drawn_by_programs_are_left_alone() {
        let (mut w, f) = (fake(&[("сеть", true, &["192.168.1.1"]), ("VPN", true, &["10.0.0.1"])]), file());
        w.cards[1].own = false;
        turn_on(&w, &f).unwrap();
        assert!(w.on("VPN", false).is_empty());
        assert_eq!(state_of(&w, &f).plain, ["192.168.1.1"]);
        // интернет шёл через коммутатор Hyper-V, а теперь через VPN: карта та же, вернуть ей настройки надо
        w.cards[0].own = false;
        turn_back(&w, &f).unwrap();
        assert!(w.on("сеть", false).is_empty() && !f.exists());
    }

    #[test]
    fn broken_dns_does_not_stay() {
        let (mut w, f) = (fake(&[("сеть", true, &["192.168.1.1"])]), file());
        w.works = false;
        assert!(turn_on(&w, &f).unwrap_err().0.contains("Вернул как было"));
        assert!(w.on("сеть", false).is_empty() && !f.exists());
        // никто не ответил — ничего и не трогаем
        w.answers.clear();
        assert!(turn_on(&w, &f).unwrap_err().0.contains("провайдер закрыл и их"));
        assert!(!f.exists());
        // настроить не дала выключенная карта — не беда, а рабочая — отказ
        let (mut w, f) = (fake(&[("сеть", true, &[]), ("wifi", false, &[])]), file());
        w.locked = Some("wifi");
        assert_eq!(turn_on(&w, &f).unwrap().len(), 2);
        turn_back(&w, &f).unwrap();
        w.locked = Some("сеть");
        assert!(turn_on(&w, &f).unwrap_err().0.contains("отказано в доступе"));
    }

    #[test]
    fn single_operator_gives_both_addresses() {
        let (mut w, f) = (fake(&[("сеть", true, &["192.168.1.1"])]), file());
        w.answers = [("AdGuard", 50)].into();
        assert_eq!(turn_on(&w, &f).unwrap(), ["AdGuard"]);
        assert_eq!(w.on("сеть", false), ["94.140.14.140+https", "94.140.14.141+https"]);
    }

    #[test]
    fn state_names_who_is_asked() {
        let (mut w, f) = (fake(&[("сеть", true, &["1.1.1.1", "8.8.8.8", "192.168.1.1"]), ("wifi", false, &["10.0.0.1"])]), file());
        turn_on(&w, &f).unwrap();
        w.cards[0].asks.push("8.8.8.8".into());
        let s = state_of(&w, &f);
        assert_eq!((s.secure, s.plain, s.ours), (vec!["Cloudflare".into(), "Google".into()], vec!["192.168.1.1".into()], true));
    }

    /// Настоящие карты этого компьютера: только чтение.
    #[test]
    #[ignore]
    fn live_state() {
        for c in win::cards() {
            println!("{c:?}\n    IPv4 {:?}\n    IPv6 {:?}", win::get(&c.id, false), win::get(&c.id, true));
        }
        println!("{:?}", state());
        for o in &OPERATORS {
            println!("{}: {:?} мс", o.name, System.answers(o));
        }
    }
}

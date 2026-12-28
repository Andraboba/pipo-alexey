//! Списки запрета: что он делает с сайтом и с адресом.

use std::net::IpAddr;
use std::path::Path;

use super::split;

/// Что запрет делает с сайтом или адресом.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    Zapret,
    /// пущен напрямую
    Direct,
    /// в списках его нет
    Untouched,
}

/// Списки одной папки — той, по которой живёт служба.
#[derive(Debug, Clone, Default)]
pub struct Lists {
    google: Vec<String>,
    general: Vec<String>,
    exclude: Vec<String>,
    zapret: Vec<String>,
    direct: Vec<String>,
}

impl Lists {
    pub fn load(dir: &Path) -> Lists {
        let read = |files: &[&str]| files.iter().flat_map(|f| split::read_list(&dir.join("lists").join(f))).collect();
        Lists {
            google: read(&["list-google.txt"]),
            general: read(&["list-general.txt", "list-general-user.txt"]),
            exclude: read(&["list-exclude.txt", "list-exclude-user.txt"]),
            zapret: read(&["ipset-all.txt"]),
            direct: read(&["ipset-exclude.txt", "ipset-exclude-user.txt"]),
        }
    }

    pub fn address(&self, ip: &IpAddr) -> Way {
        if split::covers(&self.direct, ip) {
            Way::Direct
        } else if self.zapret.is_empty() || split::covers(&self.zapret, ip) {
            Way::Zapret // пустой ipset-all — режим «Все адреса»
        } else {
            Way::Untouched
        }
    }

    /// ip — адрес сайта, если он известен.
    pub fn site(&self, host: &str, ip: Option<IpAddr>) -> Way {
        if self.bound(host) {
            return Way::Zapret; // исключения для этого списка почти ни одна стратегия не проверяет
        }
        if self.excluded(host).is_some() {
            return Way::Direct;
        }
        match ip.map(|ip| self.address(&ip)) {
            Some(Way::Untouched) | None if find(&self.general, host).is_some() => Way::Zapret,
            Some(way) => way,
            None => Way::Untouched,
        }
    }

    /// Запрет берёт этот сайт при любых правилах: он из списка Google.
    pub fn bound(&self, host: &str) -> bool {
        find(&self.google, host).is_some()
    }

    /// Домен из исключений, под который попадает сайт: сам он или тот, чей это поддомен.
    pub fn excluded(&self, host: &str) -> Option<&str> {
        find(&self.exclude, host)
    }
}

#[cfg(test)]
impl Lists {
    /// Списки из одних подсетей.
    pub fn of_networks(zapret: Vec<String>, direct: Vec<String>) -> Lists {
        Lists { zapret, direct, ..Lists::default() }
    }
}

/// Домен из списка, под который попадает host.
fn find<'a>(list: &'a [String], host: &str) -> Option<&'a str> {
    list.iter().find(|d| under(host, d)).map(String::as_str)
}

/// Сам домен или его поддомен.
pub fn under(host: &str, domain: &str) -> bool {
    host.strip_suffix(domain).is_some_and(|sub| sub.is_empty() || sub.ends_with('.'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::zapret::testkit::{temp_dir, write};

    #[test]
    fn what_zapret_takes() {
        let (nobody, all) = ("203.0.113.113/32", ""); // режимы IPSet «Никакие» и «Все»
        for (name, host, ipset, exclude, exclude_ip, want) in [
            ("YouTube", "www.youtube.com", nobody, "", "", Way::Zapret),
            ("YouTube пущен напрямую, но стратегии на это не смотрят", "www.youtube.com", nobody, "youtube.com", "", Way::Zapret),
            ("Discord", "gateway.discord.gg", nobody, "", "", Way::Zapret),
            ("Discord пущен напрямую", "gateway.discord.gg", all, "discord.gg", "", Way::Direct),
            ("напрямую пущен адрес", "gateway.discord.gg", all, "", "198.51.100.0/24", Way::Direct),
            ("домена в списках нет", "example.com", nobody, "", "", Way::Untouched),
            ("домена нет, есть адрес", "example.com", "198.51.100.0/24", "", "", Way::Zapret),
            ("берёт все адреса", "example.com", all, "", "", Way::Zapret),
            ("похожий, но чужой домен", "notdiscord.gg", nobody, "", "", Way::Untouched),
        ] {
            let d = temp_dir("lists");
            for (file, text) in [
                ("list-google.txt", "youtube.com\n"),
                ("list-general.txt", "# Discord\ndiscord.gg\n"),
                ("list-exclude-user.txt", exclude),
                ("ipset-all.txt", ipset),
                ("ipset-exclude-user.txt", exclude_ip),
            ] {
                write(&d.join("lists").join(file), text);
            }
            let l = Lists::load(&d);
            assert_eq!(l.site(host, "198.51.100.7".parse().ok()), want, "{name}");
            assert_eq!(l.excluded(host), (!exclude.is_empty()).then_some(exclude), "{name}");
            std::fs::remove_dir_all(&d).unwrap();
        }
    }
}

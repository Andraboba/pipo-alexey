//! Каталог игровых пресетов: домены + ASN серверов + адреса для проверки.
//! ASN и домены сверены по RIPEstat и документации издателей в декабре 2026.
//!
//! Префиксы ASN подтягиваются из RIPEstat при добавлении и кнопкой «Обновить подсети».
//! Гигантские облака (AWS, Google, Azure, Cloudflare, Akamai) сюда сознательно не входят.
//! default_route — маршрут, с которым пресет добавляется по умолчанию; probe — реальные адреса
//! для подбора стратегии (голые домены сами по себе часто не открываются).

use super::split;

pub struct Asn {
    pub asn: u32,
    pub holder: &'static str,
}

pub struct Preset {
    pub id: &'static str,
    pub name: &'static str,
    /// high | medium | low
    pub confidence: &'static str,
    /// zapret | direct
    pub default_route: &'static str,
    pub probe: &'static [&'static str],
    pub domains: &'static [&'static str],
    pub asns: &'static [Asn],
    /// адреса серверов в чужих облаках: целиком такую сеть по ASN не добавить
    pub networks: &'static [&'static str],
    pub note: &'static str,
}

const fn a(asn: u32, holder: &'static str) -> Asn {
    Asn { asn, holder }
}

/// Входные адреса AWS Global Accelerator (ip-ranges.json, GLOBALACCELERATOR, регион GLOBAL, декабрь 2026).
const AWS_ACCELERATOR: &[&str] = &[
    "3.33.128.0/17",
    "13.248.128.0/17",
    "15.197.0.0/19",
    "15.197.32.0/21",
    "15.197.64.0/19",
    "15.197.128.0/17",
    "35.71.128.0/17",
    "52.223.0.0/17",
    "75.2.0.0/17",
    "76.223.0.0/17",
    "99.83.128.0/17",
    "166.117.0.0/16",
];

pub static PRESETS: &[Preset] = &[
    Preset {
        id: "iracing",
        name: "iRacing",
        confidence: "high",
        default_route: "zapret",
        probe: &["members-ng.iracing.com", "www.iracing.com", "www.tradingpaints.com"],
        domains: &["iracing.com", "tradingpaints.com", "tradingpaints.gg"],
        asns: &[a(397127, "iRacing.com Motorsport Simulations"), a(398123, "iRacing.com Motorsport Simulations (corporate)")],
        networks: AWS_ACCELERATOR,
        note: "Свои сети iRacing и гоночные серверы: они за AWS Global Accelerator, его адреса общие с другими сервисами. Домены Trading Paints — раскраски машин: сайт и загрузчик (dl, fetch, update на tradingpaints.gg)",
    },
    Preset {
        id: "apex",
        name: "Apex Legends",
        confidence: "medium",
        default_route: "direct",
        probe: &["www.ea.com", "accounts.ea.com", "www.respawn.com"],
        domains: &["ea.com", "origin.com", "respawn.com", "tnt-ea.com"],
        asns: &[],
        networks: &[],
        note: "Только домены: хостинг Multiplay закрыт в апреле 2026, матчи в AWS и Google Cloud. Через запрет может ломаться вход в аккаунт EA",
    },
    Preset {
        id: "valve",
        name: "Counter-Strike 2 / Dota 2",
        confidence: "high",
        default_route: "zapret",
        probe: &["store.steampowered.com", "steamcommunity.com", "cdn.cloudflare.steamstatic.com"],
        domains: &["steampowered.com", "steamcommunity.com", "steamstatic.com", "steamcontent.com", "steamserver.net", "valvesoftware.com", "steam-chat.com"],
        asns: &[a(32590, "Valve Corporation")],
        networks: &[],
        note: "Игровые сервера и Steam Datagram Relay Valve",
    },
    Preset {
        id: "riot",
        name: "Valorant / League of Legends",
        confidence: "high",
        default_route: "zapret",
        probe: &["auth.riotgames.com", "playvalorant.com", "www.leagueoflegends.com"],
        domains: &["riotgames.com", "leagueoflegends.com", "playvalorant.com", "pvp.net", "riotcdn.net", "riotcdn.com", "rgpub.io", "lolstatic.com"],
        asns: &[a(6507, "Riot Games (Riot Direct)"), a(62830, "Riot Games (corporate)")],
        networks: &[],
        note: "Сеть Riot Direct; вход (auth, clientconfig) за Cloudflare, сайты в AWS — их покрывают домены",
    },
    Preset {
        id: "fortnite",
        name: "Fortnite",
        confidence: "medium",
        default_route: "zapret",
        probe: &["www.epicgames.com", "www.fortnite.com", "account-public-service-prod.ol.epicgames.com"],
        domains: &["epicgames.com", "epicgames.dev", "fortnite.com", "unrealengine.com", "epicgames.net"],
        asns: &[a(4356, "Epic Games")],
        networks: &[],
        note: "AS Epic — только офисная сеть; игровые сервера в AWS — основное покрывают домены, включая античит EAC",
    },
    Preset {
        id: "pubg",
        name: "PUBG: Battlegrounds",
        confidence: "medium",
        default_route: "zapret",
        probe: &["www.pubg.com", "accounts.pubg.com"],
        domains: &["pubg.com", "playbattlegrounds.com", "krafton.com"],
        asns: &[a(18321, "Krafton")],
        networks: &[],
        note: "Сервера в Azure и AWS — основное покрывают домены; AS Krafton — корпоративная сеть",
    },
    Preset {
        id: "r6s",
        name: "Rainbow Six Siege",
        confidence: "medium",
        default_route: "zapret",
        probe: &["www.ubisoft.com", "public-ubiservices.ubi.com", "connect.ubisoft.com"],
        domains: &["ubi.com", "ubisoft.com", "ubisoftconnect.com", "ubisoft.org", "uplay.com", "battleye.com"],
        asns: &[],
        networks: &[],
        note: "Сервера в Azure, у ASN Ubisoft нет анонсов — только домены",
    },
    Preset {
        id: "ea",
        name: "Battlefield / EA FC",
        confidence: "medium",
        default_route: "zapret",
        probe: &["www.ea.com", "accounts.ea.com", "gateway.ea.com"],
        domains: &["ea.com", "origin.com", "tnt-ea.com", "easports.com"],
        asns: &[a(57052, "Electronic Arts Ireland"), a(22220, "Electronic Arts"), a(393349, "Electronic Arts (Santa Clara)"), a(393342, "Electronic Arts (Ashburn)"), a(31223, "Electronic Arts (London)")],
        networks: &[],
        note: "Онлайн-сервисы EA; Battlefield 6 и EA FC в основном в облаках (AWS, Google Cloud)",
    },
    Preset {
        id: "cod",
        name: "Call of Duty / Warzone",
        confidence: "low",
        default_route: "zapret",
        probe: &["s.activision.com", "profile.callofduty.com"],
        domains: &["activision.com", "callofduty.com", "demonware.net", "battle.net", "blizzard.com"],
        asns: &[a(40551, "Activision Publishing"), a(60229, "Demonware"), a(57976, "Blizzard Entertainment")],
        networks: &[],
        note: "Бэкенд Demonware и сеть Activision Blizzard; хостинг матчей не задокументирован",
    },
    Preset {
        id: "blizzard",
        name: "Overwatch 2 / Battle.net",
        confidence: "high",
        default_route: "zapret",
        probe: &["account.battle.net", "www.blizzard.com", "us.version.battle.net"],
        domains: &["battle.net", "blizzard.com", "blz-contentstack.com"],
        asns: &[a(57976, "Blizzard Entertainment")],
        networks: &[],
        note: "Игровые сервера Blizzard",
    },
    Preset {
        id: "tarkov",
        name: "Escape from Tarkov",
        confidence: "low",
        default_route: "zapret",
        probe: &["www.escapefromtarkov.com", "launcher.escapefromtarkov.com", "prod.escapefromtarkov.com"],
        domains: &["escapefromtarkov.com", "battlestategames.com", "tarkov.com", "battleye.com"],
        asns: &[a(199524, "G-Core Labs")],
        networks: &[],
        note: "Европейские сервера в Gcore — это большой хостинг, через запрет пойдёт и чужое",
    },
    Preset {
        id: "wargaming",
        name: "World of Tanks / Warships (EU)",
        confidence: "medium",
        default_route: "zapret",
        probe: &["wargaming.net", "worldoftanks.eu", "worldofwarships.eu"],
        domains: &["wargaming.net", "worldoftanks.eu", "worldofwarships.eu", "worldoftanks.com", "worldofwarships.com", "wotblitz.com"],
        asns: &[a(210366, "Wargaming Group (US)"), a(203663, "Wargaming Group (HQ)"), a(199524, "G-Core Labs")],
        networks: &[],
        note: "Европейские сервера Wargaming; домены отвечают из Gcore",
    },
    Preset {
        id: "lesta",
        name: "Мир танков / Мир кораблей",
        confidence: "high",
        default_route: "direct",
        probe: &["lesta.games", "tanki.su", "korabli.su"],
        domains: &["lesta.ru", "lesta.games", "tanki.su", "korabli.su", "tanksblitz.ru"],
        asns: &[a(57572, "Lesta"), a(210756, "EdgeCenter")],
        networks: &[],
        note: "Российская инфраструктура Лесты — обход не нужен, лучше напрямую",
    },
    Preset {
        id: "rust",
        name: "Rust",
        confidence: "low",
        default_route: "zapret",
        probe: &["facepunch.com", "rust.facepunch.com", "playrust.com"],
        domains: &["facepunch.com", "playrust.com"],
        asns: &[a(56876, "GPORTAL"), a(16276, "OVH"), a(24940, "Hetzner")],
        networks: &[],
        note: "Сервера сообществ на OVH, Hetzner и GPORTAL — огромные хостинги, через запрет пойдёт много лишнего",
    },
    Preset {
        id: "genshin",
        name: "Genshin Impact",
        confidence: "medium",
        default_route: "zapret",
        probe: &["www.hoyoverse.com", "genshin.hoyoverse.com", "www.hoyolab.com"],
        domains: &["hoyoverse.com", "mihoyo.com", "hoyolab.com", "yuanshen.com", "hoyo.link"],
        asns: &[],
        networks: &[],
        note: "Только домены: своей сети с игровыми серверами у HoYoverse нет, сайты в AWS, диспетчер за Cloudflare",
    },
    Preset {
        id: "roblox",
        name: "Roblox",
        confidence: "high",
        default_route: "zapret",
        probe: &["www.roblox.com", "apis.roblox.com", "auth.roblox.com"],
        domains: &["roblox.com", "rbxcdn.com", "rbx.com", "robloxlabs.com"],
        asns: &[a(22697, "Roblox (production)"), a(11281, "Roblox (corporate)")],
        networks: &[],
        note: "Заблокирован РКН с 3 декабря 2025",
    },
    Preset {
        id: "photon",
        name: "Игры на Photon: R.E.P.O., VRChat",
        confidence: "medium",
        default_route: "zapret",
        probe: &["www.photonengine.com", "ns.photonengine.io", "vrchat.com"],
        domains: &["photonengine.io", "photonengine.com", "exitgames.com", "vrchat.com", "vrchat.cloud"],
        asns: &[],
        networks: &[],
        note: "Сервера Photon за Cloudflare — только домены",
    },
    Preset {
        id: "faceit",
        name: "FACEIT",
        confidence: "medium",
        default_route: "zapret",
        probe: &["www.faceit.com", "api.faceit.com", "cdn.faceit.com"],
        domains: &["faceit.com", "faceit-cdn.net"],
        asns: &[a(59835, "EFG Sweden (DreamHack)")],
        networks: &[],
        note: "Сайт и античит; часть за Cloudflare",
    },
    Preset {
        id: "acc",
        name: "Assetto Corsa Competizione",
        confidence: "low",
        default_route: "zapret",
        probe: &["www.kunos-simulazioni.com", "www.assettocorsa.net"],
        domains: &["kunos-simulazioni.com", "assettocorsa.net", "assettocorsacompetizione.com"],
        asns: &[],
        networks: &[],
        note: "Лобби-сервер не задокументирован, сервера у сообщества — только домены",
    },
];

pub fn get(id: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.id == id)
}

/// Чем профиль игры разошёлся с текущим пресетом (пресет обновился с выходом новой версии).
#[derive(Debug, Clone, PartialEq)]
pub struct Drift {
    /// домены и ASN, какими их задаёт пресет сейчас
    pub domains: Vec<String>,
    pub asns: Vec<u32>,
    /// подсети пресета, которых в профиле нет; свои подсети пользователя не убираем
    pub networks: Vec<String>,
    /// «добавит 2 домена, уберёт 1 ASN» — для подсказки на кнопке
    pub summary: String,
}

/// None — профиль совпадает с пресетом (или пресета больше нет).
/// networks — подсети из файла профиля.
pub fn drift(preset_id: &str, domains: &[String], asns: &[u32], networks: &[String]) -> Option<Drift> {
    let p = get(preset_id)?;
    let want_d: Vec<String> = p.domains.iter().map(|d| d.to_string()).collect();
    let want_a: Vec<u32> = p.asns.iter().map(|a| a.asn).collect();
    let add_d = want_d.iter().filter(|d| !domains.contains(d)).count();
    let del_d = domains.iter().filter(|d| !want_d.contains(d)).count();
    let add_a = want_a.iter().filter(|a| !asns.contains(a)).count();
    let del_a = asns.iter().filter(|a| !want_a.contains(a)).count();
    let add_n: Vec<String> = p
        .networks
        .iter()
        .map(|n| n.to_string())
        .filter(|n| !networks.contains(n) && split::coverage(std::slice::from_ref(n), networks) == 0)
        .collect();
    let form = |n: usize, one: &'static str, few: &'static str, many: &'static str| match (n % 10, n % 100) {
        (1, x) if x != 11 => one,
        (2..=4, x) if !(12..=14).contains(&x) => few,
        _ => many,
    };
    let dom = |n| form(n, "домен", "домена", "доменов");
    let net = |n| form(n, "подсеть", "подсети", "подсетей");
    let mut parts = Vec::new();
    for (n, verb, what) in [(add_d, "добавит", dom(add_d)), (del_d, "уберёт", dom(del_d)), (add_a, "добавит", "ASN"), (del_a, "уберёт", "ASN"), (add_n.len(), "добавит", net(add_n.len()))] {
        if n > 0 {
            parts.push(format!("{verb} {n} {what}"));
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(Drift { domains: want_d, asns: want_a, networks: add_n, summary: parts.join(", ") })
}

#[cfg(test)]
mod tests {
    use super::*;


    #[test]
    fn drift_lists_what_the_preset_update_changes() {
        let p = get("iracing").unwrap();
        let asns: Vec<u32> = p.asns.iter().map(|a| a.asn).collect();
        let current: Vec<String> = p.domains.iter().map(|d| d.to_string()).collect();
        let nets: Vec<String> = p.networks.iter().map(|n| n.to_string()).collect();
        assert_eq!(drift("iracing", &current, &asns, &nets), None);
        // профиль из прошлой версии: без Trading Paints, с лишним ASN
        let d = drift("iracing", &["iracing.com".into()], &[397127, 398123, 16509], &nets).unwrap();
        assert_eq!(d.summary, "добавит 2 домена, уберёт 1 ASN");
        assert_eq!((d.domains, d.asns), (current, asns));
        assert_eq!(drift("nope", &[], &[], &[]), None);
    }

    #[test]
    fn drift_adds_only_networks_the_profile_does_not_cover() {
        let p = get("iracing").unwrap();
        let asns: Vec<u32> = p.asns.iter().map(|a| a.asn).collect();
        let domains: Vec<String> = p.domains.iter().map(|d| d.to_string()).collect();
        // своя подсеть остаётся, 15.197.0.0/16 уже накрывает четыре диапазона пресета
        let d = drift("iracing", &domains, &asns, &["1.178.8.0/24".into(), "15.197.0.0/16".into()]).unwrap();
        assert_eq!(d.networks.len(), p.networks.len() - 4);
        assert!(d.networks.contains(&"166.117.0.0/16".to_string()));
        assert_eq!(d.summary, "добавит 8 подсетей");
    }

    /// Гоночные серверы, к которым iRacing подключался в записях сети.
    #[test]
    fn iracing_covers_race_servers() {
        let nets: Vec<String> = get("iracing").unwrap().networks.iter().map(|n| n.to_string()).collect();
        let seen = ["166.117.146.97", "166.117.38.98", "15.197.68.81", "15.197.78.103", "52.223.23.83", "99.83.194.72", "3.33.239.67", "13.248.250.91", "75.2.44.121", "76.223.106.66"].map(String::from);
        assert_eq!(split::coverage(&seen, &nets), seen.len());
    }

    #[test]
    fn catalog_is_consistent() {
        assert_eq!(PRESETS.len(), 19);
        let ir = get("iracing").unwrap();
        assert_eq!(ir.name, "iRacing");
        assert_eq!(ir.asns.iter().map(|a| a.asn).collect::<Vec<_>>(), [397127, 398123]);
        assert!(get("nope").is_none());
        for p in PRESETS {
            assert!(matches!(p.default_route, "zapret" | "direct"), "{}", p.id);
            assert!(matches!(p.confidence, "high" | "medium" | "low"), "{}", p.id);
            assert!(!p.domains.is_empty() && !p.probe.is_empty(), "{}", p.id);
            let nets: Vec<String> = p.networks.iter().map(|n| n.to_string()).collect();
            assert_eq!(split::parse_networks(&nets.join("\n")), (nets, vec![]), "{}", p.id);
        }
    }
}

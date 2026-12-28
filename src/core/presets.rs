//! Каталог игровых пресетов: домены + ASN серверов + адреса для проверки.
//! ASN и домены сверены по RIPEstat и документации издателей в декабре 2026.
//!
//! Префиксы ASN подтягиваются из RIPEstat при добавлении и кнопкой «Обновить подсети».
//! Гигантские облака (AWS, Google, Azure, Cloudflare, Akamai) сюда сознательно не входят.
//! default_route — маршрут, с которым пресет добавляется по умолчанию; probe — реальные адреса
//! для подбора стратегии (голые домены сами по себе часто не открываются).

use super::{plural, split};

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
    /// имена exe: по ним winws2 1.0.9 узнаёт игру, даже если её серверы в чужих облаках
    pub programs: &'static [&'static str],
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
        programs: &["iracingsim64dx11.exe", "iracingui.exe"],
        note: "Свои сети iRacing и гоночные серверы: они за AWS Global Accelerator, его адреса общие с другими сервисами. Домены Trading Paints нужны для раскрасок машин: это сайт и загрузчик (dl, fetch, update на tradingpaints.gg)",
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
        programs: &["r5apex.exe", "r5apex_dx12.exe"],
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
        programs: &["cs2.exe", "dota2.exe"],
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
        programs: &["valorant-win64-shipping.exe", "league of legends.exe"],
        note: "Сеть Riot Direct. Вход (auth, clientconfig) за Cloudflare, сайты в AWS: их покрывают домены",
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
        programs: &["fortniteclient-win64-shipping.exe"],
        note: "Игровые сервера в AWS, в сети Epic только офис. Основное покрывают домены, включая античит EAC",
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
        programs: &["tslgame.exe"],
        note: "Сервера в Azure и AWS, в сети Krafton только офис. Основное покрывают домены",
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
        programs: &["rainbowsix.exe", "rainbowsix_vulkan.exe"],
        note: "Только домены: сервера в Azure, у ASN Ubisoft нет анонсов",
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
        programs: &["bf6.exe", "bf2042.exe", "fc26.exe", "fc25.exe"],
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
        programs: &["cod.exe"],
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
        programs: &["overwatch.exe", "battle.net.exe"],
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
        programs: &["escapefromtarkov.exe"],
        note: "Европейские сервера в Gcore. Это большой хостинг, через запрет пойдёт и чужое",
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
        programs: &["worldoftanks.exe", "worldofwarships64.exe"],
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
        programs: &["tanki.exe", "korabli64.exe"],
        note: "Российская инфраструктура Лесты. Обход не нужен, лучше напрямую",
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
        programs: &["rustclient.exe"],
        note: "Сервера сообществ на OVH, Hetzner и GPORTAL. Это огромные хостинги, через запрет пойдёт много лишнего",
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
        programs: &["genshinimpact.exe"],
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
        programs: &["robloxplayerbeta.exe"],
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
        programs: &["repo.exe", "vrchat.exe"],
        note: "Только домены: сервера Photon за Cloudflare",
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
        programs: &[],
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
        programs: &["ac2-win64-shipping.exe"],
        note: "Только домены: лобби-сервер не задокументирован, сервера у сообщества",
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
    /// подсети и программы пресета, которых в профиле нет; свои пользователя не убираем
    pub networks: Vec<String>,
    pub programs: Vec<String>,
    /// «добавит 2 домена, уберёт 1 ASN» — для подсказки на кнопке
    pub summary: String,
}

/// None — профиль совпадает с пресетом (или пресета больше нет).
/// networks — подсети из файла профиля. programs — действуют ли правила по программам: пока нет, о них не говорим.
pub fn drift(own: &split::Profile, networks: &[String], programs: bool) -> Option<Drift> {
    let p = get(own.preset.as_deref()?)?;
    let (domains, asns) = (&own.domains, &own.asns);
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
    let add_p: Vec<String> = p.programs.iter().map(|e| e.to_string()).filter(|e| programs && !own.programs.contains(e)).collect();
    let dom = |n| plural(n, "домен", "домена", "доменов");
    let mut parts = Vec::new();
    for (n, verb, what) in [
        (add_d, "добавит", dom(add_d)),
        (del_d, "уберёт", dom(del_d)),
        (add_a, "добавит", "ASN"),
        (del_a, "уберёт", "ASN"),
        (add_n.len(), "добавит", plural(add_n.len(), "подсеть", "подсети", "подсетей")),
        (add_p.len(), "добавит", plural(add_p.len(), "программу", "программы", "программ")),
    ] {
        if n > 0 {
            parts.push(format!("{verb} {n} {what}"));
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(Drift { domains: want_d, asns: want_a, networks: add_n, programs: add_p, summary: parts.join(", ") })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Профиль, какой добавили бы из каталога, и подсети его файла.
    fn added(id: &str) -> (split::Profile, Vec<String>) {
        let p = get(id).unwrap();
        let own = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let mut out: split::Profile = serde_json::from_str(r#"{"name":"","slug":""}"#).unwrap();
        (out.domains, out.asns, out.programs) = (own(p.domains), p.asns.iter().map(|a| a.asn).collect(), own(p.programs));
        out.preset = Some(id.into());
        (out, own(p.networks))
    }

    #[test]
    fn drift_lists_what_the_preset_update_changes() {
        let (now, nets) = added("iracing");
        assert_eq!(drift(&now, &nets, true), None);
        // профиль из прошлой версии: без Trading Paints, с лишним ASN
        let old = split::Profile { domains: vec!["iracing.com".into()], asns: vec![397127, 398123, 16509], ..now.clone() };
        let d = drift(&old, &nets, true).unwrap();
        assert_eq!(d.summary, "добавит 2 домена, уберёт 1 ASN");
        assert_eq!((d.domains, d.asns), (now.domains.clone(), now.asns.clone()));
        assert_eq!(drift(&split::Profile { preset: Some("nope".into()), ..now }, &nets, true), None);
    }

    #[test]
    fn drift_offers_programs_only_when_they_work() {
        let (now, nets) = added("iracing");
        let old = split::Profile { programs: vec!["iracingui.exe".into(), "own.exe".into()], ..now };
        assert_eq!(drift(&old, &nets, false), None);
        let d = drift(&old, &nets, true).unwrap();
        assert_eq!((d.summary.as_str(), d.programs), ("добавит 1 программу", vec!["iracingsim64dx11.exe".to_owned()]));
    }

    #[test]
    fn drift_adds_only_networks_the_profile_does_not_cover() {
        let (now, nets) = added("iracing");
        // своя подсеть остаётся, 15.197.0.0/16 уже накрывает четыре диапазона пресета
        let d = drift(&now, &["1.178.8.0/24".into(), "15.197.0.0/16".into()], true).unwrap();
        assert_eq!(d.networks.len(), nets.len() - 4);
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
            assert_eq!(split::parse_programs(&p.programs.join(",")).unwrap(), p.programs, "{}", p.id);
        }
    }
}

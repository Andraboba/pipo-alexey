//! «Проверить подсети»: к каким серверам игра подключается на самом деле и каких из них нет в её профиле.

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::jobs::{Job, Level, Output};
use super::netwatch::{self, Peer, Program};
use super::{net, split, Res};

/// Дольше не слушаем, даже если «Готово» так и не нажали.
const LIMIT: Duration = Duration::from_secs(10 * 60);
/// Владельцев спрашиваем не больше чем у стольких подсетей.
const MAX_LOOKUPS: usize = 24;
const OVERVIEW_URL: &str = "https://stat.ripe.net/data/prefix-overview/data.json?resource={ip}&sourceapp=pipo-alexey";

/// Что запрет делает с адресом сейчас.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    Zapret,
    Direct,
    Untouched,
}

/// Подсеть, которой нет в профиле.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Missing {
    /// что добавить в профиль
    pub net: String,
    pub ips: Vec<IpAddr>,
    /// «AMAZON-02 - Amazon.com, Inc.»; None — узнать не вышло
    pub owner: Option<String>,
    /// «UDP 15032»
    pub ports: Vec<String>,
    pub sent: u32,
    pub recv: u32,
    /// игровой трафик, а не сайты (порты 80 и 443)
    pub game: bool,
    pub way: Way,
}

/// Программы, которые похожи на игру, сложены в одну строку выбора.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub label: String,
    pub peers: Vec<Peer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Report {
    pub profile_id: String,
    /// первая — самая похожая на игру
    pub programs: Vec<Candidate>,
    /// нашли программу игры сами
    pub sure: bool,
    /// разбор первой программы
    pub first: Findings,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Findings {
    /// сколько адресов уже в профиле
    pub known: usize,
    pub missing: Vec<Missing>,
}

fn is_game(p: &Peer) -> bool {
    !matches!(p.port, 80 | 443)
}

fn game_packets(peers: &[Peer]) -> u64 {
    peers.iter().filter(|p| is_game(p)).map(|p| p.sent as u64 + p.recv as u64).sum()
}

/// Программы, которые шумят в сети рядом с любой игрой.
const NOT_GAMES: &[&str] = &[
    "chrome", "msedge", "msedgewebview2", "firefox", "opera", "brave", "browser", "vivaldi", "discord", "telegram", "ayugram", "whatsapp", "spotify",
    "steam", "steamwebhelper", "epicgameslauncher", "svchost", "system", "winws", "winws2", "xray", "sing-box", "happ", "hiddify", "v2rayn", "nekoray",
    "clash", "mihomo", "amneziavpn", "wireguard", "openvpn", "tailscaled", "tgwsproxy", "tgwsproxy_windows", "utorrent", "qbittorrent", "pipoalexey",
];

fn stem(name: &str) -> String {
    let n = name.to_lowercase();
    n.strip_suffix(".exe").map(str::to_owned).unwrap_or(n)
}

/// Сколько слов из названия игры есть в пути программы.
fn name_score(game: &str, p: &Program) -> usize {
    let path = if p.path.is_empty() { p.name.to_lowercase() } else { p.path.to_lowercase() };
    let game = game.to_lowercase();
    let mut words: Vec<&str> = game.split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() >= 4 && *w != "from").collect();
    words.sort_unstable();
    words.dedup();
    words.iter().filter(|w| path.contains(**w)).count()
}

/// Программы для выбора: сначала сама игра (все её exe вместе), затем остальные по игровому трафику.
/// Второе значение — игра узнана по названию.
fn candidates(game: &str, programs: &[Program]) -> (Vec<Candidate>, bool) {
    let known = |p: &Program| NOT_GAMES.contains(&stem(&p.name).as_str());
    let score = |p: &Program| if known(p) { 0 } else { name_score(game, p) };
    let best = programs.iter().map(score).max().unwrap_or(0);
    let (mine, mut rest): (Vec<&Program>, Vec<&Program>) = programs.iter().filter(|p| !p.peers.is_empty()).partition(|p| best > 0 && score(p) == best);
    let mut out = Vec::new();
    if !mine.is_empty() {
        let mut mine = mine;
        mine.sort_by_key(|p| std::cmp::Reverse(game_packets(&p.peers)));
        let mut peers: BTreeMap<(IpAddr, u16, bool), (u32, u32)> = BTreeMap::new();
        for p in mine.iter().flat_map(|p| &p.peers) {
            let e = peers.entry((p.ip, p.port, p.udp)).or_default();
            e.0 = e.0.saturating_add(p.sent);
            e.1 = e.1.saturating_add(p.recv);
        }
        out.push(Candidate {
            label: mine.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(" + "),
            peers: peers.into_iter().map(|((ip, port, udp), (sent, recv))| Peer { ip, port, udp, sent, recv }).collect(),
        });
    }
    rest.sort_by_key(|p| (known(p), std::cmp::Reverse(game_packets(&p.peers))));
    let sure = !out.is_empty();
    out.extend(rest.into_iter().map(|p| Candidate { label: p.name.clone(), peers: p.peers.clone() }));
    (out, sure)
}

/// Списки запрета, по которым видно, что будет с адресом.
pub(super) struct Lists {
    zapret: Vec<String>,
    direct: Vec<String>,
}

impl Lists {
    pub(super) fn load(zdir: &Path) -> Lists {
        let l = zdir.join("lists");
        let mut direct = split::read_list(&l.join("ipset-exclude.txt"));
        direct.extend(split::read_list(&l.join("ipset-exclude-user.txt")));
        Lists { zapret: split::read_list(&l.join("ipset-all.txt")), direct }
    }

    pub(super) fn way(&self, ip: &IpAddr) -> Way {
        if split::covers(&self.direct, ip) {
            Way::Direct
        } else if self.zapret.is_empty() || split::covers(&self.zapret, ip) {
            Way::Zapret // пустой ipset-all — режим «Все адреса»
        } else {
            Way::Untouched
        }
    }
}

/// Кому принадлежит адрес: (объявленная подсеть, владелец).
type Lookup<'a> = &'a (dyn Fn(&IpAddr) -> Option<(String, String)> + Sync);

fn overview(ip: &IpAddr) -> Option<(String, String)> {
    let text = net::http_get_text(&OVERVIEW_URL.replace("{ip}", &ip.to_string()), Duration::from_secs(8)).ok()?;
    parse_overview(&text)
}

fn parse_overview(text: &str) -> Option<(String, String)> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    let d = v.get("data")?;
    let owner = d.get("asns")?.as_array()?.first()?.get("holder")?.as_str()?;
    Some((d.get("resource")?.as_str()?.to_owned(), owner.to_owned()))
}

/// Подсеть для профиля: объявленная, если она невелика, иначе ближайшие соседи адреса — целиком
/// сеть облака забирать нельзя, в ней чужие сайты.
fn net_for(ip: &IpAddr, announced: Option<&str>) -> String {
    let (near, smallest) = match ip {
        IpAddr::V4(_) => (24, 20),
        IpAddr::V6(_) => (48, 40),
    };
    let small = announced.filter(|a| a.rsplit_once('/').and_then(|(_, p)| p.parse::<u8>().ok()).is_some_and(|p| p >= smallest));
    let s = small.map_or_else(|| format!("{ip}/{near}"), str::to_owned);
    split::parse_networks(&s).0.pop().unwrap_or(s)
}

fn analyze(peers: &[Peer], have: &[String], lists: &Lists, lookup: Lookup) -> Findings {
    let (mut by_ip, mut known) = (BTreeMap::<IpAddr, Vec<&Peer>>::new(), std::collections::BTreeSet::new());
    for p in peers {
        if split::covers(have, &p.ip) {
            known.insert(p.ip);
        } else {
            by_ip.entry(p.ip).or_default().push(p);
        }
    }
    let mut ips: Vec<(IpAddr, Vec<&Peer>)> = by_ip.into_iter().collect();
    let packets = |ps: &[&Peer]| ps.iter().map(|p| p.sent as u64 + p.recv as u64).sum::<u64>();
    ips.sort_by_key(|(_, ps)| (!ps.iter().any(|p| is_game(p)), std::cmp::Reverse(packets(ps))));

    // соседей спрашиваем один раз
    let mut near: Vec<(String, IpAddr)> = Vec::new();
    for (ip, _) in &ips {
        let n = net_for(ip, None);
        if near.len() < MAX_LOOKUPS && !near.iter().any(|(x, _)| *x == n) {
            near.push((n, *ip));
        }
    }
    let mut owners: BTreeMap<String, (String, String)> = BTreeMap::new();
    for part in near.chunks(6) {
        std::thread::scope(|s| {
            let jobs: Vec<_> = part.iter().map(|(n, ip)| (n, s.spawn(move || lookup(ip)))).collect();
            for (n, j) in jobs {
                if let Ok(Some(o)) = j.join() {
                    owners.insert(n.clone(), o);
                }
            }
        });
    }

    let mut missing: Vec<Missing> = Vec::new();
    for (ip, ps) in ips {
        let info = owners.get(&net_for(&ip, None));
        let net = net_for(&ip, info.map(|i| i.0.as_str()));
        let i = missing.iter().position(|m| m.net == net).unwrap_or_else(|| {
            missing.push(Missing { net, ips: Vec::new(), owner: info.map(|i| i.1.clone()), ports: Vec::new(), sent: 0, recv: 0, game: false, way: lists.way(&ip) });
            missing.len() - 1
        });
        let m = &mut missing[i];
        m.ips.push(ip);
        for p in ps {
            let port = format!("{} {}", if p.udp { "UDP" } else { "TCP" }, p.port);
            if !m.ports.contains(&port) {
                m.ports.push(port);
            }
            m.sent = m.sent.saturating_add(p.sent);
            m.recv = m.recv.saturating_add(p.recv);
            m.game |= is_game(p);
        }
    }
    Findings { known: known.len(), missing }
}

/// Разобрать другую программу из отчёта.
pub fn findings(zdir: &Path, profile_id: &str, peers: &[Peer]) -> Res<Findings> {
    let (_, have) = split::profile_with_networks(zdir, profile_id)?;
    Ok(analyze(peers, &have, &Lists::load(zdir), &overview))
}

/// Задача: слушать, пока не нажмут «Готово», потом разобрать.
pub fn run(zdir: &Path, profile_id: &str, job: &Job) -> Res<Output> {
    let (profile, _) = split::profile_with_networks(zdir, profile_id)?;
    // карточке нужно знать, чья это проверка, ещё до результата
    job.set_result(Output::GameCheck(Arc::new(Report { profile_id: profile_id.into(), ..Default::default() })));
    let start = Instant::now();
    let mut last = String::new();
    let programs = netwatch::listen(|now| {
        let (c, sure) = candidates(&profile.name, now);
        let text = match c.first().filter(|_| sure) {
            Some(g) => format!("{}: адресов {}", g.label, g.peers.iter().map(|p| p.ip).collect::<std::collections::BTreeSet<_>>().len()),
            None => "Программу игры пока не вижу".into(),
        };
        if text != last {
            job.say(text.clone());
            last = text;
        }
        !job.cancelled() && start.elapsed() < LIMIT
    })?;
    let (programs, sure) = candidates(&profile.name, &programs);
    let first = match programs.first().filter(|_| sure) {
        Some(p) => {
            job.say("Узнаю, чьи это подсети");
            findings(zdir, profile_id, &p.peers)?
        }
        None => Findings::default(),
    };
    job.say_level("Готово", Level::Ok);
    Ok(Output::GameCheck(Arc::new(Report { profile_id: profile_id.into(), programs, sure, first })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer(ip: &str, port: u16, udp: bool, sent: u32, recv: u32) -> Peer {
        Peer { ip: ip.parse().unwrap(), port, udp, sent, recv }
    }

    fn prog(path: &str, peers: Vec<Peer>) -> Program {
        Program { name: path.rsplit('\\').next().unwrap().into(), path: path.into(), peers }
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn game_is_found_by_name_and_its_programs_are_merged() {
        let all = [
            prog(r"C:\Discord\Discord.exe", vec![peer("5.5.5.5", 50001, true, 9000, 9000)]),
            prog(r"C:\Program Files (x86)\iRacing\ui\iRacingUI.exe", vec![peer("3.33.239.67", 15001, true, 9, 9), peer("1.1.1.1", 443, false, 5, 5)]),
            prog(r"C:\Program Files (x86)\iRacing\iRacingSim64DX11.exe", vec![peer("166.117.146.97", 15032, true, 100, 90), peer("1.1.1.1", 443, false, 1, 1)]),
            prog(r"C:\Other\other.exe", vec![peer("6.6.6.6", 7000, true, 10, 10)]),
        ];
        let (c, sure) = candidates("iRacing", &all);
        assert!(sure);
        assert_eq!(c.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(), ["iRacingSim64DX11.exe + iRacingUI.exe", "other.exe", "Discord.exe"]);
        assert_eq!(c[0].peers.len(), 3);
        assert!(c[0].peers.contains(&peer("1.1.1.1", 443, false, 6, 6)));
    }

    #[test]
    fn unknown_game_is_left_to_the_user() {
        let all = [
            prog(r"C:\chrome.exe", vec![peer("5.5.5.5", 443, true, 9000, 9000)]),
            prog(r"D:\G\LMU.exe", vec![peer("6.6.6.6", 7000, true, 10, 10)]),
        ];
        let (c, sure) = candidates("Le Mans Ultimate", &all);
        assert!(!sure);
        assert_eq!(c[0].label, "LMU.exe");
        assert_eq!(candidates("Rust", &[]), (vec![], false));
    }

    #[test]
    fn missing_networks_are_grouped_and_sized() {
        let have = s(&["15.197.64.0/19"]);
        let lists = Lists { zapret: s(&["166.117.0.0/16", "9.9.9.0/24"]), direct: s(&["9.9.9.9"]) };
        let peers = [
            peer("15.197.68.81", 15032, true, 100, 90),
            peer("34.160.81.5", 443, false, 5000, 5000),
            peer("166.117.146.97", 15032, true, 10, 9),
            peer("166.117.150.1", 29541, true, 20, 0),
            peer("9.9.9.9", 7000, false, 3, 0),
        ];
        let look = |ip: &IpAddr| match ip.to_string().as_str() {
            "166.117.146.97" | "166.117.150.1" => Some(("166.117.144.0/20".to_string(), "AMAZON-02".to_string())),
            "34.160.81.5" => Some(("34.160.0.0/16".into(), "GOOGLE".into())),
            _ => None,
        };
        let f = analyze(&peers, &have, &lists, &look);
        assert_eq!(f.known, 1);
        assert_eq!(f.missing.iter().map(|m| m.net.as_str()).collect::<Vec<_>>(), ["166.117.144.0/20", "9.9.9.0/24", "34.160.81.0/24"]);
        let aws = &f.missing[0];
        assert_eq!((aws.sent, aws.recv, aws.game, aws.way), (30, 9, true, Way::Zapret));
        assert_eq!(aws.ports, ["UDP 29541", "UDP 15032"]);
        assert_eq!((f.missing[1].way, f.missing[1].owner.clone()), (Way::Direct, None));
        assert_eq!((f.missing[2].game, f.missing[2].way), (false, Way::Untouched));
    }

    #[test]
    fn network_size() {
        let v4 = "1.2.3.4".parse().unwrap();
        assert_eq!(net_for(&v4, None), "1.2.3.0/24");
        assert_eq!(net_for(&v4, Some("1.2.0.0/20")), "1.2.0.0/20");
        assert_eq!(net_for(&v4, Some("1.0.0.0/11")), "1.2.3.0/24");
        assert_eq!(net_for(&"2600:9000:a505:4111::5".parse().unwrap(), Some("2600:9000::/28")), "2600:9000:a505::/48");
    }

    #[test]
    fn overview_json() {
        let t = r#"{"data":{"asns":[{"asn":16509,"holder":"AMAZON-02 - Amazon.com, Inc."}],"resource":"166.117.144.0/20"}}"#;
        assert_eq!(parse_overview(t), Some(("166.117.144.0/20".into(), "AMAZON-02 - Amazon.com, Inc.".into())));
        assert_eq!(parse_overview(r#"{"data":{"asns":[],"resource":"1.0.0.0/8"}}"#), None);
        assert_eq!(parse_overview("нет"), None);
    }
}

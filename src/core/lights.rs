//! Светофор «Пульта»: что на самом деле работает сейчас — YouTube, Discord, игры и сайты, которые добавил пользователь.
//!
//! Проверяем той же дорогой, какой ходят программы: включён VPN — через него, и о запрете такой итог не говорит.
//! Сайт открыт, только если прошли и простой запрос, и рукопожатие размером как у браузера: curl проходит и там,
//! где браузер зависает.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, ToSocketAddrs};
use std::path::Path;
use std::time::{Duration, Instant};

use super::evolve::CONTROLS;
use super::gamelink::{self, Cover};
use super::lists::{Lists, Way};
use super::scan::{self, CheckRes, Target};
use super::{net, settings, winutil, zapret};

/// Больше своих сайтов не держим: каждый проверяется при всяком переключении запрета и VPN.
pub const SITES_MAX: usize = 6;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum What {
    Youtube,
    Discord,
    Games,
    /// свой сайт
    Site(String),
}

impl What {
    /// Сайты, по которым видно сервис. У игр их нет: там проверяется связь с игровыми серверами.
    pub fn parts(&self) -> Vec<Part> {
        match self {
            What::Youtube => YOUTUBE.map(part).into(),
            What::Discord => DISCORD.map(part).into(),
            What::Games => Vec::new(),
            What::Site(host) => vec![part((host, "сайт", false))],
        }
    }
}

/// Какой дорогой идёт трафик.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    /// справился бы запрет, отсюда не видно
    Vpn,
    Zapret,
    /// запрет работает, но этот трафик не берёт
    Past,
    /// запрет не работает
    Direct,
}

/// Итог проверки.
#[derive(Debug, Clone, PartialEq)]
pub struct Fact {
    /// None — не узнали
    pub via: Option<Via>,
    pub got: Got,
    pub at: f64,
}

/// Проверить по-настоящему: сайты за несколько секунд, игры — за 15. with — обстановка перед проверкой. Сменилась,
/// пока проверяли, — неизвестно, что мерили, и итога нет.
pub fn check(zdir: &Path, what: What, with: Scene) -> Option<Fact> {
    // спрашивают с каждым игровым пакетом, а смотреть обстановку — работа на несколько миллисекунд: хватит раза
    // в секунду. Сменилась — проверка прервана, даже если всё тут же вернулось
    let (seen, changed) = (Cell::new(Instant::now()), Cell::new(false));
    let same = || {
        if !changed.get() && seen.get().elapsed() >= Duration::from_secs(1) {
            seen.set(Instant::now());
            changed.set(Scene::now() != with);
        }
        !changed.get()
    };
    let (via, got) = match what {
        What::Games => games(zdir, &same)?,
        _ => service(zdir, &what.parts(), with),
    };
    (same() && Scene::now() == with).then(|| Fact { via, got, at: super::now() })
}

/// От чего зависит итог. Сменилось — прежний уже не про то, что сейчас.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Scene {
    /// процесс запрета и когда он запущен, мс: после перезапуска он другой; None — запрет не работает
    pub winws: Option<(u32, u64)>,
    /// через какие сетевые карты идёт трафик: включили VPN — они сменятся
    pub cards: [Option<u32>; 3],
    /// всё идёт через VPN
    pub vpn: bool,
    /// системный прокси: браузер ходит через него, а проверка мимо
    pub proxy: bool,
}

impl Scene {
    pub fn now() -> Scene {
        let ours = |name: &str| zapret::PROCESSES.iter().any(|exe| exe.eq_ignore_ascii_case(name));
        let winws = winutil::processes().into_iter().filter(|(_, name)| ours(name));
        Scene {
            winws: winws.map(|(pid, _)| (pid, winutil::process_started(pid).unwrap_or(0))).max_by_key(|w| w.1),
            cards: WHERE.map(winutil::card_for),
            vpn: WHERE.into_iter().all(gamelink::through_vpn),
            proxy: system_proxy(),
        }
    }

    /// Через какой VPN всё идёт: он узнаётся и после переподключения.
    pub fn vpn_id(&self) -> Option<String> {
        Some(format!("{:032x}", winutil::card_id(self.cards[0].filter(|_| self.vpn)?)?))
    }

    /// Включён рабочий VPN (work — их список): закрытое провайдером при нём так и закрыто, и запрет нужен.
    pub fn work_vpn(&self, work: &[String]) -> bool {
        self.vpn_id().is_some_and(|id| work.contains(&id))
    }

    /// VPN открывает и то, что закрыл провайдер: замеры при нём ничего не скажут о стратегиях.
    pub fn opened_by_vpn(&self, work: &[String]) -> bool {
        self.vpn && !self.work_vpn(work)
    }

    /// Работающий запрет запустили не раньше этого времени.
    pub fn started_since(&self, t: f64) -> bool {
        self.winws.is_some_and(|(_, since)| since as f64 / 1000.0 >= t)
    }

    /// Запрет только что запустился: Windows уже считает его работающим, а он ещё грузит драйвер и списки.
    pub fn warming_up(&self, now: f64) -> bool {
        let age = |since: u64| now - since as f64 / 1000.0;
        self.winws.is_some_and(|(_, since)| (0.0..3.0).contains(&age(since)))
    }
}

/// Включён ли сейчас VPN, при котором подбирать стратегию не по чему.
pub fn opened_by_vpn() -> bool {
    Scene::now().opened_by_vpn(&settings::load().work_vpns)
}

/// Адреса YouTube, Discord и Amazon: ничего туда не шлём, только смотрим дорогу.
const WHERE: [Ipv4Addr; 3] = [Ipv4Addr::new(142, 250, 74, 110), Ipv4Addr::new(162, 159, 128, 233), Ipv4Addr::new(3, 120, 0, 1)];

fn system_proxy() -> bool {
    const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings";
    let script = winutil::reg_get_string(false, KEY, "AutoConfigURL").is_some_and(|url| !url.is_empty());
    script || winutil::reg_get_u32(false, KEY, "ProxyEnable") == Some(1)
}

/// Часть сервиса и сайт, по которому её видно.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    host: String,
    pub name: &'static str,
    /// «открываются», а не «открывается»
    pub many: bool,
}

fn part((host, name, many): (&str, &'static str, bool)) -> Part {
    Part { host: host.into(), name, many }
}

const YOUTUBE: [(&str, &str, bool); 3] = [("www.youtube.com", "сайт", false), ("i.ytimg.com", "обложки", true), ("redirector.googlevideo.com", "видео", false)];
const DISCORD: [(&str, &str, bool); 4] = [
    ("discord.com", "сайт", false),
    ("gateway.discord.gg", "чат", false),
    ("cdn.discordapp.com", "картинки", true),
    ("updates.discord.com", "обновления", true), // без них программа Discord не запускается
];

/// Что с сайтом.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Site {
    Open,
    /// открывается, но соединения ждать дольше секунды
    Slow,
    /// открывается не каждый раз или не всем программам
    Shaky,
    /// curl открывает, а браузер не дождётся
    Stuck,
    Closed,
}

/// Что показала проверка.
#[derive(Debug, Clone, PartialEq)]
pub enum Got {
    Sites(Vec<(Part, Site)>),
    /// не отвечают и обычные сайты
    Offline,
    Games(gamelink::Report),
    /// проверить не вышло, и почему
    Failed(String),
}

fn service(zdir: &Path, parts: &[Part], with: Scene) -> (Option<Via>, Got) {
    let payload = match scan::make_payload() {
        Ok(p) => p,
        Err(e) => return (None, Got::Failed(e.0)),
    };
    let got = sites(parts, &|t| scan::check_all(t, &payload), &online);
    let _ = std::fs::remove_file(&payload);
    (via(zdir, parts, with, &got), got)
}

/// Отвечает ли хоть один сайт из тех, что провайдеры не закрывают.
pub(super) fn online() -> bool {
    CONTROLS.iter().any(|(_, host)| net::tls_connect(host, 443, Some(host), &[], true, Duration::from_secs(4)).is_ok())
}

/// Какой дорогой программы ходят на эти сайты.
fn via(zdir: &Path, parts: &[Part], with: Scene, got: &Got) -> Option<Via> {
    if *got == Got::Offline {
        return with.vpn.then_some(Via::Vpn); // адреса сейчас искать негде
    }
    let parts = decisive(parts, got);
    let ip = |p: &Part| (p.host.as_str(), 443).to_socket_addrs().ok()?.map(|a| a.ip()).find(IpAddr::is_ipv4);
    let ips: Vec<Option<IpAddr>> = parts.iter().map(ip).collect();
    if ips.iter().flatten().any(|ip| matches!(ip, IpAddr::V4(ip) if gamelink::through_vpn(*ip))) {
        return Some(Via::Vpn);
    }
    if with.winws.is_none() {
        return Some(Via::Direct);
    }
    let lists = Lists::load(&zapret::live_dir(zdir));
    let taken = parts.iter().zip(ips).any(|(p, ip)| lists.site(&p.host, ip) == Way::Zapret);
    Some(if taken { Via::Zapret } else { Via::Past })
}

/// По кому судить о дороге: по тем, кто не открылся, иначе совет был бы не про них. Открылись все — по всем.
fn decisive(parts: &[Part], got: &Got) -> Vec<Part> {
    let bad: Vec<Part> = match got {
        Got::Sites(s) => s.iter().filter(|(_, s)| *s != Site::Open).map(|(p, _)| p.clone()).collect(),
        _ => Vec::new(),
    };
    if bad.is_empty() { parts.to_vec() } else { bad }
}

/// None — остановились на полпути: сменилась обстановка.
fn games(zdir: &Path, go_on: &dyn Fn() -> bool) -> Option<(Option<Via>, Got)> {
    let r = match gamelink::run_as_is(zdir, go_on) {
        Ok(r) => r?,
        Err(e) => return Some((None, Got::Failed(e.0))),
    };
    let via = match r.cover {
        _ if r.vpn => Via::Vpn,
        Cover::On => Via::Zapret,
        Cover::Stopped => Via::Direct,
        Cover::NoFilter | Cover::NotListed | Cover::Excluded => Via::Past,
    };
    Some((Some(via), Got::Games(r)))
}

/// Сколько раз спрашиваем сайт, который не прошёл.
const TRIES: usize = 3;

/// Проверить сайты. Одно потерянное рукопожатие — ещё не поломка, поэтому кто не прошёл, того спрашиваем снова.
fn sites(parts: &[Part], check: &dyn Fn(&[Target]) -> BTreeMap<String, CheckRes>, online: &dyn Fn() -> bool) -> Got {
    let mut tries: Vec<(Part, Vec<CheckRes>)> = parts.iter().map(|p| (p.clone(), Vec::new())).collect();
    for _ in 0..TRIES {
        let again: Vec<Target> = tries.iter().filter(|(_, t)| !settled(t)).map(|(p, _)| target(p)).collect();
        if again.is_empty() {
            break;
        }
        let mut got = check(&again);
        for (p, t) in &mut tries {
            t.extend(got.remove(&p.host));
        }
    }
    let found: Vec<(Part, Site)> = tries.into_iter().map(|(p, t)| (p, site(&t))).collect();
    if found.iter().all(|(_, s)| *s == Site::Closed) && !online() {
        return Got::Offline;
    }
    Got::Sites(found)
}

fn target(p: &Part) -> Target {
    Target { url: Some(format!("https://{}", p.host)), ..scan::target(&p.host, p.name, "url", "") }
}

/// Открылся и простому запросу, и браузеру, и ждать не пришлось.
fn passed(r: &CheckRes) -> bool {
    r.whole() && r.lat.is_none_or(|ms| ms < scan::LAT_SLOW_MS)
}

/// Дальше спрашивать незачем: прошёл или дважды не открылся вовсе.
fn settled(tries: &[CheckRes]) -> bool {
    tries.iter().any(passed) || tries.iter().filter(|r| r.points() == 0.0).count() == 2
}

fn site(tries: &[CheckRes]) -> Site {
    let opened: Vec<&CheckRes> = tries.iter().filter(|r| r.points() > 0.0).collect();
    if tries.iter().any(passed) && tries.len() < TRIES {
        Site::Open // второй провал из трёх — уже не случайность
    } else if opened.is_empty() {
        Site::Closed
    } else if opened.iter().all(|r| r.stuck()) {
        Site::Stuck
    } else if opened.iter().all(|r| r.whole()) {
        Site::Slow
    } else {
        Site::Shaky
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// Ответ сайта одной буквой.
    fn answer(c: char) -> CheckRes {
        let (score, lat) = match c {
            '+' => (1.0, Some(80)),
            'u' => (0.75, Some(80)), // сервер не умеет одну из версий TLS
            '-' => (0.5, Some(80)), // одно рукопожатие curl из двух не прошло
            'h' => (1.0, Some(scan::HELLO_TIMEOUT_MS)), // curl прошла, браузерное рукопожатие повисло
            's' => (1.0, Some(1400)),
            'x' => (0.0, None),
            _ => unreachable!(),
        };
        let detail = if c == 'u' { "TLS1.2 200; TLS1.3 не поддерживается" } else { "" };
        CheckRes { score, detail: detail.into(), ms: 1, lat }
    }

    /// Проверить сайты, которые отвечают по сценарию: буква на каждый вопрос. → (что с каждым, сколько раз спросили)
    fn ask(script: &[&str]) -> (Vec<Site>, Vec<usize>) {
        let (got, asked) = ask_with(script, &|| true);
        let Got::Sites(got) = got else { panic!("{got:?}") };
        (got.into_iter().map(|(_, s)| s).collect(), asked)
    }

    fn ask_with(script: &[&str], online: &dyn Fn() -> bool) -> (Got, Vec<usize>) {
        let parts = [("a", "сайт", false), ("b", "чат", false), ("c", "видео", false)].map(part);
        let asked = RefCell::new(vec![0; script.len()]);
        let check = |targets: &[Target]| {
            let one = |t: &Target| {
                assert_eq!(t.url.as_deref(), Some(format!("https://{}", t.id).as_str()));
                let i = parts.iter().position(|p| p.host == t.id).unwrap();
                let n = asked.borrow()[i];
                asked.borrow_mut()[i] += 1;
                (t.id.clone(), answer(script[i].chars().nth(n).expect("спросили лишний раз")))
            };
            targets.iter().map(one).collect()
        };
        let got = sites(&parts[..script.len()], &check, online);
        (got, asked.into_inner())
    }

    #[test]
    fn site_is_asked_again_before_it_is_called_broken() {
        for (name, script, want) in [
            ("открылся сразу", "+", Site::Open),
            ("сервер не умеет TLS 1.3", "u", Site::Open),
            ("потерялось одно рукопожатие", "-+", Site::Open),
            ("один раз завис", "h+", Site::Open),
            ("один раз не открылся совсем", "x+", Site::Open),
            ("один раз задержался", "s+", Site::Open),
            ("прошёл только с третьего раза", "h-+", Site::Shaky),
            ("два раза ждали, на третий быстро", "ss+", Site::Slow),
            ("закрыт", "xx", Site::Closed),
            ("в браузере зависает всегда", "hhh", Site::Stuck),
            ("то завис, то не открылся", "hxh", Site::Stuck),
            ("всегда дольше секунды", "sss", Site::Slow),
            ("одна версия TLS не проходит никогда", "---", Site::Shaky),
            ("каждый раз по-разному", "h-x", Site::Shaky),
        ] {
            assert_eq!(ask(&[script]), (vec![want], vec![script.len()]), "{name}");
        }
    }

    #[test]
    fn only_those_who_failed_are_asked_again() {
        assert_eq!(ask(&["+", "xx", "-+"]), (vec![Site::Open, Site::Closed, Site::Open], vec![1, 2, 2]));
    }

    #[test]
    fn road_is_judged_by_those_who_failed() {
        let parts = What::Discord.parts();
        let found = |s: [Site; 2]| Got::Sites(parts.iter().cloned().zip(s).collect());
        let hosts = |got: &Got| decisive(&parts[..2], got).into_iter().map(|p| p.host).collect::<Vec<_>>();
        assert_eq!(hosts(&found([Site::Open, Site::Open])), ["discord.com", "gateway.discord.gg"]);
        assert_eq!(hosts(&found([Site::Open, Site::Closed])), ["gateway.discord.gg"]);
        assert_eq!(hosts(&Got::Offline), ["discord.com", "gateway.discord.gg"]);
    }

    #[test]
    fn dead_internet_is_not_a_block() {
        assert_eq!(ask_with(&["xx", "xx"], &|| false).0, Got::Offline);
        assert_eq!(ask(&["xx", "xx"]).0, [Site::Closed; 2]); // обычные сайты отвечают — значит, закрыты эти
        // открылся хоть один — интернет есть, обычные сайты не трогаем
        assert_eq!(ask_with(&["xx", "+"], &|| panic!("лишний вопрос")).1, [2, 1]);
    }

    #[test]
    fn young_zapret_is_not_judged() {
        let at = |winws| Scene { winws, ..Default::default() };
        for (name, scene, now, want) in [
            ("запрет не работает", at(None), 100.0, false),
            ("запущен две секунды назад", at(Some((7, 98_000))), 100.0, true),
            ("запущен давно", at(Some((7, 97_000))), 100.0, false),
            ("когда запущен, не узнали", at(Some((7, 0))), 100.0, false),
            ("часы перевели назад", at(Some((7, 160_000))), 100.0, false),
        ] {
            assert_eq!(scene.warming_up(now), want, "{name}");
        }
    }

    #[test]
    fn work_vpn_opens_nothing() {
        let off = Scene { cards: Scene::now().cards, ..Default::default() };
        let on = Scene { vpn: true, ..off };
        assert!(!off.opened_by_vpn(&[]) && on.opened_by_vpn(&[]) && on.opened_by_vpn(&["другой".into()]));
        if let Some(id) = on.vpn_id() {
            let marked = [id];
            assert!(on.work_vpn(&marked) && !on.opened_by_vpn(&marked));
        }
    }

    /// Обстановка не должна меняться сама по себе: итоги сбрасывались бы каждые три секунды.
    #[test]
    fn scene_holds_still() {
        assert_eq!(Scene::now(), Scene::now());
    }

    /// Настоящая проверка той дорогой, какой сейчас ходят программы. Ничего не запускает и не меняет.
    #[test]
    #[ignore]
    fn live_check() {
        let t = std::time::Instant::now();
        let with = Scene::now();
        println!("карты {:?}, VPN {:?}, прокси {}, запрет {}, узнать всё это — {} мс", with.cards, with.vpn_id(), with.proxy, with.winws.is_some(), t.elapsed().as_millis());
        std::thread::scope(|s| {
            for what in [What::Youtube, What::Discord, What::Games, What::Site("store.steampowered.com".into())] {
                s.spawn(move || {
                    let t = std::time::Instant::now();
                    let fact = check(Path::new("C:/Zapret"), what.clone(), with);
                    let took = t.elapsed().as_secs_f64();
                    match fact.map(|f| (f.via, f.got)) {
                        Some((via, Got::Games(r))) => println!("{what:?}: {took:.1} с, {via:?}, {:?}, потери {} %, молчат {:?}", r.verdict(), r.loss(), r.silent()),
                        Some((via, Got::Sites(s))) => println!("{what:?}: {took:.1} с, {via:?}, {:?}", s.iter().map(|(p, s)| (p.name, *s)).collect::<Vec<_>>()),
                        other => println!("{what:?}: {took:.1} с, {other:?}"),
                    }
                });
            }
        });
    }
}

//! «Проверить связь»: не обрывает ли провайдер игровой трафик до серверов Amazon и помогает ли запрет.
//!
//! Начало разговора провайдер пропускает: на незнакомый ему UDP сервер отвечает до 25-го пакета, а дальше тишина.
//! Поэтому одного вопроса мало. Говорим с сервером пакетами, похожими на игровые, и смотрим, после какого он замолчал.
//! Рядом идёт такой же разговор, начало которого спрятано за подделкой, как это делает запрет: он показывает,
//! что сервер жив и что обход помогает.

use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::path::Path;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use super::lists::{Lists, Way};
use super::jobs::{Job, Output};
use super::settings::read_text;
use super::winutil::{self, NetCard};
use super::{dnscheck, vpns, zapret, Res};
use crate::bail;

/// Маяки Amazon GameLift: стоят для того, чтобы игры мерили до них пинг, и возвращают любой пакет как есть.
const BEACONS: [(&str, &str); 3] = [
    ("Франкфурт", "gamelift-ping.eu-central-1.api.aws"),
    ("Стокгольм", "gamelift-ping.eu-north-1.api.aws"),
    ("Дублин", "gamelift-ping.eu-west-1.api.aws"),
];
/// Порт маяков — обычный игровой: его, как и порты игр, запрет берёт только с игровым фильтром.
const PORT: u16 = 7770;
/// Чаще маяк не отвечает: ему можно слать не больше трёх пакетов в секунду с одного порта.
const GAP: Duration = Duration::from_millis(345);
/// Сколько пакетов в одном разговоре. Обрыв бывает после 25-го, остальное — запас, если порог передвинут.
pub const PACKETS: usize = 40;
/// Столько ждём последние ответы.
const TAIL: Duration = Duration::from_millis(1500);
/// Пока летят подделки, маяк молчит, поэтому первые пакеты без ответа — ещё не потери.
pub const WARMUP: usize = 4;
/// Подделки шлём, как стратегии: по десятку копий перед первыми пакетами.
const FAKED_PACKETS: usize = 3;
const FAKE_COPIES: usize = 10;

/// Один разговор с сервером: за сколько ответили на каждый отправленный пакет, None — ответа нет.
pub type Flow = Vec<Option<Duration>>;

#[derive(Debug, Clone, PartialEq)]
pub struct Server {
    pub city: &'static str,
    /// разговоры как у игры
    pub plain: Vec<Flow>,
    /// разговор, начало которого спрятано за подделкой
    pub faked: Flow,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub servers: Vec<Server>,
    /// города, адрес которых не нашёлся: про них проверка ничего не знает
    pub unknown: Vec<&'static str>,
    /// с чем проверяли
    pub setup: Setup,
    pub cover: Cover,
    /// новый разговор сразу после проверки идёт; нет — пропала сама связь
    pub online: bool,
    /// программы сейчас ходят через VPN; проверка по кнопке — мимо него
    pub vpn: bool,
    pub at: f64,
}

/// Что включено в запрете — от этого зависит, прикроет ли он игры.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Setup {
    pub running: bool,
    /// игровой фильтр берёт порт маяков
    pub filter: bool,
    /// режим IPSet: loaded | none | any
    pub ipset: String,
    pub strategy: Option<String>,
}

impl Setup {
    pub fn of(z: &zapret::Status) -> Setup {
        Setup {
            running: z.winws_running || z.service.as_deref() == Some("running"),
            filter: z.game_filter.takes_udp(PORT),
            ipset: z.ipset_mode.clone(),
            strategy: z.strategy.clone(),
        }
    }
}

/// Прикрывает ли запрет эти серверы.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cover {
    On,
    /// запрет не работает
    Stopped,
    /// игровой фильтр не берёт порт маяков
    NoFilter,
    /// адресов нет в списке IPSet
    NotListed,
    /// адреса пущены напрямую
    Excluded,
}

fn cover(setup: &Setup, lists: &Lists, ip: Ipv4Addr) -> Cover {
    match lists.address(&ip.into()) {
        _ if !setup.running => Cover::Stopped,
        _ if !setup.filter => Cover::NoFilter,
        Way::Zapret => Cover::On,
        Way::Untouched => Cover::NotListed,
        Way::Direct => Cover::Excluded,
    }
}

/// Чем кончился разговор.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
    /// отвечали до конца, может быть, с потерями
    Held,
    /// после этого пакета — тишина
    Cut(usize),
    /// ни одного ответа
    Silent,
}

fn fate(f: &Flow) -> Fate {
    /// столько потерь подряд случайно не бывает
    const GONE: usize = 5;
    match f.iter().rposition(Option::is_some) {
        None => Fate::Silent,
        Some(last) if f.len() - last > GONE => Fate::Cut(last + 1),
        Some(_) => Fate::Held,
    }
}

/// Что получилось.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// разговоры держатся до конца
    Reaches,
    /// После этого пакета — тишина. always — обрываются все разговоры, а не часть; fake_helps — с подделкой они держатся.
    Cut { after: usize, always: bool, fake_helps: bool },
    /// ответы теряются
    Lossy,
    /// не ответил ни один сервер
    Silent,
    /// связь пропала посреди проверки
    Lost,
}

impl Server {
    /// Обычное время ответа, мс; None — сервер не ответил ни разу и об обрыве ничего не говорит.
    pub fn ping(&self) -> Option<u128> {
        let mut ms: Vec<u128> = self.plain.iter().chain([&self.faked]).flatten().flatten().map(Duration::as_millis).collect();
        ms.sort_unstable();
        ms.get(ms.len() / 2).copied()
    }
}

impl Report {
    fn heard(&self) -> impl Iterator<Item = &Server> {
        self.servers.iter().filter(|s| s.ping().is_some())
    }

    pub fn verdict(&self) -> Verdict {
        let talks: Vec<Fate> = self.heard().flat_map(|s| &s.plain).map(fate).collect();
        let mut cuts: Vec<usize> = talks
            .iter()
            .filter_map(|f| match f {
                Fate::Held => None,
                Fate::Cut(n) => Some(*n),
                Fate::Silent => Some(0), // сервер жив, а игре не отвечает с первого пакета
            })
            .collect();
        cuts.sort_unstable();
        if talks.is_empty() {
            Verdict::Silent
        } else if cuts.len() * 3 < talks.len() {
            // один обрыв на четыре–шесть разговоров бывает и с исправным запретом, из двух — уже нет
            if self.loss() > 5 { Verdict::Lossy } else { Verdict::Reaches }
        } else if !self.online {
            Verdict::Lost
        } else {
            // помогает ли подделка, видно только там, где без неё рвётся
            let torn = self.heard().filter(|s| s.plain.iter().any(|f| fate(f) != Fate::Held));
            let masked: Vec<Fate> = torn.map(|s| fate(&s.faked)).collect();
            let held = masked.iter().filter(|f| **f == Fate::Held).count();
            Verdict::Cut { after: cuts[cuts.len() / 2], always: cuts.len() == talks.len(), fake_helps: held * 2 >= masked.len() }
        }
    }

    /// Потери в процентах. Из трёх и больше разговоров худший, хоть бы и оборванный, не считаем: через VPN один из шести,
    /// бывает, замирает на пять секунд, а связь при этом хорошая.
    pub fn loss(&self) -> usize {
        let lost = |f: &Flow| {
            let after = f.iter().skip(WARMUP);
            (after.clone().filter(|a| a.is_none()).count(), after.count())
        };
        let mut all: Vec<(usize, usize)> = self.heard().flat_map(|s| &s.plain).map(lost).collect();
        all.sort_unstable();
        if all.len() > 2 {
            all.pop();
        }
        let (lost, sent) = all.iter().fold((0, 0), |(l, s), f| (l + f.0, s + f.1));
        (lost * 100 + sent / 2) / sent.max(1)
    }

    /// Города, где рвутся все разговоры, когда в остальных держатся все. Рвётся везде или вразнобой — пусто.
    pub fn cut_cities(&self) -> Vec<&'static str> {
        let held = |s: &Server| s.plain.iter().filter(|f| fate(f) == Fate::Held).count();
        let (cut, rest): (Vec<_>, Vec<_>) = self.heard().partition(|s| held(s) == 0);
        if rest.is_empty() || rest.iter().any(|s| held(s) < s.plain.len()) {
            return Vec::new();
        }
        cut.iter().map(|s| s.city).collect()
    }

    /// Города, которые не ответили ни разу.
    pub fn silent(&self) -> Vec<&'static str> {
        self.servers.iter().filter(|s| s.ping().is_none()).map(|s| s.city).collect()
    }
}

/// Проверить связь мимо VPN: около 15 секунд, а если замолчали все разом — вдвое дольше. Отчёт в задаче пополняется
/// с каждым пакетом.
pub fn run(zdir: &Path, job: &Job) -> Res<Output> {
    let r = check(zdir, true, &|| !job.cancelled(), &|r| job.set_result(Output::GameLink(Arc::new(r))))?;
    Ok(r.map_or(Output::Nothing, |r| Output::GameLink(Arc::new(r))))
}

/// То же той дорогой, какой игры идут сейчас: включён VPN — через него, и vpn в отчёте говорит об этом. Рабочий не в счёт.
/// go_on — проверять ли дальше; None — остановили, не начав.
pub fn run_as_is(zdir: &Path, go_on: &dyn Fn() -> bool) -> Res<Option<Report>> {
    check(zdir, false, go_on, &|_| ())
}

fn check(zdir: &Path, past_vpn: bool, go_on: &dyn Fn() -> bool, show: &dyn Fn(Report)) -> Res<Option<Report>> {
    let found = beacons(go_on);
    if !go_on() {
        return Ok(None);
    }
    let Some(&(_, first)) = found.first() else { bail!("не удалось узнать адреса серверов Amazon. Проверьте интернет") };
    // к каждому серверу два обычных разговора и один с подделкой
    let talks: Vec<Talk> = found.iter().flat_map(|&(_, ip)| [false, false, true].map(|faked| Talk { to: SocketAddrV4::new(ip, PORT), faked })).collect();
    // Ответит ли хоть кто-нибудь. Первые ответы может съесть всплеск подделок запрета, поэтому спрашиваем, пока не ответят.
    let answers = |from| {
        let quiet = |f: &[&Flow]| go_on() && f[0].len() < 2 * WARMUP && f.iter().all(|f| f.iter().all(Option::is_none));
        converse(from, &talks, &[], GAP, quiet).is_ok_and(|f| f.iter().flatten().any(Option::is_some))
    };
    let road = past_vpn.then(|| exit(&winutil::cards_to(first), winutil::card_for(first)));
    let (from, vpn) = match road {
        None => (Ipv4Addr::UNSPECIFIED, vpns::opens(first)), // какой ходят игры, такой и проверяем
        Some(None) => bail!("не нашлось сетевой карты с выходом в интернет. Если включён VPN, выключите его и повторите"),
        Some(Some(Exit::Past(ip))) => (ip, true),
        Some(Some(Exit::Dialup(ip))) if answers(ip) => (ip, true),
        Some(Some(Exit::Dialup(_) | Exit::Usual)) => (Ipv4Addr::UNSPECIFIED, false),
    };
    let setup = Setup::of(&zapret::status(zdir));
    let lists = Lists::load(&zapret::live_dir(zdir));
    // серверы прикрыты по-разному — причину ищем у неприкрытого
    let cover = found.iter().map(|&(_, ip)| cover(&setup, &lists, ip)).find(|c| *c != Cover::On).unwrap_or(Cover::On);
    let report = |flows: &[&Flow]| {
        let servers = found.iter().zip(flows.chunks(3)).map(|(&(city, _), f)| Server { city, plain: vec![f[0].clone(), f[1].clone()], faked: f[2].clone() });
        let unknown = BEACONS.iter().map(|b| b.0).filter(|city| found.iter().all(|f| f.0 != *city)).collect();
        Report { servers: servers.collect(), unknown, setup: setup.clone(), cover, online: true, vpn, at: super::now() }
    };
    let fake = game_fake(&zapret::strategy_pack(zdir, setup.strategy.as_deref().unwrap_or_default()));
    let attempt = || {
        let flows = converse(from, &talks, &fake, GAP, |f| {
            show(report(f));
            go_on()
        });
        flows.map(|f| report(&f.iter().collect::<Vec<_>>()))
    };
    confirmed(attempt, || go_on() && answers(from)).map(Some)
}

/// Замолчали все, даже с подделкой: рвёт провайдер или подвела сама связь? Новый разговор не идёт — она пропала.
/// Идёт — она могла и моргнуть, поэтому прежде чем винить провайдера, проверяем ещё раз и верим второму итогу.
fn confirmed(mut attempt: impl FnMut() -> Res<Report>, mut online: impl FnMut() -> bool) -> Res<Report> {
    let mut r = attempt()?;
    for again in [true, false] {
        if !matches!(r.verdict(), Verdict::Cut { always: true, fake_helps: false, .. }) {
            break;
        }
        r.online = online();
        if !(again && r.online) {
            break;
        }
        r = attempt()?;
    }
    Ok(r)
}

/// Адреса маяков; каких не нашлось — тех нет. Если DNS мёртв, поиск тянется почти минуту — столько не ждём.
fn beacons(go_on: &dyn Fn() -> bool) -> Vec<(&'static str, Ipv4Addr)> {
    let (tx, rx) = mpsc::channel();
    for (i, (_, host)) in BEACONS.into_iter().enumerate() {
        let tx = tx.clone();
        std::thread::spawn(move || tx.send((i, dnscheck::real_ipv4(host))));
    }
    drop(tx);
    let mut found = [None; BEACONS.len()];
    let until = Instant::now() + Duration::from_secs(8);
    while go_on() && Instant::now() < until {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok((i, ip)) => found[i] = ip,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    BEACONS.iter().zip(found).filter_map(|((city, _), ip)| Some((*city, ip?))).collect()
}

/// Как говорить с серверами, чтобы узнать про провайдера, а не про VPN.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Exit {
    /// VPN нет: пакеты пойдут так же, как у игры
    Usual,
    /// мимо VPN, с адреса своей сетевой карты
    Past(Ipv4Addr),
    /// то ли VPN, то ли так подключает провайдер (PPPoE, L2TP) или устроена сама сеть (мост, Hyper-V): с этого адреса ответят — значит, VPN
    Dialup(Ipv4Addr),
}

/// Подключение самой Windows: VPN или провайдер с PPPoE и L2TP.
const PPP: u32 = 23;

/// cards — карты, у которых есть дорога до серверов, best — та, через которую Windows шлёт сейчас.
fn exit(cards: &[NetCard], best: Option<u32>) -> Option<Exit> {
    const SPARE: u32 = 9000; // Hamachi и Radmin VPN ставят метрику 9256, чтобы через них никто не ходил
    const TUNNELS: [u32; 3] = [24, 53, 131]; // петля, туннели WireGuard и sing-box, туннели самой Windows
    let now = cards.iter().find(|c| Some(c.index) == best);
    if now.is_some_and(|c| c.real) {
        return Some(Exit::Usual);
    }
    let own = |c: &&NetCard| !TUNNELS.contains(&c.kind);
    // железная важнее нарисованной: так VPN, который притворяется картой, проигрывает ей при любой метрике
    let others = cards.iter().filter(own).filter(|c| Some(c.index) != best && (c.real || c.metric < SPARE));
    let other = others.min_by_key(|c| (!c.real, c.metric));
    match (now.filter(own), other) {
        (Some(_), None) => Some(Exit::Usual),
        (Some(c), Some(o)) if c.kind == PPP || !o.real => Some(Exit::Dialup(o.ip)),
        (_, o) => o.map(|o| Exit::Past(o.ip)),
    }
}

/// Карта, которой компьютер подключён к провайдеру: своя, а не нарисованная VPN.
pub fn own_card(to: Ipv4Addr) -> Option<NetCard> {
    let (cards, best) = (winutil::cards_to(to), winutil::card_for(to));
    let exit = exit(&cards, best)?;
    cards.into_iter().find(|c| match exit {
        Exit::Usual => Some(c.index) == best,
        Exit::Past(ip) | Exit::Dialup(ip) => c.ip == ip,
    })
}

/// Сеть за роутером, в которой стоит компьютер.
#[derive(Debug, Clone, PartialEq)]
pub struct HomeNet {
    /// адрес компьютера
    pub ip: Ipv4Addr,
    /// «192.168.1.0/255.255.255.0» — так её записывает брандмауэр Windows
    pub subnet: String,
}

/// None — сети нет или провайдер подключён прямо к компьютеру: соседей у него нет.
pub fn home() -> Option<HomeNet> {
    home_of(&own_card(Ipv4Addr::new(8, 8, 8, 8))?)
}

fn home_of(card: &NetCard) -> Option<HomeNet> {
    let mask = u32::MAX.checked_shl(32 - u32::from(card.prefix)).filter(|_| card.prefix <= 30 && card.ip.is_private())?;
    Some(HomeNet { ip: card.ip, subnet: format!("{}/{}", Ipv4Addr::from(u32::from(card.ip) & mask), Ipv4Addr::from(mask)) })
}

/// Идёт ли к этому адресу через VPN всё, что Windows шлёт сейчас.
pub fn through_vpn(ip: Ipv4Addr) -> bool {
    behind_vpn(&winutil::cards_to(ip), winutil::card_for(ip), winutil::dialups)
}

/// dialups — чем установлены подключения самой Windows; спрашиваем, только если пакеты идут через такое.
fn behind_vpn(cards: &[NetCard], best: Option<u32>, dialups: impl FnOnce() -> Vec<String>) -> bool {
    // PPPoE, L2TP и PPTP — не VPN: так подключают провайдеры, а обходить блокировки ими давно нельзя
    let vpn = |device: &String| ["IKEv2", "SSTP"].iter().any(|p| device.contains(p));
    let ppp = cards.iter().any(|c| Some(c.index) == best && c.kind == PPP);
    match exit(cards, best) {
        _ if best.is_none() => false,
        Some(Exit::Usual) => false,
        Some(Exit::Dialup(_)) if ppp => dialups().iter().any(vpn),
        _ => true,
    }
}

/// Подделка, которой этот набор стратегий прикрывает игры. Нет её (набор не установлен) — запрос STUN: разговор,
/// который начинается с него, на замере 24.12.2026 тоже держался.
fn game_fake(pack: &Path) -> Vec<u8> {
    let names = read_text(&pack.join("lua").join("blobs.lua")).unwrap_or_default();
    let file = names.lines().filter_map(zapret::blob_entry).find(|(name, _)| name.eq_ignore_ascii_case("ACTIVE_GAME")).map_or("ACTIVE_GAME_UDP.bin", |(_, file)| file);
    let stun = || [&[0, 1, 0, 0, 0x21, 0x12, 0xa4, 0x42][..], &[7; 12]].concat();
    std::fs::read(pack.join("bin").join(file)).ok().filter(|b| (1..=1400).contains(&b.len())).unwrap_or_else(stun)
}

/// С кем говорим и прячем ли начало разговора за подделкой.
#[derive(Clone, Copy)]
struct Talk {
    to: SocketAddrV4,
    faked: bool,
}

/// Поговорить со всеми сразу, по пакету в gap каждому. go_on видит, что уже ответили, и может остановить разговор.
fn converse(from: Ipv4Addr, talks: &[Talk], fake: &[u8], gap: Duration, mut go_on: impl FnMut(&[&Flow]) -> bool) -> Res<Vec<Flow>> {
    let mut lines = talks.iter().map(|t| Line::open(from, t)).collect::<std::io::Result<Vec<_>>>()?;
    let mut stopped = false;
    let mut sent = super::now();
    for i in 0..PACKETS {
        // после сна сеть ещё поднимается, а разговор уже не тот: такой итог ничего не значит
        if super::now() - sent > 5.0 {
            bail!("компьютер засыпал или завис. Проверьте ещё раз");
        }
        sent = super::now();
        for l in &mut lines {
            l.say(i, fake);
        }
        // срок — от этой отправки: если компьютер замер, пропущенные пакеты не должны уйти залпом, маяк их не примет
        listen(&mut lines, Instant::now() + gap);
        if !go_on(&lines.iter().map(|l| &l.flow).collect::<Vec<_>>()) {
            stopped = true;
            break;
        }
    }
    if !stopped {
        listen(&mut lines, Instant::now() + TAIL);
    }
    Ok(lines.into_iter().map(|l| l.flow).collect())
}

struct Line {
    sock: UdpSocket,
    faked: bool,
    said: Vec<(Vec<u8>, Instant)>,
    flow: Flow,
}

impl Line {
    fn open(from: Ipv4Addr, t: &Talk) -> std::io::Result<Line> {
        let sock = UdpSocket::bind((from, 0))?;
        sock.connect(t.to)?;
        sock.set_nonblocking(true)?;
        Ok(Line { sock, faked: t.faked, said: Vec::new(), flow: Vec::new() })
    }

    // пакет, который не ушёл, — такой же пакет без ответа
    fn say(&mut self, i: usize, fake: &[u8]) {
        if self.faked && !fake.is_empty() && i < FAKED_PACKETS {
            for _ in 0..FAKE_COPIES {
                let _ = self.sock.send(fake);
            }
        }
        let p = packet(i);
        let _ = self.sock.send(&p);
        self.said.push((p, Instant::now()));
        self.flow.push(None);
    }

    /// Маяк возвращает пакет как есть — по нему и узнаём, на что ответили.
    fn hear(&mut self) {
        let mut buf = [0u8; 2048];
        // не до бесконечности: вдруг ошибка сокета постоянная
        for _ in 0..64 {
            match self.sock.recv(&mut buf) {
                Ok(n) => {
                    if let Some(i) = self.said.iter().position(|(p, _)| *p == buf[..n]) {
                        self.flow[i].get_or_insert(self.said[i].1.elapsed());
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return,
                // «порт закрыт» и подобное приходит на сокет ошибкой, а за ней могут стоять ответы
                Err(_) => {}
            }
        }
    }
}

fn listen(lines: &mut [Line], until: Instant) {
    loop {
        for l in lines.iter_mut() {
            l.hear();
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        std::thread::sleep(left.min(Duration::from_millis(3)));
    }
}

/// Пакет, похожий на игровой: первый байт постоянный, дальше шум, первые четыре длиннее остальных.
fn packet(i: usize) -> Vec<u8> {
    let mut p = vec![0u8; if i < 4 { 134 } else { 68 }];
    let _ = getrandom::fill(&mut p);
    p[0] = 0x7e;
    p
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    const FAKE: &[u8] = b"fake";

    /// Маяк за провайдером: возвращает пакеты как есть, но разговор, который начался не с подделки,
    /// провайдер обрывает после cut пакетов.
    struct Beacon {
        at: SocketAddrV4,
        stop: Arc<AtomicBool>,
    }

    impl Beacon {
        fn new(cut: usize) -> Beacon {
            let s = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            s.set_read_timeout(Some(Duration::from_millis(20))).unwrap();
            let std::net::SocketAddr::V4(at) = s.local_addr().unwrap() else { unreachable!() };
            let stop = Arc::new(AtomicBool::new(false));
            let st = stop.clone();
            std::thread::spawn(move || {
                let mut talks: HashMap<u16, (bool, usize)> = HashMap::new();
                let mut buf = [0u8; 2048];
                while !st.load(Ordering::SeqCst) {
                    let Ok((n, who)) = s.recv_from(&mut buf) else { continue };
                    let (passed, seen) = talks.entry(who.port()).or_insert((&buf[..n] == FAKE, 0));
                    *seen += 1;
                    if &buf[..n] != FAKE && (*passed || *seen <= cut) {
                        s.send_to(&buf[..n], who).unwrap();
                    }
                }
            });
            Beacon { at, stop }
        }
    }

    impl Drop for Beacon {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
        }
    }

    /// Ответы строкой: «#» — ответили, «.» — тишина.
    fn picture(f: &Flow) -> String {
        f.iter().map(|a| if a.is_some() { '#' } else { '.' }).collect()
    }

    #[test]
    fn talk_shows_where_the_provider_cut_it() {
        let b = Beacon::new(25);
        let talks = [Talk { to: b.at, faked: false }, Talk { to: b.at, faked: true }];
        let got = converse(Ipv4Addr::LOCALHOST, &talks, FAKE, Duration::from_millis(3), |_| true).unwrap();
        let pics: Vec<String> = got.iter().map(picture).collect();
        assert_eq!(pics, ["#########################...............", "########################################"]);
    }

    /// Компьютер уснул посреди проверки: ответы хорошие, а до 25-го пакета не дошло. Это не итог, а ошибка.
    #[test]
    fn sleep_breaks_the_check() {
        let b = Beacon::new(25);
        let got = converse(Ipv4Addr::LOCALHOST, &[Talk { to: b.at, faked: false }], &[], Duration::from_millis(1), |f| {
            if f[0].len() == 12 {
                std::thread::sleep(Duration::from_millis(5200));
            }
            true
        });
        assert!(got.is_err());
    }

    fn flow(pic: &str) -> Flow {
        pic.chars().map(|c| (c == '#').then_some(Duration::from_millis(23))).collect()
    }

    /// Картины сняты 24.12.2026 на настоящей линии: три маяка, запрет выключен.
    #[test]
    fn fate_of_real_talks() {
        for (pic, want) in [
            ("#########################...............", Fate::Cut(25)),
            ("#..#####################################", Fate::Held), // две копии подделки
            ("...#####################################", Fate::Held), // десять копий, как у запрета
            ("########################################", Fate::Held),
            ("........................................", Fate::Silent), // Париж: провайдер закрыл адрес совсем
            // а таких не видели: поздний обрыв и потери подряд
            ("###################################.....", Fate::Cut(35)),
            ("####################################....", Fate::Held),
        ] {
            assert_eq!(fate(&flow(pic)), want, "{pic}");
        }
    }

    fn card(index: u32, kind: u32, real: bool, metric: u32) -> NetCard {
        NetCard { ip: Ipv4Addr::new(192, 0, 2, index as u8), index, kind, real, metric, prefix: 24 }
    }

    #[test]
    fn home_is_the_network_behind_the_router() {
        let at = |ip: [u8; 4], prefix| home_of(&NetCard { ip: ip.into(), prefix, ..card(20, 6, true, 25) }).map(|h| h.subnet);
        assert_eq!(at([192, 168, 1, 50], 24).as_deref(), Some("192.168.1.0/255.255.255.0"));
        assert_eq!(at([10, 20, 30, 40], 20).as_deref(), Some("10.20.16.0/255.255.240.0"));
        for (ip, prefix, why) in [([93, 184, 216, 34], 24, "адрес в интернете"), ([10, 1, 2, 3], 32, "PPPoE: в сети он один"), ([10, 1, 2, 3], 0, "Windows не сказала")] {
            assert_eq!(at(ip, prefix), None, "{why}");
        }
    }

    /// Карта с номером best — та, через которую Windows шлёт сейчас; у VPN это он сам.
    #[test]
    fn check_goes_past_vpn() {
        let (ethernet, wifi, ppp, tun, hyperv) = (6, 71, 23, 53, 6);
        let ip = |i| Ipv4Addr::new(192, 0, 2, i);
        let cable = card(20, ethernet, true, 25);
        for (name, cards, best, want) in [
            ("VPN нет", vec![cable.clone(), card(5, wifi, true, 50)], 20, Some(Exit::Usual)),
            ("кабель и Wi-Fi равны, Windows выбрала Wi-Fi", vec![cable.clone(), card(5, wifi, true, 25)], 5, Some(Exit::Usual)),
            ("TUN, а рядом OpenVPN притворяется картой", vec![card(34, tun, false, 0), card(7, ethernet, false, 1), card(5, wifi, true, 50), cable.clone()], 34, Some(Exit::Past(ip(20)))),
            ("OpenVPN притворяется картой", vec![card(7, ethernet, false, 1), cable.clone()], 7, Some(Exit::Past(ip(20)))),
            ("VPN самой Windows — PPP, но и провайдер может так подключать", vec![card(40, ppp, false, 1), cable.clone()], 40, Some(Exit::Dialup(ip(20)))),
            ("PPPoE, своей сети у провайдера нет", vec![card(40, ppp, false, 30)], 40, Some(Exit::Usual)),
            ("VPN самой Windows поверх PPPoE", vec![card(40, ppp, false, 1), card(41, ppp, false, 30)], 40, Some(Exit::Dialup(ip(41)))),
            ("VPN самой Windows, а кабель отдан Hyper-V", vec![card(40, ppp, false, 1), card(9, hyperv, false, 25)], 40, Some(Exit::Dialup(ip(9)))),
            ("PPPoE и два TUN", vec![card(34, tun, false, 0), card(35, tun, false, 5), card(40, ppp, false, 30)], 34, Some(Exit::Past(ip(40)))),
            ("кабель отдан Hyper-V, а рядом Hamachi", vec![card(9, hyperv, false, 25), card(12, ethernet, false, 9256)], 9, Some(Exit::Usual)),
            ("кабель отдан Hyper-V, а OpenVPN притворяется картой", vec![card(7, ethernet, false, 1), card(9, hyperv, false, 25)], 7, Some(Exit::Dialup(ip(9)))),
            ("Wi-Fi с огромной метрикой, но железный", vec![card(34, tun, false, 0), card(5, wifi, true, 9500)], 34, Some(Exit::Past(ip(5)))),
            ("карта отдана виртуальному коммутатору", vec![card(9, hyperv, false, 15)], 9, Some(Exit::Usual)),
            ("VPN забрал все маршруты", vec![card(34, tun, false, 0)], 34, None),
            ("сети нет", vec![], 0, None),
        ] {
            assert_eq!(exit(&cards, Some(best)), want, "{name}");
        }
    }

    #[test]
    fn vpn_on_the_way_of_games() {
        let (ethernet, ppp, tun) = (6, 23, 53);
        let cable = card(20, ethernet, true, 25);
        let dialed = [card(40, ppp, false, 1), cable.clone()];
        let by = |device: &str| behind_vpn(&dialed, Some(40), || vec![format!("WAN Miniport ({device})")]);
        assert!(by("IKEv2") && by("SSTP"));
        assert!(!by("PPPOE") && !by("L2TP") && !by("PPTP"), "так подключает провайдер");
        for (name, cards, best, want) in [
            ("VPN нет", vec![cable.clone()], Some(20), false),
            ("TUN", vec![card(34, tun, false, 0), cable.clone()], Some(34), true),
            ("TUN включён, но до Amazon не через него", vec![card(34, tun, false, 90), cable.clone()], Some(20), false),
            ("OpenVPN притворяется картой, а кабель отдан Hyper-V", vec![card(7, ethernet, false, 1), card(9, ethernet, false, 25)], Some(7), true),
            ("PPPoE", vec![card(40, ppp, false, 30)], Some(40), false),
            ("VPN забрал все маршруты", vec![card(34, tun, false, 0)], Some(34), true),
            ("сети нет", vec![], None, false),
        ] {
            assert_eq!(behind_vpn(&cards, best, || panic!("лишний вопрос")), want, "{name}");
        }
    }

    /// Глазами: какие карты видит программа на этом компьютере. Адреса не печатаем.
    #[test]
    #[ignore]
    fn live_cards() {
        let to = Ipv4Addr::new(3, 123, 154, 80);
        let (cards, best) = (winutil::cards_to(to), winutil::card_for(to));
        for c in &cards {
            println!("карта {:3} тип {:3} железная {:5} метрика {}{}", c.index, c.kind, c.real, c.metric, if Some(c.index) == best { " ← сейчас" } else { "" });
        }
        let how = match exit(&cards, best) {
            None => "никак".into(),
            Some(Exit::Usual) => "как все".into(),
            Some(Exit::Past(ip) | Exit::Dialup(ip)) => format!("через карту {:?}", cards.iter().find(|c| c.ip == ip).map(|c| c.index)),
        };
        let t = Instant::now();
        println!("проверка пойдёт: {how}. Подключения самой Windows: {:?}, {} мкс", winutil::dialups(), t.elapsed().as_micros());
    }

    /// Имя файла подделки берём из набора: в новом выпуске оно может смениться.
    #[test]
    fn fake_is_the_one_zapret_sends() {
        use super::super::zapret::testkit::{temp_dir, write};
        let d = temp_dir("fake");
        let stun = [&[0, 1, 0, 0, 0x21, 0x12, 0xa4, 0x42][..], &[7; 12]].concat();
        assert_eq!(game_fake(&d), stun); // набора нет — запрос STUN: без него «пробный обход» был бы без обхода
        write(&d.join("bin/ACTIVE_GAME_UDP.bin"), "");
        assert_eq!(game_fake(&d), stun); // файл пуст — то же самое
        write(&d.join("bin/ACTIVE_GAME_UDP.bin"), "старый");
        assert_eq!(game_fake(&d), "старый".as_bytes());
        write(&d.join("lua/blobs.lua"), "local blobs = {\n\tACTIVE_DISCORD = \"d.bin\",\n\tactive_game = \"game2.bin\",\n}\n");
        write(&d.join("bin/game2.bin"), "новый");
        assert_eq!(game_fake(&d), "новый".as_bytes());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn who_covers_the_game() {
        use super::super::zapret::testkit::{temp_dir, write};
        let ip = Ipv4Addr::new(3, 123, 154, 80);
        let amazon = "3.120.0.0/14\n";
        for (name, running, filter, all, exclude, want) in [
            ("всё включено", true, true, amazon, "", Cover::On),
            ("режим «Все адреса»", true, true, "", "", Cover::On),
            ("запрет выключен", false, true, amazon, "", Cover::Stopped),
            ("фильтр выключен", true, false, amazon, "", Cover::NoFilter),
            ("режим «Никакие»", true, true, "203.0.113.113/32\n", "", Cover::NotListed),
            ("адрес пущен напрямую", true, true, amazon, "3.123.0.0/16\n", Cover::Excluded),
        ] {
            let d = temp_dir("link");
            write(&d.join("lists/ipset-all.txt"), all);
            write(&d.join("lists/ipset-exclude-user.txt"), exclude);
            let setup = Setup { running, filter, ipset: "loaded".into(), strategy: None };
            assert_eq!(cover(&setup, &Lists::load(&d), ip), want, "{name}");
            std::fs::remove_dir_all(&d).unwrap();
        }
    }

    fn report(servers: &[[&str; 3]]) -> Report {
        let servers = servers.iter().map(|[a, b, f]| Server { city: "Франкфурт", plain: vec![flow(a), flow(b)], faked: flow(f) }).collect();
        let setup = Setup { running: false, filter: false, ipset: "loaded".into(), strategy: None };
        Report { servers, unknown: Vec::new(), setup, cover: Cover::Stopped, online: true, vpn: false, at: 0.0 }
    }

    const FULL: &str = "########################################";
    const CUT25: &str = "#########################...............";
    const HALF: &str = "####.#.#.#.#.#.#.#.#.#.#.#.#.#.#.#.#.#.#";
    const MASKED: &str = "...#####################################";
    const NONE: &str = "........................................";

    #[test]
    fn verdict_from_all_talks() {
        let cut = |after, always, fake_helps| Verdict::Cut { after, always, fake_helps };
        let clean = [FULL, FULL, MASKED];
        for (name, servers, want) in [
            ("так сегодня на линии", vec![[CUT25, CUT25, MASKED]; 3], cut(25, true, true)),
            ("подделка не помогает", vec![[CUT25, CUT25, NONE]; 3], cut(25, true, false)),
            ("всё хорошо", vec![clean; 3], Verdict::Reaches),
            ("запрет прикрывает", vec![[MASKED; 3]; 3], Verdict::Reaches),
            ("закрыт один адрес, рвутся остальные", vec![[NONE; 3], [CUT25, CUT25, MASKED]], cut(25, true, true)),
            ("никто не ответил", vec![[NONE; 3]; 3], Verdict::Silent),
            ("без подделки не пускают вовсе", vec![[NONE, NONE, MASKED]; 3], cut(0, true, true)),
            ("оборвался один из шести: бывает и с запретом", vec![[CUT25, FULL, MASKED], clean, clean], Verdict::Reaches),
            ("обрывается через раз", vec![[CUT25, FULL, MASKED]; 3], cut(25, false, true)),
            ("обрывается один город", vec![[CUT25, CUT25, MASKED], clean, clean], cut(25, false, true)),
            ("редкая потеря — не беда", vec![["##########.#############################", FULL, MASKED]; 3], Verdict::Reaches),
            ("теряется каждый десятый", vec![["######.#########.#########.#########.###", "#########.#########.#########.#########.", MASKED]; 3], Verdict::Lossy),
            ("один разговор замер на пять секунд: через VPN так бывает", vec![["####...............#####################", FULL, MASKED], clean, clean], Verdict::Reaches),
            ("половина разговоров теряет каждый второй ответ", vec![[HALF, HALF, MASKED], [HALF, FULL, MASKED], clean], Verdict::Lossy),
            ("замерли все сразу", vec![["####...............#####################"; 3]; 3], Verdict::Lossy),
            ("обрывается один город, и подделка ему не помогает", vec![[CUT25, CUT25, CUT25], clean, clean], cut(25, false, false)),
            ("жив один город, и он рвётся через раз", vec![[CUT25, FULL, MASKED], [NONE; 3], [NONE; 3]], cut(25, false, true)),
            ("жив один город, и один разговор теряет каждый второй ответ", vec![[HALF, FULL, MASKED], [NONE; 3], [NONE; 3]], Verdict::Lossy),
            ("один город молчит, из четырёх разговоров оборвался один", vec![[CUT25, FULL, MASKED], clean, [NONE; 3]], Verdict::Reaches),
            ("рвутся два города, подделка удержала один из них", vec![[CUT25, CUT25, MASKED], [CUT25; 3], clean], cut(25, false, true)),
            ("рвутся пять из шести, подделка удержала один город из трёх", vec![[CUT25, FULL, CUT25], [NONE, CUT25, CUT25], [CUT25, CUT25, MASKED]], cut(25, false, false)),
            ("в одном городе один разговор оборвался, а второй теряет каждый второй ответ", vec![[CUT25, HALF, MASKED], clean, clean], Verdict::Lossy),
        ] {
            assert_eq!(report(&servers).verdict(), want, "{name}");
        }
    }

    /// Замолчали все разговоры сразу, и новый не идёт: пропала сама связь, обрыв тут ни при чём.
    #[test]
    fn lost_connection_is_not_a_cut() {
        let half = ["####################....................", "####################....................", "...#################...................."];
        let mut r = report(&[half, half, half]);
        assert_eq!(r.verdict(), Verdict::Cut { after: 20, always: true, fake_helps: false });
        r.online = false;
        assert_eq!(r.verdict(), Verdict::Lost);
    }

    /// Связь моргнула в самом конце: замолчали все сразу, а новый разговор идёт. Провайдер ни при чём — это видно
    /// со второго раза.
    #[test]
    fn silence_of_all_is_checked_twice() {
        let last = "###################################.....";
        let blink = || report(&[[last, last, "...################################....."]; 3]);
        let clean = || report(&[[FULL, FULL, MASKED]; 3]);
        let useless = || report(&[[CUT25, CUT25, NONE]; 3]); // рвут и с подделкой
        let cut = |fake_helps| Verdict::Cut { after: 25, always: true, fake_helps };
        for (name, tries, online, want) in [
            ("всё хорошо с первого раза", vec![clean()], vec![], Verdict::Reaches),
            ("моргнула", vec![blink(), clean()], vec![true], Verdict::Reaches),
            ("моргнула, а провайдер рвёт", vec![blink(), report(&[[CUT25, CUT25, MASKED]; 3])], vec![true], cut(true)),
            ("пропала", vec![blink()], vec![false], Verdict::Lost),
            ("моргнула, потом пропала", vec![blink(), blink()], vec![true, false], Verdict::Lost),
            ("подделка не помогает", vec![useless(), useless()], vec![true, true], cut(false)),
            ("рвётся один город: связь не пропадала, второй раз незачем", vec![report(&[[CUT25; 3], [FULL; 3], [FULL; 3]])], vec![], Verdict::Cut { after: 25, always: false, fake_helps: false }),
        ] {
            let (mut tries, mut online) = (tries.into_iter(), online.into_iter());
            let r = confirmed(|| Ok(tries.next().unwrap()), || online.next().unwrap()).unwrap();
            assert_eq!(r.verdict(), want, "{name}");
            assert!(tries.next().is_none() && online.next().is_none(), "{name}");
        }
    }

    /// Настоящая проверка на этой линии: около 15 секунд и 450 мелких пакетов.
    #[test]
    #[ignore]
    fn live_check() {
        use super::super::jobs::Kind;
        let t = Instant::now();
        let Ok(Output::GameLink(r)) = run(Path::new("C:/Zapret"), &Job::detached(Kind::GameLink)) else { panic!("проверка не вышла") };
        println!("{:.1} с, VPN {}, запрет: {:?}, итог: {:?}, потери {}%", t.elapsed().as_secs_f64(), r.vpn, r.cover, r.verdict(), r.loss());
        for s in &r.servers {
            println!("{:10} пинг {:?} мс", s.city, s.ping());
            for f in s.plain.iter().chain([&s.faked]) {
                println!("  {} {:?}", picture(f), fate(f));
            }
        }
    }
}

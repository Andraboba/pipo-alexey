//! «Сайт не открывается»: что мешает и чем это лечится.
//!
//! Идём той же дорогой, что браузер, и на каждом шаге сверяемся: адрес от Windows — с адресом по шифрованному DNS,
//! приветствие под именем сайта — с таким же под чужим. Где впервые разошлось, там и причина. Сами ничего не меняем:
//! лечит кнопка, которую нажмёт человек.

use std::collections::BTreeSet;
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use super::dnscheck::{self, Answer};
use super::lights::{self, Via};
use super::lists::{Lists, Way};
use super::net::{self, Reply};
use super::{dnsset, gamelink, hosts, scan, split, winutil, zapret, Res};
use crate::bail;

/// Почему сайт не открывается.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cause {
    /// открывается
    Open,
    /// открывается, но закрыты серверы, с которых он берёт картинки, стили и скрипты
    Parts(Vec<String>),
    /// нет интернета
    Offline,
    /// такого имени нет ни у кого
    NoSuchSite,
    /// DNS отдаёт ложный адрес или уверяет, что сайта нет
    Dns,
    /// DNS молчит
    DnsSilent,
    /// адрес прописан в hosts и не отвечает
    Hosts,
    /// провайдер рвёт соединение, увидев имя сайта
    Name,
    /// соединение замирает на первых килобайтах
    Freeze,
    /// не отвечает сам сервер
    Address,
    /// чужой или просроченный сертификат
    Cert,
    /// отказывает сам сайт: код ответа
    Refused(u16),
    /// сбой на самом сайте: код ответа
    Broken(u16),
}

/// Шаг проверки: для тех, кто хочет видеть, из чего сделан вывод.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub name: &'static str,
    pub ok: bool,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// чей это итог: сайт мог переадресовать на другой
    pub host: String,
    pub cause: Cause,
    pub steps: Vec<Step>,
    /// адрес, по которому Windows ходит на сайт
    ip: Option<IpAddr>,
}

#[cfg(test)]
impl Finding {
    /// Только вывод, без шагов.
    pub fn told(host: &str, cause: Cause) -> Finding {
        Finding { host: host.into(), cause, steps: Vec::new(), ip: None }
    }
}

/// Чем лечить.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fix {
    /// пустить через запрет; выключен — включить
    Cover(Vec<String>),
    /// пустить напрямую: вдруг сайт ломает сам запрет
    Direct(Vec<String>),
    /// искать стратегию, которая его откроет
    Scan(Vec<String>),
    SecureDns,
    /// вернуть DNS, который был до нас
    UsualDns,
    /// запись в hosts убирают на вкладке «Сервисы»
    Services,
    /// служба запрета не установлена
    Install,
    /// сайт идёт напрямую из-за другого правила — домена или адреса
    Rules,
}

/// Какой дорогой ходит сайт.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Road {
    pub via: Via,
    /// служба запрета установлена
    pub installed: bool,
    /// запрет работает
    pub running: bool,
    /// напрямую его пускает не правило на него самого, а другое: общий домен или подсеть
    pub barred: bool,
    /// запрет берёт его при любых правилах: он из списка Google
    pub bound: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    /// что просили проверить
    pub asked: String,
    pub found: Finding,
    pub road: Road,
    /// первое — главное
    pub fixes: Vec<Fix>,
    pub at: f64,
}

/// Проверить сайт. raw — домен или ссылка.
pub fn check(zdir: &Path, raw: &str) -> Res<Report> {
    let (kind, host) = split::normalize(raw)?;
    if kind != "domain" {
        bail!("введите сайт, а не адрес: например, example.com");
    }
    let tries = tries(zdir);
    let found = examine(&System, &host, tries);
    let road = road(zdir, &found);
    let fixes = fixes(&found, &road, &dnsset::state());
    Ok(Report { asked: host, found, road, fixes, at: super::now() })
}

/// Сколько раз спрашивать, прежде чем поверить, что закрыто. Стратегия, которая сама меняет приёмы, берёт следующий
/// только после неудач.
fn tries(zdir: &Path) -> usize {
    const USUAL: usize = 2; // одна неудача бывает случайной
    let live = zapret::winws_running().then(|| zapret::installed_strategy(zdir)).flatten();
    let args = live.and_then(|name| zapret::build_args(zdir, &name, &zapret::GameFilter::default()).ok());
    let (tricks, fails) = args.map_or((1, 0), |a| zapret::tricks(&a));
    (USUAL + tricks.saturating_sub(1) * fails).min(8)
}

fn road(zdir: &Path, f: &Finding) -> Road {
    let (host, ip) = (f.host.as_str(), f.ip);
    let lists = Lists::load(&zapret::live_dir(zdir));
    let way = lists.site(host, ip);
    let running = zapret::winws_running();
    let via = match ip {
        // адреса нет — смотрим, куда Windows отправила бы любой другой сайт
        Some(IpAddr::V4(ip)) if gamelink::through_vpn(ip) => Via::Vpn,
        None if lights::Scene::now().vpn => Via::Vpn,
        _ if !running => Via::Direct,
        _ if way == Way::Zapret => Via::Zapret,
        _ => Via::Past,
    };
    let own = lists.excluded(host).is_some_and(|d| d == short(host));
    Road { via, installed: zapret::installed_strategy(zdir).is_some(), running, barred: way == Way::Direct && !own, bound: lists.bound(host) }
}

/// Что вписать в «Сплит»: правило охватывает поддомены, поэтому «www.» лишнее.
fn short(host: &str) -> &str {
    host.strip_prefix("www.").filter(|h| h.contains('.')).unwrap_or(host)
}

fn fixes(f: &Finding, road: &Road, dns: &dnsset::State) -> Vec<Fix> {
    let closed = match &f.cause {
        Cause::Parts(hosts) => hosts.clone(),
        Cause::Name | Cause::Freeze => vec![short(&f.host).to_owned()],
        Cause::Hosts => return vec![Fix::Services],
        Cause::Dns | Cause::DnsSilent if road.via != Via::Vpn => {
            return if dns.ours {
                vec![Fix::UsualDns] // включили мы, а он не справляется
            } else if dns.can && dns.secure.is_empty() {
                vec![Fix::SecureDns]
            } else {
                Vec::new()
            };
        }
        _ => return Vec::new(),
    };
    match road.via {
        Via::Vpn => Vec::new(),
        _ if !road.installed => vec![Fix::Install],
        _ if road.barred => vec![Fix::Rules],
        Via::Zapret if road.bound => vec![Fix::Scan(closed)],
        Via::Zapret => vec![Fix::Scan(closed.clone()), Fix::Direct(closed)],
        Via::Past | Via::Direct => vec![Fix::Cover(closed)],
    }
}

// ---------- разбор ----------

/// Сеть. Тесты подставляют свою.
trait World: Sync {
    /// Адреса сайта от Windows.
    fn system(&self, host: &str) -> Answer;
    /// Настоящие адреса, по шифрованному DNS. None — он не ответил, пусто — такого имени нет.
    fn truth(&self, host: &str) -> Option<Vec<String>>;
    /// Адрес прописан в hosts.
    fn pinned(&self, host: &str) -> bool;
    /// Устанавливается ли соединение.
    fn connects(&self, ip: &str) -> bool;
    /// За сколько мс сервер отвечает на приветствие браузера под этим именем.
    fn greets(&self, ip: &str, name: &str) -> Option<u64>;
    fn page(&self, ip: &str, host: &str, path: &str) -> Page;
    /// Отвечают ли обычные сайты.
    fn online(&self) -> bool;
}

enum Page {
    /// пришёл целиком или больше, чем успевает придти под замком
    Got(Reply),
    /// начал отвечать и замолчал
    Stuck(Reply),
    /// чужой или просроченный сертификат
    Cert,
    /// поздоровались, а дальше обрыв или тишина
    Lost,
}

/// Сколько страницы читаем: провайдер душит зарубежные серверы на 16–20 КБ, это втрое больше.
const PAGE: usize = 64 * 1024;
/// Больше переадресаций подряд не проходим.
const HOPS: usize = 4;
/// Имя, которое провайдеры не закрывают. Под ним отвечает любой сервер, пусть и отказом.
const NEUTRAL: &str = "ya.ru";

fn examine(w: &dyn World, host: &str, tries: usize) -> Finding {
    let mut host = host.to_owned();
    for _ in 1..HOPS {
        let (found, next) = look(w, &host, tries);
        match next {
            Some(other) => host = other,
            None => return found,
        }
    }
    look(w, &host, tries).0
}

/// Один сайт. Второе значение — куда он переадресовал.
fn look(w: &dyn World, host: &str, tries: usize) -> (Finding, Option<String>) {
    let mut steps = Vec::new();
    let done = |cause, steps, ip: &str| Finding { host: host.into(), cause, steps, ip: ip.parse().ok() };
    let (said, truth) = std::thread::scope(|s| {
        let truth = s.spawn(|| w.truth(host));
        (w.system(host), truth.join().ok().flatten())
    });

    // адрес
    let ips: Vec<String> = said.ips.iter().filter(|ip| dnscheck::real(ip) || dnscheck::fakeip(ip)).cloned().collect();
    let known = truth.as_ref().is_some_and(|t| !t.is_empty());
    let mut step = |name, ok, text: String| steps.push(Step { name, ok, text });
    if ips.is_empty() {
        let silent = said.rcode.is_none();
        let cause = match truth {
            Some(_) if known && w.pinned(host) => Cause::Hosts,
            Some(_) if known => if silent { Cause::DnsSilent } else { Cause::Dns },
            Some(_) => Cause::NoSuchSite,
            None if !w.online() => Cause::Offline,
            None => if silent { Cause::DnsSilent } else { Cause::NoSuchSite },
        };
        let answer = match said.ips.first() {
            Some(ip) => format!("{ip}: по такому адресу сайтов не бывает"),
            None if cause == Cause::NoSuchSite => "такого имени нет".into(),
            None if silent => "DNS не ответил".into(),
            None => format!("DNS уверяет, что сайта нет, а на самом деле {}", truth.iter().flatten().next().map_or("он есть", String::as_str)),
        };
        step("Адрес", false, answer);
        return (done(cause, steps, ""), None);
    }
    let vpn = ips.iter().all(|ip| dnscheck::fakeip(ip)); // настоящий адрес знает только VPN
    let truth = truth.unwrap_or_default();
    let strange = known && !vpn && !ips.iter().any(|ip| truth.contains(ip));
    let pinned = !vpn && w.pinned(host);

    // сервер
    let door = best(w, &ips, host, tries);
    if door.greets.is_none() && (strange || pinned) && best(w, &truth, host, tries).rank() > door.rank() {
        step("Адрес", false, format!("{}, а на самом деле {}", ips[0], truth[0]));
        return (done(if pinned { Cause::Hosts } else { Cause::Dns }, steps, &ips[0]), None);
    }
    step("Адрес", true, if vpn { "выдаёт VPN".into() } else { door.ip.clone() });
    if !door.tcp {
        step("Сервер", false, "молчит".into());
        return (done(if w.online() { Cause::Address } else { Cause::Offline }, steps, &door.ip), None);
    }
    step("Сервер", true, "отвечает".into());
    let Some(ms) = door.greets else {
        let text = if door.by_name { "обрыв. Под чужим именем сервер отвечает" } else { "обрыв, под чужим именем тоже" };
        step("Имя сайта", false, text.into());
        let cause = match door.by_name {
            true => Cause::Name,
            false if w.online() => Cause::Address,
            false => Cause::Offline, // VPN соединяет с кем угодно, даже когда интернета нет
        };
        return (done(cause, steps, &door.ip), None);
    };
    step("Имя сайта", true, format!("принято за {ms} мс"));

    // страница
    let (page, next) = read(w, &door.ip, host);
    let kb = |r: &Reply| (r.body.len() as f64 / 1024.0).round();
    let cause = match &page {
        Page::Cert if strange || pinned => {
            step("Страница", false, format!("чужой сертификат. Настоящий адрес сайта: {}", truth.first().map_or("неизвестен", String::as_str)));
            if pinned { Cause::Hosts } else { Cause::Dns }
        }
        Page::Cert => {
            step("Страница", false, "сертификат не прошёл проверку".into());
            Cause::Cert
        }
        Page::Lost => {
            step("Страница", false, "сервер поздоровался и замолчал".into());
            Cause::Freeze
        }
        Page::Stuck(r) => {
            step("Страница", false, format!("замерла на {} КБ", kb(r)));
            Cause::Freeze
        }
        Page::Got(r) => {
            let cause = by_status(r);
            step("Страница", cause == Cause::Open, format!("код {}, {} КБ", r.status().unwrap_or(0), kb(r)));
            cause
        }
    };
    let cause = match &page {
        Page::Got(r) if cause == Cause::Open && next.is_none() => {
            let closed = closed_parts(w, &r.body, host, tries);
            if closed.is_empty() { Cause::Open } else { Cause::Parts(closed) }
        }
        _ => cause,
    };
    (done(cause, steps, &door.ip), next)
}

fn by_status(r: &Reply) -> Cause {
    match r.status() {
        // Cloudflare просит доказать, что мы человек: в браузере сайт откроется
        _ if r.header("cf-mitigated").is_some() => Cause::Open,
        Some(code @ (403 | 451)) => Cause::Refused(code),
        Some(code @ 500..) => Cause::Broken(code),
        _ => Cause::Open,
    }
}

/// Как отвечает сервер по одному из адресов.
#[derive(Default)]
struct Door {
    ip: String,
    /// соединяется
    tcp: bool,
    /// за сколько мс отвечает на приветствие под именем сайта
    greets: Option<u64>,
    /// под именем сайта молчит, а под чужим отвечает
    by_name: bool,
}

impl Door {
    fn rank(&self) -> (bool, bool, bool) {
        (self.greets.is_some(), self.by_name, self.tcp)
    }
}

/// Сервер, до которого получается достучаться дальше всего. Браузер тоже перебирает адреса.
fn best(w: &dyn World, ips: &[String], host: &str, tries: usize) -> Door {
    let doors: Vec<Door> = std::thread::scope(|s| {
        let asked: Vec<_> = ips.iter().take(3).map(|ip| s.spawn(move || knock(w, ip, host, tries))).collect();
        asked.into_iter().filter_map(|t| t.join().ok()).collect()
    });
    doors.into_iter().rev().max_by_key(Door::rank).unwrap_or_default()
}

fn knock(w: &dyn World, ip: &str, host: &str, tries: usize) -> Door {
    let mut door = Door { ip: ip.into(), tcp: w.connects(ip) || w.connects(ip), ..Door::default() };
    if !door.tcp {
        return door;
    }
    door.greets = (1..tries).find_map(|_| w.greets(ip, host));
    if door.greets.is_none() {
        // оба имени — в одни и те же секунды: моргнула связь или медлит сам сервер — не пройдёт и чужое
        let both = || {
            let [a, b, c, d] = std::thread::scope(|s| {
                [host, host, NEUTRAL, NEUTRAL].map(|name| s.spawn(move || w.greets(ip, name))).map(|t| t.join().ok().flatten())
            });
            (a.or(b), c.is_some() && d.is_some())
        };
        let (mut site, mut other) = both();
        if site.is_none() && other {
            (site, other) = both(); // на плохой связи так совпадает и случайно, но не дважды подряд
        }
        door.by_name = site.is_none() && other;
        door.greets = site;
    }
    door
}

/// Страница — с переадресациями внутри сайта. Второе значение — другой сайт, если переадресовал на него.
fn read(w: &dyn World, ip: &str, host: &str) -> (Page, Option<String>) {
    let mut path = String::from("/");
    let mut hops = 1;
    loop {
        let mut page = w.page(ip, host, &path);
        if matches!(page, Page::Stuck(_) | Page::Lost) {
            page = w.page(ip, host, &path); // одна заминка — ещё не замок
        }
        let to = if let Page::Got(r) = &page { redirect(r, host) } else { None };
        match to {
            Some((other, _)) if other != host => return (page, Some(other)),
            Some((_, next)) if next != path && hops < HOPS => (path, hops) = (next, hops + 1),
            _ => return (page, None),
        }
    }
}

/// Куда переадресует ответ: (сайт, путь). Не на https — туда не идём.
fn redirect(r: &Reply, host: &str) -> Option<(String, String)> {
    if !matches!(r.status()?, 301 | 302 | 303 | 307 | 308) {
        return None;
    }
    let to = r.header("Location")?;
    let url = match to {
        _ if to.starts_with("//") => format!("https:{to}"),
        _ if to.starts_with('/') => format!("https://{host}{to}"),
        _ => to.to_owned(),
    };
    let secure = url.get(..8).is_some_and(|s| s.eq_ignore_ascii_case("https://")) && scan::url_port(&url) == Some(443);
    let path = scan::url_path(&url);
    let clean = path.bytes().all(|b| b.is_ascii_graphic()); // путь уйдёт в наш запрос как есть
    (secure && clean).then_some((scan::url_hostname(&url)?, path))
}

/// Сколько чужих серверов страницы проверяем.
const PARTS: usize = 10;

/// Закрытые по имени серверы, с которых страница берёт картинки, стили и скрипты.
fn closed_parts(w: &dyn World, html: &[u8], host: &str, tries: usize) -> Vec<String> {
    let hosts = resources(&String::from_utf8_lossy(html), host);
    std::thread::scope(|s| {
        let closed = |h: &String| {
            let ip = w.system(h).ips.into_iter().find(|ip| dnscheck::real(ip) || dnscheck::fakeip(ip));
            ip.is_some_and(|ip| knock(w, &ip, h, tries).by_name)
        };
        let asked: Vec<_> = hosts.iter().take(PARTS).map(|h| s.spawn(move || closed(h))).collect();
        asked.into_iter().zip(&hosts).filter_map(|(t, h)| t.join().ok()?.then(|| h.clone())).collect()
    })
}

/// Счётчики и кнопки соцсетей: закрыты они или нет, странице всё равно.
const IDLE: [&str; 8] = [
    "google-analytics.com", "googletagmanager.com", "doubleclick.net", "facebook.net", "facebook.com", "mc.yandex.ru", "platform.twitter.com",
    "hotjar.com",
];

/// Чужие серверы, с которых страница грузит своё: src у скриптов, картинок и рамок, href у стилей.
fn resources(html: &str, host: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for tag in html.split('<').skip(1).filter_map(|t| t.split('>').next()) {
        let name = tag.split(|c: char| !c.is_ascii_alphanumeric()).next().unwrap_or("").to_ascii_lowercase();
        let attr = match name.as_str() {
            "script" | "img" | "iframe" | "source" | "video" => "src",
            "link" if attribute(tag, "rel").is_some_and(|r| ["stylesheet", "preload", "modulepreload"].contains(&r)) => "href",
            _ => continue,
        };
        let Some(url) = attribute(tag, attr) else { continue };
        let url = if url.starts_with("//") { format!("https:{url}") } else { url.to_owned() };
        let Some(h) = scan::url_hostname(&url).filter(|_| scan::url_port(&url) == Some(443)) else { continue };
        let idle = IDLE.iter().any(|d| h.strip_suffix(d).is_some_and(|sub| sub.is_empty() || sub.ends_with('.')));
        if h != host && !idle && h.contains('.') && seen.insert(h.clone()) {
            out.push(h);
        }
    }
    out
}

/// Значение атрибута тега.
fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let lower = tag.to_ascii_lowercase(); // длина та же: меняются только латинские буквы
    let at = lower.match_indices(name).map(|(i, _)| i).find(|&i| {
        lower[..i].ends_with(|c: char| c.is_ascii_whitespace() || c == '"' || c == '\'') && lower[i + name.len()..].trim_start().starts_with('=')
    })?;
    let value = tag[at + name.len()..].trim_start().strip_prefix('=')?.trim_start();
    match value.chars().next()? {
        q @ ('"' | '\'') => value[1..].split(q).next(),
        _ => value.split(|c: char| c.is_ascii_whitespace()).next(),
    }
}

// ---------- настоящая сеть ----------

struct System;

impl World for System {
    fn system(&self, host: &str) -> Answer {
        // молчащий DNS Windows ждёт дольше, чем готов ждать человек
        let (tx, rx) = mpsc::channel();
        let host = host.to_owned();
        std::thread::spawn(move || tx.send(dnscheck::system(&host)));
        rx.recv_timeout(Duration::from_secs(6)).unwrap_or_default()
    }
    fn truth(&self, host: &str) -> Option<Vec<String>> {
        dnscheck::truth(host)
    }
    fn pinned(&self, host: &str) -> bool {
        hosts::pinned(host).is_some()
    }
    fn connects(&self, ip: &str) -> bool {
        at(ip).is_some_and(|a| TcpStream::connect_timeout(&a, Duration::from_secs(3)).is_ok())
    }
    fn greets(&self, ip: &str, name: &str) -> Option<u64> {
        scan::greet(at(ip)?, name).ok().map(|(ms, _)| ms)
    }
    fn page(&self, ip: &str, host: &str, path: &str) -> Page {
        match fetch(ip, host, path, true) {
            // антивирус подставляет свой сертификат, и Windows ему доверяет: браузер откроет
            Page::Cert if trusted_by_windows(host) => fetch(ip, host, path, false),
            p => p,
        }
    }
    fn online(&self) -> bool {
        lights::online()
    }
}

fn at(ip: &str) -> Option<SocketAddr> {
    Some(SocketAddr::new(ip.parse().ok()?, 443))
}

fn fetch(ip: &str, host: &str, path: &str, verify: bool) -> Page {
    let mut tls = match net::tls_connect_io(ip, 443, Some(host), &["http/1.1"], verify, Duration::from_secs(5)) {
        Ok(tls) => tls,
        Err(e) if net::is_cert_error(&e) => return Page::Cert,
        Err(_) => return Page::Lost,
    };
    const AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36";
    let ask = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: {AGENT}\r\nAccept: text/html,*/*;q=0.8\r\nAccept-Language: ru,en;q=0.8\r\n\
         Accept-Encoding: identity\r\nConnection: close\r\n\r\n"
    );
    if std::io::Write::write_all(&mut tls, ask.as_bytes()).is_err() {
        return Page::Lost;
    }
    let (r, read) = net::read_reply(&mut tls, PAGE);
    match (r.status(), read) {
        (None, _) => Page::Lost,
        (Some(_), Ok(())) => Page::Got(r),
        (Some(_), Err(_)) => Page::Stuck(r),
    }
}

fn trusted_by_windows(host: &str) -> bool {
    let url = format!("https://{host}/");
    winutil::curl(&["-I", "-s", "-m", "6", "--ssl-no-revoke", "-o", "NUL", &url], Duration::from_secs(8)).0 == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, HashSet};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Придуманная сеть: у каждого сайта — что говорит DNS, у каждого адреса — что пускает провайдер.
    #[derive(Default)]
    struct Fake {
        dns: HashMap<&'static str, Vec<&'static str>>,
        /// домены, на которые Windows не получает ответа
        silent: HashSet<&'static str>,
        truth: HashMap<&'static str, Vec<&'static str>>,
        no_doh: bool,
        hosts: HashSet<&'static str>,
        dead: HashSet<&'static str>,
        /// имена, на которых провайдер рвёт соединение
        banned: HashSet<&'static str>,
        /// сколько приветствий подряд не пройдёт, прежде чем приём сменится
        stubborn: AtomicUsize,
        /// связь плохая: теряются три приветствия из пяти. Сколько уже послано под именем сайта и под чужим
        flaky: Option<[AtomicUsize; 2]>,
        /// отвечают на всё, но чужим сертификатом
        stubs: HashSet<&'static str>,
        pages: HashMap<(&'static str, &'static str), Page>,
        offline: bool,
    }

    impl World for Fake {
        fn system(&self, host: &str) -> Answer {
            let ips: Vec<String> = self.dns.get(host).into_iter().flatten().map(|ip| ip.to_string()).collect();
            let rcode = if self.silent.contains(host) || self.offline { None } else if ips.is_empty() { Some(3) } else { Some(0) };
            Answer { ips, rcode, ..Answer::default() }
        }
        fn truth(&self, host: &str) -> Option<Vec<String>> {
            if self.no_doh || self.offline {
                return None;
            }
            Some(self.truth.get(host).or(self.dns.get(host)).into_iter().flatten().map(|ip| ip.to_string()).collect())
        }
        fn pinned(&self, host: &str) -> bool {
            self.hosts.contains(host)
        }
        fn connects(&self, ip: &str) -> bool {
            !self.dead.contains(ip) && !self.offline
        }
        fn greets(&self, ip: &str, name: &str) -> Option<u64> {
            assert!(!self.dead.contains(ip));
            if self.flaky.as_ref().is_some_and(|n| n[usize::from(name == NEUTRAL)].fetch_add(1, Ordering::SeqCst) % 5 < 3) {
                return None;
            }
            let later = name != NEUTRAL && self.stubborn.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1)).is_ok();
            (!later && !self.banned.contains(name)).then_some(40)
        }
        fn page(&self, ip: &str, host: &str, path: &str) -> Page {
            if self.stubs.contains(ip) {
                return Page::Cert;
            }
            match self.pages.iter().find(|((h, p), _)| *h == host && *p == path).map(|(_, p)| p) {
                Some(Page::Got(r)) => Page::Got(r.clone()),
                Some(Page::Stuck(r)) => Page::Stuck(r.clone()),
                Some(Page::Cert) => Page::Cert,
                Some(Page::Lost) => Page::Lost,
                None => got(200, "", "<html>"),
            }
        }
        fn online(&self) -> bool {
            !self.offline
        }
    }

    fn got(code: u16, headers: &str, body: &str) -> Page {
        Page::Got(Reply { head: format!("HTTP/1.1 {code} X\r\n{headers}"), body: body.into(), whole: true })
    }

    /// site.com живёт на 1.1.1.1 и открывается.
    fn net() -> Fake {
        Fake { dns: [("site.com", vec!["1.1.1.1"])].into(), ..Fake::default() }
    }

    fn cause(w: &Fake) -> Cause {
        examine(w, "site.com", 2).cause
    }

    #[test]
    fn every_cause_is_told_from_the_others() {
        assert_eq!(cause(&net()), Cause::Open);
        assert_eq!(cause(&Fake { offline: true, ..net() }), Cause::Offline);
        assert_eq!(cause(&Fake::default()), Cause::NoSuchSite);
        assert_eq!(cause(&Fake { banned: ["site.com"].into(), ..net() }), Cause::Name);
        assert_eq!(cause(&Fake { dead: ["1.1.1.1"].into(), ..net() }), Cause::Address);
        // сервер отвечает на соединение, но ни под каким именем
        assert_eq!(cause(&Fake { banned: ["site.com", NEUTRAL].into(), ..net() }), Cause::Address);
        assert_eq!(cause(&Fake { stubs: ["1.1.1.1"].into(), ..net() }), Cause::Cert);
        for (page, want) in [
            (Page::Lost, Cause::Freeze),
            (Page::Stuck(Reply { body: vec![0; 15000], ..Reply::default() }), Cause::Freeze),
            (got(403, "", ""), Cause::Refused(403)),
            (got(451, "", ""), Cause::Refused(451)),
            (got(403, "cf-mitigated: challenge", ""), Cause::Open),
            (got(502, "", ""), Cause::Broken(502)),
            (got(404, "", ""), Cause::Open),
        ] {
            assert_eq!(cause(&Fake { pages: [(("site.com", "/"), page)].into(), ..net() }), want);
        }
    }

    #[test]
    fn false_address_is_not_taken_for_a_block() {
        let real = |ip| [("site.com", vec![ip])].into();
        // «нет такого сайта», ложный адрес, тишина — а по шифрованному DNS он есть
        assert_eq!(cause(&Fake { truth: real("1.1.1.1"), ..Fake::default() }), Cause::Dns);
        assert_eq!(cause(&Fake { dns: real("127.0.0.1"), truth: real("1.1.1.1"), ..Fake::default() }), Cause::Dns);
        assert_eq!(cause(&Fake { silent: ["site.com"].into(), truth: real("1.1.1.1"), ..Fake::default() }), Cause::DnsSilent);
        // заглушка: молчит, отвечает чужим сертификатом, а настоящий сервер провайдер ещё и рвёт по имени
        let stub = || Fake { dns: real("6.6.6.6"), truth: real("1.1.1.1"), ..Fake::default() };
        assert_eq!(cause(&Fake { dead: ["6.6.6.6"].into(), ..stub() }), Cause::Dns);
        assert_eq!(cause(&Fake { stubs: ["6.6.6.6"].into(), ..stub() }), Cause::Dns);
        assert_eq!(cause(&Fake { dead: ["6.6.6.6"].into(), banned: ["site.com"].into(), ..stub() }), Cause::Dns);
        // большие сайты в разных местах отвечают с разных адресов: это не подмена
        assert_eq!(cause(&stub()), Cause::Open);
        assert_eq!(cause(&Fake { banned: ["site.com"].into(), ..stub() }), Cause::Name);
        assert_eq!(cause(&Fake { dead: ["6.6.6.6", "1.1.1.1"].into(), ..stub() }), Cause::Address);
        // адрес из hosts: провайдер ни при чём
        assert_eq!(cause(&Fake { dead: ["6.6.6.6"].into(), hosts: ["site.com"].into(), ..stub() }), Cause::Hosts);
        assert_eq!(cause(&Fake { hosts: ["site.com"].into(), dns: real("0.0.0.0"), ..stub() }), Cause::Hosts);
        // сверить не с чем
        assert_eq!(cause(&Fake { no_doh: true, ..Fake::default() }), Cause::NoSuchSite);
        assert_eq!(cause(&Fake { no_doh: true, silent: ["site.com"].into(), ..Fake::default() }), Cause::DnsSilent);
        // VPN сам раздаёт адреса, и с настоящими они не сойдутся никогда
        assert_eq!(cause(&Fake { dns: real("198.18.0.7"), truth: real("1.1.1.1"), banned: ["site.com"].into(), ..Fake::default() }), Cause::Name);
    }

    #[test]
    fn follows_the_site_where_it_sends() {
        let w = |pages| Fake { dns: [("site.com", vec!["1.1.1.1"]), ("www.site.com", vec!["1.1.1.2"])].into(), pages, banned: ["www.site.com"].into(), ..Fake::default() };
        let f = examine(&w([(("site.com", "/"), got(301, "Location: https://www.site.com/x", ""))].into()), "site.com", 2);
        assert_eq!((f.host.as_str(), f.cause), ("www.site.com", Cause::Name));
        // внутри сайта — до страницы, на которой он замирает
        let f = examine(
            &w([(("site.com", "/"), got(302, "Location: /home", "")), (("site.com", "/home"), Page::Lost)].into()),
            "site.com",
            2,
        );
        assert_eq!((f.host.as_str(), f.cause), ("site.com", Cause::Freeze));
        // по кругу не ходим, на http не идём
        for to in ["/", "https://site.com/", "http://www.site.com/", "https://www.site.com:8443/", "/a b"] {
            let f = examine(&w([(("site.com", "/"), got(302, &format!("Location: {to}"), ""))].into()), "site.com", 2);
            assert_eq!((f.host.as_str(), f.cause), ("site.com", Cause::Open), "{to}");
        }
    }

    #[test]
    fn strategy_gets_time_to_change_its_trick() {
        let w = |n: usize| Fake { stubborn: n.into(), ..net() };
        assert_eq!(examine(&w(1), "site.com", 2).cause, Cause::Open, "одна потеря — не блокировка");
        assert_eq!(examine(&w(8), "site.com", 2).cause, Cause::Name);
        assert_eq!(examine(&w(8), "site.com", 8).cause, Cause::Open);
    }

    #[test]
    fn bad_connection_is_not_a_block() {
        for (site, other) in (0..5).flat_map(|a| (0..5).map(move |b| (a, b))) {
            let w = Fake { flaky: Some([site.into(), other.into()]), ..net() };
            assert_ne!(cause(&w), Cause::Name, "сайт начал с {site}-го, чужое имя с {other}-го");
        }
    }

    #[test]
    fn closed_parts_of_an_open_page() {
        let html = r#"<link rel="stylesheet" href="https://css.cdn.com/a.css"><link rel="canonical" href="https://other.com/">
            <script src="//js.cdn.com/a.js"></script><img alt="x" SRC='https://img.net/1.png'><a href="https://friend.com">
            <script async src=https://www.googletagmanager.com/gtag.js></script><img src="/own.png"><img src="https://site.com/2.png">
            <img data-src="https://lazy.com/3.png"><img src="https://img.net/4.png">"#;
        assert_eq!(resources(html, "site.com"), ["css.cdn.com", "js.cdn.com", "img.net"]);
        let dns = [("site.com", vec!["1.1.1.1"]), ("css.cdn.com", vec!["1.1.1.2"]), ("js.cdn.com", vec!["1.1.1.3"]), ("img.net", vec!["1.1.1.4"])];
        let w = Fake {
            dns: dns.into(),
            pages: [(("site.com", "/"), got(200, "", html))].into(),
            banned: ["css.cdn.com", "img.net"].into(),
            ..Fake::default()
        };
        assert_eq!(cause(&w), Cause::Parts(vec!["css.cdn.com".into(), "img.net".into()]));
    }

    #[test]
    fn cure_fits_the_cause_and_the_road() {
        let road = |via| Road { via, installed: true, running: matches!(via, Via::Zapret | Via::Past), barred: false, bound: false };
        let dns = dnsset::State { can: true, ..Default::default() };
        let of = |cause: Cause, road: &Road, dns: &dnsset::State| fixes(&Finding::told("www.site.com", cause), road, dns);
        let site = || vec!["site.com".to_string()];
        assert_eq!(of(Cause::Name, &road(Via::Direct), &dns), [Fix::Cover(site())]);
        assert_eq!(of(Cause::Freeze, &road(Via::Past), &dns), [Fix::Cover(site())]);
        assert_eq!(of(Cause::Name, &road(Via::Zapret), &dns), [Fix::Scan(site()), Fix::Direct(site())]);
        assert_eq!(of(Cause::Name, &Road { bound: true, ..road(Via::Zapret) }, &dns), [Fix::Scan(site())], "напрямую YouTube не пустить");
        assert_eq!(of(Cause::Parts(vec!["a.cdn.com".into()]), &road(Via::Past), &dns), [Fix::Cover(vec!["a.cdn.com".into()])]);
        assert_eq!(of(Cause::Name, &Road { installed: false, ..road(Via::Direct) }, &dns), [Fix::Install]);
        assert_eq!(of(Cause::Name, &Road { barred: true, ..road(Via::Past) }, &dns), [Fix::Rules]);
        assert_eq!(of(Cause::Hosts, &road(Via::Direct), &dns), [Fix::Services]);
        // DNS: включить шифрованный, а если молчит уже он — вернуть прежний
        assert_eq!(of(Cause::Dns, &road(Via::Direct), &dns), [Fix::SecureDns]);
        assert_eq!(of(Cause::DnsSilent, &road(Via::Direct), &dnsset::State { ours: true, ..dns.clone() }), [Fix::UsualDns]);
        assert_eq!(of(Cause::Dns, &road(Via::Direct), &dnsset::State::default()), []);
        // в чужом VPN и на чужом сервере чинить нечего
        for cause in [Cause::Name, Cause::Dns] {
            assert_eq!(of(cause, &road(Via::Vpn), &dns), []);
        }
        for cause in [Cause::Open, Cause::Offline, Cause::Address, Cause::Cert, Cause::Refused(403), Cause::Broken(500), Cause::NoSuchSite] {
            assert_eq!(of(cause, &road(Via::Direct), &dns), []);
        }
    }

    /// Настоящие сайты той дорогой, какой сейчас ходит компьютер: PIPO_SITES="a.com b.com" cargo test -- --ignored --nocapture live_sites
    #[test]
    #[ignore]
    fn live_sites() {
        let sites = std::env::var("PIPO_SITES").unwrap_or("youtube.com ya.ru github.com nonexistent-site-pipo.com expired.badssl.com".into());
        std::thread::scope(|s| {
            for site in sites.split(' ') {
                s.spawn(move || {
                    let t = std::time::Instant::now();
                    let r = check(Path::new("C:/Zapret"), site);
                    let took = t.elapsed().as_secs_f64();
                    let steps = |r: &Report| r.found.steps.iter().map(|s| format!("{}{}: {}", if s.ok { "" } else { "✗ " }, s.name, s.text)).collect::<Vec<_>>().join(" | ");
                    match r {
                        Ok(r) => println!("{site} → {} за {took:.1} с: {:?}, {:?}, лечить {:?}\n    {}", r.found.host, r.found.cause, r.road.via, r.fixes, steps(&r)),
                        Err(e) => println!("{site}: {e}"),
                    }
                });
            }
        });
    }
}

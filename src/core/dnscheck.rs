//! Диагностика DNS: подменяет ли провайдер ответы и перехватывает ли запросы (методика dpi-detector).
//! КОНТРАКТ: сигнатуры общие; реализация переносится из app/dnscheck.py. Сеть спрятана за Transport
//! (тесты подставляют свой). data\dns-last.json — сериализация Report.
//!
//! Методика повторяет dpi-detector (Runnin4ik/dpi-detector, MIT), оттуда же списки доменов и серверов:
//!   * «правда» — объединение A-записей, полученных по шифрованным каналам (DoH и DoT):
//!     их провайдер прочитать и подменить не может;
//!   * подмена — обычный DNS (UDP/53) вернул адреса, которых нет в «правде», или
//!     NXDOMAIN/пустой ответ/тишину на домене, который DoH знает;
//!   * заглушка — адрес, который подменённые ответы возвращают для разных доменов;
//!   * перехват UDP/53 — запрос whoami.akamai.net возвращает адрес резолвера, который
//!     на самом деле ответил. Если «Google», «Cloudflare» и «Quad9» отвечают из одной
//!     сети /24 — запросы к ним заворачивает к себе провайдер.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, ToSocketAddrs, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::net;

const TIMEOUT: Duration = Duration::from_secs(3);
/// не больше стольких потоков сразу (по потоку на сервер)
const PARALLEL: usize = 32;
const STACK: usize = 256 * 1024;

/// заблокированные в РФ домены (из dpi-detector) — на них видно подмену.
/// Без доменов за CDN: у Cloudflare разные серверы честно отдают разные адреса, это не подмена
pub const BLOCKED_DOMAINS: [&str; 4] = ["rutor.info", "flibusta.is", "rezka.ag", "clubtone.do.am"];
/// точно открытые — по ним понятно, что сервер вообще отвечает
pub const CONTROL_DOMAINS: [&str; 2] = ["vk.ru", "gosuslugi.ru"];
pub const WHOAMI: &str = "whoami.akamai.net";

#[derive(Debug, Clone, Copy)]
pub struct Server {
    /// IP для UDP, URL для DoH, имя или IP для DoT
    pub addr: &'static str,
    pub name: &'static str,
    /// одна организация — общая сеть ответов не значит перехват
    pub operator: &'static str,
    /// годится в источник «правды» (не переписывает ответы сам)
    pub truth: bool,
    /// российский резолвер: обязан выполнять блокировки РКН
    pub ru: bool,
}

impl Server {
    const fn new(addr: &'static str, name: &'static str) -> Self {
        Server { addr, name, operator: "", truth: true, ru: false }
    }
    const fn ru(addr: &'static str, name: &'static str, operator: &'static str, truth: bool) -> Self {
        Server { addr, name, operator, truth, ru: true }
    }
    pub fn op(&self) -> &'static str {
        if self.operator.is_empty() { self.name } else { self.operator }
    }
}

pub const UDP_SERVERS: [Server; 9] = [
    Server::new("8.8.8.8", "Google"),
    Server::new("1.1.1.1", "Cloudflare"),
    Server::new("9.9.9.9", "Quad9"),
    Server::new("94.140.14.14", "AdGuard"),
    Server::new("208.67.222.222", "OpenDNS"),
    Server::new("185.222.222.222", "DNS.SB"),
    Server::ru("77.88.8.8", "Яндекс", "", true),
    Server::ru("62.76.62.76", "MSK-IX", "msk-ix", true),
    Server::ru("195.208.4.1", "НСДИ", "msk-ix", true),
];
/// шифрованные: источник «правды» и подсказка, какой DoH у вас работает.
/// (Quad9 и Mullvad по DoH говорят только HTTP/2 — Quad9 проверяем через DoT.)
/// Comss.one и XboxDNS намеренно отдают свои прокси вместо заблокированных сайтов — в «правду» не берём
pub const DOH_SERVERS: [Server; 6] = [
    Server::new("https://1.1.1.1/dns-query", "Cloudflare"),
    Server::new("https://dns.google/dns-query", "Google"),
    Server::new("https://dns.adguard-dns.com/dns-query", "AdGuard"),
    Server::new("https://dns.sb/dns-query", "DNS.SB"),
    Server::ru("https://dns.comss.one/dns-query", "Comss.one", "", false),
    Server::ru("https://xbox-dns.ru/dns-query", "XboxDNS", "", false),
];
pub const DOT_SERVERS: [Server; 5] = [
    Server::new("1.1.1.1", "Cloudflare"),
    Server::new("dns.google", "Google"),
    Server::new("dns.quad9.net", "Quad9"),
    Server::new("dns.adguard-dns.com", "AdGuard"),
    Server::ru("dns.comss.one", "Comss.one", "", false),
];

/// Ответ одного сервера на один домен.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Answer {
    pub ips: Vec<String>,
    /// 0 — ок, 3 — NXDOMAIN; None — ответа нет
    pub rcode: Option<u16>,
    pub ms: Option<u64>,
    pub error: Option<String>,
}

impl Answer {
    pub fn ok(&self) -> bool {
        self.rcode.is_some()
    }
    fn err(e: &str) -> Self {
        Answer { error: Some(e.into()), ..Default::default() }
    }
}

// ---------- формат DNS (RFC 1035): только A-запрос и разбор ответа ----------

/// A-запрос. qid=None — случайный. Ошибка — имя не годится для DNS.
pub fn build_query(name: &str, qid: Option<u16>) -> Result<Vec<u8>, String> {
    let qid = qid.unwrap_or_else(|| super::Rng::new().next_u64() as u16);
    let mut out = Vec::with_capacity(18 + name.len());
    out.extend_from_slice(&qid.to_be_bytes());
    out.extend_from_slice(&[0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0]);
    let name = name.trim_matches('.');
    if !name.is_empty() {
        for label in name.split('.') {
            let enc = idna_label(label)?;
            out.push(enc.len() as u8);
            out.extend_from_slice(enc.as_bytes());
        }
    }
    out.push(0);
    out.extend_from_slice(&[0, 1, 0, 1]);
    Ok(out)
}

/// Метка в ASCII, как кодек idna в Python: не-ASCII — xn--punycode.
fn idna_label(label: &str) -> Result<String, String> {
    let enc = if label.is_ascii() {
        label.to_owned()
    } else {
        let low = label.to_lowercase();
        format!("xn--{}", punycode(&low).ok_or("label too long")?)
    };
    if enc.is_empty() || enc.len() > 63 {
        return Err("label empty or too long".into());
    }
    Ok(enc)
}

/// RFC 3492.
fn punycode(input: &str) -> Option<String> {
    const BASE: u32 = 36;
    const TMIN: u32 = 1;
    const TMAX: u32 = 26;
    fn digit(d: u32) -> char {
        if d < 26 { (b'a' + d as u8) as char } else { (b'0' + (d - 26) as u8) as char }
    }
    fn adapt(delta: u32, points: u32, first: bool) -> u32 {
        let mut delta = if first { delta / 700 } else { delta / 2 };
        delta += delta / points;
        let mut k = 0;
        while delta > ((BASE - TMIN) * TMAX) / 2 {
            delta /= BASE - TMIN;
            k += BASE;
        }
        k + (BASE - TMIN + 1) * delta / (delta + 38)
    }
    let cps: Vec<u32> = input.chars().map(|c| c as u32).collect();
    let mut out: String = input.chars().filter(char::is_ascii).collect();
    let b = out.len() as u32;
    let mut h = b;
    if b > 0 {
        out.push('-');
    }
    let (mut n, mut delta, mut bias) = (128u32, 0u32, 72u32);
    while (h as usize) < cps.len() {
        let m = *cps.iter().filter(|&&c| c >= n).min()?;
        delta = delta.checked_add((m - n).checked_mul(h + 1)?)?;
        n = m;
        for &c in &cps {
            if c < n {
                delta = delta.checked_add(1)?;
            }
            if c == n {
                let mut q = delta;
                let mut k = BASE;
                loop {
                    let t = if k <= bias { TMIN } else if k >= bias + TMAX { TMAX } else { k - bias };
                    if q < t {
                        break;
                    }
                    out.push(digit(t + (q - t) % (BASE - t)));
                    q = (q - t) / (BASE - t);
                    k += BASE;
                }
                out.push(digit(q));
                bias = adapt(delta, h + 1, h == b);
                delta = 0;
                h += 1;
            }
        }
        delta += 1;
        n += 1;
    }
    Some(out)
}

fn skip_name(buf: &[u8], mut off: usize) -> Result<usize, String> {
    loop {
        let n = *buf.get(off).ok_or("обрезанный ответ")?;
        if n == 0 {
            return Ok(off + 1);
        }
        if n & 0xC0 == 0xC0 {
            // сжатие — указатель на 2 байта
            return Ok(off + 2);
        }
        off += n as usize + 1;
    }
}

fn be16(buf: &[u8], off: usize) -> Result<u16, String> {
    match buf.get(off..off + 2) {
        Some(b) => Ok(u16::from_be_bytes([b[0], b[1]])),
        None => Err("обрезанный ответ".into()),
    }
}

/// (rcode, A-записи). Ошибка — мусор вместо DNS-ответа.
pub fn parse_answer(buf: &[u8]) -> Result<(u16, Vec<String>), String> {
    if buf.len() < 12 {
        return Err("короткий ответ".into());
    }
    let flags = be16(buf, 2)?;
    let (qd, an) = (be16(buf, 4)?, be16(buf, 6)?);
    let rcode = flags & 0xF;
    let mut off = 12;
    for _ in 0..qd {
        off = skip_name(buf, off)? + 4;
    }
    let mut ips = Vec::new();
    for _ in 0..an {
        off = skip_name(buf, off)?;
        if buf.len() < off + 10 {
            return Err("обрезанный ответ".into());
        }
        let rtype = be16(buf, off)?;
        let rdlen = be16(buf, off + 8)? as usize;
        off += 10;
        if rtype == 1 && rdlen == 4 {
            let b = buf.get(off..off + 4).ok_or("обрезанный ответ")?;
            ips.push(Ipv4Addr::new(b[0], b[1], b[2], b[3]).to_string());
        }
        off += rdlen;
    }
    Ok((rcode, ips))
}

// ---------- транспорты ----------

/// Как сеть отвечает на запросы. Тесты подставляют свою, без сети.
pub trait Transport: Sync {
    fn udp(&self, server: &str, name: &str) -> Answer;
    fn doh(&self, url: &str, name: &str) -> Answer;
    fn dot(&self, host: &str, name: &str) -> Answer;
    fn system(&self, name: &str) -> Answer;
}

/// Настоящая сеть.
pub struct Net;

impl Transport for Net {
    fn udp(&self, server: &str, name: &str) -> Answer {
        timed(|| udp_raw(server, name))
    }
    fn doh(&self, url: &str, name: &str) -> Answer {
        timed(|| doh_raw(url, name))
    }
    fn dot(&self, host: &str, name: &str) -> Answer {
        timed(|| dot_raw(host, name))
    }
    fn system(&self, name: &str) -> Answer {
        system(name)
    }
}

enum Fail {
    Timeout,
    Msg(String),
}

impl From<io::Error> for Fail {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => Fail::Timeout,
            _ => Fail::Msg(format!("{}: {e}", net::err_name(&e))),
        }
    }
}

fn bad(msg: impl std::fmt::Display) -> Fail {
    Fail::Msg(format!("ValueError: {msg}"))
}

fn cut(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

fn ms_since(t0: Instant) -> u64 {
    t0.elapsed().as_millis() as u64
}

fn timed(f: impl FnOnce() -> Result<Vec<u8>, Fail>) -> Answer {
    let t0 = Instant::now();
    let res = f().and_then(|raw| parse_answer(&raw).map_err(bad));
    match res {
        Ok((rcode, ips)) => Answer { ips, rcode: Some(rcode), ms: Some(ms_since(t0)), error: None },
        Err(Fail::Timeout) => Answer::err("нет ответа"),
        Err(Fail::Msg(m)) => Answer::err(&cut(&m, 120)),
    }
}

fn udp_raw(server: &str, name: &str) -> Result<Vec<u8>, Fail> {
    let q = build_query(name, None).map_err(bad)?;
    let s = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    s.set_read_timeout(Some(TIMEOUT))?;
    s.send_to(&q, (server, 53))?;
    let end = Instant::now() + TIMEOUT;
    let mut buf = [0u8; 4096];
    loop {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(Fail::Timeout);
        }
        s.set_read_timeout(Some(left.max(Duration::from_millis(1))))?;
        let (n, _) = s.recv_from(&mut buf)?;
        if n >= 2 && buf[..2] == q[..2] {
            // чужой id — не наш ответ
            return Ok(buf[..n].to_vec());
        }
    }
}

/// https://host[:port]/path → (host, port, netloc, path)
fn split_url(url: &str) -> Option<(String, u16, String, String)> {
    let rest = url.strip_prefix("https://")?;
    let (netloc, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = match netloc.rsplit_once(':') {
        Some((h, p)) if !h.ends_with(']') || h.starts_with('[') => match p.parse() {
            Ok(p) => (h, p),
            Err(_) => (netloc, 443),
        },
        _ => (netloc, 443),
    };
    let host = host.trim_start_matches('[').trim_end_matches(']').to_lowercase();
    Some((host, port, netloc.to_owned(), path.to_owned()))
}

/// Всё до закрытия соединения (не больше 1 МБ). Обрыв без close_notify — тоже конец, как в Python.
fn read_all(s: &mut net::TlsStream) -> Result<Vec<u8>, Fail> {
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        match s.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                out.extend_from_slice(&buf[..n]);
                if out.len() > 1024 * 1024 {
                    return Err(bad("слишком большой ответ"));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(out)
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// RFC 8484, POST application/dns-message. Своим сокетом: не зависим от системного прокси.
fn doh_raw(url: &str, name: &str) -> Result<Vec<u8>, Fail> {
    let (host, port, netloc, path) = split_url(url).ok_or_else(|| bad("некорректный адрес DoH"))?;
    let q = build_query(name, Some(0)).map_err(bad)?; // для DoH id рекомендуется 0
    let mut s = net::tls_connect_io(&host, port, Some(&host), &["http/1.1"], true, TIMEOUT)?;
    let head = format!(
        "POST {path} HTTP/1.1\r\nHost: {netloc}\r\nContent-Type: application/dns-message\r\n\
         Accept: application/dns-message\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        q.len()
    );
    let mut req = head.into_bytes();
    req.extend_from_slice(&q);
    s.write_all(&req)?;
    s.flush()?;
    let resp = read_all(&mut s)?;
    let (head, body) = match find(&resp, b"\r\n\r\n") {
        Some(i) => (&resp[..i], &resp[i + 4..]),
        None => (&resp[..], &[][..]),
    };
    let status = match find(head, b"\r\n") {
        Some(i) => &head[..i],
        None => head,
    };
    if find(status, b" 200").is_none() {
        let st: String = status.iter().map(|&b| b as char).take(60).collect();
        return Err(bad(if st.is_empty() { "пустой ответ".to_owned() } else { st }));
    }
    if find(&head.to_ascii_lowercase(), b"transfer-encoding: chunked").is_some() {
        return dechunk(body).ok_or_else(|| bad("битый chunked-ответ"));
    }
    Ok(body.to_vec())
}

fn dechunk(body: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut off = 0;
    loop {
        let line_end = off + find(body.get(off..)?, b"\r\n")?;
        let line = std::str::from_utf8(&body[off..line_end]).ok()?;
        let size = usize::from_str_radix(line.split(';').next()?.trim(), 16).ok()?;
        if size == 0 {
            return Some(out);
        }
        let start = line_end + 2;
        out.extend_from_slice(body.get(start..start + size)?);
        off = start + size + 2;
    }
}

/// RFC 7858: тот же DNS-пакет поверх TLS:853 с двухбайтовой длиной впереди.
fn dot_raw(host: &str, name: &str) -> Result<Vec<u8>, Fail> {
    let q = build_query(name, None).map_err(bad)?;
    let mut s = net::tls_connect_io(host, 853, Some(host), &[], true, TIMEOUT)?;
    let mut req = (q.len() as u16).to_be_bytes().to_vec();
    req.extend_from_slice(&q);
    s.write_all(&req)?;
    s.flush()?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let need = |b: &Vec<u8>| if b.len() < 2 { usize::MAX } else { 2 + u16::from_be_bytes([b[0], b[1]]) as usize };
    while buf.len() < 2 || buf.len() < need(&buf) {
        let n = match s.read(&mut chunk) {
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => 0,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        };
        if n == 0 {
            return Err(bad("соединение закрыто"));
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let end = need(&buf);
    Ok(buf[2..end].to_vec())
}

/// WSAHOST_NOT_FOUND и WSANO_DATA: «нет такого имени» — это ответ (NXDOMAIN), а не тишина.
const WSAHOST_NOT_FOUND: i32 = 11001;
const WSANO_DATA: i32 = 11004;

/// Как домен видит Windows (и браузер без своего DoH): системный резолвер.
pub fn system(name: &str) -> Answer {
    let t0 = Instant::now();
    match (name, 443u16).to_socket_addrs() {
        Ok(addrs) => {
            let mut ips: Vec<String> = Vec::new();
            for a in addrs {
                if let IpAddr::V4(v4) = a.ip() {
                    let s = v4.to_string();
                    if !ips.contains(&s) {
                        ips.push(s);
                    }
                }
            }
            // только IPv6 — для запроса AF_INET это «нет данных»
            let rcode = if ips.is_empty() { 3 } else { 0 };
            Answer { ips, rcode: Some(rcode), ms: Some(ms_since(t0)), error: None }
        }
        Err(e) if matches!(e.raw_os_error(), Some(WSAHOST_NOT_FOUND | WSANO_DATA)) => {
            Answer { rcode: Some(3), ms: Some(ms_since(t0)), ..Default::default() }
        }
        Err(e) => Answer::err(&cut(&e.to_string(), 120)),
    }
}

/// Настоящий адрес домена. VPN в режиме FakeIP отдаёт вместо него свой 198.18.x.x — тогда спрашиваем по DoH.
pub fn real_ipv4(name: &str) -> Option<Ipv4Addr> {
    real_ipv4_with(name, &Net)
}

fn real_ipv4_with(name: &str, t: &dyn Transport) -> Option<Ipv4Addr> {
    let pick = |a: Answer| a.ips.iter().filter(|ip| real(ip)).find_map(|ip| ip.parse().ok());
    pick(t.system(name)).or_else(|| DOH_SERVERS.iter().filter(|s| s.truth).find_map(|s| pick(t.doh(s.addr, name))))
}

// ---------- анализ ----------

/// адреса, которые никогда не «правда»: FakeIP VPN-клиентов, частные сети, 0.0.0.0
const JUNK: [([u8; 4], u8); 7] = [
    ([198, 18, 0, 0], 15),
    ([0, 0, 0, 0], 8),
    ([127, 0, 0, 0], 8),
    ([10, 0, 0, 0], 8),
    ([172, 16, 0, 0], 12),
    ([192, 168, 0, 0], 16),
    ([100, 64, 0, 0], 10),
];

fn in_net(ip: Ipv4Addr, net: [u8; 4], prefix: u8) -> bool {
    let mask = if prefix == 0 { 0 } else { u32::MAX << (32 - prefix) };
    u32::from(ip) & mask == u32::from(Ipv4Addr::from(net)) & mask
}

fn real(ip: &str) -> bool {
    match ip.parse::<IpAddr>() {
        Ok(IpAddr::V4(a)) => !JUNK.iter().any(|&(n, p)| in_net(a, n, p)),
        Ok(IpAddr::V6(_)) => true,
        Err(_) => false,
    }
}

/// так отвечают VPN-клиенты в режиме FakeIP (sing-box, Clash)
fn fakeip(ip: &str) -> bool {
    matches!(ip.parse::<IpAddr>(), Ok(IpAddr::V4(a)) if in_net(a, [198, 18, 0, 0], 15))
}

fn net24(ip: &str) -> String {
    match ip.parse::<Ipv4Addr>() {
        Ok(a) => {
            let o = a.octets();
            format!("{}.{}.{}.0/24", o[0], o[1], o[2])
        }
        Err(_) => format!("{ip}/24"),
    }
}

/// что считаем вмешательством: однозначные признаки. «Другой адрес» сам по себе — не подмена (CDN)
const SUBST: [&str; 4] = ["nxdomain", "empty", "junk", "stub"];

/// ok | other | nxdomain | empty | junk | fakeip | refused | timeout | unknown (стаб уточняется позже).
fn verdict(a: &Answer, truth: &BTreeSet<String>) -> &'static str {
    let Some(rcode) = a.rcode else { return "timeout" };
    if rcode == 3 {
        return if truth.is_empty() { "ok" } else { "nxdomain" };
    }
    if rcode != 0 {
        return "refused";
    }
    if a.ips.is_empty() {
        return if truth.is_empty() { "ok" } else { "empty" };
    }
    if a.ips.iter().all(|ip| fakeip(ip)) {
        return "fakeip"; // это VPN на компьютере подставил свой адрес, а не провайдер
    }
    if !a.ips.iter().any(|ip| real(ip)) {
        return "junk"; // 0.0.0.0, 127.0.0.1, частные адреса
    }
    if truth.is_empty() {
        return "unknown";
    }
    if a.ips.iter().any(|ip| truth.contains(ip)) { "ok" } else { "other" }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DomainAnswer {
    pub verdict: String,
    pub ips: Vec<String>,
    pub ms: Option<u64>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Row {
    /// system | udp | doh | dot
    pub kind: String,
    pub addr: String,
    pub name: String,
    pub ru: bool,
    pub truth_source: bool,
    pub rewrites: bool,
    pub alive: bool,
    pub ms: Option<u64>,
    pub domains: BTreeMap<String, DomainAnswer>,
    #[serde(default)]
    pub substituted: Vec<String>,
    #[serde(default)]
    pub differs: Vec<String>,
    #[serde(default)]
    pub egress: Option<String>,
    #[serde(default)]
    pub hijacked: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WorkingEnc {
    pub kind: String,
    pub addr: String,
    pub name: String,
    pub ms: Option<u64>,
    pub rewrites: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Hijack {
    pub net: String,
    pub names: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Report {
    /// offline | fakeip | system | udp | clean
    pub verdict: String,
    pub blocked: Vec<String>,
    pub control: Vec<String>,
    pub truth: BTreeMap<String, Vec<String>>,
    pub no_truth: Vec<String>,
    pub system: Row,
    pub udp: Vec<Row>,
    pub encrypted: Vec<Row>,
    pub working_encrypted: Vec<WorkingEnc>,
    pub foreign_substituted: Vec<String>,
    pub stubs: Vec<String>,
    pub hijack: Vec<Hijack>,
    pub ms: u64,
    pub checked_at: f64,
}

/// (вид, сервер, домен)
type Key = (&'static str, &'static str, String);

struct Task<'a> {
    kind: &'static str,
    addr: &'static str,
    names: &'a [String],
}

fn ask(t: &dyn Transport, kind: &str, addr: &str, d: &str) -> Answer {
    match kind {
        "system" => t.system(d),
        "doh" => t.doh(addr, d),
        "dot" => t.dot(addr, d),
        _ => t.udp(addr, d), // udp и whoami
    }
}

/// К одному серверу — по очереди. Контрольные домены первыми: молчит на них — сервер мёртв, дальше не ждём.
fn one_server(t: &dyn Transport, task: &Task) -> Vec<(Key, Answer)> {
    let mut out: Vec<(Key, Answer)> = Vec::with_capacity(task.names.len());
    for d in task.names {
        let controls: Vec<&Answer> = CONTROL_DOMAINS
            .iter()
            .filter_map(|c| out.iter().find(|(k, _)| k.2 == *c).map(|(_, a)| a))
            .collect();
        let a = if !CONTROL_DOMAINS.contains(&d.as_str())
            && controls.len() == CONTROL_DOMAINS.len()
            && !controls.iter().any(|a| a.ok())
        {
            Answer::err("сервер не отвечает")
        } else {
            let mut a = ask(t, task.kind, task.addr, d);
            if !a.ok() && matches!(task.kind, "udp" | "system") {
                // UDP теряется — «молчит на запрещённое» засчитываем только со второй попытки
                a = ask(t, task.kind, task.addr, d);
            }
            a
        };
        out.push(((task.kind, task.addr, d.clone()), a));
    }
    out
}

/// Разные серверы — параллельно, не больше PARALLEL потоков с маленьким стеком, только на время проверки.
fn run_tasks(t: &dyn Transport, tasks: &[Task]) -> HashMap<Key, Answer> {
    let next = AtomicUsize::new(0);
    let out: Mutex<HashMap<Key, Answer>> = Mutex::new(HashMap::new());
    let work = || loop {
        let i = next.fetch_add(1, Ordering::Relaxed);
        let Some(task) = tasks.get(i) else { break };
        let part = one_server(t, task);
        out.lock().unwrap_or_else(|e| e.into_inner()).extend(part);
    };
    std::thread::scope(|s| {
        let mut spawned = 0;
        for i in 0..PARALLEL.min(tasks.len()) {
            let b = std::thread::Builder::new().name(format!("dns-{i}")).stack_size(STACK);
            if b.spawn_scoped(s, work).is_ok() {
                spawned += 1;
            }
        }
        if spawned == 0 {
            work();
        }
    });
    out.into_inner().unwrap_or_else(|e| e.into_inner())
}

/// Полная проверка через сеть (несколько секунд). extra — свои домены к стандартным.
pub fn run(extra: &[String]) -> Report {
    run_with(extra, &Net)
}

pub fn run_with(extra: &[String], t: &dyn Transport) -> Report {
    let t0 = Instant::now();
    let mut blocked: Vec<String> = Vec::new();
    let extra_clean = extra.iter().map(|d| d.trim().to_lowercase()).filter(|d| !d.is_empty());
    for d in BLOCKED_DOMAINS.iter().map(|d| d.to_string()).chain(extra_clean) {
        if !blocked.contains(&d) {
            blocked.push(d);
        }
    }
    let mut domains = blocked.clone();
    domains.extend(CONTROL_DOMAINS.iter().filter(|d| !blocked.iter().any(|b| b == *d)).map(|d| d.to_string()));
    let mut order: Vec<String> = CONTROL_DOMAINS.iter().map(|d| d.to_string()).collect();
    order.extend(domains.iter().filter(|d| !CONTROL_DOMAINS.contains(&d.as_str())).cloned());
    let whoami = [WHOAMI.to_owned()];

    let groups: [(&'static str, &[Server]); 3] = [("udp", &UDP_SERVERS), ("doh", &DOH_SERVERS), ("dot", &DOT_SERVERS)];
    let mut tasks = vec![Task { kind: "system", addr: "", names: &domains }];
    for (kind, servers) in groups {
        for s in servers {
            tasks.push(Task { kind, addr: s.addr, names: &order });
        }
    }
    for s in &UDP_SERVERS {
        tasks.push(Task { kind: "whoami", addr: s.addr, names: &whoami });
    }
    let answers = run_tasks(t, &tasks);
    let get = |kind: &'static str, addr: &'static str, d: &str| -> Answer {
        answers.get(&(kind, addr, d.to_owned())).cloned().unwrap_or_else(|| Answer::err("нет ответа"))
    };

    let truth_src: Vec<(&str, &str)> = groups[1..]
        .iter()
        .flat_map(|(kind, servers)| servers.iter().filter(|s| s.truth).map(move |s| (*kind, s.addr)))
        .collect();
    let mut truth: BTreeMap<String, BTreeSet<String>> = domains.iter().map(|d| (d.clone(), BTreeSet::new())).collect();
    for ((kind, addr, d), a) in &answers {
        if truth_src.contains(&(*kind, *addr)) {
            if let Some(set) = truth.get_mut(d) {
                set.extend(a.ips.iter().filter(|ip| real(ip)).cloned());
            }
        }
    }

    let row = |kind: &'static str, s: Option<&Server>| -> Row {
        let addr = s.map_or("", |s| s.addr);
        let mut res = BTreeMap::new();
        for d in &domains {
            let a = get(kind, addr, d);
            res.insert(
                d.clone(),
                DomainAnswer {
                    verdict: verdict(&a, &truth[d]).into(),
                    ips: a.ips.iter().take(4).cloned().collect(),
                    ms: a.ms,
                    error: a.error.clone(),
                },
            );
        }
        let alive = CONTROL_DOMAINS.iter().any(|d| {
            let a = get(kind, addr, d);
            a.rcode == Some(0) && !a.ips.is_empty()
        });
        let ms = CONTROL_DOMAINS.iter().filter_map(|d| res[*d].ms).min();
        Row {
            kind: kind.into(),
            addr: addr.into(),
            name: s.map_or("Системный DNS Windows", |s| s.name).into(),
            ru: s.is_some_and(|s| s.ru),
            truth_source: s.is_some_and(|s| s.truth && kind != "udp"),
            // сам отдаёт свои адреса вместо заблокированных — так задумано
            rewrites: s.is_some_and(|s| !s.truth),
            alive,
            ms,
            domains: res,
            ..Default::default()
        }
    };

    let mut system_row = row("system", None);
    let mut udp_rows: Vec<Row> = UDP_SERVERS.iter().map(|s| row("udp", Some(s))).collect();
    let mut enc_rows: Vec<Row> =
        groups[1..].iter().flat_map(|(kind, servers)| servers.iter().map(|s| row(kind, Some(s)))).collect();

    // заглушка: один и тот же «чужой» адрес у разных запрещённых доменов
    let mut seen: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
    for r in std::iter::once(&system_row).chain(udp_rows.iter()) {
        for d in &blocked {
            let v = &r.domains[d];
            if v.verdict == "other" {
                for ip in &v.ips {
                    seen.entry(ip.clone()).or_default().insert(d);
                }
            }
        }
    }
    let stubs: Vec<String> = seen.iter().filter(|(_, ds)| ds.len() >= 2).map(|(ip, _)| ip.clone()).collect();

    for r in std::iter::once(&mut system_row).chain(udp_rows.iter_mut()).chain(enc_rows.iter_mut()) {
        for d in &blocked {
            let v = r.domains.get_mut(d).expect("домен есть в строке");
            if v.verdict == "other" && v.ips.iter().any(|ip| stubs.contains(ip)) {
                v.verdict = "stub".into();
            }
        }
        let mut subst: Vec<String> = if r.rewrites {
            Vec::new()
        } else {
            blocked.iter().filter(|d| SUBST.contains(&r.domains[*d].verdict.as_str())).cloned().collect()
        };
        // сервер жив, а на запрещённое молчит — тоже вмешательство (так ведут себя ТСПУ).
        // Только для открытого DNS: шифрованный провайдер не читает, обрыв там — сбой сервера
        if r.alive && (r.kind == "system" || r.kind == "udp") {
            subst.extend(blocked.iter().filter(|d| r.domains[*d].verdict == "timeout").cloned());
        }
        r.substituted = subst;
        r.differs = blocked.iter().filter(|d| r.domains[*d].verdict == "other").cloned().collect();
    }

    // перехват: серверы разных организаций отвечают из одной сети /24
    let mut egress: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
    let mut who: Vec<(&str, String)> = Vec::new();
    for s in &UDP_SERVERS {
        let a = get("whoami", s.addr, WHOAMI);
        if let Some(ip) = a.ips.first().filter(|ip| real(ip)) {
            who.push((s.addr, ip.clone()));
            egress.entry(net24(ip)).or_default().insert(s.op());
        }
    }
    let hijack_nets: BTreeSet<String> = egress.into_iter().filter(|(_, ops)| ops.len() >= 2).map(|(n, _)| n).collect();
    let name_of = |addr: &str| UDP_SERVERS.iter().find(|s| s.addr == addr).map_or("", |s| s.name);
    let hijack: Vec<Hijack> = hijack_nets
        .iter()
        .map(|n| {
            let mut names: Vec<String> =
                who.iter().filter(|(_, ip)| net24(ip) == *n).map(|(a, _)| name_of(a).to_owned()).collect();
            names.sort();
            Hijack { net: n.clone(), names }
        })
        .collect();
    for r in &mut udp_rows {
        r.egress = who.iter().find(|(a, _)| *a == r.addr).map(|(_, ip)| ip.clone());
        r.hijacked = r.egress.as_deref().is_some_and(|ip| hijack_nets.contains(&net24(ip)));
    }

    let working_enc: Vec<WorkingEnc> = enc_rows
        .iter()
        .filter(|r| r.alive && r.substituted.is_empty())
        .map(|r| WorkingEnc { kind: r.kind.clone(), addr: r.addr.clone(), name: r.name.clone(), ms: r.ms, rewrites: r.rewrites })
        .collect();
    let foreign_subst: Vec<String> =
        udp_rows.iter().filter(|r| !r.substituted.is_empty() && !r.ru).map(|r| r.name.clone()).collect();
    let is_fakeip = domains.iter().any(|d| system_row.domains[d].verdict == "fakeip");
    let verdict = if !system_row.alive && !udp_rows.iter().chain(enc_rows.iter()).any(|r| r.alive) {
        "offline" // не ответил никто — сравнивать нечего, «чисто» тут было бы неправдой
    } else if is_fakeip {
        "fakeip" // запущен VPN-клиент с FakeIP: системный DNS проверить нельзя
    } else if !system_row.substituted.is_empty() {
        "system" // ваш DNS отдаёт неправду — сайты не откроются при любой стратегии
    } else if !hijack.is_empty() || !foreign_subst.is_empty() {
        "udp" // ваш DNS честный, но обычные запросы к публичным DNS провайдер портит
    } else {
        "clean"
    };
    let no_truth = blocked.iter().filter(|d| truth[*d].is_empty()).cloned().collect();
    Report {
        verdict: verdict.into(),
        control: CONTROL_DOMAINS.iter().map(|d| d.to_string()).collect(),
        truth: truth.into_iter().map(|(d, v)| (d, v.into_iter().collect())).collect(),
        no_truth,
        blocked,
        system: system_row,
        udp: udp_rows,
        encrypted: enc_rows,
        working_encrypted: working_enc,
        foreign_substituted: foreign_subst,
        stubs,
        hijack,
        ms: ms_since(t0),
        checked_at: super::now(),
    }
}

// ---------- последний результат ----------

fn last_file() -> PathBuf {
    super::settings::data_dir().join("dns-last.json")
}

fn save_to(path: &Path, r: &Report) -> super::Res<()> {
    super::settings::write_text_atomic(path, &serde_json::to_string(r)?)
}

fn load_from(path: &Path) -> Option<Report> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()
}

pub fn save_last(r: &Report) {
    let _ = save_to(&last_file(), r);
}

pub fn load_last() -> Option<Report> {
    load_from(&last_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    const STUB: &str = "195.208.1.1";

    fn real_ips(d: &str) -> Option<&'static [&'static str]> {
        Some(match d {
            "rutor.info" => &["193.46.255.29"],
            "flibusta.is" => &["179.43.150.83"],
            "rezka.ag" => &["179.43.189.162"],
            "clubtone.do.am" => &["185.86.95.62"],
            "vk.ru" => &["87.240.132.72"],
            "gosuslugi.ru" => &["213.59.253.7"],
            "cdn.example" => &["104.21.30.148"],
            _ => return None,
        })
    }

    fn ans(ips: &[&str], rcode: Option<u16>) -> Answer {
        Answer { ips: ips.iter().map(|s| s.to_string()).collect(), rcode, ms: None, error: None }
    }

    fn honest(d: &str) -> Answer {
        match real_ips(d) {
            Some(ips) => Answer { ms: Some(10), ..ans(ips, Some(0)) },
            None => Answer { ms: Some(10), ..ans(&[], Some(3)) },
        }
    }

    type F1 = Box<dyn Fn(&str) -> Option<Answer> + Sync>;
    type F2 = Box<dyn Fn(&str, &str) -> Option<Answer> + Sync>;

    /// Поддельная сеть. Каждая функция возвращает Answer или None (тогда честный ответ).
    #[derive(Default)]
    struct Fake {
        system: Option<F1>,
        udp: Option<F2>,
        doh: Option<F2>,
        whoami: Vec<(&'static str, &'static str)>,
        dead: bool,
    }

    impl Transport for Fake {
        fn udp(&self, server: &str, d: &str) -> Answer {
            if self.dead {
                return Answer::err("нет ответа");
            }
            if d == WHOAMI {
                // у каждого сервера по умолчанию своя сеть ответа — перехвата нет
                let i = UDP_SERVERS.iter().position(|s| s.addr == server).unwrap();
                let ip = self.whoami.iter().find(|(s, _)| *s == server).map_or(format!("198.51.{i}.1"), |(_, ip)| ip.to_string());
                return Answer { ips: vec![ip], rcode: Some(0), ..Default::default() };
            }
            self.udp.as_ref().and_then(|f| f(server, d)).unwrap_or_else(|| honest(d))
        }
        fn doh(&self, url: &str, d: &str) -> Answer {
            if self.dead {
                return Answer::err("нет ответа");
            }
            self.doh.as_ref().and_then(|f| f(url, d)).unwrap_or_else(|| honest(d))
        }
        fn dot(&self, _host: &str, d: &str) -> Answer {
            if self.dead {
                return Answer::err("нет ответа");
            }
            honest(d)
        }
        fn system(&self, d: &str) -> Answer {
            if self.dead {
                return Answer::err("нет ответа");
            }
            self.system.as_ref().and_then(|f| f(d)).unwrap_or_else(|| honest(d))
        }
    }

    fn run(f: Fake) -> Report {
        run_with(&[], &f)
    }

    /// VPN с FakeIP подставляет свой адрес, первый DoH-сервер не открывается — настоящий адрес всё равно находим.
    #[test]
    fn real_address_behind_fakeip() {
        let f = Fake {
            system: Some(Box::new(|_| Some(ans(&["198.18.0.7"], Some(0))))),
            doh: Some(Box::new(|url, _| Some(if url.contains("1.1.1.1") { Answer::err("нет ответа") } else { ans(&["203.0.113.9"], Some(0)) }))),
            ..Default::default()
        };
        assert_eq!(real_ipv4_with("beacon.example", &f), Some(Ipv4Addr::new(203, 0, 113, 9)));
        assert_eq!(real_ipv4_with("beacon.example", &Fake { dead: true, ..Default::default() }), None);
    }

    #[test]
    fn clean() {
        let r = run(Fake::default());
        assert_eq!(r.verdict, "clean");
        assert!(r.stubs.is_empty());
        assert!(r.udp.iter().all(|row| row.alive));
    }

    #[test]
    fn system_stub_detected() {
        let r = run(Fake {
            system: Some(Box::new(|d| BLOCKED_DOMAINS.contains(&d).then(|| ans(&[STUB], Some(0))))),
            ..Default::default()
        });
        assert_eq!(r.verdict, "system");
        assert_eq!(r.stubs, vec![STUB]);
        let mut s = r.system.substituted.clone();
        s.sort();
        let mut want: Vec<String> = BLOCKED_DOMAINS.iter().map(|d| d.to_string()).collect();
        want.sort();
        assert_eq!(s, want);
        assert_eq!(r.system.domains["rutor.info"].verdict, "stub");
    }

    #[test]
    fn cdn_address_is_not_substitution() {
        // другой адрес у одного домена (CDN, геобалансировка) — «отличается», но не подмена
        let f = Fake {
            system: Some(Box::new(|d| (d == "cdn.example").then(|| ans(&["104.21.99.99"], Some(0))))),
            ..Default::default()
        };
        let r = run_with(&["cdn.example".to_owned()], &f);
        assert_eq!(r.verdict, "clean");
        assert_eq!(r.system.differs, vec!["cdn.example"]);
        assert!(r.system.substituted.is_empty());
    }

    #[test]
    fn nxdomain_and_silence_on_blocked() {
        let r = run(Fake {
            udp: Some(Box::new(|s, d| match (s, d) {
                ("8.8.8.8", "rutor.info") => Some(ans(&[], Some(3))),
                // сервер жив, а на запрещённое молчит
                ("8.8.8.8", "flibusta.is") => Some(Answer::err("нет ответа")),
                _ => None,
            })),
            ..Default::default()
        });
        let google = r.udp.iter().find(|x| x.addr == "8.8.8.8").unwrap();
        assert_eq!(google.substituted, vec!["rutor.info", "flibusta.is"]);
        assert_eq!(r.verdict, "udp");
        assert_eq!(r.foreign_substituted, vec!["Google"]);
    }

    #[test]
    fn russian_resolver_blocking_is_expected() {
        let r = run(Fake {
            udp: Some(Box::new(|s, d| (s == "62.76.62.76" && BLOCKED_DOMAINS.contains(&d)).then(|| ans(&[], Some(3))))),
            ..Default::default()
        });
        assert_eq!(r.verdict, "clean"); // MSK-IX по закону обязан — это не провайдер портит
        assert!(!r.udp.iter().find(|x| x.name == "MSK-IX").unwrap().substituted.is_empty());
    }

    #[test]
    fn hijack_by_shared_egress() {
        // частный адрес — не в счёт
        let r = run(Fake { whoami: vec![("8.8.8.8", "10.1.1.5"), ("1.1.1.1", "10.1.1.7")], ..Default::default() });
        assert!(r.hijack.is_empty());
        let r = run(Fake {
            whoami: vec![("8.8.8.8", "91.100.1.5"), ("1.1.1.1", "91.100.1.7"), ("9.9.9.9", "91.100.1.9")],
            ..Default::default()
        });
        assert_eq!(
            r.hijack,
            vec![Hijack { net: "91.100.1.0/24".into(), names: vec!["Cloudflare".into(), "Google".into(), "Quad9".into()] }]
        );
        assert!(r.udp.iter().find(|x| x.addr == "8.8.8.8").unwrap().hijacked);
        assert_eq!(r.verdict, "udp");
    }

    #[test]
    fn same_operator_is_not_hijack() {
        // MSK-IX и НСДИ — одна организация
        let r = run(Fake { whoami: vec![("62.76.62.76", "193.232.93.61"), ("195.208.4.1", "193.232.93.52")], ..Default::default() });
        assert!(r.hijack.is_empty());
    }

    #[test]
    fn rewriting_doh_not_in_truth() {
        // Comss.one отдаёт свой прокси — это не «правда» и не подмена
        let r = run(Fake {
            doh: Some(Box::new(|u, d| (u.contains("comss") && d == "rutor.info").then(|| ans(&["83.220.169.155"], Some(0))))),
            ..Default::default()
        });
        assert!(!r.truth["rutor.info"].contains(&"83.220.169.155".to_owned()));
        let comss = r.encrypted.iter().find(|x| x.kind == "doh" && x.addr.contains("comss")).unwrap();
        assert!(comss.substituted.is_empty());
        assert!(r.working_encrypted.iter().any(|w| w.name == "Comss.one"));
    }

    #[test]
    fn dead_doh_not_recommended() {
        let r = run(Fake {
            doh: Some(Box::new(|u, _| u.contains("dns.google").then(|| Answer::err("нет ответа")))),
            ..Default::default()
        });
        let names: Vec<(&str, &str)> = r.working_encrypted.iter().map(|w| (w.kind.as_str(), w.name.as_str())).collect();
        assert!(!names.contains(&("doh", "Google")));
        assert!(names.contains(&("dot", "Google")));
    }

    #[test]
    fn wire_format_roundtrip() {
        let q = build_query("rutor.info", Some(7)).unwrap();
        // ответ: тот же вопрос + A-запись через указатель на имя
        let mut a = vec![0, 7, 0x81, 0x80, 0, 1, 0, 1, 0, 0, 0, 0];
        a.extend_from_slice(&q[12..]);
        a.extend_from_slice(&[0xc0, 0x0c, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 193, 46, 255, 29]);
        assert_eq!(parse_answer(&a), Ok((0, vec!["193.46.255.29".to_owned()])));
        assert!(parse_answer(b"\0\0").is_err());
        assert!(parse_answer(&a[..a.len() - 2]).is_err());
    }

    #[test]
    fn idna_names() {
        assert_eq!(punycode("пример").as_deref(), Some("e1afmkfd"));
        assert_eq!(punycode("рф").as_deref(), Some("p1ai"));
        let q = build_query("пример.рф", Some(1)).unwrap();
        assert!(q.windows(4).any(|w| w == b"xn--"));
        assert!(build_query("a..b", Some(1)).is_err());
    }

    #[test]
    fn dechunk_works() {
        assert_eq!(dechunk(b"3\r\nabc\r\n2;x=1\r\nde\r\n0\r\n\r\n").as_deref(), Some(&b"abcde"[..]));
        assert_eq!(dechunk(b"zz\r\n"), None);
    }

    #[test]
    fn url_split() {
        assert_eq!(split_url("https://1.1.1.1/dns-query"), Some(("1.1.1.1".into(), 443, "1.1.1.1".into(), "/dns-query".into())));
        assert_eq!(split_url("https://h:8443/q"), Some(("h".into(), 8443, "h:8443".into(), "/q".into())));
    }

    #[test]
    fn offline_is_not_clean() {
        assert_eq!(run(Fake { dead: true, ..Default::default() }).verdict, "offline");
    }

    #[test]
    fn vpn_fakeip_is_not_isp_substitution() {
        let r = run(Fake { system: Some(Box::new(|_| Some(ans(&["198.18.0.7"], Some(0))))), ..Default::default() });
        assert_eq!(r.verdict, "fakeip");
        assert!(r.system.substituted.is_empty());
    }

    #[test]
    fn last_report_roundtrip_and_python_format() {
        let dir = std::env::temp_dir().join(format!("pipo-dns-{}-{}", std::process::id(), super::super::now()));
        let p = dir.join("dns-last.json");
        let mut r = run(Fake::default());
        // текущее время с долями секунды serde_json читает обратно не всегда до последнего бита
        r.checked_at = 1765000000.5;
        save_to(&p, &r).unwrap();
        assert_eq!(load_from(&p), Some(r));
        // файл прежней версии: у строк system/encrypted нет egress/hijacked
        let row = r#"{"kind":"system","addr":"","name":"x","ru":false,"truth_source":false,"rewrites":false,
            "alive":true,"ms":null,"domains":{"vk.ru":{"verdict":"ok","ips":["1.2.3.4"],"ms":5,"error":null}},
            "substituted":[],"differs":[]}"#;
        let py = format!(
            r#"{{"verdict":"clean","blocked":[],"control":["vk.ru"],"truth":{{}},"no_truth":[],"system":{row},
            "udp":[],"encrypted":[{row}],"working_encrypted":[],"foreign_substituted":[],"stubs":[],"hijack":[],
            "ms":12,"checked_at":1765000000.5}}"#
        );
        std::fs::write(&p, py).unwrap();
        let r = load_from(&p).unwrap();
        assert_eq!(r.system.domains["vk.ru"].ms, Some(5));
        assert!(!r.encrypted[0].hijacked);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Ручная проверка с сетью: cargo test core::dnscheck -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_run() {
        let r = super::run(&[]);
        println!("{}", serde_json::to_string_pretty(&r).unwrap());
        assert_ne!(r.verdict, "offline");
        assert!(r.encrypted.iter().any(|x| x.alive));
    }
}

//! Подбор стратегии: по очереди запускаем каждую стратегию и проверяем цели (curl.exe, TCP, ping).
//! data\scan-last.json — сериализация ScanResult с теми же именами полей, что у Python-версии.
//!
//! Методика повторяет официальный тестер Flowseal (utils/test zapret.ps1):
//!   * сайт — curl HEAD по HTTPS отдельно с TLS 1.2 и TLS 1.3 (curl из Windows 10 его не умеет, там
//!     такой запрос делает сама программа); ошибка сертификата = подмена (блокировка), а не «работает».
//!     Если сайт ответил — ещё POST 64 КБ на него же: ТСПУ часто пропускает рукопожатие и короткий
//!     ответ, но замораживает соединение после 16–20 КБ;
//!   * сверх тестера — рукопожатие размером как у браузера: у curl оно короче, и стратегия, быстрая
//!     для curl, в браузере может зависать. Не прошло — сайт открыт наполовину;
//!   * «16–20 КБ» — набор hyperion-cs/dpi-checkers: POST 64 КБ; отправили, а в ответ ничего
//!     до таймаута — характерная заморозка соединения DPI;
//!   * IP/подсеть игры — TCP-подключение к порту + ping.
//! Сначала прогон без запрета (базовая линия). На время подбора IPSet переводится в «Все».

use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::jobs::{Job, Output};
use super::zapret::Tricks;
use super::{net, settings, split, suspend, winutil, zapret, Error, Res};
use crate::bail;

pub const DPI_SUITE_URL: &str = "https://hyperion-cs.github.io/dpi-checkers/ru/tcp-16-20/suite.v2.json";
pub const URL_TIMEOUT: u64 = 4;
/// Из них на подключение вместе с рукопожатием.
const CONNECT_TIMEOUT: u64 = 2;
pub const DPI_TIMEOUT: u64 = 5;
pub const DPI_BYTES: usize = 65536;
pub const PARALLEL: usize = 12;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Target {
    pub id: String,
    pub name: String,
    /// url | ip | dpi
    pub kind: String,
    pub group: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckRes {
    pub score: f64,
    pub detail: String,
    pub ms: u64,
    /// время установки TLS-соединения (мс) — задержка, которую добавляет стратегия
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lat: Option<u64>,
}

/// Так в detail записана версия TLS, которую не поддержал сервер. До 0.6.4 включительно на Windows 10 так
/// записывали и отказ самой curl.
const UNSUPPORTED: &str = "не поддерживается";
/// Часть балла за такую версию: стратегия тут ни при чём. За версию, по которой сайт открылся, — вдвое больше.
const UNSUPPORTED_SCORE: f64 = 0.25;

impl CheckRes {
    /// Сайт открылся хоть по одной версии TLS, а не набрал балл одними неподдержанными.
    fn opened(&self) -> bool {
        self.score > UNSUPPORTED_SCORE * self.detail.matches(UNSUPPORTED).count() as f64
    }

    /// Сайт открылся и curl по всем версиям TLS, какие умеет сам, и браузеру.
    pub fn whole(&self) -> bool {
        self.points() >= 1.0 - UNSUPPORTED_SCORE
    }

    /// curl сайт открыл, а браузер бы не дождался: рукопожатие его размера не прошло или тянулось
    /// HELLO_TIMEOUT_MS и дольше.
    pub fn stuck(&self) -> bool {
        self.opened() && self.lat.is_some_and(|ms| ms >= HELLO_TIMEOUT_MS)
    }

    /// Балл цели в «Подборе»: curl не открыла — ноль, открыла, а браузер бы не дождался — половина. Поле score
    /// остаётся сырым замером: по нему и lat считает «Эволюция», а за зависший сайт берёт latency_penalty.
    pub fn points(&self) -> f64 {
        if !self.opened() {
            0.0
        } else if self.stuck() {
            self.score / 2.0
        } else {
            self.score
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Row {
    pub strategy: String,
    /// pending | running | done | failed | skipped
    pub state: String,
    #[serde(default)]
    pub results: BTreeMap<String, CheckRes>,
    #[serde(default)]
    pub score: f64,
    #[serde(default)]
    pub ms: Option<u64>,
    #[serde(default)]
    pub error: Option<String>,
    /// ideal | slow | partial | broken | failed
    #[serde(default)]
    pub grade: Option<String>,
    #[serde(default)]
    pub of: Option<usize>,
    #[serde(default)]
    pub fixed: Option<usize>,
    #[serde(default)]
    pub broke: Option<usize>,
    #[serde(default)]
    pub avg_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Meta {
    pub cap: f64,
    /// dead | open | blocked
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ScanResult {
    pub targets: Vec<Target>,
    #[serde(default)]
    pub baseline: BTreeMap<String, CheckRes>,
    pub rows: Vec<Row>,
    #[serde(default)]
    pub best: Option<String>,
    #[serde(default)]
    pub meta: BTreeMap<String, Meta>,
    #[serde(default)]
    pub counted: usize,
    #[serde(default)]
    pub blocked: usize,
    #[serde(default)]
    pub finished_at: Option<f64>,
}

pub fn target(id: &str, name: &str, kind: &str, group: &str) -> Target {
    Target { id: id.into(), name: name.into(), kind: kind.into(), group: group.into(), url: None, host: None, port: None, about: None }
}

// ---------- мелочи, общие с evolve ----------

/// round(x, n) как в Python: точное двоичное значение, половина — к чётному.
pub(crate) fn py_round(x: f64, digits: usize) -> f64 {
    format!("{x:.digits$}").parse().unwrap_or(x)
}

/// round(x) как в Python — к ближайшему целому, половина — к чётному.
pub(crate) fn py_round_int(x: f64) -> u64 {
    py_round(x.max(0.0), 0) as u64
}

/// Число как `{:g}` в Python (баллы уже округлены до сотых).
pub(crate) fn fmt_g(x: f64) -> String {
    if x.fract() == 0.0 && x.abs() < 1e15 {
        format!("{}", x as i64)
    } else {
        format!("{x}")
    }
}

/// Первые n символов (не байтов) — как s[:n] в Python.
pub(crate) fn head(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

fn ms_since(t0: Instant) -> u64 {
    py_round_int(t0.elapsed().as_secs_f64() * 1000.0)
}

// ---------- цели ----------

/// `Name = "значение"` (как ^\s*(\w+)\s*=\s*"(.+)"\s*$) → (имя, значение).
fn parse_assignment(line: &str) -> Option<(&str, &str)> {
    let (left, right) = line.split_once('=')?;
    let name = left.trim();
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    let right = right.trim();
    let val = right.strip_prefix('"')?.strip_suffix('"')?;
    if val.is_empty() {
        return None;
    }
    Some((name, val))
}

/// utils\targets.txt из основной папки (сборка Flowseal): Name = "https://…" или "PING:1.2.3.4".
fn parse_targets_txt(text: &str) -> Vec<Target> {
    let mut out = Vec::new();
    let mut group = "Flowseal".to_string();
    for line in text.lines() {
        if line.starts_with("###") {
            let g = line.trim_matches(|c| c == '#' || c == ' ').trim();
            if !g.is_empty() {
                group = g.to_string();
            }
            continue;
        }
        let Some((name, val)) = parse_assignment(line) else { continue };
        let id = format!("ft-{name}");
        let is_ping = val.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("PING:"));
        if is_ping {
            let mut t = target(&id, name, "ip", &group);
            t.host = Some(val[5..].trim().to_string());
            out.push(t);
        } else {
            let mut t = target(&id, name, "url", &group);
            t.url = Some(val.to_string());
            out.push(t);
        }
    }
    out
}

/// Цели Flowseal (utils\targets.txt) + адреса игровых профилей.
///
/// Для игр берём только хосты, которые точно отвечают (probe в каталоге пресетов): голые домены
/// часто не открываются сами по себе. Игровой UDP так не проверить — только сайт, лаунчер и API.
pub fn available_targets(zdir: &Path) -> Vec<Target> {
    let mut targets = match settings::read_text(&zdir.join("utils").join("targets.txt")) {
        Ok(text) => parse_targets_txt(&text),
        Err(_) => Vec::new(),
    };
    for t in &mut targets {
        t.about = Some(format!("{} · utils\\targets.txt сборки", t.group));
    }
    if let Ok(snap) = split::snapshot(zdir) {
        for pv in &snap.profiles {
            let p = &pv.profile;
            let group = format!("Игра: {}", p.name);
            let preset = p.preset.as_deref().and_then(super::presets::get);
            let hosts: Vec<String> = match preset {
                Some(pr) if !pr.probe.is_empty() => pr.probe.iter().map(|s| s.to_string()).collect(),
                _ => p.domains.clone(),
            };
            for h in hosts {
                let mut t = target(&format!("g-{}-{h}", p.id), &h, "url", &group);
                t.url = Some(format!("https://{h}"));
                t.about = Some(format!("{} · сайт, лаунчер или API", p.name));
                targets.push(t);
            }
        }
    }
    targets
}

fn all_digits(s: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit())
}

/// IPv4[:порт] или [IPv6][:порт] — (адрес, порт). Как два regex в Python.
fn split_ip_port(s: &str) -> Option<(&str, Option<&str>)> {
    let (host, port) = if let Some(rest) = s.strip_prefix('[') {
        let (h, tail) = rest.split_once(']')?;
        if h.is_empty() || !h.bytes().all(|b| b.is_ascii_hexdigit() || b == b':') {
            return None;
        }
        (h, tail)
    } else {
        let end = s.find(':').unwrap_or(s.len());
        let h = &s[..end];
        let parts: Vec<&str> = h.split('.').collect();
        if parts.len() != 4 || !parts.iter().all(|p| all_digits(p, 1, 3)) {
            return None;
        }
        (h, &s[end..])
    };
    if port.is_empty() {
        return Some((host, None));
    }
    let p = port.strip_prefix(':')?;
    all_digits(p, 1, 5).then_some((host, Some(p)))
}

/// Свои цели: домен/URL, IP, IP:порт — по одной в строке.
pub fn parse_custom(text: &str) -> Vec<Target> {
    let mut out = Vec::new();
    for raw in text.lines() {
        let s = raw.trim();
        if s.is_empty() || s.starts_with('#') {
            continue;
        }
        let (host, port) = split_ip_port(s).unwrap_or((s, None));
        let port_num = match port {
            Some(p) => p.parse::<u16>().ok(),
            None => Some(443),
        };
        if let (Ok(_), Some(pn)) = (host.parse::<IpAddr>(), port_num) {
            let mut t = target(&format!("c-{s}"), s, "ip", "Свои");
            t.host = Some(host.to_string());
            t.port = Some(pn);
            t.about = Some(format!("Своя цель · TCP {pn} и ping"));
            out.push(t);
            continue;
        }
        let has_scheme = {
            let l = s.get(..8).unwrap_or(s).to_ascii_lowercase();
            l.starts_with("http://") || l.starts_with("https://")
        };
        let url = if has_scheme { s.to_string() } else { format!("https://{s}") };
        let mut t = target(&format!("c-{s}"), s, "url", "Свои");
        t.url = Some(url);
        t.about = Some("Своя цель · HTTPS".into());
        out.push(t);
    }
    out
}

fn parse_dpi_suite(text: &str) -> Res<Vec<Target>> {
    let data: Vec<serde_json::Value> = serde_json::from_str(text)?;
    let mut out = Vec::with_capacity(data.len());
    for e in &data {
        let host = e.get("host").and_then(|h| h.as_str()).ok_or_else(|| Error("в наборе 16–20 КБ нет поля host".into()))?;
        let id = match e.get("id") {
            Some(serde_json::Value::String(s)) => s.clone(),
            Some(v) if !v.is_null() => v.to_string(),
            _ => return Err(Error("в наборе 16–20 КБ нет поля id".into())),
        };
        let field = |k: &str| e.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
        let name = super::plain_text(&format!("{} {}", field("provider"), field("country")));
        let name = if name.is_empty() { host.to_string() } else { name };
        let mut t = target(&format!("dpi-{id}"), &name, "dpi", "Заморозка 16–20 КБ");
        t.host = Some(host.to_string());
        t.about = Some(format!("Набор hyperion-cs · {host}"));
        out.push(t);
    }
    Ok(out)
}

/// Набор hyperion-cs «16–20 КБ» (скачивается).
pub fn dpi_suite() -> Res<Vec<Target>> {
    let text = net::http_get_text(DPI_SUITE_URL, Duration::from_secs(10))?;
    parse_dpi_suite(&text)
}

// ---------- проверки ----------

/// Ответ curl.exe: (код, stdout, stderr).
type CurlOut = (i32, String, String);
/// Запуск curl.exe. В тестах подменяется.
type Curl<'a> = &'a dyn Fn(&[&str], Duration) -> CurlOut;

fn real_curl(args: &[&str], timeout: Duration) -> CurlOut {
    curl_or_own_tls13(&winutil::curl, &own_tls13, args, timeout)
}

/// curl из Windows 10 не умеет TLS 1.3 и отказывается, ничего не спросив у сайта. Тогда такой же запрос делает
/// сама программа (own), и балл на Windows 10 выходит тем же, что на Windows 11.
fn curl_or_own_tls13(curl: Curl, own: &dyn Fn(&str) -> CurlOut, args: &[&str], timeout: Duration) -> CurlOut {
    let r = curl(args, timeout);
    match args.last() {
        Some(url) if r.0 == 35 && lacks_tls13(&r.2) => own(url),
        _ => r,
    }
}

/// HEAD по TLS 1.3 вместо curl: те же сроки и ответ в том же виде — код выхода, «HTTP секунды», причина.
fn own_tls13(url: &str) -> CurlOut {
    let ask = || {
        let failed = |e: std::io::Error, code: i32| {
            let code = match e.raw_os_error() {
                Some(11001..=11004) => 6, // ошибки DNS в Windows
                _ if net::is_timeout(&e) => 28,
                _ => code,
            };
            (code, e.to_string())
        };
        let (host, port) = url_hostname(url).zip(url_port(url)).ok_or((3, "адрес не разобран".to_string()))?;
        let t0 = Instant::now();
        let sock = net::connect_until(&host, port, t0 + Duration::from_secs(CONNECT_TIMEOUT)).map_err(|e| failed(e, 7))?;
        let mut tls = net::tls13_wrap(sock, &host).map_err(|e| failed(e, 35))?;
        let shaken = t0.elapsed().as_secs_f64();
        tls.sock.until = t0 + Duration::from_secs(URL_TIMEOUT);
        let host = if port == 443 { host } else { format!("{host}:{port}") };
        // заголовки дословно как у curl: на другие защита от ботов (Ozon, Wildberries) может промолчать
        let head = format!("HEAD {} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: curl/8.0.1\r\nAccept: */*\r\n\r\n", url_path(url));
        let line = net::first_line(&mut tls, &head).map_err(|e| failed(e, 56))?;
        let http = line.split(' ').nth(1).filter(|c| all_digits(c, 3, 3)).ok_or((52, "пустой ответ".to_string()))?;
        Ok(format!("{http} {shaken:.6}"))
    };
    match ask() {
        Ok(out) => (0, out, String::new()),
        Err((code, why)) => (code, String::new(), why),
    }
}

fn contains_ci(hay: &str, needles: &[&str]) -> bool {
    let h = hay.to_lowercase();
    needles.iter().any(|n| h.contains(n))
}

/// Подмена сертификата: certificate|SSL certificate problem|self[- ]?signed|unable to get local issuer.
fn is_cert_error(err: &str) -> bool {
    contains_ci(err, &["certificate", "self-signed", "self signed", "selfsigned", "unable to get local issuer"])
}

/// Сервер сообщил, что такой версии TLS не умеет, или curl не знает ключа: not supported|unsupported|Unknown
/// option|Unrecognized option.
fn is_unsupported(err: &str) -> bool {
    contains_ci(err, &["not supported", "unsupported", "unknown option", "unrecognized option"])
}

/// Сама curl не умеет TLS 1.3: до Windows 11 его нет в schannel. Слова в разных её версиях разные:
/// is not yet supported, not supported on Windows prior to 11, not supported on Windows 10 or older.
fn lacks_tls13(err: &str) -> bool {
    contains_ci(err, &["tls 1.3 is not yet supported", "tls 1.3 not supported on windows"])
}

/// Замер рукопожатия браузерным ClientHello: host → мс до ответа сервера или причина неудачи.
type Hello<'a> = &'a dyn Fn(&str) -> Result<u64, String>;

/// Столько ждём ответа на браузерный ClientHello; не дождались — в задержку идёт это время.
pub const HELLO_TIMEOUT_MS: u64 = 3000;
/// Размер, как у ClientHello Chrome и Discord с постквантовым обменом ключей (X25519MLKEM768):
/// больше одного TCP-сегмента. У curl.exe из Windows ClientHello в несколько раз меньше, и
/// стратегия, быстрая для curl, на настоящем браузере может тянуть рукопожатие секундами.
pub const HELLO_SIZE: usize = 1850;

/// hostname из URL как urlsplit(url).hostname: без схемы — None; в нижнем регистре, без порта. Кириллица — в
/// punycode: под таким именем домен знают DNS, сервер и списки «Сплита».
pub fn url_hostname(url: &str) -> Option<String> {
    let (_, rest) = url.split_once("://")?;
    let netloc = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    let hostport = netloc.rsplit_once('@').map(|(_, h)| h).unwrap_or(netloc);
    let host = if let Some(r) = hostport.strip_prefix('[') {
        &r[..r.find(']').unwrap_or(r.len())]
    } else {
        hostport.split(':').next().unwrap_or("")
    };
    let host = host.to_lowercase();
    (!host.is_empty()).then(|| split::idna_encode(&host).unwrap_or(host))
}

/// Порт из URL (по умолчанию 443, у http:// — 80).
pub(super) fn url_port(url: &str) -> Option<u16> {
    let (scheme, rest) = url.split_once("://")?;
    let netloc = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    let hostport = netloc.rsplit_once('@').map(|(_, h)| h).unwrap_or(netloc);
    let tail = match hostport.strip_prefix('[') {
        Some(r) => &r[r.find(']')? + 1..],
        None => hostport.find(':').map_or("", |i| &hostport[i..]),
    };
    match tail.strip_prefix(':') {
        Some(p) => p.parse().ok(),
        None => Some(if scheme.eq_ignore_ascii_case("http") { 80 } else { 443 }),
    }
}

/// Путь с запросом — то, что стоит в первой строке HTTP: https://x?a=1#b → /?a=1.
pub(super) fn url_path(url: &str) -> String {
    let rest = url.split_once("://").map_or("", |(_, r)| r).split('#').next().unwrap_or("");
    let path = &rest[rest.find(['/', '?']).unwrap_or(rest.len())..];
    if path.starts_with('/') { path.into() } else { format!("/{path}") }
}

fn ext(out: &mut Vec<u8>, kind: u16, body: &[u8]) {
    out.extend(kind.to_be_bytes());
    out.extend((body.len() as u16).to_be_bytes());
    out.extend(body);
}

/// ClientHello, похожий на браузерный: те же шифры и расширения, что у Chrome, и размер HELLO_SIZE
/// (добит расширением padding). rnd — random, session id и ключ x25519.
pub fn browser_hello(host: &str, rnd: &[u8; 96]) -> Vec<u8> {
    let mut exts = Vec::new();
    if host.parse::<IpAddr>().is_err() {
        let h = host.as_bytes();
        let mut sni = Vec::with_capacity(h.len() + 5);
        sni.extend(((h.len() + 3) as u16).to_be_bytes());
        sni.push(0);
        sni.extend((h.len() as u16).to_be_bytes());
        sni.extend(h);
        ext(&mut exts, 0x0000, &sni);
    }
    ext(&mut exts, 0x0017, &[]); // extended_master_secret
    ext(&mut exts, 0xff01, &[0]); // renegotiation_info
    ext(&mut exts, 0x000a, &[0, 6, 0, 0x1d, 0, 0x17, 0, 0x18]); // x25519, P-256, P-384
    ext(&mut exts, 0x000b, &[1, 0]);
    ext(&mut exts, 0x0023, &[]); // session_ticket
    ext(&mut exts, 0x0010, b"\x00\x0c\x02h2\x08http/1.1");
    ext(&mut exts, 0x0005, &[1, 0, 0, 0, 0]); // status_request
    ext(&mut exts, 0x000d, &[0, 16, 4, 3, 8, 4, 4, 1, 5, 3, 8, 5, 5, 1, 8, 6, 6, 1]);
    ext(&mut exts, 0x0012, &[]); // signed_certificate_timestamp
    let mut ks = vec![0, 36, 0, 0x1d, 0, 32];
    ks.extend(&rnd[64..96]);
    ext(&mut exts, 0x0033, &ks); // key_share x25519
    ext(&mut exts, 0x002d, &[1, 1]); // psk_key_exchange_modes
    ext(&mut exts, 0x002b, &[4, 3, 4, 3, 3]); // TLS 1.3, 1.2
    ext(&mut exts, 0x001b, &[2, 0, 2]); // compress_certificate: brotli

    let mut body = vec![3, 3];
    body.extend(&rnd[..32]);
    body.push(32);
    body.extend(&rnd[32..64]);
    let suites: [u16; 15] = [
        0x1301, 0x1302, 0x1303, 0xc02b, 0xc02f, 0xc02c, 0xc030, 0xcca9, 0xcca8, 0xc013, 0xc014, 0x009c, 0x009d, 0x002f, 0x0035,
    ];
    body.extend(((suites.len() * 2) as u16).to_be_bytes());
    for s in suites {
        body.extend(s.to_be_bytes());
    }
    body.extend([1, 0]); // без сжатия
    // запись (5) + заголовок сообщения (4) + тело + длина расширений (2) + расширения + заголовок padding (4)
    let pad = HELLO_SIZE.saturating_sub(5 + 4 + body.len() + 2 + exts.len() + 4);
    ext(&mut exts, 0x0015, &vec![0; pad]);
    body.extend((exts.len() as u16).to_be_bytes());
    body.extend(exts);

    let mut rec = vec![0x16, 3, 1];
    rec.extend(((body.len() + 4) as u16).to_be_bytes());
    rec.push(1); // ClientHello
    rec.extend(&(body.len() as u32).to_be_bytes()[1..]);
    rec.extend(body);
    rec
}

/// Браузерный ClientHello на host:443 одним write (система режет его на сегменты, как у браузера);
/// время от начала подключения до первой записи ответа сервера. DNS не в счёт: его скорость от
/// стратегии не зависит, а при подсчёте по худшему сайту давала бы шум.
fn hello_probe(host: &str) -> Result<u64, String> {
    let addr = (host, 443).to_socket_addrs().ok().and_then(|mut a| a.next()).ok_or("DNS: адрес не найден")?;
    match greet(addr, host)? {
        (ms, true) => Ok(ms),
        (_, false) => Err("сервер отказал (TLS alert)".into()),
    }
}

/// Поздороваться с сервером, как браузер, под этим именем: (за сколько мс ответил, согласен ли продолжать).
pub(super) fn greet(addr: SocketAddr, host: &str) -> Result<(u64, bool), String> {
    use std::io::{Read, Write};
    let t0 = Instant::now();
    let limit = Duration::from_millis(HELLO_TIMEOUT_MS);
    let mut s = TcpStream::connect_timeout(&addr, limit).map_err(|e| format!("TCP {}", net::err_name(&e)))?;
    let _ = s.set_nodelay(true);
    let _ = s.set_write_timeout(Some(limit));
    let mut rnd = [0u8; 96];
    if getrandom::fill(&mut rnd).is_err() {
        let mut rng = super::Rng::new();
        for chunk in rnd.chunks_mut(8) {
            chunk.copy_from_slice(&rng.next_u64().to_le_bytes());
        }
    }
    s.write_all(&browser_hello(host, &rnd)).map_err(|e| format!("отправка: {}", net::err_name(&e)))?;
    let left = limit.saturating_sub(t0.elapsed()).max(Duration::from_millis(1));
    let _ = s.set_read_timeout(Some(left));
    let mut head = [0u8; 5];
    match s.read_exact(&mut head) {
        Ok(()) if head[0] == 0x16 => Ok((ms_since(t0), true)),
        Ok(()) if head[0] == 0x15 => Ok((ms_since(t0), false)),
        Ok(()) => Err("непонятный ответ".into()),
        Err(e) if net::is_timeout(&e) => Err(format!("нет ответа за {:.0} с", HELLO_TIMEOUT_MS as f64 / 1000.0)),
        Err(e) => Err(format!("обрыв: {}", net::err_name(&e))),
    }
}

fn check_url_with(t: &Target, payload: Option<&Path>, curl: Curl, hello: Hello) -> CheckRes {
    let url = t.url.as_deref().unwrap_or("");
    let mut parts: Vec<String> = Vec::new();
    let mut score = 0.0;
    let mut lat: Option<u64> = None;
    let t0 = Instant::now();
    let (timeout, connect) = (URL_TIMEOUT.to_string(), CONNECT_TIMEOUT.to_string());
    for (label, extra) in [("TLS1.2", ["--tlsv1.2", "--tls-max", "1.2"]), ("TLS1.3", ["--tlsv1.3", "--tls-max", "1.3"])] {
        let mut args = vec!["-I", "-s", "-S", "-m", &timeout, "--connect-timeout", &connect, "-o", "NUL", "-w", "%{http_code} %{time_appconnect}"];
        args.extend_from_slice(&extra);
        args.push(url);
        let (code, out, err) = curl(&args, Duration::from_secs(URL_TIMEOUT + 3));
        if code == 0 {
            score += 0.5;
            let mut w = out.split_whitespace();
            let http = w.next().unwrap_or("");
            // лучшее из TLS1.2 и TLS1.3: столько ждёт браузер, прежде чем пойдут данные
            if let Some(s) = w.next().and_then(|s| s.parse::<f64>().ok()).filter(|s| *s > 0.0) {
                let m = (s * 1000.0).round() as u64;
                lat = Some(lat.map_or(m, |x| x.min(m)));
            }
            parts.push(format!("{label} {http}"));
        } else if is_cert_error(&err) {
            parts.push(format!("{label} подмена сертификата"));
        } else if code == 35 && is_unsupported(&err) {
            score += UNSUPPORTED_SCORE;
            parts.push(format!("{label} {UNSUPPORTED}"));
        } else {
            parts.push(format!("{label} ошибка {code}"));
        }
    }
    // curl открыл — проверим, как то же рукопожатие идёт у браузера: его ClientHello вдвое длиннее,
    // и стратегия может тянуть его секундами. Задержка цели — худшее из двух
    let host = url_hostname(url).filter(|_| url_port(url) == Some(443));
    if let (true, Some(host)) = (score > 0.0, host) {
        match hello(&host) {
            Ok(ms) => lat = Some(lat.map_or(ms, |x| x.max(ms))),
            Err(why) => {
                lat = Some(HELLO_TIMEOUT_MS);
                parts.push(format!("браузерное рукопожатие: {why}"));
            }
        }
    }
    if let Some(p) = payload {
        if score > 0.0 {
            let (frozen, _, detail) = freeze_probe(url, p, curl);
            if frozen {
                score = 0.0;
                parts.push(detail);
            }
        }
    }
    CheckRes { score, detail: parts.join("; "), ms: ms_since(t0), lat }
}

/// "%{http_code} %{size_upload} %{size_download} %{time_total}" → (код, отправлено, получено, секунды).
fn parse_write_out(out: &str) -> Option<(&str, u64, u64, f64)> {
    let parts: Vec<&str> = out.split_whitespace().collect();
    if parts.len() != 4 || !all_digits(parts[0], 3, 3) || !all_digits(parts[1], 1, 20) || !all_digits(parts[2], 1, 20) {
        return None;
    }
    if parts[3].is_empty() || !parts[3].bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return None;
    }
    Some((parts[0], parts[1].parse().ok()?, parts[2].parse().ok()?, parts[3].parse().ok()?))
}

/// POST 64 КБ (методика hyperion-cs/dpi-checkers). → (заморозка, ответ пришёл, подробность).
/// Заморозка — данные ушли, а в ответ ничего до таймаута: так DPI «душит» соединение после 16–20 КБ.
fn freeze_probe(url: &str, payload: &Path, curl: Curl) -> (bool, bool, String) {
    let range = format!("0-{}", DPI_BYTES - 1);
    let timeout = DPI_TIMEOUT.to_string();
    let data = format!("@{}", payload.display());
    let args = [
        "--range", &range, "-m", &timeout, "--connect-timeout", "3",
        "-w", "%{http_code} %{size_upload} %{size_download} %{time_total}", "-o", "NUL",
        "-X", "POST", "--data-binary", &data, "-s", url,
    ];
    let (code, out, _err) = curl(&args, Duration::from_secs(DPI_TIMEOUT + 3));
    let m = parse_write_out(&out);
    let (up, down, took) = m.map(|(_, u, d, t)| (u, d, t)).unwrap_or((0, 0, 0.0));
    if up > 0 && down == 0 && took >= DPI_TIMEOUT as f64 && code != 0 {
        return (true, false, format!("заморозка: отправлено {} КБ, ответа нет", up / 1024));
    }
    if code == 0 {
        return (false, true, format!("HTTP {}, {} КБ", m.map(|x| x.0).unwrap_or("?"), down / 1024));
    }
    (false, false, format!("ошибка {code}"))
}

fn check_dpi_with(t: &Target, payload: &Path, curl: Curl) -> CheckRes {
    let t0 = Instant::now();
    let host = t.host.as_deref().unwrap_or("");
    let (_, answered, detail) = freeze_probe(&format!("https://{host}"), payload, curl);
    CheckRes { score: if answered { 1.0 } else { 0.0 }, detail, ms: ms_since(t0), lat: None }
}

fn tcp_open(host: &str, port: u16, timeout: Duration) -> bool {
    let Ok(addrs) = (host, port).to_socket_addrs() else { return false };
    addrs.into_iter().any(|a| TcpStream::connect_timeout(&a, timeout).is_ok())
}

fn check_ip(t: &Target) -> CheckRes {
    let t0 = Instant::now();
    let host = t.host.as_deref().unwrap_or("");
    let mut parts = Vec::new();
    let mut score = 0.0;
    let port = t.port.filter(|p| *p != 0);
    if let Some(p) = port {
        if tcp_open(host, p, Duration::from_secs(3)) {
            score += 0.5;
            parts.push(format!("TCP {p} открыт"));
        } else {
            parts.push(format!("TCP {p} нет"));
        }
    }
    match winutil::ping(host, Duration::from_millis(1000)) {
        Some(rtt) => {
            score += if port.is_some() { 0.5 } else { 1.0 };
            parts.push(format!("ping {rtt} мс"));
        }
        None => parts.push("ping нет".into()),
    }
    CheckRes { score, detail: parts.join("; "), ms: ms_since(t0), lat: None }
}

/// Случайные 64 КБ во временном файле. Удаляет вызывающий.
pub fn make_payload() -> Res<PathBuf> {
    use std::sync::atomic::AtomicU64;
    static N: AtomicU64 = AtomicU64::new(0);
    let mut data = vec![0u8; DPI_BYTES];
    if getrandom::fill(&mut data).is_err() {
        let mut rng = super::Rng::new();
        for chunk in data.chunks_mut(8) {
            let v = rng.next_u64().to_le_bytes();
            chunk.copy_from_slice(&v[..chunk.len()]);
        }
    }
    let n = N.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("pipo-dpi-{}-{n}-{:x}.bin", std::process::id(), super::Rng::new().next_u64() & 0xffff_ffff));
    std::fs::write(&path, &data).map_err(|e| Error(format!("не удалось создать {}: {e}", path.display())))?;
    Ok(path)
}

fn check_one(t: &Target, payload: &Path) -> CheckRes {
    match t.kind.as_str() {
        "url" => check_url_with(t, Some(payload), &real_curl, &hello_probe),
        "dpi" => check_dpi_with(t, payload, &real_curl),
        _ => check_ip(t),
    }
}

/// Общая очередь на PARALLEL потоков с маленьким стеком; потоки живут только пока идёт проверка.
fn check_all_with(targets: &[Target], f: &(dyn Fn(&Target) -> CheckRes + Sync)) -> BTreeMap<String, CheckRes> {
    let next = AtomicUsize::new(0);
    let done: Mutex<Vec<(usize, CheckRes)>> = Mutex::new(Vec::with_capacity(targets.len()));
    let work = || loop {
        let i = next.fetch_add(1, Ordering::SeqCst);
        if i >= targets.len() {
            break;
        }
        let r = f(&targets[i]);
        done.lock().unwrap_or_else(|e| e.into_inner()).push((i, r));
    };
    std::thread::scope(|s| {
        for _ in 0..PARALLEL.min(targets.len()) {
            let _ = std::thread::Builder::new().name("scan-check".into()).stack_size(256 * 1024).spawn_scoped(s, &work);
        }
    });
    work(); // если потоки не создались — доделываем сами
    let mut done = done.into_inner().unwrap_or_else(|e| e.into_inner());
    done.sort_by_key(|(i, _)| *i);
    done.into_iter().map(|(i, r)| (targets[i].id.clone(), r)).collect()
}

/// Все цели параллельно (12 потоков): id цели → результат.
pub fn check_all(targets: &[Target], payload: &Path) -> BTreeMap<String, CheckRes> {
    check_all_with(targets, &|t| check_one(t, payload))
}

// ---------- задержка соединения, общая с evolve ----------

/// До стольких мс задержка — обычная разница между стратегиями, дальше её уже видно в жизни.
pub const LAT_OK_MS: f64 = 500.0;

/// С секунды стратегия «медленная»: столько добавляет уже она, а не дорога до далёкого сервера.
pub const LAT_SLOW_MS: u64 = 1000;

/// Штраф за задержку TLS-соединения. До LAT_OK_MS — 0,05 за каждые 100 мс: больше разницы в длине
/// цепочки, но меньше одной починенной цели. Сверх — по 1 за секунду, без потолка: рукопожатие в
/// несколько секунд роняет звонок в Discord, и такая стратегия хуже той, что чинит на сайт меньше.
pub fn latency_penalty(ms: f64) -> f64 {
    ms.min(LAT_OK_MS) / 100.0 * 0.05 + (ms - LAT_OK_MS).max(0.0) / 1000.0
}

/// Второй по медленности сайт (один сайт — он сам; 0 — ни один не открылся). Не медиана:
/// медленный Discord среди быстрых сайтов — это и есть выпадение из звонка. Но и не самый
/// медленный: сервер и без запрета иногда отвечает секунду (vk.com), а стратегия, что тянет
/// рукопожатие, тянет его на многих сайтах — у Discord одних целей четыре.
/// Так посчитаны ms в сохранённом поиске: изменится правило — поднять evolve::LAT_VERSION.
pub fn slow_ms(v: impl IntoIterator<Item = u64>) -> u64 {
    let mut v: Vec<u64> = v.into_iter().collect();
    v.sort_unstable_by(|a, b| b.cmp(a));
    v.get(1).or(v.first()).copied().unwrap_or(0)
}

/// Задержка соединения со стратегией в «Подборе» — slow_ms по сайтам, которые открылись. Lat бывает и у
/// закрытого: у замёрзшего и у того, кому балл достался за одну неподдержанную версию TLS.
pub fn lat_of(results: &BTreeMap<String, CheckRes>) -> u64 {
    slow_ms(results.values().filter(|r| r.points() > 0.0).filter_map(|r| r.lat))
}

/// «соединение 312 мс»
pub fn lat_text(ms: u64) -> String {
    format!("соединение {}", lat_short(ms))
}

/// «312 мс». Дольше HELLO_TIMEOUT_MS браузерного ответа не ждём, точного числа там нет.
pub fn lat_short(ms: u64) -> String {
    if ms >= HELLO_TIMEOUT_MS {
        format!("дольше {} с", HELLO_TIMEOUT_MS / 1000)
    } else {
        format!("{ms} мс")
    }
}

// ---------- оценка ----------

/// Доля от потолка цели: 1 — проходит так, как она вообще может.
fn part(m: &Meta, r: Option<&CheckRes>) -> f64 {
    r.map_or(0.0, |r| (r.points() / m.cap).min(1.0))
}

/// Стратегия ломает цель: та открыта и без запрета, а с ней хуже.
pub fn breaks(m: &Meta, r: Option<&CheckRes>, base: Option<&CheckRes>) -> bool {
    m.status == "open" && r.is_some_and(|r| r.points() < base.map_or(0.0, CheckRes::points))
}

/// Сумма долей по целям, которые вообще отвечают.
fn total(targets: &[Target], meta: &BTreeMap<String, Meta>, results: &BTreeMap<String, CheckRes>) -> f64 {
    let alive = targets.iter().filter_map(|t| Some((t, meta.get(&t.id)?))).filter(|(_, m)| m.cap > 0.0);
    py_round(alive.map(|(t, m)| part(m, results.get(&t.id))).sum(), 2)
}

/// Оценка стратегий относительно базовой линии.
///
/// Для каждой цели «потолок» — лучший сырой балл (score) без запрета или с любой стратегией:
///   * потолок 0 — цель не отвечает вообще — не учитываем;
///   * ни одна стратегия не лучше, чем без запрета, — цель открыта, её нельзя сломать;
///   * с какой-то стратегией лучше — цель заблокирована, стратегии её чинят.
/// Счёт стратегии — сумма долей от потолка по учитываемым целям. Сайт, которого не дождался браузер,
/// даёт половину (CheckRes::points) и потолка не снижает: если он не открылся браузеру ни с одной
/// стратегией, «идеальных» нет.
pub fn grade(res: &mut ScanResult) {
    let mut meta = BTreeMap::new();
    for t in &res.targets {
        let base = res.baseline.get(&t.id);
        let done = res.rows.iter().filter(|r| r.state == "done").filter_map(|r| r.results.get(&t.id));
        let (mut cap, mut best) = (0.0f64, 0.0f64);
        for r in base.into_iter().chain(done).filter(|r| r.points() > 0.0) {
            cap = cap.max(r.score);
            best = best.max(r.points());
        }
        let status = if cap == 0.0 { "dead" } else if base.map_or(0.0, CheckRes::points) >= best { "open" } else { "blocked" };
        meta.insert(t.id.clone(), Meta { cap, status: status.into() });
    }
    let counted: Vec<&str> = res.targets.iter().map(|t| t.id.as_str()).filter(|id| meta[*id].status != "dead").collect();
    let n = counted.len();
    let ntargets = res.targets.len();
    for r in &mut res.rows {
        if r.state != "done" {
            r.grade = Some("failed".into());
            continue;
        }
        r.score = total(&res.targets, &meta, &r.results);
        r.of = Some(n);
        let cells: Vec<_> = counted.iter().map(|tid| (&meta[*tid], r.results.get(*tid), res.baseline.get(*tid))).collect();
        r.fixed = Some(cells.iter().filter(|(m, x, _)| m.status == "blocked" && part(m, *x) >= 1.0).count());
        r.broke = Some(cells.iter().filter(|(m, x, base)| breaks(m, *x, *base)).count());
        // идеальная — всё учитываемое проходит, и быстро; частичная — проходит хоть что-то
        let g = if r.score <= 0.0 {
            "broken"
        } else if r.score < n as f64 - 1e-9 {
            "partial"
        } else if lat_of(&r.results) >= LAT_SLOW_MS {
            "slow"
        } else {
            "ideal"
        };
        r.grade = Some(g.into());
        r.avg_ms = Some(py_round_int(r.ms.unwrap_or(0) as f64 / ntargets.max(1) as f64));
    }
    res.blocked = meta.values().filter(|m| m.status == "blocked").count();
    res.meta = meta;
    res.counted = n;
    // Зависающую лучшей не называем, даже если быстрой замены нет: с ней рвётся звонок в Discord.
    // Но если браузер зависает и без запрета, стратегия ни при чём.
    let hangs = |r: &BTreeMap<String, CheckRes>| lat_of(r) >= HELLO_TIMEOUT_MS;
    res.best = first(res).filter(|r| !hangs(&r.results) || hangs(&res.baseline)).map(|r| r.strategy.clone());
}

/// Строки в порядке показа: лучшие первыми, непроверенные в конце.
///
/// Впереди те, с которыми лучше, чем без запрета; среди них — по баллу за вычетом штрафа за задержку,
/// как у «Эволюции»: медленная уступает той, что чинит на сайт меньше. Без первого условия стратегия,
/// которая открывает всё, но с задержкой, оказалась бы ниже той, что не открывает ничего.
/// Зависшие сайты снимают и по полбалла, и штраф: балл знает, сколько их, а штраф — только как долго
/// тянет второй по медленности.
pub fn ranked(res: &ScanResult) -> Vec<&Row> {
    let base = total(&res.targets, &res.meta, &res.baseline);
    let mut rows: Vec<(f64, &Row)> = res.rows.iter().map(|r| (r.score - latency_penalty(lat_of(&r.results) as f64), r)).collect();
    rows.sort_by(|(ka, a), (kb, b)| {
        (b.state == "done")
            .cmp(&(a.state == "done"))
            .then((b.score > base).cmp(&(a.score > base)))
            .then(kb.total_cmp(ka))
            .then(a.broke.cmp(&b.broke))
            .then(a.avg_ms.cmp(&b.avg_ms))
    });
    rows.into_iter().map(|(_, r)| r).collect()
}

/// Первая в списке; None — ни одну не проверили.
fn first(res: &ScanResult) -> Option<&Row> {
    ranked(res).into_iter().next().filter(|r| r.state == "done")
}

// ---------- последний результат ----------

fn last_file() -> PathBuf {
    settings::data_dir().join("scan-last.json")
}

fn save_last_to(path: &Path, res: &ScanResult) -> Res<()> {
    settings::write_text_atomic(path, &serde_json::to_string(res)?)
}

fn load_last_from(path: &Path) -> Option<ScanResult> {
    let text = settings::read_text(path).ok()?;
    let mut res: ScanResult = serde_json::from_str(&text).ok()?;
    // оценка выводится из замеров, а файл мог записать выпуск с другими правилами
    grade(&mut res);
    Some(res)
}

pub fn save_last(res: &ScanResult) -> Res<()> {
    save_last_to(&last_file(), res)
}

pub fn load_last() -> Option<ScanResult> {
    load_last_from(&last_file())
}

// ---------- запуск стратегии ----------

pub fn start_winws(zdir: &Path, strategy: &str) -> Res<Child> {
    let pack = zapret::strategy_pack(zdir, strategy); // winws2.exe того набора, чей это .bat
    let args = zapret::build_args(zdir, strategy, &zapret::read_game_filter(zdir))?;
    launch(&pack, &args)
}

/// Запустить winws2.exe набора pack с аргументами в формате zapret::build_args, подождать 2 с.
pub fn launch(pack: &Path, args: &[String]) -> Res<Child> {
    launch_exe(&zapret::winws_exe(pack), args)
}

fn launch_exe(exe: &Path, args: &[String]) -> Res<Child> {
    const TRIES: u32 = 3;
    for left in (0..TRIES).rev() {
        let mut proc = spawn_winws(exe, args)?;
        // драйвер WinDivert и списки грузятся ~1–2 с
        match winutil::exit_code_within(&mut proc, Duration::from_secs(2)) {
            None => return Ok(proc),
            Some(zapret::CYGWIN_NOT_LOADED) if left > 0 => {}
            Some(code) => bail!("{} завершился с кодом {code}", zapret::WINWS_EXE),
        }
    }
    unreachable!()
}

fn spawn_winws(exe: &Path, args: &[String]) -> Res<Child> {
    use std::os::windows::process::CommandExt;
    Command::new(exe)
        .args(args.iter().map(|a| a.replace('"', "")))
        .current_dir(exe.parent().unwrap_or(exe))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(winutil::CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| Error(format!("не удалось запустить {}: {e}", exe.display())))
}

pub fn stop_winws(proc: Option<Child>) {
    if let Some(mut p) = proc {
        if matches!(p.try_wait(), Ok(None)) {
            let _ = p.kill();
            let end = Instant::now() + Duration::from_secs(5);
            while matches!(p.try_wait(), Ok(None)) && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
    zapret::kill_winws();
    std::thread::sleep(Duration::from_millis(500));
}

/// Всё, что подбор делает с внешним миром, — для тестов без winws и сети.
struct Deps<'a> {
    check: &'a dyn Fn(&[Target]) -> BTreeMap<String, CheckRes>,
    tricks: &'a dyn Fn(&str) -> Tricks,
    start: &'a dyn Fn(&str) -> Res<Option<Child>>,
    stop: &'a dyn Fn(Option<Child>),
    /// включён VPN, через который открыто всё
    vpn: &'a dyn Fn() -> bool,
    save: &'a dyn Fn(&ScanResult) -> Res<()>,
    last: &'a dyn Fn() -> Option<ScanResult>,
}

/// Проверить цели с запущенной стратегией. Если приёмов у неё несколько, следующий она пробует только после неудач:
/// кто прошёл не до конца, того спрашиваем снова, пока она не обойдёт их все. Иначе судили бы по одному первому приёму
/// или по половине проверки, посреди которой он сменился.
fn check_with(d: &Deps, targets: &[Target], strategy: &str) -> BTreeMap<String, CheckRes> {
    let mut got = (d.check)(targets);
    for turn in 1..=(d.tricks)(strategy).more_tries() {
        let short = |t: &&Target| got.get(&t.id).is_some_and(|r| !r.whole());
        let again: Vec<Target> = targets.iter().filter(short).cloned().collect();
        if again.is_empty() {
            break;
        }
        for (id, mut r) in (d.check)(&again) {
            if got.get(&id).is_some_and(|was| r.points() > was.points()) {
                r.detail = format!("{}; открылся с {}-го захода, когда стратегия сменила приём", r.detail, turn + 1);
                got.insert(id, r);
            }
        }
    }
    got
}

/// Сколько стратегий проверено до конца.
fn checked(res: &ScanResult) -> usize {
    res.rows.iter().filter(|r| r.state == "done").count()
}

fn new_result(targets: Vec<Target>, strategies: &[String]) -> ScanResult {
    ScanResult {
        targets,
        rows: strategies
            .iter()
            .map(|s| Row {
                strategy: s.clone(),
                state: "pending".into(),
                results: BTreeMap::new(),
                score: 0.0,
                ms: None,
                error: None,
                grade: None,
                of: None,
                fixed: None,
                broke: None,
                avg_ms: None,
            })
            .collect(),
        ..Default::default()
    }
}

/// Прогон без запрета, затем каждая стратегия; служба и IPSet уже убраны с дороги.
fn scan_body(job: &Job, res: &mut ScanResult, d: &Deps) -> Res<()> {
    let publish = |res: &ScanResult| job.set_result(Output::Scan(res.clone()));
    let ntargets = res.targets.len();
    job.say("Прогон без запрета — что вообще заблокировано");
    res.baseline = (d.check)(&res.targets);
    publish(res);
    let blocked = res.baseline.values().filter(|r| r.points() < 1.0).count();
    job.say(format!("Без запрета не проходит {blocked} из {ntargets} целей"));

    let nrows = res.rows.len();
    for i in 0..nrows {
        if job.cancelled() {
            job.warn("Остановлено пользователем");
            break;
        }
        job.set_progress(Some(i as f64 / nrows as f64));
        res.rows[i].state = "running".into();
        publish(res);
        let strategy = res.rows[i].strategy.clone();
        match (d.start)(&strategy) {
            Ok(proc) => {
                let results = check_with(d, &res.targets, &strategy);
                (d.stop)(proc);
                if (d.vpn)() {
                    job.error("Включился VPN, через него открыто всё, и остальные стратегии проверить не вышло. Выключите его и начните подбор снова");
                    break;
                }
                let row = &mut res.rows[i];
                row.score = py_round(results.values().map(CheckRes::points).sum(), 2);
                row.ms = Some(results.values().map(|r| r.ms).sum());
                row.results = results;
                row.state = "done".into();
                job.say(format!("{strategy}: {} из {ntargets}", fmt_g(row.score)));
            }
            Err(e) => {
                (d.stop)(None);
                let row = &mut res.rows[i];
                row.state = "failed".into();
                row.error = Some(e.0.clone());
                job.warn(format!("{strategy}: {e}"));
            }
        }
        publish(res);
    }

    let mut stopped = false;
    for row in res.rows.iter_mut().filter(|r| ["pending", "running"].contains(&r.state.as_str())) {
        row.state = "skipped".into(); // остановили раньше — в сохранённом результате не «в очереди»
        stopped = true;
    }
    grade(res);
    if let Some(top) = first(res) {
        let lat = lat_of(&top.results);
        if res.best.is_some() {
            // у IP и «16–20 КБ» соединения нет — остаётся среднее время проверки
            let time = if lat > 0 { lat_text(lat) } else { format!("в среднем {} мс", top.avg_ms.unwrap_or(0)) };
            job.ok(format!("Лучшая: {} — {} из {}, {time}", top.strategy, fmt_g(top.score), res.counted));
        } else {
            job.warn(format!("Лучшей нет: у первой в списке, {}, {}", top.strategy, lat_text(lat)));
        }
    }
    let dead: Vec<&str> = res
        .targets
        .iter()
        .filter(|t| res.meta.get(&t.id).is_some_and(|m| m.status == "dead"))
        .map(|t| t.name.as_str())
        .collect();
    if !dead.is_empty() {
        job.warn(format!("Не отвечают ни без запрета, ни с одной стратегией — в оценке не учтены: {}", dead.join(", ")));
    }
    res.finished_at = Some(super::now());
    // остановленный не стирает прошлый, в котором проверено больше: на него ушёл не один десяток минут
    match (d.last)().filter(|old| stopped && checked(old) > checked(res)) {
        Some(old) => {
            let n = checked(&old);
            if checked(res) == 0 {
                *res = old;
                job.say(format!("Проверить ничего не успел, показываю прошлый подбор: в нём проверено стратегий: {n}"));
            } else {
                job.say(format!("Сохранённым остался прошлый подбор, в нём проверено больше стратегий: {n}. Этот виден, пока окно открыто"));
            }
        }
        None if stopped && checked(res) == 0 => {}
        None => (d.save)(res)?,
    }
    publish(res);
    job.set_progress(Some(1.0));
    Ok(())
}

/// Результат копится в job (Output::Scan) по ходу, чтобы окно видело строки.
pub fn run_scan(job: &Job, zdir: &Path, strategies: &[String], targets: Vec<Target>) -> Res<ScanResult> {
    let curl = winutil::curl_path();
    if !curl.exists() {
        bail!("нет {}", curl.display());
    }
    if targets.is_empty() {
        bail!("не выбрано ни одной цели");
    }
    let all = zapret::list_strategies(zdir);
    let mut chosen: Vec<String> = strategies.iter().filter(|s| all.contains(s)).cloned().collect();
    if chosen.is_empty() {
        chosen = all;
    }
    let mut res = new_result(targets, &chosen);
    job.set_result(Output::Scan(res.clone()));
    job.say(format!("Стратегий: {}, целей: {}", chosen.len(), res.targets.len()));

    let payload = make_payload()?;
    let log = job.logger();
    split::ensure_user_lists(zdir);
    let out = suspend::suspended(zdir, &log, Some("any"), false, |was| {
        job.say(format!(
            "Служба: {}, IPSet: {} → временно «Все», чтобы стратегия трогала все цели",
            was.service.as_deref().unwrap_or("не установлена"),
            was.ipset
        ));
        let p = payload.as_path();
        let deps = Deps {
            check: &|t| check_all(t, p),
            tricks: &|s| zapret::build_args(zdir, s, &zapret::read_game_filter(zdir)).map_or(Tricks::ONE, |a| zapret::tricks(&a)),
            start: &|s| start_winws(zdir, s).map(Some),
            stop: &stop_winws,
            vpn: &|| super::lights::Scene::now().opened_by_vpn(),
            save: &save_last,
            last: &load_last,
        };
        scan_body(job, &mut res, &deps)
    });
    let _ = std::fs::remove_file(&payload);
    out?;
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn cr(score: f64, ms: u64) -> CheckRes {
        CheckRes { score, detail: String::new(), ms, lat: None }
    }

    /// Подменённый curl: ответы по очереди, вызовы считаются.
    struct FakeCurl {
        answers: RefCell<Vec<(i32, String, String)>>,
        calls: RefCell<Vec<Vec<String>>>,
    }

    impl FakeCurl {
        fn new(answers: &[(i32, &str, &str)]) -> Self {
            let mut a: Vec<_> = answers.iter().map(|(c, o, e)| (*c, o.to_string(), e.to_string())).collect();
            a.reverse();
            FakeCurl { answers: RefCell::new(a), calls: RefCell::new(Vec::new()) }
        }
        fn repeat(answer: (i32, &str, &str)) -> Self {
            Self::new(&[answer; 8])
        }
        fn call(&self, args: &[&str], _t: Duration) -> (i32, String, String) {
            self.calls.borrow_mut().push(args.iter().map(|s| s.to_string()).collect());
            self.answers.borrow_mut().pop().expect("лишний вызов curl")
        }
    }

    /// Браузерное рукопожатие в тестах: мгновенно.
    fn fast_hello(_: &str) -> Result<u64, String> {
        Ok(1)
    }

    fn url_target() -> Target {
        let mut t = target("x", "x", "url", "g");
        t.url = Some("https://x".into());
        t
    }

    #[test]
    fn custom_targets() {
        let got: Vec<(String, String, Option<u16>)> = parse_custom(
            "# комментарий\n1.1.1.1\n8.8.8.8:53\n[2a03:2880::1]:8443\n2a03:2880::1\nexample.com\nhttps://x.org/a\n",
        )
        .into_iter()
        .map(|t| (t.kind, t.host.or(t.url).unwrap(), t.port))
        .collect();
        let want = vec![
            ("ip", "1.1.1.1", Some(443)),
            ("ip", "8.8.8.8", Some(53)),
            ("ip", "2a03:2880::1", Some(8443)),
            ("ip", "2a03:2880::1", Some(443)),
            ("url", "https://example.com", None),
            ("url", "https://x.org/a", None),
        ];
        let want: Vec<(String, String, Option<u16>)> = want.into_iter().map(|(a, b, c)| (a.to_string(), b.to_string(), c)).collect();
        assert_eq!(got, want);
        let t = &parse_custom("HTTP://Y.ru\n999.1.1.1")[..];
        assert_eq!(t[0].url.as_deref(), Some("HTTP://Y.ru"));
        assert_eq!((t[1].kind.as_str(), t[1].url.as_deref()), ("url", Some("https://999.1.1.1")));
        assert_eq!(t[1].id, "c-999.1.1.1");
    }

    #[test]
    fn targets_txt() {
        let text = "### Discord ###\nDiscordMain = \"https://discord.com\"\nbad line\n  Cloudflare =  \"PING:1.1.1.1\"  \n###\nX=\"\"\n";
        let t = parse_targets_txt(text);
        assert_eq!(t.len(), 2);
        assert_eq!((t[0].id.as_str(), t[0].group.as_str(), t[0].url.as_deref()), ("ft-DiscordMain", "Discord", Some("https://discord.com")));
        assert_eq!((t[1].kind.as_str(), t[1].host.as_deref(), t[1].port), ("ip", Some("1.1.1.1"), None));
    }

    #[test]
    fn dpi_suite_parse() {
        let t = parse_dpi_suite(r#"[{"id": 3, "provider": "Hetzner", "country": "DE", "host": "a.b"}, {"id": "x", "host": "c.d"}]"#).unwrap();
        assert_eq!((t[0].id.as_str(), t[0].name.as_str(), t[0].kind.as_str()), ("dpi-3", "Hetzner DE", "dpi"));
        assert_eq!((t[1].id.as_str(), t[1].name.as_str()), ("dpi-x", "c.d"));
        assert_eq!(t[1].about.as_deref(), Some("Набор hyperion-cs · c.d"));
    }

    #[test]
    fn grade_ignores_dead_and_tls13_ceiling() {
        // Discord заблокирован, dead не отвечает нигде, iracing везде «наполовину» (нет TLS 1.3)
        let targets: Vec<Target> = ["discord", "dead", "iracing"].iter().map(|i| target(i, i, "url", "g")).collect();
        let m = |a, b, c| -> BTreeMap<String, CheckRes> {
            [("discord", a), ("dead", b), ("iracing", c)].into_iter().map(|(k, v)| (k.to_string(), cr(v, 100))).collect()
        };
        let mut res = new_result(targets, &["ALT".into(), "BAD".into()]);
        res.baseline = m(0.0, 0.0, 0.5);
        for (r, v) in res.rows.iter_mut().zip([m(1.0, 0.0, 0.5), m(0.0, 0.0, 0.0)]) {
            r.state = "done".into();
            r.ms = Some(300);
            r.results = v;
        }
        grade(&mut res);
        let st: Vec<(&str, &str)> = res.meta.iter().map(|(k, v)| (k.as_str(), v.status.as_str())).collect();
        assert_eq!(st, vec![("dead", "dead"), ("discord", "blocked"), ("iracing", "open")]);
        let (alt, bad) = (&res.rows[0], &res.rows[1]);
        assert_eq!((alt.score, alt.of, alt.grade.as_deref(), alt.fixed, alt.broke), (2.0, Some(2), Some("ideal"), Some(1), Some(0)));
        assert_eq!((bad.score, bad.grade.as_deref(), bad.broke), (0.0, Some("broken"), Some(1)));
        assert_eq!(alt.avg_ms, Some(100));
        assert_eq!(res.best.as_deref(), Some("ALT"));
        assert_eq!((res.counted, res.blocked), (2, 1));
    }

    /// Сайт, который curl открыл; lat от HELLO_TIMEOUT_MS — браузер не дождался.
    fn open(lat: u64) -> CheckRes {
        CheckRes { score: 1.0, detail: "TLS1.2 200; TLS1.3 200".into(), ms: 700, lat: Some(lat) }
    }

    const STUCK: u64 = HELLO_TIMEOUT_MS;

    fn shut() -> CheckRes {
        cr(0.0, 4000)
    }

    /// Оценённый подбор: цели t0, t1, … без запрета и по строке на стратегию.
    fn graded(base: Vec<CheckRes>, rows: Vec<(&str, Vec<CheckRes>)>) -> ScanResult {
        let ids: Vec<String> = (0..base.len()).map(|i| format!("t{i}")).collect();
        let by_id = |v: Vec<CheckRes>| -> BTreeMap<String, CheckRes> { ids.iter().cloned().zip(v).collect() };
        let names: Vec<String> = rows.iter().map(|(n, _)| n.to_string()).collect();
        let mut res = new_result(ids.iter().map(|i| target(i, i, "url", "g")).collect(), &names);
        res.baseline = by_id(base);
        for (r, (_, v)) in res.rows.iter_mut().zip(rows) {
            r.state = "done".into();
            r.ms = Some(v.iter().map(|x| x.ms).sum());
            r.results = by_id(v);
        }
        grade(&mut res);
        res
    }

    fn row<'a>(res: &'a ScanResult, name: &str) -> &'a Row {
        res.rows.iter().find(|r| r.strategy == name).unwrap()
    }

    #[test]
    fn site_that_hangs_in_the_browser_is_half_opened() {
        // t0 закрыт, t1 открыт, на t2 браузер не дожидается ответа и без запрета, и с любой стратегией
        let res = graded(
            vec![shut(), open(200), open(STUCK)],
            vec![("быстрая", vec![open(250), open(200), open(STUCK)]), ("тянет", vec![open(STUCK), open(STUCK), open(STUCK)])],
        );
        let st: Vec<&str> = res.meta.values().map(|m| m.status.as_str()).collect();
        assert_eq!(st, ["blocked", "open", "open"]);
        let (fast, slow) = (row(&res, "быстрая"), row(&res, "тянет"));
        assert_eq!((fast.score, fast.of, fast.fixed, fast.broke), (2.5, Some(3), Some(1), Some(0)));
        assert_eq!((slow.score, slow.of, slow.fixed, slow.broke), (1.5, Some(3), Some(0), Some(1)));
        assert_eq!((fast.grade.as_deref(), slow.grade.as_deref()), (Some("partial"), Some("partial")));
    }

    #[test]
    fn site_no_strategy_opens_to_the_browser_is_not_fixed() {
        let res = graded(vec![shut()], vec![("а", vec![open(STUCK)]), ("б", vec![open(STUCK + 400)])]);
        for r in &res.rows {
            assert_eq!((r.score, r.fixed, r.grade.as_deref()), (0.5, Some(0), Some("partial")), "{}", r.strategy);
        }
    }

    fn order(res: &ScanResult) -> Vec<&str> {
        ranked(res).iter().map(|r| r.strategy.as_str()).collect()
    }

    #[test]
    fn slow_strategies_sink_and_do_not_win() {
        let four = |a: u64, b: u64| vec![open(a), open(b), open(240), open(250)];
        let rows = |fast: bool| {
            let mut v = vec![
                ("зависает", vec![open(STUCK), open(STUCK), open(STUCK), open(STUCK)]),
                ("тянет 2,6 с", four(2600, 2700)),
                ("секунда", four(1200, 1300)),
                ("без одного", vec![open(250), open(260), open(240), shut()]),
                ("никакая", vec![shut(), shut(), shut(), shut()]),
            ];
            if fast {
                v.push(("быстрая", four(2900, 260))); // один медленный сайт — случайный выброс, не в счёт
            }
            v
        };
        let base = || vec![shut(), shut(), shut(), shut()];
        let res = graded(base(), rows(true));
        assert_eq!(order(&res), ["быстрая", "секунда", "без одного", "тянет 2,6 с", "зависает", "никакая"]);
        assert_eq!(res.best.as_deref(), Some("быстрая"));
        let g = |n: &str| row(&res, n).grade.clone().unwrap();
        // «идеальная» — всё открывает и не тянет: иначе зелёная подпись стояла бы у стратегии внизу списка
        assert_eq!((g("быстрая"), g("секунда"), g("тянет 2,6 с")), ("ideal".into(), "slow".into(), "slow".into()));
        assert_eq!((g("без одного"), g("зависает"), g("никакая")), ("partial".into(), "partial".into(), "broken".into()));
        // быстрых, что открывают столько же, нет — секунда ожидания лучше неоткрытого сайта
        assert_eq!(graded(base(), rows(false)).best.as_deref(), Some("секунда"));
    }

    #[test]
    fn slow_strategy_still_beats_one_that_opens_nothing_new() {
        // «тянет» хоть и с задержкой, но открывает оба закрытых сайта; «пустая» — ничего сверх того, что и так открыто
        let scan = |ms| {
            let rows = vec![("пустая", vec![shut(), shut(), open(200)]), ("тянет", vec![open(ms), open(ms), open(200)])];
            graded(vec![shut(), shut(), open(200)], rows)
        };
        let slow = scan(1400);
        assert_eq!((order(&slow), slow.best.as_deref()), (vec!["тянет", "пустая"], Some("тянет")));
        // зависает: из списка видно, что она открывает больше, но предлагать её нельзя — рвётся звонок в Discord
        let hangs = scan(STUCK);
        assert_eq!((order(&hangs), hangs.best.as_deref()), (vec!["тянет", "пустая"], None));
        // два сайта не отвечают браузеру и без запрета — стратегия ни при чём
        let res = graded(vec![open(STUCK), open(STUCK), shut()], vec![("а", vec![open(STUCK), open(STUCK), open(200)])]);
        assert_eq!(res.best.as_deref(), Some("а"));
    }

    /// Отказы curl, которая сама не умеет TLS 1.3: до 7.84, с 7.85 и самая новая.
    const CURL_LACKS_TLS13: [&str; 3] = [
        "Schannel: TLS 1.3 is not yet supported",
        "curl: (35) schannel: TLS 1.3 not supported on Windows prior to 11",
        "curl: (35) schannel: TLS 1.3 not supported on Windows 10 or older",
    ];
    /// А так она на Windows 11 говорит о сервере, который не поддержал версию TLS.
    const SERVER_LACKS_TLS13: &str =
        "curl: (35) schannel: next InitializeSecurityContext failed: SEC_E_UNSUPPORTED_FUNCTION (0x80090302) - The function requested is not supported";

    #[test]
    fn site_scores_the_same_when_curl_lacks_tls13() {
        // refusal — отказ curl, которая не умеет TLS 1.3 (None — умеет); tls12, tls13 — открылся ли сайт по этой
        // версии; hello — что вышло у браузера
        let check = |refusal: Option<&str>, tls12: bool, tls13: bool, hello: Result<u64, &str>| {
            let out = |ok: bool| if ok { (0, "200 0.050".to_string(), String::new()) } else { (28, String::new(), "timeout".to_string()) };
            let curl = |a: &[&str], _: Duration| match refusal {
                Some(says) if a.contains(&"--tlsv1.3") => (35, String::new(), says.to_string()),
                _ => out(if a.contains(&"--tlsv1.3") { tls13 } else { tls12 }),
            };
            let own = |url: &str| {
                assert_eq!(url, "https://x");
                out(tls13)
            };
            let r = check_url_with(&url_target(), None, &|a, d| curl_or_own_tls13(&curl, &own, a, d), &|_| hello.map_err(String::from));
            (r.score, r.lat, r.detail)
        };
        let late = Err("нет ответа за 3 с");
        for (tls12, tls13, hello) in [(true, true, Ok(180)), (true, true, late), (false, true, Ok(180)), (true, false, late), (false, false, late)] {
            let win11 = check(None, tls12, tls13, hello);
            for refusal in CURL_LACKS_TLS13 {
                assert_eq!(check(Some(refusal), tls12, tls13, hello), win11, "{refusal}");
            }
        }
        // закрытый сайт — ноль и без задержки, открытый — целый балл
        assert_eq!(check(Some(CURL_LACKS_TLS13[1]), false, false, late), (0.0, None, "TLS1.2 ошибка 28; TLS1.3 ошибка 28".into()));
        assert_eq!(check(Some(CURL_LACKS_TLS13[1]), true, true, Ok(180)), (1.0, Some(180), "TLS1.2 200; TLS1.3 200".into()));
    }

    #[test]
    fn other_curl_answers_are_kept() {
        for r in [(0, "200 0.050", ""), (28, "", "timeout"), (35, "", SERVER_LACKS_TLS13), (60, "", "SSL certificate problem: self-signed")] {
            let r = (r.0, r.1.to_string(), r.2.to_string());
            let got = curl_or_own_tls13(&|_, _| r.clone(), &|_| panic!("свой запрос не нужен: {r:?}"), &["https://x"], Duration::ZERO);
            assert_eq!(got, r);
        }
    }

    /// TLS-сервер на одно соединение: на верный запрос отвечает reply. → адрес страницы.
    fn tls_server(ip: &str, version: &'static rustls::SupportedProtocolVersion, reply: &'static str) -> String {
        use std::io::{Read, Write};
        // самоподписанный сертификат на 127.0.0.1 и его ключ, нужны только здесь
        const CERT: &str = "3082015030820102a00302010202146d7e4f757c209adf6dc2ee75c35976840895748f300506032b657030143112301006035504030c093132372e30\
             2e302e313020170d3236313232333233303532345a180f32313236313132393233303532345a30143112301006035504030c093132372e302e302e31\
             302a300506032b6570032100290caa2b3f1b6595998813e7dde648c2c4b3a81ef571606ba06f93b5b18508faa3643062301d0603551d0e04160414fe\
             a20110e98fbf684043fc13f811666b03f11c8b301f0603551d23041830168014fea20110e98fbf684043fc13f811666b03f11c8b300f0603551d1301\
             01ff040530030101ff300f0603551d110408300687047f000001300506032b6570034100eb0379e73ba546058af9a912ce723c204ed2c88a3718799a\
             45662eb91bac6ce34888ee892b38d02b950f6c645a6956970ee9bb7e07743aa5517d69b5a620b00e";
        const KEY: &str = "302e020100300506032b657004220420e92da622089f62dd92d5294c4696add221afacdc250ca1642ba7094544aa2c7e";
        let der = |hex: &str| (0..hex.len() / 2).map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap()).collect::<Vec<u8>>();
        let cfg = rustls::ServerConfig::builder_with_provider(crate::core::net::provider())
            .with_protocol_versions(&[version])
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![der(CERT).into()], rustls::pki_types::PrivatePkcs8KeyDer::from(der(KEY)).into())
            .unwrap();
        let l = std::net::TcpListener::bind((ip, 0)).unwrap();
        let at = l.local_addr().unwrap();
        std::thread::spawn(move || {
            let (sock, _) = l.accept().unwrap();
            let mut tls = rustls::StreamOwned::new(rustls::ServerConnection::new(cfg.into()).unwrap(), sock);
            let mut buf = [0; 512];
            let n = tls.read(&mut buf).unwrap_or(0);
            if String::from_utf8_lossy(&buf[..n]).starts_with(&format!("HEAD /a?b=1 HTTP/1.1\r\nHost: {at}\r\n")) {
                let _ = tls.write_all(reply.as_bytes());
            }
        });
        format!("https://{at}/a?b=1#c")
    }

    /// Старый сервер: о TLS 1.3 не слышал и отвечает по TLS 1.2.
    fn old_tls_server() -> String {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = l.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut sock, _) = l.accept().unwrap();
            let _ = sock.read(&mut [0; 2048]);
            let _ = sock.write_all(&[&[0x16, 3, 3, 0, 42, 2, 0, 0, 38, 3, 3][..], &[7; 32], &[0, 0xc0, 0x2f, 0]].concat()); // ServerHello
        });
        format!("https://{at}")
    }

    #[test]
    fn own_tls13_answers_in_the_words_of_curl() {
        use rustls::version::{TLS12, TLS13};
        let (code, out, err) = own_tls13(&tls_server("127.0.0.1", &TLS13, "HTTP/1.1 204 No Content\r\n\r\n"));
        assert_eq!((code, err.as_str()), (0, ""));
        let (http, shaken) = out.split_once(' ').unwrap();
        assert!(http == "204" && shaken.parse::<f64>().unwrap() > 0.0, "{out}");
        assert_eq!(own_tls13(&tls_server("127.0.0.1", &TLS13, "")).0, 52); // закрыл, не ответив
        // сервер не умеет TLS 1.3 — разбирается так же, как SERVER_LACKS_TLS13
        let (code, _, err) = own_tls13(&tls_server("127.0.0.1", &TLS12, ""));
        assert!(code == 35 && is_unsupported(&err), "{code} {err}");
        // а ответ по TLS 1.2 для curl — просто ошибка
        let (code, _, err) = own_tls13(&old_tls_server());
        assert!(code == 35 && !is_unsupported(&err), "{code} {err}");
        // сертификат на чужой адрес — заглушка
        let (_, _, err) = own_tls13(&tls_server("127.0.0.2", &TLS13, ""));
        assert!(is_cert_error(&err), "{err}");
        // такого имени не бывает — Windows отвечает сразу, не спрашивая DNS
        assert_eq!(own_tls13("https://a..b").0, 6);
        // подключиться можно, на рукопожатие ответа нет
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let t0 = Instant::now();
        assert_eq!(own_tls13(&format!("https://{}", silent.local_addr().unwrap())).0, 28);
        assert!(t0.elapsed() < Duration::from_secs(CONNECT_TIMEOUT + 1));
    }

    #[test]
    fn unsupported_tls_alone_does_not_open_a_site() {
        let cell = |score: f64, detail: &str, lat: Option<u64>| CheckRes { score, detail: detail.into(), ms: 7000, lat };
        // так по 0.6.4 записан закрытый сайт на Windows 10, до 0.6.2 — ещё и без lat
        let win10 = "TLS1.2 ошибка 28; TLS1.3 не поддерживается";
        // а так — сайт, которому стратегия испортила рукопожатие: сервер отвечает отказом на любое
        let refused = "TLS1.2 не поддерживается; TLS1.3 не поддерживается; браузерное рукопожатие: сервер отказал (TLS alert)";
        for closed in [cell(0.25, win10, Some(HELLO_TIMEOUT_MS)), cell(0.25, win10, None), cell(0.25, win10, Some(200)), cell(0.5, refused, Some(HELLO_TIMEOUT_MS))] {
            assert_eq!((closed.points(), closed.stuck()), (0.0, false), "{closed:?}");
            let res = graded(vec![closed.clone(), closed.clone(), closed.clone()], vec![("а", vec![open(250), closed.clone(), closed.clone()])]);
            assert_eq!((lat_of(&res.rows[0].results), res.rows[0].of, res.rows[0].score), (250, Some(1), 1.0), "{closed:?}");
        }
        // открылся по одной версии — считается
        for (score, detail) in [(0.75, "TLS1.2 200; TLS1.3 не поддерживается"), (0.5, "TLS1.2 ошибка 28; TLS1.3 200")] {
            assert_eq!(cell(score, detail, Some(200)).points(), score, "{detail}");
        }
    }

    #[test]
    fn cyrillic_target_is_checked_by_its_dns_name() {
        let t = &parse_custom("Кто.рф")[0];
        let c = FakeCurl::repeat((0, "200 0.050", ""));
        let r = check_url_with(t, None, &|a, d| c.call(a, d), &|host| {
            assert_eq!(host, "xn--j1ail.xn--p1ai");
            Ok(60)
        });
        assert_eq!((r.points(), r.lat), (1.0, Some(60)));
    }

    #[test]
    fn plain_http_target_has_no_browser_handshake() {
        let c = FakeCurl::new(&[(0, "200 0.000", ""), (0, "200 0.000", "")]);
        let t = Target { url: Some("http://x/".into()), ..url_target() };
        let r = check_url_with(&t, None, &|a, d| c.call(a, d), &|_| panic!("у http:// нет TLS"));
        assert_eq!((r.points(), r.lat), (1.0, None));
    }

    #[test]
    fn latency_ranks_equal_candidates_and_seconds_cost_more_than_a_fix() {
        assert_eq!(slow_ms([300, 100, 1200, 200]), 300); // один выброс не в счёт
        assert_eq!(slow_ms([6000, 100, 6200, 200]), 6000);
        assert_eq!(slow_ms([700]), 700);
        assert_eq!(slow_ms([]), 0);
        // +100 мс весят больше лишнего шага цепочки (0,02); до секунды — меньше одной починенной цели
        assert!(latency_penalty(100.0) > 0.02);
        assert!(latency_penalty(150.0) < latency_penalty(400.0));
        assert!(latency_penalty(1000.0) < 1.0);
        // рукопожатие в 6 с (выпадение из звонка) хуже, чем не починить несколько сайтов
        assert!(latency_penalty(1500.0) > 1.0);
        assert!(latency_penalty(6000.0) > 5.0);
    }

    #[test]
    fn dpi_freeze_detection() {
        let mut t = target("d", "d", "dpi", "g");
        t.host = Some("x".into());
        let frozen = format!("000 65536 0 {}.01", DPI_TIMEOUT);
        let c = FakeCurl::new(&[(28, &frozen, "")]);
        assert_eq!(check_dpi_with(&t, Path::new("p"), &|a, d| c.call(a, d)).score, 0.0);
        assert!(c.calls.borrow()[0].contains(&"@p".to_string()));
        let c = FakeCurl::new(&[(0, "200 65536 4096 0.4", "")]);
        let r = check_dpi_with(&t, Path::new("p"), &|a, d| c.call(a, d));
        assert_eq!((r.score, r.detail.as_str()), (1.0, "HTTP 200, 4 КБ"));
    }


    #[test]
    fn url_check_measures_tls_handshake_latency() {
        // лучшее из TLS1.2 и TLS1.3, в миллисекундах; старый curl времени не даёт — остаётся браузерный замер
        let c = FakeCurl::new(&[(0, "200 0.183", ""), (0, "200 0.121", "")]);
        let r = check_url_with(&url_target(), None, &|a, d| c.call(a, d), &fast_hello);
        assert_eq!((r.score, r.lat), (1.0, Some(121)));
        assert!(r.detail.contains("TLS1.2 200"), "{}", r.detail);
        let c = FakeCurl::new(&[(0, "200", ""), (28, "", "timeout")]);
        assert_eq!(check_url_with(&url_target(), None, &|a, d| c.call(a, d), &fast_hello).lat, Some(1));
    }
    #[test]
    fn url_check_takes_the_slower_of_curl_and_browser_handshake() {
        let c = FakeCurl::new(&[(0, "200 0.183", ""), (0, "200 0.121", "")]);
        let r = check_url_with(&url_target(), None, &|a, d| c.call(a, d), &|h| {
            assert_eq!(h, "x");
            Ok(6200)
        });
        assert_eq!((r.score, r.lat), (1.0, Some(6200)));
        // браузерное рукопожатие не прошло — задержка как таймаут, причина в подробностях
        let c = FakeCurl::new(&[(0, "200 0.183", ""), (0, "200 0.121", "")]);
        let r = check_url_with(&url_target(), None, &|a, d| c.call(a, d), &|_| Err("нет ответа за 3 с".into()));
        assert_eq!(r.lat, Some(HELLO_TIMEOUT_MS));
        assert!(r.detail.ends_with("браузерное рукопожатие: нет ответа за 3 с"), "{}", r.detail);
        // балл остаётся сырым, по нему считает «Эволюция»; половину снимает только «Подбор»
        assert_eq!((r.score, r.points()), (1.0, 0.5));
        // сайт не открылся у curl — браузерный не тратим
        let c = FakeCurl::repeat((28, "", "timeout"));
        let r = check_url_with(&url_target(), None, &|a, d| c.call(a, d), &|_| panic!("лишний замер"));
        assert_eq!(r.lat, None);
    }

    #[test]
    fn browser_hello_is_well_formed_and_spans_two_segments() {
        let h = browser_hello("discord.com", &[7; 96]);
        assert_eq!(h.len(), HELLO_SIZE);
        assert!(h.len() > 1460); // больше одного сегмента при MTU 1500
        assert_eq!(&h[..3], &[0x16, 3, 1]);
        assert_eq!(u16::from_be_bytes([h[3], h[4]]) as usize, h.len() - 5);
        assert_eq!(h[5], 1);
        assert_eq!(u32::from_be_bytes([0, h[6], h[7], h[8]]) as usize, h.len() - 9);
        // расширения сходятся по длинам до последнего байта, SNI на месте
        let mut i = 9 + 2 + 32 + 1 + 32;
        let ns = u16::from_be_bytes([h[i], h[i + 1]]) as usize;
        i += 2 + ns + 2;
        let total = u16::from_be_bytes([h[i], h[i + 1]]) as usize;
        i += 2;
        assert_eq!(i + total, h.len());
        let mut kinds = Vec::new();
        while i < h.len() {
            kinds.push(u16::from_be_bytes([h[i], h[i + 1]]));
            i += 4 + u16::from_be_bytes([h[i + 2], h[i + 3]]) as usize;
        }
        assert_eq!(i, h.len());
        assert_eq!((kinds[0], *kinds.last().unwrap()), (0x0000, 0x0015));
        assert!(h.windows(11).any(|w| w == b"discord.com"));
        // по IP — без SNI
        assert!(!kinds_of(&browser_hello("1.2.3.4", &[0; 96])).contains(&0));
        assert_eq!(url_port("https://x.org:8443/a"), Some(8443));
        assert_eq!(url_port("https://[::1]/"), Some(443));
        assert_eq!(url_hostname("https://X.org:8443/a").as_deref(), Some("x.org"));
        for (url, path) in [("https://x", "/"), ("https://x/a/b?c=/d#e", "/a/b?c=/d"), ("https://x?a=/b", "/?a=/b"), ("https://x#e/f", "/")] {
            assert_eq!(url_path(url), path, "{url}");
        }
    }

    /// Настоящая сеть, Windows 11: свой запрос по TLS 1.3 отвечает то же, что curl. cargo test -- --ignored live_own_tls13
    #[test]
    #[ignore]
    fn live_own_tls13_is_like_curl() {
        let args = ["-I", "-s", "-S", "-m", "4", "-o", "NUL", "-w", "%{http_code}", "--tlsv1.3"];
        for url in ["https://ya.ru", "https://www.youtube.com", "https://discord.com/app", "https://s.activision.com"] {
            // соединение может и потеряться — до трёх попыток
            let ask = |f: &dyn Fn() -> CurlOut| {
                let mut r = f();
                for _ in 0..2 {
                    r = if r.0 == 0 { r } else { f() };
                }
                let (code, out, err) = r;
                let http = if code == 0 { out[..3].to_string() } else { String::new() };
                (code, http, is_unsupported(&err))
            };
            let curl = ask(&|| winutil::curl(&[&args[..], &[url]].concat(), Duration::from_secs(7)));
            assert_eq!(ask(&|| own_tls13(url)), curl, "{url}");
        }
    }

    /// Настоящая сеть: сервера принимают браузерный ClientHello. cargo test -- --ignored live_browser_hello --nocapture
    #[test]
    #[ignore]
    fn live_browser_hello() {
        for h in ["ya.ru", "vk.com", "www.google.com", "cloudflare.com", "github.com", "discord.com", "www.youtube.com"] {
            println!("{h}: {:?}", hello_probe(h));
        }
    }

    fn kinds_of(h: &[u8]) -> Vec<u16> {
        let mut i = 9 + 2 + 32 + 1 + 32;
        i += 2 + u16::from_be_bytes([h[i], h[i + 1]]) as usize + 2 + 2;
        let mut out = Vec::new();
        while i + 4 <= h.len() {
            out.push(u16::from_be_bytes([h[i], h[i + 1]]));
            i += 4 + u16::from_be_bytes([h[i + 2], h[i + 3]]) as usize;
        }
        out
    }

    #[test]
    fn url_freeze_after_handshake_is_failure() {
        let frozen = format!("000 65536 0 {}.01", DPI_TIMEOUT);
        let c = FakeCurl::new(&[(0, "404", ""), (0, "404", ""), (28, &frozen, "")]);
        let r = check_url_with(&url_target(), Some(Path::new("p")), &|a, d| c.call(a, d), &fast_hello);
        assert_eq!(r.score, 0.0);
        assert!(r.detail.contains("заморозка"), "{}", r.detail);
        assert!(r.detail.starts_with("TLS1.2 404; TLS1.3 404"));
        let calls = c.calls.borrow();
        assert_eq!(calls[0], ["-I", "-s", "-S", "-m", "4", "--connect-timeout", "2", "-o", "NUL", "-w", "%{http_code} %{time_appconnect}", "--tlsv1.2", "--tls-max", "1.2", "https://x"]);

        let c = FakeCurl::new(&[(0, "404", ""), (0, "404", ""), (0, "405 65536 120 0.3", "")]);
        assert_eq!(check_url_with(&url_target(), Some(Path::new("p")), &|a, d| c.call(a, d), &fast_hello).score, 1.0);
        // сброс соединения на большом POST — не заморозка: сайт не наказываем
        let c = FakeCurl::new(&[(0, "404", ""), (0, "404", ""), (56, "000 16384 0 0.2", "")]);
        assert_eq!(check_url_with(&url_target(), Some(Path::new("p")), &|a, d| c.call(a, d), &fast_hello).score, 1.0);
    }

    #[test]
    fn url_freeze_probe_skipped_when_site_failed() {
        let c = FakeCurl::repeat((28, "", "timeout"));
        assert_eq!(check_url_with(&url_target(), Some(Path::new("p")), &|a, d| c.call(a, d), &fast_hello).score, 0.0);
        assert_eq!(c.calls.borrow().len(), 2); // только два HEAD, POST не тратим
    }

    #[test]
    fn url_cert_substitution_and_unsupported() {
        let c = FakeCurl::repeat((60, "", "SSL certificate problem: self-signed"));
        let r = check_url_with(&url_target(), None, &|a, d| c.call(a, d), &fast_hello);
        assert_eq!(r.score, 0.0);
        assert!(r.detail.contains("подмена"));
        // Windows 11: TLS 1.3 curl умеет, но сервер ответил другой версией
        let c = FakeCurl::new(&[(0, "200", ""), (35, "", SERVER_LACKS_TLS13)]);
        let r = check_url_with(&url_target(), None, &|a, d| c.call(a, d), &fast_hello);
        assert_eq!(r.score, 0.75);
        assert_eq!(r.detail, "TLS1.2 200; TLS1.3 не поддерживается");
        let c = FakeCurl::new(&[(28, "", "timeout"), (35, "", SERVER_LACKS_TLS13)]);
        let r = check_url_with(&url_target(), None, &|a, d| c.call(a, d), &|_| Err("нет ответа за 3 с".into()));
        assert_eq!((r.score, r.lat), (0.25, Some(HELLO_TIMEOUT_MS)));
    }

    #[test]
    fn python_rounding() {
        assert_eq!(py_round(2.675, 2), 2.67); // как round(2.675, 2) в Python
        assert_eq!(py_round_int(2.5), 2);
        assert_eq!(py_round_int(3.5), 4);
        assert_eq!(fmt_g(2.0), "2");
        assert_eq!(fmt_g(1.5), "1.5");
    }

    #[test]
    fn check_all_runs_everything_in_parallel() {
        let targets: Vec<Target> = (0..40).map(|i| target(&format!("t{i}"), "n", "url", "g")).collect();
        let r = check_all_with(&targets, &|t| cr(t.id.len() as f64, 1));
        assert_eq!(r.len(), 40);
        assert_eq!(r["t7"].score, 2.0);
        assert!(check_all_with(&[], &|_| cr(0.0, 0)).is_empty());
    }

    /// Подбор из двух стратегий и двух целей без winws и сети.
    #[derive(Default)]
    struct World<'a> {
        /// ответы проверок по порядку: первая — без запрета
        checks: Vec<BTreeMap<String, CheckRes>>,
        start_fail: &'a [&'a str],
        /// у «general (ALT)»
        tricks: Option<Tricks>,
        /// после которой проверки нажали «Остановить»
        stop_after: Option<usize>,
        /// во время которой проверки включили VPN
        vpn_at: Option<usize>,
        last: Option<ScanResult>,
    }

    struct Ran {
        res: ScanResult,
        job: Job,
        saved: Option<ScanResult>,
        /// какие цели спрашивали в каждой проверке
        asked: Vec<Vec<String>>,
    }

    fn run_in(w: World) -> Ran {
        let targets: Vec<Target> = ["a", "b"].iter().map(|i| {
            let mut t = target(i, i, "url", "g");
            t.url = Some(format!("https://{i}"));
            t
        }).collect();
        let mut res = new_result(targets, &["general".into(), "general (ALT)".into()]);
        let job = Job::detached(super::super::jobs::Kind::Scan);
        let checks = RefCell::new(w.checks.into_iter());
        let asked = RefCell::new(Vec::new());
        let saved = RefCell::new(None);
        let deps = Deps {
            check: &|t| {
                asked.borrow_mut().push(t.iter().map(|t| t.id.clone()).collect::<Vec<_>>());
                if w.stop_after == Some(asked.borrow().len()) {
                    job.cancel();
                }
                checks.borrow_mut().next().expect("лишняя проверка")
            },
            tricks: &|s| w.tricks.filter(|_| s == "general (ALT)").unwrap_or(Tricks::ONE),
            start: &|s| if w.start_fail.contains(&s) { Err(Error("winws завершился с кодом 1".into())) } else { Ok(None) },
            stop: &|_| {},
            vpn: &|| w.vpn_at.is_some_and(|n| asked.borrow().len() >= n),
            save: &|r| {
                *saved.borrow_mut() = Some(r.clone());
                Ok(())
            },
            last: &|| w.last.clone(),
        };
        scan_body(&job, &mut res, &deps).unwrap();
        Ran { res, job, saved: saved.into_inner(), asked: asked.into_inner() }
    }

    fn run_with(checks: Vec<BTreeMap<String, CheckRes>>, start_fail: &[&str]) -> (ScanResult, Job, Option<ScanResult>) {
        let r = run_in(World { checks, start_fail, ..Default::default() });
        (r.res, r.job, r.saved)
    }

    #[test]
    fn stopped_scan_keeps_the_fuller_result_on_disk() {
        let (full, ..) = run_with(vec![ab(0.0, 1.0), ab(1.0, 0.0), ab(1.0, 1.0)], &[]);
        // остановили на прогоне без запрета: показывать нечего, остаётся прошлый
        let r = run_in(World { checks: vec![ab(0.0, 1.0)], stop_after: Some(1), last: Some(full.clone()), ..Default::default() });
        assert_eq!((r.saved.is_none(), r.res.best.as_deref()), (true, Some("general (ALT)")));
        // проверили одну из двух: её видно, но на диске остаётся прошлый
        let one = World { checks: vec![ab(0.0, 1.0), ab(1.0, 1.0)], stop_after: Some(2), last: Some(full.clone()), ..Default::default() };
        let r = run_in(one);
        assert_eq!((r.saved.is_none(), r.res.best.as_deref(), r.res.rows[1].state.as_str()), (true, Some("general"), "skipped"));
        // прошлого нет — сохраняем, что есть, но не пустой
        let r = run_in(World { checks: vec![ab(0.0, 1.0), ab(1.0, 1.0)], stop_after: Some(2), ..Default::default() });
        assert_eq!(r.saved.unwrap().best.as_deref(), Some("general"));
        assert!(run_in(World { checks: vec![ab(0.0, 1.0)], stop_after: Some(1), ..Default::default() }).saved.is_none());
        // доведённый до конца заменяет прошлый, даже если проверил меньше: столько стратегий и выбрали
        let r = run_in(World { checks: vec![ab(0.0, 1.0), ab(1.0, 1.0)], start_fail: &["general"], last: Some(full), ..Default::default() });
        assert!(r.saved.is_some());
    }

    #[test]
    fn strategies_measured_through_vpn_do_not_count() {
        let (full, ..) = run_with(vec![ab(0.0, 1.0), ab(1.0, 0.0), ab(1.0, 1.0)], &[]);
        // VPN включили на второй стратегии: через него открылось всё, но лучшей она не станет
        let half = || World { checks: vec![ab(0.0, 1.0), ab(1.0, 0.0), ab(1.0, 1.0)], vpn_at: Some(3), ..Default::default() };
        let r = run_in(half());
        assert_eq!(r.res.rows.iter().map(|r| r.state.as_str()).collect::<Vec<_>>(), ["done", "skipped"]);
        assert!(r.job.lock().log.iter().any(|l| l.level == super::super::jobs::Level::Error && l.text.contains("VPN")));
        // и прошлый, доведённый до конца, на диске не сотрёт
        assert!(run_in(World { last: Some(full), ..half() }).saved.is_none());
    }

    #[test]
    fn chance_failure_of_winws_is_not_blamed_on_the_strategy() {
        // вместо winws2 — cmd: он выходит с тем кодом, который попросят. Имя другое: процесс winws2.exe программа,
        // работающая на этом же компьютере, приняла бы за запрет, а потом сообщила бы, что он остановился
        let dir = zapret::testkit::temp_dir("launch");
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("launch-test.exe");
        std::fs::copy(r"C:\Windows\System32\cmd.exe", &exe).unwrap();
        let run = |script: &str| launch_exe(&exe, &["/c".into(), script.into()]);
        let mut alive = run("if exist was (ping -n 8 127.0.0.1) else (echo 1>was&exit -1073741502)").unwrap();
        assert!(alive.try_wait().unwrap().is_none());
        let _ = alive.kill();
        let _ = alive.wait();
        // не принял аргументы — ждать и повторять незачем
        let t = Instant::now();
        assert!(run("exit 1").unwrap_err().0.ends_with("завершился с кодом 1"));
        assert!(t.elapsed() < Duration::from_secs(1));
        // не загружается никогда — говорим
        assert!(run("exit -1073741502").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn strategy_with_several_tricks_gets_a_turn_for_each() {
        // «a» открывается вторым приёмом: до него нужны две неудачи, спрашиваем только её
        let checks = vec![ab(0.0, 1.0), ab(0.0, 1.0), ab(0.0, 1.0), ab(0.0, 1.0), ab(1.0, 1.0)];
        let r = run_in(World { checks, tricks: Some(Tricks { count: 3, fails: 2 }), ..Default::default() });
        assert_eq!(r.asked[2..], [vec!["a".to_string(), "b".into()], vec!["a".into()], vec!["a".into()]]);
        assert_eq!((r.res.best.as_deref(), r.res.rows[1].score), (Some("general (ALT)"), 2.0));
        assert!(r.res.rows[1].results["a"].detail.contains("с 3-го захода"), "{:?}", r.res.rows[1].results["a"]);
        // приём сменился посреди проверки: с TLS 1.2 ещё не открылась, с 1.3 уже да
        let checks = vec![ab(0.0, 1.0), ab(0.5, 1.0), ab(1.0, 1.0)];
        let r = run_in(World { checks, tricks: Some(Tricks { count: 2, fails: 2 }), ..Default::default() });
        assert_eq!((r.asked.len(), r.res.rows[1].score), (3, 2.0));
        // не открылась ни с одним — после полного круга хватит
        let checks = vec![ab(0.0, 1.0); 3 + 4];
        let r = run_in(World { checks, tricks: Some(Tricks { count: 3, fails: 2 }), ..Default::default() });
        assert_eq!((r.asked.len(), r.res.rows[1].score), (7, 1.0));
    }

    fn ab(a: f64, b: f64) -> BTreeMap<String, CheckRes> {
        [("a".to_string(), cr(a, if a > 0.0 { 100 } else { 4000 })), ("b".to_string(), cr(b, if b > 0.0 { 100 } else { 4000 }))].into()
    }

    #[test]
    fn ranks_strategies() {
        let (res, job, saved) = run_with(vec![ab(0.0, 1.0), ab(1.0, 0.0), ab(1.0, 1.0)], &[]);
        assert_eq!(res.best.as_deref(), Some("general (ALT)"));
        let g: Vec<_> = res.rows.iter().map(|r| (r.strategy.as_str(), r.grade.as_deref().unwrap())).collect();
        assert_eq!(g, vec![("general", "partial"), ("general (ALT)", "ideal")]);
        assert_eq!(saved.unwrap().best.as_deref(), Some("general (ALT)"));
        assert!(res.finished_at.is_some());
        match &job.lock().result {
            Some(Output::Scan(r)) => assert_eq!(r.best.as_deref(), Some("general (ALT)")),
            _ => panic!("в задаче нет результата"),
        }
        assert!(job.lock().log.iter().any(|l| l.text == "general (ALT): 2 из 2"));
        assert!(job.lock().log.iter().any(|l| l.text == "Лучшая: general (ALT) — 2 из 2, в среднем 100 мс")); // задержку не мерили
    }

    #[test]
    fn log_does_not_call_hanging_sites_open_and_names_latency() {
        let ab = |a, b| -> BTreeMap<String, CheckRes> { [("a".to_string(), a), ("b".to_string(), b)].into() };
        let (_, job, _) = run_with(vec![ab(open(STUCK), open(200)), ab(open(STUCK), open(STUCK)), ab(open(250), open(240))], &[]);
        let log: Vec<String> = job.lock().log.iter().map(|l| l.text.clone()).collect();
        for want in ["Без запрета не проходит 1 из 2 целей", "general: 1 из 2", "Лучшая: general (ALT) — 2 из 2, соединение 240 мс"] {
            assert!(log.iter().any(|l| l == want), "{want}: {log:?}");
        }
        // одни зависающие: лучшей нет, и сказано почему
        let (res, job, _) = run_with(vec![ab(shut(), shut()), ab(open(STUCK), open(STUCK)), ab(shut(), shut())], &[]);
        assert_eq!(res.best, None);
        let log: Vec<String> = job.lock().log.iter().map(|l| l.text.clone()).collect();
        assert!(log.iter().any(|l| l == "Лучшей нет: у первой в списке, general, соединение дольше 3 с"), "{log:?}");
        assert_eq!(lat_text(1217), "соединение 1217 мс");
        assert_eq!(lat_text(STUCK), "соединение дольше 3 с"); // столько ждали, сколько нужно на деле — неизвестно
    }

    #[test]
    fn broken_strategy_is_failed() {
        let (res, _, _) = run_with(vec![ab(1.0, 1.0), ab(1.0, 1.0)], &["general"]);
        assert_eq!(res.rows[0].state, "failed");
        assert_eq!(res.rows[0].grade.as_deref(), Some("failed"));
        assert_eq!(res.best.as_deref(), Some("general (ALT)"));
    }

    #[test]
    fn last_result_roundtrip_and_python_format() {
        // файл Python-версии: целые баллы, null-порт, строки без части полей
        let py = r#"{"targets": [{"id": "a", "name": "a", "kind": "ip", "group": "g", "host": "1.1.1.1", "port": null}],
            "baseline": {"a": {"score": 1, "detail": "", "ms": 5}},
            "rows": [{"strategy": "s", "state": "skipped", "results": {}, "score": 0, "grade": "failed"}],
            "best": null, "meta": {"a": {"cap": 1, "status": "open"}}, "counted": 1, "blocked": 0, "finished_at": 1.5}"#;
        let path = tmp_json(py);
        let r = load_last_from(&path).unwrap();
        assert_eq!(r.baseline["a"].score, 1.0);
        assert_eq!(r.rows[0].grade.as_deref(), Some("failed"));
        save_last_to(&path, &r).unwrap();
        assert_eq!(load_last_from(&path), Some(r));
        let _ = std::fs::remove_file(&path);
    }

    fn tmp_json(text: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("pipo-scan-last-{}-{}.json", std::process::id(), super::super::Rng::new().next_u64()));
        std::fs::write(&path, text).unwrap();
        path
    }

    /// scan-last.json от 0.6.4: замер уже браузерный, а оценка ещё его не видит.
    const FILE_064: &str = r#"{"targets":[
        {"id":"main","name":"DiscordMain","kind":"url","group":"Discord","url":"https://discord.com","about":"Discord"},
        {"id":"gate","name":"DiscordGateway","kind":"url","group":"Discord","url":"https://gateway.discord.gg","about":"Discord"}],
        "baseline":{"main":{"score":0.0,"detail":"TLS1.2 ошибка 28; TLS1.3 ошибка 28","ms":4084},
                    "gate":{"score":0.0,"detail":"TLS1.2 ошибка 28; TLS1.3 ошибка 28","ms":4084}},
        "rows":[{"strategy":"general (EXP1) [kinlay0]","state":"done","results":{
            "main":{"score":1.0,"detail":"TLS1.2 200; TLS1.3 200; браузерное рукопожатие: нет ответа за 3 с","ms":3700,"lat":3000},
            "gate":{"score":1.0,"detail":"TLS1.2 404; TLS1.3 404; браузерное рукопожатие: нет ответа за 3 с","ms":3700,"lat":3000}},
            "score":2.0,"ms":7400,"error":null,"grade":"ideal","of":2,"fixed":2,"broke":0,"avg_ms":3700},
          {"strategy":"general (EXP7) [kinlay0]","state":"done","results":{
            "main":{"score":1.0,"detail":"TLS1.2 200; TLS1.3 200","ms":4100,"lat":248},
            "gate":{"score":1.0,"detail":"TLS1.2 404; TLS1.3 404","ms":4100,"lat":231}},
            "score":2.0,"ms":8200,"error":null,"grade":"ideal","of":2,"fixed":2,"broke":0,"avg_ms":4100},
          {"strategy":"general (ALT)","state":"skipped","results":{},"score":0.0,"ms":null,"error":null,"grade":"failed","of":null,"fixed":null,"broke":null,"avg_ms":null}],
        "best":"general (EXP1) [kinlay0]","meta":{"main":{"cap":1.0,"status":"blocked"},"gate":{"cap":1.0,"status":"blocked"}},
        "counted":2,"blocked":2,"finished_at":1797890000.0}"#;

    #[test]
    fn result_saved_by_previous_version_is_graded_by_new_rules() {
        let path = tmp_json(FILE_064);
        let r = load_last_from(&path).unwrap();
        assert_eq!(r.best.as_deref(), Some("general (EXP7) [kinlay0]"));
        let (hangs, fast) = (row(&r, "general (EXP1) [kinlay0]"), row(&r, "general (EXP7) [kinlay0]"));
        assert_eq!((hangs.grade.as_deref(), hangs.score, hangs.fixed), (Some("partial"), 1.0, Some(0)));
        assert_eq!((fast.grade.as_deref(), fast.score, fast.fixed), (Some("ideal"), 2.0, Some(2)));
        // сами замеры и дата не меняются
        let raw: ScanResult = serde_json::from_str(FILE_064).unwrap();
        assert_eq!((&r.targets, &r.baseline, r.finished_at), (&raw.targets, &raw.baseline, raw.finished_at));
        assert!(r.rows.iter().zip(&raw.rows).all(|(a, b)| a.results == b.results && a.state == b.state));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn result_without_browser_measurements_opens_unchanged() {
        // до 0.6.0 задержки в файле нет, до 0.6.2 она только от curl: оценка — та же, что записана
        let old = r#"{"targets":[{"id":"a","name":"a","kind":"url","group":"g","url":"https://a"},{"id":"b","name":"b","kind":"url","group":"g","url":"https://b"}],
            "baseline":{"a":{"score":0,"detail":"TLS1.2 ошибка 28; TLS1.3 ошибка 28","ms":4000},"b":{"score":1,"detail":"TLS1.2 200; TLS1.3 200","ms":300}},
            "rows":[{"strategy":"s1","state":"done","results":{"a":{"score":0,"detail":"TLS1.2 ошибка 28; TLS1.3 ошибка 28","ms":4000},"b":{"score":0.5,"detail":"TLS1.2 200; TLS1.3 ошибка 28","ms":4300}},
                "score":0.5,"ms":8300,"error":null,"grade":"partial","of":2,"fixed":0,"broke":1,"avg_ms":4150},
              {"strategy":"s2","state":"done","results":{"a":{"score":1,"detail":"TLS1.2 200; TLS1.3 200","ms":500},"b":{"score":1,"detail":"TLS1.2 200; TLS1.3 200","ms":300,"lat":120}},
                "score":2,"ms":800,"error":null,"grade":"ideal","of":2,"fixed":1,"broke":0,"avg_ms":400}],
            "best":"s2","meta":{"a":{"cap":1,"status":"blocked"},"b":{"cap":1,"status":"open"}},"counted":2,"blocked":1,"finished_at":1.5}"#;
        let path = tmp_json(old);
        assert_eq!(load_last_from(&path), Some(serde_json::from_str(old).unwrap()));
        let _ = std::fs::remove_file(&path);
    }
}

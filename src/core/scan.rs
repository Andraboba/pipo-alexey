//! Подбор стратегии: по очереди запускаем каждую стратегию и проверяем цели (curl.exe, TCP, ping).
//! data\scan-last.json — сериализация ScanResult с теми же именами полей, что у Python-версии.
//!
//! Методика повторяет официальный тестер Flowseal (utils/test zapret.ps1):
//!   * сайт — curl HEAD по HTTPS отдельно с TLS 1.2 и TLS 1.3; ошибка сертификата = подмена
//!     (блокировка), а не «работает». Если сайт ответил — ещё POST 64 КБ на него же: ТСПУ часто
//!     пропускает рукопожатие и короткий ответ, но замораживает соединение после 16–20 КБ;
//!   * «16–20 КБ» — набор hyperion-cs/dpi-checkers: POST 64 КБ; отправили, а в ответ ничего
//!     до таймаута — характерная заморозка соединения DPI;
//!   * IP/подсеть игры — TCP-подключение к порту + ping.
//! Сначала прогон без запрета (базовая линия). На время подбора IPSet переводится в «Все».

use std::collections::BTreeMap;
use std::net::{IpAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::jobs::{Job, Output};
use super::{settings, split, suspend, winutil, zapret, Error, Res};
use crate::bail;

pub const DPI_SUITE_URL: &str = "https://hyperion-cs.github.io/dpi-checkers/ru/tcp-16-20/suite.v2.json";
pub const URL_TIMEOUT: u64 = 4;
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
    /// ideal | partial | broken | failed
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
    let text = super::net::http_get_text(DPI_SUITE_URL, Duration::from_secs(10))?;
    parse_dpi_suite(&text)
}

// ---------- проверки ----------

/// curl.exe: (код, stdout, stderr). В тестах подменяется.
type Curl<'a> = &'a dyn Fn(&[&str], Duration) -> (i32, String, String);

fn real_curl(args: &[&str], timeout: Duration) -> (i32, String, String) {
    winutil::curl(args, timeout)
}

fn contains_ci(hay: &str, needles: &[&str]) -> bool {
    let h = hay.to_lowercase();
    needles.iter().any(|n| h.contains(n))
}

/// Подмена сертификата: certificate|SSL certificate problem|self[- ]?signed|unable to get local issuer.
fn is_cert_error(err: &str) -> bool {
    contains_ci(err, &["certificate", "self-signed", "self signed", "selfsigned", "unable to get local issuer"])
}

/// Клиент не умеет: not supported|unsupported|Unknown option|Unrecognized option.
fn is_unsupported(err: &str) -> bool {
    contains_ci(err, &["not supported", "unsupported", "unknown option", "unrecognized option"])
}

/// Замер рукопожатия браузерным ClientHello: host → мс до ответа сервера или причина неудачи.
type Hello<'a> = &'a dyn Fn(&str) -> Result<u64, String>;

/// Столько ждём ответа на браузерный ClientHello; не дождались — в задержку идёт это время.
pub const HELLO_TIMEOUT_MS: u64 = 3000;
/// Размер, как у ClientHello Chrome и Discord с постквантовым обменом ключей (X25519MLKEM768):
/// больше одного TCP-сегмента. У curl.exe из Windows ClientHello в несколько раз меньше, и
/// стратегия, быстрая для curl, на настоящем браузере может тянуть рукопожатие секундами.
pub const HELLO_SIZE: usize = 1850;

/// hostname из URL как urlsplit(url).hostname: без схемы — None; в нижнем регистре, без порта.
pub fn url_hostname(url: &str) -> Option<String> {
    let (_, rest) = url.split_once("://")?;
    let netloc = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    let hostport = netloc.rsplit_once('@').map(|(_, h)| h).unwrap_or(netloc);
    let host = if let Some(r) = hostport.strip_prefix('[') {
        &r[..r.find(']').unwrap_or(r.len())]
    } else {
        hostport.split(':').next().unwrap_or("")
    };
    (!host.is_empty()).then(|| host.to_lowercase())
}

/// Порт из https-URL (по умолчанию 443).
fn url_port(url: &str) -> Option<u16> {
    let (_, rest) = url.split_once("://")?;
    let netloc = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    let hostport = netloc.rsplit_once('@').map(|(_, h)| h).unwrap_or(netloc);
    let tail = match hostport.strip_prefix('[') {
        Some(r) => &r[r.find(']')? + 1..],
        None => hostport.find(':').map_or("", |i| &hostport[i..]),
    };
    match tail.strip_prefix(':') {
        Some(p) => p.parse().ok(),
        None => Some(443),
    }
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
    use std::io::{Read, Write};
    let addr = (host, 443).to_socket_addrs().ok().and_then(|mut a| a.next()).ok_or("DNS: адрес не найден")?;
    let t0 = Instant::now();
    let limit = Duration::from_millis(HELLO_TIMEOUT_MS);
    let mut s = TcpStream::connect_timeout(&addr, limit).map_err(|e| format!("TCP {}", super::net::err_name(&e)))?;
    let _ = s.set_nodelay(true);
    let _ = s.set_write_timeout(Some(limit));
    let mut rnd = [0u8; 96];
    if getrandom::fill(&mut rnd).is_err() {
        let mut rng = super::Rng::new();
        for chunk in rnd.chunks_mut(8) {
            chunk.copy_from_slice(&rng.next_u64().to_le_bytes());
        }
    }
    s.write_all(&browser_hello(host, &rnd)).map_err(|e| format!("отправка: {}", super::net::err_name(&e)))?;
    let left = limit.saturating_sub(t0.elapsed()).max(Duration::from_millis(1));
    let _ = s.set_read_timeout(Some(left));
    let mut head = [0u8; 5];
    match s.read_exact(&mut head) {
        Ok(()) if head[0] == 0x16 => Ok(ms_since(t0)),
        Ok(()) if head[0] == 0x15 => Err("сервер отказал (TLS alert)".into()),
        Ok(()) => Err("непонятный ответ".into()),
        Err(e) if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) => {
            Err(format!("нет ответа за {:.0} с", HELLO_TIMEOUT_MS as f64 / 1000.0))
        }
        Err(e) => Err(format!("обрыв: {}", super::net::err_name(&e))),
    }
}

fn check_url_with(t: &Target, payload: Option<&Path>, curl: Curl, hello: Hello) -> CheckRes {
    let url = t.url.as_deref().unwrap_or("");
    let mut parts: Vec<String> = Vec::new();
    let mut oks = 0.0;
    let mut lat: Option<u64> = None;
    let t0 = Instant::now();
    let timeout = URL_TIMEOUT.to_string();
    for (label, extra) in [("TLS1.2", ["--tlsv1.2", "--tls-max", "1.2"]), ("TLS1.3", ["--tlsv1.3", "--tls-max", "1.3"])] {
        let mut args = vec!["-I", "-s", "-S", "-m", &timeout, "--connect-timeout", "2", "-o", "NUL", "-w", "%{http_code} %{time_appconnect}"];
        args.extend_from_slice(&extra);
        args.push(url);
        let (code, out, err) = curl(&args, Duration::from_secs(URL_TIMEOUT + 3));
        if code == 0 {
            oks += 1.0;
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
            oks += 0.5; // клиент не умеет — не вина стратегии
            parts.push(format!("{label} не поддерживается"));
        } else {
            parts.push(format!("{label} ошибка {code}"));
        }
    }
    let mut score = oks / 2.0;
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

// ---------- оценка ----------

/// Оценка стратегий относительно базовой линии.
///
/// Для каждой цели «потолок» — лучший результат без запрета или с любой стратегией:
///   * потолок 0 — цель не отвечает вообще — не учитываем;
///   * без запрета уже на потолке — цель открыта, стратегия не должна её сломать;
///   * без запрета ниже потолка — цель заблокирована, стратегии её чинят.
/// Счёт стратегии — сумма долей от потолка по учитываемым целям.
pub fn grade(res: &mut ScanResult) {
    let score_of = |m: &BTreeMap<String, CheckRes>, tid: &str| m.get(tid).map(|r| r.score).unwrap_or(0.0);
    let mut meta = BTreeMap::new();
    for t in &res.targets {
        let base = score_of(&res.baseline, &t.id);
        let mut cap = base;
        for r in res.rows.iter().filter(|r| r.state == "done") {
            cap = cap.max(score_of(&r.results, &t.id));
        }
        let status = if cap == 0.0 { "dead" } else if base >= cap { "open" } else { "blocked" };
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
        let part: Vec<f64> = counted.iter().map(|tid| (score_of(&r.results, tid) / meta[*tid].cap).min(1.0)).collect();
        r.score = py_round(part.iter().sum(), 2);
        r.of = Some(n);
        r.fixed = Some(counted.iter().zip(&part).filter(|(tid, p)| meta[**tid].status == "blocked" && **p >= 1.0).count());
        r.broke = Some(counted.iter().zip(&part).filter(|(tid, p)| meta[**tid].status == "open" && **p < 1.0).count());
        // идеальная — всё учитываемое проходит, частичная — хоть что-то
        let g = if n > 0 && r.score >= n as f64 - 1e-9 { "ideal" } else if r.score > 0.0 { "partial" } else { "broken" };
        r.grade = Some(g.into());
        r.avg_ms = Some(py_round_int(r.ms.unwrap_or(0) as f64 / ntargets.max(1) as f64));
    }
    res.blocked = meta.values().filter(|m| m.status == "blocked").count();
    res.meta = meta;
    res.counted = n;
    res.best = None;
    let mut best: Option<&Row> = None;
    for r in res.rows.iter().filter(|r| r.state == "done") {
        let k = |r: &Row| (r.score, -(r.broke.unwrap_or(0) as i64), -(r.avg_ms.unwrap_or(0) as i64));
        let better = match best {
            None => true,
            Some(b) => {
                let (a, c) = (k(r), k(b));
                a.0 > c.0 || (a.0 == c.0 && (a.1, a.2) > (c.1, c.2))
            }
        };
        if better {
            best = Some(r);
        }
    }
    res.best = best.map(|r| r.strategy.clone());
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
    serde_json::from_str(&text).ok()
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
    use std::os::windows::process::CommandExt;
    let exe = zapret::winws_exe(pack);
    let mut proc = Command::new(&exe)
        .args(args.iter().map(|a| a.replace('"', "")))
        .current_dir(pack.join("bin"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(winutil::CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| Error(format!("не удалось запустить {}: {e}", exe.display())))?;
    std::thread::sleep(Duration::from_secs(2)); // драйвер WinDivert и списки грузятся ~1–2 с
    match proc.try_wait() {
        Ok(Some(st)) => bail!("{} завершился с кодом {}", zapret::WINWS_EXE, st.code().unwrap_or(-1)),
        Ok(None) => Ok(proc),
        Err(e) => {
            let _ = proc.kill();
            let _ = proc.wait();
            Err(Error(format!("{}: {e}", zapret::WINWS_EXE)))
        }
    }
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
    start: &'a dyn Fn(&str) -> Res<Option<Child>>,
    stop: &'a dyn Fn(Option<Child>),
    save: &'a dyn Fn(&ScanResult) -> Res<()>,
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
    let blocked = res.baseline.values().filter(|r| r.score < 1.0).count();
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
                let results = (d.check)(&res.targets);
                (d.stop)(proc);
                let row = &mut res.rows[i];
                row.score = py_round(results.values().map(|r| r.score).sum(), 2);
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

    for row in &mut res.rows {
        if row.state == "pending" {
            row.state = "skipped".into(); // остановили раньше — в сохранённом результате не «в очереди»
        }
    }
    grade(res);
    if let Some(best) = res.best.as_ref().and_then(|b| res.rows.iter().find(|r| &r.strategy == b)) {
        job.ok(format!(
            "Лучшая: {} — {} из {}, в среднем {} мс",
            best.strategy,
            fmt_g(best.score),
            res.counted,
            best.avg_ms.unwrap_or(0)
        ));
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
    (d.save)(res)?;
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
    let out = suspend::suspended(zdir, &log, Some("any"), false, |was| {
        job.say(format!(
            "Служба: {}, IPSet: {} → временно «Все», чтобы стратегия трогала все цели",
            was.service.as_deref().unwrap_or("не установлена"),
            was.ipset
        ));
        let p = payload.as_path();
        let deps = Deps {
            check: &|t| check_all(t, p),
            start: &|s| start_winws(zdir, s).map(Some),
            stop: &stop_winws,
            save: &save_last,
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
        let c = FakeCurl::new(&[(0, "200", ""), (35, "", "curl: (35) TLS 1.3 NOT SUPPORTED")]);
        let r = check_url_with(&url_target(), None, &|a, d| c.call(a, d), &fast_hello);
        assert_eq!(r.score, 0.75);
        assert_eq!(r.detail, "TLS1.2 200; TLS1.3 не поддерживается");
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

    fn run_with(checks: Vec<BTreeMap<String, CheckRes>>, start_fail: &[&str]) -> (ScanResult, Job, Option<ScanResult>) {
        let targets: Vec<Target> = ["a", "b"].iter().map(|i| {
            let mut t = target(i, i, "url", "g");
            t.url = Some(format!("https://{i}"));
            t
        }).collect();
        let mut res = new_result(targets, &["general".into(), "general (ALT)".into()]);
        let job = Job::detached(super::super::jobs::Kind::Scan);
        let checks = RefCell::new(checks.into_iter());
        let saved = RefCell::new(None);
        let deps = Deps {
            check: &|_| checks.borrow_mut().next().expect("лишняя проверка"),
            start: &|s| if start_fail.contains(&s) { Err(Error("winws завершился с кодом 1".into())) } else { Ok(None) },
            stop: &|_| {},
            save: &|r| {
                *saved.borrow_mut() = Some(r.clone());
                Ok(())
            },
        };
        scan_body(&job, &mut res, &deps).unwrap();
        (res, job, saved.into_inner())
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
        let path = std::env::temp_dir().join(format!("pipo-scan-last-{}-{}.json", std::process::id(), super::super::Rng::new().next_u64()));
        // файл Python-версии: целые баллы, null-порт, строки без части полей
        let py = r#"{"targets": [{"id": "a", "name": "a", "kind": "ip", "group": "g", "host": "1.1.1.1", "port": null}],
            "baseline": {"a": {"score": 1, "detail": "", "ms": 5}},
            "rows": [{"strategy": "s", "state": "skipped", "results": {}, "score": 0, "grade": "failed"}],
            "best": null, "meta": {"a": {"cap": 1, "status": "open"}}, "counted": 1, "blocked": 0, "finished_at": 1.5}"#;
        std::fs::write(&path, py).unwrap();
        let r = load_last_from(&path).unwrap();
        assert_eq!(r.baseline["a"].score, 1.0);
        assert_eq!(r.rows[0].grade.as_deref(), Some("failed"));
        save_last_to(&path, &r).unwrap();
        assert_eq!(load_last_from(&path), Some(r));
        let _ = std::fs::remove_file(&path);
    }
}

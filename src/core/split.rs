//! Сплит: что идёт через запрет, а что напрямую (управление списками в lists\), GeoIP, ASN,
//! игровые профили, сборка ipset-all.txt. Перенесено из app/split.py; data\split.json — тот же
//! формат, что у Python-версии (файлы пользователей читаются).
//!
//! Запрет не прокси: он «ломает» DPI только для трафика, попавшего под его списки. Поэтому сплит —
//! это управление списками:
//!
//!     домен   + «через запрет» -> lists\list-general-user.txt
//!     домен   + «напрямую»     -> lists\list-exclude-user.txt
//!     IP/CIDR + «через запрет» -> добавляется в lists\ipset-all.txt
//!     IP/CIDR + «напрямую»     -> lists\ipset-exclude-user.txt (исключение сильнее включения)
//!     программа                -> lists\apps-general-user.txt и apps-exclude-user.txt (см. programs)
//!
//! Игровые профили — наборы подсетей в lists\ipset-<slug>.txt. ipset-all.txt собирается как
//! «базовый список» (data\ipset-base.txt) + всё, что пользователь направил через запрет.
//!
//! Адресная арифметика (CIDR, collapse, subtract, summarize) — своя, на u32/u128 интервалах.
//! Все операции с файлами данных — во внутренних функциях с папкой данных параметром (`d`),
//! чтобы тесты не зависели от общей data_dir().

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::programs::{self, Programs};
use super::settings::{self, read_text, write_text_atomic};
use super::zapret::{self, PLACEHOLDER_DOMAIN, PLACEHOLDER_IP};
use super::{net, presets, Error, Res};
use crate::bail;

pub const ROUTES_RULE: [&str; 2] = ["direct", "zapret"];
pub const ROUTES_PROFILE: [&str; 3] = ["off", "direct", "zapret"];
const HEADER: &str = "# Managed by Pipo Alexey. Edit rules in the UI, manual edits will be overwritten.\n";
const USER_LISTS: [&str; 3] = ["list-general-user.txt", "list-exclude-user.txt", "ipset-exclude-user.txt"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rule {
    pub value: String,
    /// domain | ip | geo (value — код страны, например RU) | app (value — имя exe)
    pub kind: String,
    /// direct | zapret
    pub route: String,
    #[serde(default)]
    pub note: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default = "new_id")]
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    pub name: String,
    pub slug: String,
    /// off | direct | zapret
    #[serde(default = "off")]
    pub route: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub created_by_app: bool,
    #[serde(default)]
    pub domains: Vec<String>,
    #[serde(default)]
    pub asns: Vec<u32>,
    /// имена exe
    #[serde(default)]
    pub programs: Vec<String>,
    #[serde(default)]
    pub preset: Option<String>,
    #[serde(default = "new_id")]
    pub id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct State {
    #[serde(default)]
    pub rules: Vec<Rule>,
    #[serde(default)]
    pub profiles: Vec<Profile>,
    #[serde(default)]
    pub ipset_all_sha: Option<String>,
    #[serde(default)]
    pub applied_at: Option<f64>,
}

fn yes() -> bool {
    true
}

fn off() -> String {
    "off".into()
}

/// 10 шестнадцатеричных знаков, как uuid4().hex[:10].
pub fn new_id() -> String {
    let x = super::Rng::new().next_u64();
    format!("{:010x}", x >> 24)
}

fn new_rule(value: String, kind: &str, route: &str, note: &str) -> Rule {
    Rule { value, kind: kind.into(), route: route.into(), note: note.into(), enabled: true, id: new_id() }
}

fn new_profile(name: String, slug: String) -> Profile {
    Profile {
        name,
        slug,
        route: off(),
        note: String::new(),
        created_by_app: false,
        domains: Vec::new(),
        asns: Vec::new(),
        programs: Vec::new(),
        preset: None,
        id: new_id(),
    }
}

/// Сплит держит один замок на чтение-изменение-запись split.json и списков.
static LOCK: Mutex<()> = Mutex::new(());

fn locked() -> std::sync::MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Сделать под тем же замком, что и остальные правки сплита.
pub(super) fn with_lock<T>(f: impl FnOnce() -> T) -> T {
    let _g = locked();
    f()
}

fn d() -> PathBuf {
    settings::data_dir()
}

/// Загрузка для сплита: url → текст.
pub(crate) type Fetch<'a> = &'a dyn Fn(&str) -> Res<String>;

pub(super) fn geo_fetch(url: &str) -> Res<String> {
    net::http_get_text(url, Duration::from_secs(20))
}

pub(super) fn asn_fetch(url: &str) -> Res<String> {
    net::http_get_text(url, Duration::from_secs(30))
}

// ---------- адреса ----------

/// Подсеть: адрес (уже с обнулёнными битами хоста) и длина префикса.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Net {
    v6: bool,
    addr: u128,
    prefix: u8,
}

fn bits(v6: bool) -> u8 {
    if v6 { 128 } else { 32 }
}

fn host_mask(v6: bool, prefix: u8) -> u128 {
    let h = bits(v6) - prefix;
    match h {
        0 => 0,
        128 => u128::MAX,
        _ => (1u128 << h) - 1,
    }
}

impl Net {
    fn new(v6: bool, addr: u128, prefix: u8) -> Self {
        Net { v6, addr: addr & !host_mask(v6, prefix) & max_addr(v6), prefix }
    }

    fn last(&self) -> u128 {
        self.addr | host_mask(self.v6, self.prefix)
    }

    fn is_host(&self) -> bool {
        self.prefix == bits(self.v6)
    }
}

fn max_addr(v6: bool) -> u128 {
    if v6 { u128::MAX } else { u32::MAX as u128 }
}

fn ascii_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// IPv4 как ipaddress.IPv4Address: 4 десятичных октета, без ведущих нулей.
fn parse_v4(s: &str) -> Option<u32> {
    let mut out = 0u32;
    let mut n = 0;
    for part in s.split('.') {
        n += 1;
        if n > 4 || !ascii_digits(part) || part.len() > 3 || (part.len() > 1 && part.starts_with('0')) {
            return None;
        }
        let v: u32 = part.parse().ok()?;
        if v > 255 {
            return None;
        }
        out = (out << 8) | v;
    }
    (n == 4).then_some(out)
}

/// IPv6 как ipaddress.IPv6Address (без зоны %…).
fn parse_v6(s: &str) -> Option<u128> {
    if s.is_empty() || s.contains('%') {
        return None;
    }
    let mut parts: Vec<String> = s.split(':').map(str::to_owned).collect();
    if parts.len() < 3 {
        return None;
    }
    if parts.last().is_some_and(|p| p.contains('.')) {
        let v4 = parse_v4(&parts.pop()?)?;
        parts.push(format!("{:x}", v4 >> 16));
        parts.push(format!("{:x}", v4 & 0xFFFF));
    }
    if parts.len() > 9 {
        return None;
    }
    let mut skip = None;
    for (i, p) in parts.iter().enumerate().take(parts.len() - 1).skip(1) {
        if p.is_empty() {
            if skip.is_some() {
                return None;
            }
            skip = Some(i);
        }
    }
    let (hi, lo, skipped) = if let Some(si) = skip {
        let mut hi = si;
        let mut lo = parts.len() - si - 1;
        if parts[0].is_empty() {
            if hi != 1 {
                return None;
            }
            hi = 0;
        }
        if parts.last().is_some_and(|p| p.is_empty()) {
            if lo != 1 {
                return None;
            }
            lo = 0;
        }
        let skipped = 8i32 - (hi + lo) as i32;
        if skipped < 1 {
            return None;
        }
        (hi, lo, skipped as u32)
    } else {
        if parts.len() != 8 || parts[0].is_empty() || parts[7].is_empty() {
            return None;
        }
        (8, 0, 0)
    };
    let hextet = |p: &str| -> Option<u128> {
        if p.is_empty() || p.len() > 4 || !p.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        u128::from_str_radix(p, 16).ok()
    };
    let mut ip = 0u128;
    for p in &parts[..hi] {
        ip = (ip << 16) | hextet(p)?;
    }
    ip = ip.checked_shl(16 * skipped).unwrap_or(0);
    for p in &parts[parts.len() - lo..] {
        ip = (ip << 16) | hextet(p)?;
    }
    Some(ip)
}

/// Длина префикса из маски: n единиц слева, остальное нули.
fn prefix_from_mask(m: u32) -> Option<u8> {
    let p = m.leading_ones();
    (m.checked_shl(p).unwrap_or(0) == 0).then_some(p as u8)
}

/// ipaddress.ip_network(s, strict=False): сначала IPv4, потом IPv6.
fn parse_net(s: &str) -> Option<Net> {
    let mut it = s.split('/');
    let addr = it.next()?;
    let pre = it.next();
    if it.next().is_some() {
        return None;
    }
    if let Some(a) = parse_v4(addr) {
        let prefix = match pre {
            None => 32,
            Some(p) if ascii_digits(p) && p.parse::<u32>().is_ok_and(|v| v <= 32) => p.parse::<u32>().ok()? as u8,
            Some(p) => {
                let m = parse_v4(p)?;
                prefix_from_mask(m).or_else(|| prefix_from_mask(!m))?
            }
        };
        return Some(Net::new(false, a as u128, prefix));
    }
    let a = parse_v6(addr)?;
    let prefix = match pre {
        None => 128,
        Some(p) if ascii_digits(p) => {
            let v: u32 = p.parse().ok()?;
            if v > 128 {
                return None;
            }
            v as u8
        }
        Some(_) => return None,
    };
    Some(Net::new(true, a, prefix))
}

fn fmt_v4(a: u32) -> String {
    let b = a.to_be_bytes();
    format!("{}.{}.{}.{}", b[0], b[1], b[2], b[3])
}

/// Как str(IPv6Address) в Python 3.14: сжатая запись, IPv4-mapped — с точками.
fn fmt_v6(a: u128) -> String {
    if a >> 32 == 0xFFFF {
        return format!("::ffff:{}", fmt_v4(a as u32));
    }
    let hextets: Vec<u16> = (0..8).rev().map(|i| (a >> (16 * i)) as u16).collect();
    let (mut best_start, mut best_len) = (usize::MAX, 0);
    let (mut cur_start, mut cur_len) = (usize::MAX, 0);
    for (i, &h) in hextets.iter().enumerate() {
        if h == 0 {
            cur_len += 1;
            if cur_start == usize::MAX {
                cur_start = i;
            }
            if cur_len > best_len {
                best_len = cur_len;
                best_start = cur_start;
            }
        } else {
            cur_len = 0;
            cur_start = usize::MAX;
        }
    }
    let hx = |hs: &[u16]| hs.iter().map(|h| format!("{h:x}")).collect::<Vec<_>>().join(":");
    if best_len > 1 {
        let end = best_start + best_len;
        format!("{}::{}", hx(&hextets[..best_start]), hx(&hextets[end..]))
    } else {
        hx(&hextets)
    }
}

fn fmt_addr(v6: bool, a: u128) -> String {
    if v6 { fmt_v6(a) } else { fmt_v4(a as u32) }
}

impl std::fmt::Display for Net {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", fmt_addr(self.v6, self.addr), self.prefix)
    }
}

/// summarize_address_range: минимальный набор CIDR, покрывающий [first, last].
fn summarize(v6: bool, mut first: u128, last: u128, out: &mut Vec<Net>) {
    let width = bits(v6) as u32;
    while first <= last {
        let tz = if first == 0 { width } else { first.trailing_zeros().min(width) };
        let span = last - first; // число адресов − 1
        let fit = if span == u128::MAX { 128 } else { 128 - (span + 1).leading_zeros() - 1 };
        let nbits = tz.min(fit);
        out.push(Net { v6, addr: first, prefix: (width - nbits) as u8 });
        let step = if nbits >= 128 { None } else { first.checked_add(1u128 << nbits) };
        match step {
            Some(next) if next <= max_addr(v6) && next != 0 => first = next,
            _ => break,
        }
    }
}

/// Подсети по версиям ([v4, v6]) как слитые интервалы адресов, по возрастанию.
type Intervals = [Vec<(u128, u128)>; 2];

fn to_intervals<S: AsRef<str>>(nets: &[S]) -> Intervals {
    let mut out: Intervals = [Vec::new(), Vec::new()];
    for s in nets {
        if let Some(n) = parse_net(s.as_ref()) {
            out[n.v6 as usize].push((n.addr, n.last()));
        }
    }
    for v in out.iter_mut() {
        v.sort_unstable();
        let mut merged: Vec<(u128, u128)> = Vec::with_capacity(v.len());
        for &(s, e) in v.iter() {
            match merged.last_mut() {
                Some(last) if last.1 == u128::MAX || s <= last.1 + 1 => last.1 = last.1.max(e),
                _ => merged.push((s, e)),
            }
        }
        merged.shrink_to_fit();
        *v = merged;
    }
    out
}

/// Кеш интервалов для coverage — как в Python, не больше 8 записей.
type CoverKey = (usize, u64, u64);
static COVER_CACHE: Mutex<Vec<(CoverKey, Arc<Intervals>)>> = Mutex::new(Vec::new());

fn cover_key(pool: &[String]) -> CoverKey {
    let h = |items: &[String]| {
        let mut s = std::collections::hash_map::DefaultHasher::new();
        items.hash(&mut s);
        s.finish()
    };
    let n = pool.len();
    (n, h(&pool[..n.min(50)]), h(&pool[n.saturating_sub(50)..]))
}

fn pool_intervals(pool: &[String]) -> Arc<Intervals> {
    let key = cover_key(pool);
    {
        let cache = COVER_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, iv)) = cache.iter().find(|(k, _)| *k == key) {
            return iv.clone();
        }
    }
    let iv = Arc::new(to_intervals(pool));
    let mut cache = COVER_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() >= 8 {
        cache.remove(0);
    }
    cache.push((key, iv.clone()));
    iv
}

/// Строки подсетей → (валидные в канонической записи, ошибочные). # ; // и пустые пропускаются.
pub fn parse_networks(text: &str) -> (Vec<String>, Vec<String>) {
    let (mut good, mut bad) = (Vec::new(), Vec::new());
    let mut seen = HashSet::new();
    for raw in zapret::py_lines(text) {
        let line = raw.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') || line.starts_with("//") {
            continue;
        }
        match parse_net(line) {
            Some(n) => {
                let s = n.to_string();
                if seen.insert(s.clone()) {
                    good.push(s);
                }
            }
            None => bad.push(line.to_owned()),
        }
    }
    (good, bad)
}

/// Сколько подсетей из nets целиком входят в pool.
pub fn coverage(nets: &[String], pool: &[String]) -> usize {
    let iv = pool_intervals(pool);
    nets.iter()
        .filter_map(|s| parse_net(s))
        .filter(|n| {
            let list = &iv[n.v6 as usize];
            let i = list.partition_point(|&(s, _)| s <= n.addr);
            i > 0 && list[i - 1].1 >= n.last()
        })
        .count()
}

/// Входит ли адрес в одну из подсетей pool.
pub fn covers(pool: &[String], ip: &std::net::IpAddr) -> bool {
    coverage(&[ip.to_string()], pool) == 1
}

/// nets − minus по диапазонам адресов; результат — минимальный набор CIDR.
pub fn subtract(nets: &[String], minus: &[String]) -> Vec<String> {
    let (a, b) = (to_intervals(nets), to_intervals(minus));
    let mut out: Vec<Net> = Vec::new();
    for v6 in [false, true] {
        let holes = &b[v6 as usize];
        let mut j = 0;
        for &(start, end) in &a[v6 as usize] {
            let mut cur = start;
            let mut done = false;
            while j < holes.len() && holes[j].1 < cur {
                j += 1;
            }
            let mut k = j;
            while k < holes.len() && holes[k].0 <= end && !done {
                let (hs, he) = holes[k];
                if hs > cur {
                    summarize(v6, cur, hs - 1, &mut out);
                }
                if he >= end {
                    done = true; // дыра закрыла остаток
                } else {
                    cur = cur.max(he + 1);
                }
                k += 1;
            }
            if !done && cur <= end {
                summarize(v6, cur, end, &mut out);
            }
        }
    }
    out.iter().map(Net::to_string).collect()
}

// ---------- нормализация ----------

/// Метки домена ASCII: `^(?=.{1,253}$)([a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z0-9-]{2,63}$`.
fn domain_ok(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    let ok_chars = |l: &str| l.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    let (last, rest) = labels.split_last().unwrap();
    for l in rest {
        let b = l.as_bytes();
        if b.is_empty() || b.len() > 63 || !ok_chars(l) || b[0] == b'-' || b[b.len() - 1] == b'-' {
            return false;
        }
    }
    (2..=63).contains(&last.len()) && ok_chars(last)
}

/// RFC 3492 (как кодек punycode в Python).
fn punycode(input: &[char]) -> String {
    const BASE: u32 = 36;
    const TMIN: u32 = 1;
    const TMAX: u32 = 26;
    fn adapt(mut delta: u32, points: u32, first: bool) -> u32 {
        delta = if first { delta / 700 } else { delta / 2 };
        delta += delta / points;
        let mut k = 0;
        while delta > ((BASE - TMIN) * TMAX) / 2 {
            delta /= BASE - TMIN;
            k += BASE;
        }
        k + (BASE - TMIN + 1) * delta / (delta + 38)
    }
    let digit = |d: u32| -> char { if d < 26 { (b'a' + d as u8) as char } else { (b'0' + (d - 26) as u8) as char } };
    let mut out: String = input.iter().filter(|c| c.is_ascii()).collect();
    let b = out.chars().count() as u32;
    let mut h = b;
    if b > 0 {
        out.push('-');
    }
    let (mut n, mut delta, mut bias) = (128u32, 0u32, 72u32);
    let total = input.len() as u32;
    while h < total {
        let m = input.iter().map(|&c| c as u32).filter(|&c| c >= n).min().unwrap_or(n);
        delta = delta.saturating_add((m - n).saturating_mul(h + 1));
        n = m;
        for &c in input {
            let c = c as u32;
            if c < n {
                delta = delta.saturating_add(1);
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
    out
}

/// Упрощённый nameprep (RFC 3491): регистр уже снижен; убираем «невидимые» знаки,
/// ß → ss, ς → σ; запрещённые знаки — ошибка. Полной таблицы NFKC здесь нет.
fn nameprep(label: &str) -> Option<String> {
    let mut out = String::with_capacity(label.len());
    for c in label.chars() {
        let u = c as u32;
        match u {
            0x00AD | 0x034F | 0x1806 | 0x180B..=0x180D | 0x200B..=0x200D | 0x2060 | 0xFE00..=0xFE0F | 0xFEFF => {}
            0x00DF => out.push_str("ss"),
            0x03C2 => out.push('σ'),
            0x00..=0x1F | 0x7F..=0x9F | 0x00A0 | 0x1680 | 0x2000..=0x200A | 0x200E | 0x200F | 0x2028..=0x202F
            | 0x205F | 0x206A..=0x206F | 0x2FF0..=0x2FFB | 0x3000 | 0x0340 | 0x0341 | 0xE000..=0xF8FF
            | 0xFFF9..=0xFFFF | 0xF0000.. => return None,
            _ => out.extend(c.to_lowercase()),
        }
    }
    Some(out)
}

/// host.encode("idna") (IDNA 2003): не-ASCII метки → xn--punycode.
pub(super) fn idna_encode(host: &str) -> Option<String> {
    if host.is_ascii() {
        let labels: Vec<&str> = host.split('.').collect();
        let (last, rest) = labels.split_last()?;
        if rest.iter().any(|l| l.is_empty() || l.len() >= 64) || last.len() >= 64 {
            return None;
        }
        return Some(host.to_owned());
    }
    let mut labels: Vec<&str> = host.split(['.', '\u{3002}', '\u{FF0E}', '\u{FF61}']).collect();
    let trailing = labels.last() == Some(&"");
    if trailing {
        labels.pop();
    }
    let mut out: Vec<String> = Vec::with_capacity(labels.len());
    for l in labels {
        let ascii_ok = |s: &str| (1..64).contains(&s.len());
        if l.is_ascii() {
            if !ascii_ok(l) {
                return None;
            }
            out.push(l.to_owned());
            continue;
        }
        let p = nameprep(l)?;
        if p.is_ascii() {
            if !ascii_ok(&p) {
                return None;
            }
            out.push(p);
            continue;
        }
        if p.starts_with("xn--") {
            return None;
        }
        let enc = format!("xn--{}", punycode(&p.chars().collect::<Vec<_>>()));
        if !ascii_ok(&enc) {
            return None;
        }
        out.push(enc);
    }
    let mut s = out.join(".");
    if trailing {
        s.push('.');
    }
    Some(s)
}

/// `^[0-9a-fA-F:.]+/\d{1,3}$`
fn looks_like_cidr(v: &str) -> bool {
    let Some((a, p)) = v.rsplit_once('/') else { return false };
    !a.is_empty()
        && a.bytes().all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
        && (1..=3).contains(&p.len())
        && p.bytes().all(|b| b.is_ascii_digit())
}

/// `^[a-z][a-z0-9+.-]*://` без учёта регистра.
fn strip_scheme(v: &str) -> &str {
    let Some(i) = v.find("://") else { return v };
    let scheme = &v[..i];
    let mut b = scheme.bytes();
    let first_ok = b.next().is_some_and(|c| c.is_ascii_alphabetic());
    if first_ok && b.all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'.' | b'-')) {
        &v[i + 3..]
    } else {
        v
    }
}

/// ("domain" | "ip" | "app", нормализованное значение). Принимает ссылки и пути к программам целиком. Ошибка — текст для
/// человека.
pub fn normalize(raw: &str) -> Res<(String, String)> {
    if let Some(exe) = programs::exe_name(raw) {
        return Ok(("app".into(), exe));
    }
    let v = strip_scheme(raw.trim());
    let v = if looks_like_cidr(v) { v } else { v.split(['/', '?', '#']).next().unwrap_or("") };
    if v.is_empty() {
        bail!("пустое значение");
    }
    let ip = |v: &str| parse_net(v.trim_matches(['[', ']'])).map(|n| ("ip".into(), if n.is_host() { fmt_addr(n.v6, n.addr) } else { n.to_string() }));
    if let Some(found) = ip(v) {
        return Ok(found);
    }
    let host = v.rsplit('@').next().unwrap_or(v);
    // `:\d+$` — порт
    let host = match host.rfind(':') {
        Some(i) if i + 1 < host.len() && host[i + 1..].chars().all(|c| c.is_ascii_digit()) => &host[..i],
        _ => host,
    };
    if let Some(found) = ip(host) {
        return Ok(found);
    }
    let host = host.trim_start_matches(['*', '.']).trim_end_matches('.').to_lowercase();
    let Some(host) = idna_encode(&host) else { bail!("некорректный домен: {raw}") };
    if !domain_ok(&host) {
        bail!("это не похоже ни на домен, ни на IP, ни на программу: {raw}");
    }
    Ok(("domain".into(), host))
}

/// Что вписать в правило: оно охватывает поддомены, поэтому «www.» лишнее.
pub fn bare(host: &str) -> &str {
    host.strip_prefix("www.").filter(|h| h.contains('.')).unwrap_or(host)
}

/// Сайты, подсети и программы из вставленного списка: (вид, значение), без повторов. Строки разделены новой строкой,
/// запятой или точкой с запятой, в каждой бывает и несколько адресов через пробел. Понимает и списки для VPN и
/// блокировщиков: «domain:site.com», «||site.com^». Второе значение — что похоже на адрес, но не он.
pub fn parse_values(text: &str) -> (Vec<(String, String)>, Vec<String>) {
    let (mut good, mut bad) = (Vec::new(), Vec::new());
    let (mut seen, mut odd) = (HashSet::new(), HashSet::new());
    let comment = |line: &&str| line.starts_with('#') || line.starts_with("//");
    for line in text.split(['\n', '\r', ',', ';']).map(str::trim).filter(|l| !comment(l)) {
        // слова без точки — подпись или начало имени: «C:\Program Files\Happ\Happ.exe», «World of Tanks.exe»
        let mut start = String::new();
        for word in words(line) {
            let word = word.trim_matches(['"', '\'', '«', '»']);
            let whole = if start.is_empty() { word.to_owned() } else { format!("{start} {word}") };
            let exe = programs::exe_name(&whole).or_else(|| programs::exe_name(word));
            if exe.is_none() && (word.contains('\\') || !word.strip_suffix(':').unwrap_or(word).contains(['.', ':'])) {
                start = whole;
                continue;
            }
            start.clear();
            let bare = ["domain:", "full:", "||", "+."].iter().fold(word, |w, p| w.strip_prefix(p).unwrap_or(w)).trim_end_matches('^');
            match exe.map_or_else(|| normalize(bare), |exe| Ok(("app".into(), exe))) {
                Ok(v) if seen.insert(v.clone()) => good.push(v),
                Ok(_) => {}
                Err(_) if odd.insert(word) => bad.push(word.to_owned()),
                Err(_) => {}
            }
        }
    }
    (good, bad)
}

/// Слова строки. То, что в кавычках, — одно слово.
fn words(line: &str) -> Vec<&str> {
    let (mut out, mut rest) = (Vec::new(), line);
    while !rest.is_empty() {
        let quoted = rest.strip_prefix('"').and_then(|r| r.split_once('"'));
        let (word, after) = quoted.unwrap_or_else(|| rest.split_once(char::is_whitespace).unwrap_or((rest, "")));
        out.push(word);
        rest = after.trim_start();
    }
    out
}

pub fn read_list(path: &Path) -> Vec<String> {
    let Ok(text) = read_text(path) else { return Vec::new() };
    zapret::py_lines(&text)
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with(';') && !l.starts_with("//"))
        .map(str::to_owned)
        .collect()
}

// ---------- хранилище ----------

fn state_file(d: &Path) -> PathBuf {
    d.join("split.json")
}

fn base_file_at(d: &Path) -> PathBuf {
    d.join("ipset-base.txt")
}

pub fn base_file() -> PathBuf {
    base_file_at(&d())
}

fn lists_dir(zdir: &Path) -> PathBuf {
    zdir.join("lists")
}

/// Пока запрета в папке нет, списки не меняем: папка вышла бы полупустой. Узнаём запрет по list-general.txt: его кладёт
/// только набор, а остальные списки могла завести и сама программа.
pub fn need_lists(zdir: &Path) -> Res<()> {
    if !lists_dir(zdir).join("list-general.txt").is_file() {
        bail!("запрет в папке {} не найден — установите его во вкладке «Обновления» или укажите другую папку в «Настройках»", zdir.display());
    }
    Ok(())
}

fn profile_file(zdir: &Path, p: &Profile) -> PathBuf {
    lists_dir(zdir).join(format!("ipset-{}.txt", p.slug))
}

fn save_state(d: &Path, st: &State) -> Res<()> {
    write_text_atomic(&state_file(d), &serde_json::to_string_pretty(st)?)
}

/// Файлы lists\ipset-*.txt: (slug, путь), по имени без учёта регистра.
fn ipset_files(zdir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(rd) = std::fs::read_dir(lists_dir(zdir)) else { return Vec::new() };
    let mut out: Vec<(String, PathBuf)> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let lower = name.to_lowercase();
            (lower.starts_with("ipset-") && lower.ends_with(".txt")).then(|| (name[6..name.len() - 4].to_owned(), e.path()))
        })
        .collect();
    out.sort_by_key(|(_, p)| p.to_string_lossy().to_lowercase());
    out
}

fn is_reserved_slug(slug: &str) -> bool {
    slug.starts_with("all") || slug.starts_with("exclude")
}

/// Списки папки записала программа. Если при этом в «Сплите» пусто, их не импортируем: 0.6.4 могла записать правило,
/// которое сама же отклонила.
fn written_by_us(zdir: &Path) -> bool {
    read_text(&lists_dir(zdir).join("list-general-user.txt")).is_ok_and(|t| t.contains(HEADER.trim_end()))
}

pub fn load(zdir: &Path) -> Res<State> {
    let _g = locked();
    load_at(&d(), zdir)
}

pub(crate) fn load_at(d: &Path, zdir: &Path) -> Res<State> {
    let sf = state_file(d);
    match std::fs::read(&sf) {
        Ok(bytes) => {
            let parsed = std::str::from_utf8(&bytes)
                .ok()
                .and_then(|t| serde_json::from_str::<State>(t.trim_start_matches('\u{feff}')).ok());
            if let Some(mut st) = parsed {
                // в «Сплите» пусто, а списки писали не мы: запрет поставили или указали позже — импортируем
                if st.rules.is_empty() && st.profiles.is_empty() && !written_by_us(zdir) {
                    return bootstrap(d, zdir, st);
                }
                // прошлые версии импортировали тысячи подсетей отдельными правилами — собрать в набор
                if bundle_imported_ips(&mut st, zdir)? {
                    save_state(d, &st)?;
                }
                return Ok(st);
            }
            // не удалось отложить — ошибка наружу, но не bootstrap поверх правил
            settings::put_aside(&sf)?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        // прочие ошибки (файл занят антивирусом, нет доступа) — это не порча: файл цел
        Err(e) => bail!("не удалось прочитать {}: {e}", sf.display()),
    }
    bootstrap(d, zdir, State::default())
}

fn pretty(slug: &str) -> String {
    if slug.to_lowercase() == "iracing" {
        return "iRacing".into();
    }
    // str.title()
    let mut out = String::new();
    let mut prev = false;
    for c in slug.replace(['-', '_'], " ").chars() {
        if c.is_alphabetic() {
            if prev {
                out.extend(c.to_lowercase());
            } else {
                out.extend(c.to_uppercase());
            }
            prev = true;
        } else {
            out.push(c);
            prev = false;
        }
    }
    out
}

/// Тысячи импортированных IP-правил — это не ручные правила, а развёрнутые страны или игры
/// прошлой установки: строки-правила бесполезны и тяжелы. Кладём их одним набором со своим
/// файлом — маршрут тот же «напрямую», а убрать или переключить его можно одной кнопкой.
/// true — состояние изменилось.
fn bundle_imported_ips(st: &mut State, zdir: &Path) -> Res<bool> {
    let is_imp = |r: &Rule| r.kind == "ip" && r.route == "direct" && r.note == "импорт";
    let n = st.rules.iter().filter(|r| is_imp(r)).count();
    if n <= IMPORT_AS_RULES_MAX {
        return Ok(false);
    }
    let nets: Vec<String> = st.rules.iter().filter(|r| is_imp(r) && r.enabled).map(|r| r.value.clone()).collect();
    let mut taken: HashSet<String> = st.profiles.iter().map(|p| p.slug.clone()).collect();
    taken.extend(ipset_files(zdir).into_iter().map(|(s, _)| s));
    let mut p = new_profile(format!("Импорт: {} подсетей напрямую", nets.len()), slugify("import-direct", &taken));
    p.route = "direct".into();
    p.created_by_app = true;
    p.note = "из lists/ipset-exclude-user.txt прошлой установки".into();
    write_profile_networks(zdir, &p, &nets.join("\n"))?;
    st.profiles.push(p);
    st.rules.retain(|r| !is_imp(r));
    Ok(true)
}
/// Больше стольких IP при первом запуске — это не ручные правила, а сгенерированный список.
const IMPORT_AS_RULES_MAX: usize = 50;

/// В «Сплите» пусто: импортируем то, что уже есть в пользовательских списках запрета, и запоминаем. known — пустое
/// состояние с диска: по его ipset_all_sha запись узнает, что в папке не наш ipset-all.txt.
fn bootstrap(d: &Path, zdir: &Path, known: State) -> Res<State> {
    let l = lists_dir(zdir);
    let mut st = known.clone();
    for (fname, route) in [("list-general-user.txt", "zapret"), ("list-exclude-user.txt", "direct")] {
        for line in read_list(&l.join(fname)) {
            if line == PLACEHOLDER_DOMAIN {
                continue;
            }
            if let Ok((kind, val)) = normalize(&line) {
                st.rules.push(new_rule(val, &kind, route, "импорт"));
            }
        }
    }
    let mut profile_sets: HashMap<String, HashSet<String>> = HashMap::new();
    for (slug, f) in ipset_files(zdir) {
        if is_reserved_slug(&slug) {
            continue;
        }
        let text = read_text(&f)?;
        profile_sets.insert(slug.clone(), parse_networks(&text).0.into_iter().collect());
        let mut p = new_profile(String::new(), slug.clone());
        match presets::get(&slug) {
            Some(pr) => {
                p.name = pr.name.into();
                p.domains = pr.domains.iter().map(|s| s.to_string()).collect();
                p.asns = pr.asns.iter().map(|a| a.asn).collect();
                p.preset = Some(slug.clone());
            }
            None => p.name = pretty(&slug),
        }
        st.profiles.push(p);
    }
    let exclude_list = read_list(&l.join("ipset-exclude-user.txt"));
    let exclude_user: HashSet<String> = exclude_list.iter().cloned().collect();
    let mut seen = HashSet::new();
    let mut ips = Vec::new();
    for line in &exclude_list {
        if line == PLACEHOLDER_IP || !seen.insert(line.clone()) {
            continue;
        }
        if !profile_sets.values().any(|s| s.contains(line)) {
            if let Ok((kind, val)) = normalize(line) {
                ips.push((kind, val));
            }
        }
    }
    for (kind, val) in ips {
        st.rules.push(new_rule(val, &kind, "direct", "импорт"));
    }
    bundle_imported_ips(&mut st, zdir)?;
    let current_all =
        read_list(&if zapret::ipset_mode(zdir) == "loaded" { zapret::ipset_all(zdir) } else { l.join("ipset-all.txt.backup") });
    for p in st.profiles.iter_mut() {
        let Some(nets) = profile_sets.get(&p.slug).filter(|n| !n.is_empty()) else { continue };
        if nets.is_subset(&exclude_user) {
            p.route = "direct".into();
        } else {
            let mut sorted: Vec<String> = nets.iter().cloned().collect();
            sorted.sort();
            if coverage(&sorted, &current_all) == nets.len() {
                p.route = "zapret".into();
            }
        }
    }
    ensure_base(d, zdir, Some(&profile_sets), false)?;
    // пустое не запоминаем: запрет ещё могут поставить
    if st != known {
        save_state(d, &st)?;
    }
    Ok(st)
}

fn ensure_base(d: &Path, zdir: &Path, profile_sets: Option<&HashMap<String, HashSet<String>>>, applied: bool) -> Res<()> {
    let bf = base_file_at(d);
    // пустой файл — не база: списков ещё не было, и стоит посмотреть снова. Но если правила уже применяли, в папке наш
    // сборный список, а не база: её вернёт «Обновить списки»
    if bf.exists() && (applied || !read_list(&bf).is_empty()) {
        return Ok(());
    }
    let l = lists_dir(zdir);
    let src = if zapret::ipset_mode(zdir) == "loaded" { zapret::ipset_all(zdir) } else { l.join("ipset-all.txt.backup") };
    let mut lines = read_list(&src);
    // если ipset-all уже содержит вмёржённый профиль (add-iracing-ipset.ps1) и есть
    // «чистая» копия до слияния — берём её как базу
    let mut pres: Vec<(String, PathBuf)> = std::fs::read_dir(&l)
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().into_owned();
                    let i = name.to_lowercase().find(".pre-")?;
                    name.to_lowercase().starts_with("ipset-all.txt.pre-").then(|| (name[i + 5..].to_owned(), e.path()))
                })
                .collect()
        })
        .unwrap_or_default();
    pres.sort_by_key(|(_, p)| p.to_string_lossy().to_lowercase());
    let current: HashSet<String> = lines.iter().cloned().collect();
    for (slug, pre) in pres {
        let prof: HashSet<String> = match profile_sets.and_then(|m| m.get(&slug)).filter(|s| !s.is_empty()) {
            Some(s) => s.clone(),
            None => read_list(&l.join(format!("ipset-{slug}.txt"))).into_iter().collect(),
        };
        let pre_lines = read_list(&pre);
        if pre_lines.is_empty() {
            continue;
        }
        let union: HashSet<String> = pre_lines.iter().cloned().chain(prof).collect();
        if union == current {
            lines = pre_lines;
            break;
        }
    }
    set_base_at(d, &lines)
}

fn set_base_at(d: &Path, lines: &[String]) -> Res<()> {
    write_text_atomic(&base_file_at(d), &(lines.join("\n") + "\n"))
}

pub fn set_base(lines: &[String]) -> Res<()> {
    set_base_at(&d(), lines)
}

/// Что изменило обновление списка: «+12 подсетей, −3 подсети» или «без изменений».
pub fn changes(old: &[String], new: &[String]) -> String {
    let (o, n): (HashSet<&str>, HashSet<&str>) = (old.iter().map(String::as_str).collect(), new.iter().map(String::as_str).collect());
    let (add, del) = (n.difference(&o).count(), o.difference(&n).count());
    if add == 0 && del == 0 {
        return "без изменений".into();
    }
    let word = |n: usize| match (n % 10, n % 100) {
        (1, x) if x != 11 => "подсеть",
        (2..=4, x) if !(12..=14).contains(&x) => "подсети",
        _ => "подсетей",
    };
    let mut parts = Vec::new();
    if add > 0 {
        parts.push(format!("+{add} {}", word(add)));
    }
    if del > 0 {
        parts.push(format!("−{del} {}", word(del)));
    }
    parts.join(", ")
}

/// Перекачать диапазоны одной страны и пересобрать списки. → что изменилось.
pub fn refresh_geo(zdir: &Path, cc: &str) -> Res<String> {
    refresh_geo_at(&d(), zdir, cc, &geo_fetch)
}

pub(crate) fn refresh_geo_at(d: &Path, zdir: &Path, cc: &str, fetch: Fetch) -> Res<String> {
    let cc = normalize_country(cc)?;
    let old = geo_networks_at(d, &cc);
    let new = fetch_geo_with(d, &cc, fetch)?;
    let _g = locked();
    apply_at(d, zdir, None, None, true)?;
    Ok(changes(&old, &new))
}

// ---------- GeoIP ----------

/// Диапазоны стран из данных региональных регистраторов (RIR), обновляются ежедневно.
const GEO_URLS: [&str; 2] = [
    "https://raw.githubusercontent.com/ipverse/country-ip-blocks/master/country/{cc}/ipv{v}-aggregated.txt",
    "https://raw.githubusercontent.com/ipverse/rir-ip/master/country/{cc}/ipv{v}-aggregated.txt",
];

fn geo_file(d: &Path, cc: &str) -> PathBuf {
    d.join("geo").join(format!("{}.txt", cc.to_lowercase()))
}

pub fn normalize_country(raw: &str) -> Res<String> {
    let mut cc = raw.trim().to_uppercase();
    if let Some(rest) = cc.strip_prefix("GEO:") {
        cc = rest.to_owned();
    }
    if cc.len() != 2 || !cc.bytes().all(|b| b.is_ascii_uppercase()) {
        bail!("код страны — две латинские буквы, например RU");
    }
    Ok(cc)
}

pub fn fetch_geo(cc: &str) -> Res<Vec<String>> {
    fetch_geo_with(&d(), cc, &geo_fetch)
}

/// Скачать диапазоны страны (IPv4+IPv6) в data\geo\<cc>.txt.
pub(crate) fn fetch_geo_with(d: &Path, cc: &str, fetch: Fetch) -> Res<Vec<String>> {
    let mut nets = Vec::new();
    for v in [4, 6] {
        let mut last_err = None;
        let mut got = false;
        for tpl in GEO_URLS {
            let url = tpl.replace("{cc}", &cc.to_lowercase()).replace("{v}", &v.to_string());
            match fetch(&url) {
                Ok(text) => {
                    nets.extend(parse_networks(&text).0);
                    got = true;
                    break;
                }
                Err(e) => last_err = Some(e),
            }
        }
        if !got && v == 4 {
            bail!("не удалось скачать диапазоны страны {cc}: {}", last_err.map(|e| e.0).unwrap_or_default());
        }
    }
    if nets.is_empty() {
        bail!("для страны {cc} нет диапазонов");
    }
    write_text_atomic(&geo_file(d, cc), &(nets.join("\n") + "\n"))?;
    Ok(nets)
}

fn geo_networks_at(d: &Path, cc: &str) -> Vec<String> {
    read_list(&geo_file(d, cc))
}

pub fn geo_networks(cc: &str) -> Vec<String> {
    geo_networks_at(&d(), cc)
}

// ---------- ASN ----------

const RIPESTAT_URL: &str = "https://stat.ripe.net/data/announced-prefixes/data.json?resource=AS{asn}&sourceapp=pipo-alexey";

fn asn_file(d: &Path, asn: u32) -> PathBuf {
    d.join("asn").join(format!("AS{asn}.txt"))
}

pub fn fetch_asn(asn: u32) -> Res<Vec<String>> {
    fetch_asn_with(&d(), asn, &asn_fetch)
}

pub(crate) fn fetch_asn_with(d: &Path, asn: u32, fetch: Fetch) -> Res<Vec<String>> {
    let prefixes = (|| -> Res<Vec<String>> {
        let text = fetch(&RIPESTAT_URL.replace("{asn}", &asn.to_string()))?;
        let data: serde_json::Value = serde_json::from_str(&text)?;
        let list = data
            .get("data")
            .and_then(|d| d.get("prefixes"))
            .and_then(|p| p.as_array())
            .ok_or_else(|| Error("нет data.prefixes".into()))?;
        list.iter()
            .map(|p| p.get("prefix").and_then(|x| x.as_str()).map(str::to_owned).ok_or_else(|| Error("нет prefix".into())))
            .collect()
    })()
    .map_err(|e| Error(format!("RIPEstat не отдал префиксы AS{asn}: {e}")))?;
    let (nets, _) = parse_networks(&prefixes.join("\n"));
    if !nets.is_empty() {
        // пустой ответ не затирает прошлый кеш
        write_text_atomic(&asn_file(d, asn), &(nets.join("\n") + "\n"))?;
    }
    Ok(nets)
}

fn asn_networks_at(d: &Path, asn: u32) -> Vec<String> {
    read_list(&asn_file(d, asn))
}

pub fn asn_networks(asn: u32) -> Vec<String> {
    asn_networks_at(&d(), asn)
}

// ---------- операции ----------

fn find_rule<'a>(st: &'a mut State, id: &str) -> Res<&'a mut Rule> {
    st.rules.iter_mut().find(|r| r.id == id).ok_or_else(|| Error("не найдено".into()))
}

fn find_profile<'a>(st: &'a mut State, id: &str) -> Res<&'a mut Profile> {
    st.profiles.iter_mut().find(|p| p.id == id).ok_or_else(|| Error("не найдено".into()))
}

fn clip(s: &str, n: usize) -> String {
    s.trim().chars().take(n).collect()
}

/// kind: None — определить по значению; Some("geo") — страна.
pub fn add_rule(zdir: &Path, value: &str, route: &str, note: &str, kind: Option<&str>) -> Res<Rule> {
    add_rule_at(&d(), zdir, value, route, note, kind, &geo_fetch, true)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn add_rule_at(
    d: &Path,
    zdir: &Path,
    value: &str,
    route: &str,
    note: &str,
    kind: Option<&str>,
    fetch: Fetch,
    lock: bool,
) -> Res<Rule> {
    if !ROUTES_RULE.contains(&route) {
        bail!("route: direct или zapret");
    }
    let (kind, val) = if kind == Some("geo") || value.trim().to_lowercase().starts_with("geo:") {
        let cc = normalize_country(value)?;
        if geo_networks_at(d, &cc).is_empty() {
            fetch_geo_with(d, &cc, fetch)?;
        }
        ("geo".to_owned(), cc)
    } else {
        normalize(value)?
    };
    let _g = lock.then(locked);
    let mut st = load_at(d, zdir)?;
    let rule = put_rule(&mut st, &kind, val, route, note).clone();
    apply_state(d, zdir, &mut st, None, true)?;
    Ok(rule)
}

/// Добавить правило; такое уже есть — поменять ему маршрут и включить.
fn put_rule<'a>(st: &'a mut State, kind: &str, value: String, route: &str, note: &str) -> &'a mut Rule {
    let i = st.rules.iter().position(|r| r.value == value && r.kind == kind).unwrap_or_else(|| {
        st.rules.push(new_rule(value, kind, route, ""));
        st.rules.len() - 1
    });
    let r = &mut st.rules[i];
    r.route = route.into();
    r.enabled = true;
    if !note.trim().is_empty() {
        r.note = clip(note, 200);
    }
    r
}

/// Добавить сразу много сайтов и подсетей: (вид, значение) из parse_values. → сколько правил было новых.
pub fn add_rules(zdir: &Path, values: &[(String, String)], route: &str, note: &str) -> Res<usize> {
    let _g = locked();
    add_rules_at(&d(), zdir, values, route, note)
}

fn add_rules_at(d: &Path, zdir: &Path, values: &[(String, String)], route: &str, note: &str) -> Res<usize> {
    if !ROUTES_RULE.contains(&route) {
        bail!("route: direct или zapret");
    }
    let mut st = load_at(d, zdir)?;
    let before = st.rules.len();
    for (kind, value) in values {
        put_rule(&mut st, kind, value.clone(), route, note);
    }
    let new = st.rules.len() - before;
    apply_state(d, zdir, &mut st, None, true)?;
    Ok(new)
}

/// Игра вместе с подсетями, которые вписаны руками: они лежат отдельным файлом.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Game {
    #[serde(flatten)]
    pub profile: Profile,
    #[serde(default)]
    pub networks: Vec<String>,
}

/// Все правила и игры — для переноса на другой компьютер.
pub(super) fn everything_at(d: &Path, zdir: &Path) -> Res<(Vec<Rule>, Vec<Game>)> {
    let st = load_at(d, zdir)?;
    let games = st.profiles.into_iter().map(|p| Game { networks: manual_networks(zdir, &p), profile: p }).collect();
    Ok((st.rules, games))
}

/// Что добавило слияние.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Merged {
    pub rules: usize,
    pub games: usize,
    /// что не вышло
    pub trouble: Vec<String>,
}

/// Добавить правила и игры с другого компьютера. Что уже есть, остаётся, но маршрут берёт оттуда, а домены и подсети
/// игр складываются. Правила могли прислать чужие: каждое значение разбирается заново.
pub(super) fn merge_at(d: &Path, zdir: &Path, rules: &[Rule], games: &[Game], geo: Fetch, asn: Fetch) -> Res<Merged> {
    need_lists(zdir)?;
    let mut st = load_at(d, zdir)?;
    let mut out = Merged::default();
    for r in rules {
        match merge_rule(d, &mut st, r, geo) {
            Ok(()) => out.rules += 1,
            Err(e) => out.trouble.push(format!("правило «{}» пропущено: {e}", clip(&r.value, 60))),
        }
    }
    for g in games {
        match merge_game(d, zdir, &mut st, g, asn) {
            Ok(None) => out.games += 1,
            Ok(Some(why)) => {
                out.games += 1;
                out.trouble.push(why);
            }
            Err(e) => out.trouble.push(format!("игра «{}» пропущена: {e}", clip(&g.profile.name, 60))),
        }
    }
    apply_state(d, zdir, &mut st, None, true)?;
    Ok(out)
}

fn merge_rule(d: &Path, st: &mut State, r: &Rule, geo: Fetch) -> Res<()> {
    if !ROUTES_RULE.contains(&r.route.as_str()) {
        bail!("непонятный маршрут");
    }
    let (kind, value) = if r.kind == "geo" {
        let cc = normalize_country(&r.value)?;
        if geo_networks_at(d, &cc).is_empty() {
            fetch_geo_with(d, &cc, geo)?;
        }
        ("geo".to_owned(), cc)
    } else {
        normalize(&r.value)?
    };
    put_rule(st, &kind, value, &r.route, &r.note).enabled = r.enabled;
    Ok(())
}

/// Some — игра добавлена, но не вся: текст, чего не хватает.
fn merge_game(d: &Path, zdir: &Path, st: &mut State, g: &Game, asn: Fetch) -> Res<Option<String>> {
    let (new, name) = (&g.profile, clip(&g.profile.name, 60));
    if name.is_empty() || !ROUTES_PROFILE.contains(&new.route.as_str()) {
        bail!("нет названия или непонятный маршрут");
    }
    let (domains, asns) = (clean_domains(&new.domains)?, clean_asns(&new.asns)?);
    let preset = new.preset.clone().filter(|p| presets::get(p).is_some());
    let same = |p: &Profile| if preset.is_some() { p.preset == preset } else { p.name.to_lowercase() == name.to_lowercase() };
    let at = st.profiles.iter().position(same);
    let mut p = match at {
        Some(i) => st.profiles[i].clone(),
        None => {
            let taken = st.profiles.iter().map(|p| p.slug.clone()).chain(ipset_files(zdir).into_iter().map(|(s, _)| s)).collect();
            let slug = slugify(preset.as_deref().unwrap_or(&name), &taken);
            Profile { created_by_app: true, preset, note: clip(&new.note, 200), ..new_profile(name.clone(), slug) }
        }
    };
    let networks = dedup(manual_networks(zdir, &p).into_iter().chain(g.networks.iter().cloned()));
    write_profile_networks(zdir, &p, &networks.join("\n"))?;
    p.route = new.route.clone();
    p.domains = dedup(std::mem::take(&mut p.domains).into_iter().chain(domains));
    p.programs = dedup(std::mem::take(&mut p.programs).into_iter().chain(clean_programs(&new.programs)?));
    let mut late = Vec::new();
    for a in asns {
        if !p.asns.contains(&a) {
            p.asns.push(a);
        }
        if asn_networks_at(d, a).is_empty() && fetch_asn_with(d, a, asn).is_err() {
            late.push(format!("AS{a}"));
        }
    }
    match at {
        Some(i) => st.profiles[i] = p,
        None => st.profiles.push(p),
    }
    Ok((!late.is_empty()).then(|| format!("игра «{name}»: не скачались подсети {}. Обновите их на вкладке «Игры»", late.join(", "))))
}

#[derive(Debug, Clone, Default)]
pub struct RulePatch {
    pub route: Option<String>,
    pub enabled: Option<bool>,
    pub note: Option<String>,
}

pub fn update_rule(zdir: &Path, rule_id: &str, patch: &RulePatch) -> Res<Rule> {
    let _g = locked();
    update_rule_at(&d(), zdir, rule_id, patch)
}

pub(crate) fn update_rule_at(d: &Path, zdir: &Path, rule_id: &str, patch: &RulePatch) -> Res<Rule> {
    let mut st = load_at(d, zdir)?;
    let r = find_rule(&mut st, rule_id)?;
    if let Some(route) = &patch.route {
        if !ROUTES_RULE.contains(&route.as_str()) {
            bail!("route: direct или zapret");
        }
        r.route = route.clone();
    }
    if let Some(en) = patch.enabled {
        r.enabled = en;
    }
    if let Some(note) = &patch.note {
        r.note = clip(note, 200);
    }
    let r = r.clone();
    apply_state(d, zdir, &mut st, None, true)?;
    Ok(r)
}

pub fn delete_rule(zdir: &Path, rule_id: &str) -> Res<()> {
    let _g = locked();
    delete_rule_at(&d(), zdir, rule_id)
}

pub(crate) fn delete_rule_at(d: &Path, zdir: &Path, rule_id: &str) -> Res<()> {
    let mut st = load_at(d, zdir)?;
    let i = st.rules.iter().position(|r| r.id == rule_id).ok_or_else(|| Error("не найдено".into()))?;
    st.rules.remove(i);
    apply_state(d, zdir, &mut st, None, true)?;
    Ok(())
}

fn slugify(name: &str, taken: &HashSet<String>) -> String {
    let lower = name.to_lowercase();
    let mut base = String::new();
    let mut dash = false;
    for c in lower.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            base.push(c);
            dash = false;
        } else if !dash {
            base.push('-');
            dash = true;
        }
    }
    let mut base = base.trim_matches('-').to_owned();
    if base.is_empty() {
        base = "game".into();
    }
    if is_reserved_slug(&base) {
        base = format!("game-{base}");
    }
    let (mut slug, mut n) = (base.clone(), 2);
    while taken.contains(&slug) {
        slug = format!("{base}-{n}");
        n += 1;
    }
    slug
}

/// Подсети из файла lists\ipset-<slug>.txt (редактируются вручную).
fn manual_networks(zdir: &Path, p: &Profile) -> Vec<String> {
    read_text(&profile_file(zdir, p)).map(|t| parse_networks(&t).0).unwrap_or_default()
}

/// То же для других модулей ядра.
pub fn profile_file_networks(zdir: &Path, p: &Profile) -> Vec<String> {
    manual_networks(zdir, p)
}

/// Профиль и все его подсети: из файла и по ASN.
pub fn profile_with_networks(zdir: &Path, profile_id: &str) -> Res<(Profile, Vec<String>)> {
    let _g = locked();
    let d = d();
    let mut st = load_at(&d, zdir)?;
    let p = find_profile(&mut st, profile_id)?.clone();
    let nets = profile_networks(&d, zdir, &p);
    Ok((p, nets))
}

fn dedup(items: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    items.into_iter().filter(|s| seen.insert(s.clone())).collect()
}

/// Ручные подсети + префиксы ASN профиля.
fn profile_networks(d: &Path, zdir: &Path, p: &Profile) -> Vec<String> {
    let mut nets = manual_networks(zdir, p);
    for &asn in &p.asns {
        nets.extend(asn_networks_at(d, asn));
    }
    dedup(nets)
}

fn write_profile_networks(zdir: &Path, p: &Profile, text: &str) -> Res<()> {
    let (good, bad) = parse_networks(text);
    if !bad.is_empty() {
        let more = if bad.len() > 5 { " …" } else { "" };
        bail!("не похоже на IP/подсеть: {}{more}", bad[..bad.len().min(5)].join(", "));
    }
    let mut text = good.join("\n");
    if !good.is_empty() {
        text.push('\n');
    }
    write_text_atomic(&profile_file(zdir, p), &text)
}

/// Домены профиля: пустые и # пропускаются, IP — ошибка, повторы убираются.
fn clean_domains<S: AsRef<str>>(items: &[S]) -> Res<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for raw in items {
        let raw = raw.as_ref();
        if raw.trim().is_empty() || raw.trim().starts_with('#') {
            continue;
        }
        let (kind, val) = normalize(raw)?;
        if kind != "domain" {
            bail!("в списке доменов не домен: {raw}");
        }
        if !out.contains(&val) {
            out.push(val);
        }
    }
    Ok(out)
}

/// Имена exe профиля: пустые пропускаются, повторы убираются.
fn clean_programs<S: AsRef<str>>(items: &[S]) -> Res<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for raw in items.iter().map(|r| r.as_ref().trim()).filter(|r| !r.is_empty()) {
        let Some(exe) = programs::exe_name(raw) else { bail!("это не имя программы: {raw}. Нужно как «game.exe»") };
        if !out.contains(&exe) {
            out.push(exe);
        }
    }
    Ok(out)
}

/// Разбор поля «Программы» из формы: через запятую или по одной в строке — в именах бывают пробелы.
pub fn parse_programs(text: &str) -> Res<Vec<String>> {
    clean_programs(&text.split([',', ';', '\n', '\r']).collect::<Vec<_>>())
}

fn clean_asns(items: &[u32]) -> Res<Vec<u32>> {
    let mut out = Vec::new();
    for &a in items {
        if a == 0 {
            bail!("некорректный номер ASN: {a}");
        }
        if !out.contains(&a) {
            out.push(a);
        }
    }
    Ok(out)
}

/// Разбор поля «ASN» из формы: "AS123, 456; 789" → [123, 456, 789] (ошибка — некорректный номер).
pub fn parse_asns(text: &str) -> Res<Vec<u32>> {
    let mut out = Vec::new();
    for raw in text.split(|c: char| c.is_whitespace() || c == ',' || c == ';') {
        let up = raw.trim().to_uppercase();
        let s = up.strip_prefix("AS").unwrap_or(&up);
        if s.is_empty() {
            continue;
        }
        let n = if ascii_digits(s) { s.parse::<u64>().ok() } else { None };
        match n {
            Some(n) if n > 0 && n < (1u64 << 32) => {
                if !out.contains(&(n as u32)) {
                    out.push(n as u32);
                }
            }
            _ => bail!("некорректный номер ASN: {raw}"),
        }
    }
    Ok(out)
}

/// Разбор поля «домены» из формы (по строке, # — комментарий) с нормализацией; IP — ошибка.
pub fn parse_domains(text: &str) -> Res<Vec<String>> {
    clean_domains(&zapret::py_lines(text).collect::<Vec<_>>())
}

/// Что добавить: домены — по одному, подсети — текстом из формы.
#[derive(Debug, Clone, Default)]
pub struct NewProfile {
    pub name: String,
    pub route: String,
    pub networks: String,
    pub domains: Vec<String>,
    pub asns: Vec<u32>,
    pub programs: Vec<String>,
    pub preset: Option<String>,
}

pub fn add_profile(zdir: &Path, new: &NewProfile) -> Res<Profile> {
    let _g = locked();
    add_profile_at(&d(), zdir, new, &asn_fetch)
}

pub(crate) fn add_profile_at(d: &Path, zdir: &Path, new: &NewProfile, fetch: Fetch) -> Res<Profile> {
    let (route, preset) = (new.route.as_str(), new.preset.as_deref());
    let name = clip(&new.name, 60);
    if name.is_empty() {
        bail!("нужно название");
    }
    if !ROUTES_PROFILE.contains(&route) {
        bail!("route: off, direct или zapret");
    }
    need_lists(zdir)?;
    let mut st = load_at(d, zdir)?;
    let mut taken: HashSet<String> = st.profiles.iter().map(|p| p.slug.clone()).collect();
    taken.extend(ipset_files(zdir).into_iter().map(|(s, _)| s));
    let mut p = new_profile(name.clone(), slugify(preset.unwrap_or(&name), &taken));
    p.route = route.into();
    p.created_by_app = true;
    p.domains = clean_domains(&new.domains)?;
    p.asns = clean_asns(&new.asns)?;
    p.programs = clean_programs(&new.programs)?;
    p.preset = new.preset.clone();
    if let Some(pr) = preset {
        if st.profiles.iter().any(|x| x.preset.as_deref() == Some(pr)) {
            bail!("профиль «{name}» уже добавлен");
        }
    }
    for &asn in &p.asns {
        if asn_networks_at(d, asn).is_empty() {
            fetch_asn_with(d, asn, fetch)?;
        }
    }
    write_profile_networks(zdir, &p, &new.networks)?;
    st.profiles.push(p.clone());
    apply_state(d, zdir, &mut st, None, true)?;
    Ok(p)
}

#[derive(Debug, Clone, Default)]
pub struct ProfilePatch {
    pub route: Option<String>,
    pub name: Option<String>,
    pub networks: Option<String>,
    pub domains: Option<Vec<String>>,
    pub asns: Option<Vec<u32>>,
    pub programs: Option<Vec<String>>,
}

pub fn update_profile(zdir: &Path, profile_id: &str, patch: &ProfilePatch) -> Res<Profile> {
    let _g = locked();
    update_profile_at(&d(), zdir, profile_id, patch, &asn_fetch)
}

pub(crate) fn update_profile_at(d: &Path, zdir: &Path, profile_id: &str, patch: &ProfilePatch, fetch: Fetch) -> Res<Profile> {
    need_lists(zdir)?;
    let mut st = load_at(d, zdir)?;
    let p = find_profile(&mut st, profile_id)?;
    if let Some(route) = &patch.route {
        if !ROUTES_PROFILE.contains(&route.as_str()) {
            bail!("route: off, direct или zapret");
        }
        p.route = route.clone();
    }
    if let Some(name) = patch.name.as_deref().filter(|n| !n.trim().is_empty()) {
        p.name = clip(name, 60);
    }
    if let Some(nets) = &patch.networks {
        write_profile_networks(zdir, p, nets)?;
    }
    if let Some(domains) = &patch.domains {
        p.domains = clean_domains(domains)?;
    }
    if let Some(programs) = &patch.programs {
        p.programs = clean_programs(programs)?;
    }
    if let Some(asns) = &patch.asns {
        p.asns = clean_asns(asns)?;
        for &asn in &p.asns {
            if asn_networks_at(d, asn).is_empty() {
                fetch_asn_with(d, asn, fetch)?;
            }
        }
    }
    let p = p.clone();
    apply_state(d, zdir, &mut st, None, true)?;
    Ok(p)
}

pub fn delete_profile(zdir: &Path, profile_id: &str) -> Res<()> {
    let _g = locked();
    delete_profile_at(&d(), zdir, profile_id)
}

pub(crate) fn delete_profile_at(d: &Path, zdir: &Path, profile_id: &str) -> Res<()> {
    let mut st = load_at(d, zdir)?;
    let i = st.profiles.iter().position(|p| p.id == profile_id).ok_or_else(|| Error("не найдено".into()))?;
    let p = st.profiles.remove(i);
    apply_state(d, zdir, &mut st, None, true)?;
    if p.created_by_app {
        match std::fs::remove_file(profile_file(zdir, &p)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    Ok(())
}

/// Перекачать префиксы ASN всех профилей (или одного) и пересобрать списки. Возвращает число префиксов.
pub fn refresh_profile_asns(zdir: &Path, profile_id: Option<&str>, log: &dyn Fn(&str)) -> Res<usize> {
    refresh_profile_asns_at(&d(), zdir, profile_id, log, &asn_fetch, true)
}

pub(crate) fn refresh_profile_asns_at(
    d: &Path,
    zdir: &Path,
    profile_id: Option<&str>,
    log: &dyn Fn(&str),
    fetch: Fetch,
    lock: bool,
) -> Res<usize> {
    let targets: Vec<Profile> = {
        let _g = lock.then(locked);
        let st = load_at(d, zdir)?;
        st.profiles.into_iter().filter(|p| profile_id.is_none_or(|id| id == p.id)).collect()
    };
    let mut total = 0;
    for p in &targets {
        for &asn in &p.asns {
            let old = asn_networks_at(d, asn);
            let nets = fetch_asn_with(d, asn, fetch)?;
            total += nets.len();
            log(&format!("{}: AS{asn} — {} префиксов, {}", p.name, nets.len(), changes(&old, &nets)));
        }
    }
    let _g = lock.then(locked);
    apply_at(d, zdir, None, None, true)?;
    Ok(total)
}

// ---------- сборка файлов ----------

/// Всё, что пользователь явно направил через запрет поверх базы.
fn zapret_extra(d: &Path, zdir: &Path, st: &State) -> Vec<String> {
    let mut extra: Vec<String> =
        st.rules.iter().filter(|r| r.enabled && r.kind == "ip" && r.route == "zapret").map(|r| r.value.clone()).collect();
    for r in &st.rules {
        if r.enabled && r.kind == "geo" && r.route == "zapret" {
            extra.extend(geo_networks_at(d, &r.value));
        }
    }
    for p in &st.profiles {
        if p.route == "zapret" {
            extra.extend(profile_networks(d, zdir, p));
        }
    }
    extra
}

fn merged_ipset(d: &Path, zdir: &Path, st: &State) -> Vec<String> {
    let mut lines = read_list(&base_file_at(d));
    let mut seen: HashSet<String> = lines.iter().cloned().collect();
    for e in zapret_extra(d, zdir, st) {
        if seen.insert(e.clone()) {
            lines.push(e);
        }
    }
    lines
}

/// Страны «напрямую» минус всё, что должно идти через запрет (база, ваши IP-правила и игровые
/// профили). Иначе заблокированные ресурсы на IP этой страны перестали бы обходиться.
fn geo_direct_networks(d: &Path, zdir: &Path, st: &State) -> Vec<String> {
    let geo: Vec<String> = st
        .rules
        .iter()
        .filter(|r| r.enabled && r.kind == "geo" && r.route == "direct")
        .flat_map(|r| geo_networks_at(d, &r.value))
        .collect();
    if geo.is_empty() {
        return Vec::new();
    }
    let mut minus = read_list(&base_file_at(d));
    minus.extend(zapret_extra(d, zdir, st));
    subtract(&geo, &minus)
}

/// Имя файла в lists\ → содержимое (без ipset-all, он отдельно).
fn render(d: &Path, zdir: &Path, st: &State) -> Vec<(&'static str, String)> {
    let dom = |route: &str| -> Vec<String> {
        st.rules.iter().filter(|r| r.enabled && r.kind == "domain" && r.route == route).map(|r| r.value.clone()).collect()
    };
    let (mut inc, mut exc) = (dom("zapret"), dom("direct"));
    for p in &st.profiles {
        match p.route.as_str() {
            "zapret" => inc.extend(p.domains.iter().cloned()),
            "direct" => exc.extend(p.domains.iter().cloned()),
            _ => {}
        }
    }
    let inc = dedup(inc);
    let exc: Vec<String> = dedup(exc).into_iter().filter(|x| !inc.contains(x)).collect();
    let mut ip_direct: Vec<String> =
        st.rules.iter().filter(|r| r.enabled && r.kind == "ip" && r.route == "direct").map(|r| r.value.clone()).collect();
    for p in &st.profiles {
        if p.route == "direct" {
            ip_direct.extend(profile_networks(d, zdir, p));
        }
    }
    ip_direct.extend(geo_direct_networks(d, zdir, st));
    let ip_direct = dedup(ip_direct);
    let apps = |route: &str| {
        let own = st.rules.iter().filter(|r| r.enabled && r.kind == "app" && r.route == route).map(|r| r.value.clone());
        dedup(own.chain(st.profiles.iter().filter(|p| p.route == route).flat_map(|p| p.programs.iter().cloned())))
    };
    let through = apps("zapret");
    let direct = apps("direct").into_iter().filter(|x| !through.contains(x)).collect(); // как у доменов: включение сильнее
    let [apps_direct, apps_through] = Programs { direct, through }.files();
    let or_placeholder = |v: Vec<String>| if v.is_empty() { PLACEHOLDER_DOMAIN.to_owned() } else { v.join("\n") };
    let mut excl = vec![PLACEHOLDER_IP.to_owned()];
    excl.extend(ip_direct);
    vec![
        ("list-general-user.txt", format!("# Never leave this file empty\n{HEADER}{}\n", or_placeholder(inc))),
        ("list-exclude-user.txt", format!("{HEADER}{}\n", or_placeholder(exc))),
        // без комментариев: ipset-файлы держим максимально простыми; заглушка гарантирует,
        // что файл не пустой (пустой ipset = «все адреса» = исключить всё)
        ("ipset-exclude-user.txt", excl.join("\n") + "\n"),
        apps_direct,
        apps_through,
    ]
}

fn sha(path: &Path) -> Option<String> {
    use sha2::{Digest, Sha256};
    let b = std::fs::read(path).ok()?;
    Some(Sha256::digest(&b).iter().map(|x| format!("{x:02x}")).collect())
}

/// Перед запуском winws2: без любого из *-user.txt он не стартует, а в выпуске их нет (service.bat набора заводит их
/// так же). Не вышло — не ошибка: какого файла не хватает, winws2 скажет сам.
pub fn ensure_user_lists(zdir: &Path) {
    let _g = locked();
    ensure_user_lists_at(&d(), zdir)
}

fn ensure_user_lists_at(d: &Path, zdir: &Path) {
    if USER_LISTS.iter().any(|name| !lists_dir(zdir).join(name).is_file()) {
        let _ = apply_at(d, zdir, None, None, true);
    }
}

/// В папке есть *-user.txt, и писала их не программа.
fn has_own_lists(zdir: &Path) -> bool {
    !written_by_us(zdir) && USER_LISTS.iter().any(|name| lists_dir(zdir).join(name).is_file())
}

/// Первая же запись «Сплита» заменит свои списки этой папки: правила уже есть, поэтому импорта не будет.
pub fn will_replace_lists(zdir: &Path) -> bool {
    let _g = locked();
    will_replace_lists_at(&d(), zdir)
}

fn will_replace_lists_at(d: &Path, zdir: &Path) -> bool {
    let saved = read_text(&state_file(d)).ok().and_then(|t| serde_json::from_str::<State>(&t).ok()).unwrap_or_default();
    !(saved.rules.is_empty() && saved.profiles.is_empty()) && has_own_lists(zdir)
}

/// Перед записью сохраняем списки, которые писали не мы: самые первые — в lists-original, а списки папки, указанной
/// позже, — в папку с датой.
fn backup_originals(d: &Path, zdir: &Path) -> Res<()> {
    let mut dest = d.join("backups").join("lists-original");
    if dest.exists() {
        if !has_own_lists(zdir) {
            return Ok(());
        }
        dest.set_file_name(format!("lists-{}", super::stamp()));
    }
    std::fs::create_dir_all(&dest)?;
    for name in ["list-general-user.txt", "list-exclude-user.txt", "ipset-exclude-user.txt", "ipset-all.txt", "ipset-all.txt.backup"] {
        let src = lists_dir(zdir).join(name);
        if src.exists() {
            std::fs::write(dest.join(name), std::fs::read(&src)?)?;
        }
    }
    Ok(())
}

fn write_ipset_all(d: &Path, zdir: &Path, st: &mut State, mode: &str, adopt: bool) -> Res<()> {
    let all_file = zapret::ipset_all(zdir);
    // кто-то обновил ipset-all мимо нас (service.bat → Update IPSet List) — берём его как новую базу.
    // Смотрим на то, что лежит сейчас, а не на целевой режим: иначе переход в «Все» затрёт свежий
    // список. adopt=false — при переезде: там чужой файл, а не обновление списка
    let cur_sha = sha(&all_file);
    if adopt && zapret::ipset_mode(zdir) == "loaded" {
        if let (Some(known), Some(cur)) = (st.ipset_all_sha.as_deref().filter(|s| !s.is_empty()), cur_sha.as_deref()) {
            if cur != known {
                set_base_at(d, &read_list(&all_file))?;
            }
        }
    }
    let merged = merged_ipset(d, zdir, st);
    if merged.is_empty() {
        bail!("базовый IPSet пуст — нажмите «Обновить списки» во вкладке «Обновления»");
    }
    let text = merged.join("\n") + "\n";
    write_text_atomic(&lists_dir(zdir).join("ipset-all.txt.backup"), &text)?;
    match mode {
        "loaded" => write_text_atomic(&all_file, &text)?,
        "none" => write_text_atomic(&all_file, &format!("{PLACEHOLDER_IP}\n"))?,
        _ => write_text_atomic(&all_file, "")?,
    }
    st.ipset_all_sha = sha(&all_file);
    Ok(())
}

fn same_text(path: &Path, text: &str) -> bool {
    match std::fs::read_to_string(path) {
        Ok(cur) => cur.replace("\r\n", "\n").replace('\r', "\n") == text,
        Err(_) => false,
    }
}

fn apply_state(d: &Path, zdir: &Path, st: &mut State, ipset_mode: Option<&str>, adopt: bool) -> Res<Vec<String>> {
    need_lists(zdir)?;
    ensure_base(d, zdir, None, st.applied_at.is_some())?;
    backup_originals(d, zdir)?;
    let mut written = Vec::new();
    for (name, text) in render(d, zdir, st) {
        let path = lists_dir(zdir).join(name);
        // списки программ нужны не всем: пока правил нет, файлов не заводим
        if same_text(&path, &text) || (text.is_empty() && !path.exists()) {
            continue;
        }
        write_text_atomic(&path, &text)?;
        written.push(name.to_owned());
    }
    let all = zapret::ipset_all(zdir);
    let copy = lists_dir(zdir).join("ipset-all.txt.backup");
    let (before, known) = (sha(&all), sha(&copy));
    let mode = ipset_mode.map(str::to_owned).unwrap_or_else(|| zapret::ipset_mode(zdir));
    write_ipset_all(d, zdir, st, &mode, adopt)?;
    // важны сами списки (в копии адреса есть при любом режиме): режим «Подбор» меняет на время, а потом возвращает
    if st.applied_at.is_none() || !written.is_empty() || sha(&copy) != known {
        st.applied_at = Some(super::now());
    }
    if sha(&all) != before {
        written.push("ipset-all.txt".into());
    }
    save_state(d, st)?;
    Ok(written)
}

/// Записать списки в lists\. ipset_mode=None — текущий; adopt=false — при переезде (см. Python).
/// Возвращает имена изменённых файлов.
pub fn apply(zdir: &Path, st: Option<State>, ipset_mode: Option<&str>, adopt: bool) -> Res<Vec<String>> {
    let _g = locked();
    apply_at(&d(), zdir, st, ipset_mode, adopt)
}

pub(crate) fn apply_at(d: &Path, zdir: &Path, st: Option<State>, ipset_mode: Option<&str>, adopt: bool) -> Res<Vec<String>> {
    let mut st = match st {
        Some(s) => s,
        None => load_at(d, zdir)?,
    };
    apply_state(d, zdir, &mut st, ipset_mode, adopt)
}

pub fn set_ipset_mode(zdir: &Path, mode: &str) -> Res<Vec<String>> {
    let _g = locked();
    set_ipset_mode_at(&d(), zdir, mode)
}

pub(crate) fn set_ipset_mode_at(d: &Path, zdir: &Path, mode: &str) -> Res<Vec<String>> {
    if !matches!(mode, "loaded" | "none" | "any") {
        bail!("режим: loaded, none или any");
    }
    apply_at(d, zdir, None, Some(mode), true)
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProfileView {
    pub profile: Profile,
    /// ручные подсети из lists\ipset-<slug>.txt
    pub networks: Vec<String>,
    pub total: usize,
    /// ASN → число префиксов в кеше
    pub asn_counts: BTreeMap<u32, usize>,
    pub file: String,
    pub covered_by_base: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RuleView {
    pub rule: Rule,
    /// для geo: число подсетей страны
    pub size: Option<usize>,
    /// для geo «напрямую»: сколько подсетей базы блокировок в этой стране
    pub kept_blocked: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Snapshot {
    pub rules: Vec<RuleView>,
    pub profiles: Vec<ProfileView>,
    pub base_size: usize,
    pub applied_at: Option<f64>,
}

pub fn snapshot(zdir: &Path) -> Res<Snapshot> {
    let _g = locked();
    snapshot_at(&d(), zdir)
}

pub(crate) fn snapshot_at(d: &Path, zdir: &Path) -> Res<Snapshot> {
    let st = load_at(d, zdir)?;
    let base = read_list(&base_file_at(d));
    let mut profiles = Vec::with_capacity(st.profiles.len());
    for p in &st.profiles {
        let nets = profile_networks(d, zdir, p);
        profiles.push(ProfileView {
            networks: manual_networks(zdir, p),
            total: nets.len(),
            asn_counts: p.asns.iter().map(|&a| (a, asn_networks_at(d, a).len())).collect(),
            file: format!("ipset-{}.txt", p.slug),
            // сколько подсетей игры уже накрыто общим списком — их запрет обрабатывает даже
            // в режиме «не трогать»
            covered_by_base: if base.is_empty() { 0 } else { coverage(&nets, &base) },
            profile: p.clone(),
        });
    }
    let mut rules = Vec::with_capacity(st.rules.len());
    for r in &st.rules {
        let (mut size, mut kept) = (None, None);
        if r.kind == "geo" {
            let geo = geo_networks_at(d, &r.value);
            size = Some(geo.len());
            if r.route == "direct" {
                // сколько подсетей базового списка блокировок лежит в этой стране — они останутся
                // через запрет
                kept = Some(if base.is_empty() { 0 } else { coverage(&base, &geo) });
            }
        }
        rules.push(RuleView { rule: r.clone(), size, kept_blocked: kept });
    }
    Ok(Snapshot { rules, profiles, base_size: base.len(), applied_at: st.applied_at })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::zapret::testkit::{make_zapret, temp_dir};

    struct Fx {
        tmp: PathBuf,
        z: PathBuf,
        d: PathBuf,
    }

    impl Drop for Fx {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.tmp);
        }
    }

    impl Fx {
        fn lines(&self, name: &str) -> Vec<String> {
            read_list(&self.z.join("lists").join(name))
        }

        fn snap(&self) -> Snapshot {
            snapshot_at(&self.d, &self.z).unwrap()
        }

        fn add(&self, value: &str, route: &str) -> Rule {
            add_rule_at(&self.d, &self.z, value, route, "", None, &no_net, false).unwrap()
        }

        fn upd_profile(&self, id: &str, patch: ProfilePatch) -> Res<Profile> {
            update_profile_at(&self.d, &self.z, id, &patch, &no_net)
        }

        /// Запрета нет: правку отклонили и ipset-all.txt сами не завели.
        fn refused<T: std::fmt::Debug>(&self, r: Res<T>) {
            let e = r.unwrap_err().0;
            assert!(e.contains(&self.z.display().to_string()) && e.contains("установите его во вкладке «Обновления»"), "{e}");
            assert!(!zapret::ipset_all(&self.z).exists());
        }
    }

    fn no_net(url: &str) -> Res<String> {
        panic!("в тестах сеть не трогаем: {url}")
    }

    fn game(name: &str, networks: &str, route: &str) -> NewProfile {
        NewProfile { name: name.into(), networks: networks.into(), route: route.into(), ..Default::default() }
    }

    fn fx() -> Fx {
        let tmp = temp_dir("split");
        let z = make_zapret(&tmp);
        let d = tmp.join("data");
        Fx { tmp, z, d }
    }

    /// Первый запуск, когда запрета ещё нет. after_064 — перед ним в 0.6.4 пробовали добавить правило: она отказала, но
    /// завела папку с этим правилом в списках, а у себя запомнила пустые правила и базу.
    fn first_run(after_064: bool) -> Fx {
        let tmp = temp_dir("first-run");
        let f = Fx { z: tmp.join("Zapret"), d: tmp.join("data"), tmp };
        if after_064 {
            save_state(&f.d, &State::default()).unwrap();
            write_text_atomic(&base_file_at(&f.d), "").unwrap();
            let refused = State { rules: vec![new_rule("refused.com".into(), "domain", "zapret", "")], ..Default::default() };
            for (name, text) in render(&f.d, &f.z, &refused) {
                write_text_atomic(&lists_dir(&f.z).join(name), &text).unwrap();
            }
        }
        assert_eq!(f.snap(), Snapshot::default());
        assert!(after_064 || !state_file(&f.d).exists()); // запоминать ещё нечего
        f
    }

    /// Списки, как их кладёт выпуск Flowseal: ipset-all — заглушка, полный список в .backup, *-user.txt нет.
    fn put_flowseal(z: &Path) {
        for (name, text) in [
            ("ipset-all.txt", format!("{PLACEHOLDER_IP}\n")),
            ("ipset-all.txt.backup", "1.0.0.0/24\n2.0.0.0/24\n".to_owned()),
            ("list-general.txt", "discord.com\n".to_owned()),
        ] {
            write_text_atomic(&lists_dir(z).join(name), &text).unwrap();
        }
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    fn route(r: &str) -> ProfilePatch {
        ProfilePatch { route: Some(r.into()), ..Default::default() }
    }

    #[test]
    fn normalize_cases() {
        let cases = [
            ("https://Www.Example.com/path?q=1", ("domain", "www.example.com")),
            ("*.discord.gg", ("domain", "discord.gg")),
            ("site.ru:8443", ("domain", "site.ru")),
            ("пример.рф", ("domain", "xn--e1afmkfd.xn--p1ai")),
            ("Ünicode-Ä.de", ("domain", "xn--nicode--cxa2s.de")),
            ("straße.de", ("domain", "strasse.de")),
            ("user@mail.example.org:25", ("domain", "mail.example.org")),
            ("1.2.3.4", ("ip", "1.2.3.4")),
            ("1.2.3.4/24", ("ip", "1.2.3.0/24")),
            ("1.2.3.4/32", ("ip", "1.2.3.4")),
            ("2a05:d014::1/32", ("ip", "2a05:d014::/32")),
            ("[2001:db8::1]", ("ip", "2001:db8::1")),
            ("Пример.РФ.", ("domain", "xn--e1afmkfd.xn--p1ai")),
            ("1.2.3.256/40x", ("domain", "1.2.3.256")), // так же и в Python
        ];
        for (raw, (kind, val)) in &cases {
            assert_eq!(normalize(raw).unwrap(), (kind.to_string(), val.to_string()), "{raw}");
        }
        for bad in ["", "localhost", "not a domain", "http://", "a..b.com", "-a.com", "привет..рф"] {
            assert!(normalize(bad).is_err(), "{bad}");
        }
        assert_eq!(normalize("").unwrap_err().0, "пустое значение");
    }

    #[test]
    fn networks_like_python_ipaddress() {
        // ожидания — из Python 3.14: str(ipaddress.ip_network(s, strict=False))
        let cases = [
            ("::ffff:1.2.3.4", "::ffff:1.2.3.4/128"),
            ("::ffff:1.2.3.0/120", "::ffff:1.2.3.0/120"),
            ("1:0:0:2:0:0:0:3", "1:0:0:2::3/128"),
            ("::", "::/128"),
            ("::1", "::1/128"),
            ("1::", "1::/128"),
            ("2a05:d014::1/32", "2a05:d014::/32"),
            ("1.2.3.4/255.255.255.0", "1.2.3.0/24"),
            ("1.2.3.4/0.0.0.255", "1.2.3.0/24"),
            ("::FFFF:0:1/127", "::ffff:0.0.0.0/127"),
            ("0:0:0:0:0:ffff:102:304/128", "::ffff:1.2.3.4/128"),
            ("1.2.3.4/024", "1.2.3.0/24"),
            ("1::2:3:4:5:6:7", "1:0:2:3:4:5:6:7/128"),
            ("0.0.0.0/0", "0.0.0.0/0"),
            ("2001:db8:0:0:1:0:0:1", "2001:db8::1:0:0:1/128"),
        ];
        for (raw, want) in cases {
            assert_eq!(parse_net(raw).map(|n| n.to_string()).as_deref(), Some(want), "{raw}");
        }
        for bad in ["1.2.3", "01.2.3.4", "1.2.3.4/33", "1.2.3.4/", "1::2::3", ":1::2", "1:2:3:4:5:6:7:8:9", "12345::", "1.2.3.4/255.0.255.0", "fe80::1%eth0", " 1.2.3.4"] {
            assert!(parse_net(bad).is_none(), "{bad}");
        }
        let (good, bad) = parse_networks("\u{feff}1.2.3.4\n# c\n; c\n// c\n\n1.2.3.4/32\nмусор\n10.0.0.1/8\r\n");
        assert_eq!(good, s(&["1.2.3.4/32", "10.0.0.0/8"]));
        assert_eq!(bad, s(&["мусор"]));
    }

    #[test]
    fn coverage_counts_supernets() {
        let pool = s(&["10.0.0.0/8", "192.168.1.0/24", "2a05::/16"]);
        let nets = s(&["10.5.0.0/16", "10.255.255.0/24", "192.168.0.0/16", "2a05:d014::/32", "11.0.0.0/24"]);
        assert_eq!(coverage(&nets, &pool), 3);
        assert_eq!(coverage(&s(&["10.0.1.0/24"]), &s(&["10.0.0.0/24", "10.0.1.0/25", "10.0.1.128/25"])), 1);
    }

    #[test]
    fn subtract_by_ranges() {
        assert_eq!(subtract(&s(&["10.0.0.0/24"]), &s(&["10.0.0.0/25"])), s(&["10.0.0.128/25"]));
        assert_eq!(subtract(&s(&["10.0.0.0/24"]), &s(&["10.0.0.64/26"])), s(&["10.0.0.0/26", "10.0.0.128/25"]));
        assert!(subtract(&s(&["10.0.0.0/24"]), &s(&["9.0.0.0/8", "10.0.0.0/8"])).is_empty());
        assert_eq!(subtract(&s(&["10.0.0.0/24", "2a00::/16"]), &s(&["11.0.0.0/8"])), s(&["10.0.0.0/24", "2a00::/16"]));
        assert_eq!(subtract(&s(&["10.0.0.0/30"]), &s(&["10.0.0.1", "10.0.0.2"])), s(&["10.0.0.0/32", "10.0.0.3/32"]));
        assert_eq!(subtract(&s(&["0.0.0.0/0"]), &s(&["0.0.0.0/1"])), s(&["128.0.0.0/1"]));
        assert_eq!(subtract(&s(&["::/0"]), &s(&["::/1"])), s(&["8000::/1"]));
        assert_eq!(subtract(&s(&["255.255.255.0/24"]), &s(&["255.255.255.255"])), s(&["255.255.255.0/25", "255.255.255.128/26", "255.255.255.192/27", "255.255.255.224/28", "255.255.255.240/29", "255.255.255.248/30", "255.255.255.252/31", "255.255.255.254/32"]));
        assert_eq!(subtract(&s(&["10.0.1.0/24", "10.0.2.0/24"]), &[]), s(&["10.0.1.0/24", "10.0.2.0/24"]));
    }

    #[test]
    fn asn_and_domain_fields() {
        assert_eq!(parse_asns("AS123, 456; 789  as123").unwrap(), [123, 456, 789]);
        assert!(parse_asns("AS12x").is_err());
        assert!(parse_asns("0").is_err());
        assert!(parse_asns("4294967296").is_err());
        assert_eq!(parse_domains("ea.com\n# c\nhttps://www.respawn.com/x\nea.com").unwrap(), s(&["ea.com", "www.respawn.com"]));
        assert!(parse_domains("1.2.3.4").is_err());
        assert_eq!(normalize_country(" geo:ru ").unwrap(), "RU");
        assert!(normalize_country("RUS").is_err());
    }

    #[test]
    fn slugs_and_names() {
        let taken: HashSet<String> = ["assetto-corsa".to_owned()].into();
        assert_eq!(slugify("Assetto Corsa", &taken), "assetto-corsa-2");
        assert_eq!(slugify("Мир танков", &HashSet::new()), "game");
        assert_eq!(slugify("All Stars", &HashSet::new()), "game-all-stars");
        assert_eq!(pretty("my_cool-game"), "My Cool Game");
        assert_eq!(pretty("IRACING"), "iRacing");
        assert_eq!(new_id().len(), 10);
    }

    #[test]
    fn bootstrap_detects_iracing_and_clean_base() {
        let f = fx();
        let snap = f.snap();
        let prof = &snap.profiles[0];
        assert_eq!((prof.profile.name.as_str(), prof.profile.route.as_str()), ("iRacing", "zapret"));
        // база взята из .pre-iracing, т.к. pre ∪ iracing == текущий ipset-all
        assert!(!read_list(&base_file_at(&f.d)).contains(&"3.2.66.0/23".to_owned()));
        assert_eq!(snap.rules.iter().map(|r| r.rule.value.as_str()).collect::<Vec<_>>(), ["my-blocked.org"]);
    }



    #[test]
    fn flowseal_installed_after_first_run_works_at_once() {
        for after_064 in [false, true] {
            let f = first_run(after_064);
            put_flowseal(&f.z);
            f.add("example.com", "zapret");
            assert_eq!(f.lines("list-general-user.txt"), s(&["example.com"]));
            assert_eq!(f.snap().base_size, 2);
            // режим IPSet и полный список — как в выпуске
            assert_eq!(zapret::ipset_mode(&f.z), "none");
            assert_eq!(f.lines("ipset-all.txt.backup"), s(&["1.0.0.0/24", "2.0.0.0/24"]));
        }
    }

    #[test]
    fn own_flowseal_chosen_after_first_run_keeps_its_domains() {
        for after_064 in [false, true] {
            let mut f = first_run(after_064);
            f.z = f.tmp.join("Свой запрет"); // указали в «Настройках»
            put_flowseal(&f.z);
            write_text_atomic(&lists_dir(&f.z).join("list-general-user.txt"), "my-site.org\n").unwrap();
            write_text_atomic(&lists_dir(&f.z).join("list-exclude-user.txt"), "my-bank.ru\n").unwrap();
            assert!(!will_replace_lists_at(&f.d, &f.z)); // не заменит, а импортирует
            assert_eq!(f.snap(), f.snap()); // правило ищут по id — от загрузки к загрузке он не меняется
            f.add("example.com", "zapret");
            assert_eq!(f.lines("list-general-user.txt"), s(&["my-site.org", "example.com"]));
            assert_eq!(f.lines("list-exclude-user.txt"), s(&["my-bank.ru"]));
        }
    }

    #[test]
    fn nothing_is_written_while_there_is_no_zapret() {
        for after_064 in [false, true] {
            let f = first_run(after_064);
            f.refused(add_rule_at(&f.d, &f.z, "example.com", "zapret", "", None, &no_net, false));
            f.refused(add_profile_at(&f.d, &f.z, &NewProfile { asns: vec![32590], ..game("Игра", "1.2.3.0/24", "zapret") }, &no_net));
            f.refused(set_ipset_mode_at(&f.d, &f.z, "loaded"));
            assert!(after_064 || !f.z.exists());
        }
    }

    #[test]
    fn empty_split_imports_lists_of_another_folder() {
        // поставили один kinlay0: «Сплит» уже записан, но правил в нём нет. Потом указали свой Flowseal
        let mut f = first_run(false);
        put_flowseal(&f.z);
        apply_at(&f.d, &f.z, None, None, true).unwrap();
        f.z = f.tmp.join("Свой запрет");
        put_flowseal(&f.z);
        write_text_atomic(&lists_dir(&f.z).join("list-general-user.txt"), "my-site.org\n").unwrap();
        f.add("example.com", "zapret");
        assert_eq!(f.lines("list-general-user.txt"), s(&["my-site.org", "example.com"]));
    }

    #[test]
    fn own_ipset_of_another_folder_becomes_base() {
        // «Сплит» применён, но пуст. Указали папку, где в ipset-all.txt свои адреса и режим «По списку»
        let mut f = first_run(false);
        put_flowseal(&f.z);
        apply_at(&f.d, &f.z, None, None, true).unwrap();
        f.z = f.tmp.join("Свой запрет");
        put_flowseal(&f.z);
        write_text_atomic(&zapret::ipset_all(&f.z), "3.0.0.0/24\n").unwrap();
        f.add("example.com", "zapret");
        assert_eq!(f.lines("ipset-all.txt"), s(&["3.0.0.0/24"]));
    }

    #[test]
    fn networks_of_game_do_not_become_base() {
        // полного списка в папке нет: в ipset-all.txt.backup попадают только подсети игры
        let f = first_run(false);
        put_flowseal(&f.z);
        std::fs::remove_file(lists_dir(&f.z).join("ipset-all.txt.backup")).unwrap();
        add_profile_at(&f.d, &f.z, &game("Игра", "5.6.7.0/24", "zapret"), &no_net).unwrap();
        f.add("example.com", "zapret");
        assert_eq!(f.snap().base_size, 0);
    }

    #[test]
    fn missing_ipset_all_is_written_again() {
        let f = fx();
        std::fs::remove_file(zapret::ipset_all(&f.z)).unwrap();
        set_ipset_mode_at(&f.d, &f.z, "loaded").unwrap();
        assert_eq!(zapret::ipset_mode(&f.z), "loaded");
    }

    #[test]
    fn own_merged_list_is_not_taken_for_base() {
        let f = first_run(true);
        put_flowseal(&f.z);
        // 0.6.4 при пустой базе записала подсеть правила вместо полного списка
        let rule = new_rule("5.6.7.0/24".into(), "ip", "zapret", "");
        save_state(&f.d, &State { rules: vec![rule.clone()], applied_at: Some(1.0), ..Default::default() }).unwrap();
        write_text_atomic(&lists_dir(&f.z).join("ipset-all.txt.backup"), "5.6.7.0/24\n").unwrap();
        let e = delete_rule_at(&f.d, &f.z, &rule.id).unwrap_err().0;
        assert!(e.contains("нажмите «Обновить списки»"), "{e}");
    }

    #[test]
    fn rules_wait_for_zapret_if_its_folder_is_deleted() {
        let f = fx();
        f.add("example.com", "zapret");
        let before = f.snap();
        std::fs::remove_dir_all(&f.z).unwrap();
        f.refused(delete_rule_at(&f.d, &f.z, &before.rules[0].rule.id));
        let nets = ProfilePatch { networks: Some("1.2.3.0/24".into()), ..Default::default() };
        f.refused(f.upd_profile(&before.profiles[0].profile.id, nets));
        assert!(!f.z.exists());
        assert_eq!(f.snap().rules, before.rules);
    }

    #[test]
    fn old_state_with_thousands_of_imported_ips_is_bundled_on_load() {
        let f = fx();
        let mut st = load_at(&f.d, &f.z).unwrap();
        for i in 0..120 {
            st.rules.push(new_rule(format!("10.9.{i}.0/24"), "ip", "direct", "импорт"));
        }
        st.rules.push(new_rule("1.2.3.4".into(), "ip", "direct", "моё"));
        save_state(&f.d, &st).unwrap();
        let st = load_at(&f.d, &f.z).unwrap();
        assert_eq!(st.rules.iter().filter(|r| r.kind == "ip").map(|r| r.value.as_str()).collect::<Vec<_>>(), ["1.2.3.4"]);
        assert!(st.profiles.iter().any(|p| p.slug.starts_with("import-direct") && p.route == "direct"));
        // второй раз ничего не меняется
        assert_eq!(load_at(&f.d, &f.z).unwrap().profiles.len(), st.profiles.len());
    }
    #[test]
    fn bootstrap_bundles_large_ip_import_into_one_profile() {
        let f = fx();
        // список прошлой установки: страна, развёрнутая в тысячи подсетей
        let nets: Vec<String> = (0..300).map(|i| format!("10.{}.{}.0/24", i / 256, i % 256)).collect();
        let text = format!("{PLACEHOLDER_IP}\n{}\n", nets.join("\n"));
        settings::write_text_atomic(&lists_dir(&f.z).join("ipset-exclude-user.txt"), &text).unwrap();
        let snap = f.snap();
        assert!(snap.rules.iter().all(|r| r.rule.kind != "ip"), "IP не должны стать отдельными правилами");
        let imp = snap.profiles.iter().find(|p| p.profile.slug.starts_with("import-direct")).expect("набор импорта");
        assert_eq!((imp.profile.route.as_str(), imp.total), ("direct", 300));
        // маршрут не изменился: подсети остаются в исключениях
        let excl = f.lines("ipset-exclude-user.txt");
        assert!(excl.contains(&"10.0.5.0/24".to_owned()));
    }
    #[test]
    fn state_file_format_is_python_compatible() {
        let f = fx();
        let py = r#"{
  "rules": [
    {"value": "a.example.com", "kind": "domain", "route": "direct", "note": "", "enabled": false, "id": "0123456789", "future": 1},
    {"value": "RU", "kind": "geo", "route": "direct"}
  ],
  "profiles": [
    {"name": "iRacing", "slug": "iracing", "route": "zapret", "note": "", "created_by_app": false,
     "domains": ["iracing.com"], "asns": [397127, 398123], "preset": "iracing", "id": "abcdefabcd"}
  ],
  "ipset_all_sha": null,
  "applied_at": 1765000000.5,
  "future": true
}"#;
        settings::write_text_atomic(&state_file(&f.d), py).unwrap();
        let st = load_at(&f.d, &f.z).unwrap();
        assert_eq!(st.rules[0].id, "0123456789");
        assert!(!st.rules[0].enabled);
        assert!(st.rules[1].enabled && st.rules[1].id.len() == 10);
        assert_eq!(st.profiles[0].asns, [397127, 398123]);
        assert_eq!(st.applied_at, Some(1765000000.5));
        save_state(&f.d, &st).unwrap();
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(state_file(&f.d)).unwrap()).unwrap();
        assert_eq!(v["rules"][0]["value"], "a.example.com");
        assert_eq!(v["profiles"][0]["preset"], "iracing");
        assert!(v["ipset_all_sha"].is_null());
    }

    #[test]
    fn corrupt_state_is_kept_aside() {
        let f = fx();
        f.add("keep-me.org", "zapret");
        let sf = state_file(&f.d);
        let text = std::fs::read_to_string(&sf).unwrap();
        std::fs::write(&sf, &text[..text.len() - 20]).unwrap(); // обрезанный JSON
        let broken = std::fs::read(&sf).unwrap();
        load_at(&f.d, &f.z).unwrap();
        let aside: Vec<_> = std::fs::read_dir(&f.d)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("split.json.corrupt-"))
            .collect();
        assert_eq!(aside.len(), 1);
        assert_eq!(std::fs::read(aside[0].path()).unwrap(), broken); // правила можно достать руками
    }

    #[test]
    fn unknown_fields_in_state_ignored() {
        let f = fx();
        f.add("keep-me.org", "zapret");
        let sf = state_file(&f.d);
        let mut raw: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&sf).unwrap()).unwrap();
        raw["future"] = 1.into();
        raw["rules"].as_array_mut().unwrap().last_mut().unwrap()["future_field"] = true.into();
        std::fs::write(&sf, raw.to_string()).unwrap();
        assert!(load_at(&f.d, &f.z).unwrap().rules.iter().any(|r| r.value == "keep-me.org"));
    }

    #[test]
    fn geo_direct_keeps_blocked_and_games() {
        let f = fx();
        // «страна» 10.0.0.0/8: база содержит 10.1.0.0/16…, iRacing 10.5.0.0/16 через запрет
        let fetch = |url: &str| -> Res<String> {
            Ok(if url.contains("ipv4") { "10.0.0.0/8\n77.0.0.0/8\n" } else { "2a00::/16\n" }.to_owned())
        };
        fetch_geo_with(&f.d, "XX", &fetch).unwrap(); // дальше add_rule возьмёт кеш, сеть не нужна
        add_rule_at(&f.d, &f.z, "XX", "direct", "", Some("geo"), &no_net, false).unwrap();
        let excl = f.lines("ipset-exclude-user.txt");
        assert!(excl.contains(&"77.0.0.0/8".to_owned()));
        assert!(excl.contains(&"2a00::/16".to_owned()));
        assert_eq!(coverage(&s(&["10.1.0.0/16", "10.5.0.0/16", "3.2.66.0/23"]), &excl), 0);
        assert_eq!(coverage(&s(&["10.0.0.0/16", "10.200.0.0/16"]), &excl), 2);
        let snap = f.snap();
        let rule = snap.rules.iter().find(|r| r.rule.kind == "geo").unwrap();
        assert_eq!(rule.kept_blocked, Some(199));
        assert_eq!(rule.size, Some(3));
    }


    #[test]
    fn geo_refresh_reports_added_and_removed_ranges() {
        let f = fx();
        let v1 = |url: &str| -> Res<String> { Ok(if url.contains("ipv4") { "77.0.0.0/8\n78.0.0.0/8\n" } else { "" }.to_owned()) };
        fetch_geo_with(&f.d, "XX", &v1).unwrap();
        add_rule_at(&f.d, &f.z, "XX", "direct", "", Some("geo"), &no_net, false).unwrap();
        let v2 = |url: &str| -> Res<String> { Ok(if url.contains("ipv4") { "77.0.0.0/8\n79.0.0.0/8\n80.0.0.0/8\n" } else { "" }.to_owned()) };
        assert_eq!(refresh_geo_at(&f.d, &f.z, "xx", &v2).unwrap(), "+2 подсети, −1 подсеть");
        let excl = f.lines("ipset-exclude-user.txt");
        assert!(excl.contains(&"80.0.0.0/8".to_owned()) && !excl.contains(&"78.0.0.0/8".to_owned()));
        assert_eq!(refresh_geo_at(&f.d, &f.z, "XX", &v2).unwrap(), "без изменений");
        assert_eq!(changes(&s(&[]), &s(&["1.0.0.0/8", "2.0.0.0/8", "3.0.0.0/8", "4.0.0.0/8", "5.0.0.0/8"])), "+5 подсетей");
    }
    #[test]
    fn geo_fetch_errors() {
        let f = fx();
        let fail = |_: &str| -> Res<String> { Err(Error("HTTP 404".into())) };
        assert_eq!(fetch_geo_with(&f.d, "XX", &fail).unwrap_err().0, "не удалось скачать диапазоны страны XX: HTTP 404");
        let v4only = |url: &str| -> Res<String> {
            if url.contains("ipv4") { Ok("".into()) } else { Err(Error("нет".into())) }
        };
        assert_eq!(fetch_geo_with(&f.d, "XX", &v4only).unwrap_err().0, "для страны XX нет диапазонов");
    }

    #[test]
    fn profile_domains_and_asns() {
        let f = fx();
        let payload = r#"{"data": {"prefixes": [{"prefix": "45.0.0.0/22"}, {"prefix": "2a01:1::/32"}]}}"#;
        fetch_asn_with(&f.d, 64500, &|_| Ok(payload.to_owned())).unwrap(); // кеш AS64500
        let domains = parse_domains("ea.com\nhttps://www.respawn.com/x").unwrap();
        let asns = parse_asns("AS64500").unwrap();
        let p = add_profile_at(&f.d, &f.z, &NewProfile { domains, asns, ..game("Apex", "", "zapret") }, &no_net).unwrap();
        assert_eq!(p.domains, s(&["ea.com", "www.respawn.com"]));
        assert!(f.lines("ipset-all.txt").contains(&"45.0.0.0/22".to_owned()));
        assert!(f.lines("list-general-user.txt").contains(&"ea.com".to_owned()));
        f.upd_profile(&p.id, route("direct")).unwrap();
        assert!(f.lines("list-exclude-user.txt").contains(&"ea.com".to_owned()));
        assert!(f.lines("ipset-exclude-user.txt").contains(&"45.0.0.0/22".to_owned()));
        assert!(fetch_asn_with(&f.d, 1, &|_| Ok("{}".into())).unwrap_err().0.starts_with("RIPEstat не отдал префиксы AS1"));
    }

    #[test]
    fn refresh_asns_logs_and_counts() {
        let f = fx();
        let payload = r#"{"data": {"prefixes": [{"prefix": "45.0.0.0/22"}]}}"#;
        let fetch = |_: &str| -> Res<String> { Ok(payload.to_owned()) };
        let log = std::cell::RefCell::new(Vec::new());
        let n = refresh_profile_asns_at(&f.d, &f.z, None, &|t| log.borrow_mut().push(t.to_owned()), &fetch, false).unwrap();
        assert_eq!(n, 2); // у iRacing два ASN
        assert_eq!(log.borrow()[0], "iRacing: AS397127 — 1 префиксов, +1 подсеть");
        assert!(f.lines("ipset-all.txt").contains(&"45.0.0.0/22".to_owned())); // iRacing через запрет
    }

    #[test]
    fn iracing_bootstrap_has_domain() {
        let f = fx();
        let prof = f.snap().profiles.remove(0);
        assert_eq!((prof.profile.domains.clone(), prof.profile.preset.clone()), (s(&["iracing.com", "tradingpaints.com", "tradingpaints.gg"]), Some("iracing".into())));
        assert_eq!(prof.profile.asns, [397127, 398123]);
        assert_eq!(prof.asn_counts, BTreeMap::from([(397127, 0), (398123, 0)]));
        f.upd_profile(&prof.profile.id, route("zapret")).unwrap();
        assert!(f.lines("list-general-user.txt").contains(&"iracing.com".to_owned()));
    }

    #[test]
    fn rules_go_to_right_files() {
        let f = fx();
        f.add("https://unblocked.example.com/x", "direct");
        f.add("5.6.7.8", "direct");
        f.add("203.0.0.0/24", "zapret");
        assert!(f.lines("list-exclude-user.txt").contains(&"unblocked.example.com".to_owned()));
        assert!(!f.lines("list-exclude-user.txt").contains(&"domain.example.abc".to_owned()));
        assert!(f.lines("list-general-user.txt").contains(&"my-blocked.org".to_owned()));
        let excl = f.lines("ipset-exclude-user.txt");
        assert_eq!(excl[0], PLACEHOLDER_IP);
        assert!(excl.contains(&"5.6.7.8".to_owned()));
        assert!(f.lines("ipset-all.txt").contains(&"203.0.0.0/24".to_owned()));
        assert!(f.lines("ipset-all.txt.backup").contains(&"203.0.0.0/24".to_owned()));
        // повторное правило не дублируется, а меняет маршрут
        let again = add_rule_at(&f.d, &f.z, "5.6.7.8", "zapret", "заметка", None, &no_net, false).unwrap();
        assert_eq!((again.route.as_str(), again.note.as_str()), ("zapret", "заметка"));
        assert_eq!(load_at(&f.d, &f.z).unwrap().rules.iter().filter(|r| r.value == "5.6.7.8").count(), 1);
        assert!(add_rule_at(&f.d, &f.z, "x.com", "proxy", "", None, &no_net, false).is_err());
    }

    #[test]
    fn pasted_list_is_understood() {
        let all = |text: &str| {
            let (good, bad) = parse_values(text);
            (good.into_iter().map(|(k, v)| if k == "ip" { format!("ip {v}") } else { v }).collect::<Vec<_>>(), bad)
        };
        let (good, bad) = all("discord.com, https://www.twitch.tv/directory  *.x.com;1.2.3.0/24\n5.6.7.8:443 Discord.com");
        assert_eq!(good, ["discord.com", "www.twitch.tv", "x.com", "ip 1.2.3.0/24", "ip 5.6.7.8"]);
        assert!(bad.is_empty(), "{bad:?}");
        // подписи и комментарии
        assert_eq!(all("#мой список\n//тоже\n# взят с github.com\nИгры: a.com - b.com"), (vec!["a.com".into(), "b.com".into()], vec![]));
        // чужие списки
        assert_eq!(all("domain:a.com\nfull:b.com\n||c.com^\n+.d.com\n\"e.com\"").0, ["a.com", "b.com", "c.com", "d.com", "e.com"]);
        // программы: в имени и в пути бывают пробелы
        assert_eq!(all(r"C:\Program Files\Happ\Happ.exe"), (vec!["happ.exe".into()], vec![]));
        assert_eq!(all(r#""C:\Program Files\a.exe" D:\Мои игры\b.exe"#).0, ["a.exe", "b.exe"]);
        assert_eq!(all("happ.exe xray.exe").0, ["happ.exe", "xray.exe"]);
        assert_eq!(all("World of Tanks.exe"), (vec!["world of tanks.exe".into()], vec![]));
        assert_eq!(all("discord.com telegram.org game.exe").0, ["discord.com", "telegram.org", "game.exe"]);
        assert_eq!(all("a.com\nMy Game.exe\nb.com").0, ["a.com", "my game.exe", "b.com"]);
        assert_eq!(all("Программа: game.exe").0, ["game.exe"]);
        assert_eq!(all(r#""Battle.net Launcher.exe""#).0, ["battle.net launcher.exe"], "без кавычек первое слово — сайт");
        assert_eq!(all("site.com/setup.exe").0, ["site.com"]);
        assert_eq!(all("2a09:: 1.1.1.1").0, ["ip 2a09::", "ip 1.1.1.1"]);
        assert_eq!(all("  \n "), (vec![], vec![]));
        assert_eq!(all("слово 1.2.3 1.2.3").1, ["1.2.3"]);
    }

    #[test]
    fn many_rules_at_once() {
        let f = fx();
        f.add("a.com", "direct");
        let before = load_at(&f.d, &f.z).unwrap().rules.len();
        let (values, _) = parse_values("a.com b.com 9.9.9.0/24 b.com");
        assert_eq!(add_rules_at(&f.d, &f.z, &values, "zapret", " список ").unwrap(), 2, "a.com уже был");
        let st = load_at(&f.d, &f.z).unwrap();
        assert_eq!(st.rules.len(), before + 2);
        assert!(st.rules.iter().filter(|r| ["a.com", "b.com", "9.9.9.0/24"].contains(&r.value.as_str())).all(|r| r.route == "zapret" && r.note == "список"));
        let general = f.lines("list-general-user.txt");
        assert!(["a.com", "b.com"].iter().all(|d| general.contains(&d.to_string())));
        assert!(!f.lines("list-exclude-user.txt").contains(&"a.com".to_owned()));
        assert!(f.lines("ipset-all.txt").contains(&"9.9.9.0/24".to_owned()));
        assert!(add_rules_at(&f.d, &f.z, &values, "proxy", "").is_err());
    }

    #[test]
    fn rule_update_and_delete() {
        let f = fx();
        let r = f.add("5.6.7.8", "direct");
        let patch = RulePatch { enabled: Some(false), note: Some("  x ".into()), ..Default::default() };
        let r2 = update_rule_at(&f.d, &f.z, &r.id, &patch).unwrap();
        assert_eq!((r2.enabled, r2.note.as_str()), (false, "x"));
        assert!(!f.lines("ipset-exclude-user.txt").contains(&"5.6.7.8".to_owned()));
        assert!(update_rule_at(&f.d, &f.z, "nope", &RulePatch::default()).is_err());
        assert!(update_rule_at(&f.d, &f.z, &r.id, &RulePatch { route: Some("x".into()), ..Default::default() }).is_err());
        delete_rule_at(&f.d, &f.z, &r.id).unwrap();
        assert_eq!(delete_rule_at(&f.d, &f.z, &r.id).unwrap_err().0, "не найдено");
    }

    #[test]
    fn profile_direct_and_off() {
        let f = fx();
        let pid = f.snap().profiles[0].profile.id.clone();
        f.upd_profile(&pid, route("direct")).unwrap();
        assert!(f.lines("ipset-exclude-user.txt").contains(&"3.2.66.0/23".to_owned()));
        assert!(!f.lines("ipset-all.txt").contains(&"3.2.66.0/23".to_owned()));
        f.upd_profile(&pid, route("off")).unwrap();
        assert_eq!(f.lines("ipset-exclude-user.txt"), s(&[PLACEHOLDER_IP]));
        assert!(!f.lines("ipset-all.txt").contains(&"3.2.66.0/23".to_owned()));
        assert!(f.lines("ipset-all.txt").contains(&"10.5.0.0/16".to_owned())); // база не потеряна
    }

    #[test]
    fn user_files_never_empty() {
        let f = fx();
        let rid = f.snap().rules[0].rule.id.clone();
        delete_rule_at(&f.d, &f.z, &rid).unwrap();
        let pid = f.snap().profiles[0].profile.id.clone();
        f.upd_profile(&pid, route("off")).unwrap();
        assert_eq!(f.lines("list-general-user.txt"), s(&["domain.example.abc"]));
        assert!(!f.lines("list-exclude-user.txt").is_empty());
        assert!(!f.lines("ipset-exclude-user.txt").is_empty());
    }

    #[test]
    fn ipset_modes() {
        let f = fx();
        f.add("203.0.0.0/24", "zapret");
        set_ipset_mode_at(&f.d, &f.z, "none").unwrap();
        assert_eq!(zapret::ipset_mode(&f.z), "none");
        assert!(f.lines("ipset-all.txt.backup").contains(&"203.0.0.0/24".to_owned()));
        f.add("198.51.100.0/24", "zapret"); // в режиме none ipset-all не раздувается
        assert_eq!(zapret::ipset_mode(&f.z), "none");
        set_ipset_mode_at(&f.d, &f.z, "any").unwrap();
        assert_eq!(zapret::ipset_mode(&f.z), "any");
        set_ipset_mode_at(&f.d, &f.z, "loaded").unwrap();
        assert!(f.lines("ipset-all.txt").contains(&"198.51.100.0/24".to_owned()));
        assert!(set_ipset_mode_at(&f.d, &f.z, "all").is_err());
    }

    /// «Подбор» меняет режим и возвращает, «Обновить списки» может не найти нового: правила прежние, и время тоже.
    #[test]
    fn applied_at_follows_the_lists() {
        let f = fx();
        f.add("203.0.113.0/24", "zapret");
        let at = f.snap().applied_at;
        set_ipset_mode_at(&f.d, &f.z, "any").unwrap();
        set_ipset_mode_at(&f.d, &f.z, "loaded").unwrap();
        apply_at(&f.d, &f.z, None, None, true).unwrap();
        assert_eq!(f.snap().applied_at, at);
        // адрес добавили в режиме «Все» и вернули «По списку»
        set_ipset_mode_at(&f.d, &f.z, "any").unwrap();
        f.add("198.51.100.0/24", "zapret");
        set_ipset_mode_at(&f.d, &f.z, "loaded").unwrap();
        assert!(f.snap().applied_at > at);
    }

    #[test]
    fn external_ipset_update_survives_mode_switch() {
        let f = fx();
        apply_at(&f.d, &f.z, None, None, true).unwrap();
        std::fs::write(f.z.join("lists").join("ipset-all.txt"), "100.0.0.0/8\n").unwrap();
        set_ipset_mode_at(&f.d, &f.z, "any").unwrap();
        set_ipset_mode_at(&f.d, &f.z, "loaded").unwrap();
        assert!(f.lines("ipset-all.txt").contains(&"100.0.0.0/8".to_owned()));
    }

    #[test]
    fn external_ipset_update_becomes_base() {
        let f = fx();
        apply_at(&f.d, &f.z, None, None, true).unwrap();
        std::fs::write(f.z.join("lists").join("ipset-all.txt"), "100.0.0.0/8\n").unwrap(); // service.bat «Update IPSet»
        f.add("a.example.com", "direct");
        let all = f.lines("ipset-all.txt");
        assert!(all.contains(&"100.0.0.0/8".to_owned()));
        assert!(all.contains(&"3.2.66.0/23".to_owned())); // iRacing вмёржен заново
    }

    #[test]
    fn foreign_ipset_not_adopted() {
        let f = fx();
        apply_at(&f.d, &f.z, None, None, true).unwrap();
        std::fs::write(f.z.join("lists").join("ipset-all.txt"), "100.0.0.0/8\n").unwrap();
        apply_at(&f.d, &f.z, None, None, false).unwrap();
        assert!(!f.lines("ipset-all.txt").contains(&"100.0.0.0/8".to_owned()));
    }

    #[test]
    fn custom_profile() {
        let f = fx();
        assert!(add_profile_at(&f.d, &f.z, &game("ACC", "1.2.3.0/24\nмусор", "off"), &no_net).is_err());
        add_profile_at(&f.d, &f.z, &game("Assetto Corsa", "1.2.3.0/24\n# comment\n", "direct"), &no_net).unwrap();
        let prof = f.snap().profiles.into_iter().find(|p| p.profile.name == "Assetto Corsa").unwrap();
        assert_eq!(prof.file, "ipset-assetto-corsa.txt");
        assert_eq!(prof.networks, s(&["1.2.3.0/24"]));
        assert!(f.lines("ipset-exclude-user.txt").contains(&"1.2.3.0/24".to_owned()));
        delete_profile_at(&f.d, &f.z, &prof.profile.id).unwrap();
        assert!(!f.z.join("lists").join("ipset-assetto-corsa.txt").exists());
        assert!(add_profile_at(&f.d, &f.z, &game("  ", "", "off"), &no_net).is_err());
        assert!(add_profile_at(&f.d, &f.z, &NewProfile { preset: Some("iracing".into()), ..game("iRacing 2", "", "off") }, &no_net).is_err());
    }

    #[test]
    fn programs_go_to_their_own_lists() {
        let f = fx();
        f.snap();
        apply_at(&f.d, &f.z, None, None, true).unwrap();
        let list = |name: &str| f.z.join("lists").join(name);
        assert!(!list("apps-exclude-user.txt").exists() && !list("apps-general-user.txt").exists(), "без правил файлов нет");

        let add = |v: &str, r: &str| add_rule_at(&f.d, &f.z, v, r, "", None, &no_net, false).unwrap();
        let vpn = add(r#""C:\Program Files\Happ\Xray.exe""#, "direct");
        assert_eq!((vpn.kind.as_str(), vpn.value.as_str()), ("app", "xray.exe"));
        add("Discord.exe", "zapret");
        let programs = parse_programs("My Game.exe, launcher.exe;\nmy game.exe").unwrap();
        let p = add_profile_at(&f.d, &f.z, &NewProfile { programs, ..game("Игра", "", "zapret") }, &no_net).unwrap();
        assert_eq!(p.programs, s(&["my game.exe", "launcher.exe"]));
        let now = || Programs::read(&f.z);
        assert_eq!(now(), Programs { direct: s(&["xray.exe"]), through: s(&["discord.exe", "my game.exe", "launcher.exe"]) });

        f.upd_profile(&p.id, route("off")).unwrap();
        update_rule_at(&f.d, &f.z, &vpn.id, &RulePatch { enabled: Some(false), ..Default::default() }).unwrap();
        assert_eq!(now(), Programs { direct: vec![], through: s(&["discord.exe"]) });
        // один и тот же exe в обе стороны: включение сильнее, как у доменов
        f.upd_profile(&p.id, ProfilePatch { route: Some("direct".into()), programs: Some(s(&["discord.exe", "a.exe"])), ..Default::default() }).unwrap();
        assert_eq!(now(), Programs { direct: s(&["a.exe"]), through: s(&["discord.exe"]) });

        assert!(parse_programs("game").unwrap_err().0.contains("game.exe"));
        assert!(!f.lines("list-general-user.txt").iter().any(|l| l.contains(".exe")), "в списки сайтов программы не попали");
    }

    #[test]
    fn originals_backed_up_once() {
        let f = fx();
        apply_at(&f.d, &f.z, None, None, true).unwrap();
        let b = f.d.join("backups").join("lists-original").join("list-general-user.txt");
        assert!(std::fs::read_to_string(b).unwrap().contains("my-blocked.org"));
    }

    #[test]
    fn own_lists_of_another_folder_are_backed_up() {
        let mut f = fx();
        f.add("example.com", "zapret");
        let copies = |f: &Fx| -> Vec<PathBuf> {
            let all = std::fs::read_dir(f.d.join("backups")).unwrap().flatten().map(|e| e.path());
            all.filter(|p| !p.ends_with("lists-original")).collect()
        };
        assert!(copies(&f).is_empty());
        let first = std::mem::replace(&mut f.z, f.tmp.join("Свой запрет")); // указали в «Настройках»
        put_flowseal(&f.z);
        assert!(!will_replace_lists_at(&f.d, &f.z)); // только набор, своих списков нет
        write_text_atomic(&lists_dir(&f.z).join("list-general-user.txt"), "my-site.org\n").unwrap();
        write_text_atomic(&lists_dir(&f.z).join("list-exclude-user.txt"), "my-bank.ru\n").unwrap();
        assert!(will_replace_lists_at(&f.d, &f.z));
        f.add("second.com", "zapret");
        assert!(!f.lines("list-general-user.txt").contains(&"my-site.org".to_owned()));
        let made = copies(&f);
        assert_eq!(made.len(), 1, "{made:?}");
        assert_eq!(read_list(&made[0].join("list-general-user.txt")), s(&["my-site.org"]));
        assert_eq!(read_list(&made[0].join("list-exclude-user.txt")), s(&["my-bank.ru"]));
        // дальше списки уже наши, в прежней папке тоже
        assert!(!will_replace_lists_at(&f.d, &f.z));
        f.add("third.com", "zapret");
        f.z = first;
        f.add("fourth.com", "zapret");
        assert_eq!(copies(&f), made);
    }

    #[test]
    fn unpacked_flowseal_gets_user_lists_before_start() {
        let f = first_run(false);
        ensure_user_lists_at(&f.d, &f.z);
        assert!(!f.z.exists()); // запрета нет — создавать нечего
        put_flowseal(&f.z);
        ensure_user_lists_at(&f.d, &f.z);
        assert_eq!(f.lines("list-general-user.txt"), s(&[PLACEHOLDER_DOMAIN]));
        assert_eq!(f.lines("list-exclude-user.txt"), s(&[PLACEHOLDER_DOMAIN]));
        assert_eq!(f.lines("ipset-exclude-user.txt"), s(&[PLACEHOLDER_IP]));
        assert_eq!(zapret::ipset_mode(&f.z), "none"); // как в выпуске
        // правила уже есть, а в папке только часть своих списков: действуют правила, свои — в копии
        f.add("example.com", "zapret");
        std::fs::remove_file(lists_dir(&f.z).join("list-exclude-user.txt")).unwrap();
        write_text_atomic(&lists_dir(&f.z).join("list-general-user.txt"), "my-site.org\n").unwrap();
        ensure_user_lists_at(&f.d, &f.z);
        assert_eq!(f.lines("list-general-user.txt"), s(&["example.com"]));
        assert!(lists_dir(&f.z).join("list-exclude-user.txt").is_file());
        assert_eq!(std::fs::read_dir(f.d.join("backups")).unwrap().count(), 2);
    }

    #[test]
    fn user_lists_are_made_even_without_full_ipset() {
        let f = first_run(false);
        put_flowseal(&f.z);
        std::fs::remove_file(lists_dir(&f.z).join("ipset-all.txt.backup")).unwrap();
        ensure_user_lists_at(&f.d, &f.z);
        for name in USER_LISTS {
            assert!(lists_dir(&f.z).join(name).is_file(), "{name}");
        }
    }

    #[test]
    fn complete_lists_are_left_alone_before_start() {
        let f = fx();
        ensure_user_lists_at(&f.d, &f.z);
        assert!(f.lines("list-general-user.txt").contains(&"my-blocked.org".to_owned()));
        assert!(!f.d.exists());
    }

    #[test]
    fn fresh_flowseal_has_nothing_to_back_up() {
        let mut f = fx();
        f.add("example.com", "zapret");
        f.z = f.tmp.join("Новый запрет");
        put_flowseal(&f.z);
        f.add("second.com", "zapret");
        assert_eq!(std::fs::read_dir(f.d.join("backups")).unwrap().count(), 1);
    }

    #[test]
    fn apply_reports_changed_files() {
        let f = fx();
        let first = apply_at(&f.d, &f.z, None, None, true).unwrap();
        assert!(first.contains(&"list-general-user.txt".to_owned()));
        assert!(apply_at(&f.d, &f.z, None, None, true).unwrap().is_empty());
    }

    #[test]
    fn cover_cache_is_bounded() {
        for i in 0..20 {
            let pool = vec![format!("10.{i}.0.0/16")];
            assert_eq!(coverage(&s(&[&format!("10.{i}.1.0/24")]), &pool), 1);
        }
        assert!(COVER_CACHE.lock().unwrap().len() <= 8);
    }
}

//! Доступ к сервисам, закрывшим себя для РФ, через hosts (GeoHide DNS, dns.malw.link).
//! Claude/Anthropic не поддерживается намеренно — отбрасывается при разборе и при записи.
//! КОНТРАКТ: сигнатуры общие; реализация переносится из app/hostsmod.py (форматы data\hosts.json,
//! data\hosts\<source>.txt и блока в hosts — те же).
//!
//! В системный hosts пишутся адреса обратных прокси из открытых списков. Запрет тут не участвует —
//! эти сервисы ограничивают доступ сами, по региону. Наши строки живут в одном помеченном блоке;
//! всё остальное в hosts не трогаем (байт в байт).

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{Map, Value};

use super::{net, settings, winutil, Error, Res};

pub const BEGIN: &str = "# >>> pipo: доступ к сервисам (управляется приложением, не редактируйте)";
pub const END: &str = "# <<< pipo";

pub struct Source {
    pub key: &'static str,
    pub name: &'static str,
    pub url: &'static str,
    pub page: &'static str,
}

pub const SOURCES: [Source; 2] = [
    Source {
        key: "geohide",
        name: "GeoHide DNS",
        url: "https://raw.githubusercontent.com/Internet-Helper/GeoHideDNS/refs/heads/main/hosts/hosts",
        page: "https://github.com/Internet-Helper/GeoHideDNS",
    },
    Source {
        key: "malw",
        name: "dns.malw.link",
        url: "https://raw.githubusercontent.com/ImMALWARE/dns.malw.link/refs/heads/master/hosts",
        page: "https://github.com/ImMALWARE/dns.malw.link",
    },
];

fn source(key: &str) -> Res<&'static Source> {
    SOURCES.iter().find(|s| s.key == key).ok_or_else(|| Error("неизвестный источник".into()))
}

// ---------- что пропускаем и что считаем нейросетями (вместо регулярных выражений) ----------

/// Секция Claude/Anthropic — никогда.
fn excluded_section(name: &str) -> bool {
    let low = name.to_lowercase();
    low.contains("claude") || low.contains("anthropic")
}

/// Домен Claude/Anthropic — никогда: всё, где встречается claude/anthropic, и clau.de с поддоменами.
pub fn excluded(domain: &str) -> bool {
    let d = domain.to_lowercase();
    d.contains("claude") || d.contains("anthropic") || d == "clau.de" || d.ends_with(".clau.de")
}

const AI_WORDS: [&str; 21] = [
    "openai", "chatgpt", "gemini", "grok", "copilot", "deepl", "elevenlabs", "cursor", "perplexity", "mistral",
    "notion", "groq", "genspark", "hume", "cerebras", "suno", "midjourney", "runway", "character", "poe", "xai",
];

fn word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Секции, которые показываем первыми и помечаем как нейросети: отдельное слово AI или известное имя.
fn ai_hint(name: &str) -> bool {
    let low = name.to_lowercase();
    if AI_WORDS.iter().any(|w| low.contains(w)) {
        return true;
    }
    let chars: Vec<char> = low.chars().collect();
    chars.windows(2).enumerate().any(|(i, w)| {
        w == ['a', 'i']
            && (i == 0 || !word_char(chars[i - 1]))
            && chars.get(i + 2).is_none_or(|&c| !word_char(c))
    })
}

/// Как регулярка _DOMAIN в Python: метки [a-z0-9_] с дефисами внутри, зона из 2–63 знаков [a-z0-9-].
fn valid_domain(d: &str) -> bool {
    if d.is_empty() || d.chars().count() > 253 {
        return false;
    }
    let labels: Vec<&str> = d.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    let (tld, rest) = labels.split_last().expect("меток не меньше двух");
    let tld_ok = (2..=63).contains(&tld.len()) && tld.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    tld_ok
        && rest.iter().all(|l| {
            let b = l.as_bytes();
            let first = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
            match b.len() {
                0 => false,
                1 => first(b[0]),
                n if n <= 63 => {
                    first(b[0])
                        && b[n - 1].is_ascii_alphanumeric()
                        && b[1..n - 1].iter().all(|&c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
                }
                _ => false,
            }
        })
}

fn is_ip(s: &str) -> bool {
    s.parse::<IpAddr>().is_ok()
}

fn v4_in(a: Ipv4Addr, net: [u8; 4], prefix: u8) -> bool {
    let mask = if prefix == 0 { 0 } else { u32::MAX << (32 - prefix) };
    u32::from(a) & mask == u32::from(Ipv4Addr::from(net)) & mask
}

fn v6_in(a: Ipv6Addr, net: u128, prefix: u8) -> bool {
    let mask = if prefix == 0 { 0 } else { u128::MAX << (128 - prefix) };
    u128::from(a) & mask == net & mask
}

/// 0.0.0.0 / 127.x / ::1 / частные сети — это блокировка или localhost, не обход
/// (как not (is_unspecified or is_loopback or is_private or is_multicast or is_reserved) в Python).
fn routable(ip: &str) -> bool {
    match ip.parse::<IpAddr>() {
        Ok(IpAddr::V4(a)) => {
            const NOT: [([u8; 4], u8); 15] = [
                ([0, 0, 0, 0], 8),
                ([10, 0, 0, 0], 8),
                ([127, 0, 0, 0], 8),
                ([169, 254, 0, 0], 16),
                ([172, 16, 0, 0], 12),
                ([192, 0, 0, 0], 24),
                ([192, 0, 2, 0], 24),
                ([192, 168, 0, 0], 16),
                ([198, 18, 0, 0], 15),
                ([198, 51, 100, 0], 24),
                ([203, 0, 113, 0], 24),
                ([224, 0, 0, 0], 4),
                ([240, 0, 0, 0], 4),
                ([255, 255, 255, 255], 32),
                ([0, 0, 0, 0], 32),
            ];
            !NOT.iter().any(|&(n, p)| v4_in(a, n, p))
        }
        // глобальные адреса IPv6 — 2000::/3, кроме служебных 2001::/23 и документационных 2001:db8::/32
        Ok(IpAddr::V6(a)) => {
            v6_in(a, 0x2000 << 112, 3) && !v6_in(a, 0x2001 << 112, 23) && !v6_in(a, 0x2001_0db8 << 96, 32)
        }
        Err(_) => false,
    }
}

// ---------- разбор списков ----------

#[derive(Debug, Clone, PartialEq)]
pub struct Section {
    pub name: String,
    /// (ip, domain)
    pub entries: Vec<(String, String)>,
}

impl Section {
    pub fn ai(&self) -> bool {
        ai_hint(&self.name)
    }
}

/// Отброшенная при разборе строка и причина.
#[derive(Debug, Clone, PartialEq)]
pub struct Dropped {
    pub section: String,
    pub reason: &'static str,
    pub line: String,
}

const SKIP_TITLES: [&str; 4] = ["последнее обновление", "регион", "эти ip", "остальные ip"];

/// Секции по заголовкам «# Название». Без Claude/Anthropic и без 0.0.0.0-блокировок.
/// dropped — если передан, в него пишется каждая отброшенная строка с причиной.
pub fn parse(text: &str, mut dropped: Option<&mut Vec<Dropped>>) -> Vec<Section> {
    let mut sections: Vec<Section> = Vec::new();
    let mut cur: Option<usize> = None;
    for raw in text.lines() {
        let line = raw.trim().trim_start_matches('\u{feff}');
        if line.is_empty() {
            continue;
        }
        if line.starts_with('#') {
            let title = line.trim_start_matches('#').trim();
            // служебные шапки и одиночные IP в комментариях — не секции
            let low = title.to_lowercase();
            if line.starts_with("###") || title.is_empty() || is_ip(title) || SKIP_TITLES.iter().any(|p| low.starts_with(p)) {
                continue;
            }
            sections.push(Section { name: title.to_owned(), entries: Vec::new() });
            cur = Some(sections.len() - 1);
            continue;
        }
        let mut drop = |reason: &'static str| {
            if let Some(d) = dropped.as_deref_mut() {
                let section = cur.map(|i| sections[i].name.clone()).unwrap_or_default();
                d.push(Dropped { section, reason, line: line.to_owned() });
            }
        };
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 2 {
            drop("не строка hosts");
            continue;
        }
        let (ip, domain) = (parts[0], parts[1].to_lowercase());
        if cur.is_some_and(|i| excluded_section(&sections[i].name)) {
            drop("секция Claude/Anthropic");
            continue;
        }
        if excluded(&domain) {
            drop("домен Claude/Anthropic");
            continue;
        }
        if !routable(ip) {
            drop("не прокси (0.0.0.0/localhost — блокировка)");
            continue;
        }
        if !valid_domain(&domain) {
            drop("некорректный домен");
            continue;
        }
        let i = match cur {
            Some(i) => i,
            None => {
                sections.push(Section { name: "Прочее".into(), entries: Vec::new() });
                sections.len() - 1
            }
        };
        cur = Some(i);
        sections[i].entries.push((ip.to_owned(), domain));
    }
    sections.retain(|s| !s.entries.is_empty() && !excluded_section(&s.name));
    sections
}

// ---------- окружение: где hosts, данные и какая кодовая страница ----------

/// Пути и кодовая страница. Тесты подставляют свои папки и cp1251.
struct Ctx {
    hosts: PathBuf,
    data: PathBuf,
    /// ANSI-кодовая страница Windows: hosts нередко сохранён в ней, а не в UTF-8
    acp: u32,
    /// сбросить кеш DNS после записи
    flush: bool,
}

impl Ctx {
    fn system() -> Self {
        let root = std::env::var_os("SystemRoot").filter(|v| !v.is_empty()).unwrap_or_else(|| r"C:\Windows".into());
        Ctx {
            hosts: PathBuf::from(root).join(r"System32\drivers\etc\hosts"),
            data: settings::data_dir(),
            acp: unsafe { windows_sys::Win32::Globalization::GetACP() },
            flush: true,
        }
    }

    fn cache(&self, source: &str) -> PathBuf {
        self.data.join("hosts").join(format!("{source}.txt"))
    }

    fn state_file(&self) -> PathBuf {
        self.data.join("hosts.json")
    }

    fn backup(&self) -> PathBuf {
        self.data.join("backups").join("hosts.original")
    }
}

static LOCK: Mutex<()> = Mutex::new(());

// ---------- кодировки ----------

fn ansi_decode(b: &[u8], cp: u32) -> String {
    use windows_sys::Win32::Globalization::MultiByteToWideChar;
    if b.is_empty() {
        return String::new();
    }
    let n = unsafe { MultiByteToWideChar(cp, 0, b.as_ptr(), b.len() as i32, std::ptr::null_mut(), 0) };
    if n <= 0 {
        return String::from_utf8_lossy(b).into_owned();
    }
    let mut w = vec![0u16; n as usize];
    let n = unsafe { MultiByteToWideChar(cp, 0, b.as_ptr(), b.len() as i32, w.as_mut_ptr(), n) };
    String::from_utf16_lossy(&w[..n.max(0) as usize])
}

fn ansi_encode(s: &str, cp: u32) -> Vec<u8> {
    use windows_sys::Win32::Globalization::WideCharToMultiByte;
    if s.is_empty() {
        return Vec::new();
    }
    let w: Vec<u16> = s.encode_utf16().collect();
    let null = std::ptr::null();
    let n = unsafe { WideCharToMultiByte(cp, 0, w.as_ptr(), w.len() as i32, std::ptr::null_mut(), 0, null, std::ptr::null_mut()) };
    if n <= 0 {
        return s.as_bytes().to_vec();
    }
    let mut out = vec![0u8; n as usize];
    let n = unsafe { WideCharToMultiByte(cp, 0, w.as_ptr(), w.len() as i32, out.as_mut_ptr(), n, null, std::ptr::null_mut()) };
    out.truncate(n.max(0) as usize);
    out
}

fn decode(line: &[u8], acp: u32) -> String {
    match std::str::from_utf8(line) {
        Ok(s) => s.to_owned(),
        Err(_) => ansi_decode(line, acp),
    }
}

/// Строки как bytes.splitlines() в Python: \r\n, \r и \n; без завершающей пустой.
fn split_lines(raw: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < raw.len() {
        match raw[i] {
            b'\n' => {
                out.push(&raw[start..i]);
                start = i + 1;
            }
            b'\r' => {
                out.push(&raw[start..i]);
                if raw.get(i + 1) == Some(&b'\n') {
                    i += 1;
                }
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if start < raw.len() {
        out.push(&raw[start..]);
    }
    out
}

fn blank(b: &[u8]) -> bool {
    b.iter().all(|c| b" \t\n\r\x0b\x0c".contains(c))
}

/// «1.2.3.4 example.com» → example.com; комментарии и прочее — None.
fn entry_domain(line: &str) -> Option<String> {
    let body = line.split('#').next().unwrap_or("");
    let parts: Vec<&str> = body.split_whitespace().collect();
    (parts.len() == 2).then(|| parts[1].to_lowercase())
}

/// (строки пользователя байт в байт, строки нашего блока).
///
/// Блок — только BEGIN…END. Если END кто-то стёр, хвост после BEGIN считается строками пользователя:
/// лишнее не удалим, а сам BEGIN выкинем и запишем блок заново. Из такого хвоста выпадают только записи
/// на домены из replacing — те, что мы пишем заново: иначе старый IP выше нового блока перекрыл бы свежий
/// (hosts берёт первое совпадение).
fn split_block<'a>(raw: &'a [u8], replacing: &HashSet<String>, acp: u32) -> (Vec<&'a [u8]>, Vec<String>) {
    let mut out: Vec<&[u8]> = Vec::new();
    let mut ours: Vec<String> = Vec::new();
    let mut pending: Option<Vec<&[u8]>> = None;
    for b in split_lines(raw) {
        let s = decode(b, acp);
        let s = s.trim();
        match pending.as_mut() {
            None if s == BEGIN => pending = Some(Vec::new()),
            None => out.push(b),
            Some(p) if s == END => {
                ours.extend(p.iter().map(|x| decode(x, acp)));
                pending = None;
            }
            Some(p) => p.push(b),
        }
    }
    if let Some(p) = pending {
        out.extend(p.into_iter().filter(|b| entry_domain(&decode(b, acp)).is_none_or(|d| !replacing.contains(&d))));
    }
    while out.last().is_some_and(|l| blank(l)) {
        out.pop();
    }
    (out, ours)
}

pub fn render_block(entries: &[(String, String)]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut lines = Vec::new();
    for (ip, domain) in entries {
        // второй рубеж: Anthropic не пишем никогда
        if excluded(domain) || !seen.insert(domain.clone()) {
            continue;
        }
        lines.push(format!("{ip} {domain}"));
    }
    lines
}

fn read_raw(ctx: &Ctx) -> Res<Vec<u8>> {
    std::fs::read(&ctx.hosts).map_err(|e| Error(format!("не читается {}: {e}", ctx.hosts.display())))
}

fn backup_original(ctx: &Ctx) -> Res<()> {
    let dest = ctx.backup();
    if !dest.exists() {
        if let Some(d) = dest.parent() {
            std::fs::create_dir_all(d)?;
        }
        std::fs::write(&dest, std::fs::read(&ctx.hosts).unwrap_or_default())?;
    }
    Ok(())
}

fn write_hosts(ctx: &Ctx, entries: &[(String, String)]) -> Res<usize> {
    let count = {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let lines = render_block(entries);
        let replacing: HashSet<String> =
            lines.iter().filter_map(|l| l.split_whitespace().nth(1)).map(str::to_lowercase).collect();
        let raw = read_raw(ctx)?;
        let (base, _) = split_block(&raw, &replacing, ctx.acp);
        // наш блок — в той же кодировке, что у файла (кириллический маркер)
        let utf8 = std::str::from_utf8(&base.join(&b"\n"[..])).is_ok();
        let block_text = std::iter::once(BEGIN).chain(lines.iter().map(String::as_str)).chain([END]).collect::<Vec<_>>().join("\r\n");
        let block = if utf8 { block_text.into_bytes() } else { ansi_encode(&block_text, ctx.acp) };
        let mut data = base.join(&b"\r\n"[..]);
        if !lines.is_empty() {
            data.extend_from_slice(b"\r\n\r\n");
            data.extend_from_slice(&block);
        }
        data.extend_from_slice(b"\r\n");
        backup_original(ctx)?;
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = ctx.hosts.with_file_name(format!("hosts.pipo-{}-{n}.tmp", std::process::id()));
        let res = std::fs::write(&tmp, &data).and_then(|_| std::fs::rename(&tmp, &ctx.hosts));
        let _ = std::fs::remove_file(&tmp);
        match res {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                crate::bail!("нет доступа к hosts — нужны права администратора, либо файл заблокирован антивирусом")
            }
            Err(e) => crate::bail!("не удалось записать {}: {e}", ctx.hosts.display()),
        }
        lines.len()
    };
    if ctx.flush {
        let _ = winutil::run(&["ipconfig", "/flushdns"], Duration::from_secs(15));
    }
    Ok(count)
}

// ---------- кеш списков и состояние ----------

fn default_state() -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("source".into(), "geohide".into());
    m.insert("sections".into(), Value::Array(Vec::new()));
    m.insert("applied_at".into(), Value::Null);
    m
}

fn load_state(ctx: &Ctx) -> Map<String, Value> {
    let Ok(text) = std::fs::read_to_string(ctx.state_file()) else { return default_state() };
    match serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')) {
        Ok(Value::Object(m)) => m,
        _ => default_state(),
    }
}

fn save_state(ctx: &Ctx, st: &Map<String, Value>) -> Res<()> {
    settings::write_text_atomic(&ctx.state_file(), &serde_json::to_string_pretty(st)?)
}

fn sections_of(ctx: &Ctx, source: &str) -> Vec<Section> {
    match settings::read_text(&ctx.cache(source)) {
        Ok(text) => parse(&text, None),
        Err(_) => Vec::new(),
    }
}

fn cache_time(ctx: &Ctx, source: &str) -> Option<f64> {
    let m = std::fs::metadata(ctx.cache(source)).ok()?.modified().ok()?;
    Some(m.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs_f64())
}

fn fetch_with(ctx: &Ctx, key: &str, get: &dyn Fn(&str) -> Res<String>) -> Res<Vec<Section>> {
    let src = source(key)?;
    let text = get(src.url)?;
    let secs = parse(&text, None);
    if secs.len() < 3 {
        crate::bail!("{}: список подозрительно короткий — не сохраняю", src.name);
    }
    settings::write_text_atomic(&ctx.cache(key), &text)?;
    Ok(secs)
}

fn apply_in(ctx: &Ctx, key: &str, names: &[String]) -> Res<usize> {
    source(key)?;
    let names: Vec<&String> = names.iter().filter(|n| !excluded_section(n)).collect();
    let secs = sections_of(ctx, key);
    if !names.is_empty() && secs.is_empty() {
        crate::bail!("список ещё не загружен — нажмите «Обновить списки»");
    }
    let find = |n: &str| secs.iter().find(|s| s.name == n);
    let entries: Vec<(String, String)> =
        names.iter().filter_map(|n| find(n)).flat_map(|s| s.entries.iter().cloned()).collect();
    let count = write_hosts(ctx, &entries)?;
    let applied: Vec<Value> = names.iter().filter(|n| find(n).is_some()).map(|n| Value::String((*n).clone())).collect();
    let mut st = Map::new();
    st.insert("source".into(), key.into());
    st.insert("sections".into(), Value::Array(applied));
    st.insert("applied_at".into(), if count > 0 { super::now().into() } else { Value::Null });
    save_state(ctx, &st)?;
    Ok(count)
}

fn remove_in(ctx: &Ctx) -> Res<()> {
    write_hosts(ctx, &[])?;
    let mut st = load_state(ctx);
    st.insert("sections".into(), Value::Array(Vec::new()));
    st.insert("applied_at".into(), Value::Null);
    save_state(ctx, &st)
}

/// Что сейчас реально в hosts. Если блок пропал — его откатил антивирус или кто-то вручную.
fn status_in(ctx: &Ctx) -> HostsStatus {
    let st = load_state(ctx);
    let (ours, readable) = match read_raw(ctx) {
        Ok(raw) => (split_block(&raw, &HashSet::new(), ctx.acp).1, true),
        Err(_) => (Vec::new(), false),
    };
    let in_hosts = ours.iter().filter(|l| !l.trim().is_empty() && !l.starts_with('#')).count();
    let sections: Vec<String> = st
        .get("sections")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default();
    let expected = !sections.is_empty();
    HostsStatus {
        source: st.get("source").and_then(Value::as_str).unwrap_or("geohide").to_owned(),
        sections,
        applied_at: st.get("applied_at").and_then(Value::as_f64),
        hosts_path: ctx.hosts.display().to_string(),
        readable,
        in_hosts,
        reverted: expected && in_hosts == 0,
        backup: ctx.backup().display().to_string(),
    }
}

fn overview_in(ctx: &Ctx) -> Overview {
    let sources = SOURCES
        .iter()
        .map(|src| {
            let mut secs = sections_of(ctx, src.key);
            secs.sort_by_cached_key(|s| (!s.ai(), s.name.to_lowercase()));
            SourceView {
                key: src.key.into(),
                name: src.name.into(),
                url: src.url.into(),
                page: src.page.into(),
                updated: cache_time(ctx, src.key),
                sections: secs
                    .iter()
                    .map(|s| {
                        // в списках у домена бывает по 4 IP прокси; в hosts пишется один — считаем уникальные домены
                        let mut domains: Vec<String> = Vec::new();
                        for (_, d) in &s.entries {
                            if !domains.contains(d) {
                                domains.push(d.clone());
                            }
                        }
                        let mut ips: Vec<String> = s.entries.iter().map(|(ip, _)| ip.clone()).collect();
                        ips.sort();
                        ips.dedup();
                        SectionView { name: s.name.clone(), ai: s.ai(), count: domains.len(), domains, ips }
                    })
                    .collect(),
            }
        })
        .collect();
    Overview { status: status_in(ctx), sources }
}

// ---------- общий интерфейс ----------

#[derive(Debug, Clone, PartialEq, Default)]
pub struct HostsStatus {
    pub source: String,
    pub sections: Vec<String>,
    pub applied_at: Option<f64>,
    pub hosts_path: String,
    pub readable: bool,
    pub in_hosts: usize,
    pub reverted: bool,
    pub backup: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SectionView {
    pub name: String,
    pub ai: bool,
    pub count: usize,
    pub domains: Vec<String>,
    pub ips: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SourceView {
    /// geohide | malw
    pub key: String,
    pub name: String,
    pub url: String,
    pub page: String,
    pub updated: Option<f64>,
    pub sections: Vec<SectionView>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Overview {
    pub status: HostsStatus,
    pub sources: Vec<SourceView>,
}

pub fn overview() -> Overview {
    overview_in(&Ctx::system())
}

/// Скачать оба списка; ошибки по источникам — в Vec.
pub fn refresh() -> Vec<String> {
    let ctx = Ctx::system();
    let get = |url: &str| net::http_get_text(url, Duration::from_secs(20));
    let mut errors = Vec::new();
    for src in &SOURCES {
        // один источник недоступен — второй всё равно обновим
        if let Err(e) = fetch_with(&ctx, src.key, &get) {
            errors.push(format!("{}: {e}", src.name));
        }
    }
    errors
}

pub fn apply(source: &str, sections: &[String]) -> Res<()> {
    apply_in(&Ctx::system(), source, sections).map(|_| ())
}

pub fn remove() -> Res<()> {
    remove_in(&Ctx::system())
}

/// Адрес, прописанный для этого домена в hosts: его Windows берёт, не спрашивая DNS.
pub fn pinned(domain: &str) -> Option<String> {
    let raw = read_raw(&Ctx::system()).ok()?;
    pinned_in(&String::from_utf8_lossy(&raw), domain)
}

fn pinned_in(text: &str, domain: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let mut words = l.split('#').next()?.split_whitespace();
        let ip = words.next()?;
        words.any(|w| w.eq_ignore_ascii_case(domain)).then(|| ip.to_owned())
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct HostCheck {
    pub domain: String,
    pub ip: Option<String>,
    pub ok: bool,
    pub detail: String,
}

/// Куда сейчас резолвится домен и отвечает ли он по HTTPS. domain уже нормализован (split::normalize).
pub fn check(domain: &str) -> Res<HostCheck> {
    if excluded(domain) {
        crate::bail!("Claude/Anthropic не поддерживаются");
    }
    let ip = match (domain, 443u16).to_socket_addrs() {
        Ok(mut a) => match a.next() {
            Some(a) => a.ip().to_string(),
            None => return Ok(HostCheck { domain: domain.into(), ip: None, ok: false, detail: "DNS: нет адресов".into() }),
        },
        Err(e) => return Ok(HostCheck { domain: domain.into(), ip: None, ok: false, detail: format!("DNS: {e}") }),
    };
    let url = format!("https://{domain}/");
    let (code, out, err) =
        winutil::curl(&["-s", "-S", "-o", "NUL", "-m", "8", "-w", "%{http_code}", &url], Duration::from_secs(12));
    let ok = code == 0 && (out.starts_with('2') || out.starts_with('3'));
    let detail = if code == 0 {
        format!("HTTP {out}")
    } else {
        let e = if err.is_empty() { format!("ошибка {code}") } else { err };
        e.chars().take(160).collect()
    };
    Ok(HostCheck { domain: domain.into(), ip: Some(ip), ok, detail })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_pinned_in_hosts() {
        let text = "# 1.1.1.1 site.com\r\n127.0.0.1 localhost\r\n  5.6.7.8\tsite.com  www.Site.com # сервис\r\n9.9.9.9 site.com\r\n";
        assert_eq!(pinned_in(text, "site.com").as_deref(), Some("5.6.7.8")); // Windows берёт первую запись
        assert_eq!(pinned_in(text, "www.site.com").as_deref(), Some("5.6.7.8"));
        assert_eq!(pinned_in(text, "sub.site.com"), None);
        assert_eq!(pinned_in(text, "сервис"), None);
    }

    const SAMPLE: &str = "### example: hosts file
# Последнее обновление: 14 ноября 2026
# Эти IP-адреса принадлежат DNS:
# 159.194.200.33

# ChatGPT (OpenAI) AI
217.60.179.6 chatgpt.com
217.60.179.6 auth.openai.com
# Claude AI
193.233.112.67 claude.ai
193.233.112.67 api.anthropic.com
# Google Gemini AI
159.194.200.33 gemini.google.com
159.194.200.33 api.claude.ai
# Блокировка
0.0.0.0 ad.mail.ru
127.0.0.1 localhost
";

    #[test]
    fn claude_never_parsed() {
        let mut dropped = Vec::new();
        let secs = parse(SAMPLE, Some(&mut dropped));
        let names: Vec<&str> = secs.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["ChatGPT (OpenAI) AI", "Google Gemini AI"]);
        let domains: Vec<&str> = secs.iter().flat_map(|s| s.entries.iter().map(|(_, d)| d.as_str())).collect();
        // api.claude.ai из чужой секции тоже выкинут
        assert_eq!(domains, ["chatgpt.com", "auth.openai.com", "gemini.google.com"]);
        let reason = |l: &str| dropped.iter().find(|d| d.line == l).map(|d| d.reason).unwrap();
        assert_eq!(reason("193.233.112.67 claude.ai"), "секция Claude/Anthropic");
        assert_eq!(reason("159.194.200.33 api.claude.ai"), "домен Claude/Anthropic");
        assert!(reason("0.0.0.0 ad.mail.ru").contains("блокировка"));
        assert!(secs.iter().all(Section::ai));
    }

    #[test]
    fn excluded_domains() {
        for d in ["claude.ai", "www.claude.com", "statsig.anthropic.com", "claudeusercontent.com", "x.claudemcpclient.com", "clau.de", "a.CLAU.DE"] {
            assert!(excluded(d), "{d}");
        }
        for d in ["chatgpt.com", "gemini.google.com", "grok.com", "klau.de"] {
            assert!(!excluded(d), "{d}");
        }
    }

    #[test]
    fn hints_and_domains() {
        assert!(ai_hint("Some AI tools"));
        assert!(ai_hint("AI"));
        assert!(ai_hint("Perplexity"));
        assert!(!ai_hint("Spotify"));
        assert!(!ai_hint("Mail.ru"));
        assert!(!ai_hint("Twitch_ai")); // \b не разделяет _ и ai
        assert!(valid_domain("a.b.example.com"));
        assert!(valid_domain("_dmarc.example.com"));
        assert!(!valid_domain("localhost"));
        assert!(!valid_domain("-a.com"));
        assert!(!valid_domain("a-.com"));
        assert!(!valid_domain("a.c"));
        assert!(!valid_domain("пример.рф"));
        assert!(routable("217.60.179.6"));
        for ip in ["0.0.0.0", "127.0.0.1", "10.1.1.1", "169.254.1.1", "224.0.0.1", "240.0.0.1", "x"] {
            assert!(!routable(ip), "{ip}");
        }
        assert!(!routable("192.168.1.1"));
        assert!(!routable("::1"));
        assert!(routable("2a00:1450:4010::1"));
    }

    struct Tmp {
        dir: PathBuf,
        ctx: Ctx,
    }

    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn setup(acp: u32) -> Tmp {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("pipo-hosts-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = Ctx { hosts: dir.join("hosts"), data: dir.join("data"), acp, flush: false };
        std::fs::write(&ctx.hosts, b"# user hosts\r\n127.0.0.1 my.local\r\n").unwrap();
        let list = format!("{SAMPLE}\n# A\n1.2.3.4 a.example\n# B\n1.2.3.5 b.example\n");
        settings::write_text_atomic(&ctx.cache("geohide"), &list).unwrap();
        Tmp { dir, ctx }
    }

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn text(t: &Tmp) -> String {
        String::from_utf8(std::fs::read(&t.ctx.hosts).unwrap()).unwrap()
    }

    #[test]
    fn apply_and_remove_keep_user_lines() {
        let t = setup(1251);
        apply_in(&t.ctx, "geohide", &names(&["ChatGPT (OpenAI) AI", "Claude AI", "Google Gemini AI"])).unwrap();
        let s = text(&t);
        assert!(s.contains("127.0.0.1 my.local"));
        assert!(s.contains("217.60.179.6 chatgpt.com"));
        assert!(!s.to_lowercase().contains("claude"));
        assert!(!s.to_lowercase().contains("anthropic"));
        assert_eq!(status_in(&t.ctx).in_hosts, 3);
        assert_eq!(std::fs::read(t.ctx.backup()).unwrap(), b"# user hosts\r\n127.0.0.1 my.local\r\n");

        apply_in(&t.ctx, "geohide", &names(&["A"])).unwrap(); // повторное применение заменяет блок, а не дописывает
        let s = text(&t);
        assert_eq!(s.matches(BEGIN).count(), 1);
        assert!(!s.contains("chatgpt.com"));
        let st = status_in(&t.ctx);
        assert_eq!(st.sections, ["A"]);
        assert!(st.applied_at.is_some());

        remove_in(&t.ctx).unwrap();
        assert_eq!(std::fs::read(&t.ctx.hosts).unwrap(), b"# user hosts\r\n127.0.0.1 my.local\r\n"); // байт в байт как было
        assert!(status_in(&t.ctx).sections.is_empty());
    }

    #[test]
    fn reverted_detected() {
        let t = setup(1251);
        apply_in(&t.ctx, "geohide", &names(&["A"])).unwrap();
        std::fs::write(&t.ctx.hosts, b"# user hosts\r\n").unwrap(); // Защитник откатил
        assert!(status_in(&t.ctx).reverted);
    }

    #[test]
    fn missing_end_marker_keeps_user_lines() {
        // пользователь стёр END руками — всё ниже BEGIN всё равно его строки
        let t = setup(1251);
        std::fs::write(&t.ctx.hosts, format!("# user hosts\r\n{BEGIN}\r\n9.9.9.9 a.example\r\n127.0.0.1 mine.local\r\n")).unwrap();
        apply_in(&t.ctx, "geohide", &names(&["A"])).unwrap();
        let s = text(&t);
        assert!(s.contains("127.0.0.1 mine.local"));
        assert!(!s.contains("9.9.9.9 a.example")); // наша старая запись из блока без END не перекрывает новую
        assert!(s.contains("1.2.3.4 a.example"));
        assert_eq!(s.matches(BEGIN).count(), 1);
    }

    #[test]
    fn ansi_hosts_keeps_cyrillic() {
        let t = setup(1251);
        let original = [ansi_encode("# мой комментарий", 1251), b"\r\n127.0.0.1 my.local\r\n".to_vec()].concat();
        assert_eq!(original[0..3], [b'#', b' ', 0xEC]); // «м» в cp1251
        std::fs::write(&t.ctx.hosts, &original).unwrap();
        apply_in(&t.ctx, "geohide", &names(&["A"])).unwrap();
        assert_eq!(status_in(&t.ctx).in_hosts, 1); // маркер в cp1251 тоже узнаём
        apply_in(&t.ctx, "geohide", &names(&["B"])).unwrap(); // и при повторной записи не дублируем блок
        let raw = std::fs::read(&t.ctx.hosts).unwrap();
        let has = |needle: &[u8]| raw.windows(needle.len()).any(|w| w == needle);
        assert!(has(&ansi_encode("# мой комментарий", 1251)));
        assert!(!has("\u{fffd}".as_bytes()));
        let marker = ansi_encode("# >>> pipo", 1251);
        assert_eq!(raw.windows(marker.len()).filter(|w| *w == &marker[..]).count(), 1);
        assert!(has(&ansi_encode(BEGIN, 1251)));
        remove_in(&t.ctx).unwrap();
        assert_eq!(std::fs::read(&t.ctx.hosts).unwrap(), original);
    }

    #[test]
    fn unknown_source_and_empty_cache() {
        let t = setup(1251);
        assert!(apply_in(&t.ctx, "nope", &[]).is_err());
        let e = apply_in(&t.ctx, "malw", &names(&["X"])).unwrap_err();
        assert!(e.0.contains("ещё не загружен"));
    }

    #[test]
    fn fetch_rejects_short_list_and_overview_sorts_ai_first() {
        let t = setup(1251);
        let short = |_: &str| -> Res<String> { Ok("# A\n1.2.3.4 a.example\n".into()) };
        assert!(fetch_with(&t.ctx, "malw", &short).unwrap_err().0.contains("подозрительно короткий"));
        assert!(!t.ctx.cache("malw").exists());
        let ov = overview_in(&t.ctx);
        let geo = &ov.sources[0];
        assert_eq!(geo.key, "geohide");
        let order: Vec<&str> = geo.sections.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(order, ["ChatGPT (OpenAI) AI", "Google Gemini AI", "A", "B"]);
        assert_eq!(geo.sections[0].count, 2);
        assert_eq!(geo.sections[0].ips, ["217.60.179.6"]);
        assert!(geo.updated.is_some());
        assert!(ov.sources[1].sections.is_empty());
    }

    #[test]
    fn lines_like_python() {
        assert_eq!(split_lines(b"a\r\nb\rc\n\nd"), vec![&b"a"[..], b"b", b"c", b"", b"d"]);
        assert_eq!(split_lines(b"a\r\n"), vec![&b"a"[..]]);
        assert!(split_lines(b"").is_empty());
    }
}

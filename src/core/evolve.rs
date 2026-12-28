//! Эволюция стратегий zapret2: генетический поиск цепочки --lua-desync под провайдера.
//! data\evolve-state.json и data\evolve-imports.json — те же форматы, что у Python-версии
//! (продолжение старого поиска работает).
//!
//! Стратегия для TLS (то, что winws2 делает с ClientHello) — цепочка шагов --lua-desync:
//! 0–2 фейка и в конце не больше одного «разрезателя»:
//!
//!     fake:blob=tls_google:repeats=6:tcp_md5  →  multisplit:pos=midsld
//!
//! Шаги и их параметры — «гены». Первое поколение — TLS-часть готовых стратегий плюс случайные;
//! каждый кандидат запускается в winws2 и проверяется на целях подбора (scan.rs); лучшие остаются,
//! из них скрещиванием и мутациями растут новые; лучших перепроверяем — сеть шумит.
//! Пропал интернет — ждём, а не записываем всем кандидатам ноль. Состояние пишется на диск после
//! каждого поколения: можно остановить и продолжить следующей ночью.
//!
//!     evolve(job, Params { evaluate, .. })    — движок, без сети и winws (для тестов)
//!     run_evolve(job, zdir, targets, hours)   — настоящий запуск
//!     save_bat(zdir, chains)                  — найденное в general (PIPO EVO N).bat

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::de::{DeserializeOwned, MapAccess, Visitor};
use serde::ser::{SerializeMap, SerializeSeq, SerializeStruct};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::jobs::{Job, Output};
use super::lights::Scene;
use super::lineage::Tree;
use super::scan::{self, latency_penalty, py_round, py_round_int, CheckRes, Target};
use super::{settings, split, suspend, winutil, zapret, Error, Res, Rng};
use crate::bail;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Top {
    pub key: String,
    pub steps: Vec<String>,
    pub fitness: f64,
    pub fixed: usize,
    #[serde(default)]
    pub helped: usize,
    #[serde(default)]
    pub code: String,
    pub broke: usize,
    pub evals: usize,
    #[serde(default)]
    pub ms: Option<u64>,
    #[serde(default)]
    pub origin: String,
    #[serde(default)]
    pub born: u32,
    #[serde(default)]
    pub targets: BTreeMap<String, f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hist {
    pub gen: u32,
    pub t: f64,
    pub fitness: f64,
    pub fixed: usize,
    pub broke: usize,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Summary {
    /// first | running | done
    pub phase: String,
    pub generation: u32,
    pub evaluated: usize,
    pub started: f64,
    pub elapsed: f64,
    pub deadline: f64,
    pub blocked: Vec<String>,
    pub controls: Vec<String>,
    pub dead: Vec<String>,
    pub blocked_count: usize,
    pub best: Vec<Top>,
    /// балл лучшего по поколениям: по нему рисует график выпуск 0.7.0, и без этого поля он файл не прочтёт
    pub history: Vec<Hist>,
    /// кто от кого произошёл; на диске её заменяет сам пул
    #[serde(skip)]
    pub tree: Arc<Tree>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Import {
    pub steps: Vec<String>,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub added: f64,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Shared {
    pub steps: Vec<String>,
    pub domains: Vec<String>,
    pub note: String,
}

// ---------- гены ----------

/// Встроен в winws2 — есть всегда.
pub const BUILTIN_BLOBS: [&str; 1] = ["fake_default_tls"];
/// Фейки из lua/blobs.lua набора kinlay0; при запуске сверяются с настоящим blobs.lua.
/// hex_… — фейк, заданный содержимым (--blob=zero4:0x00000000 в .bat): имя само себя описывает.
pub const FAKE_BLOBS: [&str; 14] = [
    "fake_default_tls", "hex_00000000", "tls_google", "tls_google2", "tls_sferum", "tls_4pda", "tls_onetrust",
    "tls_teamspeak", "tls_5ka", "tls_steam_chat", "tls_retext", "tls_firpo", "stun", "stun2",
];
/// Как сделать, чтобы фейк увидел DPI, но не принял сервер.
pub const FOOLS: [&str; 8] = ["", "tcp_md5", "tcp_seq=-10000", "tcp_ack=-66000", "tcp_ts=-600000", "badsum",
    "ip_autottl=-1,3-20", "ip_autottl=-2,3-20"];
/// sni российских сайтов: фейк с таким именем может сбить DPI с толку («белые SNI»).
pub const TLS_MODS: [&str; 8] = ["", "rnd", "rndsni", "rnd,dupsid", "rnd,dupsid,sni=www.google.com",
    "rnd,dupsid,sni=vk.com", "rnd,dupsid,sni=ya.ru", "rnd,dupsid,sni=gosuslugi.ru"];
pub const REPEATS: [&str; 7] = ["1", "2", "3", "4", "6", "8", "11"];
pub const MULTI_POS: [&str; 13] = ["1", "2", "3", "host", "host+1", "midsld", "sniext+1", "1,midsld", "2,midsld",
    "3,sniext+1", "sniext+1,midsld", "2,host+2", "1,sniext+1,host+1,midsld"];
pub const SINGLE_POS: [&str; 5] = ["1", "2", "midsld", "host+1", "sniext+1"];
pub const SEQOVL: [&str; 6] = ["", "1", "336", "568", "661", "681"];
pub const PATTERNS: [&str; 5] = ["tls_google", "tls_4pda", "tls_sferum", "tls_teamspeak", "stun2"];
pub const HOSTS: [&str; 4] = ["www.google.com", "vk.com", "ya.ru", "mail.ru"];

pub const FUNCS: [&str; 6] = ["fake", "multisplit", "multidisorder", "fakedsplit", "fakeddisorder", "hostfakesplit"];
/// Режут оригинал — после них ничего не ставим.
pub const TERMINALS: [&str; 5] = ["multisplit", "multidisorder", "fakedsplit", "fakeddisorder", "hostfakesplit"];
pub const MAX_FAKES: usize = 2;
const FOOL_KEYS: [&str; 7] = ["tcp_md5", "tcp_seq", "tcp_ack", "tcp_ts", "badsum", "ip_ttl", "ip_autottl"];
/// Гены в порядке записи.
pub const GENES: [&str; 9] = ["blob", "pos", "host", "midhost", "seqovl", "seqovl_pattern", "repeats", "fool", "tls_mod"];

/// Гены одной функции: имя → допустимые значения (в порядке SPACE Python-версии).
pub type Genes = Vec<(&'static str, Vec<String>)>;

/// Пространство поиска: функция → её гены.
#[derive(Debug, Clone, PartialEq)]
pub struct Space(pub Vec<(&'static str, Genes)>);

fn vals(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

impl Space {
    /// SPACE без ограничений на фейки.
    pub fn full() -> Space {
        Space(vec![
            ("fake", vec![("blob", vals(&FAKE_BLOBS)), ("repeats", vals(&REPEATS)), ("fool", vals(&FOOLS)), ("tls_mod", vals(&TLS_MODS))]),
            ("multisplit", vec![("pos", vals(&MULTI_POS)), ("seqovl", vals(&SEQOVL)), ("seqovl_pattern", vals(&PATTERNS))]),
            ("multidisorder", vec![("pos", vals(&MULTI_POS))]),
            ("fakedsplit", vec![("pos", vals(&SINGLE_POS)), ("repeats", vals(&REPEATS)), ("fool", vals(&FOOLS))]),
            ("fakeddisorder", vec![("pos", vals(&SINGLE_POS)), ("repeats", vals(&REPEATS)), ("fool", vals(&FOOLS))]),
            ("hostfakesplit", vec![("host", vals(&HOSTS)), ("midhost", vals(&["", "midsld"])), ("repeats", vals(&REPEATS)), ("fool", vals(&FOOLS))]),
        ])
    }

    pub fn genes(&self, func: &str) -> &Genes {
        &self.0.iter().find(|(f, _)| *f == func).expect("функция не из пространства поиска").1
    }

    fn genes_mut(&mut self, func: &str, gene: &str) -> &mut Vec<String> {
        let g = &mut self.0.iter_mut().find(|(f, _)| *f == func).expect("функция не из пространства поиска").1;
        &mut g.iter_mut().find(|(n, _)| *n == gene).expect("ген не из пространства поиска").1
    }
}

/// Один шаг --lua-desync.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Step {
    pub func: String,
    /// (имя, значение) в порядке GENES, без пустых
    pub genes: Vec<(String, String)>,
    /// чужие аргументы из готовых стратегий — переносим как есть
    pub extra: Vec<String>,
}

impl Step {
    pub fn new(func: &str) -> Step {
        Step { func: func.into(), genes: Vec::new(), extra: Vec::new() }
    }

    pub fn get(&self, name: &str) -> &str {
        self.genes.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str()).unwrap_or("")
    }

    pub fn with_gene(&self, name: &str, value: &str) -> Step {
        let mut g = self.genes.clone();
        g.push((name.into(), value.into()));
        Step { func: self.func.clone(), genes: norm(g), extra: self.extra.clone() }
    }
}

impl fmt::Display for Step {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.func)?;
        for (k, v) in &self.genes {
            if k == "fool" {
                write!(f, ":{v}")?; // tcp_md5 или tcp_seq=-10000 — уже готовый аргумент
            } else if !(k == "repeats" && v == "1") {
                write!(f, ":{k}={v}")?;
            }
        }
        for e in &self.extra {
            write!(f, ":{e}")?;
        }
        Ok(())
    }
}

/// Как _norm в Python: последнее значение гена побеждает, пустые выбрасываются, узор без
/// перекрытия ничего не значит, порядок — GENES.
fn norm(pairs: impl IntoIterator<Item = (String, String)>) -> Vec<(String, String)> {
    let mut slots: [Option<String>; GENES.len()] = Default::default();
    for (k, v) in pairs {
        if let Some(i) = GENES.iter().position(|o| *o == k) {
            slots[i] = Some(v);
        }
    }
    let seqovl = GENES.iter().position(|o| *o == "seqovl").unwrap();
    let pattern = GENES.iter().position(|o| *o == "seqovl_pattern").unwrap();
    if slots[seqovl].as_deref().is_none_or(str::is_empty) {
        slots[pattern] = None;
    }
    GENES
        .iter()
        .zip(slots)
        .filter_map(|(k, v)| v.filter(|v| !v.is_empty()).map(|v| (k.to_string(), v)))
        .collect()
}

/// 'fake:blob=tls_google:repeats=6:tcp_md5' → Step. None — функция не из нашего набора.
pub fn parse_step(text: &str) -> Option<Step> {
    let mut it = text.split(':');
    let func = it.next().unwrap_or("");
    if !FUNCS.contains(&func) {
        return None;
    }
    let mut genes: Vec<(String, String)> = Vec::new();
    let mut extra = Vec::new();
    for tok in it {
        let (key, val) = tok.split_once('=').unwrap_or((tok, ""));
        if FOOL_KEYS.contains(&key) && !genes.iter().any(|(k, _)| k == "fool") {
            genes.push(("fool".into(), tok.into()));
        } else if GENES.contains(&key) && key != "fool" && !val.is_empty() {
            genes.push((key.into(), val.into()));
        } else {
            extra.push(tok.to_string());
        }
    }
    Some(Step { func: func.into(), genes: norm(genes), extra })
}

pub type Genome = Vec<Step>;

pub fn key(g: &[Step]) -> String {
    g.iter().map(|s| s.to_string()).collect::<Vec<_>>().join(" → ")
}

pub fn valid(g: &[Step]) -> bool {
    let fakes = g.iter().filter(|s| s.func == "fake").count();
    let terms = g.len() - fakes;
    !g.is_empty() && fakes <= MAX_FAKES && terms <= 1 && (terms == 0 || g[g.len() - 1].func != "fake")
}

/// ^hex_[0-9a-f]{2,512}$
pub fn is_hex_blob(b: &str) -> bool {
    b.strip_prefix("hex_").is_some_and(|h| (2..=512).contains(&h.len()) && h.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')))
}

/// SPACE, где фейки и узоры seqovl — только из blobs (None — без ограничений).
pub fn space_for(blobs: Option<&HashSet<String>>) -> Space {
    let mut sp = Space::full();
    if let Some(blobs) = blobs {
        *sp.genes_mut("fake", "blob") = FAKE_BLOBS.iter().filter(|b| blobs.contains(**b) || is_hex_blob(b)).map(|b| b.to_string()).collect();
        let pats: Vec<String> = PATTERNS.iter().filter(|b| blobs.contains(**b)).map(|b| b.to_string()).collect();
        *sp.genes_mut("multisplit", "seqovl_pattern") = if pats.is_empty() { vec![String::new()] } else { pats };
    }
    sp
}

pub fn blobs_of(g: &[Step]) -> BTreeSet<String> {
    g.iter()
        .flat_map(|s| s.genes.iter())
        .filter(|(k, _)| k == "blob" || k == "seqovl_pattern")
        .map(|(_, v)| v.clone())
        .collect()
}

/// Все фейки варианта есть в blobs.lua, встроены в winws2 или заданы своим содержимым (hex_…).
pub fn genome_ok(g: &[Step], blobs: Option<&HashSet<String>>) -> bool {
    match blobs {
        None => true,
        Some(b) => blobs_of(g).iter().all(|x| b.contains(x) || is_hex_blob(x)),
    }
}

/// --blob=hex_…:0x… для фейков варианта, заданных содержимым.
pub fn inline_blob_args(g: &[Step]) -> Vec<String> {
    blobs_of(g).into_iter().filter(|b| is_hex_blob(b)).map(|b| format!("--blob={b}:0x{}", &b[4..])).collect()
}

pub fn random_step(func: &str, rng: &mut Rng, space: &Space) -> Step {
    let genes = space.genes(func).iter().map(|(name, vals)| (name.to_string(), rng.choice(vals).clone()));
    Step { func: func.into(), genes: norm(genes), extra: Vec::new() }
}

pub fn random_genome(rng: &mut Rng, space: &Space) -> Genome {
    loop {
        let n = *rng.choice(&[0usize, 1, 1, 2]);
        let mut g: Genome = (0..n).map(|_| random_step("fake", rng, space)).collect();
        if rng.float() < 0.85 {
            let f = *rng.choice(&TERMINALS);
            g.push(random_step(f, rng, space));
        }
        if valid(&g) {
            return g;
        }
    }
}

pub fn mutate(g: &[Step], rng: &mut Rng, space: &Space) -> Genome {
    for _ in 0..20 {
        let mut steps: Genome = g.to_vec();
        let op = rng.float();
        let fakes: Vec<usize> = steps.iter().enumerate().filter(|(_, s)| s.func == "fake").map(|(i, _)| i).collect();
        let has_term = steps.last().is_some_and(|s| s.func != "fake");
        if op < 0.55 && !steps.is_empty() {
            // поменять один ген
            let i = rng.below(steps.len());
            let genes = space.genes(&steps[i].func);
            let (name, values) = rng.choice(genes);
            let v = rng.choice(values).clone();
            steps[i] = steps[i].with_gene(name, &v);
        } else if op < 0.7 && fakes.len() < MAX_FAKES {
            // добавить фейк
            let at = rng.below(fakes.len() + 1);
            steps.insert(at, random_step("fake", rng, space));
        } else if op < 0.8 && !fakes.is_empty() {
            // убрать фейк
            let i = *rng.choice(&fakes);
            steps.remove(i);
        } else if op < 0.92 {
            // сменить или добавить разрезатель
            let f = *rng.choice(&TERMINALS);
            let new = random_step(f, rng, space);
            if has_term {
                steps.pop();
            }
            steps.push(new);
        } else if has_term {
            // убрать разрезатель
            steps.pop();
        }
        if valid(&steps) && steps.as_slice() != g {
            return steps;
        }
    }
    g.to_vec()
}

/// Фейки и разрезатель: по этим половинам варианты и скрещиваются.
pub fn halves(g: &[Step]) -> (&[Step], &[Step]) {
    g.split_at(g.iter().take_while(|s| s.func == "fake").count())
}

/// Фейки одного родителя + разрезатель другого.
pub fn crossover(a: &[Step], b: &[Step], rng: &mut Rng) -> Genome {
    let ((fakes_a, cut_a), (fakes_b, cut_b)) = (halves(a), halves(b));
    let mut child = if rng.float() < 0.5 { fakes_a } else { fakes_b }.to_vec();
    child.extend_from_slice(if rng.float() < 0.5 { cut_b } else { cut_a });
    if valid(&child) { child } else { a.to_vec() }
}

/// Чьи половины достались потомку. Вышел точной копией одного из родителей — второй ни при чём.
fn donors(child: &[Step], (a, ga): (usize, &[Step]), (b, gb): (usize, &[Step])) -> Parents {
    if child == ga {
        [a, a]
    } else if child == gb {
        [b, b]
    } else if halves(child).0 == halves(ga).0 {
        [a, b]
    } else {
        [b, a]
    }
}

// ---------- семена из готовых стратегий ----------

/// --lua-desync для ClientHello из профиля с доменами (как «domain tls» у kinlay0).
pub fn tls_chain(args: &[String]) -> Vec<String> {
    let mut profiles: Vec<&[String]> = Vec::new();
    let mut start = 0;
    for (i, a) in args.iter().enumerate() {
        if a == "--new" {
            profiles.push(&args[start..i]);
            start = i + 1;
        }
    }
    profiles.push(&args[start..]);

    fn chain(p: &[String]) -> Vec<String> {
        let mut out = Vec::new();
        let mut on = false;
        for a in p {
            if let Some(v) = a.strip_prefix("--payload=") {
                on = v.split(',').any(|x| x == "tls_client_hello");
            } else if on {
                if let Some(v) = a.strip_prefix("--lua-desync=") {
                    out.push(v.to_string());
                }
            }
        }
        out
    }

    let tls: Vec<&[String]> = profiles
        .into_iter()
        .filter(|p| !chain(p).is_empty() && p.iter().any(|a| a.starts_with("--filter-tcp=") && a.contains("443")))
        .collect();
    let named: Vec<&[String]> = tls.iter().copied().filter(|p| p.iter().any(|a| a.replace('"', "") == "--name=domain tls")).collect();
    let hosted: Vec<&[String]> = tls.iter().copied().filter(|p| p.iter().any(|a| a.starts_with("--hostlist="))).collect();
    let best = named.first().or(hosted.first()).or(tls.first());
    best.map(|p| chain(p)).unwrap_or_default()
}

fn is_ident(s: &str) -> bool {
    let mut b = s.bytes();
    matches!(b.next(), Some(c) if c.is_ascii_alphabetic() || c == b'_') && b.all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

/// Фейки, заданные в самой стратегии: {zero4: hex_00000000}. В разных .bat одно имя бывает с разным содержимым.
pub fn inline_blobs(args: &[String]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for a in args {
        let a = a.replace('"', "");
        let Some(rest) = a.strip_prefix("--blob=") else { continue };
        let Some((name, data)) = rest.split_once(':') else { continue };
        let Some(hex) = data.strip_prefix("0x") else { continue };
        if is_ident(name) && (2..=512).contains(&hex.len()) && hex.bytes().all(|c| c.is_ascii_hexdigit()) {
            out.insert(name.to_string(), format!("hex_{}", hex.to_ascii_lowercase()));
        }
    }
    out
}

fn rename_blobs(step: Step, names: &HashMap<String, String>) -> Step {
    if names.is_empty() {
        return step;
    }
    let genes = step.genes.into_iter().map(|(k, v)| {
        let v = if k == "blob" || k == "seqovl_pattern" { names.get(&v).cloned().unwrap_or(v) } else { v };
        (k, v)
    });
    Step { func: step.func, genes: norm(genes), extra: step.extra }
}

/// Стартовые варианты из TLS-цепочек готовых стратегий набора (те, что целиком из наших генов).
fn seeds_from_args(named_args: impl IntoIterator<Item = (String, Vec<String>)>) -> Vec<(String, Genome)> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for (name, args) in named_args {
        let own = inline_blobs(&args);
        let steps: Option<Genome> = tls_chain(&args).iter().map(|s| parse_step(s).map(|st| rename_blobs(st, &own))).collect();
        let Some(g) = steps else { continue };
        if !g.is_empty() && valid(&g) && seen.insert(key(&g)) {
            out.push((name, g));
        }
    }
    out
}

/// Имя стратегии → её TLS-цепочка (только те, что целиком из наших генов).
pub fn seeds_from(zdir: &Path) -> Vec<(String, Genome)> {
    let gf = zapret::GameFilter::default();
    seeds_from_args(zapret::list_strategies(zdir).into_iter().filter_map(|name| {
        let args = zapret::build_args(zdir, &name, &gf).ok()?;
        Some((name, args))
    }))
}

// ---------- оценка ----------

pub const POP: usize = 16;
pub const ELITE: usize = 4;
/// Сколько раз перепроверить лучшего, прежде чем верить ему.
pub const RETESTS: usize = 3;
pub const NET_WAIT: f64 = 60.0;
const VPN_WAIT: f64 = 3.0;

#[derive(Debug, Clone, PartialEq)]
pub struct Cand {
    pub genome: Genome,
    /// по прогону: балл каждой цели (в порядке целей базовой линии)
    pub evals: Vec<Vec<f64>>,
    pub ms: Vec<u64>,
    /// winws2 не принял аргументы
    pub invalid: bool,
    /// «general (ALT14)» для семян, «мутация», «скрещивание», «случайная»
    pub origin: String,
    pub born: u32,
    /// None — родителей нет (готовая, случайная) или их не записал прежний выпуск
    pub from: Option<Parents>,
}

/// Кто дал фейки и кто — разрезатель: места в пуле. Одно и то же место — мутация одного родителя.
pub type Parents = [usize; 2];

/// Что пишется в origin; у готовых стратегий там их имя.
pub const MUTATION: &str = "мутация";
pub const CROSSING: &str = "скрещивание";
pub const RANDOM: &str = "случайная";
/// С этого начинается имя стратегии из кода друга.
pub const IMPORT: &str = "импорт: ";

impl Cand {
    pub fn new(genome: Genome, origin: &str, born: u32) -> Cand {
        Cand { genome, evals: Vec::new(), ms: Vec::new(), invalid: false, origin: origin.into(), born, from: None }
    }

    /// Балл цели по прогонам. С трёх прогонов — медиана: одна случайная неудача сети (или удача)
    /// не решает, а перепроверенный вариант не проигрывает тому, кому раз повезло.
    pub fn mean(&self, t: usize) -> f64 {
        let mut vals: Vec<f64> = self.evals.iter().map(|e| e.get(t).copied().unwrap_or(0.0)).collect();
        if vals.is_empty() {
            return 0.0;
        }
        if vals.len() >= RETESTS {
            vals.sort_by(|a, b| a.total_cmp(b));
            let n = vals.len();
            return if n % 2 == 1 { vals[n / 2] } else { (vals[n / 2 - 1] + vals[n / 2]) / 2.0 };
        }
        vals.iter().sum::<f64>() / vals.len() as f64
    }

    /// Задержка соединения в среднем по прогонам, мс.
    pub fn delay(&self) -> Option<f64> {
        (!self.ms.is_empty()).then(|| self.ms.iter().sum::<u64>() as f64 / self.ms.len() as f64)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Score {
    pub fitness: f64,
    pub fixed: usize,
    pub broke: usize,
    /// заблокированных, которые открываются хотя бы частично
    pub helped: usize,
}

/// Потолок цели — лучший результат без запрета или у любого кандидата (как scan::grade).
#[derive(Debug, Clone, PartialEq)]
pub struct Grader {
    pub baseline: Vec<f64>,
    pub cap: Vec<f64>,
}

impl Grader {
    pub fn new(baseline: Vec<f64>) -> Grader {
        Grader { cap: baseline.clone(), baseline }
    }

    /// Мерка по всем вариантам поиска.
    pub fn of(baseline: Vec<f64>, pool: &[(String, Cand)]) -> Grader {
        let mut grader = Grader::new(baseline);
        pool.iter().for_each(|(_, c)| grader.see(c));
        grader
    }

    pub fn see(&mut self, c: &Cand) {
        for (t, cap) in self.cap.iter_mut().enumerate() {
            *cap = cap.max(c.mean(t));
        }
    }

    pub fn blocked(&self) -> Vec<usize> {
        (0..self.cap.len()).filter(|&t| self.cap[t] > 0.0 && self.baseline[t] < self.cap[t]).collect()
    }

    pub fn controls(&self) -> Vec<usize> {
        (0..self.cap.len()).filter(|&t| self.cap[t] > 0.0 && self.baseline[t] >= self.cap[t]).collect()
    }

    pub fn score(&self, c: &Cand) -> Score {
        if c.invalid || c.evals.is_empty() {
            return Score { fitness: -1e9, fixed: 0, broke: 0, helped: 0 };
        }
        let part = |t: usize| (c.mean(t) / self.cap[t]).min(1.0);
        let (b, ctl) = (self.blocked(), self.controls());
        let fixed = b.iter().filter(|&&t| part(t) >= 1.0 - 1e-9).count();
        let helped = b.iter().filter(|&&t| part(t) > self.baseline[t] / self.cap[t] + 1e-9).count();
        let broke = ctl.iter().filter(|&&t| part(t) < 1.0 - 1e-9).count();
        // сломать открытое так же плохо, как не починить закрытое; короче лучше при равенстве;
        // задержка соединения — заметный штраф: среди одинаково чинящих выигрывает быстрая
        let fit = b.iter().map(|&t| part(t)).sum::<f64>() - ctl.iter().map(|&t| 1.0 - part(t)).sum::<f64>()
            - 0.02 * c.genome.len() as f64
            - latency_penalty(c.delay().unwrap_or(0.0));
        Score { fitness: py_round(fit, 5), fixed, broke, helped }
    }
}

/// (оценка, место в пуле) всех проверенных, лучшие первыми.
pub fn ranked(pool: &[(String, Cand)], grader: &Grader) -> Vec<(Score, usize)> {
    let tested = pool.iter().enumerate().filter(|(_, (_, c))| !c.evals.is_empty() || c.invalid);
    let mut sc: Vec<(Score, usize)> = tested.map(|(i, (_, c))| (grader.score(c), i)).collect();
    // при равенстве выше тот, кого чаще перепроверяли: ему больше веры
    let trust = |i: usize| pool[i].1.evals.len().min(RETESTS);
    sc.sort_by(|a, b| {
        b.0.fitness.total_cmp(&a.0.fitness).then_with(|| trust(b.1).cmp(&trust(a.1))).then_with(|| pool[a.1].0.cmp(&pool[b.1].0))
    });
    sc
}

// ---------- состояние на диске ----------

/// Словарь JSON с сохранённым порядком ключей (как dict в Python).
#[derive(Debug, Clone, PartialEq)]
pub struct Ordered<V>(pub Vec<(String, V)>);

impl<V> Default for Ordered<V> {
    fn default() -> Self {
        Ordered(Vec::new())
    }
}

impl<V: Serialize> Serialize for Ordered<V> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut m = s.serialize_map(Some(self.0.len()))?;
        for (k, v) in &self.0 {
            m.serialize_entry(k, v)?;
        }
        m.end()
    }
}

impl<'de, V: Deserialize<'de>> Deserialize<'de> for Ordered<V> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V_<V>(std::marker::PhantomData<V>);
        impl<'de, V: Deserialize<'de>> Visitor<'de> for V_<V> {
            type Value = Ordered<V>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("словарь")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<Self::Value, A::Error> {
                let mut out = Vec::new();
                while let Some((k, v)) = a.next_entry::<String, V>()? {
                    match out.iter().position(|(x, _): &(String, V)| *x == k) {
                        Some(i) => out[i].1 = v,
                        None => out.push((k, v)),
                    }
                }
                Ok(Ordered(out))
            }
        }
        d.deserialize_map(V_(std::marker::PhantomData))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PoolEntry {
    pub steps: Vec<String>,
    #[serde(default)]
    pub evals: Vec<BTreeMap<String, f64>>,
    #[serde(default)]
    pub ms: Vec<u64>,
    #[serde(default)]
    pub invalid: bool,
    #[serde(default)]
    pub origin: String,
    #[serde(default)]
    pub born: u32,
    /// места родителей в этом же списке
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<Parents>,
}

/// Варианты из файла. Те, что не проходят keep, в пул не попадают, поэтому места родителей пересчитываются.
fn revive(pool: &Ordered<PoolEntry>, ids: &[String], keep: impl Fn(&[Step]) -> bool) -> Vec<(String, Cand)> {
    let mut place: Vec<Option<usize>> = Vec::with_capacity(pool.0.len());
    let mut out = Vec::with_capacity(pool.0.len());
    for (k, d) in &pool.0 {
        let genome = d.steps.iter().map(|s| parse_step(s)).collect::<Option<Genome>>().filter(|g| keep(g));
        let now = |i: usize| place.get(i).copied().flatten();
        let from = d.from.and_then(|[fakes, cut]| Some([now(fakes)?, now(cut)?]));
        place.push(genome.is_some().then_some(out.len()));
        let Some(genome) = genome else { continue };
        let evals = d.evals.iter().map(|r| aligned(ids, r)).collect();
        out.push((k.clone(), Cand { evals, ms: d.ms.clone(), invalid: d.invalid, from, ..Cand::new(genome, &d.origin, d.born) }));
    }
    out
}

/// Баллы целей в порядке ids.
fn aligned(ids: &[String], res: &BTreeMap<String, f64>) -> Vec<f64> {
    ids.iter().map(|t| res.get(t).copied().unwrap_or(0.0)).collect()
}

/// Поле, которое не разобралось, — None, а не отказ от всего файла.
fn lenient<'de, D: Deserializer<'de>, T: DeserializeOwned>(d: D) -> Result<Option<T>, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value(v).ok())
}

/// data\evolve-state.json (формат Python-версии).
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct State {
    #[serde(default)]
    pub pool: Ordered<PoolEntry>,
    #[serde(default)]
    pub generation: u32,
    #[serde(default)]
    pub history: Vec<Hist>,
    #[serde(default)]
    pub elapsed: f64,
    #[serde(default)]
    pub baseline: Ordered<f64>,
    #[serde(default, deserialize_with = "lenient")]
    pub summary: Option<Summary>,
    /// ms в пуле — задержка TLS-соединения (раньше там было время всей проверки)
    #[serde(default)]
    pub lat: bool,
    /// как мерили задержку (LAT_VERSION); 0 — старый файл
    #[serde(default)]
    pub lat_v: u32,
    /// как считали балл (SCORE_VERSION); 0 — старый файл
    #[serde(default)]
    pub score_v: u32,
    #[serde(default, deserialize_with = "lenient")]
    pub targets: Option<Vec<Target>>,
}

// ---------- движок ----------

/// Версия замера ms в пуле: 1 — задержка curl, медиана по сайтам; 2 — худшее из curl и
/// браузерного ClientHello, второй по медленности сайт. Замеры другой версии не сравнить — перемеряем.
pub const LAT_VERSION: u32 = 2;

/// Версия балла в пуле: 1 — TLS 1.3 проверен и на Windows 10. Прежние выпуски его там не проверяли, и такой
/// поиск начинается заново с лучших вариантов (never_checked_tls13).
pub const SCORE_VERSION: u32 = 1;

/// (балл каждой цели, задержка соединения в мс — scan::slow_ms)
pub type EvalResult = Option<(BTreeMap<String, f64>, u64)>;

/// Что поиск берёт из проверки: сырой балл (не CheckRes::points) и задержку. За сайт, которого не
/// дождался браузер, наказывает latency_penalty — снять ещё и полбалла значило бы посчитать одно и то
/// же дважды, а замеры в сохранённом пуле стали бы несравнимы с новыми.
fn measured(res: BTreeMap<String, CheckRes>) -> (BTreeMap<String, f64>, u64) {
    let ms = scan::slow_ms(res.values().filter_map(|r| r.lat));
    (res.into_iter().map(|(k, r)| (k, r.score)).collect(), ms)
}

/// Всё, что движку нужно от мира, — подменяется в тестах (без сети и winws).
pub struct Params<'a> {
    pub evaluate: Box<dyn FnMut(&[Step]) -> EvalResult + 'a>,
    /// id цели → балл без запрета (порядок целей сохраняется в сводке)
    pub baseline: Vec<(String, f64)>,
    pub seeds: Vec<(String, Genome)>,
    pub deadline: f64,
    /// id → имя цели для сводки
    pub names: BTreeMap<String, String>,
    pub state: Option<State>,
    /// JSON состояния (data\evolve-state.json) после каждого поколения
    pub save: Option<Box<dyn FnMut(&str) -> Res<()> + 'a>>,
    pub net_ok: Option<Box<dyn FnMut() -> bool + 'a>>,
    /// включён VPN, через который открыто всё: любой вариант показался бы идеальным
    pub vpn: Box<dyn FnMut() -> bool + 'a>,
    pub rng: Rng,
    pub now: Box<dyn FnMut() -> f64 + 'a>,
    pub sleep: Box<dyn FnMut(f64) + 'a>,
    pub max_evals: Option<usize>,
    pub stop_when_ideal: bool,
    /// «свои цели» — в код для друга
    pub domains: Vec<String>,
    /// фейки, которые есть в blobs.lua: варианты с другими не создаются и не проверяются
    pub blobs: Option<HashSet<String>>,
    /// цели — пишутся в состояние, чтобы продолжать на тех же
    pub targets: Vec<Target>,
}

impl<'a> Params<'a> {
    /// Настройки по умолчанию: системные часы, без сохранения и проверки сети.
    pub fn new(evaluate: impl FnMut(&[Step]) -> EvalResult + 'a, baseline: Vec<(String, f64)>, deadline: f64) -> Self {
        Params {
            evaluate: Box::new(evaluate),
            baseline,
            seeds: Vec::new(),
            deadline,
            names: BTreeMap::new(),
            state: None,
            save: None,
            net_ok: None,
            vpn: Box::new(|| false),
            rng: Rng::new(),
            now: Box::new(super::now),
            sleep: Box::new(|s| std::thread::sleep(Duration::from_secs_f64(s.max(0.0)))),
            max_evals: None,
            stop_when_ideal: true,
            domains: Vec::new(),
            blobs: None,
            targets: Vec::new(),
        }
    }
}

/// Из-за чего поиск ждёт.
#[derive(Clone, Copy)]
enum Hindrance {
    Vpn,
    Offline,
}

impl Hindrance {
    /// Что сказать, когда поиск встал и когда пошёл дальше.
    fn about(self) -> (&'static str, &'static str) {
        match self {
            Hindrance::Vpn => ("Включён VPN, через него открыто всё. Поиск ждёт, пока вы его выключите", "VPN выключен, продолжаю"),
            Hindrance::Offline => ("Похоже, пропал интернет — жду и проверю этот вариант заново", "Интернет вернулся, продолжаю"),
        }
    }

    /// Через сколько секунд посмотреть снова: VPN видно сразу, а интернет проверяют запросами.
    fn pause(self) -> f64 {
        match self {
            Hindrance::Vpn => VPN_WAIT,
            Hindrance::Offline => NET_WAIT,
        }
    }
}

struct Engine<'a, 'j> {
    job: &'j Job,
    p: Params<'a>,
    space: Space,
    ids: Vec<String>,
    grader: Grader,
    pool: Vec<(String, Cand)>,
    index: HashMap<String, usize>,
    gen: u32,
    started: f64,
    history: Vec<Hist>,
    evals_done: usize,
    t_begin: f64,
    last: Summary,
}

fn today() -> String {
    let (y, m, d, ..) = super::local_time();
    format!("{d:02}.{m:02}.{y}")
}

impl Engine<'_, '_> {
    fn now(&mut self) -> f64 {
        (self.p.now)()
    }

    fn out_of_time(&mut self) -> bool {
        self.job.cancelled() || self.now() >= self.p.deadline || self.p.max_evals.is_some_and(|m| self.evals_done >= m)
    }

    fn insert(&mut self, k: String, c: Cand) {
        match self.index.get(&k) {
            Some(&i) => self.pool[i].1 = c,
            None => {
                self.index.insert(k.clone(), self.pool.len());
                self.pool.push((k, c));
            }
        }
    }

    /// Почему замеру нельзя верить. doubt — он похож на пропавший интернет: проверить и его.
    fn hindrance(&mut self, doubt: bool) -> Option<Hindrance> {
        if (self.p.vpn)() {
            return Some(Hindrance::Vpn);
        }
        let offline = doubt && self.p.net_ok.as_mut().is_some_and(|ok| !ok());
        offline.then_some(Hindrance::Offline)
    }

    fn run_one(&mut self, k: &str) {
        let Some(&i) = self.index.get(k) else { return };
        self.show(i);
        loop {
            let genome = self.pool[i].1.genome.clone();
            let r = (self.p.evaluate)(&genome);
            self.evals_done += 1;
            let Some((res, ms)) = r else {
                self.pool[i].1.invalid = true;
                return;
            };
            // не открылся сайт, который без запрета открывается (или вообще ничего), — прежде чем
            // записать варианту «ломает», убедимся, что это не мигнул интернет
            let ctl = self.grader.controls();
            let vals = aligned(&self.ids, &res);
            let suspicious = !res.values().any(|v| *v != 0.0) || ctl.iter().any(|&t| vals[t] == 0.0);
            let doubt = suspicious && !ctl.is_empty();
            if let Some(first) = self.hindrance(doubt) {
                let (wait, go_on) = first.about();
                self.job.warn(wait);
                while !self.out_of_time() {
                    let Some(now) = self.hindrance(!ctl.is_empty()) else { break };
                    (self.p.sleep)(now.pause());
                }
                if self.out_of_time() {
                    return; // остаётся с прежними оценками, а без них продолжение начнёт с него
                }
                self.job.say(go_on);
                continue;
            }
            let c = &mut self.pool[i].1;
            c.evals.push(vals);
            c.ms.push(ms);
            if c.evals.len() == 1 {
                self.grader.see(&self.pool[i].1);
            } else {
                // перепроверка могла отменить разовую удачу; без новой мерки счёт разошёлся бы с тем, что даст файл
                self.grader = Grader::of(std::mem::take(&mut self.grader.baseline), &self.pool);
            }
            return;
        }
    }

    fn ranked(&self) -> Vec<(Score, usize)> {
        ranked(&self.pool, &self.grader)
    }

    fn name(&self, t: usize) -> String {
        let id = &self.ids[t];
        self.p.names.get(id).cloned().unwrap_or_else(|| id.clone())
    }

    fn summary(&mut self, phase: &str, testing: Option<usize>) -> Summary {
        let r = self.ranked();
        let b = self.grader.blocked();
        let date = today();
        let mut top = Vec::new();
        for (s, i) in r.iter().take(8) {
            let (k, c) = &self.pool[*i];
            if c.invalid {
                continue;
            }
            let steps: Vec<String> = c.genome.iter().map(|x| x.to_string()).collect();
            let code = share_code(&steps, &format!("чинит {} из {}, {date}", s.fixed, b.len()), &self.p.domains);
            top.push(Top {
                key: k.clone(),
                steps,
                fitness: s.fitness,
                fixed: s.fixed,
                helped: s.helped,
                code,
                broke: s.broke,
                evals: c.evals.len(),
                ms: c.delay().map(py_round_int),
                origin: c.origin.clone(),
                born: c.born,
                targets: (0..self.ids.len()).map(|t| (self.ids[t].clone(), py_round(c.mean(t), 2))).collect(),
            });
        }
        let elapsed = py_round(self.now() - self.started, 0);
        let hist_from = self.history.len().saturating_sub(300);
        Summary {
            phase: phase.into(),
            generation: self.gen,
            evaluated: r.len(),
            started: self.started,
            elapsed,
            deadline: self.p.deadline,
            blocked: b.iter().map(|&t| self.name(t)).collect(),
            controls: self.grader.controls().iter().map(|&t| self.name(t)).collect(),
            dead: (0..self.ids.len()).filter(|&t| self.grader.cap[t] == 0.0).map(|t| self.name(t)).collect(),
            blocked_count: b.len(),
            best: top,
            history: self.history[hist_from..].to_vec(),
            tree: Arc::new(Tree { testing, ..Tree::grow(&self.pool, &self.grader, self.gen) }),
        }
    }

    /// Показать окну, что уже найдено и какой вариант проверяется.
    fn show(&mut self, testing: usize) {
        let spent = (self.now() - self.t_begin) / (self.p.deadline - self.t_begin).max(1.0);
        self.job.set_progress(Some(spent.min(0.99)));
        let s = self.summary("running", Some(testing));
        self.job.set_result(Output::Evolve(s));
    }

    /// Записать поиск на диск. О новом поколении окно узнаёт от show, отсюда — только о конце.
    fn persist(&mut self, phase: &str) -> Res<()> {
        self.last = self.summary(phase, None);
        if phase == "done" {
            self.job.set_progress(Some(1.0));
            self.job.set_result(Output::Evolve(self.last.clone()));
        }
        if self.p.save.is_some() {
            let elapsed = self.now() - self.started;
            let text = serde_json::to_string(&StateView { e: self, elapsed })?;
            (self.p.save.as_mut().unwrap())(&text)?;
        }
        Ok(())
    }

    fn ideal_confirmed(&self) -> bool {
        let r = self.ranked();
        let b = self.grader.blocked();
        let Some((s, i)) = r.first() else { return false };
        !b.is_empty() && s.fixed == b.len() && s.broke == 0 && self.pool[*i].1.evals.len() >= RETESTS
    }

    /// Турнир из трёх: лучший (по месту в рейтинге) из случайных родителей. Возвращает его место в пуле.
    fn pick(&mut self, parents: &[String]) -> usize {
        let n = parents.len();
        let k = n.min(3);
        let mut idx: Vec<usize> = (0..n).collect();
        for j in 0..k {
            let r = j + self.p.rng.below(n - j);
            idx.swap(j, r);
        }
        let best = *idx[..k].iter().min().unwrap();
        self.index[&parents[best]]
    }

    /// Потомок: скрещивание двух родителей (через раз ещё и с мутацией) или мутация одного.
    fn child(&mut self, parents: &[String]) -> (Genome, Parents) {
        if self.p.rng.float() < 0.5 && parents.len() > 1 {
            let (a, b) = (self.pick(parents), self.pick(parents));
            let (ga, gb) = (&self.pool[a].1.genome, &self.pool[b].1.genome);
            let g = crossover(ga, gb, &mut self.p.rng);
            let from = donors(&g, (a, ga), (b, gb));
            let g = if self.p.rng.float() < 0.5 { mutate(&g, &mut self.p.rng, &self.space) } else { g };
            (g, from)
        } else {
            let a = self.pick(parents);
            (mutate(&self.pool[a].1.genome, &mut self.p.rng, &self.space), [a, a])
        }
    }

    fn run(&mut self) -> Res<()> {
        // первое поколение: готовые стратегии + случайные
        if self.pool.is_empty() {
            let seeds = std::mem::take(&mut self.p.seeds);
            for (name, g) in &seeds {
                let k = key(g);
                if !self.index.contains_key(&k) {
                    self.insert(k, Cand::new(g.clone(), name, 0));
                }
            }
            while self.pool.len() < POP {
                let g = random_genome(&mut self.p.rng, &self.space);
                let k = key(&g);
                if !self.index.contains_key(&k) {
                    self.insert(k, Cand::new(g, RANDOM, 0));
                }
            }
            self.job.say(format!(
                "Первое поколение: готовых вариантов {}, случайных {}",
                seeds.len(),
                self.pool.len() as i64 - seeds.len() as i64
            ));
        }
        // ещё не проверенные: первое поколение, в том числе недоделанное в прошлый раз
        let new: Vec<String> = self.pool.iter().filter(|(_, c)| c.evals.is_empty() && !c.invalid).map(|(k, _)| k.clone()).collect();
        for (i, k) in new.iter().enumerate() {
            if self.out_of_time() {
                break;
            }
            self.run_one(k);
            if i % 4 == 3 {
                self.persist("first")?;
            }
        }
        if !new.is_empty() {
            self.persist("first")?;
        }

        while !self.out_of_time() {
            if self.p.stop_when_ideal && self.ideal_confirmed() {
                self.job.ok(format!(
                    "Найдена стратегия, которая чинит всё и ничего не ломает, — перепроверена {RETESTS} раза. Останавливаюсь"
                ));
                break;
            }
            self.gen += 1;
            let r: Vec<String> = self.ranked().into_iter().filter(|(_, i)| !self.pool[*i].1.invalid).map(|(_, i)| self.pool[i].0.clone()).collect();
            if r.is_empty() {
                break;
            }
            let elite: Vec<String> = r.iter().take(ELITE).cloned().collect();
            let parents: Vec<String> = r.iter().take(POP).cloned().collect();

            // лучших, пока они мало проверены, — перепроверить: сеть шумит. Без замера задержки
            // (продолжение старого поиска) — тоже: без замера нет и штрафа, медленный обошёл бы быстрых
            for k in &elite {
                let few = self.index.get(k).is_some_and(|&i| {
                    let c = &self.pool[i].1;
                    c.evals.len() < RETESTS || c.ms.is_empty()
                });
                if few && !self.out_of_time() {
                    self.run_one(k);
                }
            }
            let mut born = 0;
            for _ in 0..POP - ELITE {
                if self.out_of_time() {
                    break;
                }
                let mut found = None;
                for _ in 0..30 {
                    let (g, from) = self.child(&parents);
                    if !self.index.contains_key(&key(&g)) && genome_ok(&g, self.p.blobs.as_ref()) {
                        found = Some((g, from));
                        break;
                    }
                }
                let cand = match found {
                    Some((g, from)) => {
                        let origin = if from[0] == from[1] { MUTATION } else { CROSSING };
                        Cand { from: Some(from), ..Cand::new(g, origin, self.gen) }
                    }
                    None => {
                        let g = random_genome(&mut self.p.rng, &self.space);
                        if self.index.contains_key(&key(&g)) {
                            continue;
                        }
                        Cand::new(g, RANDOM, self.gen)
                    }
                };
                let k = key(&cand.genome);
                self.insert(k.clone(), cand);
                self.run_one(&k);
                born += 1;
            }
            let top = self.ranked();
            if let Some((s, i)) = top.first() {
                let t = py_round(self.now() - self.started, 0);
                self.history.push(Hist { gen: self.gen, t, fitness: s.fitness, fixed: s.fixed, broke: s.broke });
                if self.gen % 5 == 0 || self.gen == 1 {
                    self.job.say(format!(
                        "Поколение {}: лучшая чинит {} из {}, ломает {} — {}",
                        self.gen,
                        s.fixed,
                        self.grader.blocked().len(),
                        s.broke,
                        self.pool[*i].0
                    ));
                }
            }
            if born == 0 && !self.out_of_time() {
                self.job.warn("Новых вариантов не осталось");
                break;
            }
            self.persist("running")?;
        }
        self.persist("done")
    }
}

/// Состояние для записи прямо из пула, без копии в памяти.
struct StateView<'e, 'a, 'j> {
    e: &'e Engine<'a, 'j>,
    elapsed: f64,
}

struct PoolView<'e, 'a, 'j>(&'e Engine<'a, 'j>);
struct CandView<'c> {
    c: &'c Cand,
    ids: &'c [String],
}
struct EvalsView<'c>(&'c [Vec<f64>], &'c [String]);
struct RowView<'c>(&'c [f64], &'c [String]);

impl Serialize for StateView<'_, '_, '_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let e = self.e;
        let mut st = s.serialize_struct("State", 10)?;
        st.serialize_field("pool", &PoolView(e))?;
        st.serialize_field("lat", &true)?;
        st.serialize_field("lat_v", &LAT_VERSION)?;
        st.serialize_field("score_v", &SCORE_VERSION)?;
        st.serialize_field("generation", &e.gen)?;
        st.serialize_field("history", &e.history)?;
        st.serialize_field("elapsed", &self.elapsed)?;
        st.serialize_field("baseline", &RowView(&e.grader.baseline, &e.ids))?;
        st.serialize_field("summary", &e.last)?;
        st.serialize_field("targets", &e.p.targets)?;
        st.end()
    }
}

impl Serialize for PoolView<'_, '_, '_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut m = s.serialize_map(Some(self.0.pool.len()))?;
        for (k, c) in &self.0.pool {
            m.serialize_entry(k, &CandView { c, ids: &self.0.ids })?;
        }
        m.end()
    }
}

impl Serialize for CandView<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let c = self.c;
        let steps: Vec<String> = c.genome.iter().map(|x| x.to_string()).collect();
        let mut st = s.serialize_struct("Cand", 6 + usize::from(c.from.is_some()))?;
        st.serialize_field("steps", &steps)?;
        st.serialize_field("evals", &EvalsView(&c.evals, self.ids))?;
        st.serialize_field("ms", &c.ms)?;
        st.serialize_field("invalid", &c.invalid)?;
        st.serialize_field("origin", &c.origin)?;
        st.serialize_field("born", &c.born)?;
        if let Some(from) = &c.from {
            st.serialize_field("from", from)?;
        }
        st.end()
    }
}

impl Serialize for EvalsView<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut seq = s.serialize_seq(Some(self.0.len()))?;
        for row in self.0 {
            seq.serialize_element(&RowView(row, self.1))?;
        }
        seq.end()
    }
}

impl Serialize for RowView<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut m = s.serialize_map(Some(self.0.len()))?;
        for (id, v) in self.1.iter().zip(self.0) {
            m.serialize_entry(id, v)?;
        }
        m.end()
    }
}

/// Крутится до deadline (или max_evals, или job.cancelled()). Возвращает сводку для окна;
/// по ходу она же лежит в job (Output::Evolve).
pub fn evolve(job: &Job, mut p: Params) -> Res<Summary> {
    let space = space_for(p.blobs.as_ref());
    let bad: Vec<String> = p.seeds.iter().filter(|(_, g)| !genome_ok(g, p.blobs.as_ref())).map(|(n, _)| n.clone()).collect();
    if !bad.is_empty() {
        job.warn(format!("Пропускаю стартовые варианты с фейками, которых нет в blobs.lua: {}", bad.join(", ")));
        let blobs = p.blobs.clone();
        p.seeds.retain(|(_, g)| genome_ok(g, blobs.as_ref()));
    }
    let ids: Vec<String> = p.baseline.iter().map(|(k, _)| k.clone()).collect();
    let grader = Grader::new(p.baseline.iter().map(|(_, v)| *v).collect());
    let state = p.state.take();
    let mut e = Engine {
        job,
        p,
        space,
        ids,
        grader,
        pool: Vec::new(),
        index: HashMap::new(),
        gen: 0,
        started: 0.0,
        history: Vec::new(),
        evals_done: 0,
        t_begin: 0.0,
        last: Summary::default(),
    };
    e.started = e.now();
    if let Some(st) = state {
        // продолжаем прошлый запуск; ms, измеренные по-старому, с новыми не сравнить — перемерим
        let old_ms = !st.lat || st.lat_v < LAT_VERSION;
        let blobs = e.p.blobs.clone();
        for (k, c) in revive(&st.pool, &e.ids, |g| genome_ok(g, blobs.as_ref())) {
            e.insert(k, if old_ms { Cand { ms: Vec::new(), ..c } } else { c });
        }
        e.gen = st.generation;
        e.history = st.history;
        e.started = e.now() - st.elapsed;
        job.say(format!("Продолжаю: поколение {}, проверено {} вариантов", e.gen, e.pool.len()));
    }
    e.grader = Grader::of(std::mem::take(&mut e.grader.baseline), &e.pool);
    e.t_begin = e.now();
    e.run()?;
    Ok(e.last)
}

// ---------- настоящий запуск ----------

fn state_file_in(dir: &Path) -> PathBuf {
    dir.join("evolve-state.json")
}

fn imports_file_in(dir: &Path) -> PathBuf {
    dir.join("evolve-imports.json")
}

fn load_state_from(path: &Path) -> Option<State> {
    serde_json::from_str(&settings::read_text(path).ok()?).ok()
}

/// Поиск прежнего выпуска на Windows 10: по TLS 1.3 он не проверил ничего, а закрытому сайту за это давал часть
/// балла, и с нынешними его оценки не сравнить. Узнаём по контрольным сайтам: на Windows 11 они хоть раз да набрали
/// целый балл, на Windows 10 не могли.
fn never_checked_tls13(st: &State) -> bool {
    let evals = st.pool.0.iter().flat_map(|(_, c)| &c.evals).flatten();
    let all = st.baseline.0.iter().map(|(k, v)| (k, v)).chain(evals);
    let top = all.filter(|(k, _)| CONTROLS.iter().any(|(id, _)| k.as_str() == *id)).map(|(_, v)| *v).fold(0.0, f64::max);
    st.score_v < SCORE_VERSION && top > 0.0 && top < 1.0
}

/// Лучшие варианты поиска — первое поколение для нового.
fn leaders(st: &State) -> Vec<(String, Genome)> {
    let best = st.summary.iter().flat_map(|s| &s.best);
    best.filter_map(|t| Some((t.origin.clone(), t.steps.iter().map(|s| parse_step(s)).collect::<Option<Genome>>()?))).collect()
}

/// Без запрета (base) открывается больше половины того, что чинил поиск: включён VPN, и такой замер затёр бы
/// хороший поиск пустым.
fn open_without_zapret(st: &State, base: &BTreeMap<String, CheckRes>) -> bool {
    let evals = || st.pool.0.iter().flat_map(|(_, c)| &c.evals);
    let fixed = st.baseline.0.iter().filter(|(k, v)| evals().any(|e| e.get(k).is_some_and(|x| x > v)));
    let (open, shut): (Vec<_>, Vec<_>) = fixed.partition(|(k, _)| base.get(k).is_some_and(|r| r.points() > 0.0));
    open.len() > shut.len()
}

pub fn load_state() -> Option<State> {
    load_state_from(&state_file_in(&settings::data_dir()))
}

/// Итог сохранённого поиска вместе с родословной.
pub fn last_of(st: &State) -> Option<Summary> {
    let (pool, grader) = revived(st);
    let tree = Tree::grow(&pool, &grader, st.generation);
    Some(Summary { tree: Arc::new(tree), ..st.summary.clone()? })
}

/// Сохранены и цели — поиск можно продолжить.
pub fn can_resume(st: &State) -> bool {
    st.targets.as_ref().is_some_and(|t| !t.is_empty())
}

fn saved_candidate_in(dir: &Path, key: &str) -> Option<(Vec<String>, Vec<String>)> {
    let st = load_state_from(&state_file_in(dir))?;
    let steps = st.pool.0.into_iter().find(|(k, _)| k == key)?.1.steps;
    Some((steps, custom_domains(&st.targets.unwrap_or_default())))
}

/// Сколько приёмов берём про запас. Каждый следующий ждёт ещё двух неудач, поэтому длинная очередь бесполезна.
const SPARES: usize = 2;

/// Обманы, из-за которых фейк не принимает сам сайт. Научится провайдер узнавать обман — не помогут все приёмы с ним.
fn fools(g: &[Step]) -> BTreeSet<&str> {
    g.iter().filter_map(|s| s.get("fool").split('=').next()).filter(|f| !f.is_empty()).collect()
}

/// Из чего собран приём: есть ли в нём фейк и чем режется пакет.
fn parts(g: &[Step]) -> BTreeSet<&str> {
    let of = |s: &Step| if s.func == "fake" || !s.get("fool").is_empty() { Some("fake") } else { None };
    g.iter().flat_map(|s| [of(s), Some(s.func.as_str())]).flatten().collect()
}

/// Насколько приёмы похожи: общий обман весит вдвое.
fn alike(a: &[Step], b: &[Step]) -> usize {
    2 * fools(a).intersection(&fools(b)).count() + parts(a).intersection(&parts(b)).count()
}

/// Держатся на разном: перестанет работать один — у другого есть шанс.
fn apart(a: &[Step], b: &[Step]) -> bool {
    fools(a).is_disjoint(&fools(b)) && (fools(a), parts(a)) != (fools(b), parts(b))
}

/// Варианты сохранённого поиска, в том числе ещё не проверенные, и мерка к ним.
fn revived(st: &State) -> (Vec<(String, Cand)>, Grader) {
    let ids: Vec<String> = st.baseline.0.iter().map(|(id, _)| id.clone()).collect();
    let pool = revive(&st.pool, &ids, |_| true);
    let grader = Grader::of(st.baseline.0.iter().map(|(_, v)| *v).collect(), &pool);
    (pool, grader)
}

/// Приёмы про запас к выбранному варианту, из того же поиска. Первым — кто открывает то, что ему не открыть, потом —
/// самые непохожие: если провайдер научится узнавать выбранный, их он не заметит.
fn spares(st: &State, key: &str) -> Vec<Vec<String>> {
    let (mut pool, grader) = revived(st);
    pool.retain(|(_, c)| !c.invalid && !c.evals.is_empty());
    let blocked = grader.blocked();
    let opens = |c: &Cand| -> HashSet<usize> { blocked.iter().copied().filter(|&t| c.mean(t) >= grader.cap[t] - 1e-9).collect() };
    let Some((_, main)) = pool.iter().find(|(k, _)| k == key) else { return Vec::new() };
    let mut open = opens(main);
    let enough = open.len().div_ceil(2);
    let mut taken = vec![main];
    while taken.len() <= SPARES {
        // место кандидата в очереди; None — в запас не годится
        let rank = |c: &Cand| {
            let (score, mine) = (grader.score(c), opens(c));
            let new = mine.difference(&open).count();
            // одна цель могла открыться и случайно, ради неё похожий приём не берём
            let gain = if new > 1 { new } else { 0 };
            let other = mine.len() >= enough && taken.iter().all(|t| apart(&t.genome, &c.genome));
            let same = taken.iter().map(|t| alike(&t.genome, &c.genome)).max().unwrap_or(0);
            let fitness = (score.fitness * 1e5).round() as i64;
            (score.broke == 0 && (gain > 0 || other)).then_some((gain, std::cmp::Reverse(same), new, fitness))
        };
        let next = pool.iter().filter_map(|(_, c)| Some((rank(c)?, c))).max_by_key(|(r, _)| *r);
        let Some((_, c)) = next else { break };
        open.extend(opens(c));
        taken.push(c);
    }
    taken[1..].iter().map(|c| c.genome.iter().map(|s| s.to_string()).collect()).collect()
}

/// Приёмы про запас к найденному варианту.
pub fn saved_spares(key: &str) -> Vec<Vec<String>> {
    load_state().map(|st| spares(&st, key)).unwrap_or_default()
}

/// Шаги найденного варианта из сохранённого состояния и домены «своих целей» того запуска.
pub fn saved_candidate(key: &str) -> Option<(Vec<String>, Vec<String>)> {
    saved_candidate_in(&settings::data_dir(), key)
}

/// Эволюции нужен установленный набор kinlay0 (его lua и фейки).
pub fn kinlay0_ready(zdir: &Path) -> bool {
    zapret::kinlay0_dir(zdir).is_some_and(|k| zapret::winws_exe(&k).is_file())
}

fn kinlay0(zdir: &Path) -> Res<PathBuf> {
    match zapret::kinlay0_dir(zdir) {
        Some(k) if zapret::winws_exe(&k).is_file() => Ok(k),
        _ => bail!("эволюции нужен набор стратегий kinlay0 — установите его во вкладке «Обновления»"),
    }
}

/// Имена фейков из lua/blobs.lua набора (только те, чей .bin лежит в bin) и встроенные в winws2.
pub fn available_blobs(kdir: &Path) -> HashSet<String> {
    let mut out: HashSet<String> = BUILTIN_BLOBS.iter().map(|s| s.to_string()).collect();
    if let Ok(text) = settings::read_text(&kdir.join("lua").join("blobs.lua")) {
        for (name, file) in text.lines().filter_map(zapret::blob_entry) {
            if kdir.join("bin").join(file).is_file() {
                out.insert(name.to_string());
            }
        }
    }
    out
}

/// Отдельный winws2 только для TLS на 443: на время проверки — ко всем сайтам, без списков.
pub fn probe_args(zdir: &Path, g: &[Step]) -> Vec<String> {
    let lua = format!("{}\\lua\\", zdir.to_string_lossy().trim_end_matches(['\\', '/']));
    let mut args: Vec<String> = ["--chdir", "--wf-tcp-empty=0", "--wf-tcp-in=443", "--wf-tcp-out=443"].iter().map(|s| s.to_string()).collect();
    for f in ["zapret-lib.lua", "zapret-antidpi.lua", "blobs.lua"] {
        args.push(format!("--lua-init=@{lua}{f}"));
    }
    args.extend(inline_blob_args(g));
    args.push("--filter-tcp=443".into());
    args.push("--payload=tls_client_hello".into());
    args.extend(g.iter().map(|s| format!("--lua-desync={s}")));
    args
}

/// Контрольные сайты, если среди выбранных целей нет ни одной открытой: по ним видно «сломала» и «нет сети».
pub const CONTROLS: [(&str, &str); 2] = [("ctl-ya", "ya.ru"), ("ctl-vk", "vk.com")];

/// Настоящий запуск. targets игнорируются при resume (берутся из состояния). Сводка — в job по ходу.
pub fn run_evolve(job: &Job, zdir: &Path, targets: Vec<Target>, hours: f64, resume: bool) -> Res<Summary> {
    let kdir = kinlay0(zdir)?; // winws2.exe и lua набора kinlay0; списки и цели — из основной папки
    let curl = winutil::curl_path();
    if !curl.exists() {
        bail!("нет {}", curl.display());
    }
    let data = settings::data_dir();
    let mut state = if resume { load_state_from(&state_file_in(&data)) } else { None };
    if resume && state.is_none() {
        bail!("нечего продолжать — прошлого запуска нет");
    }
    let mut targets = match state.as_ref().and_then(|s| s.targets.clone()).filter(|t| !t.is_empty()) {
        Some(t) => t, // продолжаем на тех же целях, иначе оценки несравнимы
        None => targets,
    };
    targets.retain(|t| t.kind == "url" || t.kind == "dpi"); // игровые IP по TLS не проверить
    for (id, host) in CONTROLS {
        if !targets.iter().any(|t| t.id == id) {
            let mut t = scan::target(id, host, "url", "Контроль");
            t.url = Some(format!("https://{host}"));
            t.about = Some("Контрольный сайт".into());
            targets.push(t);
        }
    }
    let names: BTreeMap<String, String> = targets.iter().map(|t| (t.id.clone(), t.name.clone())).collect();
    let deadline = super::now() + hours * 3600.0;
    let control_targets: Vec<Target> = targets.iter().filter(|t| t.group == "Контроль").cloned().collect();
    // оценки из такого поиска не годятся: начинаем заново с его лучших вариантов
    let old = state.take_if(|st| never_checked_tls13(st));

    let payload = scan::make_payload()?;
    let _awake = winutil::keep_awake();
    let log = job.logger();
    split::ensure_user_lists(zdir);
    let out = suspend::suspended(zdir, &log, None, false, |was| {
        job.say(format!(
            "Служба: {} — на время эволюции остановлена, потом вернётся",
            was.service.as_deref().unwrap_or("не установлена")
        ));
        job.say("Прогон без запрета — что заблокировано");
        let base = scan::check_all(&targets, &payload);
        if !control_targets.iter().any(|t| base.get(&t.id).is_some_and(|r| r.score > 0.0)) {
            bail!("без запрета не открываются даже ya.ru и vk.com — похоже, нет интернета");
        }
        if state.as_ref().or(old.as_ref()).is_some_and(|st| open_without_zapret(st, &base)) {
            bail!("без запрета открывается почти всё, что чинил прошлый поиск: похоже, включён VPN. Выключите его и продолжите поиск");
        }
        let baseline: Vec<(String, f64)> = match &state {
            Some(st) => st.baseline.0.clone(), // с новой меркой прежние оценки были бы несравнимы
            None => targets.iter().filter_map(|t| base.get(&t.id).map(|r| (t.id.clone(), r.score))).collect(),
        };
        let blocked: Vec<String> =
            baseline.iter().filter(|(_, s)| *s < 1.0).map(|(t, _)| names.get(t).cloned().unwrap_or_else(|| t.clone())).collect();
        if blocked.is_empty() {
            bail!("без запрета все цели открываются — чинить нечего. Добавьте заблокированный сайт");
        }
        job.say(format!("Не открывается без запрета: {}", blocked.join(", ")));
        let mut seeds = old.as_ref().map(leaders).unwrap_or_default();
        if !seeds.is_empty() {
            job.say(format!(
                "Прошлый поиск не проверял TLS 1.3: на Windows 10 прежние выпуски этого не умели. Начинаю заново с его лучших вариантов: {}",
                seeds.len()
            ));
        } else if state.is_none() {
            // чужие — первыми
            for s in load_imports() {
                let g: Option<Genome> = s.steps.iter().map(|x| parse_step(x)).collect();
                if let Some(g) = g.filter(|g| !g.is_empty() && valid(g)) {
                    let label = if s.note.is_empty() { scan::head(&s.code, 24).to_string() } else { s.note.clone() };
                    let name = format!("{IMPORT}{label}");
                    match seeds.iter().position(|(n, _)| *n == name) {
                        Some(i) => seeds[i].1 = g,
                        None => seeds.push((name, g)),
                    }
                }
            }
            if !seeds.is_empty() {
                job.say(format!("Чужие конфиги в стартовом поколении: {}", seeds.len()));
            }
            for (n, g) in seeds_from(zdir) {
                if !seeds.iter().any(|(m, _)| *m == n) {
                    seeds.push((n, g));
                }
            }
        }
        let (_, _, _, h, m) = super::local_from_unix(deadline);
        job.say(format!("Ищу до {h:02}:{m:02}. Компьютер не уснёт, пока идёт поиск"));

        let p_ref = payload.as_path();
        let k_ref = kdir.as_path();
        let t_ref = &targets;
        let c_ref = &control_targets;
        let file = state_file_in(&data);
        let mut p = Params::new(
            move |g: &[Step]| -> EvalResult {
                let mut proc = None;
                for attempt in 0..3 {
                    // сбой запуска бывает и случайным (драйвер не успел выгрузиться)
                    match scan::launch(k_ref, &probe_args(k_ref, g)) {
                        Ok(p) => {
                            proc = Some(p);
                            break;
                        }
                        Err(_) => {
                            scan::stop_winws(None);
                            std::thread::sleep(Duration::from_secs_f64(1.5 * (attempt + 1) as f64));
                        }
                    }
                }
                let proc = proc?; // трижды не запустился — winws2 не принимает эти аргументы
                let res = scan::check_all(t_ref, p_ref);
                scan::stop_winws(Some(proc));
                Some(measured(res))
            },
            baseline,
            deadline,
        );
        p.seeds = seeds;
        p.names = names.clone();
        p.state = state.take();
        // winws2 уже остановлен — проверяем голый интернет
        p.net_ok = Some(Box::new(move || scan::check_all(c_ref, p_ref).values().any(|r| r.score > 0.0)));
        p.vpn = Box::new(|| Scene::now().opened_by_vpn());
        p.save = Some(Box::new(move |text: &str| settings::write_text_atomic(&file, text)));
        p.domains = custom_domains(&targets);
        p.blobs = Some(available_blobs(&kdir));
        p.targets = targets.clone();
        evolve(job, p)
    });
    let _ = std::fs::remove_file(&payload);
    out
}

// ---------- обмен найденным ----------
//
// Код — читаемая строка, чтобы перед вставкой было видно, что внутри:
//     pipo:v1:fake:blob=tls_google:tcp_md5|multisplit:pos=midsld#чинит 6 из 6, Ростелеком
// Внутри только шаги из нашего набора генов и безопасные для cmd символы — проверяет parse_code.

pub const CODE_PREFIX: &str = "pipo:v1:";

/// [A-Za-z0-9_.:=,+-]+
fn safe_step(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric() || b"_.:=,+-".contains(&c))
}

pub fn share_code(steps: &[String], note: &str, domains: &[String]) -> String {
    // re.sub(r"[\r\n#]+", " ", note).strip()[:80]
    let mut clean = String::with_capacity(note.len());
    let mut in_run = false;
    for ch in note.chars() {
        if matches!(ch, '\r' | '\n' | '#') {
            if !in_run {
                clean.push(' ');
            }
            in_run = true;
        } else {
            clean.push(ch);
            in_run = false;
        }
    }
    let note = scan::head(clean.trim(), 80);
    let dom = if domains.is_empty() { String::new() } else { format!(";d={}", domains.join(",")) };
    let tail = if note.is_empty() { String::new() } else { format!("#{note}") };
    format!("{CODE_PREFIX}{}{dom}{tail}", steps.join("|"))
}

/// Только знакомые функции, допустимая цепочка и безопасные символы.
pub fn check_steps(steps: &[String]) -> Res<()> {
    if steps.is_empty() {
        bail!("в коде нет ни одного шага");
    }
    let mut g = Vec::with_capacity(steps.len());
    for s in steps {
        match parse_step(s) {
            Some(st) if safe_step(s) => g.push(st),
            _ => bail!("незнакомый или небезопасный шаг: {}", scan::head(s, 60)),
        }
    }
    if !valid(&g) {
        bail!("цепочка не годится: не больше двух фейков и один разрезатель в конце");
    }
    Ok(())
}

/// Разбор кода с подменяемой нормализацией доменов (split::normalize).
fn parse_code_with(text: &str, normalize: &dyn Fn(&str) -> Res<(String, String)>) -> Res<Shared> {
    let mut s = text.trim();
    if s.get(..CODE_PREFIX.len()).is_some_and(|p| p.eq_ignore_ascii_case(CODE_PREFIX)) {
        s = &s[CODE_PREFIX.len()..];
    }
    let (s, note) = s.split_once('#').unwrap_or((s, ""));
    let (s, dom) = s.split_once(";d=").unwrap_or((s, ""));
    let steps: Vec<String> = s
        .replace('→', "|")
        .replace("->", "|")
        .replace('\n', "|")
        .split('|')
        .map(str::trim)
        .filter(|x| !x.is_empty())
        .map(str::to_string)
        .collect();
    let mut domains: Vec<String> = Vec::new();
    for d in dom.split(',').map(str::trim).filter(|x| !x.is_empty()) {
        let (kind, value) = normalize(d).map_err(|_| Error(format!("в коде странный домен: {}", scan::head(d, 60))))?;
        if kind != "domain" {
            bail!("в коде не домен: {}", scan::head(d, 60));
        }
        if !domains.contains(&value) {
            domains.push(value);
        }
    }
    domains.truncate(20);
    check_steps(&steps)?;
    Ok(Shared { steps, domains, note: scan::head(note.trim(), 80).to_string() })
}

/// Код от друга → Shared (проверка шагов и доменов). Понимает и голую цепочку «шаг → шаг».
pub fn parse_code(text: &str) -> Res<Shared> {
    parse_code_with(text, &split::normalize)
}

fn load_imports_from(path: &Path) -> Vec<Import> {
    let Some(data) = settings::read_text(path).ok().and_then(|t| serde_json::from_str::<Vec<serde_json::Value>>(&t).ok()) else {
        return Vec::new();
    };
    data.into_iter()
        .filter(|d| d.get("steps").is_some_and(|s| s.is_array()))
        .filter_map(|d| serde_json::from_value(d).ok())
        .collect()
}

fn add_import_in(path: &Path, code: &str, normalize: &dyn Fn(&str) -> Res<(String, String)>) -> Res<Import> {
    let sh = parse_code_with(code, normalize)?;
    let mut items: Vec<Import> = load_imports_from(path).into_iter().filter(|d| d.steps != sh.steps).collect();
    let item = Import { code: share_code(&sh.steps, &sh.note, &sh.domains), steps: sh.steps, note: sh.note, added: super::now() };
    items.push(item.clone());
    settings::write_text_atomic(path, &serde_json::to_string(&items)?)?;
    Ok(item)
}

pub fn load_imports() -> Vec<Import> {
    load_imports_from(&imports_file_in(&settings::data_dir()))
}

pub fn add_import(code: &str) -> Res<Import> {
    add_import_in(&imports_file_in(&settings::data_dir()), code, &split::normalize)
}

pub fn clear_imports() {
    let _ = std::fs::remove_file(imports_file_in(&settings::data_dir()));
}

/// Домены «своих целей»: стратегия из списков их не знает — при применении они идут в сплит через запрет.
pub fn custom_domains(targets: &[Target]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in targets {
        if t.group != "Свои" {
            continue;
        }
        if let Some(h) = t.url.as_deref().and_then(scan::url_hostname) {
            if !out.contains(&h) {
                out.push(h);
            }
        }
    }
    out
}

// ---------- найденное — в .bat ----------

/// Строка .bat, по которой стратегию потом узнают: приёмы шагами, за первым те, что про запас.
const ABOUT: &str = ":: Создано Пипо Алексеем (эволюция стратегий): ";
const SPARE_MARK: &str = "; про запас: ";

// По образцу general (SIMPLE FAKE) сборки kinlay0: QUIC, Discord и игры — как там,
// а для TLS (YouTube, домены из списков, IP из ipset) — найденная цепочка.
const TEMPLATE: &str = r##"@echo off
chcp 65001 > nul
:: 65001 - UTF-8
:: Создано Пипо Алексеем (эволюция стратегий): {about}

cd /d "%~dp0"
call service.bat status_zapret
call service.bat load_game_filter
call service.bat load_user_lists
echo:

set "BIN=%~dp0bin\"
set "LISTS=..\lists\"
set "LUA=..\lua\"
cd /d "%BIN%"

start "zapret: %~n0" /min "%BIN%winws2.exe" --wf-tcp-empty=0 --ctrack-disable=0 ^
--wf-tcp-in=80,443,2053,2083,2087,2096,8443,%GameFilterTCP% --wf-udp-in=443,19294-19344,50000-50100,%GameFilterUDP% ^
--wf-tcp-out=80,443,2053,2083,2087,2096,8443,%GameFilterTCP% --wf-udp-out=443,19294-19344,50000-50100,%GameFilterUDP% ^
--lua-init=@"%LUA%zapret-lib.lua" ^
--lua-init=@"%LUA%zapret-antidpi.lua" ^
--lua-init=@"%LUA%zapret-auto.lua" ^
--lua-init=@"%LUA%blobs.lua" ^
{blobs}--name="domain quic" --filter-udp=443 --hostlist="%LISTS%list-general.txt" --hostlist="%LISTS%list-general-user.txt" --hostlist-exclude="%LISTS%list-exclude.txt" --hostlist-exclude="%LISTS%list-exclude-user.txt" --ipset-exclude="%LISTS%ipset-exclude.txt" --ipset-exclude="%LISTS%ipset-exclude-user.txt" --payload=quic_initial --lua-desync=fake:blob=quic_google:repeats=6 --new ^
--name="discord voice" --filter-udp=19294-19344,50000-50100 --filter-l7=discord,stun --payload=discord_ip_discovery,stun --lua-desync=fake:blob=ACTIVE_DISCORD:repeats=6 --new ^
--name="discord media" --filter-tcp=2053,2083,2087,2096,8443 --hostlist-domains=discord.media --payload=tls_client_hello --lua-desync=fake:blob=tls_google:repeats=6:tcp_ts=-600000 --new ^
--name="youtube" --filter-tcp=443 --hostlist="%LISTS%list-google.txt" --payload=tls_client_hello {tls} --new ^
--name="domain tls" --filter-tcp=80,443 --hostlist="%LISTS%list-general.txt" --hostlist="%LISTS%list-general-user.txt" --hostlist-exclude="%LISTS%list-exclude.txt" --hostlist-exclude="%LISTS%list-exclude-user.txt" --ipset-exclude="%LISTS%ipset-exclude.txt" --ipset-exclude="%LISTS%ipset-exclude-user.txt" --payload=tls_client_hello {tls} --payload=http_req --lua-desync=fake:blob=tls_teamspeak:repeats=6:tcp_ts=-600000 --lua-desync=multisplit:pos=2 --new ^
--name="ip quic" --filter-udp=443 --ipset="%LISTS%ipset-all.txt" --hostlist-exclude="%LISTS%list-exclude.txt" --hostlist-exclude="%LISTS%list-exclude-user.txt" --ipset-exclude="%LISTS%ipset-exclude.txt" --ipset-exclude="%LISTS%ipset-exclude-user.txt" --payload=quic_initial --lua-desync=fake:blob=quic_google:repeats=6 --new ^
--name="ip tls" --filter-tcp=80,443,8443 --ipset="%LISTS%ipset-all.txt" --hostlist-exclude="%LISTS%list-exclude.txt" --hostlist-exclude="%LISTS%list-exclude-user.txt" --ipset-exclude="%LISTS%ipset-exclude.txt" --ipset-exclude="%LISTS%ipset-exclude-user.txt" --payload=tls_client_hello {tls} --payload=http_req --lua-desync=fake:blob=tls_teamspeak:repeats=6:tcp_ts=-600000 --lua-desync=multisplit:pos=2 --new ^
--name="gamefiltertcp" --filter-tcp=%GameFilterTCP% --ipset="%LISTS%ipset-all.txt" --ipset-exclude="%LISTS%ipset-exclude.txt" --ipset-exclude="%LISTS%ipset-exclude-user.txt" --out-range=-n4 --payload=tls_client_hello,unknown --lua-desync=fake:blob=tls_google:repeats=6:tcp_ts=-600000:payload=tls_client_hello,unknown --new ^
--name="gamefilterudp" --filter-udp=%GameFilterUDP% --ipset="%LISTS%ipset-all.txt" --ipset-exclude="%LISTS%ipset-exclude.txt" --ipset-exclude="%LISTS%ipset-exclude-user.txt" --out-range=-n3 --payload=all --lua-desync=fake:blob=ACTIVE_GAME:repeats=12:payload=all
"##;

/// Текст .bat (LF). Приём один — байт-в-байт как render_bat в Python. Несколько — первый главный, остальные про запас:
/// не открылся сайт дважды подряд — winws2 сам берёт для него следующий.
pub fn render_bat(chains: &[Vec<String>]) -> String {
    let desync = |steps: &[String], tag: &str| steps.iter().map(|s| format!("--lua-desync={s}{tag}")).collect::<Vec<_>>().join(" ");
    let text = match chains {
        [one] => TEMPLATE.replace("{tls}", &desync(one, "")),
        many => {
            let turns: Vec<String> = many.iter().enumerate().map(|(i, c)| desync(c, &format!(":strategy={}", i + 1))).collect();
            TEMPLATE.lines().map(|l| in_turn(l, &turns.join(" ")) + "\n").collect()
        }
    };
    // фейки, заданные содержимым, — глобальными опциями рядом с lua-init, как в .bat Flowseal
    let parsed: Genome = chains.iter().flatten().filter_map(|x| parse_step(x)).collect();
    let blobs: String = inline_blob_args(&parsed).iter().map(|a| format!("{a} ^\n")).collect();
    let about: Vec<String> = chains.iter().map(|c| c.join(" → ")).collect();
    text.replace("{blobs}", &blobs).replace("{about}", &about.join(SPARE_MARK))
}

/// Профиль шаблона, в котором TLS идёт по приёмам по очереди. Настройки circular — как в general (CIRCULAR) сборки
/// kinlay0. Обычный HTTP — отдельным профилем: его неудачи приёмов TLS менять не должны.
fn in_turn(line: &str, turns: &str) -> String {
    let Some((head, http)) = line.split_once("--payload=tls_client_hello {tls}") else { return line.into() };
    let key = if head.contains("youtube") { "yt" } else if head.contains("domain tls") { "gen" } else { "ip" };
    let circular = format!("--in-range=-s34228 --out-range=-s34228 --payload=all --lua-desync=circular:key={key}:nld=2:fails=2:time=120:retrans=2:reset");
    let tls = format!("{}{circular} --payload=tls_client_hello {turns}", head.replace("--filter-tcp=80,", "--filter-tcp="));
    if !http.contains("--payload=http_req") {
        return tls + http;
    }
    let (ports, rest) = head.split_once("--filter-tcp=").and_then(|(n, r)| Some((n, r.split_once(' ')?.1))).unwrap_or((head, ""));
    format!("{tls} --new ^\n{}--filter-tcp=80 {rest}{}", ports.replace(" tls\"", " http\""), http.trim_start())
}

/// "general (PIPO EVO 12)" → 12.
fn evo_number(stem: &str) -> Option<u64> {
    let n = stem.strip_prefix("general (PIPO EVO ")?.strip_suffix(')')?;
    (!n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())).then(|| n.parse().ok()).flatten()
}

/// Стратегии, которые «Эволюция» сохранила в этот набор: имя без пометки и приёмы, первый главный.
pub fn found(kdir: &Path) -> Vec<(String, Vec<Vec<String>>)> {
    let names = std::fs::read_dir(kdir).into_iter().flatten().flatten().filter_map(|e| Some(e.file_name().to_str()?.strip_suffix(".bat")?.to_owned()));
    let mut names: Vec<(u64, String)> = names.filter_map(|n| Some((evo_number(&n)?, n))).collect();
    names.sort();
    let tricks = |name: &str| {
        let text = settings::read_text(&kdir.join(format!("{name}.bat"))).ok()?;
        let about = text.lines().find_map(|l| l.strip_prefix(ABOUT))?;
        let chains: Vec<Vec<String>> = about.split(SPARE_MARK).map(|c| c.split(" → ").map(|s| s.trim().to_owned()).collect()).collect();
        chains.iter().all(|c| check_steps(c).is_ok()).then_some(chains)
    };
    names.into_iter().filter_map(|(_, n)| tricks(&n).map(|t| (n, t))).collect()
}

/// Записать стратегию с другого компьютера в набор kdir. → её имя здесь.
pub fn save_found(kdir: &Path, chains: &[Vec<String>]) -> Res<String> {
    if chains.is_empty() || chains.len() > 8 {
        bail!("в ней нет ни одного приёма или их слишком много");
    }
    save_bat_in(kdir, chains)
}

fn save_bat_in(kdir: &Path, chains: &[Vec<String>]) -> Res<String> {
    // имена фейков — как в blobs.lua этого набора
    let text = zapret::fix_bat_blobs(kdir, &render_bat(chains));
    let mut nums = Vec::new();
    if let Ok(rd) = std::fs::read_dir(kdir) {
        for entry in rd.flatten() {
            let path = entry.path();
            if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("bat")) {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else { continue };
            let Some(n) = evo_number(stem) else { continue };
            nums.push(n);
            // как read_text в Python: переводы строк — \n
            if let Ok(old) = std::fs::read(&path).map(String::from_utf8) {
                if old.is_ok_and(|o| zapret::fix_bat_blobs(kdir, &o.replace("\r\n", "\n").replace('\r', "\n")) == text) {
                    return Ok(format!("{stem}{}", zapret::KINLAY_TAG));
                }
            }
        }
    }
    for steps in chains {
        check_steps(steps)?; // только знакомые функции и безопасные для cmd символы: без кавычек, %, ^, & и пробелов
    }
    if chains.len() > 1 && !zapret::has_lua_function(&kdir.join("lua").join("zapret-auto.lua"), "circular") {
        bail!("этот набор kinlay0 не умеет менять приёмы — обновите его или примените стратегию без запасных");
    }
    let have = available_blobs(kdir);
    let parsed: Genome = chains.iter().flatten().filter_map(|x| parse_step(x)).collect();
    let missing: Vec<String> = blobs_of(&parsed).into_iter().filter(|b| !have.contains(b) && !is_hex_blob(b)).collect();
    if !missing.is_empty() {
        bail!("в blobs.lua набора kinlay0 нет фейков: {} — стратегия не заработает", missing.join(", "));
    }
    let name = format!("general (PIPO EVO {})", nums.iter().max().copied().unwrap_or(0) + 1);
    // CRLF, как у .bat сборки: cmd с одними LF ненадёжен. Через временный файл — без полуфайлов
    let path = kdir.join(format!("{name}.bat"));
    let tmp = kdir.join(format!("{name}.bat.pipo-tmp"));
    let res = std::fs::write(&tmp, text.replace('\n', "\r\n")).and_then(|_| std::fs::rename(&tmp, &path));
    if let Err(e) = res {
        let _ = std::fs::remove_file(&tmp);
        bail!("не удалось записать {}: {e}", path.display());
    }
    Ok(format!("{name}{}", zapret::KINLAY_TAG))
}

/// Записать цепочку и приёмы про запас к ней как general (PIPO EVO N).bat в набор kinlay0; вернуть имя стратегии с
/// « [kinlay0]». То же самое второй раз не пишется.
pub fn save_bat(zdir: &Path, chains: &[Vec<String>]) -> Res<String> {
    save_bat_in(&kinlay0(zdir)?, chains)
}

#[cfg(test)]
mod tests {
    use super::super::jobs::Kind;
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    fn ps(s: &str) -> Step {
        parse_step(s).unwrap()
    }

    fn strs(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    const TARGETS: [&str; 3] = ["blocked1", "blocked2", "open1"];

    fn baseline() -> Vec<(String, f64)> {
        vec![("blocked1".into(), 0.0), ("blocked2".into(), 0.0), ("open1".into(), 1.0)]
    }

    fn res_of(b: f64, open: f64) -> BTreeMap<String, f64> {
        [("blocked1".to_string(), b), ("blocked2".to_string(), b), ("open1".to_string(), open)].into()
    }

    #[test]
    fn hanging_site_costs_the_search_latency_and_not_points() {
        let site = |lat| CheckRes { score: 1.0, detail: "TLS1.2 200; TLS1.3 200".into(), ms: 700, lat: Some(lat) };
        let (scores, ms) = measured([("a".to_string(), site(3000)), ("b".to_string(), site(3000)), ("c".to_string(), site(250))].into());
        assert_eq!(scores.into_values().collect::<Vec<_>>(), [1.0, 1.0, 1.0]);
        assert_eq!(ms, 3000);
        let mut g = Grader::new(vec![0.0, 0.0, 1.0]);
        let mut c = Cand::new(vec![ps("multisplit:pos=2")], "", 0);
        c.evals.push(vec![1.0; 3]);
        c.ms.push(ms);
        g.see(&c);
        // 2 починенных сайта − 0,02 за шаг − 2,75 за три секунды — как в поисках, что уже лежат на диске
        assert_eq!(g.score(&c).fitness, -0.77);
        assert_eq!(LAT_VERSION, 2);
    }

    #[test]
    fn slow_handshake_loses_to_fixing_one_site_less() {
        // как в жизни: быстрая чинит 1 из 2, медленная (6 с) чинит обе
        let mut g = Grader::new(vec![0.0, 0.0, 1.0]);
        let mut fast = Cand::new(vec![ps("multisplit:pos=2")], "", 0);
        fast.evals.push(vec![1.0, 0.0, 1.0]);
        fast.ms.push(120);
        let mut slow = Cand::new(vec![ps("multisplit:pos=1")], "", 0);
        slow.evals.push(vec![1.0, 1.0, 1.0]);
        slow.ms.push(6000);
        g.see(&fast);
        g.see(&slow);
        assert!(g.score(&fast).fitness > g.score(&slow).fitness);
    }

    /// «Игрушечный DPI»: пробивает фейк с tcp_md5 перед разрезанием посередине домена (midsld);
    /// фейк без обмана ломает открытый сайт.
    fn toy_dpi(g: &[Step]) -> EvalResult {
        let fakes: Vec<&Step> = g.iter().filter(|s| s.func == "fake").collect();
        let term = g.last().filter(|s| s.func != "fake");
        let md5 = fakes.iter().any(|s| s.get("fool") == "tcp_md5");
        let ok = md5 && term.is_some_and(|t| (t.func == "multisplit" || t.func == "multidisorder") && t.get("pos").contains("midsld"));
        let broke = fakes.iter().any(|s| s.get("fool").is_empty());
        let score = if ok { 1.0 } else if md5 { 0.5 } else { 0.0 };
        Some((res_of(score, if broke { 0.0 } else { 1.0 }), 100))
    }

    /// Часы, которые идут на секунду при каждом взгляде.
    fn clock(start: f64) -> (Rc<Cell<f64>>, Box<dyn FnMut() -> f64>) {
        let t = Rc::new(Cell::new(start));
        let t2 = t.clone();
        (t, Box::new(move || {
            t2.set(t2.get() + 1.0);
            t2.get()
        }))
    }

    fn params<'a>(evaluate: impl FnMut(&[Step]) -> EvalResult + 'a, seed: u64, max_evals: Option<usize>) -> Params<'a> {
        let mut p = Params::new(evaluate, baseline(), 1e12);
        p.rng = Rng::seeded(seed);
        p.now = clock(1000.0).1;
        p.sleep = Box::new(|_| {});
        p.max_evals = max_evals;
        p
    }

    fn job() -> Job {
        Job::detached(Kind::Evolve)
    }

    fn logged(job: &Job, text: &str) -> bool {
        job.lock().log.iter().any(|l| l.text.contains(text))
    }

    fn tmp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pipo-evolve-{tag}-{}-{}", std::process::id(), Rng::new().next_u64()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    // ---------- гены ----------

    #[test]
    fn parse_and_format_roundtrip() {
        let s = "fake:blob=tls_google:repeats=6:tcp_md5:tls_mod=rnd,dupsid";
        assert_eq!(ps(s).to_string(), s);
        let st = ps("multisplit:pos=2:seqovl=661:seqovl_pattern=tls_sferum:ip_id=zero");
        assert_eq!(st.get("pos"), "2");
        assert_eq!(st.extra, strs(&["ip_id=zero"])); // чужое не теряем
        assert!(parse_step("tls_client_hello_clone:blob=x").is_none());
        assert!(parse_step("").is_none());
        // второй «обман» — чужой аргумент, повтор 1 не пишется
        assert_eq!(ps("fake:tcp_md5:badsum:repeats=1").to_string(), "fake:tcp_md5:badsum");
        assert_eq!(ps("fake:tcp_md5:badsum").extra, strs(&["badsum"]));
    }

    #[test]
    fn random_and_mutated_genomes_valid() {
        let mut rng = Rng::seeded(1);
        let sp = Space::full();
        for _ in 0..300 {
            let g = random_genome(&mut rng, &sp);
            assert!(valid(&g));
            let m = mutate(&g, &mut rng, &sp);
            assert!(valid(&m));
            assert!(valid(&crossover(&g, &m, &mut rng)));
            assert!(m.iter().filter(|s| s.func == "fake").count() <= MAX_FAKES);
        }
    }

    #[test]
    fn seqovl_pattern_needs_seqovl() {
        let st = Step::new("multisplit").with_gene("seqovl_pattern", "tls_google");
        assert_eq!(st.get("seqovl_pattern"), "");
        let st = st.with_gene("seqovl", "1").with_gene("seqovl_pattern", "tls_google");
        assert_eq!(st.to_string(), "multisplit:seqovl=1:seqovl_pattern=tls_google");
    }

    #[test]
    fn hex_blobs() {
        assert!(is_hex_blob("hex_00000000"));
        assert!(!is_hex_blob("hex_0"));
        assert!(!is_hex_blob("hex_0F"));
        assert!(!is_hex_blob("tls_google"));
        let g = vec![ps("fake:blob=hex_0f:repeats=6"), ps("multisplit:seqovl=1:seqovl_pattern=hex_00:pos=2")];
        assert_eq!(inline_blob_args(&g), strs(&["--blob=hex_00:0x00", "--blob=hex_0f:0x0f"]));
    }

    // ---------- семена ----------

    fn bat2_args() -> Vec<String> {
        // как build_args для BAT2 набора kinlay0 из tests/test_engines.py
        strs(&[
            "--chdir", "--wf-tcp-out=80,443,1024-65535", "--wf-udp-out=443,1024-65535",
            "--lua-init=@C:\\Z2\\lua\\zapret-lib.lua", "--lua-init=@C:\\Z2\\lua\\zapret-antidpi.lua",
            "--name=\"domain tls\"", "--filter-tcp=80,443", "--hostlist=\"C:\\Z2\\lists\\list-general.txt\"",
            "--payload=tls_client_hello", "--lua-desync=fake:blob=tls_google:repeats=6", "--lua-desync=multisplit:pos=2",
        ])
    }

    #[test]
    fn tls_chain_and_seeds() {
        let mut args = strs(&["--filter-udp=443", "--payload=quic_initial", "--lua-desync=fake:blob=quic_google", "--new"]);
        args.extend(bat2_args());
        assert_eq!(tls_chain(&args), strs(&["fake:blob=tls_google:repeats=6", "multisplit:pos=2"]));
        let seeds = seeds_from_args(vec![("a".to_string(), args.clone()), ("b".to_string(), args)]);
        let keys: Vec<String> = seeds.iter().map(|(_, g)| key(g)).collect();
        assert_eq!(keys, strs(&["fake:blob=tls_google:repeats=6 → multisplit:pos=2"])); // одинаковые — один раз
        assert!(tls_chain(&strs(&["--filter-tcp=80", "--payload=tls_client_hello", "--lua-desync=x"])).is_empty());
    }

    #[test]
    fn inline_blob_from_bat_becomes_hex() {
        let mut args = bat2_args();
        args.insert(3, "--blob=zero4:0x0F".into());
        args[10] = "--lua-desync=fake:blob=zero4:repeats=6".into();
        assert_eq!(inline_blobs(&args).get("zero4").map(String::as_str), Some("hex_0f"));
        let seeds = seeds_from_args(vec![("ALT14".to_string(), args)]);
        let g = &seeds[0].1;
        assert_eq!(g[0].get("blob"), "hex_0f"); // по содержимому: zero4 в другом .bat — 0x00000000
        assert!(probe_args(Path::new("C:\\Z2"), g).contains(&"--blob=hex_0f:0x0f".to_string()));
        let bat = render_bat(&[g.iter().map(|s| s.to_string()).collect()]);
        assert!(bat.contains("--lua-init=@\"%LUA%blobs.lua\" ^\n--blob=hex_0f:0x0f ^\n--name=\"domain quic\""));
        assert!(bat.contains("--lua-desync=fake:blob=hex_0f:repeats=6"));
    }

    #[test]
    fn probe_args_only_tls() {
        let args = probe_args(Path::new("C:\\Z2\\"), &[ps("multisplit:pos=2")]);
        assert_eq!(args[0], "--chdir");
        assert!(args.contains(&"--wf-tcp-out=443".to_string()));
        assert!(args.contains(&"--lua-init=@C:\\Z2\\lua\\blobs.lua".to_string()));
        assert_eq!(args.last().unwrap(), "--lua-desync=multisplit:pos=2");
    }

    // ---------- движок ----------

    #[test]
    fn finds_hidden_strategy() {
        let j = job();
        let res = evolve(&j, params(toy_dpi, 7, Some(600))).unwrap();
        let best = &res.best[0];
        assert_eq!((best.fixed, best.broke), (2, 0), "{best:?}");
        assert!(best.evals >= RETESTS); // победитель перепроверен
        assert!(best.key.contains("midsld") && best.key.contains("tcp_md5"), "{}", best.key);
        assert_eq!(res.phase, "done");
        assert_eq!(res.blocked, strs(&["blocked1", "blocked2"]));
        assert_eq!(res.controls, strs(&["open1"]));
        assert!(matches!(&j.lock().result, Some(Output::Evolve(s)) if s.phase == "done"));
    }

    #[test]
    fn seed_is_used() {
        let mut p = params(toy_dpi, 7, Some(40));
        p.seeds = vec![("general (X)".into(), vec![ps("fake:blob=tls_google:tcp_md5"), ps("multidisorder:pos=midsld")])];
        let res = evolve(&job(), p).unwrap();
        assert_eq!(res.best[0].origin, "general (X)");
    }

    #[test]
    fn breaking_open_site_loses() {
        let good = vec![ps("fake:blob=tls_google:tcp_md5"), ps("multidisorder:pos=midsld")];
        let breaking = vec![ps("fake:blob=tls_google"), ps("fake:blob=tls_google:tcp_md5"), ps("multidisorder:pos=midsld")];
        let mut p = params(toy_dpi, 7, Some(20));
        p.seeds = vec![("a".into(), breaking), ("b".into(), good)];
        let res = evolve(&job(), p).unwrap();
        assert_eq!(res.best[0].origin, "b");
    }

    #[test]
    fn invalid_args_do_not_win() {
        let res = evolve(&job(), params(|_: &[Step]| None, 7, Some(30))).unwrap();
        assert!(res.best.is_empty());
    }

    #[test]
    fn network_down_waits_instead_of_zeroing() {
        let down = Rc::new(Cell::new(0u32));
        let waits = Rc::new(Cell::new(0u32));
        let (d1, d2, w) = (down.clone(), down.clone(), waits.clone());
        let flaky = move |g: &[Step]| -> EvalResult {
            d1.set(d1.get() + 1);
            if (10..14).contains(&d1.get()) {
                return Some((res_of(0.0, 0.0), 100)); // интернет пропал
            }
            toy_dpi(g)
        };
        let mut p = params(flaky, 7, Some(200));
        p.net_ok = Some(Box::new(move || {
            if !(10..14).contains(&d2.get()) {
                return true;
            }
            w.set(w.get() + 1);
            if w.get() >= 3 {
                d2.set(14); // сеть «возвращается» на третьей проверке, пока движок ждёт
            }
            false
        }));
        let j = job();
        let res = evolve(&j, p).unwrap();
        assert!(waits.get() >= 3);
        assert!(logged(&j, "пропал интернет"));
        assert_eq!(res.best[0].broke, 0);
    }

    #[test]
    fn vpn_does_not_make_every_variant_ideal() {
        // на пятой проверке включили VPN, и открылось всё; поиск посмотрел на него трижды, и его выключили
        let (runs, looks, saved) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)), Rc::new(RefCell::new(String::new())));
        let (r1, r2, l1, to) = (runs.clone(), runs.clone(), looks.clone(), saved.clone());
        let by_vpn = move |g: &[Step]| -> EvalResult {
            r1.set(r1.get() + 1);
            if r1.get() == 5 { Some((res_of(1.0, 1.0), 100)) } else { toy_dpi(g) }
        };
        let mut p = params(by_vpn, 7, Some(60));
        p.vpn = Box::new(move || {
            let on = r2.get() == 5 && l1.get() < 3;
            l1.set(l1.get() + u32::from(on));
            on
        });
        p.save = Some(Box::new(move |t: &str| {
            *to.borrow_mut() = t.to_string();
            Ok(())
        }));
        let j = job();
        evolve(&j, p).unwrap();
        assert_eq!(looks.get(), 3);
        assert!(logged(&j, "Включён VPN") && logged(&j, "VPN выключен"));
        // в сохранённом поиске — только то, что намерили без VPN
        let st: State = serde_json::from_str(&saved.borrow()).unwrap();
        assert!(st.pool.0.iter().any(|(_, c)| !c.evals.is_empty()));
        for (key, c) in &st.pool.0 {
            let genome: Genome = c.steps.iter().map(|s| ps(s)).collect();
            assert!(c.evals.iter().all(|e| *e == toy_dpi(&genome).unwrap().0), "{key}");
        }
    }

    #[test]
    fn cancel_and_resume() {
        let saved = Rc::new(RefCell::new(String::new()));
        let s2 = saved.clone();
        let mut p = params(toy_dpi, 3, Some(50));
        p.save = Some(Box::new(move |t: &str| {
            *s2.borrow_mut() = t.to_string();
            Ok(())
        }));
        evolve(&job(), p).unwrap();
        let st: State = serde_json::from_str(&saved.borrow()).unwrap();
        let (n, gen) = (st.pool.0.len(), st.generation);
        assert!(st.summary.is_some());
        assert_eq!((st.lat_v, st.score_v), (LAT_VERSION, SCORE_VERSION));
        assert_eq!(st.baseline.0, baseline());
        let j2 = job();
        let mut p = params(toy_dpi, 4, Some(100));
        p.state = Some(st);
        p.stop_when_ideal = false;
        let res = evolve(&j2, p).unwrap();
        assert!(res.evaluated > n);
        assert!(res.generation > gen);
        assert!(logged(&j2, "Продолжаю"));
        assert_eq!(res.best[0].fixed, 2);
    }

    /// Состояние, которое поиск записал последним.
    fn saved_by(mut p: Params) -> State {
        let saved = Rc::new(RefCell::new(String::new()));
        let s2 = saved.clone();
        p.save = Some(Box::new(move |t: &str| {
            *s2.borrow_mut() = t.to_string();
            Ok(())
        }));
        evolve(&job(), p).unwrap();
        let text = saved.borrow().clone();
        serde_json::from_str(&text).unwrap()
    }

    /// Отличаются не больше чем на одну мутацию: один шаг поменяли, добавили или убрали.
    fn one_mutation_apart(a: &[Step], b: &[Step]) -> bool {
        let (short, long) = if a.len() < b.len() { (a, b) } else { (b, a) };
        match long.len() - short.len() {
            0 => a.iter().zip(b).filter(|(x, y)| x != y).count() <= 1,
            1 => (0..long.len()).any(|i| [&long[..i], &long[i + 1..]].concat() == short),
            _ => false,
        }
    }

    #[test]
    fn children_remember_who_gave_fakes_and_who_gave_the_cut() {
        let mut p = params(toy_dpi, 11, Some(400));
        p.stop_when_ideal = false;
        let st = saved_by(p);
        let genome = |i: usize| -> Genome { st.pool.0[i].1.steps.iter().map(|s| ps(s)).collect() };
        let mut seen = HashSet::new();
        for (i, (k, c)) in st.pool.0.iter().enumerate() {
            seen.insert(c.origin.as_str());
            let Some([fakes, cut]) = c.from else {
                assert!(c.born == 0 || c.origin == "случайная", "{k}: родителей нет");
                continue;
            };
            assert!(fakes < i && cut < i, "{k}: родители старше потомка");
            assert_eq!(c.origin, if fakes == cut { "мутация" } else { "скрещивание" });
            let (a, b) = (genome(fakes), genome(cut));
            let start = [halves(&a).0, halves(&b).1].concat();
            assert!(one_mutation_apart(&start, &genome(i)), "{k} из {} и {}", key(&a), key(&b));
        }
        assert!(seen.contains("мутация") && seen.contains("скрещивание"));
    }

    #[test]
    fn family_line_of_every_variant_can_be_drawn() {
        let mut p = params(toy_dpi, 5, Some(500));
        p.stop_when_ideal = false;
        let tree = evolve(&job(), p).unwrap().tree;
        assert_eq!((tree.nodes.len(), tree.testing, tree.guessed), (tree.nodes.iter().filter(|n| n.evals > 0).count(), None, false));
        assert_eq!((0..tree.nodes.len()).filter(|&i| tree.alive(i, tree.generation)).count(), POP);
        let mut widest = 0;
        for i in 0..tree.nodes.len() {
            let rows = tree.line(i, usize::MAX);
            assert_eq!(rows.last().map(|r| r.node), Some(i));
            assert!(rows.is_sorted_by_key(|r| r.node), "предки идут раньше потомков");
            let at = |node: usize| rows.iter().position(|r| r.node == node).unwrap();
            // между родителем и потомком дорожка линии свободна: на ней никто не стоит и по ней не идёт чужая линия
            for (y, row) in rows.iter().enumerate() {
                assert_eq!(row.links.len(), <[_; 2]>::from(tree.parents(row.node)).iter().flatten().count());
                for link in &row.links {
                    widest = widest.max(link.lane + 1);
                    let top = at(link.parent);
                    assert!((top + 1..y).all(|m| rows[m].lane != link.lane), "№{i}: на дорожке {} стоит вариант", link.lane);
                    let others = rows.iter().enumerate().flat_map(|(z, r)| r.links.iter().map(move |l| (z, l)));
                    let alien = others.filter(|(_, l)| l.lane == link.lane && l.parent != link.parent);
                    let mut crossed = alien.filter(|(z, l)| at(l.parent) < y && top < *z);
                    assert_eq!(crossed.next(), None, "№{i}: две линии на дорожке {}", link.lane);
                }
            }
        }
        assert!(widest > 1, "скрещиваний не было");
    }

    #[test]
    fn window_sees_who_is_being_checked_and_his_parents() {
        let j = job();
        let seen = Rc::new(RefCell::new(Vec::new()));
        let (window, log) = (j.clone(), seen.clone());
        let watched = move |g: &[Step]| {
            let inner = window.lock();
            let Some(Output::Evolve(s)) = &inner.result else { panic!("окно ещё ничего не знает") };
            let i = s.tree.testing.expect("не сказано, кого проверяем");
            let (node, parents) = (&s.tree.nodes[i], <[_; 2]>::from(s.tree.parents(i)));
            assert_eq!(node.genome, g);
            assert_eq!(s.evaluated, s.tree.nodes.iter().filter(|n| n.score.is_some()).count());
            assert!(parents.iter().flatten().all(|&p| s.tree.nodes[p].score.is_some()), "родители уже проверены");
            assert!(inner.progress.is_some_and(|p| p < 1.0));
            log.borrow_mut().push((node.score.is_some(), parents[0].is_some()));
            toy_dpi(g)
        };
        let mut p = params(watched, 11, Some(120));
        p.stop_when_ideal = false;
        let done = evolve(&j, p).unwrap();
        let seen = seen.borrow();
        assert_eq!(seen.len(), 120);
        // готовые, потомки и перепроверка лучших
        assert!([(false, false), (false, true), (true, false)].iter().all(|kind| seen.contains(kind)), "{seen:?}");
        assert_eq!((done.tree.testing, done.phase.as_str(), j.lock().progress), (None, "done", Some(1.0)));
    }

    #[test]
    fn luck_that_did_not_repeat_is_forgotten() {
        // второй закрытый сайт открылся один раз за весь поиск, у пятого варианта
        let mut n = 0;
        let lucky = move |g: &[Step]| {
            n += 1;
            let (mut res, ms) = toy_dpi(g)?;
            res.insert("blocked2".into(), if n == 5 { 1.0 } else { 0.0 });
            Some((res, ms))
        };
        let mut p = params(lucky, 3, Some(200));
        p.stop_when_ideal = false;
        let st = saved_by(p);
        let told = st.summary.as_ref().unwrap();
        assert_eq!((told.blocked_count, &told.dead), (1, &strs(&["blocked2"])));
        assert_eq!(last_of(&st).unwrap().tree.goal, 1);
    }

    #[test]
    fn parents_keep_their_children_when_some_variants_are_gone() {
        let entry = |steps: &[&str], born, from| PoolEntry {
            steps: strs(steps),
            evals: vec![res_of(0.5, 1.0)],
            ms: vec![100],
            invalid: false,
            origin: String::new(),
            born,
            from,
        };
        let pool = [
            entry(&["fake:blob=tls_gone:tcp_md5"], 0, None),
            entry(&["fake:blob=tls_google:tcp_md5"], 0, None),
            entry(&["multisplit:pos=2"], 0, None),
            entry(&["fake:blob=tls_google:tcp_md5", "multisplit:pos=2"], 1, Some([1, 2])),
            entry(&["fake:blob=tls_google:badsum"], 1, Some([0, 1])),
        ];
        let pool = Ordered(pool.map(|e| (e.steps.join(" → "), e)).to_vec());
        let st = State { pool, baseline: Ordered(baseline()), lat: true, lat_v: LAT_VERSION, score_v: SCORE_VERSION, ..State::default() };
        let mut p = params(toy_dpi, 1, Some(0));
        p.state = Some(st);
        p.blobs = Some(HashSet::from(["tls_google".to_string()]));
        let now = saved_by(p).pool.0;
        let from: Vec<(&str, Option<Parents>)> = now.iter().map(|(k, c)| (k.as_str(), c.from)).collect();
        assert_eq!(from, [
            ("fake:blob=tls_google:tcp_md5", None),
            ("multisplit:pos=2", None),
            ("fake:blob=tls_google:tcp_md5 → multisplit:pos=2", Some([0, 1])),
            ("fake:blob=tls_google:badsum", None), // одного из родителей больше нет
        ]);
    }

    #[test]
    fn deadline_stops() {
        let mut p = params(toy_dpi, 7, None);
        p.deadline = 1000.0 + 30.0;
        let res = evolve(&job(), p).unwrap();
        assert!(res.evaluated < 40);
    }

    #[test]
    fn evolve_skips_seeds_with_missing_blobs() {
        let bad = vec![ps("fake:blob=tls_mail:tcp_md5"), ps("multisplit:pos=midsld")];
        let good = vec![ps("fake:blob=tls_google:tcp_md5"), ps("multisplit:pos=midsld")];
        let blobs: HashSet<String> = ["fake_default_tls", "tls_google", "tls_4pda", "stun2"].iter().map(|s| s.to_string()).collect();
        let seen = Rc::new(RefCell::new(Vec::<Genome>::new()));
        let s2 = seen.clone();
        let mut p = params(move |g: &[Step]| {
            s2.borrow_mut().push(g.to_vec());
            toy_dpi(g)
        }, 2, Some(60));
        p.seeds = vec![("bad".into(), bad), ("good".into(), good.clone())];
        p.blobs = Some(blobs.clone());
        let j = job();
        evolve(&j, p).unwrap();
        assert!(seen.borrow().contains(&good));
        assert!(seen.borrow().iter().all(|g| genome_ok(g, Some(&blobs))));
        assert!(logged(&j, "Пропускаю стартовые варианты"));
    }

    #[test]
    fn space_only_has_available_blobs() {
        let blobs: HashSet<String> = ["fake_default_tls", "tls_google", "stun2"].iter().map(|s| s.to_string()).collect();
        let sp = space_for(Some(&blobs));
        let mut rng = Rng::seeded(1);
        for _ in 0..300 {
            let g = mutate(&random_genome(&mut rng, &sp), &mut rng, &sp);
            assert!(genome_ok(&g, Some(&blobs)), "{}", key(&g));
        }
    }

    #[test]
    fn all_default_blobs_known_to_kinlay0() {
        // имена фейков в генах — как в blobs.lua настоящей сборки kinlay0 (1.2.0)
        let real = ["tls_4pda", "tls_5ka", "tls_awswaf", "tls_firpo", "tls_google", "tls_google2", "tls_google3",
            "tls_onetrust", "tls_retext", "tls_sferum", "tls_sochi_park", "tls_steam_chat", "tls_steamstatic",
            "tls_teamspeak", "stun", "stun2", "fake_default_tls"];
        assert!(FAKE_BLOBS.iter().filter(|b| !is_hex_blob(b)).all(|b| real.contains(b)));
        assert!(PATTERNS.iter().all(|b| real.contains(b)));
    }

    #[test]
    fn one_bad_run_of_three_does_not_count() {
        let g = vec![ps("multisplit:pos=2")];
        let mut c = Cand::new(g, "", 0);
        c.evals = vec![vec![1.0], vec![0.0], vec![1.0]];
        assert_eq!(c.mean(0), 1.0);
        c.evals.pop();
        assert_eq!(c.mean(0), 0.5);
    }

    #[test]
    fn broken_control_rechecks_network() {
        // заблокированные открываются, а контрольный — нет: так выглядит и «ломает», и мигнувшая сеть
        let last = Rc::new(RefCell::new(BTreeMap::new()));
        let checked = Rc::new(RefCell::new(Vec::<BTreeMap<String, f64>>::new()));
        let (l1, l2, c1, c2) = (last.clone(), last.clone(), checked.clone(), checked.clone());
        let mut p = params(move |_: &[Step]| {
            let r = res_of(1.0, if c1.borrow().is_empty() { 0.0 } else { 1.0 });
            *l1.borrow_mut() = r.clone();
            Some((r, 100))
        }, 7, Some(20));
        p.net_ok = Some(Box::new(move || {
            c2.borrow_mut().push(l2.borrow().clone());
            c2.borrow().len() > 1 // первая проверка — сети нет, потом вернулась
        }));
        p.stop_when_ideal = false;
        let j = job();
        let res = evolve(&j, p).unwrap();
        assert!(checked.borrow().first().is_some_and(|r| r.values().any(|v| *v != 0.0)));
        assert!(logged(&j, "пропал интернет"));
        assert_eq!(res.best[0].broke, 0);
    }

    // ---------- обмен ----------

    const STEPS: [&str; 2] = ["fake:blob=tls_google:repeats=6:tcp_md5", "multisplit:pos=midsld"];

    /// Подмена split::normalize: IP — «ip», остальное — домен в нижнем регистре.
    fn fake_normalize(d: &str) -> Res<(String, String)> {
        if d.contains(' ') {
            bail!("странный");
        }
        if d.parse::<std::net::IpAddr>().is_ok() {
            return Ok(("ip".into(), d.into()));
        }
        Ok(("domain".into(), d.to_lowercase()))
    }

    fn parse(code: &str) -> Res<Shared> {
        parse_code_with(code, &fake_normalize)
    }

    #[test]
    fn code_roundtrip() {
        let code = share_code(&strs(&STEPS), "чинит 6 из 6\n#Ростелеком", &[]);
        assert!(code.starts_with("pipo:v1:"));
        assert_eq!(code, "pipo:v1:fake:blob=tls_google:repeats=6:tcp_md5|multisplit:pos=midsld#чинит 6 из 6 Ростелеком");
        let sh = parse(&code).unwrap();
        assert_eq!((sh.steps, sh.note.as_str(), sh.domains), (strs(&STEPS), "чинит 6 из 6 Ростелеком", vec![]));
    }

    #[test]
    fn code_carries_custom_domains() {
        let code = share_code(&strs(&STEPS), "ноутбук", &strs(&["x.com", "instagram.com"]));
        assert_eq!(parse(&code).unwrap().domains, strs(&["x.com", "instagram.com"]));
        assert!(parse(&format!("{CODE_PREFIX}multisplit:pos=2;d=1.2.3.4")).is_err());
        assert!(parse(&format!("{CODE_PREFIX}multisplit:pos=2;d=a b")).unwrap_err().0.contains("странный домен"));
        let mut a = scan::target("1", "x", "url", "Свои");
        a.url = Some("https://X.com:8443/home".into());
        let mut b = scan::target("2", "y", "url", "YouTube");
        b.url = Some("https://youtube.com".into());
        let mut c = scan::target("3", "x2", "url", "Свои");
        c.url = Some("https://x.com".into());
        let mut d = scan::target("4", "кто.рф", "url", "Свои");
        d.url = Some("https://кто.рф".into()); // в списки «Сплита» домен попадает в punycode
        assert_eq!(custom_domains(&[a, b, c, d]), strs(&["x.com", "xn--j1ail.xn--p1ai"]));
    }

    #[test]
    fn plain_chain_accepted() {
        let sh = parse("fake:blob=tls_google:repeats=6:tcp_md5 → multisplit:pos=midsld").unwrap();
        assert_eq!(sh.steps, strs(&STEPS));
        let sh = parse("PIPO:V1:fake:blob=tls_google:repeats=6:tcp_md5 -> multisplit:pos=midsld").unwrap();
        assert_eq!(sh.steps, strs(&STEPS));
    }

    #[test]
    fn bad_codes_refused() {
        for bad in [
            "pipo:v1:fake:blob=x&calc.exe",
            "pipo:v1:send:x",
            "pipo:v1:",
            "pipo:v1:fake:blob=\"a b\"",
            "pipo:v1:multisplit:pos=2|fake:blob=tls_google", // фейк после разрезателя
            "pipo:v1:fake:blob=a|fake:blob=b|fake:blob=c",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn found_strategy_has_share_code() {
        let res = evolve(&job(), params(toy_dpi, 7, Some(30))).unwrap();
        let code = &res.best[0].code;
        assert_eq!(parse(code).unwrap().steps, res.best[0].steps);
    }

    #[test]
    fn imports_stored_without_duplicates() {
        let dir = tmp_dir("imports");
        let path = imports_file_in(&dir);
        let code = share_code(&strs(&STEPS), "от Пети", &[]);
        add_import_in(&path, &code, &fake_normalize).unwrap();
        add_import_in(&path, &code, &fake_normalize).unwrap();
        let items = load_imports_from(&path);
        assert_eq!(items.iter().map(|i| i.steps.clone()).collect::<Vec<_>>(), vec![strs(&STEPS)]);
        assert_eq!(items[0].note, "от Пети");
        // файл Python-версии: лишние ключи и мусор пропускаются
        std::fs::write(&path, r#"[{"steps": ["multisplit:pos=2"], "note": "", "code": "c", "added": 1}, "x", {"note": 1}]"#).unwrap();
        assert_eq!(load_imports_from(&path).len(), 1);
        std::fs::write(&path, "{}").unwrap();
        assert!(load_imports_from(&path).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---------- .bat ----------

    /// Набор kinlay0 как в tests/test_engines.py: blobs.lua и .bin (последнего нет).
    fn kinlay_dir() -> PathBuf {
        let d = tmp_dir("kinlay");
        for sub in ["bin", "lua", "lists"] {
            std::fs::create_dir_all(d.join(sub)).unwrap();
        }
        let blobs = [("tls_google", "tls_clienthello_www_google_com.bin"), ("tls_4pda", "tls_clienthello_4pda_to.bin"),
            ("stun2", "stun2.bin"), ("tls_ghost", "tls_clienthello_missing.bin")];
        let lua: String = blobs.iter().map(|(k, v)| format!("\t{k} = \"{v}\",\n")).collect();
        std::fs::write(d.join("lua").join("blobs.lua"), format!("local blobs = {{\n{lua}}}\n")).unwrap();
        for (k, v) in blobs {
            if k != "tls_ghost" {
                std::fs::write(d.join("bin").join(v), b"fake").unwrap();
            }
        }
        d
    }

    fn pipo_files(d: &Path) -> usize {
        std::fs::read_dir(d).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().contains("PIPO")).count()
    }

    #[test]
    fn available_blobs_from_kinlay0() {
        let d = kinlay_dir();
        let want: HashSet<String> = ["fake_default_tls", "tls_google", "tls_4pda", "stun2"].iter().map(|s| s.to_string()).collect();
        assert_eq!(available_blobs(&d), want);
        assert_eq!(available_blobs(&d.join("нет")), ["fake_default_tls".to_string()].into());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn saved_bat_numbers_and_crlf() {
        let d = kinlay_dir();
        let steps = strs(&["fake:blob=tls_google:repeats=6:tcp_md5", "multidisorder:pos=midsld"]);
        let name = save_bat_in(&d, std::slice::from_ref(&steps)).unwrap();
        assert_eq!(name, "general (PIPO EVO 1) [kinlay0]");
        assert_eq!(save_bat_in(&d, std::slice::from_ref(&steps)).unwrap(), name); // та же цепочка — тот же файл
        assert_eq!(save_bat_in(&d, &[strs(&["multisplit:pos=2"])]).unwrap(), "general (PIPO EVO 2) [kinlay0]");
        let bytes = std::fs::read(d.join("general (PIPO EVO 1).bat")).unwrap();
        assert!(bytes.windows(2).any(|w| w == b"\r\n")); // CRLF, как у .bat сборки
        assert!(!bytes.windows(2).any(|w| w[1] == b'\n' && w[0] != b'\r'));
        let text = String::from_utf8(bytes).unwrap();
        assert_eq!(text.matches("--lua-desync=multidisorder:pos=midsld").count(), 3); // youtube, домены, ipset
        assert!(!d.join("general (PIPO EVO 1).bat.pipo-tmp").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Шаблон просит фейки под теми именами, что в blobs.lua набора, а не «похожими».
    #[test]
    fn saved_bat_uses_blob_names_of_the_kit() {
        let d = kinlay_dir();
        let lua = "local blobs = {\n\tACTIVE_GAME = \"a.bin\",\n\tACTIVE_DISCORD = \"b.bin\",\n\tquic_google = \"c.bin\",\n\ttls_google = \"d.bin\",\n\ttls_teamspeak = \"e.bin\",\n}\n";
        std::fs::write(d.join("lua").join("blobs.lua"), lua).unwrap();
        save_bat_in(&d, &[strs(&["multisplit:pos=2"])]).unwrap();
        let path = d.join("general (PIPO EVO 1).bat");
        let text = std::fs::read_to_string(&path).unwrap();
        let used: BTreeSet<&str> = text.split(":blob=").skip(1).map(|t| t.split([':', ' ', '\r', '\n']).next().unwrap()).collect();
        assert_eq!(used, ["ACTIVE_DISCORD", "ACTIVE_GAME", "quic_google", "tls_google", "tls_teamspeak"].into());
        // файл прошлой версии с неверным регистром — та же стратегия, второй раз не пишется
        std::fs::write(&path, text.replace("ACTIVE_GAME", "active_game").replace("ACTIVE_DISCORD", "active_discord")).unwrap();
        assert_eq!(save_bat_in(&d, &[strs(&["multisplit:pos=2"])]).unwrap(), "general (PIPO EVO 1) [kinlay0]");
        assert_eq!(pipo_files(&d), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn unsafe_step_and_missing_blob_refused() {
        let d = kinlay_dir();
        for bad in ["fake:blob=x&calc", "fake:blob=\"x\"", "fake:blob=%PATH%", "send:x"] {
            assert!(save_bat_in(&d, &[strs(&[bad])]).is_err(), "{bad}");
            assert!(save_bat_in(&d, &[strs(&["multisplit:pos=2"]), strs(&[bad])]).is_err(), "{bad} про запас");
        }
        let e = save_bat_in(&d, &[strs(&["fake:blob=tls_retext:tcp_md5", "multisplit:pos=2"])]).unwrap_err();
        assert!(e.0.contains("tls_retext"), "{e}");
        // набор без circular приёмы менять не сможет
        let two = [strs(&["multisplit:pos=2"]), strs(&["multidisorder:pos=1"])];
        assert!(save_bat_in(&d, &two).unwrap_err().0.contains("не умеет менять приёмы"));
        assert_eq!(pipo_files(&d), 0);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn render_bat_matches_template() {
        let bat = render_bat(&[strs(&STEPS)]);
        assert!(bat.starts_with("@echo off\nchcp 65001 > nul\n"));
        assert!(bat.contains(":: Создано Пипо Алексеем (эволюция стратегий): fake:blob=tls_google:repeats=6:tcp_md5 → multisplit:pos=midsld\n"));
        assert!(bat.contains("--payload=tls_client_hello --lua-desync=fake:blob=tls_google:repeats=6:tcp_md5 --lua-desync=multisplit:pos=midsld --new ^\n"));
        assert!(bat.contains("--lua-init=@\"%LUA%blobs.lua\" ^\n--name=\"domain quic\""));
        assert!(bat.ends_with("repeats=12:payload=all\n"));
        assert!(!bat.contains('{'));
    }

    #[test]
    fn spare_tricks_take_turns_and_leave_plain_http_alone() {
        let bat = render_bat(&[strs(&STEPS), strs(&["fake:blob=hex_00ff:badsum"])]);
        let start = bat.split("winws2.exe\"").nth(1).unwrap().replace("^\n", " ");
        let args: Vec<String> = start.split_whitespace().map(str::to_owned).collect();
        assert_eq!(zapret::tricks(&args), zapret::Tricks { count: 2, fails: 2 });
        let profiles: Vec<Vec<String>> = args.split(|a| a == "--new").map(<[String]>::to_vec).collect();
        let named = |n: &str| profiles.iter().find(|p| p.join(" ").contains(&format!("--name=\"{n}\""))).unwrap_or_else(|| panic!("нет профиля {n}")).join(" ");
        let tls = " --in-range=-s34228 --out-range=-s34228 --payload=all --lua-desync=circular:key=KEY:nld=2:fails=2:time=120:retrans=2:reset \
             --payload=tls_client_hello --lua-desync=fake:blob=tls_google:repeats=6:tcp_md5:strategy=1 \
             --lua-desync=multisplit:pos=midsld:strategy=1 --lua-desync=fake:blob=hex_00ff:badsum:strategy=2";
        for (name, key, ports) in [("youtube", "yt", "443"), ("domain tls", "gen", "443"), ("ip tls", "ip", "443,8443")] {
            let p = named(name);
            assert!(p.contains(&format!("--filter-tcp={ports} ")) && p.ends_with(&tls.replace("KEY", key)), "{p}");
        }
        for (name, list) in [("domain http", "list-general.txt"), ("ip http", "ipset-all.txt")] {
            let p = named(name);
            assert!(p.contains("--filter-tcp=80 --") && p.contains(list) && !p.contains("strategy="), "{p}");
            assert!(p.ends_with("--payload=http_req --lua-desync=fake:blob=tls_teamspeak:repeats=6:tcp_ts=-600000 --lua-desync=multisplit:pos=2"), "{p}");
        }
        assert_eq!(profiles.len(), 9 + 2, "остальные профили — как были, к ним добавились два для HTTP");
        assert_eq!(bat.matches("--blob=hex_00ff:0x00ff").count(), 1);
        assert!(bat.contains("multisplit:pos=midsld; про запас: fake:blob=hex_00ff:badsum\n") && !bat.contains('{'));
    }

    #[test]
    fn spares_open_what_the_chosen_one_cannot_and_work_differently() {
        // цели a…g закрыты, ok открыта; строка — что открывает вариант
        let st = |pool: &[(&str, &str)]| -> State {
            let ids = ["a", "b", "c", "d", "e", "f", "g", "ok"];
            let row = |opens: &str| ids.iter().map(|id| (id.to_string(), f64::from(u8::from(opens.contains(id))))).collect();
            let entry = |steps: &str, opens: &str| PoolEntry {
                steps: steps.split(" → ").map(str::to_owned).collect(),
                evals: vec![row(opens)],
                ms: vec![100],
                invalid: false,
                origin: String::new(),
                born: 0,
                from: None,
            };
            State {
                baseline: Ordered(ids.iter().map(|id| (id.to_string(), f64::from(u8::from(*id == "ok")))).collect()),
                pool: Ordered(pool.iter().map(|(s, o)| (s.to_string(), entry(s, o))).collect()),
                ..Default::default()
            }
        };
        const MAIN: &str = "fake:blob=stun:tcp_seq=-10000 → multisplit:pos=2";
        let of = |pool: &[(&str, &str)]| -> Vec<String> { spares(&st(pool), MAIN).iter().map(|c| c.join(" → ")).collect() };
        let main = (MAIN, "a b c d ok");
        // тот же обман — не запас, с каким бы фейком и как бы ни резали; одна лишняя цель могла открыться случайно
        let twin = ("fake:blob=stun2:tcp_seq=-10000 → multidisorder:pos=1", "a b c d e ok");
        assert_eq!(of(&[main, twin]), [""; 0]);
        // без фейка и с другим обманом — запас, хоть и чинят меньше
        let (plain, md5) = (("multisplit:pos=2", "a b ok"), ("fake:blob=stun:tcp_md5 → multidisorder:pos=1", "a b c ok"));
        assert_eq!(of(&[main, twin, plain]), [plain.0]);
        assert_eq!(of(&[plain, main, md5, twin]), [md5.0, plain.0]);
        // третий с фейком хуже приёма без фейка: научатся узнавать фейки — откажут все сразу
        let ack = ("fake:blob=stun:tcp_ack=-66000 → multisplit:pos=1", "a b c d ok");
        assert_eq!(of(&[main, md5, ack, plain]), [md5.0, plain.0]);
        // открывает две цели, которых не открыть выбранному, — первым, даже похожий и слабый
        let rare = ("fake:blob=stun:tcp_seq=-10000 → multidisorder:pos=3", "f g ok");
        assert_eq!(of(&[plain, main, md5, rare]), [rare.0, plain.0]);
        // ломает открытое, чинит слишком мало или не запускается — не берём
        let mut bad = st(&[main, ("fakedsplit:pos=2", "a b c d"), ("fakeddisorder:pos=1", "a ok"), ("hostfakesplit:host=ya.ru", "a b c d ok")]);
        bad.pool.0[3].1.invalid = true;
        assert_eq!(spares(&bad, MAIN), Vec::<Vec<String>>::new());
        assert_eq!(spares(&bad, "нет такого"), Vec::<Vec<String>>::new());
    }

    /// Какие приёмы взялись бы про запас из настоящего поиска: PIPO_DATA_DIR=… cargo test -- --ignored --nocapture real_spares
    /// С PIPO_ARGS=файл лучшая стратегия сохраняется в набор из этих настроек, а её аргументы для winws2 — в файл.
    #[test]
    #[ignore]
    fn real_spares() {
        let st = load_state().expect("нет evolve-state.json");
        let best = &st.summary.as_ref().unwrap().best;
        for b in best {
            eprintln!("{}\n    про запас: {:#?}", b.key, spares(&st, &b.key));
        }
        if let Some(out) = std::env::var_os("PIPO_ARGS") {
            let z = settings::zapret_dir();
            let name = save_bat(&z, &[vec![best[0].steps.clone()], spares(&st, &best[0].key)].concat()).unwrap();
            let args = zapret::build_args(&z, &name, &zapret::GameFilter::default()).unwrap();
            eprintln!("{name}: приёмов и неудач на приём {:?}", zapret::tricks(&args));
            std::fs::write(out, args.join("\n")).unwrap();
        }
    }

    // ---------- состояние ----------

    #[test]
    fn python_state_is_readable() {
        let dir = tmp_dir("state");
        let py = r#"{"pool": {"multisplit:pos=2": {"steps": ["multisplit:pos=2"], "evals": [{"a": 1, "b": 0.5}],
            "ms": [300], "invalid": false, "origin": "случайная", "born": 2},
            "send:x": {"steps": ["send:x"], "evals": [], "ms": [], "invalid": true, "origin": "", "born": 0}},
            "generation": 3, "history": [{"gen": 1, "t": 10, "fitness": 0.5, "fixed": 1, "broke": 0}], "elapsed": 12.5,
            "baseline": {"b": 0.0, "a": 1.0},
            "summary": {"phase": "running", "generation": 3, "evaluated": 2, "started": 1.0, "elapsed": 12, "deadline": 99.0,
                "blocked": ["b"], "controls": ["a"], "dead": [], "blocked_count": 1, "best": [{"key": "k", "steps": ["multisplit:pos=2"],
                "fitness": 0.5, "fixed": 1, "helped": 1, "code": "c", "broke": 0, "evals": 1, "ms": null, "origin": "", "born": 0,
                "targets": {"a": 1}}], "history": []},
            "targets": [{"id": "c-x.com", "name": "x.com", "kind": "url", "group": "Свои", "url": "https://x.com", "about": "Своя цель · HTTPS"}]}"#;
        std::fs::write(state_file_in(&dir), py).unwrap();
        let st = load_state_from(&state_file_in(&dir)).unwrap();
        assert_eq!(st.baseline.0, vec![("b".to_string(), 0.0), ("a".to_string(), 1.0)]); // порядок как в файле
        assert_eq!(st.summary.as_ref().unwrap().best[0].ms, None);
        assert!(can_resume(&st));
        let last = last_of(&st).unwrap();
        assert_eq!((last.phase.as_str(), last.tree.nodes.len(), last.tree.goal), ("running", 1, 1));
        assert_eq!(
            saved_candidate_in(&dir, "multisplit:pos=2"),
            Some((strs(&["multisplit:pos=2"]), strs(&["x.com"])))
        );
        assert_eq!(saved_candidate_in(&dir, "нет"), None);

        // продолжение со старым пулом: непонятный шаг выбрасывается, оценки — по целям базовой линии
        let mut p = params(toy_dpi, 1, Some(0));
        p.baseline = st.baseline.0.clone();
        p.state = Some(st);
        let j = job();
        let res = evolve(&j, p).unwrap();
        assert!(logged(&j, "Продолжаю: поколение 3, проверено 1 вариантов"));
        assert_eq!(res.history.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_saved_on_windows_10_starts_over_from_its_leaders() {
        // баллы ya.ru, vk.com, закрытого сайта и цели «16–20 КБ»: без запрета и с вариантом, который всё открыл
        let saved = |base: [f64; 4], cand: [f64; 4], score_v: u32| -> State {
            let row = |r: [f64; 4]| ["ctl-ya", "ctl-vk", "x", "dpi"].into_iter().zip(r).collect::<BTreeMap<_, _>>();
            let step = "multisplit:pos=1";
            let mut summary = serde_json::to_value(Summary::default()).unwrap();
            summary["best"] = serde_json::json!([{"key": step, "steps": [step], "origin": "мутация", "fitness": 1.0, "fixed": 1, "broke": 0, "evals": 1}]);
            let pool = serde_json::json!({step: {"steps": [step], "evals": [row(cand)], "ms": [900]}});
            let st = serde_json::json!({"baseline": row(base), "pool": pool, "summary": summary, "score_v": score_v});
            serde_json::from_value(st).unwrap()
        };
        // curl с 7.85: открытый сайт — 0,75, закрытый — 0,25; старше — 0,5 и 0
        for (base, cand) in [([0.75, 0.75, 0.25, 0.0], [0.75, 0.75, 0.75, 1.0]), ([0.5, 0.5, 0.0, 0.0], [0.5, 0.5, 0.5, 1.0])] {
            let st = saved(base, cand, 0);
            assert!(never_checked_tls13(&st));
            assert_eq!(leaders(&st), [("мутация".to_string(), vec![ps("multisplit:pos=1")])]);
            // замер без запрета: сайт и «16–20 КБ» закрыты; открылось одно из двух; открылось всё — включён VPN
            let now = |x: f64, dpi: f64| {
                let res = |score| CheckRes { score, detail: String::new(), ms: 0, lat: None };
                [("ctl-ya", res(1.0)), ("ctl-vk", res(1.0)), ("x", res(x)), ("dpi", res(dpi))].map(|(k, r)| (k.to_string(), r)).into()
            };
            assert_eq!([now(0.0, 0.0), now(1.0, 0.0), now(0.5, 1.0)].map(|base| open_without_zapret(&st, &base)), [false, false, true]);
        }
        for (base, cand, score_v) in [
            ([0.5, 0.75, 0.25, 0.0], [1.0, 0.75, 0.5, 1.0], 0), // Windows 11: контрольный сайт хоть раз открылся по обеим версиям TLS
            ([0.0, 0.0, 0.25, 0.0], [0.0, 0.0, 0.75, 1.0], 0), // контрольные не открылись ни разу — судить не по чему
            ([0.5, 0.5, 0.0, 0.0], [0.5, 0.5, 0.5, 1.0], SCORE_VERSION), // запись нынешнего выпуска
        ] {
            assert!(!never_checked_tls13(&saved(base, cand, score_v)), "{base:?}");
        }
    }

    /// Продолжить поиск из этих вариантов (шаг и его оценки) и прочитать, что он сохранил: оценки каждого варианта.
    fn resumed(mut p: Params, pool: &[(&str, Vec<BTreeMap<String, f64>>)]) -> Vec<Vec<BTreeMap<String, f64>>> {
        let entry = |(step, evals): &(&str, Vec<_>)| {
            let ms = vec![1; evals.len()];
            (step.to_string(), PoolEntry { steps: strs(&[step]), evals: evals.clone(), ms, invalid: false, origin: String::new(), born: 0, from: None })
        };
        p.state = Some(State { pool: Ordered(pool.iter().map(entry).collect()), ..Default::default() });
        let saved = Rc::new(RefCell::new(String::new()));
        let to = saved.clone();
        p.save = Some(Box::new(move |t: &str| {
            *to.borrow_mut() = t.to_string();
            Ok(())
        }));
        evolve(&job(), p).unwrap();
        let st: State = serde_json::from_str(&saved.borrow()).unwrap();
        st.pool.0.into_iter().map(|(_, c)| c.evals).collect()
    }

    #[test]
    fn interrupted_first_generation_is_finished_on_resume() {
        let pool = [("multisplit:pos=1", vec![]), ("multisplit:pos=2", vec![res_of(0.0, 1.0)]), ("multidisorder:pos=1", vec![])];
        let evals = resumed(params(toy_dpi, 1, Some(2)), &pool);
        assert_eq!(evals.iter().map(Vec::len).collect::<Vec<_>>(), [1, 1, 1]);
    }

    #[test]
    fn variant_is_not_lost_when_the_network_drops_until_the_end() {
        for (evals, vpn) in [(vec![], false), (vec![res_of(1.0, 1.0)], false), (vec![], true)] {
            let mut p = params(|_: &[Step]| Some((res_of(0.0, 0.0), 100)), 1, None);
            p.vpn = Box::new(move || vpn);
            p.net_ok = Some(Box::new(move || vpn)); // не VPN — значит, пропал интернет
            p.deadline = 1050.0; // часы params идут с 1000
            assert_eq!(resumed(p, &[("multisplit:pos=1", evals.clone())]), [evals]);
        }
    }

    #[test]
    fn summary_history_is_capped() {
        let mut p = params(toy_dpi, 5, Some(0));
        let st = State {
            pool: Ordered(vec![("multisplit:pos=2".into(), PoolEntry {
                steps: strs(&["multisplit:pos=2"]), evals: vec![res_of(0.0, 1.0)], ms: vec![1], invalid: false, origin: String::new(), born: 0,
                from: None,
            })]),
            generation: 400,
            history: (0..400).map(|g| Hist { gen: g, t: 0.0, fitness: 0.0, fixed: 0, broke: 0 }).collect(),
            ..Default::default()
        };
        p.state = Some(st);
        let res = evolve(&job(), p).unwrap();
        assert_eq!(res.history.len(), 300);
        assert_eq!(res.history[0].gen, 100);
    }
}

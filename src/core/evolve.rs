//! Эволюция стратегий zapret2: генетический поиск цепочки --lua-desync под провайдера.
//! КОНТРАКТ: сигнатуры общие; реализация переносится из app/evolve.py. data\evolve-state.json и
//! data\evolve-imports.json — те же форматы, что у Python-версии (продолжение старого поиска работает).
#![allow(unused)]

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::jobs::Job;
use super::scan::Target;
use super::Res;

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
    pub history: Vec<Hist>,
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

/// Эволюции нужен установленный набор kinlay0.
pub fn kinlay0_ready(zdir: &Path) -> bool {
    todo!()
}

pub fn load_last() -> Option<Summary> {
    todo!()
}

/// Есть сохранённое состояние с целями — можно продолжить.
pub fn can_resume() -> bool {
    todo!()
}

/// Шаги найденного варианта из сохранённого состояния и домены «своих целей» того запуска.
pub fn saved_candidate(key: &str) -> Option<(Vec<String>, Vec<String>)> {
    todo!()
}

pub fn load_imports() -> Vec<Import> {
    todo!()
}

pub fn add_import(code: &str) -> Res<Import> {
    todo!()
}

pub fn clear_imports() {
    todo!()
}

/// Код от друга → Shared (проверка шагов и доменов).
pub fn parse_code(text: &str) -> Res<Shared> {
    todo!()
}

/// Записать цепочку как general (PIPO EVO N).bat в набор kinlay0; вернуть имя стратегии с « [kinlay0]».
pub fn save_bat(zdir: &Path, steps: &[String]) -> Res<String> {
    todo!()
}

/// Настоящий запуск. targets игнорируются при resume (берутся из состояния). Сводка — в job по ходу.
pub fn run_evolve(job: &Job, zdir: &Path, targets: Vec<Target>, hours: f64, resume: bool) -> Res<Summary> {
    todo!()
}

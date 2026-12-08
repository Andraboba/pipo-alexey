//! Подбор стратегии: по очереди запускаем каждую стратегию и проверяем цели (curl.exe, TCP, ping).
//! КОНТРАКТ: сигнатуры общие; реализация переносится из app/scan.py. data\scan-last.json —
//! сериализация ScanResult с теми же именами полей, что у Python-версии.
#![allow(unused)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Child;

use serde::{Deserialize, Serialize};

use super::jobs::Job;
use super::Res;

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

/// Цели Flowseal (utils\targets.txt) + адреса игровых профилей.
pub fn available_targets(zdir: &Path) -> Vec<Target> {
    todo!()
}

/// Свои цели: домен/URL, IP, IP:порт — по одной в строке.
pub fn parse_custom(text: &str) -> Vec<Target> {
    todo!()
}

/// Набор hyperion-cs «16–20 КБ» (скачивается).
pub fn dpi_suite() -> Res<Vec<Target>> {
    todo!()
}

/// Случайные 64 КБ во временном файле. Удаляет вызывающий.
pub fn make_payload() -> Res<PathBuf> {
    todo!()
}

/// Все цели параллельно (12 потоков): id цели → результат.
pub fn check_all(targets: &[Target], payload: &Path) -> BTreeMap<String, CheckRes> {
    todo!()
}

/// Запустить winws2.exe набора pack с аргументами в формате zapret::build_args, подождать 2 с.
pub fn launch(pack: &Path, args: &[String]) -> Res<Child> {
    todo!()
}

pub fn stop_winws(proc: Option<Child>) {
    todo!()
}

pub fn grade(res: &mut ScanResult) {
    todo!()
}

/// Результат копится в job (Output::Scan) по ходу, чтобы окно видело строки.
pub fn run_scan(job: &Job, zdir: &Path, strategies: &[String], targets: Vec<Target>) -> Res<ScanResult> {
    todo!()
}

pub fn load_last() -> Option<ScanResult> {
    todo!()
}

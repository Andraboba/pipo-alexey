//! Диагностика DNS: подменяет ли провайдер ответы и перехватывает ли запросы (методика dpi-detector).
//! КОНТРАКТ: сигнатуры общие; реализация переносится из app/dnscheck.py. Сеть спрятана за Transport
//! (тесты подставляют свой). data\dns-last.json — сериализация Report.
#![allow(unused)]

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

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

/// Полная проверка через сеть (несколько секунд). extra — свои домены к стандартным.
pub fn run(extra: &[String]) -> Report {
    todo!()
}

pub fn save_last(r: &Report) {
    todo!()
}

pub fn load_last() -> Option<Report> {
    todo!()
}

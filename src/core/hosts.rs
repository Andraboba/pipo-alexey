//! Доступ к сервисам, закрывшим себя для РФ, через hosts (GeoHide DNS, dns.malw.link).
//! Claude/Anthropic не поддерживается намеренно — отбрасывается при разборе и при записи.
//! КОНТРАКТ: сигнатуры общие; реализация переносится из app/hostsmod.py (форматы data\hosts.json,
//! data\hosts\<source>.txt и блока в hosts — те же).
#![allow(unused)]

use super::Res;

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
    todo!()
}

/// Скачать оба списка; ошибки по источникам — в Vec.
pub fn refresh() -> Vec<String> {
    todo!()
}

pub fn apply(source: &str, sections: &[String]) -> Res<()> {
    todo!()
}

pub fn remove() -> Res<()> {
    todo!()
}

#[derive(Debug, Clone, PartialEq)]
pub struct HostCheck {
    pub domain: String,
    pub ip: Option<String>,
    pub ok: bool,
    pub detail: String,
}

/// domain уже нормализован (split::normalize).
pub fn check(domain: &str) -> Res<HostCheck> {
    todo!()
}

//! Проверка и установка обновлений наборов стратегий и TG WS Proxy с GitHub, обновление IPSet.
//! Ничего не скачивается без явного подтверждения пользователя.
//! КОНТРАКТ: сигнатуры общие; реализация переносится из app/updater.py.
#![allow(unused)]

use std::path::Path;

use super::jobs::Job;
use super::Res;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct UpdateResult {
    pub from: Option<String>,
    pub to: String,
    pub backup: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Check {
    pub local: Option<String>,
    pub installed: bool,
    pub legacy: bool,
    pub dir: Option<String>,
    pub repo: Option<String>,
    pub latest: Option<String>,
    pub newer: bool,
    pub published: Option<String>,
    pub page: Option<String>,
    pub notes: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Updates {
    pub zapret: Check,
    pub kinlay0: Check,
    pub tg: Check,
    pub checked_at: f64,
}

/// Версии обоих наборов и TG WS Proxy. Кеш релизов 30 минут; force — мимо кеша.
pub fn check(force: bool) -> Updates {
    todo!()
}

/// pack: "zapret" (Flowseal) | "kinlay0". expected — версия, которую видел пользователь.
pub fn update_pack(job: &Job, pack: &str, expected: Option<&str>) -> Res<UpdateResult> {
    todo!()
}

/// Число подсетей нового базового IPSet.
pub fn update_ipset(job: &Job, zdir: &Path) -> Res<usize> {
    todo!()
}

pub fn update_tg(job: &Job, expected: Option<&str>) -> Res<UpdateResult> {
    todo!()
}

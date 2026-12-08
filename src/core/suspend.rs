//! Временно убрать запрет с дороги и гарантированно вернуть всё как было (журнал data\restore.json).
//! КОНТРАКТ: сигнатуры общие; реализация переносится из app/suspend.py (формат журнала тот же).
#![allow(unused)]

use std::path::Path;

use serde::{Deserialize, Serialize};

use super::jobs::Level;
use super::Res;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub zdir: String,
    /// None — служба не установлена
    pub service: Option<String>,
    pub bat_winws: bool,
    pub ipset: String,
}

/// Журнал задачи: (текст, уровень).
pub type Log<'a> = &'a dyn Fn(&str, Level);

/// Снимок → остановить службу и winws (stop_driver — и WinDivert) → IPSet в `ipset`, если задан →
/// f(&снимок) → вернуть как было (даже если f вернул ошибку или паниковал). Возвращает результат f.
pub fn suspended<T>(
    zdir: &Path,
    log: Log,
    ipset: Option<&str>,
    stop_driver: bool,
    f: impl FnOnce(&Snapshot) -> Res<T>,
) -> Res<T> {
    todo!()
}

/// Есть незаконченный возврат от прошлого запуска.
pub fn pending() -> bool {
    todo!()
}

/// При старте: доделать возврат. true — было что возвращать.
pub fn recover(log: Log) -> bool {
    todo!()
}

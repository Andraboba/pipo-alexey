//! TG WS Proxy (Flowseal/tg-ws-proxy) — локальный MTProto-прокси для Telegram Desktop.
//! КОНТРАКТ: сигнатуры общие; реализация переносится из app/tgproxy.py.
#![allow(unused)]

use std::path::{Path, PathBuf};

use super::Res;

pub const APP_NAME: &str = "TgWsProxy";
pub const EXE_NAME: &str = "TgWsProxy.exe";

pub fn find_exe() -> Option<PathBuf> {
    todo!()
}

pub fn local_version(exe: Option<&Path>) -> Option<String> {
    todo!()
}

pub fn write_version(exe: &Path, version: &str) -> Res<()> {
    todo!()
}

pub fn running(exe: Option<&Path>) -> bool {
    todo!()
}

pub fn start(exe: &Path) -> Res<()> {
    todo!()
}

pub fn stop(exe: Option<&Path>) {
    todo!()
}

pub fn set_autostart(exe: &Path, enabled: bool) -> Res<()> {
    todo!()
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Status {
    pub installed: bool,
    pub exe: Option<String>,
    pub version: Option<String>,
    pub running: bool,
    pub listening: bool,
    pub host: String,
    pub port: u16,
    /// tg://proxy?… или None, если в конфиге нет secret
    pub link: Option<String>,
    pub autostart: bool,
    pub config_dir: String,
}

pub fn status() -> Status {
    todo!()
}

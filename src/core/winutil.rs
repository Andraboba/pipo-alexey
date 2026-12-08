//! Обёртки над Windows: утилиты без окон, права, процессы, ping, curl, версии exe.
//! КОНТРАКТ: сигнатуры ниже — общие для всех модулей; реализация переносится из app/winutil.py.
#![allow(unused)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::Res;

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Результат консольной утилиты. stdout/stderr уже раскодированы из OEM-кодировки консоли.
#[derive(Debug, Clone, Default)]
pub struct Output {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Запустить утилиту без окна и дождаться. Не уложилась в timeout — процесс убит,
/// ошибка «<имя exe> не ответил за N с».
pub fn run(args: &[&str], timeout: Duration) -> Res<Output> {
    todo!()
}

/// То же, но вывод в UTF-8 (curl.exe пишет так).
pub fn run_utf8(args: &[&str], timeout: Duration) -> Res<Output> {
    todo!()
}

/// curl.exe из System32 (как scan.CURL в Python).
pub fn curl_path() -> PathBuf {
    todo!()
}

/// curl.exe с аргументами: (код выхода, stdout.trim(), stderr.trim()). Таймаут — код 28 и "timeout".
pub fn curl(args: &[&str], timeout: Duration) -> (i32, String, String) {
    todo!()
}

pub fn is_admin() -> bool {
    todo!()
}

/// Запущен ли процесс с таким именем образа (без учёта регистра), через Toolhelp, без tasklist.
pub fn process_running(image: &str) -> bool {
    todo!()
}

/// Завершить все процессы с таким именем образа (TerminateProcess).
pub fn kill_process(image: &str) {
    todo!()
}

/// GUI-программа от обычного пользователя, даже если мы под админом (через explorer.exe).
pub fn launch_unelevated(exe: &Path) -> Res<()> {
    todo!()
}

/// Открыть ссылку (https:, tg:) от имени пользователя через explorer.exe.
pub fn open_url(url: &str) {
    todo!()
}

/// Открыть папку в Проводнике.
pub fn open_folder(path: &Path) {
    todo!()
}

/// ProductVersion из ресурсов exe, например "1.11.4.0".
pub fn file_version(path: &Path) -> Option<String> {
    todo!()
}

/// Пока жив — компьютер не уснёт (SetThreadExecutionState на этом потоке).
pub struct KeepAwake(());

pub fn keep_awake() -> KeepAwake {
    todo!()
}

impl Drop for KeepAwake {
    fn drop(&mut self) {}
}

/// ping одним ICMP-эхо (IcmpSendEcho / Icmp6SendEcho2): время ответа в мс или None.
/// host — IPv4/IPv6 или имя.
pub fn ping(host: &str, timeout: Duration) -> Option<u32> {
    todo!()
}

/// Открыт ли TCP-порт (connect с таймаутом). "0.0.0.0", "::" и "" считаются 127.0.0.1.
pub fn port_open(host: &str, port: u16, timeout: Duration) -> bool {
    todo!()
}

/// Чтение/запись строковых значений реестра.
pub fn reg_get_string(hklm: bool, key: &str, value: &str) -> Option<String> {
    todo!()
}

pub fn reg_set_string(hklm: bool, key: &str, value: &str, data: &str) -> Res<()> {
    todo!()
}

/// Удалить значение; если его нет — не ошибка.
pub fn reg_delete_value(hklm: bool, key: &str, value: &str) -> Res<()> {
    todo!()
}

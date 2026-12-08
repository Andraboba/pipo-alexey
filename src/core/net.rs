//! Сеть: HTTPS-запросы (ureq + rustls), скачивание с sha256, TLS-сокет для DoH/DoT,
//! проверка «открывается ли сайт» для вкладки «Сплит».
//! КОНТРАКТ: сигнатуры общие; реализация переносится из updater.http_get/download и api.check_host.
#![allow(unused)]

use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::jobs::Job;
use super::Res;

pub const USER_AGENT: &str = "pipo-alexey";

/// GET с User-Agent pipo-alexey и Cache-Control: no-cache. Не 2xx — ошибка "HTTP 404" и т.п.
pub fn http_get(url: &str, timeout: Duration) -> Res<Vec<u8>> {
    todo!()
}

pub fn http_get_text(url: &str, timeout: Duration) -> Res<String> {
    todo!()
}

/// Скачать в dest через dest.part; прогресс — в job; sha256 не совпал — ошибка и файл удалён.
pub fn download(url: &str, dest: &Path, sha256: Option<&str>, job: Option<&Job>) -> Res<PathBuf> {
    todo!()
}

pub type TlsStream = rustls::StreamOwned<rustls::ClientConnection, TcpStream>;

/// TLS поверх TCP. verify=false — без проверки сертификата (для IP без SNI). alpn — например ["http/1.1"].
/// sni=None — не отправлять SNI (подключение по IP).
pub fn tls_connect(addr: &str, port: u16, sni: Option<&str>, alpn: &[&str], verify: bool, timeout: Duration) -> Res<TlsStream> {
    todo!()
}

#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    /// dns | tcp | tls | http
    pub step: String,
    pub ok: bool,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HostCheck {
    pub host: String,
    pub ok: bool,
    pub ms: u64,
    pub steps: Vec<Step>,
}

/// Открывается ли сайт прямо сейчас: DNS → TCP:443 → TLS (версия) → HTTP HEAD (первая строка ответа).
/// value — уже нормализованный домен или IP (kind_is_domain говорит, слать ли SNI).
pub fn check_host(value: &str, kind_is_domain: bool) -> HostCheck {
    todo!()
}

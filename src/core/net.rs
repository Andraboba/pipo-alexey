//! Сеть: HTTPS-запросы (ureq + rustls), скачивание с sha256, TLS-сокет для DoH/DoT,
//! проверка «открывается ли сайт» для вкладки «Сплит».
//! КОНТРАКТ: сигнатуры общие; реализация переносится из updater.http_get/download и api.check_host.

use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme};
use sha2::{Digest, Sha256};

use super::jobs::{Job, Level};
use super::{Error, Res};

pub const USER_AGENT: &str = "pipo-alexey";

/// Самый большой ответ, который читаем в память (списки, JSON релизов). Больше — ошибка.
const MAX_BODY: u64 = 64 * 1024 * 1024;

// ---------- конфигурации rustls ----------
//
// Две маленькие конфигурации на весь процесс: с проверкой сертификата (корни webpki-roots) и без.
// ALPN и отключение SNI — в короткоживущей копии на одно соединение.

// ring без постквантового обмена ключами — ровно то, что умеет и Python ssl; aws-lc не тянем ради размера
#[allow(deprecated)]
fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn verifying_config() -> Arc<ClientConfig> {
    static CFG: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    CFG.get_or_init(|| {
        let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        let cfg = ClientConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .expect("протоколы TLS по умолчанию")
            .with_root_certificates(roots)
            .with_no_client_auth();
        Arc::new(cfg)
    })
    .clone()
}

fn insecure_config() -> Arc<ClientConfig> {
    static CFG: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    CFG.get_or_init(|| {
        let p = provider();
        let cfg = ClientConfig::builder_with_provider(p.clone())
            .with_safe_default_protocol_versions()
            .expect("протоколы TLS по умолчанию")
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AcceptAll(p)))
            .with_no_client_auth();
        Arc::new(cfg)
    })
    .clone()
}

/// Принимает любой сертификат: для подключения по IP без SNI (как CERT_NONE в Python).
#[derive(Debug)]
struct AcceptAll(Arc<rustls::crypto::CryptoProvider>);

impl ServerCertVerifier for AcceptAll {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

fn client_config(verify: bool, alpn: &[&str], send_sni: bool) -> Arc<ClientConfig> {
    let base = if verify { verifying_config() } else { insecure_config() };
    if alpn.is_empty() && send_sni {
        return base;
    }
    let mut cfg = (*base).clone();
    cfg.alpn_protocols = alpn.iter().map(|a| a.as_bytes().to_vec()).collect();
    cfg.enable_sni = send_sni;
    Arc::new(cfg)
}

// ---------- HTTP ----------

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(timeout)
        .user_agent(USER_AGENT)
        .tls_config(verifying_config())
        .try_proxy_from_env(true)
        .build()
}

fn ureq_error(e: ureq::Error) -> Error {
    match e {
        ureq::Error::Status(code, _) => Error(format!("HTTP {code}")),
        ureq::Error::Transport(t) => Error(t.to_string()),
    }
}

fn open(url: &str, timeout: Duration) -> Res<ureq::Response> {
    agent(timeout).get(url).set("Cache-Control", "no-cache").call().map_err(ureq_error)
}

/// GET с User-Agent pipo-alexey и Cache-Control: no-cache. Не 2xx — ошибка "HTTP 404" и т.п.
pub fn http_get(url: &str, timeout: Duration) -> Res<Vec<u8>> {
    let resp = open(url, timeout)?;
    let mut out = Vec::new();
    resp.into_reader().take(MAX_BODY + 1).read_to_end(&mut out)?;
    if out.len() as u64 > MAX_BODY {
        crate::bail!("слишком большой ответ: {url}");
    }
    Ok(out)
}

pub fn http_get_text(url: &str, timeout: Duration) -> Res<String> {
    let b = http_get(url, timeout)?;
    Ok(match String::from_utf8(b) {
        Ok(s) => s,
        Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
    })
}

/// Скачать в dest через dest.part; прогресс — в job; sha256 не совпал — ошибка и файл удалён.
pub fn download(url: &str, dest: &Path, sha256: Option<&str>, job: Option<&Job>) -> Res<PathBuf> {
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let name = dest.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = dest.with_file_name(format!("{name}.part"));
    let res = download_to(url, &tmp, job);
    let (done, digest) = match res {
        Ok(v) => v,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            if let Some(j) = job {
                j.set_progress(None);
            }
            return Err(e);
        }
    };
    if let Some(want) = sha256.filter(|s| !s.is_empty()) {
        if !digest.eq_ignore_ascii_case(want) {
            let _ = std::fs::remove_file(&tmp);
            if let Some(j) = job {
                j.set_progress(None);
            }
            crate::bail!("контрольная сумма скачанного файла не совпала — файл не установлен");
        }
    }
    std::fs::rename(&tmp, dest).map_err(|e| Error(format!("не удалось записать {}: {e}", dest.display())))?;
    if let Some(j) = job {
        j.set_progress(None);
        let checked = sha256.is_some_and(|s| !s.is_empty());
        j.say(format!(
            "Скачано {:.1} МБ{}",
            done as f64 / 1024.0 / 1024.0,
            if checked { ", sha256 совпадает" } else { "" }
        ));
        if !checked {
            j.say_level("GitHub не прислал контрольную сумму — файл не проверен", Level::Warn);
        }
    }
    Ok(dest.to_path_buf())
}

/// Поток в файл кусками по 256 КБ: (байт, sha256 hex).
fn download_to(url: &str, tmp: &Path, job: Option<&Job>) -> Res<(u64, String)> {
    let resp = agent(Duration::from_secs(30)).get(url).call().map_err(ureq_error)?;
    let total: u64 = resp.header("Content-Length").and_then(|v| v.trim().parse().ok()).unwrap_or(0);
    let mut r = resp.into_reader();
    let mut f = std::fs::File::create(tmp)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut done = 0u64;
    loop {
        let n = match r.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        };
        f.write_all(&buf[..n])?;
        h.update(&buf[..n]);
        done += n as u64;
        if let Some(j) = job {
            if total > 0 {
                j.set_progress(Some(done as f64 / total as f64));
            }
        }
    }
    f.flush()?;
    drop(f);
    let digest = h.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        hex.push_str(&format!("{b:02x}"));
    }
    Ok((done, hex))
}

// ---------- TLS-сокет ----------

pub type TlsStream = rustls::StreamOwned<rustls::ClientConnection, TcpStream>;

/// TCP-подключение с таймаутом к первому отвечающему адресу; таймауты чтения/записи — на сокете.
pub fn tcp_connect(addr: &str, port: u16, timeout: Duration) -> io::Result<TcpStream> {
    let addrs: Vec<SocketAddr> = (addr, port).to_socket_addrs()?.collect();
    let mut last = io::Error::new(io::ErrorKind::NotFound, format!("{addr}: нет адресов"));
    for a in addrs {
        match TcpStream::connect_timeout(&a, timeout) {
            Ok(s) => {
                s.set_read_timeout(Some(timeout))?;
                s.set_write_timeout(Some(timeout))?;
                let _ = s.set_nodelay(true);
                return Ok(s);
            }
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// TLS поверх готового TCP: рукопожатие сразу. server — имя для проверки сертификата (или IP).
pub fn tls_wrap(sock: TcpStream, server: &str, send_sni: bool, alpn: &[&str], verify: bool) -> io::Result<TlsStream> {
    let name = server.trim_start_matches('[').trim_end_matches(']');
    let server_name: ServerName<'static> = match name.parse::<IpAddr>() {
        Ok(ip) => ServerName::IpAddress(ip.into()),
        Err(_) => ServerName::try_from(name.to_owned())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, format!("некорректное имя сервера: {name}")))?,
    };
    let conn = ClientConnection::new(client_config(verify, alpn, send_sni), server_name)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let mut tls = rustls::StreamOwned::new(conn, sock);
    while tls.conn.is_handshaking() {
        tls.conn.complete_io(&mut tls.sock)?;
    }
    Ok(tls)
}

/// То же, что tls_connect, но с io::Error (видно таймаут и прочие виды ошибок).
pub fn tls_connect_io(addr: &str, port: u16, sni: Option<&str>, alpn: &[&str], verify: bool, timeout: Duration) -> io::Result<TlsStream> {
    let sock = tcp_connect(addr, port, timeout)?;
    tls_wrap(sock, sni.unwrap_or(addr), sni.is_some(), alpn, verify)
}

/// TLS поверх TCP. verify=false — без проверки сертификата (для IP без SNI). alpn — например ["http/1.1"].
/// sni=None — не отправлять SNI (подключение по IP).
pub fn tls_connect(addr: &str, port: u16, sni: Option<&str>, alpn: &[&str], verify: bool, timeout: Duration) -> Res<TlsStream> {
    tls_connect_io(addr, port, sni, alpn, verify, timeout).map_err(|e| Error(format!("{}: {e}", err_name(&e))))
}

/// Имя вида ошибки в духе Python (TimeoutError, SSLError…) — для подписи шага проверки.
pub fn err_name(e: &io::Error) -> &'static str {
    use io::ErrorKind::*;
    if e.get_ref().is_some_and(|i| i.is::<rustls::Error>()) {
        return "SSLError";
    }
    match e.kind() {
        TimedOut | WouldBlock => "TimeoutError",
        ConnectionRefused => "ConnectionRefusedError",
        ConnectionReset => "ConnectionResetError",
        ConnectionAborted => "ConnectionAbortedError",
        UnexpectedEof => "SSLEOFError",
        InvalidData => "SSLError",
        _ => "OSError",
    }
}

pub fn tls_version_name(v: Option<rustls::ProtocolVersion>) -> String {
    match v {
        Some(rustls::ProtocolVersion::TLSv1_3) => "TLSv1.3".into(),
        Some(rustls::ProtocolVersion::TLSv1_2) => "TLSv1.2".into(),
        Some(other) => format!("{other:?}"),
        None => "?".into(),
    }
}

// ---------- проверка сайта ----------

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

fn step(name: &str, ok: bool, detail: impl Into<String>) -> Step {
    Step { step: name.into(), ok, detail: detail.into() }
}

fn cut(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// Открывается ли сайт прямо сейчас: DNS → TCP:443 → TLS (версия) → HTTP HEAD (первая строка ответа).
/// value — уже нормализованный домен или IP (kind_is_domain говорит, слать ли SNI).
pub fn check_host(value: &str, kind_is_domain: bool) -> HostCheck {
    let t0 = Instant::now();
    let mut steps = Vec::new();
    if let Err(e) = check_steps(value, kind_is_domain, t0, &mut steps) {
        let names = ["dns", "tcp", "tls", "http"];
        let name = names[steps.len().min(3)];
        let detail = if name == "dns" { e.to_string() } else { format!("{}: {}", err_name(&e), cut(&e.to_string(), 160)) };
        steps.push(step(name, false, detail));
    }
    let ok = steps.len() == 4 && steps.iter().all(|s| s.ok);
    HostCheck { host: value.to_owned(), ok, ms: t0.elapsed().as_millis() as u64, steps }
}

fn check_steps(value: &str, domain: bool, t0: Instant, steps: &mut Vec<Step>) -> io::Result<()> {
    let ip = (value, 443u16)
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "нет адресов"))?;
    steps.push(step("dns", true, ip.ip().to_string()));
    let sock = TcpStream::connect_timeout(&ip, Duration::from_secs(5))?;
    sock.set_read_timeout(Some(Duration::from_secs(5)))?;
    sock.set_write_timeout(Some(Duration::from_secs(5)))?;
    steps.push(step("tcp", true, format!("{} мс", t0.elapsed().as_millis())));
    let mut tls = tls_wrap(sock, value, domain, &[], domain)?;
    tls.sock.set_read_timeout(Some(Duration::from_secs(6)))?;
    tls.sock.set_write_timeout(Some(Duration::from_secs(6)))?;
    steps.push(step("tls", true, tls_version_name(tls.conn.protocol_version())));
    let head = format!("HEAD / HTTP/1.1\r\nHost: {value}\r\nUser-Agent: Mozilla/5.0\r\nConnection: close\r\n\r\n");
    tls.write_all(head.as_bytes())?;
    tls.flush()?;
    let mut buf = [0u8; 256];
    let n = match tls.read(&mut buf) {
        Ok(n) => n,
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => 0,
        Err(e) => return Err(e),
    };
    let text: String = buf[..n].iter().map(|&b| b as char).collect(); // latin-1, как в Python
    let first = text.split("\r\n").next().unwrap_or("").to_owned();
    if first.is_empty() {
        steps.push(step("http", false, "пустой ответ"));
    } else {
        steps.push(step("http", true, first));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configs_are_shared() {
        assert!(Arc::ptr_eq(&client_config(true, &[], true), &client_config(true, &[], true)));
        assert!(!client_config(false, &["http/1.1"], false).enable_sni);
        assert_eq!(client_config(true, &["http/1.1"], true).alpn_protocols, vec![b"http/1.1".to_vec()]);
    }

    #[test]
    fn version_names() {
        assert_eq!(tls_version_name(Some(rustls::ProtocolVersion::TLSv1_3)), "TLSv1.3");
        assert_eq!(tls_version_name(Some(rustls::ProtocolVersion::TLSv1_2)), "TLSv1.2");
    }

    #[test]
    fn dns_failure_is_first_step() {
        let r = check_host("nonexistent.invalid", true);
        assert!(!r.ok);
        assert_eq!(r.steps.len(), 1);
        assert_eq!(r.steps[0].step, "dns");
    }

    /// Ручная проверка с сетью: cargo test core::net -- --ignored
    #[test]
    #[ignore]
    fn live_https() {
        let r = check_host("github.com", true);
        assert!(r.ok, "{r:?}");
        let r = check_host("1.1.1.1", false);
        assert!(r.ok, "{r:?}");
        let b = http_get_text("https://raw.githubusercontent.com/Flowseal/zapret-discord-youtube/main/.service/version.txt", Duration::from_secs(15)).unwrap();
        assert!(!b.trim().is_empty());
        assert!(http_get("https://api.github.com/repos/Flowseal/zapret-discord-youtube/nope", Duration::from_secs(15))
            .unwrap_err()
            .0
            .starts_with("HTTP 404"));
    }
}

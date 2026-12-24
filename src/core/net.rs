//! Сеть: HTTPS-запросы (ureq + rustls), скачивание с sha256, TLS-сокет для DoH/DoT,
//! проверка «открывается ли сайт» для вкладки «Сплит».
//! КОНТРАКТ: сигнатуры общие; реализация переносится из updater.http_get/download и api.check_host.

use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, OnceLock};
use std::time::{Duration, Instant};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::{verify_server_name, Resumption};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::server::ParsedCertificate;
use rustls::{AlertDescription, ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme};
use sha2::{Digest, Sha256};

use super::jobs::{Job, Level};
use super::{Error, Res};

pub const USER_AGENT: &str = "pipo-alexey";

/// Самый большой ответ, который читаем в память (списки, JSON релизов). Больше — ошибка.
const MAX_BODY: u64 = 64 * 1024 * 1024;

// ---------- конфигурации rustls ----------
//
// Маленькие конфигурации на весь процесс: с проверкой сертификата (корни webpki-roots), без неё и строго TLS 1.3.
// У первых двух ALPN и отключение SNI — в короткоживущей копии на одно соединение.

// ring без постквантового обмена ключами — ровно то, что умеет и Python ssl; aws-lc не тянем ради размера
#[allow(deprecated)]
pub(super) fn provider() -> Arc<rustls::crypto::CryptoProvider> {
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
            .with_custom_certificate_verifier(Arc::new(AnyIssuer { provider: p, check_name: false }))
            .with_no_client_auth();
        Arc::new(cfg)
    })
    .clone()
}

/// Только TLS 1.3 — для проверки сайтов там, где curl его не умеет. Сертификат нужен на имя сайта, а кем он
/// выдан, не смотрим: антивирус с проверкой HTTPS подписывает сайты сам, и корень его лежит в хранилище Windows.
/// Поэтому сайт, которому не верит Windows (банк с сертификатом Минцифры), здесь откроется, а у curl — нет.
fn tls13_config() -> Arc<ClientConfig> {
    static CFG: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    CFG.get_or_init(|| {
        let mut p = (*provider()).clone();
        // ключ rustls шлёт только для первой группы; X25519 берут почти все, а P-384 просят заменить — лишний обмен
        p.kx_groups.sort_by_key(|g| g.name() != rustls::NamedGroup::X25519);
        let p = Arc::new(p);
        let mut cfg = ClientConfig::builder_with_provider(p.clone())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .expect("TLS 1.3")
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AnyIssuer { provider: p, check_name: true }))
            .with_no_client_auth();
        cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
        cfg.resumption = Resumption::disabled(); // каждое рукопожатие с нуля, как у curl
        Arc::new(cfg)
    })
    .clone()
}

/// Принимает любой сертификат, не глядя на срок и подпись: для подключения по IP без SNI (как CERT_NONE в
/// Python). С check_name сверяет имя: сертификат на чужое — это заглушка провайдера.
#[derive(Debug)]
struct AnyIssuer {
    provider: Arc<rustls::crypto::CryptoProvider>,
    check_name: bool,
}

impl ServerCertVerifier for AnyIssuer {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if self.check_name {
            verify_server_name(&ParsedCertificate::try_from(end_entity)?, server_name)?;
        }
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
        self.provider.signature_verification_algorithms.supported_schemes()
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
    handshake(sock, server, client_config(verify, alpn, send_sni))
}

fn handshake<S: Read + Write>(sock: S, server: &str, config: Arc<ClientConfig>) -> io::Result<rustls::StreamOwned<ClientConnection, S>> {
    let name = server.trim_start_matches('[').trim_end_matches(']');
    let server_name: ServerName<'static> = match name.parse::<IpAddr>() {
        Ok(ip) => ServerName::IpAddress(ip.into()),
        Err(_) => ServerName::try_from(name.to_owned())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, format!("некорректное имя сервера: {name}")))?,
    };
    let conn = ClientConnection::new(config, server_name).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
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

/// Соединение с общим сроком: сервер, который шлёт по байту, его не растянет.
pub struct Timed {
    sock: TcpStream,
    pub until: Instant,
}

/// Сколько осталось до срока; вышел — ошибка TimedOut.
fn left(until: Instant) -> io::Result<Duration> {
    until.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()).ok_or_else(|| io::ErrorKind::TimedOut.into())
}

impl Read for Timed {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.sock.set_read_timeout(Some(left(self.until)?))?;
        self.sock.read(buf)
    }
}

impl Write for Timed {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.sock.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.sock.flush()
    }
}

/// Подключение к сайту не позже until вместе с DNS: молчащий сервер имён Windows сама ждёт дольше.
pub fn connect_until(host: &str, port: u16, until: Instant) -> io::Result<Timed> {
    let (tx, rx) = mpsc::channel();
    let host = host.to_owned();
    std::thread::spawn(move || tx.send((host.as_str(), port).to_socket_addrs()));
    let addrs = rx.recv_timeout(left(until)?).map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??;
    let sock = first_of(addrs, until)?;
    let _ = sock.set_nodelay(true);
    Ok(Timed { sock, until })
}

/// TCP к первому ответившему адресу. Молчащего до конца не ждём: через 200 мс, как и curl, пробуем рядом следующий.
fn first_of(addrs: impl Iterator<Item = SocketAddr>, until: Instant) -> io::Result<TcpStream> {
    let (tx, rx) = mpsc::channel();
    let mut why = io::Error::new(io::ErrorKind::NotFound, "нет адресов");
    for addr in addrs {
        let (tx, left) = (tx.clone(), left(until)?);
        std::thread::spawn(move || tx.send(TcpStream::connect_timeout(&addr, left)));
        match rx.recv_timeout(left.min(Duration::from_millis(200))) {
            Ok(Ok(sock)) => return Ok(sock),
            Ok(Err(e)) => why = e,
            Err(_) => {}
        }
    }
    drop(tx); // новых не будет — дожидаемся начатых
    loop {
        match rx.recv_timeout(left(until)?) {
            Ok(Ok(sock)) => return Ok(sock),
            Ok(Err(e)) => why = e,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(why),
        }
    }
}

/// Рукопожатие строго по TLS 1.3. Сервер сообщил, что не умеет его, — ошибка Unsupported.
pub fn tls13_wrap(sock: Timed, host: &str) -> io::Result<rustls::StreamOwned<ClientConnection, Timed>> {
    handshake(sock, host, tls13_config()).map_err(|e| match e.get_ref().and_then(|i| i.downcast_ref()) {
        Some(rustls::Error::AlertReceived(AlertDescription::ProtocolVersion)) => {
            io::Error::new(io::ErrorKind::Unsupported, "unsupported protocol version")
        }
        _ => e,
    })
}

/// Отправить HTTP-запрос и прочитать первую строку ответа. Пустая — сервер закрыл соединение молча.
pub fn first_line(tls: &mut (impl Read + Write), request: &str) -> io::Result<String> {
    tls.write_all(request.as_bytes())?;
    tls.flush()?;
    let mut buf = [0u8; 256];
    let n = match tls.read(&mut buf) {
        Ok(n) => n,
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => 0,
        Err(e) => return Err(e),
    };
    let text: String = buf[..n].iter().map(|&b| b as char).collect(); // latin-1, как в Python
    Ok(text.split("\r\n").next().unwrap_or("").to_owned())
}

/// Вышло время: по описанию std, таймаут сокета бывает любого из этих двух видов.
pub fn is_timeout(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock)
}

/// Имя вида ошибки в духе Python (TimeoutError, SSLError…) — для подписи шага проверки.
pub fn err_name(e: &io::Error) -> &'static str {
    use io::ErrorKind::*;
    if e.get_ref().is_some_and(|i| i.is::<rustls::Error>()) {
        return "SSLError";
    }
    match e.kind() {
        _ if is_timeout(e) => "TimeoutError",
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
    let first = first_line(&mut tls, &head)?;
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
    fn tls13_hello_starts_with_the_key_most_servers_take() {
        // с другой первой группой почти каждый сайт просит повторить приветствие, и рукопожатие выходит дольше, чем у curl
        assert_eq!(tls13_config().crypto_provider().kx_groups[0].name(), rustls::NamedGroup::X25519);
    }

    #[test]
    fn version_names() {
        assert_eq!(tls_version_name(Some(rustls::ProtocolVersion::TLSv1_3)), "TLSv1.3");
        assert_eq!(tls_version_name(Some(rustls::ProtocolVersion::TLSv1_2)), "TLSv1.2");
    }

    #[test]
    fn silent_address_does_not_hold_the_next_one() {
        // закрытый порт на своём компьютере Windows проверяет около двух секунд, всё это время он молчит
        let bind = || std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let (listening, gone) = (bind(), bind());
        let (open, closed) = (listening.local_addr().unwrap(), gone.local_addr().unwrap());
        drop(gone);
        let t0 = Instant::now();
        let sock = first_of([closed, open].into_iter(), t0 + Duration::from_secs(2)).unwrap();
        assert_eq!(sock.peer_addr().unwrap(), open);
        assert!(t0.elapsed() < Duration::from_secs(1), "{:?}", t0.elapsed());
        // не ответил никто — отказ не позже срока
        let t0 = Instant::now();
        assert!(is_timeout(&first_of([closed, closed].into_iter(), t0 + Duration::from_millis(400)).unwrap_err()));
        assert!(t0.elapsed() < Duration::from_secs(1), "{:?}", t0.elapsed());
        assert_eq!(first_of(std::iter::empty(), t0 + Duration::from_secs(9)).unwrap_err().kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn server_that_drips_bytes_cannot_stretch_the_deadline() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut sock, _) = l.accept().unwrap();
            while sock.write_all(b".").is_ok() {
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        let t0 = Instant::now();
        let mut sock = connect_until("127.0.0.1", port, t0 + Duration::from_millis(400)).unwrap();
        assert!(is_timeout(&sock.read_exact(&mut [0; 200]).unwrap_err()));
        assert!(t0.elapsed() < Duration::from_secs(1), "{:?}", t0.elapsed());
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

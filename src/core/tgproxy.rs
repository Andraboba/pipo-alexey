//! TG WS Proxy (Flowseal/tg-ws-proxy) — локальный MTProto-прокси для Telegram Desktop.
//! Перенесено из app/tgproxy.py.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Map, Value};

use super::gamelink::{self, HomeNet};
use super::{firewall, settings, winutil, Res};
use crate::bail;

pub const APP_NAME: &str = "TgWsProxy";
pub const EXE_NAME: &str = "TgWsProxy.exe";
const VERSION_FILE: &str = "tgwsproxy_version.txt";
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

fn env_path(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os(name).unwrap_or_default())
}

pub fn find_exe() -> Option<PathBuf> {
    let s = settings::load();
    let mut candidates: Vec<PathBuf> = s.tg_exe.iter().map(PathBuf::from).collect();
    candidates.push(PathBuf::from(&s.zapret_dir).join(EXE_NAME));
    candidates.push(env_path("LOCALAPPDATA").join("Programs").join(APP_NAME).join(EXE_NAME));
    candidates.push(env_path("USERPROFILE").join("Downloads").join(EXE_NAME));
    candidates.into_iter().find(|c| c.is_file())
}

fn config_dir(exe: Option<&Path>) -> PathBuf {
    // portable-режим самого приложения: папка TgWsProxy_data рядом с exe
    if let Some(dir) = exe.and_then(Path::parent).map(|p| p.join("TgWsProxy_data")).filter(|d| d.is_dir()) {
        return dir;
    }
    let base = std::env::var_os("APPDATA").or_else(|| std::env::var_os("USERPROFILE")).unwrap_or_default();
    PathBuf::from(base).join(APP_NAME)
}

fn read_config(exe: Option<&Path>) -> Map<String, Value> {
    std::fs::read_to_string(config_dir(exe).join("config.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(t.trim_start_matches('\u{feff}')).ok())
        .and_then(|v| match v {
            Value::Object(m) => Some(m),
            _ => None,
        })
        .unwrap_or_default()
}

pub fn local_version(exe: Option<&Path>) -> Option<String> {
    let exe = exe?;
    if let Some(dir) = exe.parent() {
        if let Ok(v) = std::fs::read_to_string(dir.join(VERSION_FILE)) {
            let v = v.trim_start_matches('\u{feff}').trim();
            if !v.is_empty() {
                return Some(v.to_owned());
            }
        }
    }
    let v = winutil::file_version(exe)?;
    Some(format!("v{}", v.split('.').take(3).collect::<Vec<_>>().join(".")))
}

pub fn write_version(exe: &Path, version: &str) -> Res<()> {
    let dir = exe.parent().unwrap_or(Path::new("."));
    settings::write_text_atomic(&dir.join(VERSION_FILE), version)
}

/// Значение из JSON как его напечатал бы Python в f-строке (строка — без кавычек).
fn plain(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn truthy(v: Option<&Value>) -> Option<&Value> {
    v.filter(|v| match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::String(s) => !s.is_empty(),
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    })
}

fn proxy_link(cfg: &Map<String, Value>) -> Option<String> {
    let host = own_host(cfg).unwrap_or_else(|| "127.0.0.1".into());
    link_to(cfg, &host)
}

/// Адрес, вписанный в настройки прокси. None — слушает все сразу.
fn own_host(cfg: &Map<String, Value>) -> Option<String> {
    let host = truthy(cfg.get("host")).map_or_else(|| "127.0.0.1".into(), plain);
    (host != "0.0.0.0" && host != "::").then_some(host)
}

fn link_to(cfg: &Map<String, Value>, host: &str) -> Option<String> {
    let secret = plain(truthy(cfg.get("secret"))?);
    let port = cfg.get("port").map(plain).unwrap_or_else(|| "1443".into());
    Some(format!("tg://proxy?server={host}&port={port}&secret=dd{secret}"))
}

/// Telegram на телефоне в домашней сети через этот компьютер.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Phone {
    /// прокси слушает не только сам компьютер
    pub on: bool,
    /// ссылка для телефона; None — компьютер сейчас не за роутером
    pub link: Option<String>,
    /// брандмауэр Windows пускает телефон
    pub let_in: bool,
}

/// let_in — пускает ли к прокси брандмауэр из этой подсети. Спрашиваем, только если есть зачем: состояние снимают
/// каждые три секунды.
fn phone(cfg: &Map<String, Value>, home: impl Fn() -> Option<HomeNet>, let_in: impl Fn(&str) -> bool) -> Phone {
    let own = own_host(cfg);
    if own.as_deref().is_some_and(|h| matches!(h, "127.0.0.1" | "::1" | "localhost")) {
        return Phone::default();
    }
    let home = home();
    let host = own.or_else(|| home.as_ref().map(|h| h.ip.to_string()));
    Phone { on: true, link: host.and_then(|h| link_to(cfg, &h)), let_in: home.is_some_and(|h| let_in(&h.subnet)) }
}

/// Слушать домашнюю сеть или только сам компьютер. Прокси прочтёт это, когда запустится.
pub fn listen(exe: &Path, home: bool) -> Res<()> {
    let mut cfg = read_config(Some(exe));
    if truthy(cfg.get("secret")).is_none() {
        bail!("сначала запустите прокси: он создаст ключ для ссылки");
    }
    cfg.insert("host".into(), if home { "0.0.0.0" } else { "127.0.0.1" }.into());
    settings::write_text_atomic(&config_dir(Some(exe)).join("config.json"), &serde_json::to_string_pretty(&cfg)?)
}

fn autostart_matches(val: Option<String>, exe: Option<&Path>) -> bool {
    let Some(val) = val else { return false };
    let val = val.trim();
    !val.is_empty() && exe.is_none_or(|e| val.trim_matches('"').to_lowercase() == e.to_string_lossy().to_lowercase())
}

fn autostart_enabled(exe: Option<&Path>) -> bool {
    autostart_matches(winutil::reg_get_string(false, RUN_KEY, APP_NAME), exe)
}

/// Тот же формат, что пишет само приложение: значение TgWsProxy = "путь\TgWsProxy.exe".
pub fn set_autostart(exe: &Path, enabled: bool) -> Res<()> {
    if enabled {
        winutil::reg_set_string(false, RUN_KEY, APP_NAME, &format!("\"{}\"", exe.display()))
    } else {
        winutil::reg_delete_value(false, RUN_KEY, APP_NAME)
    }
}

/// Прокси перенесли, а Windows при входе зовёт его из прежней папки — поправить путь.
pub fn repair_autostart() -> Res<()> {
    let Some(old) = winutil::reg_get_string(false, RUN_KEY, APP_NAME).filter(|v| !v.trim().is_empty()) else { return Ok(()) };
    match find_exe() {
        Some(exe) if !Path::new(old.trim().trim_matches('"')).exists() => set_autostart(&exe, true),
        _ => Ok(()),
    }
}

fn image(exe: Option<&Path>) -> String {
    exe.and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| EXE_NAME.into())
}

pub fn running(exe: Option<&Path>) -> bool {
    winutil::process_running(&image(exe))
}

pub fn start(exe: &Path) -> Res<()> {
    if !running(Some(exe)) {
        winutil::launch_unelevated(exe)?;
    }
    Ok(())
}

pub fn stop(exe: Option<&Path>) {
    winutil::kill_process(&image(exe));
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
    pub phone: Phone,
    pub autostart: bool,
    pub config_dir: String,
}

fn host_port(cfg: &Map<String, Value>) -> (String, u16) {
    let host = cfg.get("host").and_then(Value::as_str).unwrap_or("127.0.0.1").to_owned();
    let port = cfg
        .get("port")
        .and_then(|p| p.as_u64().or_else(|| p.as_str().and_then(|s| s.trim().parse().ok())))
        .and_then(|p| u16::try_from(p).ok())
        .unwrap_or(1443);
    (host, port)
}

pub fn status() -> Status {
    let exe = find_exe();
    let exe = exe.as_deref();
    let cfg = read_config(exe);
    let (host, port) = host_port(&cfg);
    let running = running(exe);
    Status {
        installed: exe.is_some(),
        exe: exe.map(|e| e.display().to_string()),
        version: local_version(exe),
        running,
        // закрытый порт Windows проверяет все 400 мс, а не работает прокси — и слушать некому
        listening: running && winutil::port_open(&host, port, Duration::from_millis(400)),
        link: proxy_link(&cfg),
        phone: phone(&cfg, gamelink::home, |subnet| exe.is_some_and(|e| firewall::is_open(e, port, subnet))),
        autostart: autostart_enabled(exe),
        config_dir: config_dir(exe).display().to_string(),
        host,
        port,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::zapret::testkit::temp_dir;

    fn cfg(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn link_like_python() {
        assert_eq!(proxy_link(&cfg(serde_json::json!({}))), None);
        assert_eq!(proxy_link(&cfg(serde_json::json!({"secret": ""}))), None);
        assert_eq!(
            proxy_link(&cfg(serde_json::json!({"secret": "abc", "host": "0.0.0.0", "port": 1444}))).as_deref(),
            Some("tg://proxy?server=127.0.0.1&port=1444&secret=ddabc")
        );
        assert_eq!(
            proxy_link(&cfg(serde_json::json!({"secret": "abc", "host": ""}))).as_deref(),
            Some("tg://proxy?server=127.0.0.1&port=1443&secret=ddabc")
        );
        assert_eq!(host_port(&cfg(serde_json::json!({"host": "::", "port": 99999}))), ("::".into(), 1443));
        assert_eq!(host_port(&cfg(serde_json::json!({"port": 2000}))), ("127.0.0.1".into(), 2000));
    }

    #[test]
    fn phone_goes_to_the_address_behind_the_router() {
        let home = || Some(HomeNet { ip: [192, 168, 1, 50].into(), subnet: "дом".into() });
        let ask = |host: &str| phone(&cfg(serde_json::json!({"secret": "abc", "host": host})), home, |net| net == "дом");
        assert_eq!(ask("0.0.0.0"), Phone { on: true, link: Some("tg://proxy?server=192.168.1.50&port=1443&secret=ddabc".into()), let_in: true });
        assert_eq!(ask("10.0.0.7").link.as_deref(), Some("tg://proxy?server=10.0.0.7&port=1443&secret=ddabc"), "вписали адрес руками");
        // слушает только себя: ни сеть, ни брандмауэр не спрашиваем
        let own = phone(&cfg(serde_json::json!({"secret": "abc"})), || panic!("лишний вопрос"), |_| panic!("лишний вопрос"));
        assert_eq!(own, Phone::default());
        let nowhere = phone(&cfg(serde_json::json!({"secret": "abc", "host": "0.0.0.0"})), || None, |_| true);
        assert_eq!(nowhere, Phone { on: true, link: None, let_in: false });
    }

    #[test]
    fn listening_changes_only_the_address() {
        let tmp = temp_dir("tg-listen");
        let exe = tmp.join(EXE_NAME);
        std::fs::create_dir_all(tmp.join("TgWsProxy_data")).unwrap();
        let file = tmp.join("TgWsProxy_data").join("config.json");
        assert!(listen(&exe, true).is_err(), "прокси ещё не запускали: ключа нет");
        assert!(!file.exists());
        std::fs::write(&file, r#"{"secret": "s", "port": 1500, "host": "127.0.0.1", "dc_ip": ["2:149.154.167.220"], "language": "ru"}"#).unwrap();
        listen(&exe, true).unwrap();
        let want = serde_json::json!({"secret": "s", "port": 1500, "host": "0.0.0.0", "dc_ip": ["2:149.154.167.220"], "language": "ru"});
        assert_eq!(Value::Object(read_config(Some(&exe))), want);
        listen(&exe, false).unwrap();
        assert_eq!(host_port(&read_config(Some(&exe))), ("127.0.0.1".into(), 1500));
        std::fs::write(&file, "{ сломан").unwrap();
        assert!(listen(&exe, true).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ сломан", "чужое не затираем");
    }

    #[test]
    fn autostart_value_compare() {
        let exe = Path::new(r"C:\Apps\TgWsProxy.exe");
        assert!(autostart_matches(Some(r#" "c:\apps\tgwsproxy.exe" "#.into()), Some(exe)));
        assert!(!autostart_matches(Some(r#""D:\other.exe""#.into()), Some(exe)));
        assert!(autostart_matches(Some("x".into()), None));
        assert!(!autostart_matches(Some("  ".into()), None));
        assert!(!autostart_matches(None, None));
    }

    #[test]
    fn version_file_and_portable_config() {
        let tmp = temp_dir("tg");
        let exe = tmp.join(EXE_NAME);
        std::fs::write(&exe, b"not an exe").unwrap();
        assert_eq!(local_version(Some(&exe)), None);
        write_version(&exe, "v1.2.3").unwrap();
        assert_eq!(local_version(Some(&exe)).as_deref(), Some("v1.2.3"));
        assert_eq!(local_version(None), None);
        std::fs::create_dir_all(tmp.join("TgWsProxy_data")).unwrap();
        std::fs::write(tmp.join("TgWsProxy_data").join("config.json"), r#"{"secret": "s", "port": 1500}"#).unwrap();
        assert_eq!(config_dir(Some(&exe)), tmp.join("TgWsProxy_data"));
        assert_eq!(host_port(&read_config(Some(&exe))).1, 1500);
        assert_eq!(image(Some(&exe)), EXE_NAME);
        assert_eq!(image(None), EXE_NAME);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}

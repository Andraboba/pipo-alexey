//! Работа с установленным запретом (ядро zapret2, winws2.exe), наборы стратегий Flowseal и kinlay0,
//! игровой фильтр, YouTube WS, режим IPSet, служба `zapret`.
//! Перенесено из app/zapret.py. Службой управляем через API SCM (OpenSCManager/CreateService/
//! ChangeServiceConfig/StartService/ControlService/DeleteService), а не через sc.exe.
//!
//! Стратегии берутся из двух наборов, и в интерфейсе это один общий список:
//!   * Flowseal — основная папка: в ней списки, игровой фильтр, YouTube WS, сплит;
//!   * kinlay0 — своя папка со своими winws2.exe и lua; её .bat показываются с пометкой « [kinlay0]»,
//!     а списки и настройки берут из основной папки.
//!
//! Служба, которую поставил service.bat kinlay0, живёт по спискам и настройкам папки kinlay0, пока стратегию
//! не выберут в программе.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows_sys::Win32::System::Services::{
    ChangeServiceConfig2W, ChangeServiceConfigW, CloseServiceHandle, ControlService, CreateServiceW, DeleteService,
    OpenSCManagerW, OpenServiceW, QueryServiceStatus, StartServiceW, SC_HANDLE, SC_MANAGER_CONNECT,
    SC_MANAGER_CREATE_SERVICE, SERVICE_ALL_ACCESS, SERVICE_AUTO_START, SERVICE_CHANGE_CONFIG,
    SERVICE_CONFIG_DESCRIPTION, SERVICE_CONTROL_STOP, SERVICE_DEMAND_START, SERVICE_DESCRIPTIONW,
    SERVICE_ERROR_NORMAL, SERVICE_NO_CHANGE, SERVICE_QUERY_STATUS, SERVICE_START, SERVICE_STATUS, SERVICE_STOP,
    SERVICE_WIN32_OWN_PROCESS,
};

use super::closed::Closed;
use super::programs::{self, Programs};
use super::settings::{self, read_text, write_text_atomic};
use super::winutil::{self, wide};
use super::{Error, Res};
use crate::bail;

pub const SERVICE: &str = "zapret";
pub const STRATEGY_REG_KEY: &str = r"SYSTEM\CurrentControlSet\Services\zapret";
pub const STRATEGY_REG_VALUE: &str = "zapret-discord-youtube";
pub const WINWS_EXE: &str = "winws2.exe";
/// winws.exe — zapret 1 из Flowseal до 2.0: пока папку не обновили, его ещё можно встретить запущенным
pub const LEGACY_EXE: &str = "winws.exe";
pub const FLOWSEAL_REPO: &str = "Flowseal/zapret-discord-youtube";
pub const FLOWSEAL_VERSION_URL: &str = "https://raw.githubusercontent.com/Flowseal/zapret-discord-youtube/main/.service/version.txt";
pub const KINLAY_REPO: &str = "kinlay0/zapret2-discord-youtube-strats";
pub const KINLAY_VERSION_URL: &str = "https://raw.githubusercontent.com/kinlay0/zapret2-discord-youtube-strats/main/.service/version.txt";
pub const KINLAY_TAG: &str = " [kinlay0]";
pub const PLACEHOLDER_IP: &str = "203.0.113.113/32";
pub const PLACEHOLDER_DOMAIN: &str = "domain.example.abc";
/// порт-заглушка, которую service.bat подставляет при выключенном игровом фильтре
pub const GAME_FILTER_OFF_PORT: &str = "12";
pub const DEFAULT_GAME_RANGE: &str = "1024-65535";

const DRIVERS: [&str; 2] = ["WinDivert", "WinDivert14"];
const DELETE_ACCESS: u32 = 0x0001_0000;
const ERROR_SERVICE_ALREADY_RUNNING: u32 = 1056;

pub fn winws_exe(root: &Path) -> PathBuf {
    root.join("bin").join(WINWS_EXE)
}

/// Процессы запрета: нынешний и от zapret 1.
pub const PROCESSES: [&str; 2] = [WINWS_EXE, LEGACY_EXE];

pub fn winws_running() -> bool {
    PROCESSES.iter().any(|e| winutil::process_running(e))
}

pub fn kill_winws() {
    for exe in PROCESSES {
        if winutil::process_running(exe) {
            winutil::kill_process(exe);
        }
    }
}

// ---------- наборы стратегий ----------

/// Сравнимый вид пути: настоящий (если папка есть) или абсолютный, без учёта регистра.
fn path_key(p: &Path) -> String {
    let full = std::fs::canonicalize(p).or_else(|_| std::path::absolute(p)).unwrap_or_else(|_| p.to_path_buf());
    let s = full.to_string_lossy().replace('/', "\\");
    let s = s.strip_prefix(r"\\?\").unwrap_or(&s);
    s.trim_end_matches('\\').to_lowercase()
}

fn same_dir(a: &Path, b: &Path) -> bool {
    path_key(a) == path_key(b)
}

/// Папка набора kinlay0; None — если в настройках та же папка, что и основная.
pub fn kinlay0_dir(zdir: &Path) -> Option<PathBuf> {
    kinlay0_of(zdir, &settings::kinlay0_dir())
}

fn kinlay0_of(zdir: &Path, kdir: &Path) -> Option<PathBuf> {
    (!same_dir(kdir, zdir)).then(|| kdir.to_path_buf())
}

/// Набор kinlay0, где бы он ни лежал: его service.bat проверяет обновления в своём репозитории.
fn is_kinlay0(root: &Path) -> bool {
    read_text(&root.join("service.bat")).is_ok_and(|t| t.contains(KINLAY_REPO))
}

pub fn local_version(root: &Path) -> Option<String> {
    if let Ok(text) = read_text(&root.join("service.bat")) {
        if let Some(v) = find_local_version(&text) {
            return Some(v);
        }
    }
    let v = std::fs::read_to_string(root.join("version.txt")).ok()?;
    let v = v.trim_start_matches('\u{feff}').trim();
    (!v.is_empty()).then(|| v.to_owned())
}

/// `set\s+"LOCAL_VERSION=([^"]+)"` — первое совпадение.
fn find_local_version(text: &str) -> Option<String> {
    let mut from = 0;
    while let Some(i) = text[from..].find("set") {
        let at = from + i;
        from = at + 3;
        let rest = &text[at + 3..];
        let trimmed = rest.trim_start();
        if trimmed.len() == rest.len() {
            continue; // нужен хотя бы один пробел
        }
        let Some(val) = trimmed.strip_prefix("\"LOCAL_VERSION=") else { continue };
        let Some(end) = val.find('"') else { continue };
        if end == 0 {
            continue;
        }
        return Some(val[..end].trim().to_owned());
    }
    None
}

pub fn is_legacy(root: &Path) -> bool {
    root.join("bin").join(LEGACY_EXE).is_file() && !winws_exe(root).is_file()
}

/// Как в service.bat: числа дополняются нулями до 8 знаков и сравниваются как строки.
fn natural_key(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 8);
    let mut digits = String::new();
    let flush = |digits: &mut String, out: &mut String| {
        if !digits.is_empty() {
            for _ in digits.chars().count()..8 {
                out.push('0');
            }
            out.push_str(digits);
            digits.clear();
        }
    };
    for c in name.chars() {
        if c.is_ascii_digit() {
            digits.push(c);
        } else {
            flush(&mut digits, &mut out);
            out.push(c);
        }
    }
    flush(&mut digits, &mut out);
    out.to_lowercase()
}

/// Имена .bat-стратегий набора без расширения, как их показывает service.bat.
fn pack_names(root: &Path) -> Vec<String> {
    if !winws_exe(root).is_file() {
        return Vec::new();
    }
    // рядом могли остаться .bat от zapret 1 — их не показываем
    let check = root.join("bin").join(LEGACY_EXE).is_file();
    let Ok(rd) = std::fs::read_dir(root) else { return Vec::new() };
    let mut names: Vec<String> = Vec::new();
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let lower = name.to_lowercase();
        if !lower.ends_with(".bat") || lower.starts_with("service") {
            continue;
        }
        if !e.path().is_file() {
            continue;
        }
        if check {
            match read_text(&e.path()) {
                Ok(t) if t.to_lowercase().contains(WINWS_EXE) => {}
                _ => continue,
            }
        }
        names.push(name[..name.len() - 4].to_owned());
    }
    names.sort_by_key(|n| n.to_lowercase());
    names.sort_by_cached_key(|n| natural_key(n));
    names
}

/// Общий список: сначала Flowseal, потом kinlay0 с пометкой « [kinlay0]».
pub fn list_strategies(zdir: &Path) -> Vec<String> {
    list_in(zdir, kinlay0_dir(zdir).as_deref())
}

fn list_in(zdir: &Path, kdir: Option<&Path>) -> Vec<String> {
    let mut names = pack_names(zdir);
    if let Some(k) = kdir {
        names.extend(pack_names(k).into_iter().map(|n| n + KINLAY_TAG));
    }
    names
}

pub fn strategy_pack(zdir: &Path, strategy: &str) -> PathBuf {
    pack_in(zdir, kinlay0_dir(zdir).as_deref(), strategy)
}

fn pack_in(zdir: &Path, kdir: Option<&Path>, strategy: &str) -> PathBuf {
    match kdir {
        Some(k) if strategy.ends_with(KINLAY_TAG) => k.to_path_buf(),
        _ => zdir.to_path_buf(),
    }
}

fn bat_in(zdir: &Path, kdir: Option<&Path>, strategy: &str) -> PathBuf {
    let root = pack_in(zdir, kdir, strategy);
    let name = if root != zdir { &strategy[..strategy.len() - KINLAY_TAG.len()] } else { strategy };
    root.join(format!("{name}.bat"))
}

// ---------- игровой фильтр ----------

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GameFilter {
    /// disabled | all | tcp | udp
    pub mode: String,
    pub tcp: String,
    pub udp: String,
}

impl Default for GameFilter {
    fn default() -> Self {
        Self { mode: "disabled".into(), tcp: DEFAULT_GAME_RANGE.into(), udp: DEFAULT_GAME_RANGE.into() }
    }
}

impl GameFilter {
    fn tcp_value(&self) -> &str {
        if matches!(self.mode.as_str(), "all" | "tcp") { &self.tcp } else { GAME_FILTER_OFF_PORT }
    }

    fn udp_value(&self) -> &str {
        if matches!(self.mode.as_str(), "all" | "udp") { &self.udp } else { GAME_FILTER_OFF_PORT }
    }

    /// Берёт ли фильтр этот порт UDP.
    pub fn takes_udp(&self, port: u16) -> bool {
        self.udp_value().split(',').any(|r| {
            let (a, b) = r.split_once('-').unwrap_or((r, r));
            a.parse().is_ok_and(|a: u16| a <= port) && b.parse().is_ok_and(|b: u16| port <= b)
        })
    }
}

/// `^[1-9]\d{0,4}$`
fn port_number(s: &str) -> Option<u32> {
    let b = s.as_bytes();
    if b.is_empty() || b.len() > 5 || b[0] == b'0' || !b.iter().all(u8::is_ascii_digit) {
        return None;
    }
    s.parse().ok()
}

/// "1024-65535" / "1024-1934,1936-65535" без пробелов, или None — если неверно.
pub fn validate_range(value: &str) -> Option<String> {
    let value = value.replace(' ', "");
    if value.is_empty() {
        return None;
    }
    for item in value.split(',') {
        let (a, b) = match item.split_once('-') {
            Some((a, b)) => (port_number(a)?, port_number(b)?),
            None => {
                let a = port_number(item)?;
                (a, a)
            }
        };
        if a > 65535 || b > 65535 || a > b {
            return None;
        }
    }
    Some(value)
}

fn game_filter_file(zdir: &Path) -> PathBuf {
    zdir.join("utils").join("game_filter.enabled")
}

/// Строки как str.splitlines() в Python.
pub(crate) fn py_lines(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = Some(text);
    std::iter::from_fn(move || {
        let s = rest?;
        if s.is_empty() {
            rest = None;
            return None;
        }
        let is_break = |c: char| matches!(c, '\n' | '\r' | '\x0b' | '\x0c' | '\x1c' | '\x1d' | '\x1e' | '\u{85}' | '\u{2028}' | '\u{2029}');
        match s.char_indices().find(|&(_, c)| is_break(c)) {
            Some((i, c)) => {
                let mut next = i + c.len_utf8();
                if c == '\r' && s[next..].starts_with('\n') {
                    next += 1;
                }
                rest = Some(&s[next..]);
                Some(&s[..i])
            }
            None => {
                rest = None;
                Some(s)
            }
        }
    })
}

pub fn read_game_filter(zdir: &Path) -> GameFilter {
    let mut gf = GameFilter::default();
    let Ok(text) = read_text(&game_filter_file(zdir)) else { return gf };
    let mut mode = "disabled".to_owned();
    for raw in py_lines(&text) {
        let (key, val) = raw.trim().split_once('=').unwrap_or((raw.trim(), ""));
        let (key, val) = (key.trim().to_lowercase(), val.trim());
        match key.as_str() {
            "mode" => mode = val.to_lowercase(),
            "all" => mode = "all".into(),
            "tcp" | "udp" => {
                if val.is_empty() {
                    mode = key.clone();
                } else if let Some(v) = validate_range(val) {
                    if key == "tcp" {
                        gf.tcp = v;
                    } else {
                        gf.udp = v;
                    }
                }
            }
            _ => {}
        }
    }
    gf.mode = if matches!(mode.as_str(), "all" | "tcp" | "udp") { mode } else { "disabled".into() };
    gf
}

pub fn write_game_filter(zdir: &Path, gf: &GameFilter) -> Res<()> {
    write_text_atomic(&game_filter_file(zdir), &format!("mode={}\ntcp={}\nudp={}\n", gf.mode, gf.tcp, gf.udp))
}

/// Сменить игровой фильтр — в настройках и в команде службы. true — служба запущена, нужен перезапуск.
pub fn set_game_filter(zdir: &Path, gf: &GameFilter) -> Res<bool> {
    set_game_filter_in(zdir, installed(zdir).as_ref(), gf)?;
    reconfigure_service(zdir)
}

/// Стоят ли в команде службы порты UDP из игрового фильтра. service.bat меняет фильтр только в файле, команда остаётся прежней.
pub fn service_has_filter(gf: &GameFilter) -> bool {
    service_config().is_some_and(|(_, cmd)| command_has_filter(&cmd, gf))
}

fn command_has_filter(cmd: &str, gf: &GameFilter) -> bool {
    plain_args(cmd).iter().any(|a| a.starts_with("--wf-udp") && a.contains(&gf.udp))
}

/// Игровой фильтр, с которым работает служба; службы нет — из основной папки.
fn game_filter_in(zdir: &Path, service: Option<&Installed>) -> GameFilter {
    read_game_filter(service.map_or(zdir, |s| &s.zdir))
}

/// Служба может жить по настройкам своей папки, а стратегия, выбранная в программе, берёт их из основной — пишем в обе.
fn set_game_filter_in(zdir: &Path, service: Option<&Installed>, gf: &GameFilter) -> Res<()> {
    // стратегии службы может уже не быть в наборе: узнаём об этом, пока ничего не поменяли
    if let Some(s) = service.filter(|s| !s.name.is_empty()) {
        build_bin_path_in(&s.zdir, s.kdir.as_deref(), &s.name, gf).map_err(|e| Error(format!("{e}. Выберите стратегию на «Пульте»")))?;
    }
    write_game_filter(zdir, gf)?;
    match service {
        Some(s) if s.zdir != zdir => write_game_filter(&s.zdir, gf),
        _ => Ok(()),
    }
}

// ---------- YouTube WS ----------

pub const YOUTUBE_WS_MODES: [&str; 4] = ["disabled", "ws-disorder", "ws-disorder2", "ws-fake"];

fn youtube_ws_action(mode: &str) -> Option<(&'static str, &'static str)> {
    Some(match mode {
        "ws-fake" => (
            "--lua-desync=fake:blob=gz:tcp_seq=-10000:tcp_ack=-66000:ip_id=zero:repeats=5 \
             --lua-desync=multidisorder:pos=1,midsld:ip_id=zero",
            "--blob=gz:0x00000000",
        ),
        "ws-disorder" => ("--lua-desync=multidisorder:pos=1,midsld-1:ip_id=zero", ""),
        "ws-disorder2" => ("--lua-desync=multidisorder:pos=1,sld+2,midsld+2,endhost-3:ip_id=zero", ""),
        _ => return None,
    })
}

fn youtube_ws_file(zdir: &Path) -> PathBuf {
    zdir.join("utils").join("youtube_ws.enabled")
}

/// Режим YouTube WS: если файла ещё нет — ws-disorder (как в service.bat).
pub fn read_youtube_ws(zdir: &Path) -> String {
    let Ok(text) = read_text(&youtube_ws_file(zdir)) else { return "ws-disorder".into() };
    for raw in py_lines(&text) {
        let (key, val) = raw.trim().split_once('=').unwrap_or((raw.trim(), ""));
        if key.trim().to_lowercase() == "mode" {
            let mode = val.trim().to_lowercase();
            return if YOUTUBE_WS_MODES.contains(&mode.as_str()) { mode } else { "disabled".into() };
        }
    }
    "disabled".into()
}

pub fn write_youtube_ws(zdir: &Path, mode: &str) -> Res<()> {
    if !YOUTUBE_WS_MODES.contains(&mode) {
        bail!("неизвестный режим YouTube WS: {mode}");
    }
    write_text_atomic(&youtube_ws_file(zdir), &format!("mode={mode}\n"))
}

fn dir_prefix(p: &Path) -> String {
    p.to_string_lossy().trim_end_matches(['\\', '/']).to_owned() + "\\"
}

/// Схема YouTube WS: как набор возвращает окно TCP после рукопожатия с googlevideo.com.
struct WsScheme {
    /// файлы для --lua-init из папки lua набора
    files: &'static [&'static str],
    /// функция из lua\zapret-antidpi.lua, на которой всё держится
    function: &'static str,
    /// действия для всех пакетов соединения
    actions: &'static str,
}

/// В порядке предпочтения. Новая — первой: обновление поверх старой папки оставляет в ней
/// wssize-compensate.lua, а service.bat нового выпуска им уже не пользуется.
const WS_SCHEMES: [WsScheme; 2] = [
    // main Flowseal после 2.0.0 (коммит 25e5ea9d, 18.12.2026), zapret2 1.0.9 и новее
    WsScheme {
        files: &["wssize-retry.lua"],
        function: "wssize_fixer",
        actions: "--lua-desync=wssize_first_retry --lua-desync=wssize_fixer:wsize=1:scale=1",
    },
    // Flowseal 2.0.0, kinlay0 1.2.1
    WsScheme {
        files: &["wssize-compensate.lua", "wssize-retry.lua"],
        function: "wssize",
        actions: "--in-range=-s1 --lua-desync=wssize_first_retry --lua-desync=wssize_compensate \
                  --in-range=x --lua-desync=wssize:wsize=1:scale=1",
    },
];

/// Определена ли в Lua-файле глобальная функция name.
pub fn has_lua_function(file: &Path, name: &str) -> bool {
    let defines = |line: &str| {
        let rest = line.trim_start().strip_prefix("function ").and_then(|r| r.trim_start().strip_prefix(name));
        rest.is_some_and(|r| r.trim_start().starts_with('('))
    };
    read_text(file).is_ok_and(|t| t.lines().any(defines))
}

/// Схема, для которой в наборе есть всё нужное; None — подключать нечего. Смотрим на файлы, а не на версию:
/// winws2 не запускается, если нет файла из --lua-init или функции из --lua-desync.
fn youtube_ws_scheme(pack: &Path) -> Option<&'static WsScheme> {
    let lua = pack.join("lua");
    WS_SCHEMES.iter().find(|s| {
        s.files.iter().all(|f| lua.join(f).is_file()) && has_lua_function(&lua.join("zapret-antidpi.lua"), s.function)
    })
}

/// (YoutubeWSOptions, YoutubeWSProfile) — так же, как :youtube_ws_status в service.bat набора.
/// Режим — из основной папки zdir, lua-скрипты — из папки набора pack.
fn youtube_ws_vars(zdir: &Path, pack: &Path) -> (String, String) {
    let mode = read_youtube_ws(zdir);
    let (Some((actions, extra)), Some(scheme)) = (youtube_ws_action(&mode), youtube_ws_scheme(pack)) else {
        return (String::new(), String::new());
    };
    let lua = dir_prefix(pack) + "lua\\";
    let mut opts = "--wf-tcp-empty=1 --ipcache-hostname=1".to_owned();
    for file in scheme.files {
        opts.push_str(&format!(" --lua-init=@\"{lua}{file}\""));
    }
    if !extra.is_empty() {
        opts.push(' ');
        opts.push_str(extra);
    }
    let prof = format!(
        "--name=GooglevideoWS --filter-tcp=443 --hostlist-domains=googlevideo.com --payload=all \
         {} --payload=tls_client_hello {actions} --new",
        scheme.actions
    );
    (opts, prof)
}

/// Режим YouTube WS включён, и .bat стратегии на него рассчитан.
fn youtube_ws_wanted(zdir: &Path, kdir: Option<&Path>, strategy: &str) -> bool {
    let asks = |bat: String| extract_winws_command(&bat).is_ok_and(|c| c.to_lowercase().contains("%youtubewsprofile%"));
    youtube_ws_action(&read_youtube_ws(zdir)).is_some() && read_text(&bat_in(zdir, kdir, strategy)).is_ok_and(asks)
}

/// Стратегия рассчитана на YouTube WS, а подключить нечего — текст для пользователя. None — всё в порядке.
pub fn youtube_ws_problem(zdir: &Path, strategy: &str) -> Option<String> {
    youtube_ws_problem_in(zdir, kinlay0_dir(zdir).as_deref(), strategy)
}

fn youtube_ws_problem_in(zdir: &Path, kdir: Option<&Path>, strategy: &str) -> Option<String> {
    let pack = pack_in(zdir, kdir, strategy);
    if youtube_ws_scheme(&pack).is_some() || !youtube_ws_wanted(zdir, kdir, strategy) {
        return None;
    }
    let title = if pack != zdir || is_kinlay0(&pack) { "kinlay0" } else { "Flowseal" };
    Some(format!(
        "Отдельный обход для видео YouTube (YouTube WS) не подключён: в наборе {title} нет нужных ему Lua-файлов. \
         Остальной обход это не затрагивает. Переустановите набор во вкладке «Обновления», а если не поможет, \
         скачайте новую версию Пипо Алексея"
    ))
}

/// То же для установленной службы: файлы могли вернуться, а она помнит команду, собранную без профиля.
fn service_ws_problem(zdir: &Path, kdir: Option<&Path>, strategy: &str, cmd: &str) -> Option<String> {
    youtube_ws_problem_in(zdir, kdir, strategy).or_else(|| {
        (command_state(zdir, kdir, strategy, cmd) == CommandState::NoYoutubeWs).then(|| {
            "Отдельный обход для видео YouTube (YouTube WS) не подключён: служба помнит команду без него. \
             Запустите или перезапустите запрет на «Пульте», и обход подключится"
                .to_owned()
        })
    })
}

// ---------- режим IPSet ----------

pub fn ipset_all(zdir: &Path) -> PathBuf {
    zdir.join("lists").join("ipset-all.txt")
}

/// loaded | none | any — как считает service.bat.
pub fn ipset_mode(zdir: &Path) -> String {
    let Ok(text) = read_text(&ipset_all(zdir)) else { return "any".into() };
    if text.is_empty() {
        return "any".into();
    }
    if text.contains(PLACEHOLDER_IP) { "none" } else { "loaded" }.into()
}

// ---------- разбор .bat ----------

/// Аргументы winws2.exe из строки `start ... winws2.exe ... ^` (ошибка — нет такой строки).
/// Пустые строки внутри команды пропускаем: у zapret2 блоки опций разделены пустыми строками.
pub fn extract_winws_command(bat_text: &str) -> Res<String> {
    let mut parts: Vec<String> = Vec::new();
    let mut capture = false;
    for line in py_lines(bat_text) {
        let mut s = line.trim();
        if !capture {
            let lower = s.to_ascii_lowercase();
            let Some(i) = lower.find("winws2.exe") else { continue };
            if !s.to_lowercase().starts_with("start") {
                continue;
            }
            capture = true;
            s = &s[i + "winws2.exe".len()..];
            if let Some(r) = s.strip_prefix('"') {
                s = r;
            }
        } else if s.is_empty() {
            continue;
        }
        let cont = s.ends_with('^');
        if cont {
            s = &s[..s.len() - 1];
        }
        if !s.trim().is_empty() {
            parts.push(s.trim().to_owned());
        }
        if !cont {
            break;
        }
    }
    if !capture {
        bail!("в файле нет строки запуска winws2.exe");
    }
    Ok(parts.join(" "))
}

/// Снимаем экранирование cmd (^x -> x) вне кавычек.
fn cmd_unescape(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut in_quote = false;
    let mut i = 0;
    while i < chars.len() {
        let mut c = chars[i];
        if c == '"' {
            in_quote = !in_quote;
        } else if c == '^' && !in_quote && i + 1 < chars.len() {
            i += 1;
            c = chars[i];
        }
        out.push(c);
        i += 1;
    }
    out
}

/// Аргументы командной строки без кавычек.
fn plain_args(cmd: &str) -> Vec<String> {
    split_args(cmd).iter().map(|a| a.replace('"', "")).collect()
}

fn split_args(s: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let (mut in_quote, mut has) = (false, false);
    for c in s.chars() {
        if c == '"' {
            in_quote = !in_quote;
            cur.push(c);
            has = true;
        } else if c.is_whitespace() && !in_quote {
            if has {
                tokens.push(std::mem::take(&mut cur));
            }
            cur.clear();
            has = false;
        } else {
            cur.push(c);
            has = true;
        }
    }
    if has {
        tokens.push(cur);
    }
    tokens
}

/// `%([A-Za-z_][A-Za-z0-9_]*)%` → значение; неизвестное имя — ошибка.
fn substitute_vars(cmd: &str, lookup: impl Fn(&str) -> Res<String>) -> Res<String> {
    let mut out = String::with_capacity(cmd.len());
    let mut rest = cmd;
    while let Some(i) = rest.find('%') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let name_len = after
            .char_indices()
            .take_while(|&(j, c)| c == '_' || c.is_ascii_alphabetic() || (j > 0 && c.is_ascii_digit()))
            .map(|(j, c)| j + c.len_utf8())
            .last()
            .unwrap_or(0);
        if name_len > 0 && after[name_len..].starts_with('%') {
            out.push_str(&lookup(&after[..name_len])?);
            rest = &after[name_len + 1..];
        } else {
            out.push('%');
            rest = after;
        }
    }
    out.push_str(rest);
    Ok(out)
}

// ---------- имена фейков ----------

/// Строка `name = "file"` из blobs.lua (как ^\s*([A-Za-z_][A-Za-z0-9_]*)\s*=\s*"([^"]+)").
pub(crate) fn blob_entry(line: &str) -> Option<(&str, &str)> {
    let s = line.trim_start();
    let end = s.find(|c: char| !is_name_char(c)).unwrap_or(s.len());
    let name = &s[..end];
    if name.is_empty() || name.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let rest = s[end..].trim_start().strip_prefix('=')?.trim_start().strip_prefix('"')?;
    let file = &rest[..rest.find('"')?];
    (!file.is_empty()).then_some((name, file))
}

fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Имена фейков из lua/blobs.lua набора.
fn kit_blobs(pack: &Path) -> Vec<String> {
    let text = read_text(&pack.join("lua").join("blobs.lua")).unwrap_or_default();
    text.lines().filter_map(blob_entry).map(|(n, _)| n.to_owned()).collect()
}

/// Lua различает регистр: `blob=active_game` при имени ACTIVE_GAME в blobs.lua — ошибка на каждом
/// пакете, и фейк молча не уходит. Приводим имена к тем, что есть в наборе; остальное не трогаем.
fn fix_blob_names(text: &str, names: &[String]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((at, key)) = [":blob=", ":seqovl_pattern="].iter().filter_map(|k| rest.find(k).map(|i| (i, k.len()))).min() {
        let (head, tail) = rest.split_at(at + key);
        out.push_str(head);
        let end = tail.find(|c| !is_name_char(c)).unwrap_or(tail.len());
        let name = &tail[..end];
        // точное имя или фейк, заданный в самой стратегии (--blob=имя:0x…), — как есть
        let known = names.iter().any(|n| n == name) || text.contains(&format!("--blob={name}:"));
        let same = names.iter().find(|n| !known && n.eq_ignore_ascii_case(name));
        out.push_str(same.map_or(name, |n| n.as_str()));
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

/// То же для текста .bat набора.
pub(crate) fn fix_bat_blobs(pack: &Path, text: &str) -> String {
    fix_blob_names(text, &kit_blobs(pack))
}

/// Починить то, что сохранили прошлые версии: наши «PIPO EVO N» и команду установленной службы.
/// true — служба исправлена и работает, нужен перезапуск.
pub fn repair_blob_names(zdir: &Path) -> Res<bool> {
    if let Some(k) = kinlay0_dir(zdir) {
        repair_evo_bats(&k)?;
    }
    let Some(s) = installed(zdir) else { return Ok(false) };
    let fixed = fix_bat_blobs(&pack_in(&s.zdir, s.kdir.as_deref(), &s.name), &s.cmd);
    if fixed == s.cmd {
        return Ok(false);
    }
    change_config(Some(&fixed), None)?;
    if service_config().is_none_or(|(_, now)| now != fixed) {
        bail!("Windows не сохранила новую команду службы");
    }
    Ok(state().as_deref() == Some("running"))
}

fn repair_evo_bats(kdir: &Path) -> Res<()> {
    let names = kit_blobs(kdir);
    let Ok(rd) = std::fs::read_dir(kdir) else { return Ok(()) };
    for path in rd.flatten().map(|e| e.path()) {
        let ours = path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("general (PIPO EVO ") && n.ends_with(").bat"));
        if !ours {
            continue; // чужие .bat не правим: для службы имена исправит build_args
        }
        let Some(text) = std::fs::read(&path).ok().and_then(|b| String::from_utf8(b).ok()) else { continue };
        let fixed = fix_blob_names(&text, &names);
        if fixed != text {
            write_text_atomic(&path, &fixed)?;
        }
    }
    Ok(())
}

/// Аргументы winws2.exe стратегии (с "--chdir" первым), как build_args в Python.
pub fn build_args(zdir: &Path, strategy: &str, gf: &GameFilter) -> Res<Vec<String>> {
    build_args_in(zdir, kinlay0_dir(zdir).as_deref(), strategy, gf)
}

fn build_args_in(zdir: &Path, kdir: Option<&Path>, strategy: &str, gf: &GameFilter) -> Res<Vec<String>> {
    // только .bat из папок наборов: «..\x» в реестр службы не попадёт
    if !list_in(zdir, kdir).iter().any(|s| s == strategy) {
        bail!("нет стратегии «{strategy}»");
    }
    let pack = pack_in(zdir, kdir, strategy);
    let bat = bat_in(zdir, kdir, strategy);
    let bat_name = bat.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let text = read_text(&bat).map_err(|_| Error(format!("не найдена стратегия {bat_name}")))?;
    let cmd = extract_winws_command(&text)?;
    let root = dir_prefix(&pack);
    let lists = dir_prefix(zdir) + "lists\\";
    let (yws_opts, yws_prof) = youtube_ws_vars(zdir, &pack);
    let gamefilter = if gf.mode != "udp" { gf.tcp_value() } else { gf.udp_value() };
    let cmd = cmd.replace("%~dp0", &root);
    let cmd = substitute_vars(&cmd, |name| {
        Ok(match name.to_uppercase().as_str() {
            "BIN" => root.clone() + "bin\\",
            // общие списки (сплит, игры, *-user.txt) — из основной папки
            "LISTS" => lists.clone(),
            // в .bat это ..\lua\ относительно bin — у службы нужен полный путь
            "LUA" => root.clone() + "lua\\",
            "GAMEFILTER" => gamefilter.to_owned(),
            "GAMEFILTERTCP" => gf.tcp_value().to_owned(),
            "GAMEFILTERUDP" => gf.udp_value().to_owned(),
            "YOUTUBEWSOPTIONS" => yws_opts.clone(),
            "YOUTUBEWSPROFILE" => yws_prof.clone(),
            _ => bail!("неизвестная переменная %{name}% в {bat_name}"),
        })
    })?;
    let cmd = fix_bat_blobs(&pack, &cmd_unescape(&cmd));
    // lua/blobs.lua ищет .bin относительно текущей папки, а служба стартует из System32.
    // --chdir без значения — перейти в папку exe (bin)
    let mut args = vec!["--chdir".to_owned()];
    for tok in split_args(&cmd) {
        let plain = tok.replace('"', "");
        // кавычки нужны только путям с пробелами; иначе пишем как service.bat
        args.push(if plain.chars().any(char::is_whitespace) { tok } else { plain });
    }
    Ok(if programs::known_to(&pack) { Programs::read(zdir).teach(args) } else { args })
}

/// Почему правила по программам пока не действуют — текст для пользователя; None — действуют.
fn programs_problem(zdir: &Path, kdir: Option<&Path>, strategy: Option<&str>) -> Option<String> {
    let pack = strategy.map_or_else(|| zdir.to_path_buf(), |s| pack_in(zdir, kdir, s));
    if !winws_exe(&pack).is_file() || programs::known_to(&pack) {
        return None; // набора нет — об этом говорит «Пульт»
    }
    let title = if pack == zdir { "Flowseal" } else { "kinlay0" };
    Some(format!(
        "Программы запрет узнаёт с winws2 1.0.9, а в наборе {title} он пока прежний. Правила сохранятся и заработают сами, \
         когда набор обновится"
    ))
}

/// Сколько приёмов у стратегии и сколько неудач терпит каждый, прежде чем уступит место следующему.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tricks {
    pub count: usize,
    pub fails: usize,
}

impl Tricks {
    pub const ONE: Tricks = Tricks { count: 1, fails: 0 };

    /// Сколько раз спросить ещё, чтобы очередь дошла до последнего.
    pub fn more_tries(self) -> usize {
        self.count.saturating_sub(1) * self.fails
    }
}

/// circular из zapret-auto.lua меняет приём сам и отдельно для каждого сайта; у обычной стратегии приём один.
pub fn tricks(args: &[String]) -> Tricks {
    let steps = || args.iter().filter_map(|a| a.strip_prefix("--lua-desync="));
    let number = |step: &str, key: &str| step.split(':').find_map(|p| p.strip_prefix(key)?.strip_prefix('=')?.parse::<usize>().ok());
    let circles: Vec<&str> = steps().filter(|s| s.split(':').next() == Some("circular")).collect();
    if circles.is_empty() {
        return Tricks::ONE;
    }
    let fails = circles.iter().map(|c| number(c, "fails").unwrap_or(3)).max().unwrap_or(3); // 3 — у самого circular
    Tricks { count: steps().filter_map(|s| number(s, "strategy")).max().unwrap_or(1), fails }
}

/// Просит ли стратегия winws2 не вести учёт соединений. Тогда он не узнаёт ни программ, ни того, ответил ли сайт.
pub fn untracked(args: &[String]) -> bool {
    args.iter().any(|a| a == "--ctrack-disable" || a == "--ctrack-disable=1")
}

pub fn build_bin_path(zdir: &Path, strategy: &str, gf: &GameFilter) -> Res<String> {
    build_bin_path_in(zdir, kinlay0_dir(zdir).as_deref(), strategy, gf)
}

fn build_bin_path_in(zdir: &Path, kdir: Option<&Path>, strategy: &str, gf: &GameFilter) -> Res<String> {
    let args = Closed::new(zdir).teach(build_args_in(zdir, kdir, strategy, gf)?);
    Ok(format!("\"{}\" {}", winws_exe(&pack_in(zdir, kdir, strategy)).display(), args.join(" ")))
}

// ---------- служба ----------

/// Описатель SCM или службы, закрывается сам.
struct Sc(SC_HANDLE);

impl Drop for Sc {
    fn drop(&mut self) {
        unsafe {
            CloseServiceHandle(self.0);
        }
    }
}

fn scm(access: u32) -> Res<Sc> {
    let h = unsafe { OpenSCManagerW(std::ptr::null(), std::ptr::null(), access) };
    if h.is_null() {
        bail!("нет доступа к диспетчеру служб: {}", winutil::last_error());
    }
    Ok(Sc(h))
}

fn open_service(name: &str, access: u32) -> Res<Sc> {
    let m = scm(SC_MANAGER_CONNECT)?;
    let n = wide(name);
    let h = unsafe { OpenServiceW(m.0, n.as_ptr(), access) };
    if h.is_null() {
        bail!("{}", winutil::last_error());
    }
    Ok(Sc(h))
}

fn state_name(code: u32) -> &'static str {
    match code {
        1 => "stopped",
        2 => "start_pending",
        3 => "stop_pending",
        4 => "running",
        5 => "continue_pending",
        6 => "pause_pending",
        7 => "paused",
        _ => "unknown",
    }
}

/// Состояние службы: None — не установлена; иначе stopped | start_pending | stop_pending |
/// running | continue_pending | pause_pending | paused | unknown.
pub fn service_state(name: &str) -> Option<String> {
    let s = open_service(name, SERVICE_QUERY_STATUS).ok()?;
    let mut st: SERVICE_STATUS = unsafe { std::mem::zeroed() };
    if unsafe { QueryServiceStatus(s.0, &mut st) } == 0 {
        return None;
    }
    Some(state_name(st.dwCurrentState).to_owned())
}

fn state() -> Option<String> {
    service_state(SERVICE)
}

/// Имя стратегии в реестре службы — как его записали мы или service.bat.
pub fn registered_strategy() -> Option<String> {
    winutil::reg_get_string(true, STRATEGY_REG_KEY, STRATEGY_REG_VALUE)
}

/// Установленная служба.
struct Installed {
    /// имя стратегии, как в общем списке
    strategy: String,
    cmd: String,
    // из чего собирать команду заново: основная папка, папка kinlay0 и имя стратегии для них
    zdir: PathBuf,
    kdir: Option<PathBuf>,
    name: String,
}

/// Программа пишет имя стратегии kinlay0 с пометкой « [kinlay0]» и берёт списки и настройки из основной папки.
/// service.bat kinlay0 пишет имя без пометки, как у одноимённой стратегии Flowseal, и берёт всё из своей папки.
/// Такую службу узнаём по папке, из которой запускается winws2, и собираем так, будто основная папка — эта.
fn installed_in(zdir: &Path, kdir: Option<&Path>, name: String, cmd: String) -> Installed {
    let untagged = !name.is_empty() && !name.ends_with(KINLAY_TAG);
    let other = command_root(&cmd).filter(|r| untagged && !same_dir(r, zdir));
    match other.filter(|r| kdir.is_some_and(|k| same_dir(r, k)) || is_kinlay0(r)) {
        Some(root) => Installed { strategy: format!("{name}{KINLAY_TAG}"), cmd, zdir: root, kdir: None, name },
        None => Installed { strategy: name.clone(), cmd, zdir: zdir.into(), kdir: kdir.map(Into::into), name },
    }
}

impl Installed {
    fn bat(&self) -> PathBuf {
        bat_in(&self.zdir, self.kdir.as_deref(), &self.name)
    }
}

fn installed(zdir: &Path) -> Option<Installed> {
    let (_, cmd) = service_config()?;
    Some(installed_in(zdir, kinlay0_dir(zdir).as_deref(), registered_strategy()?, cmd))
}

/// Папка, по спискам и настройкам которой живёт служба: у службы из service.bat kinlay0 она своя.
pub fn live_dir(zdir: &Path) -> PathBuf {
    installed(zdir).map_or_else(|| zdir.into(), |s| s.zdir)
}

/// Стратегия установленной службы — так, как она называется в общем списке.
pub fn installed_strategy(zdir: &Path) -> Option<String> {
    installed(zdir).map(|s| s.strategy)
}

/// На месте ли .bat этой стратегии: в новой версии набора его может не быть.
pub fn installed_strategy_exists(zdir: &Path) -> bool {
    installed(zdir).is_some_and(|s| s.bat().is_file())
}

/// Что запускает служба: winws2.exe стоит в команде первым.
fn command_exe(cmd: &str) -> Option<PathBuf> {
    plain_args(cmd).first().map(PathBuf::from)
}

/// Папка набора, из которого запускается служба: winws2.exe лежит в её bin.
fn command_root(cmd: &str) -> Option<PathBuf> {
    Some(command_exe(cmd)?.parent()?.parent()?.to_path_buf())
}

/// Почему на службу не действуют «Сплит», игровые профили и режим IPSet — текст для пользователя; None —
/// предупреждать не о чем. Они меняют списки основной папки, а служба из service.bat kinlay0 или посторонней папки
/// читает свои. И служба программы читает прежние, если основную папку сменили в «Настройках».
fn lists_problem(zdir: &Path, cmd: &str) -> Option<String> {
    let args = plain_args(cmd);
    let bin = Path::new(args.first()?).parent()?; // service.bat пишет пути к спискам относительно bin
    let options = args.iter().filter(|a| a.starts_with("--hostlist") || a.starts_with("--ipset"));
    // без «\» — не файл, а домены и адреса прямо в команде (--hostlist-domains, --ipset-ip)
    let files = options.filter_map(|a| a.split_once('=')).map(|(_, v)| v).filter(|v| v.contains('\\'));
    let mut dirs: Vec<PathBuf> = files.filter_map(|f| std::path::absolute(bin.join(f).parent()?).ok()).collect();
    dirs.dedup(); // папка почти всегда одна, а same_dir каждый раз ходит на диск
    let (theirs, ours) = (dirs.first()?, zdir.join("lists"));
    if dirs.iter().any(|d| same_dir(d, &ours)) || !theirs.exists() {
        return None; // прежней папки нет — команду исправит repair_moved
    }
    // без списков Flowseal и *-user.txt winws2 с новой командой не запустится; и те и другие кладёт установка Flowseal
    let step = if ["list-general.txt", "list-general-user.txt"].iter().all(|name| ours.join(name).is_file()) {
        "выберите стратегию (можно ту же) и нажмите «Сменить стратегию»"
    } else {
        "установите или переустановите Flowseal и обновите списки во вкладке «Обновления»"
    };
    Some(format!(
        "«Сплит», игровые профили и режим IPSet на службу не действуют: она берёт списки из {}. Чтобы перевести её \
         на настройки программы, {step}. Потом проверьте игровой фильтр в «Играх», а свои домены из прежних списков \
         внесите в «Сплит»",
        theirs.display()
    ))
}

fn set_registered_strategy(strategy: &str) -> Res<()> {
    winutil::reg_set_string(true, STRATEGY_REG_KEY, STRATEGY_REG_VALUE, strategy)
}

fn wait_state(want: &str, timeout: Duration) -> bool {
    let end = Instant::now() + timeout;
    while Instant::now() < end {
        if state().as_deref() == Some(want) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(400));
    }
    state().as_deref() == Some(want)
}

/// Как :tcp_enable в service.bat — нужно части стратегий.
fn tcp_timestamps_enable() -> Res<()> {
    let out = winutil::run(&["netsh", "interface", "tcp", "show", "global"], Duration::from_secs(30))?.stdout.to_lowercase();
    if !out.lines().any(|l| l.contains("timestamps") && l.contains("enabled")) {
        winutil::run(&["netsh", "interface", "tcp", "set", "global", "timestamps=enabled"], Duration::from_secs(30))?;
    }
    Ok(())
}

/// Тип запуска и командная строка службы; None — службы нет. Читаем из реестра, а не через QueryServiceConfigW:
/// та отдаёт не больше 8 КБ, а команды большинства стратегий kinlay0 и трети стратегий Flowseal длиннее.
fn service_config() -> Option<(u32, String)> {
    service_config_in(true, STRATEGY_REG_KEY)
}

fn service_config_in(hklm: bool, key: &str) -> Option<(u32, String)> {
    let start = winutil::reg_get_u32(hklm, key, "Start")?;
    Some((start, winutil::reg_get_string(hklm, key, "ImagePath").unwrap_or_default()))
}

/// Some(true) — AUTO_START, None — службы нет.
pub fn autostart_enabled() -> Option<bool> {
    service_config().map(|(start, _)| start == SERVICE_AUTO_START)
}

fn start_type(auto: bool) -> u32 {
    if auto { SERVICE_AUTO_START } else { SERVICE_DEMAND_START }
}

/// Команды отличаются только регистром букв.
fn case_only_change(old: &str, new: &str) -> bool {
    old != new && old.to_lowercase() == new.to_lowercase()
}

/// Изменить службу: None — не менять. Команду, которая отличается от прежней только регистром, Windows
/// молча не записывает (успех, а ключ прежний) — поэтому сначала пишем её же с пробелом в конце.
fn change_config(bin_path: Option<&str>, start: Option<u32>) -> Res<()> {
    if let (Some(new), Some((_, old))) = (bin_path, service_config()) {
        if case_only_change(&old, new) {
            write_config(Some(&format!("{new} ")), None)?;
        }
    }
    write_config(bin_path, start)
}

/// ChangeServiceConfig как есть.
fn write_config(bin_path: Option<&str>, start: Option<u32>) -> Res<()> {
    let s = open_service(SERVICE, SERVICE_CHANGE_CONFIG).map_err(|e| Error(format!("не удалось изменить службу: {e}")))?;
    let bin = bin_path.map(wide);
    let ok = unsafe {
        ChangeServiceConfigW(
            s.0,
            SERVICE_NO_CHANGE,
            start.unwrap_or(SERVICE_NO_CHANGE),
            SERVICE_NO_CHANGE,
            bin.as_ref().map_or(std::ptr::null(), |b| b.as_ptr()),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
        )
    };
    if ok == 0 {
        bail!("не удалось изменить службу: {}", winutil::last_error());
    }
    Ok(())
}

pub fn set_autostart(enabled: bool) -> Res<()> {
    if state().is_none() {
        bail!("служба не установлена");
    }
    change_config(None, Some(start_type(enabled)))
}

fn create_service(bin_path: &str, auto: bool) -> Res<()> {
    let m = scm(SC_MANAGER_CONNECT | SC_MANAGER_CREATE_SERVICE).map_err(|e| Error(format!("не удалось создать службу: {e}")))?;
    let (name, display, bin) = (wide(SERVICE), wide("zapret"), wide(bin_path));
    let h = unsafe {
        CreateServiceW(
            m.0,
            name.as_ptr(),
            display.as_ptr(),
            SERVICE_ALL_ACCESS,
            SERVICE_WIN32_OWN_PROCESS,
            start_type(auto),
            SERVICE_ERROR_NORMAL,
            bin.as_ptr(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
        )
    };
    if h.is_null() {
        bail!("не удалось создать службу: {}", winutil::last_error());
    }
    let s = Sc(h);
    let mut text = wide("Zapret DPI bypass software");
    let desc = SERVICE_DESCRIPTIONW { lpDescription: text.as_mut_ptr() };
    // описание — не главное: как и `sc description`, его ошибку не проверяем
    unsafe {
        ChangeServiceConfig2W(s.0, SERVICE_CONFIG_DESCRIPTION, &desc as *const _ as *const core::ffi::c_void);
    }
    Ok(())
}

/// autostart=None — для новой службы выключен, для существующей не меняется.
pub fn install_service(zdir: &Path, strategy: &str, start: bool, autostart: Option<bool>) -> Res<()> {
    let exe = winws_exe(&strategy_pack(zdir, strategy));
    if !exe.exists() {
        bail!("нет {}", exe.display());
    }
    let bin_path = build_bin_path(zdir, strategy, &read_game_filter(zdir))?;
    tcp_timestamps_enable()?;
    if state().is_none() {
        create_service(&bin_path, autostart == Some(true))?;
    } else {
        change_config(Some(&bin_path), autostart.map(start_type))?;
    }
    set_registered_strategy(strategy)?;
    if start {
        start_service()?;
    }
    Ok(())
}

/// Пересобрать binPath установленной службы. true — служба запущена, нужен перезапуск.
pub fn reconfigure_service(zdir: &Path) -> Res<bool> {
    let Some(service) = installed(zdir).filter(|s| !s.name.is_empty()) else { return Ok(false) };
    if state().is_none() {
        return Ok(false);
    }
    change_config(Some(&rebuilt_command(&service)?), None)?;
    Ok(state().as_deref() == Some("running"))
}

/// Команда службы из нынешних файлов набора: та же стратегия с настройками из той же папки.
fn rebuilt_command(s: &Installed) -> Res<String> {
    build_bin_path_in(&s.zdir, s.kdir.as_deref(), &s.name, &read_game_filter(&s.zdir))
}

/// Годится ли команда, которую помнит служба, для нынешних файлов набора.
#[derive(Debug, PartialEq)]
enum CommandState {
    Fine,
    /// winws2 с ней не запустится: в наборе больше нет Lua-файла или функции YouTube WS, которые она просит
    Broken,
    /// папки, из которой она запускает winws2, больше нет: программу перенесли вместе с наборами
    Moved,
    /// профиля YouTube WS в ней нет, а сейчас он бы собрался: вернулись файлы или включили режим
    NoYoutubeWs,
    /// программы в ней не те, что в «Сплите» и «Играх», или winws2 их больше не понимает
    OtherPrograms,
    /// она следит за закрытыми сайтами, хотя уже не просили, или наоборот
    OtherWatch,
}

fn command_state(zdir: &Path, kdir: Option<&Path>, strategy: &str, cmd: &str) -> CommandState {
    let pack = pack_in(zdir, kdir, strategy);
    match command_root(cmd) {
        Some(root) if same_dir(&root, &pack) => {}
        // сама прежняя папка могла и остаться: драйвер запрета Windows не отдаёт, пока он загружен
        Some(_) if !command_exe(cmd).is_some_and(|exe| exe.is_file()) && winws_exe(&pack).is_file() => return CommandState::Moved,
        _ => return CommandState::Fine, // служба из посторонней папки: при запуске молча менять набор нельзя
    }
    let args = plain_args(cmd);
    // service.bat пишет пути к Lua относительно bin
    let bin = pack.join("bin");
    let lua: Vec<PathBuf> = args.iter().filter_map(|a| a.strip_prefix("--lua-init=@")).map(|f| bin.join(f)).collect();
    let calls = |name: &str| args.iter().filter_map(|a| a.strip_prefix("--lua-desync=")).any(|d| d.split(':').next() == Some(name));
    let undefined = |s: &WsScheme| calls(s.function) && !lua.iter().any(|f| has_lua_function(f, s.function));
    if lua.iter().any(|f| !f.is_file()) || WS_SCHEMES.iter().any(undefined) {
        return CommandState::Broken;
    }
    let has_profile = args.iter().any(|a| a == "--name=GooglevideoWS");
    if !has_profile && youtube_ws_scheme(&pack).is_some() && youtube_ws_wanted(zdir, kdir, strategy) {
        return CommandState::NoYoutubeWs;
    }
    let known = if programs::known_to(&pack) { Programs::read(zdir).lists() } else { Vec::new() };
    if !args.iter().filter(|a| a.starts_with("--applist=")).eq(&known) {
        return CommandState::OtherPrograms;
    }
    if !Closed::new(zdir).fits(&args) {
        return CommandState::OtherWatch;
    }
    CommandState::Fine
}

/// Собрать команду службы заново, если для нынешних файлов набора она не годится.
pub fn refresh_command(zdir: &Path) -> Res<()> {
    let Some(s) = installed(zdir) else { return Ok(()) };
    if command_state(&s.zdir, s.kdir.as_deref(), &s.name, &s.cmd) != CommandState::Fine {
        reconfigure_service(zdir).map_err(|e| {
            Error(format!("набор стратегий изменился, и прежняя команда службы не подходит: {e}. Выберите стратегию на «Пульте» заново"))
        })?;
    }
    Ok(())
}

/// Код выхода winws2, когда не загрузилась его cygwin1.dll. Случайность: бывает примерно раз на 60 запусков, даже с
/// одним --version, и проходит со следующего.
pub const CYGWIN_NOT_LOADED: i32 = 0xC000_0142_u32 as i32;

/// Папку с наборами перенесли — исправить команду службы, не дожидаясь запуска: при автозапуске Windows зовёт её сама.
/// true — исправлена.
pub fn repair_moved(zdir: &Path) -> Res<()> {
    let moved = |s: &Installed| command_state(&s.zdir, s.kdir.as_deref(), &s.name, &s.cmd) == CommandState::Moved;
    if installed(zdir).as_ref().is_some_and(moved) {
        reconfigure_service(zdir)?;
    }
    Ok(())
}

pub fn start_service() -> Res<()> {
    if winws_running() && state().as_deref() != Some("running") {
        bail!("winws уже запущен отдельно (через .bat). Закройте его или нажмите «Остановить».");
    }
    tcp_timestamps_enable()?;
    match start_once() {
        Err((_, true)) => start_once().map_err(|(e, _)| e),
        r => r.map_err(|(e, _)| e),
    }
}

/// Второе значение ошибки — сам winws2 с этой командой работает: споткнулся случайно, стоит повторить.
fn start_once() -> Result<(), (Error, bool)> {
    let s = open_service(SERVICE, SERVICE_START).map_err(|e| (Error(format!("не удалось запустить службу: {e}")), false))?;
    if unsafe { StartServiceW(s.0, 0, std::ptr::null()) } == 0 {
        let code = winutil::last_error_code();
        if code != ERROR_SERVICE_ALREADY_RUNNING {
            return Err((Error(format!("не удалось запустить службу: {}", winutil::win_error(code))), false));
        }
    }
    drop(s);
    if !wait_state("running", Duration::from_secs(10)) {
        let (why, works) = why_not_started();
        return Err((Error(format!("служба не запустилась. {why}")), works));
    }
    *STARTED.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    Ok(())
}

/// Когда программа в последний раз запустила службу.
static STARTED: Mutex<Option<Instant>> = Mutex::new(None);

/// Сколько ещё ждать, пока winws2 загрузит драйвер и списки: сразу после запуска он ничего не прикрывает.
pub fn still_loading() -> Duration {
    let since = STARTED.lock().unwrap_or_else(|e| e.into_inner()).map(|t| t.elapsed());
    since.and_then(|t| Duration::from_secs(3).checked_sub(t)).unwrap_or_default()
}

/// Подождать, пока winws2 загрузит драйвер и списки. Службу он называет запущенной раньше, а споткнувшись на них, гаснет:
/// тогда говорим почему.
pub fn settle() -> Res<()> {
    std::thread::sleep(still_loading());
    if state().as_deref() != Some("running") {
        bail!("служба запустилась и сразу остановилась. {}", why_not_started().0);
    }
    Ok(())
}

/// Почему служба не перешла в «running»: код выхода из SCM, а главное — что пишет сам winws,
/// если запустить его с той же командной строкой. Текст для пользователя, а не для service.bat. Второе значение — с этой
/// командой winws работает.
fn why_not_started() -> (String, bool) {
    let mut parts = Vec::new();
    if let Ok(s) = open_service(SERVICE, SERVICE_QUERY_STATUS) {
        let mut st: SERVICE_STATUS = unsafe { std::mem::zeroed() };
        if unsafe { QueryServiceStatus(s.0, &mut st) } != 0 && st.dwWin32ExitCode != 0 && st.dwWin32ExitCode != 1066 {
            parts.push(format!("Windows: {}", winutil::win_error(st.dwWin32ExitCode)));
        }
    }
    stop_service(SERVICE);
    wait_state("stopped", Duration::from_secs(5));
    let Some((_, cmdline)) = service_config() else { return ("Служба пропала из системы.".into(), false) };
    let mut works = false;
    match winutil::probe(&cmdline, Duration::from_secs(4)) {
        Ok(Some(out)) => {
            let tail = probe_tail(&out.stderr, &out.stdout);
            if tail.is_empty() {
                parts.push(format!("winws сразу завершился с кодом {} и ничего не написал.", out.code));
            } else {
                parts.push(format!("winws завершился с кодом {}:\n{tail}", out.code));
            }
        }
        Ok(None) => {
            works = true;
            parts.push("Сам winws с этими параметрами работает. Попробуйте ещё раз.".into());
        }
        Err(e) => parts.push(e.to_string()),
    }
    (parts.join("\n"), works)
}

/// Последние осмысленные строки вывода winws (ошибки обычно в конце).
fn probe_tail(stderr: &str, stdout: &str) -> String {
    let lines: Vec<&str> = stderr.lines().chain(stdout.lines()).map(str::trim).filter(|l| !l.is_empty()).collect();
    let from = lines.len().saturating_sub(6);
    lines[from..].join("\n")
}

/// Попросить службу остановиться; ошибки не важны (как `sc stop` в Python).
fn stop_service(name: &str) {
    if let Ok(s) = open_service(name, SERVICE_STOP) {
        let mut st: SERVICE_STATUS = unsafe { std::mem::zeroed() };
        unsafe {
            ControlService(s.0, SERVICE_CONTROL_STOP, &mut st);
        }
    }
}

fn delete_service(name: &str) -> Res<()> {
    let s = open_service(name, DELETE_ACCESS).map_err(|e| Error(format!("не удалось удалить службу: {e}")))?;
    if unsafe { DeleteService(s.0) } == 0 {
        bail!("не удалось удалить службу: {}", winutil::last_error());
    }
    Ok(())
}

/// Остановить службу и winws; stop_driver — ещё и WinDivert
/// (для обновления файлов: драйвер грузится из папки того, кто его запустил).
pub fn stop_all(stop_driver: bool) -> Res<()> {
    if !matches!(state().as_deref(), None | Some("stopped")) {
        stop_service(SERVICE);
        wait_state("stopped", Duration::from_secs(15));
    }
    if winws_running() {
        kill_winws();
        std::thread::sleep(Duration::from_millis(500));
    }
    if stop_driver {
        for drv in DRIVERS {
            if !matches!(service_state(drv).as_deref(), None | Some("stopped")) {
                stop_service(drv);
            }
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Ok(())
}

pub fn remove_service() -> Res<()> {
    stop_all(false)?;
    if state().is_some() {
        delete_service(SERVICE)?;
    }
    for drv in DRIVERS {
        if service_state(drv).is_some() {
            stop_service(drv);
            let _ = delete_service(drv);
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pack {
    /// flowseal | kinlay0
    pub id: String,
    pub title: String,
    pub dir: String,
    pub installed: bool,
    pub legacy: bool,
    pub version: Option<String>,
    pub count: usize,
}

pub fn packs_info(zdir: &Path) -> Vec<Pack> {
    packs_in(zdir, kinlay0_dir(zdir).as_deref())
}

fn packs_in(zdir: &Path, kdir: Option<&Path>) -> Vec<Pack> {
    let mut out = vec![Pack {
        id: "flowseal".into(),
        title: "Flowseal".into(),
        dir: zdir.display().to_string(),
        installed: winws_exe(zdir).is_file(),
        legacy: is_legacy(zdir),
        version: local_version(zdir),
        count: pack_names(zdir).len(),
    }];
    if let Some(k) = kdir {
        out.push(Pack {
            id: "kinlay0".into(),
            title: "kinlay0".into(),
            dir: k.display().to_string(),
            installed: winws_exe(k).is_file(),
            legacy: false,
            version: local_version(k),
            count: pack_names(k).len(),
        });
    }
    out
}

/// Всё о запрете для окна (как zapret.status() в Python).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Status {
    pub dir: String,
    /// есть хотя бы один рабочий набор стратегий
    pub exists: bool,
    pub version: Option<String>,
    pub packs: Vec<Pack>,
    /// None — служба не установлена
    pub service: Option<String>,
    pub strategy: Option<String>,
    pub autostart: bool,
    pub winws_running: bool,
    pub strategies: Vec<String>,
    pub game_filter: GameFilter,
    pub ipset_mode: String,
    pub youtube_ws: String,
    /// почему у стратегии службы не подключён YouTube WS; None — всё в порядке
    pub youtube_ws_problem: Option<String>,
    /// почему на службу не действуют «Сплит», игровые профили и режим IPSet; None — предупреждать не о чем
    pub lists_problem: Option<String>,
    /// почему не действуют правила по программам; None — действуют
    pub programs_problem: Option<String>,
    /// с какого времени запрет просят замечать сайты, которые не открываются; None — не просят
    pub watching: Option<f64>,
}

pub fn status(zdir: &Path) -> Status {
    let service = state();
    let autostart = service.is_some() && autostart_enabled() == Some(true);
    let kdir = kinlay0_dir(zdir);
    let strategies = list_in(zdir, kdir.as_deref());
    let current = service.as_ref().and_then(|_| installed(zdir));
    let lists = service.as_ref().and_then(|_| service_config()).and_then(|(_, cmd)| lists_problem(zdir, &cmd));
    let ws_problem = |s: &Installed| service_ws_problem(&s.zdir, s.kdir.as_deref(), &s.name, &s.cmd);
    Status {
        dir: zdir.display().to_string(),
        exists: !strategies.is_empty(),
        version: local_version(zdir),
        packs: packs_in(zdir, kdir.as_deref()),
        service,
        game_filter: game_filter_in(zdir, current.as_ref()),
        youtube_ws_problem: current.as_ref().and_then(ws_problem),
        lists_problem: lists,
        programs_problem: programs_problem(zdir, kdir.as_deref(), current.as_ref().map(|s| s.strategy.as_str())),
        strategy: current.map(|s| s.strategy),
        autostart,
        winws_running: winws_running(),
        strategies,
        ipset_mode: ipset_mode(zdir),
        youtube_ws: read_youtube_ws(zdir),
        watching: Closed::new(zdir).since(),
    }
}

// ---------- для тестов других модулей ----------

/// Временная папка запрета как в tests/test_core.py (make_zapret) — общая для тестов split/suspend.
#[cfg(test)]
pub(crate) mod testkit {
    use std::path::{Path, PathBuf};

    pub const BAT: &str = r#"@echo off
cd /d "%~dp0"
set "BIN=%~dp0bin\"
set "LISTS=%~dp0lists\"
start "zapret: %~n0" /min "%BIN%winws2.exe" --wf-tcp=80,443,%GameFilterTCP% --wf-udp=443,%GameFilterUDP% ^
--filter-tcp=443 --hostlist="%LISTS%list-general.txt" --dpi-desync=fake --dpi-desync-fake-tls="%BIN%tls.bin" --new ^
--filter-udp=%GameFilterUDP% --ipset="%LISTS%ipset-all.txt" --dpi-desync-fake-tls=^! --dpi-desync-cutoff=n2
"#;

    /// Уникальная пустая папка во временной.
    pub fn temp_dir(tag: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let d = std::env::temp_dir().join(format!("pipo-test-{tag}-{}-{n}-{t}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    pub fn write(p: &Path, text: &str) {
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(p, text).unwrap();
    }

    pub fn make_zapret(root: &Path) -> PathBuf {
        let z = root.join("Zapret");
        for d in ["bin", "lists", "utils"] {
            std::fs::create_dir_all(z.join(d)).unwrap();
        }
        std::fs::write(z.join("bin").join("winws2.exe"), b"old-winws").unwrap();
        write(&z.join("service.bat"), "@echo off\nset \"LOCAL_VERSION=1.10.4\"\n");
        write(&z.join("general.bat"), BAT);
        write(&z.join("general (ALT).bat"), BAT);
        let l = z.join("lists");
        let base: Vec<String> = (1..200).map(|i| format!("10.{i}.0.0/16")).collect();
        let iracing = ["3.2.66.0/23", "10.5.0.0/16"]; // одна подсеть уже есть в базе
        write(&l.join("ipset-all.txt.pre-iracing"), &(base.join("\n") + "\n"));
        let mut merged = base.clone();
        merged.push("3.2.66.0/23".into());
        write(&l.join("ipset-all.txt"), &(merged.join("\n") + "\n"));
        write(&l.join("ipset-all.txt.backup"), &(merged.join("\n") + "\n"));
        write(&l.join("ipset-iracing.txt"), &(iracing.join("\n") + "\n"));
        write(&l.join("ipset-exclude-user.txt"), &format!("{}\n", super::PLACEHOLDER_IP));
        write(&l.join("list-general-user.txt"), "# Never leave this file empty\ndomain.example.abc\nmy-blocked.org\n");
        write(&l.join("list-exclude-user.txt"), "domain.example.abc\n");
        write(&l.join("ipset-exclude.txt"), "10.0.0.0/8\n");
        write(&l.join("list-general.txt"), "discord.com\n");
        write(&z.join("utils").join("game_filter.enabled"), "all\n");
        z
    }
}

#[cfg(test)]
mod tests {
    use super::testkit::*;
    use super::*;

    /// Как сборка kinlay0: блоки опций разделены пустыми строками, пути относительно bin.
    const BAT2: &str = r#"@echo off
set "BIN=%~dp0bin\"
set "LISTS=..\lists\"
set "LUA=..\lua\"
cd /d "%BIN%"

start "zapret: %~n0" /min "%BIN%winws2.exe" --wf-tcp-out=80,443,%GameFilterTCP% --wf-udp-out=443,%GameFilterUDP% %YoutubeWSOptions% ^

--lua-init=@"%LUA%zapret-lib.lua" ^
--lua-init=@"%LUA%zapret-antidpi.lua" ^

%YoutubeWSProfile% ^
--name="domain tls" ^
--filter-tcp=80,443 ^
--hostlist="%LISTS%list-general.txt" ^
--payload=tls_client_hello ^
--lua-desync=fake:blob=tls_google:repeats=6 ^
--lua-desync=multisplit:pos=2
"#;

    #[test]
    fn programs_reach_the_service_command_when_winws_knows_them() {
        let f = fx();
        let command = |z: &Path| build_bin_path_in(z, None, "general", &GameFilter::default()).unwrap();
        let state = |cmd: &str| command_state(&f.z, None, "general", cmd);
        let plain = command(&f.z);
        let programs = Programs { direct: vec!["xray.exe".into(), "my vpn.exe".into()], through: vec!["game.exe".into()] };
        for (name, text) in programs.files() {
            write(&f.z.join("lists").join(name), &text);
        }
        assert_eq!(command(&f.z), plain, "прежний winws2 с такой командой не запустился бы");
        assert_eq!(state(&plain), CommandState::Fine);
        assert!(programs_problem(&f.z, None, Some("general")).unwrap().contains("Flowseal"));
        assert!(programs_problem(&f.z, Some(&f.z2), Some(&tag("general (ALT14)"))).unwrap().contains("kinlay0"));

        std::fs::write(winws_exe(&f.z), b"winws2 1.0.9 filter-applist").unwrap(); // набор обновился
        let taught = command(&f.z);
        let args = plain_args(&taught);
        assert_eq!(args[1..4], ["--chdir", "--applist=pipo-direct:xray.exe,my vpn.exe", "--applist=pipo-zapret:game.exe"]);
        assert_eq!(args.iter().filter(|a| *a == "--filter-applist=pipo-zapret").count(), 1, "двойник у профиля по IPSet");
        assert_eq!(programs_problem(&f.z, None, Some("general")), None);
        assert_eq!((state(&plain), state(&taught)), (CommandState::OtherPrograms, CommandState::Fine));

        write(&f.z.join("lists/apps-general-user.txt"), "");
        assert_eq!(state(&taught), CommandState::OtherPrograms, "правило убрали");
        std::fs::write(winws_exe(&f.z), b"old-winws").unwrap(); // вернули прежний набор
        assert_eq!((state(&taught), state(&plain)), (CommandState::OtherPrograms, CommandState::Fine));
    }

    #[test]
    fn tricks_are_counted_from_circular_steps() {
        let args = |s: &str| -> Vec<String> { s.split(' ').map(str::to_owned).collect() };
        assert_eq!(tricks(&args("--payload=all --lua-desync=fake:blob=tls:repeats=6 --lua-desync=multisplit:pos=2")), Tricks::ONE);
        let circular = "--lua-desync=circular:key=yt:nld=2:fails=2:time=120:reset --lua-desync=fake:blob=tls:strategy=1 \
             --lua-desync=multisplit:pos=2:strategy=1 --lua-desync=fake:strategy=2 --lua-desync=hostfakesplit:strategy=3:final";
        assert_eq!(tricks(&args(circular)), Tricks { count: 3, fails: 2 });
        assert_eq!((Tricks::ONE.more_tries(), tricks(&args(circular)).more_tries()), (0, 4));
        // сколько неудач терпеть, не сказано — столько, сколько терпит сам circular
        assert_eq!(tricks(&args("--lua-desync=circular:key=yt --lua-desync=fake:strategy=1 --lua-desync=fake:strategy=2")), Tricks { count: 2, fails: 3 });
    }

    struct Fx {
        tmp: PathBuf,
        z: PathBuf,
        z2: PathBuf,
    }

    impl Drop for Fx {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.tmp);
        }
    }

    fn fx() -> Fx {
        let tmp = temp_dir("zapret");
        let z = make_zapret(&tmp);
        let z2 = tmp.join("Zapret2");
        for d in ["bin", "lists", "lua", "utils"] {
            std::fs::create_dir_all(z2.join(d)).unwrap();
        }
        std::fs::write(z2.join("bin").join("winws2.exe"), b"winws2").unwrap();
        write(&z2.join("service.bat"), "@echo off\nset \"LOCAL_VERSION=1.1.5\"\n");
        write(&z2.join("general (SIMPLE FAKE).bat"), BAT2);
        write(&z2.join("general (ALT14).bat"), BAT2);
        write(&z2.join("lists").join("ipset-all.txt"), "192.0.2.0/24\n");
        Fx { tmp, z, z2 }
    }

    fn gf(mode: &str, tcp: &str, udp: &str) -> GameFilter {
        GameFilter { mode: mode.into(), tcp: tcp.into(), udp: udp.into() }
    }

    fn tag(s: &str) -> String {
        s.to_owned() + KINLAY_TAG
    }

    #[test]
    fn game_filter_takes_ports() {
        for (mode, udp, want) in [
            ("all", DEFAULT_GAME_RANGE, true),
            ("udp", DEFAULT_GAME_RANGE, true),
            ("tcp", DEFAULT_GAME_RANGE, false),
            ("disabled", DEFAULT_GAME_RANGE, false),
            ("all", "1024-7769,7771-65535", false),
            ("all", "443,7770", true),
            ("all", "30000-65535", false),
        ] {
            assert_eq!(gf(mode, DEFAULT_GAME_RANGE, udp).takes_udp(7770), want, "{mode} {udp}");
        }
    }

    /// service.bat меняет фильтр только в файле: служба, поставленная раньше, помнит команду с прежними портами.
    #[test]
    fn stale_filter_in_service_command() {
        let f = fx();
        let of = |mode: &str| build_bin_path_in(&f.z, None, "general", &gf(mode, DEFAULT_GAME_RANGE, DEFAULT_GAME_RANGE)).unwrap();
        let on = gf("all", DEFAULT_GAME_RANGE, DEFAULT_GAME_RANGE);
        assert!(!command_has_filter(&of("disabled"), &on));
        assert!(!command_has_filter(&of("tcp"), &on));
        assert!(command_has_filter(&of("all"), &on));
        assert!(command_has_filter(&of("udp"), &on));
        // при запуске такую команду никто не пересобирает
        assert_eq!(command_state(&f.z, None, "general", &of("disabled")), CommandState::Fine);
    }

    #[test]
    fn strategy_outside_zapret_dir_refused() {
        let f = fx();
        write(&f.tmp.join("evil.bat"), BAT);
        assert!(build_args_in(&f.z, None, "../evil", &gf("all", DEFAULT_GAME_RANGE, DEFAULT_GAME_RANGE)).is_err());
    }

    /// Lua различает регистр: «active_game» при имени ACTIVE_GAME в blobs.lua — и фейки игрового UDP не уходят.
    #[test]
    fn blob_names_follow_blobs_lua() {
        let f = fx();
        write(&f.z2.join("lua").join("blobs.lua"), "local blobs = {\n\tACTIVE_GAME = \"ACTIVE_GAME_UDP.bin\",\n\ttls_google = \"a.bin\",\n}\n");
        let bat = BAT2.replace("blob=tls_google:repeats=6", "blob=active_game:repeats=12:payload=all");
        write(&f.z2.join("general (PIPO EVO 1).bat"), &bat);
        let args = build_args_in(&f.z, Some(&f.z2), &tag("general (PIPO EVO 1)"), &GameFilter::default()).unwrap();
        assert!(args.contains(&"--lua-desync=fake:blob=ACTIVE_GAME:repeats=12:payload=all".to_owned()), "{args:?}");
    }

    #[test]
    fn blob_names_fixed_only_by_case() {
        let names = ["ACTIVE_GAME", "stun", "Stun2"].map(String::from);
        let fix = |s: &str| fix_blob_names(s, &names);
        assert_eq!(fix("fake:blob=active_game:repeats=2 x:seqovl_pattern=STUN2"), "fake:blob=ACTIVE_GAME:repeats=2 x:seqovl_pattern=Stun2");
        for same in ["fake:blob=stun", "fake:blob=0x00", "fake:blob=fake_default_tls:x", "--blob=STUN:0x00 fake:blob=STUN", "fake:blob=", "--blob=active_game:0x1"] {
            assert_eq!(fix(same), same);
        }
    }

    #[test]
    fn case_only_change_needs_two_writes() {
        assert!(case_only_change("winws2 blob=active_game", "winws2 blob=ACTIVE_GAME"));
        assert!(!case_only_change("winws2 a", "winws2 a"));
        assert!(!case_only_change("winws2 a", "winws2 a ")); // промежуточная команда запишется
        assert!(!case_only_change("winws2 a", "winws2 b"));
    }

    #[test]
    fn old_evo_bats_repaired_others_kept() {
        let f = fx();
        write(&f.z2.join("lua").join("blobs.lua"), "\tACTIVE_GAME = \"a.bin\",\n");
        let (ours, alien) = (f.z2.join("general (PIPO EVO 3).bat"), f.z2.join("general (ALT14e).bat"));
        for p in [&ours, &alien] {
            write(p, "rem\r\n--lua-desync=fake:blob=active_game\r\n");
        }
        repair_evo_bats(&f.z2).unwrap();
        assert_eq!(std::fs::read_to_string(&ours).unwrap(), "rem\r\n--lua-desync=fake:blob=ACTIVE_GAME\r\n");
        assert_eq!(std::fs::read_to_string(&alien).unwrap(), "rem\r\n--lua-desync=fake:blob=active_game\r\n");
    }

    #[test]
    fn args_substitution() {
        let f = fx();
        let args = build_args_in(&f.z, None, "general", &gf("udp", "1024-65535", "50000-60000")).unwrap();
        let joined = args.join(" ");
        assert!(joined.contains("--wf-tcp=80,443,12"), "{joined}"); // TCP выключен -> заглушка 12
        assert!(joined.contains("--wf-udp=443,50000-60000"));
        assert!(args.contains(&format!("--hostlist={}\\lists\\list-general.txt", f.z.display())));
        assert!(args.contains(&"--dpi-desync-fake-tls=!".to_owned())); // ^! -> !
        assert!(!joined.contains('^'));
        assert!(!joined.contains('%'));
    }

    #[test]
    fn path_with_spaces_keeps_quotes() {
        let f = fx();
        let z2 = f.tmp.join("My Zapret");
        for d in ["bin", "lists"] {
            std::fs::create_dir_all(z2.join(d)).unwrap();
        }
        std::fs::copy(f.z.join("bin").join("winws2.exe"), z2.join("bin").join("winws2.exe")).unwrap();
        std::fs::copy(f.z.join("general.bat"), z2.join("general.bat")).unwrap();
        let args = build_args_in(&z2, None, "general", &GameFilter::default()).unwrap();
        assert!(args.contains(&format!("--hostlist=\"{}\\lists\\list-general.txt\"", z2.display())), "{args:?}");
    }

    #[test]
    fn unknown_variable() {
        let f = fx();
        write(&f.z.join("bad.bat"), "start \"x\" \"%BIN%winws2.exe\" --x=%FOO%\n");
        let e = build_args_in(&f.z, None, "bad", &GameFilter::default()).unwrap_err();
        assert_eq!(e.0, "неизвестная переменная %FOO% в bad.bat");
    }

    #[test]
    fn strategy_order_like_service_bat() {
        let f = fx();
        assert_eq!(list_in(&f.z, None), ["general", "general (ALT)"]);
        write(&f.z.join("general (ALT10).bat"), BAT);
        write(&f.z.join("general (ALT2).bat"), BAT);
        write(&f.z.join("service_install.bat"), BAT);
        assert_eq!(list_in(&f.z, None), ["general", "general (ALT)", "general (ALT2)", "general (ALT10)"]);
    }

    #[test]
    fn game_filter_roundtrip_and_legacy() {
        let f = fx();
        assert_eq!(read_game_filter(&f.z).mode, "all"); // старый формат «all»
        write_game_filter(&f.z, &gf("tcp", "1024-2000", "3000")).unwrap();
        assert_eq!(read_game_filter(&f.z), gf("tcp", "1024-2000", "3000"));
    }

    #[test]
    fn range_validation() {
        assert_eq!(validate_range("1024-1934, 1936-65535").as_deref(), Some("1024-1934,1936-65535"));
        for bad in ["", "0-5", "70000", "500-100", "abc", "1024-"] {
            assert_eq!(validate_range(bad), None, "{bad}");
        }
    }

    #[test]
    fn merged_list_flowseal_first() {
        let f = fx();
        assert_eq!(
            list_in(&f.z, Some(&f.z2)),
            ["general".to_owned(), "general (ALT)".into(), tag("general (ALT14)"), tag("general (SIMPLE FAKE)")]
        );
    }

    #[test]
    fn pack_of_strategy() {
        let f = fx();
        let k = Some(f.z2.as_path());
        assert_eq!(pack_in(&f.z, k, "general"), f.z);
        assert_eq!(pack_in(&f.z, k, &tag("general (ALT14)")), f.z2);
        assert_eq!(bat_in(&f.z, k, &tag("general (ALT14)")), f.z2.join("general (ALT14).bat"));
    }

    #[test]
    fn same_folder_means_no_kinlay0() {
        let f = fx();
        assert_eq!(kinlay0_of(&f.z, &f.z), None);
        assert_eq!(kinlay0_of(&f.z, &PathBuf::from(f.z.display().to_string().to_uppercase() + "\\")), None);
        assert_eq!(kinlay0_of(&f.z, &f.z2), Some(f.z2.clone()));
    }

    #[test]
    fn kinlay0_not_installed() {
        let f = fx();
        std::fs::remove_file(f.z2.join("bin").join("winws2.exe")).unwrap();
        assert_eq!(list_in(&f.z, Some(&f.z2)), ["general", "general (ALT)"]);
    }

    #[test]
    fn legacy_zapret1_hidden() {
        let f = fx();
        std::fs::rename(f.z.join("bin").join("winws2.exe"), f.z.join("bin").join("winws.exe")).unwrap();
        for n in ["general.bat", "general (ALT).bat"] {
            let p = f.z.join(n);
            let t = std::fs::read_to_string(&p).unwrap().replace("winws2.exe", "winws.exe");
            std::fs::write(&p, t).unwrap();
        }
        assert!(is_legacy(&f.z));
        assert_eq!(list_in(&f.z, Some(&f.z2)), [tag("general (ALT14)"), tag("general (SIMPLE FAKE)")]);
        let packs = packs_in(&f.z, Some(&f.z2));
        assert!(packs[0].legacy);
        assert_eq!(packs[1].count, 2);
        assert_eq!(packs.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["flowseal", "kinlay0"]);
        assert_eq!(packs[1].version.as_deref(), Some("1.1.5"));
    }

    #[test]
    fn kinlay0_pack_files_and_shared_lists() {
        let f = fx();
        let args = build_args_in(&f.z, Some(&f.z2), &tag("general (SIMPLE FAKE)"), &gf("tcp", "1024-65535", DEFAULT_GAME_RANGE)).unwrap();
        let (k, z) = (format!("{}\\", f.z2.display()), format!("{}\\", f.z.display()));
        assert!(args.contains(&format!("--lua-init=@{k}lua\\zapret-lib.lua")), "{args:?}");
        assert!(args.contains(&format!("--hostlist={z}lists\\list-general.txt")));
        assert!(args.contains(&"--name=\"domain tls\"".to_owned()));
        assert_eq!(args.last().unwrap(), "--lua-desync=multisplit:pos=2");
        assert!(args.contains(&"--wf-tcp-out=80,443,1024-65535".to_owned()));
        assert!(args.contains(&"--wf-udp-out=443,12".to_owned()));
        assert!(!args.iter().any(|a| a.contains("..\\") || a.contains('%')));
        assert_eq!(args[0], "--chdir");
    }

    // Lua-файлы наборов: только то, по чему отличаются схемы YouTube WS
    const RETRY: (&str, &str) = ("wssize-retry.lua", "function wssize_first_retry(ctx, desync)\nend\n");
    const COMPENSATE: (&str, &str) = ("wssize-compensate.lua", "function wssize_compensate(ctx, desync)\nend\n");
    const ANTIDPI_107: (&str, &str) = ("zapret-antidpi.lua", "function wssize(ctx, desync)\nend\n");
    const ANTIDPI_109: (&str, &str) = ("zapret-antidpi.lua", "function wssize(ctx, desync)\nend\n\nfunction wssize_fixer(ctx, desync)\nend\n");

    /// YoutubeWSOptions и YoutubeWSProfile режима ws-disorder из service.bat Flowseal 2.0.0 и kinlay0 1.2.1 (без кавычек).
    const WS_200: [&str; 2] = [
        r"--wf-tcp-empty=1 --ipcache-hostname=1 --lua-init=@..\lua\wssize-compensate.lua --lua-init=@..\lua\wssize-retry.lua",
        "--name=GooglevideoWS --filter-tcp=443 --hostlist-domains=googlevideo.com --payload=all --in-range=-s1 --lua-desync=wssize_first_retry --lua-desync=wssize_compensate --in-range=x --lua-desync=wssize:wsize=1:scale=1 --payload=tls_client_hello --lua-desync=multidisorder:pos=1,midsld-1:ip_id=zero --new",
    ];
    /// То же из service.bat ветки main после 25e5ea9d (18.12.2026).
    const WS_MAIN: [&str; 2] = [
        r"--wf-tcp-empty=1 --ipcache-hostname=1 --lua-init=@..\lua\wssize-retry.lua",
        "--name=GooglevideoWS --filter-tcp=443 --hostlist-domains=googlevideo.com --payload=all --lua-desync=wssize_first_retry --lua-desync=wssize_fixer:wsize=1:scale=1 --payload=tls_client_hello --lua-desync=multidisorder:pos=1,midsld-1:ip_id=zero --new",
    ];

    /// Набор Flowseal с такими файлами в lua\ и стратегией, которая просит YouTube WS.
    fn ws_pack(lua: &[(&str, &str)]) -> Fx {
        let f = fx();
        write(&f.z.join("general (WS).bat"), BAT2);
        for (name, text) in lua {
            write(&f.z.join("lua").join(name), text);
        }
        f
    }

    /// Команда этой стратегии с путями от bin, как в service.bat.
    fn ws_command(f: &Fx) -> String {
        let args = build_args_in(&f.z, None, "general (WS)", &GameFilter::default()).unwrap();
        args.join(" ").replace(&f.z.display().to_string(), "..")
    }

    #[test]
    fn youtube_ws_old_pack_keeps_compensate() {
        let cmd = ws_command(&ws_pack(&[RETRY, COMPENSATE, ANTIDPI_107]));
        assert!(WS_200.iter().all(|s| cmd.contains(s)), "{cmd}");
    }

    #[test]
    fn youtube_ws_new_pack_uses_fixer() {
        let cmd = ws_command(&ws_pack(&[RETRY, ANTIDPI_109]));
        assert!(WS_MAIN.iter().all(|s| cmd.contains(s)), "{cmd}");
        assert!(!cmd.contains("compensate"), "{cmd}"); // такого файла в наборе нет — winws2 не запустится
    }

    /// Обновление кладёт файлы поверх и ничего не удаляет: wssize-compensate.lua остаётся от прежнего выпуска,
    /// но service.bat нового выпуска им уже не пользуется.
    #[test]
    fn youtube_ws_updated_over_old_pack_uses_fixer() {
        let cmd = ws_command(&ws_pack(&[RETRY, COMPENSATE, ANTIDPI_109]));
        assert!(WS_MAIN.iter().all(|s| cmd.contains(s)), "{cmd}");
        assert!(!cmd.contains("compensate"), "{cmd}");
    }

    /// У каждого набора своя схема и свои Lua-файлы: Flowseal уже обновился, kinlay0 ещё нет.
    #[test]
    fn youtube_ws_scheme_is_per_pack() {
        let f = ws_pack(&[RETRY, ANTIDPI_109]);
        for (name, text) in [RETRY, COMPENSATE, ANTIDPI_107] {
            write(&f.z2.join("lua").join(name), text);
        }
        let command = |strategy: &str, pack: &Path| {
            let args = build_args_in(&f.z, Some(&f.z2), strategy, &GameFilter::default()).unwrap();
            args.join(" ").replace(&format!(r"{}\lua", pack.display()), r"..\lua")
        };
        let (flowseal, kinlay0) = (command("general (WS)", &f.z), command(&tag("general (ALT14)"), &f.z2));
        assert!(WS_MAIN.iter().all(|s| flowseal.contains(s)), "{flowseal}");
        assert!(WS_200.iter().all(|s| kinlay0.contains(s)), "{kinlay0}");
    }

    /// Схему сменили ещё раз или файлы пропали: стратегия собирается без профиля YouTube WS, а не ломается.
    #[test]
    fn youtube_ws_without_any_scheme_is_left_out() {
        let similar = ("zapret-antidpi.lua", "function wssize_fixer2(ctx, desync)\nend\n"); // похожее имя — не та функция
        for lua in [&[RETRY, ANTIDPI_107][..], &[COMPENSATE, ANTIDPI_109], &[RETRY, COMPENSATE, similar], &[]] {
            let f = ws_pack(lua);
            let cmd = ws_command(&f);
            write_youtube_ws(&f.z, "disabled").unwrap();
            assert_eq!(cmd, ws_command(&f)); // ровно та же команда, что с выключенным режимом
            assert!(!cmd.contains("wssize") && !cmd.contains("GooglevideoWS"), "{cmd}");
        }
    }

    #[test]
    fn youtube_ws_problem_only_when_asked_for_and_missing() {
        let f = ws_pack(&[RETRY, ANTIDPI_107]);
        let problem = |s: &str| youtube_ws_problem_in(&f.z, Some(&f.z2), s);
        let text = problem("general (WS)").unwrap();
        assert!(text.contains("YouTube") && text.contains("наборе Flowseal") && text.contains("«Обновления»"), "{text}");
        assert!(problem(&tag("general (ALT14)")).unwrap().contains("наборе kinlay0"));
        assert_eq!(problem("general"), None); // этот .bat профиля YouTube WS не просит
        write_youtube_ws(&f.z, "disabled").unwrap();
        assert_eq!(problem("general (WS)"), None); // пользователь выключил режим сам
        assert_eq!(youtube_ws_problem_in(&ws_pack(&[RETRY, ANTIDPI_109]).z, None, "general (WS)"), None);
    }

    /// Программу перенесли вместе с наборами, а служба зовёт winws2 из прежней папки.
    #[test]
    fn service_command_follows_the_moved_folder() {
        let f = ws_pack(&[RETRY, COMPENSATE, ANTIDPI_107, ("zapret-lib.lua", "")]);
        let command = |z: &Path| build_bin_path_in(z, None, "general (WS)", &GameFilter::default()).unwrap();
        let old = command(&f.z);
        let new = f.tmp.join("Пипо Алексей").join("flowseal");
        std::fs::create_dir_all(new.parent().unwrap()).unwrap();
        assert_eq!(command_state(&new, None, "general (WS)", &old), CommandState::Fine, "прежняя папка на месте: служба чужая");
        std::fs::rename(&f.z, &new).unwrap();
        assert_eq!(command_state(&new, None, "general (WS)", &old), CommandState::Moved);
        assert_eq!(lists_problem(&new, &old), None);
        write(&f.z.join("bin").join("WinDivert64.sys"), ""); // перенесли, не остановив запрет
        assert_eq!(command_state(&new, None, "general (WS)", &old), CommandState::Moved);
        assert_eq!(lists_problem(&new, &old), None);
        assert_eq!(command_state(&new, None, "general (WS)", &command(&new)), CommandState::Fine);
        // наборов нет нигде — исправлять нечем
        assert_eq!(command_state(&f.tmp.join("нет"), None, "general (WS)", &old), CommandState::Fine);
    }

    /// Служба помнит команду, собранную из прежних файлов: набор заменили — winws2 с ней не запустится.
    #[test]
    fn service_command_broken_after_pack_replaced() {
        let f = ws_pack(&[RETRY, COMPENSATE, ANTIDPI_107, ("zapret-lib.lua", "")]);
        let command = || build_bin_path_in(&f.z, None, "general (WS)", &GameFilter::default()).unwrap();
        let state = |cmd: &str| command_state(&f.z, None, "general (WS)", cmd);
        let old = command();
        assert_eq!(state(&old), CommandState::Fine);
        // чистая установка нового выпуска: старого файла больше нет
        std::fs::remove_file(f.z.join("lua").join(COMPENSATE.0)).unwrap();
        write(&f.z.join("lua").join(ANTIDPI_109.0), ANTIDPI_109.1);
        assert_eq!(state(&old), CommandState::Broken);
        let new = command();
        assert_eq!(state(&new), CommandState::Fine);
        // вернулись на прежний выпуск: файлы на месте, но функции wssize_fixer нет
        write(&f.z.join("lua").join(ANTIDPI_107.0), ANTIDPI_107.1);
        assert_eq!(state(&new), CommandState::Broken);
    }

    /// Команду собрали, когда подключать было нечего. Файлы вернулись — вернуть и профиль, а до тех пор говорить,
    /// что в службе его нет.
    #[test]
    fn service_command_regains_youtube_ws() {
        let f = ws_pack(&[ANTIDPI_107, ("zapret-lib.lua", "")]);
        let bare = build_bin_path_in(&f.z, None, "general (WS)", &GameFilter::default()).unwrap();
        let state = |cmd: &str| command_state(&f.z, None, "general (WS)", cmd);
        let problem = |cmd: &str| service_ws_problem(&f.z, None, "general (WS)", cmd);
        assert_eq!(state(&bare), CommandState::Fine);
        assert!(problem(&bare).unwrap().contains("Lua-файлов"));
        for (name, text) in [RETRY, COMPENSATE] {
            write(&f.z.join("lua").join(name), text);
        }
        assert_eq!(state(&bare), CommandState::NoYoutubeWs);
        assert!(problem(&bare).unwrap().contains("перезапустите"));
        let full = build_bin_path_in(&f.z, None, "general (WS)", &GameFilter::default()).unwrap();
        assert_eq!(state(&full), CommandState::Fine);
        assert_eq!(problem(&full), None);
        write_youtube_ws(&f.z, "disabled").unwrap(); // выключил пользователь — возвращать нечего
        assert_eq!(state(&bare), CommandState::Fine);
        assert_eq!(problem(&bare), None);
    }

    /// service.bat пишет в службу пути к Lua относительно bin и в кавычках — такая команда исправна.
    #[test]
    fn service_command_from_service_bat_is_fine() {
        let f = ws_pack(&[RETRY, COMPENSATE, ANTIDPI_107]);
        let exe = f.z.join("bin").join("winws2.exe");
        let state = |file: &str| {
            let cmd = format!(r#""{}" --chdir --lua-init=@"..\lua\{file}" --name=GooglevideoWS"#, exe.display());
            command_state(&f.z, None, "general (WS)", &cmd)
        };
        assert_eq!(state("wssize-retry.lua"), CommandState::Fine);
        assert_eq!(state("no-such-file.lua"), CommandState::Broken);
    }

    /// Служба с такой командой; name — имя стратегии в реестре.
    fn service(f: &Fx, name: &str, cmd: &str) -> Installed {
        installed_in(&f.z, Some(&f.z2), name.to_owned(), cmd.to_owned())
    }

    /// Начало команды, как его пишет service.bat набора из папки root.
    fn bat_command(root: &Path) -> String {
        format!(r#""{}" --chdir --hostlist="..\lists\list-general.txt""#, root.join("bin").join("winws2.exe").display())
    }

    /// Службу из посторонней папки при запуске не трогаем: собрав команду заново, мы молча сменили бы ей набор.
    #[test]
    fn service_of_another_folder_is_left_alone() {
        let f = ws_pack(&[RETRY, COMPENSATE, ANTIDPI_107]);
        let command = |root: &Path| bat_command(root) + r#" --lua-init=@"..\lua\no-such-file.lua""#;
        let (ours, other) = (command(&f.z), command(&f.tmp.join("Other")));
        write(&f.tmp.join("Other").join("bin").join("winws2.exe"), "");
        assert_eq!(command_state(&f.z, Some(&f.z2), "general (WS)", &ours), CommandState::Broken);
        assert_eq!(command_state(&f.z, Some(&f.z2), "general (WS)", &other), CommandState::Fine);
        assert_eq!(service_ws_problem(&f.z, Some(&f.z2), "general (WS)", &other), None);
    }

    /// service.bat kinlay0 пишет имя без « [kinlay0]», а у Flowseal есть стратегия с тем же именем. Раньше смена
    /// игрового фильтра или обновление набора собирали команду из папки Flowseal и молча подменяли стратегию.
    #[test]
    fn service_from_kinlay0_bat_is_not_flowseal() {
        let f = fx();
        write(&f.z.join("general (ALT14).bat"), BAT);
        let (name, tagged) = ("general (ALT14)", tag("general (ALT14)"));
        let of = |root: &Path, name: &str| {
            let s = service(&f, name, &bat_command(root));
            (s.strategy, s.zdir)
        };
        assert_eq!(of(&f.z2, name), (tagged.clone(), f.z2.clone()));
        let upper = PathBuf::from(f.z2.display().to_string().to_uppercase());
        assert_eq!(of(&upper, name), (tagged.clone(), upper)); // регистр пути не важен
        assert_eq!(of(&f.z2, &tagged), (tagged.clone(), f.z.clone())); // ставила программа: настройки — из основной папки
        assert_eq!(of(&f.z, name), (name.into(), f.z.clone())); // служба Flowseal
        // папка не из «Настроек»: чей это набор, говорит его service.bat
        let other = f.tmp.join("Other");
        assert_eq!(of(&other, name), (name.into(), f.z.clone()));
        write(&other.join("service.bat"), &format!("set \"GITHUB_VERSION_URL=https://raw.githubusercontent.com/{KINLAY_REPO}/main\"\n"));
        assert_eq!(of(&other, name), (tagged, other.clone()));
        // после обновления .bat стратегии ищем там же, где живёт служба
        for (root, name) in [(&f.z, name), (&f.z2, name), (&f.z2, &tag(name)), (&other, name)] {
            assert_eq!(service(&f, name, &bat_command(root)).bat(), root.join("general (ALT14).bat"));
        }
        // kinlay0 указан основной папкой: набор один, и пометка не нужна
        let single = installed_in(&other, None, name.into(), bat_command(&other));
        assert_eq!((single.strategy, single.zdir), (name.into(), other));
        assert_eq!(of(&f.z2, "").0, ""); // имени нет — помечать нечего
    }

    /// Списки, игровой фильтр и YouTube WS, выбранные в service.bat kinlay0, лежат в его папке. Пока стратегию
    /// не выбрали в программе, команда собирается заново с ними, а не с настройками основной папки.
    #[test]
    fn service_from_kinlay0_bat_keeps_its_settings() {
        let f = fx();
        for (name, text) in [RETRY, COMPENSATE, ANTIDPI_107] {
            write(&f.z2.join("lua").join(name), text);
        }
        write_game_filter(&f.z2, &gf("tcp", "5000-6000", DEFAULT_GAME_RANGE)).unwrap();
        write_youtube_ws(&f.z2, "disabled").unwrap();
        let of = |name: &str| service(&f, name, &bat_command(&f.z2));
        let rebuilt = |name: &str| rebuilt_command(&of(name)).unwrap();
        let exe = format!("\"{}\"", f.z2.join("bin").join("winws2.exe").display());
        let (main_lists, own_lists) = (format!(r"{}\lists\", f.z.display()), format!(r"{}\lists\", f.z2.display()));

        let own = rebuilt("general (ALT14)");
        assert!(own.starts_with(&exe) && own.contains(&own_lists) && !own.contains(&main_lists), "{own}");
        assert!(own.contains("--wf-tcp-out=80,443,5000-6000 ") && !own.contains("GooglevideoWS"), "{own}");
        // «Игры» показывают фильтр, с которым служба работает: иначе «Сохранить порты» выключало бы его
        let shown = |s: Option<Installed>| game_filter_in(&f.z, s.as_ref()).mode;
        assert_eq!(shown(Some(of("general (ALT14)"))), "tcp");
        assert_eq!(shown(Some(of(&tag("general (ALT14)")))), "all");
        assert_eq!(shown(None), "all");
        // игровой фильтр сменили в программе — он доходит и до такой службы, остальное прежнее
        let new = gf("udp", DEFAULT_GAME_RANGE, "40000-41000");
        set_game_filter_in(&f.z, Some(&of("general (ALT14)")), &new).unwrap();
        assert_eq!(read_game_filter(&f.z), new);
        let own = rebuilt("general (ALT14)");
        assert!(own.contains("--wf-tcp-out=80,443,12 ") && own.contains("--wf-udp-out=443,40000-41000 "), "{own}");
        assert!(own.contains(&own_lists) && !own.contains(&main_lists) && !own.contains("GooglevideoWS"), "{own}");
        // ту же стратегию ставила программа: настройки основной папки, YouTube WS там включён
        let ours = rebuilt(&tag("general (ALT14)"));
        assert!(ours.starts_with(&exe) && ours.contains(&main_lists) && !ours.contains(&own_lists), "{ours}");
        assert!(ours.contains("GooglevideoWS"), "{ours}");
    }

    /// «Сплит», игровые профили и режим IPSet меняют списки основной папки. Служба, которую поставил service.bat из
    /// другой папки, читает свои, и правила программы молча не работают — об этом надо сказать.
    #[test]
    fn service_with_other_lists_is_reported() {
        let f = fx();
        let problem = |cmd: &str| lists_problem(&f.z, cmd);
        let of = |name: &str| build_bin_path_in(&f.z, Some(&f.z2), name, &gf("all", DEFAULT_GAME_RANGE, DEFAULT_GAME_RANGE)).unwrap();
        // списки основной папки: ставила программа или service.bat из этой же папки
        assert_eq!(problem(&of("general (ALT)")), None);
        assert_eq!(problem(&of(&tag("general (ALT14)"))), None);
        assert_eq!(problem(&bat_command(&f.z)), None);
        assert_eq!(problem(&bat_command(Path::new(&f.z.display().to_string().to_uppercase()))), None); // регистр пути не важен
        // в самодельной стратегии часть списков своя, но «Сплит» она слушает
        let mixed = format!(r#""{}" --hostlist="C:\my\sites.txt" --ipset="..\lists\ipset-all.txt""#, winws_exe(&f.z).display());
        assert_eq!(problem(&mixed), None);

        // service.bat kinlay0: первым стоит YouTube WS с доменом прямо в команде, в конец вписан свой список
        let ws = "--chdir --hostlist-domains=googlevideo.com ";
        let kinlay0 = bat_command(&f.z2).replace("--chdir ", ws) + r#" --hostlist="..\lists\my-sites.txt""#;
        // что советуем: (установить Flowseal, сменить стратегию)
        let advice = || {
            let why = problem(&kinlay0).unwrap();
            assert!(why.contains(&format!("из {}.", f.z2.join("lists").display())), "{why}");
            // фильтр и свои домены после этого другие — сказать надо в любом случае
            assert!(why.ends_with("проверьте игровой фильтр в «Играх», а свои домены из прежних списков внесите в «Сплит»"), "{why}");
            (why.contains("установите или переустановите Flowseal"), why.contains("«Сменить стратегию»"))
        };
        // менять стратегию рано, пока в основной папке нет списков Flowseal или *-user.txt: winws2 не запустится
        let (base, user) = (f.z.join("lists").join("list-general.txt"), f.z.join("lists").join("list-general-user.txt"));
        assert!(base.is_file() && user.is_file());
        assert_eq!(advice(), (false, true));
        std::fs::remove_file(&base).unwrap();
        assert_eq!(advice(), (true, false));
        write(&base, "discord.com\n");
        assert_eq!(advice(), (false, true));
        std::fs::remove_file(&user).unwrap(); // Flowseal распаковали вручную и ни разу не запускали
        assert_eq!(advice(), (true, false));
        // посторонняя папка, даже с пробелом в пути; в «Настройках» сменили основную папку
        std::fs::create_dir_all(f.tmp.join("My zapret").join("lists")).unwrap();
        assert!(problem(&bat_command(&f.tmp.join("My zapret"))).unwrap().contains(r"My zapret\lists."));
        assert!(lists_problem(&f.tmp.join("New"), &of("general (ALT)")).unwrap().contains(&format!("из {}.", f.z.join("lists").display())));
        // списков в команде нет — сказать нечего
        assert_eq!(problem(""), None);
        assert_eq!(problem(r#""C:\Other\bin\winws2.exe" --chdir --filter-tcp=443"#), None);
    }

    /// Стратегии службы в наборе больше нет: фильтр не переключаем и говорим, что делать.
    #[test]
    fn filter_waits_for_the_strategy() {
        let f = fx();
        let (was, new) = (read_game_filter(&f.z), gf("udp", DEFAULT_GAME_RANGE, "40000-41000"));
        let set = |name: &str| set_game_filter_in(&f.z, Some(&service(&f, name, &bat_command(&f.z))), &new).map_err(|e| e.0);
        assert_eq!(set("general (GONE)"), Err("нет стратегии «general (GONE)». Выберите стратегию на «Пульте»".into()));
        assert_eq!(read_game_filter(&f.z), was);
        assert_eq!(set("general"), Ok(()));
        assert_eq!(read_game_filter(&f.z), new);
    }

    /// Режим YouTube WS такой службы — тоже из папки kinlay0: выключен там — не жалуемся и не включаем заново.
    #[test]
    fn service_from_kinlay0_bat_has_its_youtube_ws_mode() {
        let f = fx();
        let url = format!("https://raw.githubusercontent.com/{KINLAY_REPO}/main/.service/version.txt");
        write(&f.z2.join("service.bat"), &format!("set \"GITHUB_VERSION_URL={url}\"\n"));
        let s = service(&f, "general (ALT14)", &bat_command(&f.z2));
        let state = || command_state(&s.zdir, s.kdir.as_deref(), &s.name, &s.cmd);
        let problem = || service_ws_problem(&s.zdir, s.kdir.as_deref(), &s.name, &s.cmd);
        assert_eq!(state(), CommandState::Fine);
        assert!(problem().unwrap().contains("в наборе kinlay0 нет")); // режим включён, но Lua-файлов нет
        write_youtube_ws(&f.z2, "disabled").unwrap();
        assert_eq!((state(), problem()), (CommandState::Fine, None));
        for (name, text) in [RETRY, COMPENSATE, ANTIDPI_107] {
            write(&f.z2.join("lua").join(name), text);
        }
        assert_eq!((state(), problem()), (CommandState::Fine, None));
        write_youtube_ws(&f.z2, "ws-disorder").unwrap();
        write_youtube_ws(&f.z, "disabled").unwrap(); // режим основной папки к этой службе не относится
        assert_eq!(state(), CommandState::NoYoutubeWs);
        assert!(problem().unwrap().contains("перезапустите"));
    }

    #[test]
    fn youtube_ws_default_and_unknown() {
        let f = ws_pack(&[RETRY, COMPENSATE, ANTIDPI_107]);
        assert_eq!(read_youtube_ws(&f.z), "ws-disorder"); // файла нет — как service.bat
        assert!(ws_command(&f).contains("GooglevideoWS"));
        write(&f.z.join("utils").join("youtube_ws.enabled"), "mode=weird\n");
        assert_eq!(read_youtube_ws(&f.z), "disabled");
        assert!(write_youtube_ws(&f.z, "nope").is_err());
        write_youtube_ws(&f.z, "disabled").unwrap();
        assert!(!ws_command(&f).contains("GooglevideoWS"));
    }

    #[test]
    fn bin_path_uses_pack_exe() {
        let f = fx();
        let k = Some(f.z2.as_path());
        let p = build_bin_path_in(&f.z, k, &tag("general (ALT14)"), &GameFilter::default()).unwrap();
        assert!(p.starts_with(&format!("\"{}\" ", f.z2.join("bin").join("winws2.exe").display())));
        let p = build_bin_path_in(&f.z, k, "general", &GameFilter::default()).unwrap();
        assert!(p.starts_with(&format!("\"{}\" --chdir ", f.z.join("bin").join("winws2.exe").display())));
    }

    #[test]
    fn untagged_name_of_kinlay0_refused() {
        let f = fx();
        assert!(build_args_in(&f.z, Some(&f.z2), "general (ALT14)", &GameFilter::default()).is_err());
    }

    #[test]
    fn versions_and_ipset_modes() {
        let f = fx();
        assert_eq!(local_version(&f.z).as_deref(), Some("1.10.4"));
        assert_eq!(ipset_mode(&f.z), "loaded");
        write(&ipset_all(&f.z), &format!("{PLACEHOLDER_IP}\n"));
        assert_eq!(ipset_mode(&f.z), "none");
        write(&ipset_all(&f.z), "");
        assert_eq!(ipset_mode(&f.z), "any");
        std::fs::remove_file(ipset_all(&f.z)).unwrap();
        assert_eq!(ipset_mode(&f.z), "any");
        std::fs::remove_file(f.z.join("service.bat")).unwrap();
        write(&f.z.join("version.txt"), " 2.0 \n");
        assert_eq!(local_version(&f.z).as_deref(), Some("2.0"));
    }

    #[test]
    fn extract_command_needs_start_line() {
        assert!(extract_winws_command("@echo off\nwinws2.exe --x\n").is_err());
        assert_eq!(extract_winws_command("START \"\" \"C:\\bin\\WINWS2.EXE\" --a ^\n--b\n--c").unwrap(), "--a --b");
    }

    /// Команда большинства стратегий длиннее 4000 символов. Раньше программа такую службу не видела: не чинила её
    /// команду, показывала автозапуск выключенным, а при неудачном запуске писала, что служба пропала.
    #[test]
    fn long_service_command_is_read_whole() {
        use windows_sys::Win32::System::Registry::{RegDeleteKeyW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_DWORD};
        let key = format!(r"Software\PipoAlexeyTest-service-{}", std::process::id());
        let cmd = format!(r#""C:\Zapret2\bin\winws2.exe" --chdir {}"#, "--lua-desync=fake:blob=tls_google ".repeat(250));
        assert!(cmd.len() > 8000);
        winutil::reg_set_string(false, &key, "ImagePath", &cmd).unwrap();
        assert_eq!(service_config_in(false, &key), None); // типа запуска нет — это не служба
        let start = SERVICE_AUTO_START;
        unsafe {
            RegSetKeyValueW(HKEY_CURRENT_USER, wide(&key).as_ptr(), wide("Start").as_ptr(), REG_DWORD, (&start as *const u32).cast(), 4);
        }
        assert_eq!(service_config_in(false, &key), Some((SERVICE_AUTO_START, cmd)));
        unsafe {
            RegDeleteKeyW(HKEY_CURRENT_USER, wide(&key).as_ptr());
        }
        assert_eq!(service_config_in(false, &key), None);
        // настоящая служба Windows
        let (start, cmd) = service_config_in(true, r"SYSTEM\CurrentControlSet\Services\EventLog").unwrap();
        assert!(start == SERVICE_AUTO_START && cmd.to_lowercase().starts_with(r"%systemroot%\system32\svchost.exe"), "{start} {cmd}");
    }

    #[test]
    fn service_state_of_missing_service_is_none() {
        assert_eq!(service_state("pipo-no-such-service"), None);
        assert!(service_state("Dhcp").is_some());
    }

    /// Принимает ли winws2 каждую стратегию из этих папок, со всеми файлами: PIPO_PACKS="папка Flowseal;папка kinlay0"
    /// cargo test -- --ignored --nocapture live_dry_run. Прав администратора сухой прогон не просит.
    #[test]
    #[ignore]
    fn live_dry_run() {
        use std::os::windows::process::CommandExt;
        let packs = std::env::var("PIPO_PACKS").unwrap_or(r"C:\Zapret;C:\Zapret2".into());
        let (z, k) = packs.split_once(';').map(|(z, k)| (Path::new(z), Path::new(k))).unwrap();
        let gf = GameFilter { mode: "all".into(), ..GameFilter::default() };
        let names = list_in(z, Some(k));
        // вместе с наблюдателем за закрытыми сайтами; список для него — в стороне от чужой папки
        let tmp = temp_dir("dry-run");
        let watcher = Closed::at(&tmp, &tmp);
        watcher.watch(true, 0.0).unwrap();
        // по одной: две копии winws2 с одинаковым фильтром вместе не работают
        let refused: Vec<String> = names.iter().filter_map(|name| {
            let args = watcher.teach(build_args_in(z, Some(k), name, &gf).unwrap());
            assert!(watcher.fits(&args) && args.iter().any(|a| a.starts_with("--hostlist-auto=")), "{name}: наблюдателя нет");
            let args = args.join(" ");
            let exe = winws_exe(&pack_in(z, Some(k), name));
            let run = || std::process::Command::new(&exe).raw_arg(&args).arg("--dry-run").env("__COMPAT_LAYER", "RunAsInvoker").output().unwrap();
            // осечка cygwin1.dll — не ответ winws2: спрашиваем снова
            let out = (0..3).map(|_| run()).find(|o| o.status.code() != Some(CYGWIN_NOT_LOADED)).expect("cygwin1.dll не грузится");
            let said = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
            (!out.status.success()).then(|| format!("{name}: {}", probe_tail(&said(&out.stderr), &said(&out.stdout))))
        }).collect();
        println!("стратегий {}, отвергнуто {}", names.len(), refused.len());
        assert!(refused.is_empty(), "{}", refused.join("\n"));
    }
}

//! Пути и настройки приложения: data\settings.json рядом с exe (формат прежней версии).

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde_json::{Map, Value};

use super::Res;

/// Папка данных: PIPO_DATA_DIR или data рядом с exe.
pub fn data_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        if let Some(d) = std::env::var_os("PIPO_DATA_DIR").filter(|d| !d.is_empty()) {
            return PathBuf::from(d);
        }
        // папка data рядом с exe — если она уже есть (старые версии, переносная установка).
        // Иначе постоянное место в профиле: exe можно скачать заново или переложить в другую
        // папку, и правила сплита не потеряются (а «первый запуск» не импортирует наши же
        // сгенерированные списки как тысячи правил)
        let beside = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("data")));
        if let Some(b) = beside.as_ref().filter(|b| b.join("settings.json").exists() || b.join("split.json").exists()) {
            return b.clone();
        }
        match std::env::var_os("LOCALAPPDATA").filter(|d| !d.is_empty()) {
            Some(l) => PathBuf::from(l).join("PipoAlexey"),
            None => beside.unwrap_or_else(|| PathBuf::from("data")),
        }
    })
    .clone()
}

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    /// основная сборка Flowseal (zapret-discord-youtube 2.x): списки, игровой фильтр, сплит
    pub zapret_dir: String,
    /// набор стратегий kinlay0 со своими winws2.exe и lua
    pub zapret2_dir: String,
    /// None — искать TgWsProxy.exe рядом с запретом
    pub tg_exe: Option<String>,
    pub ui_theme: String,
    pub ui_scale: String,
    pub ui_tour_done: bool,
    pub ui_nav_collapsed: bool,
    /// выключать запрет, когда включается VPN, и включать обратно
    pub vpn_switch: bool,
    /// уведомления Windows, когда окна не видно
    pub notify: bool,
    /// о каких новых версиях уже сказали
    pub told: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            zapret_dir: r"C:\Zapret".into(),
            zapret2_dir: r"C:\Zapret2".into(),
            tg_exe: None,
            ui_theme: "system".into(),
            ui_scale: "1".into(),
            ui_tour_done: false,
            ui_nav_collapsed: false,
            vpn_switch: false,
            notify: true,
            told: Vec::new(),
        }
    }
}

pub const THEMES: [&str; 3] = ["system", "dark", "light"];
pub const SCALES: [&str; 5] = ["0.9", "1", "1.1", "1.25", "1.4"];

impl Settings {
    fn from_json(raw: &Map<String, Value>) -> Self {
        let mut s = Settings::default();
        let str_of = |k: &str| raw.get(k).and_then(Value::as_str).map(str::to_owned);
        if let Some(v) = str_of("zapret_dir") {
            s.zapret_dir = v;
        }
        if let Some(v) = str_of("zapret2_dir") {
            s.zapret2_dir = v;
        }
        s.tg_exe = str_of("tg_exe").filter(|v| !v.is_empty());
        if let Some(v) = str_of("ui_theme").filter(|v| THEMES.contains(&v.as_str())) {
            s.ui_theme = v;
        }
        if let Some(v) = str_of("ui_scale").filter(|v| SCALES.contains(&v.as_str())) {
            s.ui_scale = v;
        }
        let switches = [
            ("ui_tour_done", &mut s.ui_tour_done),
            ("ui_nav_collapsed", &mut s.ui_nav_collapsed),
            ("vpn_switch", &mut s.vpn_switch),
            ("notify", &mut s.notify),
        ];
        for (key, field) in switches {
            *field = raw.get(key).and_then(Value::as_bool).unwrap_or(*field);
        }
        let told = raw.get("told").and_then(Value::as_array).into_iter().flatten();
        s.told = told.filter_map(Value::as_str).map(str::to_owned).collect();
        s
    }

    fn to_json(&self) -> Value {
        serde_json::json!({
            "zapret_dir": self.zapret_dir,
            "zapret2_dir": self.zapret2_dir,
            "tg_exe": self.tg_exe,
            "ui_theme": self.ui_theme,
            "ui_scale": self.ui_scale,
            "ui_tour_done": self.ui_tour_done,
            "ui_nav_collapsed": self.ui_nav_collapsed,
            "vpn_switch": self.vpn_switch,
            "notify": self.notify,
            "told": self.told,
        })
    }

    pub fn scale(&self) -> f32 {
        self.ui_scale.parse().unwrap_or(1.0)
    }
}

fn settings_file() -> PathBuf {
    data_dir().join("settings.json")
}

fn read_raw() -> Option<Map<String, Value>> {
    let text = std::fs::read_to_string(settings_file()).ok()?;
    match serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')).ok()? {
        Value::Object(m) => Some(m),
        _ => None,
    }
}

static LOCK: Mutex<()> = Mutex::new(());

pub fn load() -> Settings {
    let mut s = read_raw().map(|m| Settings::from_json(&m)).unwrap_or_default();
    if let Some(d) = std::env::var_os("PIPO_ZAPRET_DIR").filter(|d| !d.is_empty()) {
        s.zapret_dir = d.to_string_lossy().into_owned();
    }
    s
}

/// Изменить и сохранить. Ключи старой схемы (engine, strategies) при этом пропадают.
pub fn update(f: impl FnOnce(&mut Settings)) -> Res<Settings> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut s = read_raw().map(|m| Settings::from_json(&m)).unwrap_or_default();
    f(&mut s);
    let text = serde_json::to_string_pretty(&s.to_json())?;
    write_text_atomic(&settings_file(), &text)?;
    Ok(s)
}

/// Движок старой схемы «работает один из двух» (flowseal | zapret2), если он ещё записан.
pub fn legacy_engine() -> Option<String> {
    read_raw()?.get("engine").and_then(Value::as_str).map(str::to_owned)
}

pub fn zapret_dir() -> PathBuf {
    PathBuf::from(load().zapret_dir)
}

pub fn kinlay0_dir() -> PathBuf {
    PathBuf::from(load().zapret2_dir)
}

/// UTF-8 без BOM, LF. Через временный файл и подмену — без полуфайлов.
pub fn write_text_atomic(path: &Path, text: &str) -> Res<()> {
    write_bytes_atomic(path, text.as_bytes())
}

pub fn write_bytes_atomic(path: &Path, data: &[u8]) -> Res<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = path.with_file_name(format!("{name}.{}-{n}.pipo-tmp", std::process::id()));
    let res = std::fs::write(&tmp, data).and_then(|_| std::fs::rename(&tmp, path));
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res.map_err(|e| super::Error(format!("не удалось записать {}: {e}", path.display())))
}

/// Прочитать текст как Python read_text(errors="replace"): битые байты — U+FFFD, BOM убран.
pub fn read_text(path: &Path) -> std::io::Result<String> {
    let b = std::fs::read(path)?;
    let s = String::from_utf8_lossy(&b).into_owned();
    Ok(match s.strip_prefix('\u{feff}') {
        Some(rest) => rest.to_owned(),
        None => s,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bad_values_fall_back_to_defaults() {
        let m = serde_json::json!({"zapret_dir": "D:\\Z", "ui_scale": "7", "tg_exe": 5, "engine": "zapret2"});
        let s = Settings::from_json(m.as_object().unwrap());
        assert_eq!(s.zapret_dir, "D:\\Z");
        assert_eq!(s.ui_scale, "1");
        assert_eq!(s.tg_exe, None);
        assert!(s.notify && !s.vpn_switch);
    }

    /// update() пишет файл целиком: забытое в to_json поле пропало бы при первом же сохранении.
    #[test]
    fn everything_survives_saving() {
        let s = Settings {
            zapret_dir: "D:\\Z".into(),
            zapret2_dir: "D:\\Z2".into(),
            tg_exe: Some("D:\\tg.exe".into()),
            ui_theme: "light".into(),
            ui_scale: "1.25".into(),
            ui_tour_done: true,
            ui_nav_collapsed: true,
            vpn_switch: true,
            notify: false,
            told: vec!["Flowseal 2.1.0".into()],
        };
        assert_eq!(Settings::from_json(s.to_json().as_object().unwrap()), s);
    }
}

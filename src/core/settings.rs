//! Пути и настройки приложения: data\settings.json (формат прежней версии).
//!
//! У кого программа стоит с нуля в своей папке, у того всё в ней: PipoAlexey.exe, flowseal, kinlay0 и data. Пути внутри
//! неё запоминаются от неё же, поэтому папку можно перенести целиком.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde_json::{Map, Value};

use super::places::Places;
use super::{winutil, Res};

/// Где программа держит своё.
#[derive(Debug, Clone, PartialEq)]
struct Place {
    data: PathBuf,
    /// папка с exe
    home: PathBuf,
    /// всё рядом с exe
    portable: bool,
}

const FLOWSEAL: (&str, &str) = ("flowseal", r"C:\Zapret");
const KINLAY0: (&str, &str) = ("kinlay0", r"C:\Zapret2");

impl Place {
    /// Кто уже работал с программой, у того всё остаётся где было: сменись папка данных, пропали бы правила сплита, а
    /// «первый запуск» принял бы наши же списки за тысячи чужих правил. С нуля — рядом с exe, если папка у него своя.
    fn find(home: PathBuf, profile: Option<PathBuf>, own: impl Fn(&Path) -> bool) -> Place {
        let used = |d: &Path| d.join("settings.json").exists() || d.join("split.json").exists();
        let beside = home.join("data");
        let kept = profile.map(|p| p.join("PipoAlexey"));
        let portable = match &kept {
            _ if used(&beside) => true,
            Some(k) => !used(k) && own(&home),
            None => true,
        };
        Place { data: kept.filter(|_| !portable).unwrap_or(beside), home, portable }
    }

    fn now() -> &'static Place {
        static PLACE: OnceLock<Place> = OnceLock::new();
        PLACE.get_or_init(|| {
            let home = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_default();
            let var = |k: &str| std::env::var_os(k).filter(|d| !d.is_empty()).map(PathBuf::from);
            match var("PIPO_DATA_DIR") {
                Some(data) => Place { data, home, portable: false },
                None => Place::find(home, var("LOCALAPPDATA"), own_folder),
            }
        })
    }

    /// Куда ставить набор, пока человек не выбрал сам: рядом с exe. Но если он уже стоит на обычном месте — он там.
    fn pack(&self, (name, usual): (&str, &str)) -> String {
        let here = |d: &Path| d.join("service.bat").is_file();
        let own = self.home.join(name);
        if self.portable && (here(&own) || !here(Path::new(usual))) { own.display().to_string() } else { usual.into() }
    }

    fn full(&self, path: String) -> String {
        if Path::new(&path).is_absolute() { path } else { self.home.join(path).display().to_string() }
    }

    fn short(&self, path: &str) -> String {
        let inside = Path::new(path).strip_prefix(&self.home).ok().filter(|r| self.portable && !r.as_os_str().is_empty());
        inside.map_or_else(|| path.to_owned(), |r| r.display().to_string())
    }
}

/// Своя ли у программы папка: можно ли завести в ней ещё несколько. «Загрузки», рабочий стол и корень диска — общие, во
/// временной и на флешке всё пропадёт, а из OneDrive файлы уезжают в облако, и служба их не прочтёт.
fn own_folder(dir: &Path) -> bool {
    let var = |k: &str| std::env::var_os(k).filter(|d| !d.is_empty()).map(PathBuf::from);
    let shared: Vec<PathBuf> = winutil::user_folders().into_iter().chain(var("USERPROFILE")).collect();
    let passing: Vec<PathBuf> = ["TEMP", "TMP", "SystemRoot", "OneDrive", "OneDriveConsumer", "OneDriveCommercial"].into_iter().filter_map(var).collect();
    own_folder_among(dir, &shared, &passing) && winutil::on_fixed_drive(dir)
}

fn own_folder_among(dir: &Path, shared: &[PathBuf], passing: &[PathBuf]) -> bool {
    // у другого пользователя, под чьим именем просят права администратора, «Загрузки» — свои: узнаём и по имени
    const NAMES: [&str; 6] = ["downloads", "desktop", "documents", "загрузки", "рабочий стол", "документы"];
    let low = |p: &Path| PathBuf::from(p.to_string_lossy().trim_end_matches('\\').to_lowercase());
    let me = low(dir);
    let Some(name) = me.file_name().filter(|_| me.parent().is_some()) else { return false };
    !NAMES.contains(&name.to_string_lossy().as_ref()) && !shared.iter().any(|s| low(s) == me) && !passing.iter().any(|p| me.starts_with(low(p)))
}

/// Папка данных.
pub fn data_dir() -> PathBuf {
    Place::now().data.clone()
}

/// Папка программы, если всё лежит в ней и её можно перенести целиком.
pub fn portable_home() -> Option<PathBuf> {
    let p = Place::now();
    p.portable.then(|| p.home.clone())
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
    /// своя стратегия для каждой сети и сами сети
    pub by_network: bool,
    pub places: Places,
    /// стратегия, которая стоит в службе, и та, что стояла до неё
    pub strategy: Option<String>,
    pub strategy_before: Option<String>,
    /// сайты, которые «Пульт» проверяет вместе с YouTube и Discord
    pub sites: Vec<String>,
    /// о каких новых версиях уже сказали
    pub told: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            zapret_dir: FLOWSEAL.1.into(),
            zapret2_dir: KINLAY0.1.into(),
            tg_exe: None,
            ui_theme: "system".into(),
            ui_scale: "1".into(),
            ui_tour_done: false,
            ui_nav_collapsed: false,
            vpn_switch: false,
            notify: true,
            by_network: false,
            places: Places::default(),
            strategy: None,
            strategy_before: None,
            sites: vec!["store.steampowered.com".into()],
            told: Vec::new(),
        }
    }
}

pub const THEMES: [&str; 3] = ["system", "dark", "light"];
pub const SCALES: [&str; 5] = ["0.9", "1", "1.1", "1.25", "1.4"];

impl Settings {
    fn from_json(raw: &Map<String, Value>, at: &Place) -> Self {
        let mut s = Settings::default();
        let str_of = |k: &str| raw.get(k).and_then(Value::as_str).map(str::to_owned);
        let path_of = |k: &str| str_of(k).filter(|v| !v.is_empty()).map(|v| at.full(v));
        s.zapret_dir = path_of("zapret_dir").unwrap_or_else(|| at.pack(FLOWSEAL));
        s.zapret2_dir = path_of("zapret2_dir").unwrap_or_else(|| at.pack(KINLAY0));
        s.tg_exe = path_of("tg_exe");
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
            ("by_network", &mut s.by_network),
        ];
        for (key, field) in switches {
            *field = raw.get(key).and_then(Value::as_bool).unwrap_or(*field);
        }
        s.places = raw.get("places").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
        (s.strategy, s.strategy_before) = (str_of("strategy"), str_of("strategy_before"));
        let list = |k: &str| raw.get(k).and_then(Value::as_array).map(|v| v.iter().filter_map(Value::as_str).map(str::to_owned).collect());
        s.sites = list("sites").unwrap_or(s.sites);
        s.told = list("told").unwrap_or_default();
        s
    }

    fn to_json(&self, at: &Place) -> Value {
        serde_json::json!({
            "zapret_dir": at.short(&self.zapret_dir),
            "zapret2_dir": at.short(&self.zapret2_dir),
            "tg_exe": self.tg_exe.as_deref().map(|p| at.short(p)),
            "ui_theme": self.ui_theme,
            "ui_scale": self.ui_scale,
            "ui_tour_done": self.ui_tour_done,
            "ui_nav_collapsed": self.ui_nav_collapsed,
            "vpn_switch": self.vpn_switch,
            "notify": self.notify,
            "by_network": self.by_network,
            "places": self.places,
            "strategy": self.strategy,
            "strategy_before": self.strategy_before,
            "sites": self.sites,
            "told": self.told,
        })
    }

    pub fn scale(&self) -> f32 {
        self.ui_scale.parse().unwrap_or(1.0)
    }

    /// В службе стоит стратегия now. true — это новость: прежнюю запомнили, чтобы к ней можно было вернуться.
    pub fn saw_strategy(&mut self, now: &str) -> bool {
        if self.strategy.as_deref() == Some(now) {
            return false;
        }
        if let Some(old) = self.strategy.replace(now.to_owned()) {
            self.strategy_before = Some(old);
        }
        true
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
    let mut s = Settings::from_json(&read_raw().unwrap_or_default(), Place::now());
    if let Some(d) = std::env::var_os("PIPO_ZAPRET_DIR").filter(|d| !d.is_empty()) {
        s.zapret_dir = d.to_string_lossy().into_owned();
    }
    s
}

/// Изменить и сохранить. Ключи старой схемы (engine, strategies) при этом пропадают.
pub fn update(f: impl FnOnce(&mut Settings)) -> Res<Settings> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut s = Settings::from_json(&read_raw().unwrap_or_default(), Place::now());
    f(&mut s);
    let text = serde_json::to_string_pretty(&s.to_json(Place::now()))?;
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
    use crate::core::zapret::testkit::{temp_dir, write};

    /// Прежняя установка: данные в профиле, наборы где угодно.
    fn usual() -> Place {
        Place { data: r"C:\Users\я\AppData\Local\PipoAlexey".into(), home: r"C:\Users\я\Downloads".into(), portable: false }
    }

    #[test]
    fn previous_strategy_is_remembered() {
        let mut s = Settings::default();
        let was = |s: &Settings| s.strategy_before.clone();
        assert!(s.saw_strategy("general"));
        assert_eq!(was(&s), None, "что стояло раньше, неизвестно");
        assert!(!s.saw_strategy("general"));
        assert!(s.saw_strategy("ALT11"));
        assert!(!s.saw_strategy("ALT11"));
        assert_eq!(was(&s).as_deref(), Some("general"));
        assert!(s.saw_strategy("general"));
        assert_eq!(was(&s).as_deref(), Some("ALT11"), "вернулись — и можно вернуться обратно");
    }

    #[test]
    fn everything_in_one_folder_from_scratch() {
        let tmp = temp_dir("place");
        let (home, profile) = (tmp.join("Пипо Алексей"), tmp.join("Local"));
        let find = |own: bool| Place::find(home.clone(), Some(profile.clone()), |_| own);
        // с нуля: в своей папке — рядом с exe, из «Загрузок» — как раньше
        assert_eq!(find(true), Place { data: home.join("data"), home: home.clone(), portable: true });
        assert_eq!(find(false), Place { data: profile.join("PipoAlexey"), home: home.clone(), portable: false });
        // уже работали — остаёмся, где были, в какой бы папке ни лежал exe
        write(&profile.join("PipoAlexey").join("split.json"), "{}");
        assert_eq!(find(true).data, profile.join("PipoAlexey"));
        write(&home.join("data").join("settings.json"), "{}");
        assert!(find(false).portable);
        assert_eq!(find(false).data, home.join("data"));
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn packs_go_beside_the_program_unless_they_are_already_somewhere() {
        let tmp = temp_dir("packs");
        let at = Place { data: tmp.join("data"), home: tmp.clone(), portable: true };
        let usual = tmp.join("Zapret").display().to_string();
        let pack = |at: &Place| at.pack(("flowseal", &usual));
        let beside = tmp.join("flowseal").display().to_string();
        assert_eq!(pack(&at), beside);
        write(&tmp.join("Zapret").join("service.bat"), "");
        assert_eq!(pack(&at), usual, "скачан раньше — второй раз не нужен");
        write(&tmp.join("flowseal").join("service.bat"), "");
        assert_eq!(pack(&at), beside, "поставлен рядом — чужой уже не отвлечёт");
        assert_eq!(pack(&Place { portable: false, ..at }), usual);
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn whole_folder_can_be_moved() {
        let at = |home: &str| Place { data: Path::new(home).join("data"), home: home.into(), portable: true };
        let s = Settings {
            zapret_dir: r"D:\Пипо\flowseal".into(),
            zapret2_dir: r"C:\Zapret2".into(),
            tg_exe: Some(r"D:\Пипо\flowseal\TgWsProxy.exe".into()),
            ..Default::default()
        };
        let json = s.to_json(&at(r"D:\Пипо"));
        assert_eq!((json["zapret_dir"].as_str(), json["zapret2_dir"].as_str()), (Some("flowseal"), Some(r"C:\Zapret2")));
        let moved = Settings::from_json(json.as_object().unwrap(), &at(r"E:\Игры\Пипо"));
        assert_eq!(moved.zapret_dir, r"E:\Игры\Пипо\flowseal");
        assert_eq!(moved.zapret2_dir, r"C:\Zapret2");
        assert_eq!(moved.tg_exe.as_deref(), Some(r"E:\Игры\Пипо\flowseal\TgWsProxy.exe"));
        // exe лежит прямо в папке запрета
        assert_eq!(at(r"C:\Zapret").short(r"C:\Zapret"), r"C:\Zapret");
        // не в своей папке ничего не сокращаем
        assert_eq!(usual().short(r"C:\Users\я\Downloads\zapret"), r"C:\Users\я\Downloads\zapret");
    }

    #[test]
    fn own_folder_is_not_a_shared_one() {
        let shared = [PathBuf::from(r"D:\Скачанное"), PathBuf::from(r"C:\Users\я")];
        let passing = [PathBuf::from(r"C:\Users\я\AppData\Local\Temp"), PathBuf::from(r"C:\Users\я\OneDrive")];
        let own = |d: &str| own_folder_among(Path::new(d), &shared, &passing);
        for d in [r"D:\Пипо", r"C:\Users\я\Downloads\PipoAlexey", r"C:\Users\я\Desktop\Пипо Алексей", r"C:\Zapret"] {
            assert!(own(d), "{d}");
        }
        for d in [
            r"D:\", r"d:\скачанное", r"C:\Users\я", r"C:\Users\Другой\Downloads", r"D:\Загрузки\", r"C:\Users\я\AppData\Local\Temp\7zO1\Пипо",
            r"C:\Users\я\OneDrive\Desktop\Пипо", "",
        ] {
            assert!(!own(d), "{d}");
        }
    }

    /// Что выберет программа из этой папки: скопировать туда тестовый exe и запустить с --ignored --nocapture live_place.
    #[test]
    #[ignore]
    fn live_place() {
        let (p, s) = (Place::now(), load());
        println!("данные {}\nвсё в одной папке: {}\nFlowseal {}\nkinlay0 {}", p.data.display(), p.portable, s.zapret_dir, s.zapret2_dir);
        println!("общие папки: {:?}", winutil::user_folders());
    }

    #[test]
    fn bad_values_fall_back_to_defaults() {
        let m = serde_json::json!({"zapret_dir": "D:\\Z", "ui_scale": "7", "tg_exe": 5, "engine": "zapret2"});
        let s = Settings::from_json(m.as_object().unwrap(), &usual());
        assert_eq!((s.zapret_dir.as_str(), s.zapret2_dir.as_str()), ("D:\\Z", r"C:\Zapret2"));
        assert_eq!(s.ui_scale, "1");
        assert_eq!(s.tg_exe, None);
        assert!(s.notify && !s.vpn_switch);
    }

    /// update() пишет файл целиком: забытое в to_json поле пропало бы при первом же сохранении.
    #[test]
    fn everything_survives_saving() {
        let mut places = Places::default();
        places.look(&super::super::places::Network { id: "1".into(), name: "Дом".into() }, "general (ALT4)");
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
            by_network: true,
            places,
            strategy: Some("general".into()),
            strategy_before: Some("general (ALT11)".into()),
            sites: vec!["example.com".into()],
            told: vec!["Flowseal 2.1.0".into()],
        };
        assert_eq!(Settings::from_json(s.to_json(&usual()).as_object().unwrap(), &usual()), s);
    }
}

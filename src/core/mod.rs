//! Ядро: всё, что раньше делал Python-сервер. Окно обращается к нему только через `api`.
//!
//! Ошибки — человеческие строки по-русски: их показывают пользователю как есть.

pub mod api;
pub mod autopilot;
pub mod autorun;
pub mod closed;
pub mod dnscheck;
pub mod dnsset;
pub mod doctor;
pub mod evolve;
pub mod firewall;
pub mod gamecheck;
pub mod gamelink;
pub mod hosts;
pub mod jobs;
pub mod lineage;
pub mod lights;
pub mod lists;
pub mod logfile;
pub mod migrate;
pub mod net;
pub mod netwatch;
pub mod places;
pub mod presets;
pub mod programs;
pub mod qr;
pub mod scan;
pub mod selfupdate;
pub mod settings;
pub mod split;
pub mod suspend;
pub mod tgproxy;
pub mod transfer;
pub mod updater;
pub mod vpns;
pub mod winutil;
pub mod zapret;

use std::fmt;

/// Ошибка с текстом для пользователя.
#[derive(Debug, Clone, PartialEq)]
pub struct Error(pub String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

impl From<String> for Error {
    fn from(s: String) -> Self {
        Error(s)
    }
}

impl From<&str> for Error {
    fn from(s: &str) -> Self {
        Error(s.to_owned())
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error(e.to_string())
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Error(format!("JSON: {e}"))
    }
}

pub type Res<T> = Result<T, Error>;

/// `bail!("текст {x}")` — вернуть ошибку из функции.
#[macro_export]
macro_rules! bail {
    ($($t:tt)*) => { return Err($crate::core::Error(format!($($t)*))) };
}

/// Секунды с 1970 года (как time.time() в Python — так записаны старые файлы данных).
pub fn now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// Склонение: 1 подсеть, 2 подсети, 5 подсетей.
pub fn plural<'a>(n: usize, one: &'a str, few: &'a str, many: &'a str) -> &'a str {
    let (d10, d100) = (n % 10, n % 100);
    if d10 == 1 && d100 != 11 {
        one
    } else if (2..=4).contains(&d10) && !(12..=14).contains(&d100) {
        few
    } else {
        many
    }
}

/// Локальное время для имён бэкапов: 20261209-153000.
pub fn stamp() -> String {
    let t = local_time();
    format!("{:04}{:02}{:02}-{:02}{:02}{:02}", t.0, t.1, t.2, t.3, t.4, t.5)
}

/// (год, месяц, день, час, минута, секунда) по местному времени Windows.
pub fn local_time() -> (u16, u16, u16, u16, u16, u16) {
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    let mut st: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe { GetLocalTime(&mut st) };
    (st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond)
}

/// Местное время по метке now(): (день, месяц, год, час, минута).
pub fn local_from_unix(ts: f64) -> (u16, u16, u16, u16, u16) {
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    let ticks = ((ts.max(0.0) * 10_000_000.0) as u64) + 116_444_736_000_000_000;
    let ft = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let mut utc: SYSTEMTIME = unsafe { std::mem::zeroed() };
    let mut loc: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe {
        FileTimeToSystemTime(&ft, &mut utc);
        SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut loc);
    }
    (loc.wDay, loc.wMonth, loc.wYear, loc.wHour, loc.wMinute)
}

/// Случайные числа без зависимостей: xorshift, засеянный из системного генератора.
pub struct Rng(u64);

impl Rng {
    pub fn new() -> Self {
        let mut b = [0u8; 8];
        let _ = getrandom::fill(&mut b);
        Rng(u64::from_le_bytes(b) | 1)
    }

    pub fn seeded(seed: u64) -> Self {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    /// [0, 1)
    pub fn float(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// [0, n)
    pub fn below(&mut self, n: usize) -> usize {
        if n == 0 { 0 } else { (self.next_u64() % n as u64) as usize }
    }

    pub fn choice<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

impl Default for Rng {
    fn default() -> Self {
        Self::new()
    }
}

/// Эмодзи (и склеивающие их знаки): в интерфейсе их не показываем вовсе.
/// Региональные буквы флагов сюда не входят — их `plain_text` превращает в код страны.
pub fn is_emoji(ch: char) -> bool {
    matches!(ch as u32,
        0x1F000..=0x1F1E5 | 0x1F200..=0x1FAFF // пиктограммы, смайлы, транспорт, символы
        | 0x2600..=0x27BF                      // погода, знаки, дингбаты
        | 0x2B00..=0x2BFF                      // звёзды, круги
        | 0xFE00..=0xFE0F | 0x200D | 0x20E3    // селекторы вида, склейка, «кнопка»
        | 0xE0000..=0xE007F)                   // теги флагов регионов
}

/// Текст из чужих данных без эмодзи: флаг 🇬🇪 → «GE», прочие эмодзи убираются, лишние пробелы схлопываются.
pub fn plain_text(s: &str) -> String {
    let mapped: String = s
        .chars()
        .filter(|c| !is_emoji(*c))
        .map(|c| match c as u32 {
            r @ 0x1F1E6..=0x1F1FF => char::from(b'A' + (r - 0x1F1E6) as u8),
            _ => c,
        })
        .collect();
    mapped.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod text_tests {
    use super::*;

    #[test]
    fn plain_text_drops_emoji_and_spells_flags() {
        assert_eq!(plain_text("Fastly \u{1F1EC}\u{1F1EA}"), "Fastly GE");
        assert_eq!(plain_text("Self check \u{1F9E0}"), "Self check");
        assert_eq!(plain_text("\u{2705} Готово \u{1F44D}\u{1F3FB}"), "Готово");
        assert_eq!(plain_text("A → B"), "A → B"); // стрелки — не эмодзи
    }
}

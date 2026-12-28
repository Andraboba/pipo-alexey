//! Журнал pipo.log в папке данных: что делала программа и что пошло не так. Нужен, когда помощи просит кто-то
//! другой: экран он не покажет, а файл пришлёт.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use super::jobs::Level;
use super::settings;

/// Дальше начинаем новый файл, прежний остаётся рядом один раз.
const LIMIT: u64 = 512 * 1024;

pub fn path() -> PathBuf {
    settings::data_dir().join("pipo.log")
}

/// Дописать строку. Журнал — не главное: не вышло записать — молчим.
pub fn add(level: Level, text: &str) {
    if cfg!(test) {
        return; // тесты гоняют задачи и писали бы в журнал пользователя
    }
    let _ = add_to(&path(), LIMIT, level, text);
}

pub fn info(text: &str) {
    add(Level::Info, text);
}

fn add_to(path: &Path, limit: u64, level: Level, text: &str) -> std::io::Result<()> {
    static LOCK: Mutex<()> = Mutex::new(());
    let _one_at_a_time = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if std::fs::metadata(path).is_ok_and(|m| m.len() > limit) {
        std::fs::rename(path, path.with_extension("old.log"))?;
    }
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    let (y, mo, d, h, mi, s) = super::local_time();
    let mark = match level {
        Level::Error => "ошибка: ",
        Level::Warn => "внимание: ",
        Level::Info | Level::Ok | Level::Debug => "",
    };
    // вывод winws бывает в несколько строк: сдвигаем, чтобы запись читалась как одна
    let text = text.trim_end().replace('\n', "\n                     ");
    writeln!(f, "{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}  {mark}{text}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::zapret::testkit::temp_dir;

    #[test]
    fn lines_are_added_and_old_file_is_kept_once() {
        let dir = temp_dir("log");
        let log = dir.join("data").join("pipo.log");
        add_to(&log, 100, Level::Info, "Запрет запущен").unwrap();
        add_to(&log, 100, Level::Error, "winws завершился:\nнет драйвера\n").unwrap();
        let text = std::fs::read_to_string(&log).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3, "{text}");
        assert!(lines[0].ends_with("  Запрет запущен"), "{text}");
        assert!(lines[1].ends_with("  ошибка: winws завершился:"), "{text}");
        assert_eq!(lines[2].trim_start(), "нет драйвера");
        // файл перерос предел — следующая запись начинает новый
        add_to(&log, 100, Level::Warn, "дальше").unwrap();
        assert!(std::fs::read_to_string(&log).unwrap().trim_end().ends_with("внимание: дальше"));
        assert_eq!(std::fs::read_to_string(log.with_extension("old.log")).unwrap(), text);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

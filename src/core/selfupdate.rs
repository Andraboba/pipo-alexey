//! Обновление самой программы: скачать новый exe с GitHub, подменить свой и запуститься заново.
//!
//! Работающий exe Windows не даёт перезаписать, но даёт переименовать. Поэтому прежний отходит в сторону, на его место
//! встаёт новый, а прежний убирает уже новая версия, когда дождётся, пока эта закроется.

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::jobs::{Job, Level};
use super::updater::{Release, UpdateResult};
use super::{autorun, net, settings, winutil, Error, Res};
use crate::bail;

pub const REPO: &str = "Andraboba/pipo-alexey";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Новая версия ждёт, пока закроется процесс с этим номером.
const AFTER: &str = "--after";

/// Скачать exe из выпуска и поставить на место своего. Дальше — relaunch.
pub fn install(job: &Job, rel: &Release) -> Res<UpdateResult> {
    let me = std::env::current_exe()?;
    let Some(asset) = rel.assets.iter().find(|a| a.name.to_lowercase().ends_with(".exe")) else { bail!("в выпуске {} нет exe", rel.version) };
    // программу с правами администратора непроверенным файлом не подменяем
    let Some(sha256) = asset.sha256.as_deref() else { bail!("GitHub не прислал контрольную сумму — скачайте {} сами: {}", rel.version, rel.page.as_deref().unwrap_or(REPO)) };
    job.say(format!("Скачиваю {} {}", asset.name, rel.version));
    let new = net::download(&asset.url, &settings::data_dir().join("downloads").join(&asset.name), Some(sha256), Some(job))?;
    let res = check(&new, &rel.version).and_then(|()| swap(&me, &new));
    let _ = std::fs::remove_file(&new);
    res?;
    job.say_level(format!("Готово: {VERSION} → {}", rel.version), Level::Ok);
    Ok(UpdateResult { from: Some(VERSION.into()), to: rel.version.clone(), backup: None })
}

/// То ли скачали: версия внутри файла та же, что у выпуска.
fn check(new: &Path, version: &str) -> Res<()> {
    let inside = winutil::file_version(new);
    if super::updater::is_newer(Some(version), inside.as_deref()) || super::updater::is_newer(inside.as_deref(), Some(version)) {
        bail!("внутри скачанного файла другая версия: {}", inside.as_deref().unwrap_or("не указана"));
    }
    Ok(())
}

/// Поставить new на место me. Не вышло — всё как было.
fn swap(me: &Path, new: &Path) -> Res<()> {
    let fail = |what: &str, e: std::io::Error| Error(format!("не удалось {what} {}: {e}", me.display()));
    // сначала рядом: переименовать с другого диска нельзя
    let fresh = me.with_extension("pipo-new");
    std::fs::copy(new, &fresh).map_err(|e| fail("записать новую версию рядом с", e))?;
    let old = (0..100).map(|n| aside(me, n)).find(|p| !p.exists() || std::fs::remove_file(p).is_ok());
    let moved = old.ok_or_else(|| Error("рядом с программой слишком много её старых копий, удалите их".into())).and_then(|old| {
        std::fs::rename(me, &old).map_err(|e| fail("отодвинуть", e))?;
        std::fs::rename(&fresh, me).map_err(|e| {
            let _ = std::fs::rename(&old, me);
            fail("заменить", e)
        })
    });
    if moved.is_err() {
        let _ = std::fs::remove_file(&fresh);
    }
    moved
}

/// Куда отходит прежний exe: «PipoAlexey.old-0.exe». Под тем же началом их прячет и build_exe.bat.
fn aside(me: &Path, n: usize) -> PathBuf {
    me.with_file_name(format!("{}.old-{n}.exe", stem(me)))
}

fn stem(me: &Path) -> String {
    me.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Запустить новую версию: она подождёт, пока эта закроется. quiet — без окна.
pub fn relaunch(quiet: bool) -> Res<()> {
    let me = std::env::current_exe()?;
    let pid = std::process::id().to_string();
    let mut args = vec![AFTER, &pid];
    args.extend(quiet.then_some(autorun::TRAY));
    winutil::spawn_detached(&me, &args)
}

/// Эту версию запустила прежняя, когда обновилась.
pub fn relaunched() -> bool {
    std::env::args().any(|a| a == AFTER)
}

/// Начало новой версии: дождаться, пока закроется прежняя.
pub fn wait_for_previous() {
    let args: Vec<String> = std::env::args().collect();
    let pid = args.iter().position(|a| a == AFTER).and_then(|i| args.get(i + 1)?.parse().ok());
    if let Some(pid) = pid {
        winutil::wait_process(pid, Duration::from_secs(60)); // столько прежней хватит, чтобы остановить задачу
    }
}

/// Убрать прежние копии рядом с программой. Какая ещё работает, та не удалится — до следующего раза.
pub fn clean_up() {
    let Ok(me) = std::env::current_exe() else { return };
    for old in leftovers(&me) {
        let _ = std::fs::remove_file(old);
    }
}

fn leftovers(me: &Path) -> Vec<PathBuf> {
    let start = format!("{}.old-", stem(me)).to_lowercase();
    let files = me.parent().and_then(|d| std::fs::read_dir(d).ok()).into_iter().flatten().flatten().map(|e| e.path());
    files
        .filter(|p| p.file_name().is_some_and(|n| {
            let n = n.to_string_lossy().to_lowercase();
            n.strip_prefix(&start).and_then(|n| n.strip_suffix(".exe")).is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))
        }))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::zapret::testkit::{temp_dir, write};

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    #[test]
    fn new_exe_takes_the_place_of_the_old_one() {
        let dir = temp_dir("selfupdate");
        let (me, new) = (dir.join("PipoAlexey.exe"), dir.join("dl").join("new.exe"));
        write(&me, "старая");
        write(&new, "новая");
        swap(&me, &new).unwrap();
        assert_eq!(std::fs::read_to_string(&me).unwrap(), "новая");
        assert_eq!(std::fs::read_to_string(aside(&me, 0)).unwrap(), "старая");
        // прежняя копия ещё работает и не удаляется — берём следующее имя
        use std::os::windows::fs::OpenOptionsExt;
        let busy = std::fs::OpenOptions::new().read(true).share_mode(1).open(aside(&me, 0)).unwrap();
        write(&new, "ещё новее");
        swap(&me, &new).unwrap();
        assert_eq!(names(&dir), ["PipoAlexey.exe", "PipoAlexey.old-0.exe", "PipoAlexey.old-1.exe", "dl"]);
        drop(busy);
        // убираем свои копии и копии build_exe.bat, чужого не трогаем
        for other in ["PipoAlexey.old-14037.exe", "PipoAlexey.old.exe", "PipoAlexey.old-мой.exe", "Other.old-1.exe"] {
            write(&dir.join(other), "");
        }
        let mut old: Vec<String> = leftovers(&me).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        old.sort();
        assert_eq!(old, ["PipoAlexey.old-0.exe", "PipoAlexey.old-1.exe", "PipoAlexey.old-14037.exe"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn failed_swap_leaves_everything_as_it_was() {
        let dir = temp_dir("selfupdate");
        let (me, new) = (dir.join("PipoAlexey.exe"), dir.join("new.exe"));
        write(&me, "старая");
        assert!(swap(&me, &new).is_err()); // нечего ставить
        write(&new, "новая");
        // работающую программу переименовать можно, а занятую чужой программой — нет
        use std::os::windows::fs::OpenOptionsExt;
        let busy = std::fs::OpenOptions::new().read(true).share_mode(1).open(&me).unwrap();
        assert!(swap(&me, &new).unwrap_err().0.starts_with("не удалось отодвинуть"));
        drop(busy);
        assert_eq!(std::fs::read_to_string(&me).unwrap(), "старая");
        assert_eq!(names(&dir), ["PipoAlexey.exe", "new.exe"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn downloaded_file_must_be_that_version() {
        let me = std::env::current_exe().unwrap();
        assert!(check(&me, &format!("v{VERSION}")).is_ok(), "{:?}", winutil::file_version(&me));
        assert!(check(&me, "v99.0.0").is_err() && check(&me, "v0.0.1").is_err());
        let dir = temp_dir("selfupdate");
        write(&dir.join("x.exe"), "не exe");
        assert!(check(&dir.join("x.exe"), VERSION).unwrap_err().0.ends_with("не указана"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

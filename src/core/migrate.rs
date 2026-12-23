//! Переезд со старой схемы «работает один из двух движков» (Flowseal ⇄ zapret2) на общий список
//! стратегий. Перенесено из app/migrate.py.
//!
//! Теперь ядро одно — zapret2, а стратегии Flowseal и kinlay0 лежат в общем списке. Списки, игровой
//! фильтр и сплит у всех стратегий общие — из основной папки. Кто работал на zapret2 (kinlay0), у того
//! свежие настройки в папке kinlay0: переносим их в основную, а службу — на ту же стратегию под новым
//! именем «… [kinlay0]». Делается один раз при старте.

use std::io::Write;
use std::path::{Path, PathBuf};

use super::jobs::Level;
use super::suspend::Log;
use super::{settings, split, zapret, Error, Res};

/// что принадлежит пользователю, а не сборке
const CARRY: [&str; 2] = ["utils/game_filter.enabled", "utils/youtube_ws.enabled"];

fn user_files(src: &Path) -> Vec<String> {
    let mut rels: Vec<String> = CARRY.iter().filter(|r| src.join(r).is_file()).map(|r| r.to_string()).collect();
    let mut lists: Vec<String> = std::fs::read_dir(src.join("lists"))
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.path().is_file())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.to_lowercase().ends_with(".txt"))
                .collect()
        })
        .unwrap_or_default();
    lists.sort_by_key(|n| n.to_lowercase());
    for name in lists {
        let stem = &name[..name.len() - 4];
        // *-user.txt и ручные подсети игровых профилей (ipset-<игра>.txt); ipset-all и exclude — от сборки/сплита
        let profile = stem.strip_prefix("ipset-").is_some_and(|s| !s.starts_with("all") && !s.starts_with("exclude"));
        if stem.ends_with("-user") || profile {
            rels.push(format!("lists/{name}"));
        }
    }
    rels
}

fn zip_files(dest: &Path, root: &Path, rels: &[String]) -> Res<()> {
    let zerr = |e: zip::result::ZipError| Error(format!("бэкап {}: {e}", dest.display()));
    if let Some(d) = dest.parent() {
        std::fs::create_dir_all(d)?;
    }
    let mut z = zip::ZipWriter::new(std::fs::File::create(dest)?);
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for r in rels {
        z.start_file(r.as_str(), opts).map_err(zerr)?;
        z.write_all(&std::fs::read(root.join(r))?)?;
    }
    z.finish().map_err(zerr)?;
    Ok(())
}

/// Копируем настройки пользователя из src в dst; то, что в dst заменяется, — в бэкап (data\backups).
fn carry_user_files(src: &Path, dst: &Path, log: Log, data: &Path) -> Res<Vec<String>> {
    let rels = user_files(src);
    let replaced: Vec<String> = rels.iter().filter(|r| dst.join(r).is_file()).cloned().collect();
    if !replaced.is_empty() {
        let backup = data.join("backups").join(format!("before-merge-{}.zip", super::stamp()));
        zip_files(&backup, dst, &replaced)?;
        log(&format!("Прежние файлы основной папки сохранены в {}", backup.display()), Level::Info);
    }
    for r in &rels {
        let to = dst.join(r);
        if let Some(d) = to.parent() {
            std::fs::create_dir_all(d)?;
        }
        std::fs::copy(src.join(r), &to).map_err(|e| Error(format!("не удалось скопировать {r}: {e}")))?;
    }
    Ok(rels)
}

/// Что переезд делает со сплитом и службой — за одним швом (в тестах — подмена).
trait Ops {
    fn data(&self) -> PathBuf;
    fn apply_split(&self, zdir: &Path, ipset: &str) -> Res<()>;
    fn service_state(&self) -> Option<String>;
    /// имя из реестра как есть: у службы, которая ещё не переехала, оно без « [kinlay0]»
    fn registered_strategy(&self) -> Option<String>;
    fn list_strategies(&self, zdir: &Path) -> Vec<String>;
    fn stop_all(&self) -> Res<()>;
    fn install_service(&self, zdir: &Path, strategy: &str, start: bool) -> Res<()>;
}

struct Real;

impl Ops for Real {
    fn data(&self) -> PathBuf {
        settings::data_dir()
    }

    fn apply_split(&self, zdir: &Path, ipset: &str) -> Res<()> {
        split::apply(zdir, None, Some(ipset), false).map(|_| ())
    }

    fn service_state(&self) -> Option<String> {
        zapret::service_state(zapret::SERVICE)
    }

    fn registered_strategy(&self) -> Option<String> {
        zapret::registered_strategy()
    }

    fn list_strategies(&self, zdir: &Path) -> Vec<String> {
        zapret::list_strategies(zdir)
    }

    fn stop_all(&self) -> Res<()> {
        zapret::stop_all(false)
    }

    fn install_service(&self, zdir: &Path, strategy: &str, start: bool) -> Res<()> {
        zapret::install_service(zdir, strategy, start, None)
    }
}

/// true — переезд был. Ошибки шагов пишутся в log.
pub fn run(log: Log) -> bool {
    let Some(engine) = settings::legacy_engine() else { return false };
    let (zdir, kdir) = (settings::zapret_dir(), settings::kinlay0_dir());
    // перезапись без старых ключей engine/strategies — второй раз не повторится
    if let Err(e) = settings::update(|_| {}) {
        log(&format!("Не удалось переписать настройки: {e}"), Level::Warn);
    }
    let separate = zapret::kinlay0_dir(&zdir).is_some();
    move_to_common(&Real, log, &engine, &zdir, &kdir, separate);
    true
}

fn move_to_common(ops: &dyn Ops, log: Log, engine: &str, zdir: &Path, kdir: &Path, separate: bool) {
    if engine != "zapret2" || !separate || !kdir.is_dir() {
        return;
    }
    log("Запрет теперь на одном ядре zapret2: переношу ваши настройки из папки kinlay0 в основную", Level::Info);
    let carried = (|| -> Res<()> {
        let ipset = zapret::ipset_mode(kdir);
        let carried = carry_user_files(kdir, zdir, log, &ops.data())?;
        if !carried.is_empty() {
            log(&format!("Перенесено: {}", carried.join(", ")), Level::Info);
        }
        ops.apply_split(zdir, &ipset)
    })();
    if let Err(e) = carried {
        log(&format!("Не удалось перенести настройки: {e}"), Level::Warn);
    }

    let strategy = if ops.service_state().is_some() { ops.registered_strategy() } else { None };
    let Some(strategy) = strategy.filter(|s| !s.is_empty() && !s.ends_with(zapret::KINLAY_TAG)) else { return };
    let new = strategy.clone() + zapret::KINLAY_TAG;
    if !ops.list_strategies(zdir).contains(&new) {
        return;
    }
    let running = ops.service_state().as_deref() == Some("running");
    let res = (|| -> Res<()> {
        if running {
            ops.stop_all()?;
        }
        ops.install_service(zdir, &new, running)
    })();
    match res {
        Ok(()) => log(&format!("Служба перенастроена: «{strategy}» → «{new}»"), Level::Info),
        Err(e) => log(
            &format!("Не удалось перенастроить службу на «{new}»: {e}. Выберите стратегию на «Пульте»"),
            Level::Error,
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use crate::core::zapret::testkit::{make_zapret, temp_dir, write, BAT};

    struct Fake {
        data: PathBuf,
        kdir: PathBuf,
        state: Option<String>,
        strategy: Option<String>,
        installs: RefCell<Vec<(PathBuf, String, bool)>>,
    }

    impl Ops for Fake {
        fn data(&self) -> PathBuf {
            self.data.clone()
        }

        fn apply_split(&self, zdir: &Path, ipset: &str) -> Res<()> {
            split::apply_at(&self.data, zdir, None, Some(ipset), false).map(|_| ())
        }

        fn service_state(&self) -> Option<String> {
            self.state.clone()
        }

        fn registered_strategy(&self) -> Option<String> {
            self.strategy.clone()
        }

        fn list_strategies(&self, zdir: &Path) -> Vec<String> {
            let mut names = vec!["general".to_owned()];
            if zdir.exists() && self.kdir.join("general (ALT14).bat").exists() {
                names.push("general (ALT14)".to_owned() + zapret::KINLAY_TAG);
            }
            names
        }

        fn stop_all(&self) -> Res<()> {
            Ok(())
        }

        fn install_service(&self, zdir: &Path, strategy: &str, start: bool) -> Res<()> {
            self.installs.borrow_mut().push((zdir.to_path_buf(), strategy.to_owned(), start));
            Ok(())
        }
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
        let tmp = temp_dir("migrate");
        let z = make_zapret(&tmp);
        let z2 = tmp.join("Zapret2");
        std::fs::create_dir_all(z2.join("bin")).unwrap();
        std::fs::write(z2.join("bin").join("winws2.exe"), b"winws2").unwrap();
        write(&z2.join("general (ALT14).bat"), BAT);
        write(&z2.join("lists").join("ipset-all.txt"), "192.0.2.0/24\n");
        Fx { tmp, z, z2 }
    }

    fn fake(f: &Fx, state: Option<&str>, strategy: Option<&str>) -> Fake {
        Fake {
            data: f.tmp.join("data"),
            kdir: f.z2.clone(),
            state: state.map(str::to_owned),
            strategy: strategy.map(str::to_owned),
            installs: RefCell::new(Vec::new()),
        }
    }

    #[test]
    fn zapret2_user_moves_to_common_list() {
        let f = fx();
        write(&f.z2.join("utils").join("game_filter.enabled"), "mode=udp\ntcp=1024-65535\nudp=40000-41000\n");
        write(&f.z2.join("lists").join("list-general-user.txt"), "from-zapret2.example\n");
        write(&f.z2.join("lists").join("ipset-mygame.txt"), "198.51.100.0/24\n");
        let ops = fake(&f, Some("running"), Some("general (ALT14)"));
        let log = RefCell::new(Vec::new());
        let say = |t: &str, l: Level| log.borrow_mut().push((l, t.to_owned()));
        move_to_common(&ops, &say, "zapret2", &f.z, &f.z2, true);
        assert_eq!(*ops.installs.borrow(), [(f.z.clone(), "general (ALT14) [kinlay0]".to_owned(), true)]);
        assert_eq!(zapret::read_game_filter(&f.z).udp, "40000-41000");
        assert!(split::read_list(&f.z.join("lists").join("list-general-user.txt")).contains(&"from-zapret2.example".to_owned()));
        assert!(f.z.join("lists").join("ipset-mygame.txt").is_file());
        // прежний game_filter основной папки — в бэкапе
        let backups: Vec<_> = std::fs::read_dir(f.tmp.join("data").join("backups"))
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("before-merge-"))
            .collect();
        assert_eq!(backups.len(), 1);
        let mut zr = zip::ZipArchive::new(std::fs::File::open(backups[0].path()).unwrap()).unwrap();
        let names: Vec<String> = (0..zr.len()).map(|i| zr.by_index(i).unwrap().name().to_owned()).collect();
        assert!(names.contains(&"utils/game_filter.enabled".to_owned()), "{names:?}");
        assert!(log.borrow().iter().any(|(_, t)| t.starts_with("Служба перенастроена")));
        // в режим IPSet kinlay0 («loaded» со своим списком) основная папка не перешла на чужой файл
        assert_eq!(zapret::ipset_mode(&f.z), "loaded");
    }

    #[test]
    fn flowseal_user_untouched() {
        let f = fx();
        let before = std::fs::read(f.z.join("utils").join("game_filter.enabled")).unwrap();
        let ops = fake(&f, Some("running"), Some("general (ALT14)"));
        let say = |_: &str, _: Level| {};
        move_to_common(&ops, &say, "flowseal", &f.z, &f.z2, true);
        move_to_common(&ops, &say, "zapret2", &f.z, &f.z2, false); // kinlay0 в той же папке
        assert!(ops.installs.borrow().is_empty());
        assert_eq!(std::fs::read(f.z.join("utils").join("game_filter.enabled")).unwrap(), before);
    }

    #[test]
    fn already_tagged_strategy_kept() {
        let f = fx();
        let ops = fake(&f, Some("stopped"), Some("general (ALT14) [kinlay0]"));
        move_to_common(&ops, &|_, _| {}, "zapret2", &f.z, &f.z2, true);
        assert!(ops.installs.borrow().is_empty());
    }

    #[test]
    fn user_files_selection() {
        let f = fx();
        for n in ["list-general-user.txt", "ipset-all.txt", "ipset-exclude-user.txt", "ipset-exclude.txt", "ipset-game.txt", "list-general.txt"] {
            write(&f.z2.join("lists").join(n), "x\n");
        }
        assert_eq!(
            user_files(&f.z2),
            ["lists/ipset-exclude-user.txt", "lists/ipset-game.txt", "lists/list-general-user.txt"]
        );
    }
}

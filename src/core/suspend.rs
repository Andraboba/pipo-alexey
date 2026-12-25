//! Временно убрать запрет с дороги и гарантированно вернуть всё как было (журнал data\restore.json).
//! Перенесено из app/suspend.py (формат журнала тот же).
//!
//!     suspended(zdir, log, Some("any"), false, |snap| { ... })  // служба и winws остановлены, IPSet «Все»
//!
//! Пользуются подбор стратегий и обновление zapret. Внутри — снимок «как было», возврат по шагам
//! (сбой одного шага не отменяет остальные) и журнал на диске: если приложение закрыли посреди
//! задачи, recover() при следующем старте доделает возврат.

use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::jobs::Level;
use super::settings::{self, write_text_atomic};
use super::{split, zapret, Res};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub zdir: String,
    /// None — служба не установлена
    pub service: Option<String>,
    /// winws был запущен через .bat: вернуть его можем только просьбой к пользователю
    pub bat_winws: bool,
    pub ipset: String,
}

/// служба была запущена или как раз запускалась — после паузы запускаем снова
const RUNNING: [&str; 3] = ["running", "start_pending", "continue_pending"];

impl Snapshot {
    pub fn service_was_running(&self) -> bool {
        self.service.as_deref().is_some_and(|s| RUNNING.contains(&s))
    }
}

/// Журнал задачи: (текст, уровень).
pub type Log<'a> = &'a dyn Fn(&str, Level);

/// Всё, что пауза делает с системой, — за одним швом (в тестах — подмена).
trait Ops {
    fn service_state(&self) -> Option<String>;
    fn winws_running(&self) -> bool;
    fn stop_all(&self, stop_driver: bool) -> Res<()>;
    fn start_service(&self) -> Res<()>;
    fn set_ipset_mode(&self, zdir: &Path, mode: &str) -> Res<()>;
    fn journal(&self) -> PathBuf;
}

struct Real;

impl Ops for Real {
    fn service_state(&self) -> Option<String> {
        zapret::service_state(zapret::SERVICE)
    }

    fn winws_running(&self) -> bool {
        zapret::winws_running()
    }

    fn stop_all(&self, stop_driver: bool) -> Res<()> {
        zapret::stop_all(stop_driver)
    }

    fn start_service(&self) -> Res<()> {
        zapret::start_service()
    }

    fn set_ipset_mode(&self, zdir: &Path, mode: &str) -> Res<()> {
        split::set_ipset_mode(zdir, mode).map(|_| ())
    }

    fn journal(&self) -> PathBuf {
        settings::data_dir().join("restore.json")
    }
}

fn take(ops: &dyn Ops, zdir: &Path) -> Snapshot {
    let service = ops.service_state();
    let running = service.as_deref().is_some_and(|s| RUNNING.contains(&s));
    let bat = !running && ops.winws_running();
    Snapshot { zdir: zdir.display().to_string(), service, bat_winws: bat, ipset: zapret::ipset_mode(zdir) }
}

/// Вернуть как было. true — всё получилось; ошибки шагов пишутся в log, а не бросаются.
fn restore(ops: &dyn Ops, snap: &Snapshot, log: Log) -> bool {
    let zdir = Path::new(&snap.zdir);
    let mut ok = true;
    // было «Все» — возвращать нечего: задачи переключают только в него. До первой установки набора списка нет, и в снимке
    // тоже «Все»: возврат подменил бы режим из выпуска
    if snap.ipset != "any" && zapret::ipset_mode(zdir) != snap.ipset {
        match ops.set_ipset_mode(zdir, &snap.ipset) {
            Ok(()) => log("Режим IPSet возвращён", Level::Info),
            Err(e) => {
                ok = false;
                log(&format!("Не удалось вернуть режим IPSet: {e}"), Level::Error);
            }
        }
    }
    if snap.service_was_running() {
        match ops.start_service() {
            Ok(()) => log("Служба запрета снова запущена", Level::Info),
            Err(e) => {
                ok = false;
                log(&format!("Не удалось вернуть службу: {e}"), Level::Error);
            }
        }
    }
    if snap.bat_winws {
        log("winws был запущен через .bat — запустите его заново", Level::Warn);
    }
    ok
}

/// Снимок и журнал на диск: с этого момента возврат гарантирован (сейчас или при следующем старте).
fn begin(ops: &dyn Ops, zdir: &Path) -> Res<Snapshot> {
    let snap = take(ops, zdir);
    write_text_atomic(&ops.journal(), &serde_json::to_string(&snap)?)?;
    Ok(snap)
}

/// Убрать запрет с дороги.
fn pause(ops: &dyn Ops, zdir: &Path, snap: &Snapshot, ipset: Option<&str>, stop_driver: bool) -> Res<()> {
    ops.stop_all(stop_driver)?;
    if let Some(mode) = ipset.filter(|m| !m.is_empty() && *m != snap.ipset) {
        ops.set_ipset_mode(zdir, mode)?;
    }
    Ok(())
}

fn suspended_with<T>(
    ops: &dyn Ops,
    zdir: &Path,
    log: Log,
    ipset: Option<&str>,
    stop_driver: bool,
    f: impl FnOnce(&Snapshot) -> Res<T>,
) -> Res<T> {
    let snap = begin(ops, zdir)?;
    let res = catch_unwind(AssertUnwindSafe(|| {
        pause(ops, zdir, &snap, ipset, stop_driver)?;
        f(&snap)
    }));
    if restore(ops, &snap, log) {
        let _ = std::fs::remove_file(ops.journal());
    }
    match res {
        Ok(r) => r,
        Err(panic) => resume_unwind(panic),
    }
}

/// Снимок → остановить службу и winws (stop_driver — и WinDivert) → IPSet в `ipset`, если задан (только «any») →
/// f(&снимок) → вернуть как было (даже если f вернул ошибку или паниковал). Возвращает результат f.
pub fn suspended<T>(
    zdir: &Path,
    log: Log,
    ipset: Option<&str>,
    stop_driver: bool,
    f: impl FnOnce(&Snapshot) -> Res<T>,
) -> Res<T> {
    suspended_with(&Real, zdir, log, ipset, stop_driver, f)
}

/// Есть незаконченный возврат от прошлого запуска.
pub fn pending() -> bool {
    Real.journal().exists()
}

/// При старте: доделать возврат. true — было что возвращать.
pub fn recover(log: Log) -> bool {
    recover_with(&Real, log)
}

fn recover_with(ops: &dyn Ops, log: Log) -> bool {
    let journal = ops.journal();
    let parsed = match std::fs::read(&journal) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return false,
        Err(e) => Err(e.to_string()),
        Ok(b) => String::from_utf8(b)
            .map_err(|e| e.to_string())
            .and_then(|t| serde_json::from_str::<Snapshot>(t.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())),
    };
    let snap = match parsed {
        Ok(s) => s,
        Err(e) => {
            log(&format!("Журнал восстановления не читается, пропускаю: {e}"), Level::Warn);
            let _ = std::fs::remove_file(&journal);
            return false;
        }
    };
    log("Прошлый запуск не успел вернуть запрет после подбора или обновления — возвращаю", Level::Info);
    // winws прерванного подбора мог остаться жить — служба рядом с ним не нужна
    if let Err(e) = ops.stop_all(false) {
        log(&format!("Не удалось остановить оставшийся winws: {e}"), Level::Warn);
    }
    restore(ops, &snap, log);
    let _ = std::fs::remove_file(&journal); // повторять бесконечно при каждом старте не будем
    true
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use super::*;
    use crate::core::zapret::testkit::{make_zapret, temp_dir};
    use crate::core::Error;

    /// Подмена службы; IPSet переключается настоящим сплитом во временной папке данных.
    struct Fake {
        data: PathBuf,
        state: Option<String>,
        winws: bool,
        starts: Cell<u32>,
        stops: Cell<u32>,
        /// номера вызовов set_ipset_mode (с 1), которые падают
        ipset_fail_on: Vec<u32>,
        ipset_calls: Cell<u32>,
        log: RefCell<Vec<(Level, String)>>,
    }

    impl Fake {
        fn new(data: &Path, state: Option<&str>) -> Self {
            Fake {
                data: data.to_path_buf(),
                state: state.map(str::to_owned),
                winws: false,
                starts: Cell::new(0),
                stops: Cell::new(0),
                ipset_fail_on: Vec::new(),
                ipset_calls: Cell::new(0),
                log: RefCell::new(Vec::new()),
            }
        }

        fn say(&self) -> impl Fn(&str, Level) + '_ {
            move |t: &str, l: Level| self.log.borrow_mut().push((l, t.to_owned()))
        }
    }

    impl Ops for Fake {
        fn service_state(&self) -> Option<String> {
            self.state.clone()
        }

        fn winws_running(&self) -> bool {
            self.winws
        }

        fn stop_all(&self, _stop_driver: bool) -> Res<()> {
            self.stops.set(self.stops.get() + 1);
            Ok(())
        }

        fn start_service(&self) -> Res<()> {
            self.starts.set(self.starts.get() + 1);
            Ok(())
        }

        fn set_ipset_mode(&self, zdir: &Path, mode: &str) -> Res<()> {
            let n = self.ipset_calls.get() + 1;
            self.ipset_calls.set(n);
            if self.ipset_fail_on.contains(&n) {
                return Err(Error("диск занят".into()));
            }
            split::set_ipset_mode_at(&self.data, zdir, mode).map(|_| ())
        }

        fn journal(&self) -> PathBuf {
            self.data.join("restore.json")
        }
    }

    struct Fx {
        tmp: PathBuf,
        z: PathBuf,
        data: PathBuf,
    }

    impl Drop for Fx {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.tmp);
        }
    }

    fn fx() -> Fx {
        let tmp = temp_dir("suspend");
        let z = make_zapret(&tmp);
        let data = tmp.join("data");
        split::apply_at(&data, &z, None, None, true).unwrap(); // IPSet в «loaded»
        Fx { tmp, z, data }
    }

    #[test]
    fn service_comes_back_even_if_ipset_restore_fails() {
        let f = fx();
        let mut ops = Fake::new(&f.data, Some("running"));
        ops.ipset_fail_on = vec![2];
        let say = ops.say();
        let r: Res<()> = suspended_with(&ops, &f.z, &say, Some("any"), false, |_| Err(Error("подбор упал".into())));
        assert_eq!(r.unwrap_err().0, "подбор упал");
        assert_eq!(ops.starts.get(), 1);
        assert!(ops.log.borrow().contains(&(Level::Error, "Не удалось вернуть режим IPSet: диск занят".into())));
        assert!(ops.journal().exists()); // возврат не удался — доделаем при следующем старте
    }

    #[test]
    fn panic_inside_still_restores() {
        let f = fx();
        let ops = Fake::new(&f.data, Some("running"));
        let say = ops.say();
        let r = catch_unwind(AssertUnwindSafe(|| {
            suspended_with::<()>(&ops, &f.z, &say, Some("any"), false, |_| panic!("сбой в подборе"))
        }));
        assert!(r.is_err()); // паника ушла дальше
        assert_eq!(ops.starts.get(), 1);
        assert_eq!(zapret::ipset_mode(&f.z), "loaded");
        assert!(!ops.journal().exists());
    }

    #[test]
    fn starting_service_is_restarted() {
        let f = fx();
        let ops = Fake::new(&f.data, Some("start_pending"));
        let say = ops.say();
        assert_eq!(suspended_with(&ops, &f.z, &say, None, false, |_| Ok(5)).unwrap(), 5);
        assert_eq!(ops.starts.get(), 1);
    }

    #[test]
    fn bat_winws_user_is_warned() {
        let f = fx();
        let mut ops = Fake::new(&f.data, None);
        ops.winws = true;
        let say = ops.say();
        suspended_with(&ops, &f.z, &say, None, false, |s| {
            assert!(s.bat_winws);
            Ok(())
        })
        .unwrap();
        assert_eq!(ops.starts.get(), 0);
        assert!(ops.log.borrow().iter().any(|(l, t)| *l == Level::Warn && t.contains(".bat")));
    }

    #[test]
    fn recover_after_app_was_closed_mid_scan() {
        let f = fx();
        let ops = Fake::new(&f.data, Some("running"));
        let say = ops.say();
        // окно закрыли посреди паузы — возврат так и не выполнился
        let snap = begin(&ops, &f.z).unwrap();
        pause(&ops, &f.z, &snap, Some("any"), false).unwrap();
        assert_eq!(zapret::ipset_mode(&f.z), "any");
        assert_eq!(ops.starts.get(), 0);

        ops.stops.set(0);
        assert!(recover_with(&ops, &say));
        assert!(ops.stops.get() > 0); // winws прерванного подбора не должен жить рядом со службой
        assert_eq!(zapret::ipset_mode(&f.z), "loaded");
        assert_eq!(ops.starts.get(), 1);
        assert!(!recover_with(&ops, &say)); // журнал убран, второй раз не возвращаем
    }

    #[test]
    fn clean_exit_leaves_no_journal() {
        let f = fx();
        let ops = Fake::new(&f.data, Some("stopped"));
        let say = ops.say();
        suspended_with(&ops, &f.z, &say, Some("any"), false, |_| {
            assert_eq!(zapret::ipset_mode(&f.z), "any");
            Ok(())
        })
        .unwrap();
        assert_eq!(zapret::ipset_mode(&f.z), "loaded");
        assert!(!recover_with(&ops, &say));
    }

    #[test]
    fn first_install_keeps_ipset_mode_of_the_release() {
        let tmp = temp_dir("suspend");
        let f = Fx { z: tmp.join("Zapret"), data: tmp.join("data"), tmp }; // папки запрета ещё нет
        let ops = Fake::new(&f.data, None);
        let say = ops.say();
        suspended_with(&ops, &f.z, &say, None, true, |_| {
            make_zapret(&f.tmp);
            split::apply_at(&f.data, &f.z, None, None, true)
        })
        .unwrap();
        assert_eq!(zapret::ipset_mode(&f.z), "loaded");
        assert!(ops.log.borrow().is_empty(), "{:?}", ops.log.borrow());
        // у 0.6.4 возврат не удавался, и журнал оставался до следующего запуска — уже новой версии
        let old = Snapshot { zdir: f.z.display().to_string(), service: None, bat_winws: false, ipset: "any".into() };
        write_text_atomic(&ops.journal(), &serde_json::to_string(&old).unwrap()).unwrap();
        assert!(recover_with(&ops, &say));
        assert_eq!(zapret::ipset_mode(&f.z), "loaded");
    }

    #[test]
    fn python_journal_is_read_and_broken_one_skipped() {
        let f = fx();
        let ops = Fake::new(&f.data, None);
        let say = ops.say();
        let py = format!(
            "{{\"zdir\": {}, \"service\": \"running\", \"bat_winws\": false, \"ipset\": \"loaded\"}}",
            serde_json::to_string(&f.z.display().to_string()).unwrap()
        );
        write_text_atomic(&ops.journal(), &py).unwrap();
        assert!(recover_with(&ops, &say));
        assert_eq!(ops.starts.get(), 1);
        write_text_atomic(&ops.journal(), "{oops").unwrap();
        assert!(!recover_with(&ops, &say));
        assert!(!ops.journal().exists());
        assert!(ops.log.borrow().iter().any(|(l, t)| *l == Level::Warn && t.starts_with("Журнал восстановления не читается")));
    }
}

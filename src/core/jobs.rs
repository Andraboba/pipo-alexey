//! Фоновые задачи (подбор, эволюция, обновления) с журналом, который показывает окно.
//!
//! Одна тяжёлая задача за раз. Задача сама проверяет `cancelled()` между шагами.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use super::{evolve, gamecheck, gamelink, logfile, scan, updater, Error, Res};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Scan,
    Evolve,
    /// обновление набора Flowseal
    Zapret,
    Kinlay0,
    Tg,
    /// новая версия самой программы
    Program,
    Ipset,
    Asn,
    /// к каким серверам подключается игра
    GameCheck,
    /// доходит ли игровой трафик до серверов
    GameLink,
    Recover,
    Migrate,
}

impl Kind {
    /// «Сейчас идёт …» — для отказа в изменениях во время задачи.
    pub fn busy_name(self) -> &'static str {
        match self {
            Kind::Scan => "подбор стратегии",
            Kind::Evolve => "эволюция стратегий",
            Kind::Zapret => "обновление zapret",
            Kind::Kinlay0 => "обновление стратегий kinlay0",
            Kind::Tg => "обновление TG WS Proxy",
            Kind::Program => "обновление Пипо Алексея",
            Kind::Ipset => "обновление IPSet",
            Kind::Asn => "обновление подсетей по ASN",
            Kind::GameCheck => "проверка подсетей игры",
            Kind::GameLink => "проверка связи",
            Kind::Recover => "возврат запрета после прошлого запуска",
            Kind::Migrate => "перенос настроек на общий список стратегий",
        }
    }

    /// Останавливает ли задача запрет, чтобы потом вернуть: что работает в это время, ни о чём не говорит.
    pub fn stops_zapret(self) -> bool {
        match self {
            Kind::Scan | Kind::Evolve | Kind::Zapret | Kind::Kinlay0 | Kind::Recover | Kind::Migrate => true,
            Kind::Tg | Kind::Program | Kind::Ipset | Kind::Asn | Kind::GameCheck | Kind::GameLink => false,
        }
    }

    /// Заголовок для уведомлений и консоли.
    pub fn title(self) -> &'static str {
        match self {
            Kind::Scan => "Подбор стратегии",
            Kind::Evolve => "Эволюция стратегий",
            Kind::Zapret => "Обновление запрета",
            Kind::Kinlay0 => "Обновление стратегий kinlay0",
            Kind::Tg => "Обновление TG WS Proxy",
            Kind::Program => "Обновление Пипо Алексея",
            Kind::Ipset => "Обновление списков",
            Kind::Asn => "Обновление подсетей игр",
            Kind::GameCheck => "Проверка подсетей",
            Kind::GameLink => "Проверка связи",
            Kind::Recover => "Возврат запрета",
            Kind::Migrate => "Перенос настроек",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Running,
    Done,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Ok,
    Warn,
    Error,
    Debug,
}

#[derive(Debug, Clone)]
pub struct Line {
    pub t: f64,
    pub level: Level,
    pub text: String,
}

#[derive(Debug, Clone)]
pub enum Output {
    Scan(scan::ScanResult),
    Evolve(evolve::Summary),
    Update(updater::UpdateResult),
    /// число подсетей/префиксов (IPSet, ASN)
    Count(usize),
    GameCheck(Arc<gamecheck::Report>),
    GameLink(Arc<gamelink::Report>),
    Nothing,
}

#[derive(Debug)]
pub struct Inner {
    pub kind: Kind,
    pub state: State,
    pub log: Vec<Line>,
    pub progress: Option<f64>,
    pub result: Option<Output>,
    pub started: f64,
}

/// Дескриптор задачи: дешёвый клон, общий для потока задачи и окна.
#[derive(Clone)]
pub struct Job(Arc<Shared>);

struct Shared {
    id: u64,
    cancel: AtomicBool,
    inner: Mutex<Inner>,
}

impl Job {
    fn new(kind: Kind) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Job(Arc::new(Shared {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            cancel: AtomicBool::new(false),
            inner: Mutex::new(Inner {
                kind,
                state: State::Running,
                log: Vec::new(),
                progress: None,
                result: None,
                started: super::now(),
            }),
        }))
    }

    /// Задача без потока — для тестов модулей, которым нужен журнал.
    pub fn detached(kind: Kind) -> Self {
        Self::new(kind)
    }

    pub fn id(&self) -> u64 {
        self.0.id
    }

    /// Снимок под замком: читать журнал и результат, пока поток задачи их дописывает.
    pub fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn kind(&self) -> Kind {
        self.lock().kind
    }

    pub fn state(&self) -> State {
        self.lock().state
    }

    pub fn say(&self, text: impl Into<String>) {
        self.say_level(text, Level::Info);
    }

    pub fn say_level(&self, text: impl Into<String>, level: Level) {
        let text = text.into();
        logfile::add(level, &text);
        self.lock().log.push(Line { t: super::now(), level, text });
        notify();
    }

    pub fn warn(&self, text: impl Into<String>) {
        self.say_level(text, Level::Warn);
    }

    pub fn ok(&self, text: impl Into<String>) {
        self.say_level(text, Level::Ok);
    }

    pub fn error(&self, text: impl Into<String>) {
        self.say_level(text, Level::Error);
    }

    pub fn set_progress(&self, p: Option<f64>) {
        self.lock().progress = p;
        notify();
    }

    pub fn set_result(&self, r: Output) {
        self.lock().result = Some(r);
        notify();
    }

    pub fn cancel(&self) {
        self.0.cancel.store(true, Ordering::SeqCst);
        notify();
    }

    pub fn cancelled(&self) -> bool {
        self.0.cancel.load(Ordering::SeqCst)
    }

    /// Журнал как функция (text, level) — для модулей, которым задача не нужна целиком.
    pub fn logger(&self) -> impl Fn(&str, Level) + '_ {
        move |t: &str, l: Level| self.say_level(t, l)
    }
}

struct Registry {
    current: Option<Job>,
}

static REG: Mutex<Registry> = Mutex::new(Registry { current: None });
static NOTIFY: Mutex<Option<fn()>> = Mutex::new(None);

/// Окно подписывается на изменения задач (журнал, прогресс, конец).
pub fn set_notify(f: fn()) {
    *NOTIFY.lock().unwrap_or_else(|e| e.into_inner()) = Some(f);
}

fn notify() {
    let f = *NOTIFY.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(f) = f {
        f();
    }
}

/// Последняя задача (идущая или уже закончившаяся).
pub fn last() -> Option<Job> {
    REG.lock().unwrap_or_else(|e| e.into_inner()).current.clone()
}

/// Идущая задача.
pub fn current() -> Option<Job> {
    last().filter(|j| j.state() == State::Running)
}

/// Запустить задачу в своём потоке. Занято — ошибка «уже выполняется другая операция».
pub fn start(kind: Kind, f: impl FnOnce(&Job) -> Res<Output> + Send + 'static) -> Res<Job> {
    let job = {
        let mut reg = REG.lock().unwrap_or_else(|e| e.into_inner());
        if reg.current.as_ref().is_some_and(|j| j.state() == State::Running) {
            return Err(Error("уже выполняется другая операция".into()));
        }
        let job = Job::new(kind);
        reg.current = Some(job.clone());
        job
    };
    let j = job.clone();
    logfile::info(&format!("{}: начало", kind.title()));
    let spawned = std::thread::Builder::new()
        .name(format!("job-{kind:?}"))
        .stack_size(512 * 1024)
        .spawn(move || {
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&j)));
            let (state, err) = match res {
                Ok(Ok(out)) => {
                    let mut g = j.lock();
                    if !matches!(out, Output::Nothing) || g.result.is_none() {
                        g.result = Some(out);
                    }
                    (State::Done, None)
                }
                Ok(Err(e)) => (State::Error, Some(e.0)),
                Err(p) => {
                    let msg = p
                        .downcast_ref::<String>()
                        .cloned()
                        .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                        .unwrap_or_else(|| "сбой".into());
                    (State::Error, Some(format!("внутренняя ошибка: {msg}")))
                }
            };
            if let Some(e) = err {
                j.error(format!("Ошибка: {e}"));
            }
            j.lock().state = state;
            notify();
        });
    if let Err(e) = spawned {
        job.lock().state = State::Error;
        return Err(Error(format!("не удалось запустить задачу: {e}")));
    }
    notify();
    Ok(job)
}

/// Выход: попросить задачу остановиться и подождать, пока она вернёт всё как было.
pub fn shutdown(timeout: std::time::Duration) -> bool {
    let Some(job) = current() else { return true };
    job.cancel();
    let end = std::time::Instant::now() + timeout;
    while job.state() == State::Running && std::time::Instant::now() < end {
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    job.state() != State::Running
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_job_at_a_time_and_errors_are_logged() {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let j = start(Kind::Asn, move |_| {
            rx.recv().ok();
            Err(Error("сломалось".into()))
        })
        .unwrap();
        assert!(start(Kind::Ipset, |_| Ok(Output::Nothing)).is_err());
        tx.send(()).unwrap();
        while j.state() == State::Running {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(j.state(), State::Error);
        assert!(j.lock().log.iter().any(|l| l.text.contains("сломалось")));
    }
}

//! Закрытые сайты, о которых никто не спрашивал. Пока запрет работает, winws2 видит, что сайт мимо него не отвечает, и
//! пишет его имя в список. Программа проверяет такой сайт сама и, если его закрыл провайдер, предлагает пустить через
//! запрет. Решает пользователь: молча в «Сплит» ничего не попадает.
//!
//! Есть список — запрет следит, нет — не следит. Наблюдатель стоит только в команде службы: «Подбор» и «Эволюция»
//! нарочно пробуют то, что не открывается, и завалили бы список своими сайтами.

use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use serde::{Deserialize, Serialize};

use super::doctor::{Cause, Fix, Report};
use super::lights::Via;
use super::lists::under;
use super::settings::{read_text, write_text_atomic};
use super::{programs, settings, split, zapret, Res};

const LIST: &str = "closed-sites-user.txt";
const WATCHER: &str = "--name=pipo-closed";

const HOUR: f64 = 3600.0;
/// Сайт работает, а winws2 заметил его снова: проверяем не чаще.
const WORKS_FOR: f64 = 24.0 * HOUR;
/// Предложение устаревает: сайт могли открыть, а набор — внести его в свои списки.
const CLOSED_FOR: f64 = 7.0 * 24.0 * HOUR;
/// Нет интернета или включили VPN: сейчас не проверить ничего.
const PAUSE: f64 = 600.0;
/// Столько сайтов помним.
const KEPT: usize = 300;

/// Что показала проверка замеченного сайта.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Judged {
    /// закрыл провайдер, и запрет его обошёл бы
    Closed,
    /// открывается или закрыт не провайдером
    Works,
    /// сейчас не понять
    Unclear,
}

impl Judged {
    pub fn by(r: &Report) -> Judged {
        let offered = |f: &Fix| matches!(f, Fix::Cover(hosts) if hosts.contains(&r.asked));
        if r.found.cause == Cause::Offline || r.road.via == Via::Vpn || !r.road.running {
            Judged::Unclear
        } else if !matches!(r.found.cause, Cause::Parts(_)) && r.fixes.iter().any(offered) {
            Judged::Closed
        } else {
            Judged::Works
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Mark {
    Closed,
    Works,
    /// пользователь просил не предлагать
    Hidden,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Seen {
    host: String,
    mark: Mark,
    at: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Book {
    #[serde(default)]
    sites: Vec<Seen>,
    /// до этого времени ничего не проверять
    #[serde(default)]
    not_before: f64,
    /// когда попросили следить
    #[serde(default)]
    since: f64,
}

/// Наблюдение за закрытыми сайтами в этой папке запрета.
pub struct Closed {
    /// сюда пишет winws2
    list: PathBuf,
    /// что о замеченных сайтах уже известно
    book: PathBuf,
}

impl Closed {
    pub fn new(zdir: &Path) -> Closed {
        Closed::at(&settings::data_dir(), zdir)
    }

    pub(super) fn at(d: &Path, zdir: &Path) -> Closed {
        Closed { list: zdir.join("lists").join(LIST), book: d.join("closed.json") }
    }

    /// Просили ли следить.
    pub fn watching(&self) -> bool {
        self.list.is_file()
    }

    /// С какого времени просят следить. Запрет, запущенный раньше, об этом не знает.
    pub fn since(&self) -> Option<f64> {
        self.watching().then(|| self.read().since)
    }

    /// Начать или перестать следить. Подействует, когда команду службы соберут заново.
    pub fn watch(&self, on: bool, now: f64) -> Res<()> {
        let _g = lock();
        match (on, self.watching()) {
            (true, false) => {
                self.write(&Book { since: now, ..self.read() })?;
                write_text_atomic(&self.list, "")
            }
            (false, true) => Ok(std::fs::remove_file(&self.list)?),
            _ => Ok(()),
        }
    }

    /// Команда службы с наблюдателем. Он стоит последним: ему достаётся то, чего не взял ни один профиль, и сам он с
    /// пакетами ничего не делает. Исключения те же, что у стратегии: что пустили напрямую, за тем не следим.
    pub fn teach(&self, mut args: Vec<String>) -> Vec<String> {
        if !self.wanted(&args) {
            return args;
        }
        let excluded: BTreeSet<String> = args.iter().filter(|a| a.starts_with("--hostlist-exclude=") || a.starts_with("--ipset-exclude=")).cloned().collect();
        // хватит одного зависшего соединения: лишнее отсеет проверка. Браузеру его не рвём
        args.extend(["--new", WATCHER, "--filter-tcp=443"].map(String::from));
        args.push(programs::quoted(format!("--hostlist-auto={}", self.list.display())));
        args.extend(["--hostlist-auto-fail-threshold=1", "--hostlist-auto-retrans-reset=0"].map(String::from));
        args.extend(excluded);
        args
    }

    /// Команда службы не устарела: наблюдатель в ней есть, только если его просили.
    pub fn fits(&self, args: &[String]) -> bool {
        args.iter().any(|a| a == WATCHER) == self.wanted(args)
    }

    fn wanted(&self, args: &[String]) -> bool {
        self.watching() && !zapret::untracked(args)
    }

    /// Закрытые сайты, которые стоит предложить, новые первыми.
    pub fn offers(&self) -> Vec<String> {
        if !self.watching() {
            return Vec::new();
        }
        self.read().sites.into_iter().rev().filter(|s| s.mark == Mark::Closed).map(|s| s.host).collect()
    }

    /// Замеченный сайт, который пора проверить.
    pub fn next(&self, now: f64) -> Option<String> {
        let book = self.read();
        if now < book.not_before {
            return None;
        }
        let known = |host: &str| {
            book.sites.iter().any(|s| match s.mark {
                Mark::Hidden => under(host, &s.host),
                Mark::Closed if s.host != host => under(host, &s.host),
                Mark::Closed => now - s.at < CLOSED_FOR,
                Mark::Works => s.host == host && now - s.at < WORKS_FOR,
            })
        };
        self.noticed().into_iter().find(|h| !known(h))
    }

    /// Сайт проверили.
    pub fn judged(&self, host: &str, v: Judged, now: f64) -> Res<()> {
        let _g = lock();
        let mut book = self.read();
        if v == Judged::Unclear {
            book.not_before = now + PAUSE;
            return self.write(&book);
        }
        // пока проверяли, могли попросить не предлагать
        if book.sites.iter().any(|s| s.host == host && s.mark == Mark::Hidden) {
            return Ok(());
        }
        book.sites.retain(|s| s.host != host);
        book.sites.push(Seen { host: host.into(), mark: if v == Judged::Closed { Mark::Closed } else { Mark::Works }, at: now });
        if v == Judged::Works {
            self.unlist(|h| h == host)?; // пусть winws2 следит за ним дальше
        }
        self.write(&book)
    }

    /// Больше не предлагать.
    pub fn hide(&self, host: &str) -> Res<()> {
        let _g = lock();
        let mut book = self.read();
        book.sites.iter_mut().filter(|s| s.host == host).for_each(|s| s.mark = Mark::Hidden);
        self.write(&book)
    }

    /// Для этих сайтов появилось правило: предлагать больше нечего.
    pub fn decided(&self, ruled: impl Fn(&str) -> bool) -> Res<()> {
        let _g = lock();
        let mut book = self.read();
        let before = book.sites.len();
        book.sites.retain(|s| !ruled(&s.host));
        if book.sites.len() == before {
            return Ok(());
        }
        self.unlist(|h| ruled(h))?;
        self.write(&book)
    }

    /// Что записал winws2: сайты без «www.» и повторов.
    fn noticed(&self) -> Vec<String> {
        let text = read_text(&self.list).unwrap_or_default();
        let mut seen = BTreeSet::new();
        text.lines().filter_map(site).filter(|h| seen.insert(h.clone())).collect()
    }

    /// Убрать сайты из списка winws2. Он перечитает его сам. Пишем в тот же файл, а не подменяем его новым: winws2 после
    /// запуска опускается в правах и дописывать может только в файл, который успел для этого пометить.
    fn unlist(&self, gone: impl Fn(&str) -> bool) -> Res<()> {
        let Ok(text) = read_text(&self.list) else { return Ok(()) };
        let left: String = text.lines().filter(|l| site(l).is_some_and(|h| !gone(&h))).map(|l| format!("{l}\n")).collect();
        if left != text {
            std::fs::OpenOptions::new().write(true).truncate(true).open(&self.list)?.write_all(left.as_bytes())?;
        }
        Ok(())
    }

    fn read(&self) -> Book {
        read_text(&self.book).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    /// Лишние забываем, начиная со старых: сперва те, что открываются, а просьбы не предлагать — последними.
    fn write(&self, book: &Book) -> Res<()> {
        let mut book = book.clone();
        for mark in [Mark::Works, Mark::Closed, Mark::Hidden] {
            let mut extra = book.sites.len().saturating_sub(KEPT);
            book.sites.retain(|s| {
                let drop = extra > 0 && s.mark == mark;
                extra -= usize::from(drop);
                !drop
            });
        }
        write_text_atomic(&self.book, &serde_json::to_string_pretty(&book)?)
    }
}

/// Книжку правят и проверка в фоне, и кнопки.
fn lock() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn site(line: &str) -> Option<String> {
    let (kind, host) = split::normalize(line).ok()?;
    (kind == "domain").then(|| split::bare(&host).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::zapret::testkit::{temp_dir, write};

    const DAY: f64 = 24.0 * HOUR;

    fn closed(name: &str) -> Closed {
        let tmp = temp_dir(name);
        let c = Closed::at(&tmp.join("data"), &tmp.join("zapret"));
        c.watch(true, 0.0).unwrap();
        c
    }

    /// winws2 дописал сайты в конец списка.
    fn notice(c: &Closed, hosts: &str) {
        let old = read_text(&c.list).unwrap();
        write(&c.list, &(old + &hosts.split(' ').map(|h| format!("{h}\n")).collect::<String>()));
    }

    fn args(cmd: &str) -> Vec<String> {
        cmd.split(' ').map(String::from).collect()
    }

    #[test]
    fn watcher_goes_last_and_touches_nothing() {
        let c = closed("closed-teach");
        let cmd = args("--chdir --filter-tcp=443 --hostlist=a.txt --hostlist-exclude=no.txt --lua-desync=fake --new --filter-udp=443 --hostlist-exclude=no.txt --ipset-exclude=ru.txt --lua-desync=fake");
        let got = c.teach(cmd.clone());
        assert_eq!(got[..cmd.len()], cmd[..], "стратегия осталась как была");
        let mine = &got[cmd.len()..];
        assert_eq!(mine[..3], ["--new", "--name=pipo-closed", "--filter-tcp=443"]);
        assert!(mine[3].starts_with("--hostlist-auto=") && mine[3].contains(LIST), "{}", mine[3]);
        assert_eq!(mine[4..], ["--hostlist-auto-fail-threshold=1", "--hostlist-auto-retrans-reset=0", "--hostlist-exclude=no.txt", "--ipset-exclude=ru.txt"]);
        assert!(c.fits(&got) && !c.fits(&cmd));
        // winws2 с такой стратегией не знает, ответил ли сайт
        let blind = args("--chdir --ctrack-disable=1 --lua-desync=fake");
        assert_eq!(c.teach(blind.clone()), blind);
        assert!(c.fits(&blind));
        c.watch(false, 1.0).unwrap();
        assert_eq!(c.teach(cmd.clone()), cmd, "следить не просили");
        assert!(c.fits(&cmd) && !c.fits(&got));
    }

    #[test]
    fn only_what_the_provider_closed_is_worth_offering() {
        use crate::core::doctor::{Finding, Road};
        let road = Road { via: Via::Past, installed: true, running: true, barred: false, bound: false };
        let cover = |host: &str| vec![Fix::Cover(vec![host.into()])];
        let by = |cause, road: &Road, fixes| Judged::by(&Report { asked: "a.com".into(), found: Finding::told("a.com", cause), road: road.clone(), fixes, at: 0.0 });
        assert_eq!(by(Cause::Name, &road, cover("a.com")), Judged::Closed);
        assert_eq!(by(Cause::Open, &road, vec![]), Judged::Works);
        assert_eq!(by(Cause::Refused(403), &road, vec![]), Judged::Works, "закрыл сам сайт");
        assert_eq!(by(Cause::Parts(vec!["cdn.net".into()]), &road, cover("cdn.net")), Judged::Works, "сам он открылся");
        assert_eq!(by(Cause::Offline, &road, vec![]), Judged::Unclear);
        assert_eq!(by(Cause::Name, &Road { via: Via::Vpn, ..road.clone() }, vec![]), Judged::Unclear);
        assert_eq!(by(Cause::Name, &Road { running: false, ..road.clone() }, cover("a.com")), Judged::Unclear, "запрет выключили посреди проверки");
    }

    #[test]
    fn closed_site_is_offered_until_it_is_decided() {
        let c = closed("closed-offer");
        assert_eq!((c.next(0.0), c.offers()), (None, vec![]));
        notice(&c, "www.rutracker.org Signal.org");
        assert_eq!(c.next(0.0).as_deref(), Some("rutracker.org"));
        c.judged("rutracker.org", Judged::Closed, 0.0).unwrap();
        assert_eq!(c.next(0.0).as_deref(), Some("signal.org"));
        c.judged("signal.org", Judged::Closed, 1.0).unwrap();
        assert_eq!(c.offers(), ["signal.org", "rutracker.org"]);
        assert_eq!(c.next(DAY), None);
        c.hide("signal.org").unwrap();
        assert_eq!(c.offers(), ["rutracker.org"]);
        // правило завели где угодно: здесь, в «Сплите» или вставили списком
        c.decided(|h| h == "rutracker.org").unwrap();
        assert!(c.offers().is_empty());
        assert_eq!(c.noticed(), ["signal.org"], "winws2 его больше не увидит: сайт идёт через запрет");
        assert_eq!(c.next(30.0 * DAY), None, "просили не предлагать");
    }

    /// winws2 при запуске помечает список и сам опускается в правах: дописывать он может только в помеченный файл.
    #[test]
    fn winws2_can_still_write_after_the_list_is_cleaned() {
        let c = closed("closed-label");
        notice(&c, "a.com b.com");
        let icacls = |args: &[&str]| {
            let out = std::process::Command::new("icacls").arg(&c.list).args(args).output().unwrap();
            assert!(out.status.success());
            out.stdout
        };
        let plain = icacls(&[]);
        icacls(&["/setintegritylevel", "L"]);
        let marked = icacls(&[]);
        assert_ne!(plain, marked);
        c.judged("a.com", Judged::Works, 0.0).unwrap();
        assert_eq!(c.noticed(), ["b.com"]);
        assert!(icacls(&[]) == marked, "метка пропала");
    }

    #[test]
    fn subdomains_of_an_offered_site_are_not_offered() {
        let c = closed("closed-sub");
        notice(&c, "fbcdn.net static.xx.fbcdn.net notfbcdn.net");
        c.judged("fbcdn.net", Judged::Closed, 0.0).unwrap();
        assert_eq!(c.next(0.0).as_deref(), Some("notfbcdn.net"));
        c.judged("notfbcdn.net", Judged::Works, 0.0).unwrap();
        c.hide("fbcdn.net").unwrap();
        assert_eq!(c.next(0.0), None);
    }

    #[test]
    fn working_site_is_checked_once_a_day() {
        let c = closed("closed-works");
        notice(&c, "example.com");
        c.judged("example.com", Judged::Works, 0.0).unwrap();
        assert!(c.noticed().is_empty() && c.offers().is_empty(), "winws2 следит за ним дальше");
        notice(&c, "example.com");
        assert_eq!(c.next(DAY / 2.0), None);
        assert_eq!(c.next(DAY * 1.5).as_deref(), Some("example.com"));
    }

    #[test]
    fn old_offer_is_checked_again() {
        let c = closed("closed-old");
        notice(&c, "example.com");
        c.judged("example.com", Judged::Closed, 0.0).unwrap();
        assert_eq!(c.next(6.0 * DAY), None);
        assert_eq!(c.next(8.0 * DAY).as_deref(), Some("example.com"));
        assert_eq!(c.offers(), ["example.com"], "пока не проверили, предложение на месте");
        c.judged("example.com", Judged::Works, 8.0 * DAY).unwrap();
        assert!(c.offers().is_empty(), "сайт открыли");
    }

    #[test]
    fn nothing_is_checked_while_there_is_no_internet() {
        let c = closed("closed-offline");
        notice(&c, "a.com b.com");
        c.judged("a.com", Judged::Unclear, 100.0).unwrap();
        assert_eq!(c.next(200.0), None);
        assert_eq!(c.next(100.0 + PAUSE).as_deref(), Some("a.com"));
    }

    #[test]
    fn sites_that_open_are_forgotten_first() {
        let c = closed("closed-many");
        let site = |i: usize, mark| Seen { host: format!("{i}.com"), mark, at: 0.0 };
        let mut sites = vec![site(0, Mark::Hidden), site(1, Mark::Closed)];
        sites.extend((2..KEPT + 10).map(|i| site(i, Mark::Works)));
        c.write(&Book { sites, ..Book::default() }).unwrap();
        let kept: Vec<String> = c.read().sites.into_iter().map(|s| s.host).collect();
        assert_eq!((kept.len(), &kept[..3]), (KEPT, &["0.com".to_string(), "1.com".into(), "12.com".into()][..]));
        // а если их и так нет, то самые старые из остальных
        let sites = (0..KEPT + 1).map(|i| site(i, if i == 0 { Mark::Hidden } else { Mark::Closed })).collect();
        c.write(&Book { sites, ..Book::default() }).unwrap();
        assert_eq!(c.read().sites[..2], [site(0, Mark::Hidden), site(2, Mark::Closed)]);
    }

    #[test]
    fn answer_does_not_undo_the_button() {
        let c = closed("closed-race");
        notice(&c, "a.com");
        c.judged("a.com", Judged::Closed, 0.0).unwrap();
        c.hide("a.com").unwrap();
        c.judged("a.com", Judged::Closed, 1.0).unwrap(); // проверку начали до кнопки
        assert!(c.offers().is_empty());
    }

    #[test]
    fn junk_in_the_list_is_skipped() {
        let c = closed("closed-junk");
        notice(&c, "# 1.2.3.4 localhost b.com");
        assert_eq!(c.next(0.0).as_deref(), Some("b.com"));
    }
}

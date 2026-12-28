//! Интерфейс ядра для окна и трея (бывший HTTP API).
//!
//! Два правила живут здесь, а не в каждом обработчике:
//!   * менять что-либо можно только с правами администратора (`need_admin`);
//!   * пока фоновая задача держит запрет на паузе, изменения запрещены (`guard`) — читать и
//!     остановить задачу можно.
//! Функции блокирующие: окно зовёт их из фоновых потоков.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{RwLock, TryLockError};

use super::closed::{Closed, Judged};
use super::jobs::{self, Job, Kind, Output};
use super::lists::{under, Lists, Way};
use super::vpns::Vpn;
use super::{
    autorun, dnscheck, dnsset, doctor, evolve, firewall, gamecheck, gamelink, hosts, lights, logfile, netwatch, places, presets, programs, scan, selfupdate,
    settings, split, suspend, tgproxy, transfer, updater, winutil, zapret, Error, Res,
};
use crate::bail;

pub const VERSION: &str = selfupdate::VERSION;

#[derive(Clone, Default)]
pub struct Status {
    pub admin: bool,
    pub zapret: zapret::Status,
    pub tg: tgproxy::Status,
    /// от чего зависит светофор «Пульта»
    pub scene: lights::Scene,
    /// VPN, через который сейчас всё идёт
    pub vpn: Option<Vpn>,
    /// сеть, к которой подключён компьютер
    pub network: Option<places::Network>,
}

/// Состояние запрета и прокси. Обращается к службам и диску — не из потока окна.
pub fn status() -> Status {
    let (z, scene) = (settings::zapret_dir(), lights::Scene::now());
    let vpn = scene.cards[0].filter(|_| scene.vpn).and_then(Vpn::of);
    Status { admin: winutil::is_admin(), zapret: zapret::status(&z), tg: tgproxy::status(), scene, vpn, network: places::network() }
}

/// Отметить, рабочий ли это VPN.
pub fn vpn_mark(vpn: &Vpn, work: bool) -> Res<settings::Settings> {
    logfile::info(if work { "VPN отмечен рабочим" } else { "VPN отмечен как VPN для выхода в сеть" });
    settings::update(|s| s.vpns.mark(vpn, work))
}

/// Что на самом деле работает сейчас. Только проверяет: ни прав, ни отсутствия задач не нужно.
pub fn light(what: lights::What, with: lights::Scene) -> Option<lights::Fact> {
    lights::check(&zdir(), what, with)
}

fn zdir() -> PathBuf {
    settings::zapret_dir()
}

/// Кнопка-починка запускает запрет заново: чужая правка или остановка в эти секунды ей помешала бы.
static COVERING: RwLock<()> = RwLock::new(());

/// Сейчас идёт задача — изменения отклоняются.
fn guard() -> Res<()> {
    if matches!(COVERING.try_read(), Err(TryLockError::WouldBlock)) {
        bail!("Сейчас запускается запрет. Подождите несколько секунд");
    }
    if let Some(j) = jobs::current() {
        bail!("Сейчас идёт {} — дождитесь окончания или остановите", j.kind().busy_name());
    }
    Ok(())
}

fn need_admin() -> Res<()> {
    if !winutil::is_admin() {
        bail!("нужны права администратора — запустите Пипо Алексея заново и разрешите запрос");
    }
    Ok(())
}

/// Обычная проверка перед изменением: права и отсутствие задачи.
fn change() -> Res<()> {
    need_admin()?;
    guard()
}

fn running() -> bool {
    zapret::service_state(zapret::SERVICE).as_deref() == Some("running")
}

// ---------- служба запрета ----------

pub fn zapret_install(strategy: &str, start: bool) -> Res<zapret::Status> {
    change()?;
    split::ensure_user_lists(&zdir());
    zapret::install_service(&zdir(), strategy, start, None)?;
    Ok(zapret::status(&zdir()))
}

/// Перевести службу на другую стратегию. Запрет работал — продолжит с ней, стоял — останется стоять.
pub fn zapret_switch(strategy: &str) -> Res<zapret::Status> {
    change()?;
    let on = running();
    split::ensure_user_lists(&zdir());
    zapret::install_service(&zdir(), strategy, false, None)?;
    if on {
        zapret::stop_all(false)?;
        start_repaired()?;
    }
    Ok(zapret::status(&zdir()))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ZAction {
    Start,
    Stop,
    Restart,
    Remove,
}

/// Запустить службу, сперва исправив её команду. Набор заменили, и собрать её заново не вышло — не запускаем:
/// winws2 всё равно не стартует. Не вышло исправить имена фейков — запускаем, но говорим об этом: иначе игры
/// молча остаются без обхода.
fn start_repaired() -> Res<()> {
    split::ensure_user_lists(&zdir());
    zapret::refresh_command(&zdir())?;
    let fix = zapret::repair_blob_names(&zdir());
    zapret::start_service()?;
    fix.map(|_| ()).map_err(no_game_bypass)
}

fn no_game_bypass(e: super::Error) -> super::Error {
    super::Error(format!("Игры и голос Discord идут без обхода: {e}. Установите стратегию заново"))
}

pub fn zapret_action(a: ZAction) -> Res<zapret::Status> {
    change()?;
    match a {
        ZAction::Start => start_repaired()?,
        ZAction::Stop => zapret::stop_all(false)?,
        ZAction::Restart => {
            zapret::stop_all(false)?;
            start_repaired()?
        }
        ZAction::Remove => zapret::remove_service()?,
    }
    Ok(zapret::status(&zdir()))
}

pub fn zapret_autostart(enabled: bool) -> Res<zapret::Status> {
    change()?;
    zapret::set_autostart(enabled)?;
    Ok(zapret::status(&zdir()))
}

/// Игровой фильтр. Возвращает (статус, нужен перезапуск).
pub fn game_filter(mode: &str, tcp: &str, udp: &str) -> Res<(zapret::Status, bool)> {
    change()?;
    if !["disabled", "all", "tcp", "udp"].contains(&mode) {
        bail!("режим: disabled, all, tcp, udp");
    }
    let (Some(vt), Some(vu)) = (zapret::validate_range(tcp), zapret::validate_range(udp)) else {
        bail!("порты: например 1024-65535 или 1024-1934,1936-65535");
    };
    let z = zdir();
    let restart = zapret::set_game_filter(&z, &zapret::GameFilter { mode: mode.into(), tcp: vt, udp: vu })?;
    Ok((zapret::status(&z), restart))
}

pub fn ipset_mode(mode: &str) -> Res<(zapret::Status, bool)> {
    change()?;
    split::set_ipset_mode(&zdir(), mode)?;
    Ok((zapret::status(&zdir()), running()))
}

// ---------- сплит ----------

pub fn split_get() -> Res<split::Snapshot> {
    split::snapshot(&zdir())
}

/// Правила сменились: привести к ним службу и список закрытых сайтов. → снимок и «запрет работает, нужен перезапуск».
fn split_changed() -> Res<(split::Snapshot, bool)> {
    // программы записаны в самой команде службы, а при входе в Windows её запускаем не мы. Не вышло — скажем при запуске
    if let Err(e) = zapret::refresh_command(&zdir()) {
        logfile::info(&format!("команда службы осталась прежней: {e}"));
    }
    let snap = split::snapshot(&zdir())?;
    forget_decided(&snap);
    Ok((snap, running()))
}

/// Для этих сайтов уже есть правило — предлагать их больше не нужно.
fn forget_decided(s: &split::Snapshot) {
    let ruled = |host: &str| s.rules.iter().any(|r| r.rule.kind == "domain" && r.rule.enabled && under(host, &r.rule.value));
    if let Err(e) = Closed::new(&zdir()).decided(ruled) {
        logfile::info(&format!("закрытые сайты: {e}"));
    }
}

/// Программы, которые сейчас ходят в сеть: для кого завести правило.
pub fn programs_online() -> Res<Vec<programs::Online>> {
    Ok(programs::online())
}

pub fn rule_add(value: &str, route: &str, note: &str, kind: Option<&str>) -> Res<(split::Snapshot, bool)> {
    change()?;
    split::add_rule(&zdir(), value, route, note, kind)?;
    split_changed()
}

/// Правила сразу для целого списка. → (снимок, сколько правил новых).
pub fn rules_add(values: &[(String, String)], route: &str, note: &str) -> Res<((split::Snapshot, bool), usize)> {
    change()?;
    let new = split::add_rules(&zdir(), values, route, note)?;
    Ok((split_changed()?, new))
}

pub fn rule_patch(rule_id: &str, patch: split::RulePatch) -> Res<(split::Snapshot, bool)> {
    change()?;
    split::update_rule(&zdir(), rule_id, &patch)?;
    split_changed()
}

/// Перекачать диапазоны страны правила GeoIP. → (снимок, что изменилось).
pub fn geo_refresh(cc: &str) -> Res<((split::Snapshot, bool), String)> {
    change()?;
    let what = split::refresh_geo(&zdir(), cc)?;
    Ok((split_changed()?, what))
}

pub fn rule_delete(rule_id: &str) -> Res<(split::Snapshot, bool)> {
    change()?;
    split::delete_rule(&zdir(), rule_id)?;
    split_changed()
}

/// Свой профиль игры (из формы).
pub fn profile_add(new: &split::NewProfile) -> Res<(split::Snapshot, bool)> {
    change()?;
    split::add_profile(&zdir(), new)?;
    split_changed()
}

/// Профиль из каталога; route=None — маршрут пресета по умолчанию.
pub fn preset_add(preset_id: &str, route: Option<&str>) -> Res<(split::Snapshot, bool)> {
    change()?;
    let Some(pr) = presets::get(preset_id) else { bail!("нет такого пресета") };
    let own = |v: &[&str]| v.iter().map(|s| s.to_string()).collect();
    let new = split::NewProfile {
        name: pr.name.into(),
        route: route.unwrap_or(pr.default_route).into(),
        networks: pr.networks.join("\n"),
        domains: own(pr.domains),
        asns: pr.asns.iter().map(|a| a.asn).collect(),
        programs: own(pr.programs),
        preset: Some(preset_id.into()),
    };
    split::add_profile(&zdir(), &new)?;
    split_changed()
}

pub fn profile_patch(profile_id: &str, patch: split::ProfilePatch) -> Res<(split::Snapshot, bool)> {
    change()?;
    split::update_profile(&zdir(), profile_id, &patch)?;
    split_changed()
}

pub fn profile_delete(profile_id: &str) -> Res<(split::Snapshot, bool)> {
    change()?;
    split::delete_profile(&zdir(), profile_id)?;
    split_changed()
}

pub fn profiles_refresh() -> Res<Job> {
    change()?;
    let z = zdir();
    jobs::start(Kind::Asn, move |j| {
        let n = split::refresh_profile_asns(&z, None, &|t| j.say(t))?;
        Ok(Output::Count(n))
    })
}

/// Слушать, к каким серверам подключается игра (до job.cancel()), и найти подсети, которых нет в профиле.
pub fn game_check(profile_id: &str) -> Res<Job> {
    change()?;
    let (z, id) = (zdir(), profile_id.to_owned());
    jobs::start(Kind::GameCheck, move |j| gamecheck::run(&z, &id, j))
}

/// То же для программы, которую выбрали вручную.
pub fn game_findings(profile_id: &str, peers: &[netwatch::Peer]) -> Res<gamecheck::Findings> {
    gamecheck::findings(&zdir(), profile_id, peers)
}

/// Доходит ли игровой трафик до серверов. Ничего не меняет, поэтому прав администратора не нужно.
pub fn game_link() -> Res<Job> {
    guard()?;
    let z = zdir();
    jobs::start(Kind::GameLink, move |j| {
        std::thread::sleep(zapret::still_loading());
        gamelink::run(&z, j)
    })
}

/// Прикрыть игры запретом: включить, чего не хватает, — UDP в игровом фильтре, список IPSet — и запустить службу заново.
/// Второе значение — что пришлось включить: об этом надо сказать.
pub fn cover_games() -> Res<(zapret::Status, Vec<&'static str>)> {
    change()?;
    let _covering = COVERING.write().unwrap_or_else(|e| e.into_inner());
    let z = zdir();
    let was = zapret::status(&z);
    if was.service.is_none() {
        bail!("служба запрета не установлена. Установите её на «Пульте»"); // остановили бы запрет из .bat, а запустить нечего
    }
    let mut on = Vec::new();
    let mut gf = was.game_filter;
    let udp = matches!(gf.mode.as_str(), "all" | "udp");
    if !udp {
        gf.mode = "all".into();
    }
    if !udp || !zapret::service_has_filter(&gf) {
        zapret::set_game_filter(&z, &gf)?;
        on.push(if udp { "игровой фильтр" } else { "игровой фильтр TCP + UDP" });
    }
    if was.ipset_mode == "none" && was.lists_problem.is_none() {
        split::set_ipset_mode(&z, "loaded")?;
        on.push("режим IPSet «По списку»");
    }
    start_anew()?;
    Ok((zapret::status(&z), on))
}

fn start_anew() -> Res<()> {
    zapret::stop_all(false)?;
    start_repaired()?;
    zapret::settle()
}

/// Каталог пресетов: (пресет, уже добавлен).
pub fn presets_list(snap: Option<&split::Snapshot>) -> Vec<(&'static presets::Preset, bool)> {
    let added: Vec<String> = snap
        .map(|s| s.profiles.iter().filter_map(|p| p.profile.preset.clone()).collect())
        .unwrap_or_default();
    presets::PRESETS.iter().map(|p| (p, added.iter().any(|a| a == p.id))).collect()
}

/// Разобраться, почему сайт не открывается. Ничего не меняет.
pub fn site_check(site: &str) -> Res<doctor::Report> {
    guard()?; // «Подбор» и «Эволюция» сами то включают запрет, то выключают
    std::thread::sleep(zapret::still_loading());
    doctor::check(&zdir(), site)
}

/// Пустить сайты через запрет или мимо него и запустить запрет заново: пусть начнёт с новыми списками. Выключенный при
/// VPN так и останется выключенным: вместе они мешают друг другу.
pub fn site_route(hosts: &[String], through: bool) -> Res<(split::Snapshot, zapret::Status)> {
    change()?;
    let _covering = COVERING.write().unwrap_or_else(|e| e.into_inner());
    let z = zdir();
    let was = zapret::status(&z);
    if was.service.is_none() {
        bail!("служба запрета не установлена. Выберите стратегию на «Пульте»");
    }
    if let Some(why) = was.lists_problem {
        return Err(why.into());
    }
    let lists = Lists::load(&zapret::live_dir(&z));
    let (route, want) = if through { ("zapret", Way::Zapret) } else { ("direct", Way::Direct) };
    let new: Vec<_> = hosts.iter().filter(|h| lists.site(h, None) != want).map(|h| ("domain".to_owned(), h.clone())).collect();
    if !new.is_empty() {
        split::add_rules(&z, &new, route, "не открывался")?;
    }
    if was.winws_running || !lights::Scene::now().opened_by_vpn() {
        start_anew()?;
    }
    let snap = split::snapshot(&z)?;
    forget_decided(&snap);
    Ok((snap, zapret::status(&z)))
}

// ---------- закрытые сайты ----------

/// Просить ли запрет замечать сайты, которые не открываются. Подействует после его перезапуска.
pub fn closed_watch(on: bool) -> Res<zapret::Status> {
    change()?;
    let closed = Closed::new(&zdir());
    closed.watch(on, super::now())?;
    if let Err(e) = zapret::refresh_command(&zdir()) {
        closed.watch(!on, super::now())?;
        return Err(e);
    }
    Ok(zapret::status(&zdir()))
}

/// Проверить следующий сайт, который заметил запрет. can — сейчас можно: запрет работает и никто его не держит.
/// → закрытые сайты, которые стоит предложить.
pub fn closed_next(can: bool) -> Res<Vec<String>> {
    let closed = Closed::new(&zdir());
    if let Some(host) = can.then(|| closed.next(super::now())).flatten() {
        // не разобрать даже имени — и предлагать нечего
        let verdict = doctor::check(&zdir(), &host).map_or(Judged::Works, |r| Judged::by(&r));
        closed.judged(&host, verdict, super::now())?;
    }
    Ok(closed.offers())
}

/// Больше не предлагать этот сайт. → остальные.
pub fn closed_hide(host: &str) -> Res<Vec<String>> {
    let closed = Closed::new(&zdir());
    closed.hide(host)?;
    Ok(closed.offers())
}

// ---------- TG WS Proxy ----------

fn tg_exe() -> Res<PathBuf> {
    tgproxy::find_exe().ok_or_else(|| Error("TG WS Proxy не найден — установите его во вкладке «Обновления»".into()))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TgAction {
    Start,
    Stop,
    OpenLink,
}

pub fn tg_action(a: TgAction) -> Res<tgproxy::Status> {
    guard()?;
    let exe = tg_exe()?;
    match a {
        TgAction::Start => {
            tgproxy::start(&exe)?;
            wait_tg(&exe, true);
        }
        TgAction::Stop => tgproxy::stop(Some(&exe)),
        TgAction::OpenLink => {
            let Some(link) = tgproxy::status().link else {
                bail!("в конфиге TG WS Proxy нет secret — запустите прокси хотя бы раз");
            };
            winutil::open_url(&link);
        }
    }
    Ok(tgproxy::status())
}

/// Пускать ли в прокси телефоны из домашней сети. Работающий прокси перезапускаем: адрес он читает при запуске.
pub fn tg_phone(on: bool) -> Res<tgproxy::Status> {
    change()?;
    let exe = tg_exe()?;
    let was = tgproxy::status();
    let change = was.phone.on != on;
    let home = gamelink::home();
    if on && home.is_none() {
        bail!("компьютер сейчас не за роутером, и телефону его не найти. Подключитесь к домашней сети и попробуйте ещё раз");
    }
    if change {
        tgproxy::listen(&exe, on)?;
    }
    // раньше, чем прокси запустится: иначе Windows сама спросит, пускать ли к нему
    match home.filter(|_| on).map_or_else(firewall::close, |h| firewall::open(&exe, was.port, &h.subnet)) {
        Err(e) if on => {
            if change {
                tgproxy::listen(&exe, false)?;
            }
            return Err(e);
        }
        // сеть прокси больше не слушает: правило, которое не убралось, никого к нему не пустит
        Err(e) => logfile::add(jobs::Level::Warn, &e.0),
        Ok(()) => {}
    }
    if change && was.running {
        tgproxy::stop(Some(&exe));
        wait_tg(&exe, false);
        tgproxy::start(&exe)?;
        wait_tg(&exe, true);
    }
    Ok(tgproxy::status())
}

fn wait_tg(exe: &Path, running: bool) {
    for _ in 0..16 {
        if tgproxy::running(Some(exe)) == running {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
}

pub fn tg_autostart(enabled: bool) -> Res<tgproxy::Status> {
    guard()?;
    tgproxy::set_autostart(&tg_exe()?, enabled)?;
    Ok(tgproxy::status())
}

// ---------- обновления ----------

pub fn updates(force: bool) -> updater::Updates {
    updater::check(force)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UpdateTarget {
    Program,
    Zapret,
    Kinlay0,
    Tg,
    Ipset,
}

/// Запустить обновление (пользователь уже подтвердил). version — версия, которую он видел.
pub fn update_run(target: UpdateTarget, version: Option<String>) -> Res<Job> {
    change()?;
    let z = zdir();
    match target {
        UpdateTarget::Program => jobs::start(Kind::Program, move |j| Ok(Output::Update(updater::update_program(j, version.as_deref())?))),
        UpdateTarget::Zapret => jobs::start(Kind::Zapret, move |j| Ok(Output::Update(updater::update_pack(j, "zapret", version.as_deref())?))),
        UpdateTarget::Kinlay0 => jobs::start(Kind::Kinlay0, move |j| Ok(Output::Update(updater::update_pack(j, "kinlay0", version.as_deref())?))),
        UpdateTarget::Tg => jobs::start(Kind::Tg, move |j| Ok(Output::Update(updater::update_tg(j, version.as_deref())?))),
        UpdateTarget::Ipset => jobs::start(Kind::Ipset, move |j| Ok(Output::Count(updater::update_ipset(j, &z)?))),
    }
}

// ---------- сервисы через hosts ----------

pub fn hosts_get() -> hosts::Overview {
    hosts::overview()
}

pub fn hosts_refresh() -> Res<(hosts::Overview, Vec<String>)> {
    guard()?;
    let errors = hosts::refresh();
    Ok((hosts::overview(), errors))
}

pub fn hosts_apply(source: &str, sections: &[String]) -> Res<hosts::Overview> {
    guard()?;
    need_admin()?;
    hosts::apply(source, sections)?;
    Ok(hosts::overview())
}

pub fn hosts_remove() -> Res<hosts::Overview> {
    guard()?;
    need_admin()?;
    hosts::remove()?;
    Ok(hosts::overview())
}

pub fn hosts_check(domain: &str) -> Res<hosts::HostCheck> {
    let (_, value) = split::normalize(domain)?;
    hosts::check(&value)
}

// ---------- подбор стратегии ----------

pub struct ScanInfo {
    pub targets: Vec<scan::Target>,
    pub strategies: Vec<String>,
    pub current: Option<String>,
    pub last: Option<scan::ScanResult>,
}

pub fn scan_info() -> ScanInfo {
    let z = zdir();
    ScanInfo {
        targets: scan::available_targets(&z),
        strategies: zapret::list_strategies(&z),
        current: zapret::installed_strategy(&z),
        last: scan::load_last(),
    }
}

fn scan_targets(z: &Path, ids: &[String], custom: &str, dpi: bool) -> Res<Vec<scan::Target>> {
    let known = scan::available_targets(z);
    let mut out: Vec<scan::Target> = ids.iter().filter_map(|i| known.iter().find(|t| &t.id == i).cloned()).collect();
    out.extend(scan::parse_custom(custom));
    if dpi {
        out.extend(scan::dpi_suite().map_err(|e| Error(format!("не удалось скачать набор 16–20 КБ: {e}")))?);
    }
    Ok(out)
}

/// Через VPN открыто всё, и стратегии при нём не отличить одну от другой.
pub fn without_vpn() -> Res<()> {
    if lights::Scene::now().opened_by_vpn() {
        bail!("Сейчас включён VPN, через него открыто всё, и стратегии не отличить одну от другой. Выключите его, а если он рабочий, отметьте это на «Пульте»");
    }
    Ok(())
}

pub fn scan_run(strategies: Vec<String>, target_ids: &[String], custom: &str, dpi: bool) -> Res<Job> {
    change()?;
    without_vpn()?;
    let z = zdir();
    let targets = scan_targets(&z, target_ids, custom, dpi)?;
    if targets.is_empty() {
        bail!("выберите хотя бы одну цель");
    }
    jobs::start(Kind::Scan, move |j| {
        let problems: BTreeSet<String> = strategies.iter().filter_map(|s| zapret::youtube_ws_problem(&z, s)).collect();
        problems.into_iter().for_each(|why| j.warn(why));
        Ok(Output::Scan(scan::run_scan(j, &z, &strategies, targets)?))
    })
}

// ---------- эволюция ----------

pub struct EvolveInfo {
    pub kinlay0: bool,
    pub targets: Vec<scan::Target>,
    pub last: Option<evolve::Summary>,
    pub can_resume: bool,
    pub current: Option<String>,
    pub imports: Vec<evolve::Import>,
}

pub fn evolve_info() -> EvolveInfo {
    let z = zdir();
    let search = evolve::load_state();
    EvolveInfo {
        kinlay0: evolve::kinlay0_ready(&z),
        targets: scan::available_targets(&z),
        last: search.as_ref().and_then(evolve::last_of),
        can_resume: search.as_ref().is_some_and(evolve::can_resume),
        current: zapret::installed_strategy(&z),
        imports: evolve::load_imports(),
    }
}

pub fn evolve_run(target_ids: &[String], custom: &str, dpi: bool, hours: f64, resume: bool) -> Res<Job> {
    change()?;
    without_vpn()?;
    if !(0.05..=12.0).contains(&hours) {
        bail!("время поиска: от 3 минут до 12 часов");
    }
    let z = zdir();
    let targets = if resume { Vec::new() } else { scan_targets(&z, target_ids, custom, dpi)? };
    if !resume && targets.is_empty() {
        bail!("выберите хотя бы одну цель");
    }
    jobs::start(Kind::Evolve, move |j| Ok(Output::Evolve(evolve::run_evolve(j, &z, targets, hours, resume)?)))
}

/// Код от друга — в стартовое поколение.
pub fn evolve_import(code: &str) -> Res<Vec<evolve::Import>> {
    change()?;
    evolve::add_import(code)?;
    Ok(evolve::load_imports())
}

pub fn evolve_imports_clear() -> Res<()> {
    change()?;
    evolve::clear_imports();
    Ok(())
}

/// Сохранённая стратегия: имя, домены, добавленные в сплит, статус запрета.
pub struct Saved {
    pub strategy: String,
    pub added: Vec<String>,
    pub status: zapret::Status,
}

/// Код от друга — сразу стратегией в набор kinlay0.
pub fn evolve_import_save(code: &str) -> Res<Saved> {
    change()?;
    let z = zdir();
    let sh = evolve::parse_code(code)?;
    let name = evolve::save_bat(&z, &[sh.steps])?;
    let added = route_through_zapret(&z, &sh.domains)?;
    Ok(Saved { strategy: name, added, status: zapret::status(&z) })
}

/// Приёмы, которые можно взять про запас к найденной стратегии.
pub fn evolve_spares(key: &str) -> Vec<Vec<String>> {
    evolve::saved_spares(key)
}

/// Найденную цепочку с приёмами про запас — в general (PIPO EVO N).bat. Домены своих целей — в сплит «через запрет».
pub fn evolve_save(key: &str, spares: Vec<Vec<String>>) -> Res<Saved> {
    change()?;
    let z = zdir();
    let Some((steps, domains)) = evolve::saved_candidate(key) else {
        bail!("такой стратегии нет в результатах — запустите эволюцию заново");
    };
    let name = evolve::save_bat(&z, &[vec![steps], spares].concat())?;
    let added = route_through_zapret(&z, &domains)?;
    Ok(Saved { strategy: name, added, status: zapret::status(&z) })
}

fn route_through_zapret(z: &Path, domains: &[String]) -> Res<Vec<String>> {
    let have: Vec<String> = split::load(z)?.rules.into_iter().map(|r| r.value).collect();
    let added: Vec<String> = domains.iter().filter(|d| !have.contains(d)).cloned().collect();
    if !added.is_empty() {
        split::add_rules(z, &split::parse_values(&added.join("\n")).0, "zapret", "эволюция")?;
    }
    Ok(added)
}

// ---------- диагностика ----------

pub fn dns_state() -> dnsset::State {
    dnsset::state()
}

/// Включить шифрованный DNS или вернуть тот, что был до него.
pub fn dns_secure(on: bool) -> Res<dnsset::State> {
    change()?;
    if on {
        if lights::Scene::now().vpn {
            bail!("сейчас включён VPN, и не узнать, какие серверы работают у вашего провайдера. Выключите его и повторите");
        }
        logfile::info(&format!("Шифрованный DNS включён: {}", dnsset::enable()?.join(", ")));
    } else {
        dnsset::restore()?;
        logfile::info("DNS снова такой, как был");
    }
    Ok(dnsset::state())
}

pub fn dns_last() -> Option<dnscheck::Report> {
    dnscheck::load_last()
}

/// Несколько секунд: сотни DNS-запросов параллельно. Ничего в системе не меняет.
pub fn dns_run(domains: &str) -> Res<dnscheck::Report> {
    guard()?;
    let mut extra = Vec::new();
    for raw in domains.replace(',', " ").split_whitespace() {
        let (kind, value) = split::normalize(raw)?;
        if kind != "domain" {
            bail!("{raw}: нужен домен");
        }
        extra.push(value);
    }
    extra.truncate(10);
    let r = dnscheck::run(&extra);
    dnscheck::save_last(&r);
    Ok(r)
}

// ---------- настройки ----------

/// Папки и путь к TG WS Proxy (поля «Настроек»). Пустой tg_exe — искать самому.
/// → (настройки, о чём предупредить).
pub fn settings_save(zapret_dir: &str, zapret2_dir: &str, tg_exe: &str) -> Res<(settings::Settings, Option<&'static str>)> {
    guard()?;
    let (zd, kd, tg) = (zapret_dir.trim(), zapret2_dir.trim(), tg_exe.trim());
    if zd.is_empty() {
        bail!("укажите папку запрета");
    }
    if kd.is_empty() {
        bail!("укажите папку набора kinlay0");
    }
    if ![zd, kd].iter().all(|d| Path::new(d).is_absolute()) {
        bail!("укажите путь целиком, с буквой диска");
    }
    let ready = Path::new(zd).join("service.bat").is_file();
    if !ready && !vacant(Path::new(zd)) {
        bail!("в этой папке нет service.bat: запрет лежит не здесь. Укажите папку с ним или пустую, чтобы установить его туда");
    }
    if !tg.is_empty() && !Path::new(tg).is_file() {
        bail!("файл TG WS Proxy не найден");
    }
    let same = match (std::fs::canonicalize(zd), std::fs::canonicalize(kd)) {
        (Ok(a), Ok(b)) => a == b,
        _ => zd.trim_end_matches(['\\', '/']).eq_ignore_ascii_case(kd.trim_end_matches(['\\', '/'])),
    };
    if same {
        bail!("у Flowseal и kinlay0 должны быть разные папки: у наборов свои winws2.exe и lua");
    }
    let saved = settings::update(|s| {
        s.zapret_dir = zd.into();
        s.zapret2_dir = kd.into();
        s.tg_exe = (!tg.is_empty()).then(|| tg.to_string());
    })?;
    let warn = match () {
        _ if !ready => Some("Сохранено. Запрета там ещё нет: установите его во вкладке «Обновления»"),
        _ if split::will_replace_lists(Path::new(zd)) => Some("Сохранено. Правила «Сплита» заменят списки этой папки, копия будет в data\\backups"),
        _ => None,
    };
    Ok((saved, warn))
}

/// Папки ещё нет, или она пустая: сюда можно ставить набор.
fn vacant(dir: &Path) -> bool {
    match std::fs::read_dir(dir) {
        Ok(mut files) => files.next().is_none(),
        Err(_) => !dir.exists(),
    }
}

/// Сохранить правила, игры, найденные стратегии и настройки одним файлом. → куда; None — человек передумал.
pub fn transfer_save() -> Res<Option<PathBuf>> {
    let parcel = transfer::gather(&zdir())?.text()?;
    let t = super::local_time();
    let name = format!("Пипо Алексей {:02}.{:02}.{}.json", t.2, t.1, t.0);
    let Some(path) = winutil::ask_file("Куда сохранить", Some(&name))? else { return Ok(None) };
    settings::write_text_atomic(&path, &parcel)?;
    Ok(Some(path))
}

/// Выбрать и прочитать такой файл. Ничего не меняет.
pub fn transfer_open() -> Res<Option<transfer::Parcel>> {
    guard()?;
    winutil::ask_file("Файл с другого компьютера", None)?.map(|p| transfer::read(&p)).transpose()
}

pub struct Transferred {
    pub split: (split::Snapshot, bool),
    pub status: zapret::Status,
    pub settings: settings::Settings,
    pub done: transfer::Unpacked,
}

/// Добавить содержимое файла к тому, что есть. Прежнее сохраняется таким же файлом в data\backups.
pub fn transfer_apply(p: &transfer::Parcel) -> Res<Transferred> {
    change()?;
    let z = zdir();
    let backup = settings::data_dir().join("backups").join(format!("before-transfer-{}.json", super::stamp()));
    settings::write_text_atomic(&backup, &transfer::gather(&z)?.text()?)?;
    let mut done = p.unpack(&z)?;
    let steps = [
        p.youtube_ws.as_ref().map(|m| ("режим YouTube WS", zapret::write_youtube_ws(&z, m))),
        // фильтр заодно собирает команду службы заново, уже с этим режимом
        p.game_filter.as_ref().map(|g| ("игровой фильтр", game_filter(&g.mode, &g.tcp, &g.udp).map(|_| ()))),
        p.ipset_mode.as_ref().map(|m| ("режим IPSet", ipset_mode(m).map(|_| ()))),
    ];
    done.trouble.extend(steps.into_iter().flatten().filter_map(|(what, r)| Some(format!("{what}: {}", r.err()?))));
    let settings = settings::update(|s| {
        if let Some(t) = &p.settings {
            t.put(s);
        }
    })?;
    logfile::info(&format!("Перенос из файла от {}: {done:?}", p.made));
    Ok(Transferred { split: split_changed()?, status: zapret::status(&z), settings, done })
}

/// Запускает ли Windows программу при входе.
pub fn autorun() -> bool {
    autorun::enabled()
}

pub fn autorun_set(on: bool) -> Res<bool> {
    need_admin()?;
    autorun::set(on)?;
    Ok(autorun::enabled())
}

/// Открыть страницу в браузере пользователя.
pub fn open_page(url: &str) {
    if url.starts_with("https://") {
        winutil::open_url(url);
    }
}

/// Показать журнал в Проводнике: его присылают, когда просят помочь.
pub fn show_log() {
    winutil::show_file(&logfile::path());
}

// ---------- запуск ----------

/// Программа запустилась: первая строка журнала — с чем; убрать exe прежней версии; папку перенесли — поправить пути у
/// службы и автозапуска.
pub fn on_start() {
    let s = status();
    let z = &s.zapret;
    let packs: Vec<String> = z.packs.iter().filter(|p| p.installed).map(|p| format!("{} {}", p.title, p.version.as_deref().unwrap_or("без версии"))).collect();
    logfile::info(&format!(
        "Пипо Алексей {VERSION}, Windows {}{}. Наборы: {}. Служба: {}, стратегия: {}, IPSet: {}, игровой фильтр: {}. VPN: {}",
        winutil::reg_get_string(true, r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", "CurrentBuild").unwrap_or_default(),
        if s.admin { "" } else { ", без прав администратора" },
        if packs.is_empty() { "нет".into() } else { packs.join(", ") },
        z.service.as_deref().unwrap_or("не установлена"),
        z.strategy.as_deref().unwrap_or("нет"),
        z.ipset_mode,
        z.game_filter.mode,
        if s.scene.opened_by_vpn() { "включён" } else if s.scene.vpn { "включён рабочий" } else { "нет" },
    ));
    selfupdate::clean_up();
    if s.admin {
        for r in [autorun::repair(), tgproxy::repair_autostart(), zapret::repair_moved(&zdir())] {
            if let Err(e) = r {
                logfile::add(jobs::Level::Warn, &e.0);
            }
        }
    }
}

/// Служба и «PIPO EVO N», сохранённые в 0.6.1 и раньше, просили фейки игр и Discord под именами, которых нет
/// в blobs.lua. true — служба исправлена и работает: до перезапуска она всё ещё без этих фейков.
pub fn repair_blob_names() -> Res<bool> {
    if change().is_err() {
        return Ok(false); // нет прав или идёт задача: исправим при запуске службы
    }
    zapret::repair_blob_names(&zdir()).map_err(no_game_bypass)
}

/// Прошлый запуск закрыли посреди подбора/обновления — вернуть службу и IPSet; настройки от схемы
/// с двумя движками — перенести. Обычной задачей: пока она идёт, другие задачи не стартуют.
pub fn recover_after_crash() {
    if !winutil::is_admin() {
        return;
    }
    let pending = suspend::pending();
    let legacy = settings::legacy_engine().is_some();
    if !(pending || legacy) {
        return;
    }
    let kind = if pending { Kind::Recover } else { Kind::Migrate };
    let _ = jobs::start(kind, move |j| {
        let log = |t: &str, l: jobs::Level| j.say_level(t, l);
        if pending {
            suspend::recover(&log);
        }
        if legacy {
            super::migrate::run(&log);
        }
        Ok(Output::Nothing)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Пока карточка связи запускает запрет, остальные кнопки ждут, где бы они ни были.
    #[test]
    fn others_wait_while_zapret_is_starting() {
        let waits = || guard().is_err_and(|e| e.0.contains("запускается запрет"));
        let covering = COVERING.write().unwrap();
        assert!(waits());
        drop(covering);
        assert!(!waits());
    }
}

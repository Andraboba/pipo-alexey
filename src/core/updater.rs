//! Проверка и установка обновлений наборов стратегий и TG WS Proxy с GitHub, обновление IPSet.
//! Ничего не скачивается без явного подтверждения пользователя.
//! КОНТРАКТ: сигнатуры общие; реализация переносится из app/updater.py.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::Value;

use super::jobs::{Job, Level};
use super::{net, selfupdate, settings, split, suspend, tgproxy, zapret, Error, Res};

pub const TG_REPO: &str = "Flowseal/tg-ws-proxy";
pub const IPSET_URL: &str =
    "https://raw.githubusercontent.com/Flowseal/zapret-discord-youtube/refs/heads/main/.service/ipset-service.txt";

/// Файлы, которые при обновлении запрета не трогаем: пользовательские списки, собранный нами ipset-all,
/// переключатели service.bat и выбранные в service.bat фейки.
pub const PRESERVE: [&str; 5] = [
    "lists/*-user.txt",
    "lists/ipset-all.txt",
    "lists/ipset-all.txt.backup",
    "utils/*.enabled",
    "bin/ACTIVE_*_UDP.bin",
];

const CACHE_TTL: f64 = 30.0 * 60.0;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct UpdateResult {
    pub from: Option<String>,
    pub to: String,
    pub backup: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Check {
    pub local: Option<String>,
    pub installed: bool,
    pub legacy: bool,
    pub dir: Option<String>,
    pub repo: Option<String>,
    pub latest: Option<String>,
    pub newer: bool,
    pub published: Option<String>,
    pub page: Option<String>,
    pub notes: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Updates {
    /// сама программа
    pub own: Check,
    pub zapret: Check,
    pub kinlay0: Check,
    pub tg: Check,
    pub checked_at: f64,
}

impl Updates {
    /// Что вышло для установленного: «Flowseal 2.1.0».
    pub fn news(&self) -> Vec<String> {
        let all = [("Пипо Алексей", &self.own), ("Flowseal", &self.zapret), ("kinlay0", &self.kinlay0), ("TG WS Proxy", &self.tg)];
        let new = all.into_iter().filter(|(_, c)| c.installed && c.newer);
        new.filter_map(|(name, c)| Some(format!("{name} {}", c.latest.as_deref()?.trim_start_matches('v')))).collect()
    }

    /// Проверить не вышло хотя бы одно.
    pub fn failed(&self) -> bool {
        [&self.own, &self.zapret, &self.kinlay0, &self.tg].iter().any(|c| c.error.is_some())
    }
}

// ---------- релизы GitHub ----------

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Asset {
    pub name: String,
    pub url: String,
    pub size: Option<u64>,
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Release {
    pub version: String,
    pub published: Option<String>,
    pub page: Option<String>,
    pub notes: String,
    pub assets: Vec<Asset>,
}

fn parse_release(data: &Value) -> Res<Release> {
    let s = |k: &str| data.get(k).and_then(Value::as_str).map(str::to_owned);
    let Some(version) = s("tag_name") else { crate::bail!("в ответе GitHub нет tag_name") };
    let mut assets = Vec::new();
    for a in data.get("assets").and_then(Value::as_array).into_iter().flatten() {
        let (Some(name), Some(url)) = (
            a.get("name").and_then(Value::as_str),
            a.get("browser_download_url").and_then(Value::as_str),
        ) else {
            crate::bail!("в ответе GitHub неполное описание файла релиза");
        };
        let digest = a.get("digest").and_then(Value::as_str).unwrap_or("");
        assets.push(Asset {
            name: name.into(),
            url: url.into(),
            size: a.get("size").and_then(Value::as_u64),
            sha256: digest.strip_prefix("sha256:").map(str::to_owned),
        });
    }
    Ok(Release {
        version,
        published: s("published_at"),
        page: s("html_url"),
        notes: s("body").unwrap_or_default().chars().take(4000).collect(),
        assets,
    })
}

pub fn latest_release(repo: &str) -> Res<Release> {
    let raw = net::http_get(&format!("https://api.github.com/repos/{repo}/releases/latest"), Duration::from_secs(15))?;
    parse_release(&serde_json::from_slice(&raw)?)
}

/// Маленький кеш: по записи на репозиторий (их четыре), живёт 30 минут.
static CACHE: Mutex<Vec<(String, f64, Release)>> = Mutex::new(Vec::new());

fn cache_lock() -> std::sync::MutexGuard<'static, Vec<(String, f64, Release)>> {
    CACHE.lock().unwrap_or_else(|e| e.into_inner())
}

fn cached_release(repo: &str, force: bool) -> Res<Release> {
    let now = super::now();
    {
        let mut c = cache_lock();
        c.retain(|(_, t, _)| now - t < CACHE_TTL);
        if !force {
            if let Some((_, _, r)) = c.iter().find(|(r, _, _)| r == repo) {
                return Ok(r.clone());
            }
        }
    }
    let rel = latest_release(repo)?;
    let mut c = cache_lock();
    c.retain(|(r, _, _)| r != repo);
    c.push((repo.to_owned(), super::now(), rel.clone()));
    Ok(rel)
}

fn forget(repo: &str) {
    cache_lock().retain(|(r, _, _)| r != repo);
}

// ---------- версии ----------

/// Все числа из строки версии: "v1.10.4" → [1, 10, 4]; без чисел — [0].
pub fn parse_version(v: Option<&str>) -> Vec<u64> {
    let mut out = Vec::new();
    let mut cur: Option<u64> = None;
    for c in v.unwrap_or("").chars() {
        match c.to_digit(10) {
            Some(d) => cur = Some(cur.unwrap_or(0).saturating_mul(10).saturating_add(d as u64)),
            None => out.extend(cur.take()),
        }
    }
    out.extend(cur);
    if out.is_empty() {
        out.push(0);
    }
    out
}

pub fn is_newer(remote: Option<&str>, local: Option<&str>) -> bool {
    let Some(remote) = remote.filter(|r| !r.is_empty()) else { return false };
    if local.is_none_or(str::is_empty) {
        return true;
    }
    let (mut a, mut b) = (parse_version(Some(remote)), parse_version(local));
    let n = a.len().max(b.len());
    a.resize(n, 0);
    b.resize(n, 0);
    a > b
}

// ---------- проверка ----------

/// наборы стратегий: id → (репозиторий, файл версии для запасной проверки, папка из настроек)
fn pack_info(pack: &str) -> Res<(&'static str, &'static str, PathBuf)> {
    match pack {
        "zapret" => Ok((zapret::FLOWSEAL_REPO, zapret::FLOWSEAL_VERSION_URL, settings::zapret_dir())),
        "kinlay0" => Ok((zapret::KINLAY_REPO, zapret::KINLAY_VERSION_URL, settings::kinlay0_dir())),
        _ => crate::bail!("неизвестный набор стратегий: {pack}"),
    }
}

fn check_pack(pack: &str, force: bool) -> Check {
    let (repo, version_url, zdir) = match pack_info(pack) {
        Ok(v) => v,
        Err(e) => return Check { error: Some(e.0), ..Default::default() },
    };
    let local = zapret::local_version(&zdir);
    let legacy = zapret::is_legacy(&zdir);
    let base = Check {
        installed: zapret::winws_exe(&zdir).is_file(),
        legacy,
        dir: Some(zdir.display().to_string()),
        repo: Some(repo.into()),
        local: local.clone(),
        ..Default::default()
    };
    match cached_release(repo, force) {
        Ok(rel) => Check {
            newer: legacy || is_newer(Some(&rel.version), local.as_deref()),
            latest: Some(rel.version),
            published: rel.published,
            page: rel.page,
            notes: Some(rel.notes),
            ..base
        },
        // запасной путь — тот же файл, что читает service.bat
        Err(e) => match net::http_get_text(version_url, Duration::from_secs(8)) {
            Ok(v) => {
                let v = v.trim().to_owned();
                Check { newer: legacy || is_newer(Some(&v), local.as_deref()), latest: Some(v), ..base }
            }
            Err(_) => Check { error: Some(format!("не удалось проверить: {e}")), ..base },
        },
    }
}

/// Версии программы, обоих наборов и TG WS Proxy. Кеш релизов 30 минут; force — мимо кеша.
pub fn check(force: bool) -> Updates {
    let exe = tgproxy::find_exe();
    let tg = check_exe(TG_REPO, exe.is_some(), tgproxy::local_version(exe.as_deref()), force);
    Updates {
        own: check_exe(selfupdate::REPO, true, Some(selfupdate::VERSION.into()), force),
        zapret: check_pack("zapret", force),
        kinlay0: check_pack("kinlay0", force),
        tg,
        checked_at: super::now(),
    }
}

/// Программа из одного exe.
fn check_exe(repo: &str, installed: bool, local: Option<String>, force: bool) -> Check {
    let base = Check { local, installed, repo: Some(repo.into()), ..Default::default() };
    match cached_release(repo, force) {
        Ok(rel) => Check {
            newer: installed && is_newer(Some(&rel.version), base.local.as_deref()),
            latest: Some(rel.version),
            published: rel.published,
            page: rel.page,
            notes: Some(rel.notes),
            ..base
        },
        Err(e) => Check { error: Some(format!("не удалось проверить: {e}")), ..base },
    }
}

/// Поставить новую версию самой программы. expected — та, которую видел пользователь.
pub fn update_program(job: &Job, expected: Option<&str>) -> Res<UpdateResult> {
    let rel = cached_release(selfupdate::REPO, true)?;
    if expected.is_some_and(|e| !e.is_empty() && e != rel.version) {
        crate::bail!("на GitHub уже другая версия ({}), проверьте обновления ещё раз", rel.version);
    }
    selfupdate::install(job, &rel)
}

// ---------- файлы релиза ----------

/// fnmatch для простых шаблонов: * — любая последовательность (и через /), ? — один знак.
fn fnmatch(name: &str, pat: &str) -> bool {
    let n: Vec<char> = name.chars().collect();
    let p: Vec<char> = pat.chars().collect();
    let (mut i, mut j) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while i < n.len() {
        if j < p.len() && (p[j] == '?' || p[j] == n[i]) {
            i += 1;
            j += 1;
        } else if j < p.len() && p[j] == '*' {
            star = Some((j, i));
            j += 1;
        } else if let Some((sj, si)) = star {
            j = sj + 1;
            i = si + 1;
            star = Some((sj, si + 1));
        } else {
            return false;
        }
    }
    p[j..].iter().all(|&c| c == '*')
}

/// Пользовательский ли файл (как fnmatch на Windows: без учёта регистра, / и \ одинаковы).
pub fn is_preserved(rel: &str) -> bool {
    let rel = rel.replace('\\', "/").to_lowercase();
    PRESERVE.iter().any(|p| fnmatch(&rel, &p.to_lowercase()))
}

/// Распаковка с защитой от путей ../ и абсолютных; возвращает корневую папку релиза.
pub fn safe_extract(zip_path: &Path, dest: &Path, exe: &str) -> Res<PathBuf> {
    if dest.exists() {
        std::fs::remove_dir_all(dest)?;
    }
    std::fs::create_dir_all(dest)?;
    let f = std::fs::File::open(zip_path)?;
    let mut z = zip::ZipArchive::new(io::BufReader::new(f)).map_err(|e| Error(format!("битый архив: {e}")))?;
    let mut rels: Vec<Vec<String>> = Vec::with_capacity(z.len());
    for i in 0..z.len() {
        let entry = z.by_index_raw(i).map_err(|e| Error(format!("битый архив: {e}")))?;
        let name = entry.name().replace('\\', "/");
        let parts: Vec<String> = name.split('/').filter(|p| !p.is_empty() && *p != ".").map(str::to_owned).collect();
        if name.starts_with('/') || parts.iter().any(|p| p == "..") || parts.first().is_some_and(|p| p.contains(':')) {
            crate::bail!("подозрительный путь в архиве: {}", entry.name());
        }
        rels.push(parts);
    }
    for (i, parts) in rels.iter().enumerate() {
        if parts.is_empty() {
            continue;
        }
        let target = parts.iter().fold(dest.to_path_buf(), |p, s| p.join(s));
        let mut entry = z.by_index(i).map_err(|e| Error(format!("битый архив: {e}")))?;
        if entry.is_dir() {
            std::fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(d) = target.parent() {
            std::fs::create_dir_all(d)?;
        }
        let mut out = std::fs::File::create(&target)?;
        io::copy(&mut entry, &mut out)?;
    }
    let entries: Vec<PathBuf> = std::fs::read_dir(dest)?.filter_map(|e| e.ok().map(|e| e.path())).collect();
    let root = if entries.len() == 1 && entries[0].is_dir() { entries[0].clone() } else { dest.to_path_buf() };
    if !root.join("service.bat").is_file() || !root.join("bin").join(exe).is_file() {
        crate::bail!("в архиве нет service.bat / bin/{exe} — это не похоже на релиз этой сборки запрета");
    }
    Ok(root)
}

fn walk(dir: &Path, prefix: &str, out: &mut Vec<String>) -> io::Result<()> {
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        let name = e.file_name().to_string_lossy().into_owned();
        let rel = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
        let ft = e.file_type()?;
        if ft.is_dir() {
            walk(&e.path(), &rel, out)?;
        } else if ft.is_file() {
            out.push(rel);
        }
    }
    Ok(())
}

/// (копируем, пропускаем как пользовательские) — относительные пути с '/'.
pub fn plan_files(new_root: &Path) -> Res<(Vec<String>, Vec<String>)> {
    let mut all = Vec::new();
    walk(new_root, "", &mut all)?;
    all.sort_by_cached_key(|r| r.to_lowercase());
    Ok(all.into_iter().partition(|r| !is_preserved(r)))
}

fn rel_path(root: &Path, rel: &str) -> PathBuf {
    rel.split('/').filter(|p| !p.is_empty()).fold(root.to_path_buf(), |p, s| p.join(s))
}

fn zip_options() -> zip::write::SimpleFileOptions {
    zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .compression_level(Some(6))
}

fn zip_err(e: zip::result::ZipError) -> Error {
    Error(format!("бэкап: {e}"))
}

/// Дописать файлы zdir/rel в архив (новый или существующий).
fn zip_files(backup_zip: &Path, zdir: &Path, rels: &[String], append: bool) -> Res<()> {
    if let Some(d) = backup_zip.parent() {
        std::fs::create_dir_all(d)?;
    }
    let mut w = if append {
        let f = std::fs::OpenOptions::new().read(true).write(true).open(backup_zip)?;
        zip::ZipWriter::new_append(f).map_err(zip_err)?
    } else {
        zip::ZipWriter::new(std::fs::File::create(backup_zip)?)
    };
    for rel in rels {
        let src = rel_path(zdir, rel);
        if !src.is_file() {
            continue;
        }
        w.start_file(rel.as_str(), zip_options()).map_err(zip_err)?;
        let mut f = std::fs::File::open(&src)?;
        io::copy(&mut f, &mut w)?;
    }
    w.finish().map_err(zip_err)?;
    Ok(())
}

/// Вернуть файлы из бэкапа в zdir.
fn unzip_into(backup_zip: &Path, zdir: &Path) -> Res<()> {
    let f = std::fs::File::open(backup_zip)?;
    let mut z = zip::ZipArchive::new(io::BufReader::new(f)).map_err(zip_err)?;
    for i in 0..z.len() {
        let mut e = z.by_index(i).map_err(zip_err)?;
        let Some(rel) = e.enclosed_name() else { continue };
        let target = zdir.join(rel);
        if e.is_dir() {
            std::fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(d) = target.parent() {
            std::fs::create_dir_all(d)?;
        }
        let mut out = std::fs::File::create(&target)?;
        io::copy(&mut e, &mut out)?;
    }
    Ok(())
}

/// Копирует файлы релиза поверх zdir. Перезаписываемые файлы сначала уходят в backup_zip;
/// при любой ошибке всё возвращается как было.
pub fn install_files(new_root: &Path, zdir: &Path, files: &[String], backup_zip: &Path, job: Option<&Job>) -> Res<()> {
    install_files_with(new_root, zdir, files, backup_zip, job, &|src, dst| std::fs::copy(src, dst).map(|_| ()))
}

fn install_files_with(
    new_root: &Path,
    zdir: &Path,
    files: &[String],
    backup_zip: &Path,
    job: Option<&Job>,
    copy: &dyn Fn(&Path, &Path) -> io::Result<()>,
) -> Res<()> {
    zip_files(backup_zip, zdir, files, false)?;
    let mut created: Vec<PathBuf> = Vec::new();
    let res = (|| -> Res<()> {
        for rel in files {
            let target = rel_path(zdir, rel);
            if !target.exists() {
                created.push(target.clone());
            }
            if let Some(d) = target.parent() {
                std::fs::create_dir_all(d)?;
            }
            let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let tmp = target.with_file_name(format!("{name}.pipo-new"));
            if let Err(e) = copy(&rel_path(new_root, rel), &tmp).and_then(|_| std::fs::rename(&tmp, &target)) {
                let _ = std::fs::remove_file(&tmp);
                return Err(e.into());
            }
        }
        Ok(())
    })();
    if res.is_err() {
        if let Some(j) = job {
            j.say_level("Откат: возвращаю прежние файлы", Level::Warn);
        }
        let back = unzip_into(backup_zip, zdir);
        for p in &created {
            let _ = std::fs::remove_file(p);
        }
        if let (Err(orig), Err(b)) = (&res, back) {
            crate::bail!("{orig}; откат не удался: {b}");
        }
    }
    res
}

/// После перехода Flowseal на zapret2 убрать остатки zapret 1: .bat с winws.exe, которых нет
/// в новом релизе, и bin/winws.exe. Копии — в тот же бэкап.
fn drop_legacy(zdir: &Path, new_root: &Path, backup_zip: &Path, job: &Job) -> Res<()> {
    let bats = |dir: &Path| -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.to_lowercase().ends_with(".bat"))
            .collect();
        v.sort();
        v
    };
    let new_bats: Vec<String> = bats(new_root).iter().map(|n| n.to_lowercase()).collect();
    let mut old: Vec<String> = Vec::new();
    for name in bats(zdir) {
        let low_name = name.to_lowercase();
        if low_name.starts_with("service") || new_bats.contains(&low_name) {
            continue;
        }
        let Ok(text) = settings::read_text(&zdir.join(&name)) else { continue };
        let low = text.to_lowercase();
        if low.contains(zapret::LEGACY_EXE) && !low.contains(zapret::WINWS_EXE) {
            old.push(name);
        }
    }
    if zdir.join("bin").join(zapret::LEGACY_EXE).is_file() {
        old.push(format!("bin/{}", zapret::LEGACY_EXE));
    }
    if old.is_empty() {
        return Ok(());
    }
    zip_files(backup_zip, zdir, &old, backup_zip.is_file())?;
    for rel in &old {
        let _ = std::fs::remove_file(rel_path(zdir, rel));
    }
    job.say(format!("Убраны остатки zapret 1 (их копии — в бэкапе): {}", old.join(", ")));
    Ok(())
}

/// Файлы, которые в dst уже есть, не трогает.
fn copy_missing(src: &Path, dst: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for e in std::fs::read_dir(src)? {
        let e = e?;
        let to = dst.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_missing(&e.path(), &to)?;
        } else if !to.exists() {
            std::fs::copy(e.path(), &to)?;
        }
    }
    Ok(())
}

/// Набор kinlay0 берёт списки из основной папки: если основной ещё нет — кладём туда стартовые. true — положили.
fn seed_lists(src: &Path, zdir: &Path, job: &Job) -> Res<bool> {
    if split::need_lists(zdir).is_ok() || !src.join("lists").is_dir() {
        return Ok(false);
    }
    copy_missing(&src.join("lists"), &zdir.join("lists"))?;
    job.say(format!("Основной папки запрета ещё нет — положил стартовые списки в {}", zdir.join("lists").display()));
    Ok(true)
}

/// Набор поставлен: наложить «Сплит» на новые списки основной папки. Он же заводит *-user.txt: в релизах их нет, а
/// winws2 без них не запустится.
fn apply_split(job: &Job, pack: &str, new_root: &Path, main: &Path, apply: &dyn Fn(&Path) -> Res<()>) -> Res<()> {
    if pack != "zapret" && !seed_lists(new_root, main, job)? {
        return Ok(()); // новых списков не появилось
    }
    match apply(main) {
        Ok(()) => job.say("Сплит-правила и игровые профили применены"),
        Err(e) => job.warn(format!("Не удалось применить сплит-правила: {e}")),
    }
    Ok(())
}

// ---------- обновление набора стратегий ----------

/// pack: "zapret" (Flowseal) | "kinlay0". expected — версия, которую видел пользователь.
pub fn update_pack(job: &Job, pack: &str, expected: Option<&str>) -> Res<UpdateResult> {
    let (repo, _, zdir) = pack_info(pack)?;
    let main = settings::zapret_dir();
    if pack != "zapret" && zapret::kinlay0_dir(&main).is_none() {
        crate::bail!("папка kinlay0 совпадает с основной папкой запрета — укажите для него отдельную в «Настройках»");
    }
    let old = zapret::local_version(&zdir);
    let rel = cached_release(repo, true)?;
    let ver = rel.version.clone();
    if expected.is_some_and(|e| !e.is_empty() && e != ver) {
        crate::bail!("на GitHub уже другая версия ({ver}), проверьте обновления ещё раз");
    }
    let Some(asset) = rel.assets.iter().find(|a| a.name.to_lowercase().ends_with(".zip")) else {
        crate::bail!("в релизе нет .zip");
    };
    job.say(format!("Скачиваю {}", asset.name));
    let dl = settings::data_dir().join("downloads");
    let zip_path = net::download(&asset.url, &dl.join(&asset.name), asset.sha256.as_deref(), Some(job))?;
    let extract_dir = dl.join(format!("{pack}-{ver}"));
    let new_root = safe_extract(&zip_path, &extract_dir, zapret::WINWS_EXE).inspect_err(|_| {
        let _ = std::fs::remove_dir_all(&extract_dir);
    })?;
    let backup = settings::data_dir()
        .join("backups")
        .join(format!("{pack}-{}-{}.zip", old.as_deref().unwrap_or("unknown"), super::stamp()));
    let res = install_pack(job, pack, &zdir, &main, &new_root, &backup, old.as_deref(), &ver);
    let _ = std::fs::remove_dir_all(&extract_dir);
    res?;
    forget(repo);
    job.say_level(format!("Готово: {} → {ver}", old.as_deref().unwrap_or("—")), Level::Ok);
    Ok(UpdateResult { from: old, to: ver, backup: Some(backup.display().to_string()) })
}

#[allow(clippy::too_many_arguments)]
fn install_pack(
    job: &Job,
    pack: &str,
    zdir: &Path,
    main: &Path,
    new_root: &Path,
    backup: &Path,
    old: Option<&str>,
    ver: &str,
) -> Res<()> {
    let (copy, keep) = plan_files(new_root)?;
    // первая установка: «ваших» файлов ещё нет — кладём стартовые из релиза
    let (fresh, keep): (Vec<String>, Vec<String>) = keep.into_iter().partition(|k| !rel_path(zdir, k).exists());
    let copy: Vec<String> = copy.into_iter().chain(fresh).collect();
    job.say(format!(
        "Файлов к установке: {}; сохраняю ваши: {}",
        copy.len(),
        if keep.is_empty() { "—".to_owned() } else { keep.join(", ") }
    ));
    let strategy = zapret::installed_strategy(main);
    job.say("Останавливаю запрет и драйвер WinDivert");
    let log = job.logger();
    // что бы ни случилось с файлами, запрет вернётся в прежнее состояние
    suspend::suspended(main, &log, None, true, |was| {
        install_files(new_root, zdir, &copy, backup, Some(job))?;
        settings::write_text_atomic(&zdir.join("version.txt"), ver)?;
        if pack == "zapret" {
            drop_legacy(zdir, new_root, backup, job)?;
        }
        job.say(format!(
            "Файлы {} в {}{}",
            if old.is_some() { "обновлены" } else { "установлены" },
            zdir.display(),
            if old.is_some() { format!(", бэкап прежних: {}", backup.display()) } else { String::new() }
        ));
        apply_split(job, pack, new_root, main, &|z| split::apply(z, None, None, true).map(|_| ()))?;
        if let (Some(_), Some(strategy)) = (&was.service, &strategy) {
            if zapret::installed_strategy_exists(main) {
                zapret::reconfigure_service(main)?;
                job.say(format!("Служба перенастроена на стратегию «{strategy}»"));
                if let Some(why) = zapret::status(main).youtube_ws_problem {
                    job.warn(why);
                }
            } else {
                job.warn(format!("Стратегии «{strategy}» нет в новой версии — выберите другую на «Пульте»"));
            }
        }
        Ok(())
    })
}

// ---------- IPSet ----------

/// Число подсетей нового базового IPSet.
pub fn update_ipset(job: &Job, zdir: &Path) -> Res<usize> {
    split::need_lists(zdir)?;
    job.say("Скачиваю актуальный IPSet из репозитория Flowseal");
    let text = net::http_get_text(IPSET_URL, Duration::from_secs(20))?;
    let (nets, bad) = split::parse_networks(&text);
    if nets.len() < 100 {
        crate::bail!("список подозрительно короткий ({} строк) — не применяю", nets.len());
    }
    let old = split::read_list(&split::base_file());
    split::set_base(&nets)?;
    job.say(format!(
        "Базовый IPSet: {} подсетей, {}{}",
        nets.len(),
        split::changes(&old, &nets),
        if bad.is_empty() { String::new() } else { format!(", пропущено строк: {}", bad.len()) }
    ));
    let st = split::load(zdir)?;
    let mut geo: Vec<&str> = st.rules.iter().filter(|r| r.kind == "geo").map(|r| r.value.as_str()).collect();
    geo.sort();
    geo.dedup();
    for cc in geo {
        let old = split::geo_networks(cc);
        match split::fetch_geo(cc) {
            Ok(n) => job.say(format!("GeoIP {cc}: {} подсетей, {}", n.len(), split::changes(&old, &n))),
            Err(e) => job.warn(e.0),
        }
    }
    let programs = zapret::status(zdir).programs_problem.is_none();
    for p in &st.profiles {
        for asn in &p.asns {
            let old = split::asn_networks(*asn);
            match split::fetch_asn(*asn) {
                Ok(n) => job.say(format!("{}: AS{asn} — {} префиксов, {}", p.name, n.len(), split::changes(&old, &n))),
                Err(e) => job.warn(e.0),
            }
        }
        if let Some(d) = super::presets::drift(p, &split::profile_file_networks(zdir, p), programs) {
            job.warn(format!("{}: в каталоге новый список игры ({}) — нажмите «Обновить» в её карточке во вкладке «Игры»", p.name, d.summary));
        }
    }
    let written = split::apply(zdir, None, None, true)?;
    job.say_level(
        format!("Обновлено: {}", if written.is_empty() { "ничего не изменилось".to_owned() } else { written.join(", ") }),
        Level::Ok,
    );
    Ok(nets.len())
}

// ---------- TG WS Proxy ----------

/// Windows на ARM64 — даже если мы сами запущены в эмуляции x64.
fn is_arm64() -> bool {
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows_sys::Win32::System::SystemInformation::{
        GetNativeSystemInfo, IMAGE_FILE_MACHINE_ARM64, PROCESSOR_ARCHITECTURE_ARM64, SYSTEM_INFO,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // IsWow64Process2 есть с Windows 10 1709 — ищем по имени, чтобы exe запускался и без неё
    type IsWow64Process2 = unsafe extern "system" fn(HANDLE, *mut u16, *mut u16) -> i32;
    unsafe {
        let k32: Vec<u16> = "kernel32.dll\0".encode_utf16().collect();
        let m = GetModuleHandleW(k32.as_ptr());
        if !m.is_null() {
            if let Some(f) = GetProcAddress(m, c"IsWow64Process2".as_ptr().cast()) {
                let f: IsWow64Process2 = std::mem::transmute(f);
                let (mut process, mut native) = (0u16, 0u16);
                if f(GetCurrentProcess(), &mut process, &mut native) != 0 {
                    return native == IMAGE_FILE_MACHINE_ARM64;
                }
            }
        }
        let mut si: SYSTEM_INFO = std::mem::zeroed();
        GetNativeSystemInfo(&mut si);
        si.Anonymous.Anonymous.wProcessorArchitecture == PROCESSOR_ARCHITECTURE_ARM64
    }
}

pub fn tg_asset_name() -> &'static str {
    if is_arm64() { "TgWsProxy_windows_arm64.exe" } else { "TgWsProxy_windows.exe" }
}

pub fn update_tg(job: &Job, expected: Option<&str>) -> Res<UpdateResult> {
    let exe = match tgproxy::find_exe() {
        Some(e) => e,
        None => {
            let e = PathBuf::from(settings::load().zapret_dir).join(tgproxy::EXE_NAME);
            job.say(format!("TG WS Proxy не найден, установлю в {}", e.display()));
            e
        }
    };
    let old = if exe.exists() { tgproxy::local_version(Some(&exe)) } else { None };
    let rel = cached_release(TG_REPO, true)?;
    let ver = rel.version.clone();
    if expected.is_some_and(|e| !e.is_empty() && e != ver) {
        crate::bail!("на GitHub уже другая версия ({ver}), проверьте обновления ещё раз");
    }
    let name = tg_asset_name();
    let Some(asset) = rel.assets.iter().find(|a| a.name == name) else { crate::bail!("в релизе нет {name}") };
    job.say(format!("Скачиваю {name}"));
    let new = net::download(&asset.url, &settings::data_dir().join("downloads").join(name), asset.sha256.as_deref(), Some(job))?;

    let was_running = tgproxy::running(Some(&exe));
    if was_running {
        job.say("Останавливаю TG WS Proxy");
        tgproxy::stop(Some(&exe));
        for _ in 0..20 {
            if !tgproxy::running(Some(&exe)) {
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    let exe_name = exe.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = exe.with_file_name(format!("{exe_name}.pipo-new"));
    let res = (|| -> Res<Option<PathBuf>> {
        let mut backup = None;
        if exe.exists() {
            let b = settings::data_dir()
                .join("backups")
                .join(format!("TgWsProxy-{}-{}.exe", old.as_deref().unwrap_or("unknown"), super::stamp()));
            if let Some(d) = b.parent() {
                std::fs::create_dir_all(d)?;
            }
            std::fs::copy(&exe, &b)?;
            backup = Some(b);
        }
        if let Some(d) = exe.parent() {
            std::fs::create_dir_all(d)?;
        }
        std::fs::copy(&new, &tmp)?;
        std::fs::rename(&tmp, &exe)?;
        tgproxy::write_version(&exe, &ver)?;
        let _ = std::fs::remove_file(&new);
        job.say(format!(
            "Установлено: {} → {ver}{}",
            old.as_deref().unwrap_or("—"),
            backup.as_ref().map(|b| format!(", бэкап: {}", b.display())).unwrap_or_default()
        ));
        Ok(backup)
    })();
    let _ = std::fs::remove_file(&tmp);
    if was_running {
        // даже если exe был занят и замена не удалась — прокси не оставляем выключенным
        match tgproxy::start(&exe) {
            Ok(()) => job.say("TG WS Proxy снова запущен"),
            Err(e) => job.error(format!("Не удалось запустить TG WS Proxy: {e}")),
        }
    }
    let backup = res?;
    forget(TG_REPO);
    job.say_level("Готово", Level::Ok);
    Ok(UpdateResult { from: old, to: ver, backup: backup.map(|b| b.display().to_string()) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    use crate::core::jobs::Kind;

    #[test]
    fn news_are_about_what_is_installed() {
        let c = |installed, newer, latest: &str| Check { installed, newer, latest: Some(latest.into()), ..Default::default() };
        let u = Updates { own: c(true, true, "v0.8.0"), zapret: c(true, false, "2.0.0"), kinlay0: c(false, true, "1.2.1"), tg: c(true, true, "v1.8"), checked_at: 0.0 };
        assert_eq!(u.news(), ["Пипо Алексей 0.8.0", "TG WS Proxy 1.8"]);
        assert!(!u.failed() && Updates { tg: Check { error: Some("нет сети".into()), ..Default::default() }, ..u }.failed());
    }

    struct Tmp(PathBuf);

    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn tmp() -> Tmp {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!("pipo-upd-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Tmp(d)
    }

    fn write(p: &Path, data: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, data).unwrap();
    }

    const BAT: &str = "@echo off\r\nstart \"zapret: %~n0\" /min \"%BIN%winws2.exe\" --wf-tcp=80,443 ^\r\n--filter-tcp=443\r\n";

    /// Текущая установка запрета: старый winws2.exe, пользовательский список, выключенная проверка обновлений.
    fn make_zdir(root: &Path) -> PathBuf {
        let z = root.join("Zapret");
        write(&z.join("bin").join("winws2.exe"), "old-winws");
        write(&z.join("service.bat"), "set \"LOCAL_VERSION=1.10.0\"\n");
        write(&z.join("general.bat"), BAT);
        write(&z.join("lists").join("list-general-user.txt"), "my-blocked.org\n");
        write(&z.join("lists").join("ipset-all.txt"), "10.0.0.0/8\n");
        z
    }

    fn make_release(root: &Path, name: &str) -> PathBuf {
        let rel = root.join(name).join("zapret-discord-youtube-1.11.0");
        write(&rel.join("bin").join("winws2.exe"), "new-winws");
        write(&rel.join("service.bat"), "set \"LOCAL_VERSION=1.11.0\"\n");
        write(&rel.join("general (NEW).bat"), BAT);
        write(&rel.join("lists").join("ipset-all.txt"), &format!("{}\n", zapret::PLACEHOLDER_IP));
        write(&rel.join("lists").join("ipset-all.txt.backup"), "1.0.0.0/24\n");
        write(&rel.join("lists").join("list-general.txt"), "new.example\n");
        write(&rel.join("utils").join("check_updates.enabled"), "ENABLED\n");
        rel
    }

    fn read(p: &Path) -> String {
        std::fs::read_to_string(p).unwrap()
    }

    #[test]
    fn versions() {
        assert!(is_newer(Some("1.10.5"), Some("1.10.4")));
        assert!(is_newer(Some("v1.12.0"), Some("v1.11.4")));
        assert!(is_newer(Some("1.11"), Some("1.10.9")));
        assert!(!is_newer(Some("1.10.4"), Some("1.10.4")));
        assert!(!is_newer(Some("1.10.4"), Some("1.10.10")));
        assert!(!is_newer(Some("1.10.4.0"), Some("1.10.4")));
        assert!(is_newer(Some("1.0"), None));
        assert!(!is_newer(None, Some("1.0")));
        assert_eq!(parse_version(Some("beta")), vec![0]);
        assert_eq!(parse_version(Some("v2.0b3")), vec![2, 0, 3]);
    }

    #[test]
    fn preserve_patterns() {
        for p in ["lists/list-general-user.txt", "LISTS/ipset-exclude-user.txt", "lists/ipset-all.txt", "utils/check_updates.enabled", "bin/active_x_udp.bin", "lists\\ipset-all.txt.backup"] {
            assert!(is_preserved(p), "{p}");
        }
        for p in ["lists/list-general.txt", "bin/winws2.exe", "utils/x.enabled.bak", "lists/ipset-all.txt.old"] {
            assert!(!is_preserved(p), "{p}");
        }
        assert!(fnmatch("abc", "a*c") && fnmatch("ac", "a*c") && fnmatch("a/b/c", "a*c") && !fnmatch("ab", "a*c"));
        assert!(fnmatch("abc", "a?c") && !fnmatch("abbc", "a?c") && fnmatch("", "*"));
    }

    #[test]
    fn plan_preserves_user_files() {
        let t = tmp();
        let (copy, keep) = plan_files(&make_release(&t.0, "r")).unwrap();
        assert!(copy.contains(&"bin/winws2.exe".to_owned()));
        assert!(copy.contains(&"lists/list-general.txt".to_owned()));
        let mut keep = keep;
        keep.sort();
        assert_eq!(keep, ["lists/ipset-all.txt", "lists/ipset-all.txt.backup", "utils/check_updates.enabled"]);
    }

    #[test]
    fn install_and_rollback() {
        let t = tmp();
        let z = make_zdir(&t.0);
        let rel = make_release(&t.0, "r1");
        let (copy, _) = plan_files(&rel).unwrap();
        let before_user = read(&z.join("lists").join("list-general-user.txt"));
        install_files(&rel, &z, &copy, &t.0.join("b1.zip"), None).unwrap();
        assert_eq!(read(&z.join("bin").join("winws2.exe")), "new-winws");
        assert!(read(&z.join("service.bat")).contains("1.11.0"));
        assert_eq!(read(&z.join("lists").join("list-general-user.txt")), before_user);
        assert_eq!(read(&z.join("lists").join("ipset-all.txt")), "10.0.0.0/8\n");
        assert!(!z.join("utils").join("check_updates.enabled").exists()); // пользователь его выключал
        assert!(!z.join("bin").join("winws2.exe.pipo-new").exists());

        // ошибка посреди копирования -> всё возвращается
        let rel2 = make_release(&t.0, "r2");
        write(&rel2.join("bin").join("winws2.exe"), "newer");
        let flaky = |src: &Path, dst: &Path| -> io::Result<()> {
            if src.ends_with("service.bat") {
                return Err(io::Error::other("диск отвалился"));
            }
            std::fs::copy(src, dst).map(|_| ())
        };
        let job = Job::detached(Kind::Zapret);
        let e = install_files_with(&rel2, &z, &copy, &t.0.join("b2.zip"), Some(&job), &flaky).unwrap_err();
        assert!(e.0.contains("диск отвалился"));
        assert_eq!(read(&z.join("bin").join("winws2.exe")), "new-winws");
        assert!(job.lock().log.iter().any(|l| l.text.contains("Откат")));
    }

    #[test]
    fn install_rollback_removes_new_files() {
        let t = tmp();
        let z = make_zdir(&t.0);
        let rel = make_release(&t.0, "r");
        let (copy, _) = plan_files(&rel).unwrap();
        let boom = |src: &Path, dst: &Path| -> io::Result<()> {
            if src.to_string_lossy().contains("winws") {
                return Err(io::Error::other("x"));
            }
            std::fs::copy(src, dst).map(|_| ())
        };
        assert!(install_files_with(&rel, &z, &copy, &t.0.join("b.zip"), None, &boom).is_err());
        assert!(!z.join("general (NEW).bat").exists());
        assert_eq!(read(&z.join("bin").join("winws2.exe")), "old-winws");
        assert!(read(&z.join("service.bat")).contains("1.10.0"));
    }

    fn release_zip(path: &Path, files: &[(&str, &str)]) {
        let mut w = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        for (name, text) in files {
            w.start_file(*name, zip_options()).unwrap();
            w.write_all(text.as_bytes()).unwrap();
        }
        w.finish().unwrap();
    }

    #[test]
    fn safe_extract_checks() {
        let t = tmp();
        let good = t.0.join("good.zip");
        release_zip(&good, &[
            ("zapret-discord-youtube-1.11.0/service.bat", "x"),
            ("zapret-discord-youtube-1.11.0/bin/winws2.exe", "x"),
            ("zapret-discord-youtube-1.11.0/lists/list-general.txt", "a\n"),
        ]);
        let root = safe_extract(&good, &t.0.join("x"), zapret::WINWS_EXE).unwrap();
        assert!(root.join("bin").join("winws2.exe").is_file());
        assert!(root.ends_with("zapret-discord-youtube-1.11.0"));

        let flat = t.0.join("flat.zip");
        release_zip(&flat, &[("service.bat", "x"), ("bin/winws2.exe", "x")]);
        assert!(safe_extract(&flat, &t.0.join("f"), "winws2.exe").unwrap().join("bin").join("winws2.exe").is_file());
        assert!(safe_extract(&flat, &t.0.join("g"), "winws.exe").is_err());

        for evil in ["../../evil.txt", "/abs.txt", "C:/x.txt", "a\\..\\..\\b.txt"] {
            let p = t.0.join("evil.zip");
            release_zip(&p, &[(evil, "x")]);
            let e = safe_extract(&p, &t.0.join("y"), "winws2.exe").unwrap_err();
            assert!(e.0.contains("подозрительный путь"), "{evil}: {e}");
        }
        assert!(!t.0.join("evil.txt").exists());
    }

    #[test]
    fn legacy_leftovers_go_to_backup() {
        let t = tmp();
        let z = make_zdir(&t.0);
        std::fs::rename(z.join("bin").join("winws2.exe"), z.join("bin").join("winws.exe")).unwrap();
        let old = BAT.replace("winws2.exe", "winws.exe");
        for f in ["general.bat", "general (ALT).bat", "general (MY OLD).bat"] {
            write(&z.join(f), &old);
        }
        let rel = t.0.join("rel");
        write(&rel.join("general.bat"), BAT);
        write(&rel.join("general (SIMPLE FAKE).bat"), BAT);
        let backup = t.0.join("backups").join("zapret-x.zip");
        zip_files(&backup, &z, &["general.bat".to_owned()], false).unwrap();
        let job = Job::detached(Kind::Zapret);
        drop_legacy(&z, &rel, &backup, &job).unwrap();
        assert!(!z.join("bin").join("winws.exe").exists());
        assert!(!z.join("general (ALT).bat").exists()); // стратегии zapret 1 убраны
        assert!(!z.join("general (MY OLD).bat").exists());
        assert!(z.join("general.bat").exists()); // есть в релизе — его перепишет установка
        let mut a = zip::ZipArchive::new(std::fs::File::open(&backup).unwrap()).unwrap();
        let names: Vec<String> = a.file_names().map(str::to_owned).collect();
        for n in ["general.bat", "bin/winws.exe", "general (MY OLD).bat", "general (ALT).bat"] {
            assert!(names.contains(&n.to_owned()), "{n}: {names:?}");
        }
        let mut s = String::new();
        io::Read::read_to_string(&mut a.by_name("bin/winws.exe").unwrap(), &mut s).unwrap();
        assert_eq!(s, "old-winws");
        assert!(job.lock().log.iter().any(|l| l.text.starts_with("Убраны остатки zapret 1")));
    }

    #[test]
    fn seed_lists_only_when_main_missing() {
        let t = tmp();
        let rel = make_release(&t.0, "r");
        let main = t.0.join("Main");
        let job = Job::detached(Kind::Kinlay0);
        seed_lists(&rel, &main, &job).unwrap();
        assert_eq!(read(&main.join("lists").join("list-general.txt")), "new.example\n");
        write(&rel.join("lists").join("list-general.txt"), "changed\n");
        std::fs::remove_file(zapret::ipset_all(&main)).unwrap(); // без него запрет остаётся запретом
        seed_lists(&rel, &main, &job).unwrap(); // основная уже есть — не трогаем
        assert_eq!(read(&main.join("lists").join("list-general.txt")), "new.example\n");
    }

    #[test]
    fn first_kinlay0_install_makes_user_lists() {
        let t = tmp();
        let (rel, main) = (make_release(&t.0, "r"), t.0.join("Main"));
        write(&main.join("lists").join("list-general-user.txt"), "refused.com\n"); // 0.6.4 заводила полупустую папку
        write(&main.join("lists").join("ipset-all.txt.backup"), "9.0.0.0/24\n"); // а «Обновить списки» — и эти файлы
        write(&zapret::ipset_all(&main), &format!("{}\n", zapret::PLACEHOLDER_IP));
        let job = Job::detached(Kind::Kinlay0);
        let apply = |z: &Path| split::apply_at(&t.0.join("data"), z, None, None, true).map(|_| ());
        apply_split(&job, "kinlay0", &rel, &main, &apply).unwrap();
        for name in ["list-general-user.txt", "list-exclude-user.txt", "ipset-exclude-user.txt"] {
            assert!(main.join("lists").join(name).is_file(), "{name}"); // без любого из них winws2 не запустится
        }
        assert!(main.join("lists").join("list-general.txt").is_file());
        assert_eq!(zapret::ipset_mode(&main), "none"); // как в релизе
        assert_eq!(split::read_list(&main.join("lists").join("ipset-all.txt.backup")), ["9.0.0.0/24"]); // уже была
        // дальше kinlay0 эти списки не меняет, а Flowseal обновляет всегда
        let applied = std::cell::Cell::new(0);
        let count = |_: &Path| -> Res<()> {
            applied.set(applied.get() + 1);
            Ok(())
        };
        apply_split(&job, "kinlay0", &rel, &main, &count).unwrap();
        assert_eq!(applied.get(), 0);
        apply_split(&job, "zapret", &rel, &main, &count).unwrap();
        assert_eq!(applied.get(), 1);
    }

    #[test]
    fn release_json() {
        let v = serde_json::json!({
            "tag_name": "1.9.3", "published_at": "2026-11-01T10:00:00Z", "html_url": "https://x", "body": "é".repeat(5000),
            "assets": [
                {"name": "z.zip", "browser_download_url": "https://d/z.zip", "size": 10, "digest": "sha256:abc"},
                {"name": "n.txt", "browser_download_url": "https://d/n.txt"}
            ]
        });
        let r = parse_release(&v).unwrap();
        assert_eq!(r.version, "1.9.3");
        assert_eq!(r.notes.chars().count(), 4000);
        assert_eq!(r.assets[0].sha256.as_deref(), Some("abc"));
        assert_eq!(r.assets[1].sha256, None);
        assert!(parse_release(&serde_json::json!({})).is_err());
    }

    #[test]
    fn asset_name_by_arch() {
        let name = tg_asset_name();
        assert!(name == "TgWsProxy_windows.exe" || name == "TgWsProxy_windows_arm64.exe");
        if cfg!(target_arch = "aarch64") {
            assert_eq!(name, "TgWsProxy_windows_arm64.exe");
        }
    }
}

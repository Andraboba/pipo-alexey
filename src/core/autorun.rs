//! Запуск самой программы вместе с Windows. Ей нужны права администратора, а такие Windows из автозагрузки не
//! запускает, поэтому это задание Планировщика с наивысшими правами: при входе не спрашивает ничего.

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::{settings, winutil, Error, Res};
use crate::bail;

const TASK: &str = "PipoAlexey";

/// С этим ключом окна нет, только значок в трее.
pub const TRAY: &str = "--tray";

/// Какой exe запускает Windows при входе; None — никакой.
fn target() -> Option<PathBuf> {
    let windows = PathBuf::from(std::env::var_os("SystemRoot")?);
    let raw = std::fs::read(windows.join("System32").join("Tasks").join(TASK)).ok()?;
    command_of(&from_utf16(&raw))
}

pub fn enabled() -> bool {
    target().is_some_and(|exe| std::env::current_exe().is_ok_and(|me| same(&exe, &me)))
}

pub fn set(on: bool) -> Res<()> {
    if on {
        // задание сработает при входе того, кто дал программе права, а за компьютером может быть другой
        if let (Some(admin), Some(me)) = (var("USERNAME"), winutil::session_user()) {
            if admin.to_lowercase() != me.to_lowercase() {
                bail!("вы вошли в Windows как «{me}», а права администратора программе дал «{admin}». При вашем входе Windows её не запустит");
            }
        }
        return create(&std::env::current_exe()?);
    }
    if target().is_none() {
        return Ok(());
    }
    schtasks(&["/Delete", "/TN", TASK, "/F"], "не удалось выключить запуск вместе с Windows")
}

/// exe переложили в другую папку, а задание зовёт его из прежней — поправить путь. Жива прежняя копия — не трогаем:
/// запускать велели её.
pub fn repair() -> Res<()> {
    match target() {
        Some(exe) if !exe.exists() => create(&std::env::current_exe()?),
        _ => Ok(()),
    }
}

fn create(exe: &Path) -> Res<()> {
    let Some(user) = user() else { bail!("не удалось узнать имя пользователя Windows") };
    let file = settings::data_dir().join("autorun.xml");
    let utf16: Vec<u8> = task(exe, &user).encode_utf16().flat_map(u16::to_le_bytes).collect();
    settings::write_bytes_atomic(&file, &[&[0xff, 0xfe][..], &utf16].concat())?;
    let res = schtasks(&["/Create", "/TN", TASK, "/XML", &file.display().to_string(), "/F"], "не удалось включить запуск вместе с Windows");
    let _ = std::fs::remove_file(&file);
    res
}

fn schtasks(args: &[&str], fail: &str) -> Res<()> {
    let out = winutil::run(&[&["schtasks.exe"], args].concat(), Duration::from_secs(20))?;
    if out.code != 0 {
        return Err(Error(format!("{fail}: {}", format!("{} {}", out.stderr.trim(), out.stdout.trim()).trim())));
    }
    Ok(())
}

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn user() -> Option<String> {
    Some(format!("{}\\{}", var("USERDOMAIN")?, var("USERNAME")?))
}

fn same(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

/// Задание: при входе этого пользователя, с правами администратора, без лимита времени и в том числе от батареи.
/// Приоритет 5 — обычный: с приоритетом Планировщика по умолчанию подбор и winws2 шли бы ниже остальных программ.
fn task(exe: &Path, user: &str) -> String {
    let (user, dir) = (escape(user), escape(&exe.parent().map(|d| d.display().to_string()).unwrap_or_default()));
    let exe = escape(&exe.display().to_string());
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>Пипо Алексей: значок в трее при входе в Windows. Выключается в настройках программы</Description></RegistrationInfo>
  <Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{user}</UserId></LogonTrigger></Triggers>
  <Principals><Principal id="Author"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>5</Priority>
  </Settings>
  <Actions Context="Author"><Exec><Command>{exe}</Command><Arguments>{TRAY}</Arguments><WorkingDirectory>{dir}</WorkingDirectory></Exec></Actions>
</Task>
"#
    )
}

fn command_of(xml: &str) -> Option<PathBuf> {
    let (_, rest) = xml.split_once("<Command>")?;
    let (cmd, _) = rest.split_once("</Command>")?;
    Some(PathBuf::from(unescape(cmd).trim().trim_matches('"')))
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

fn from_utf16(raw: &[u8]) -> String {
    let units: Vec<u16> = raw.as_chunks().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
    String::from_utf16_lossy(&units)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_names_this_exe() {
        let exe = Path::new(r"D:\Игры & софт\Пипо\PipoAlexey.exe");
        let xml = task(exe, r"ПК\андрей & ко");
        assert!(xml.contains(r"<UserId>ПК\андрей &amp; ко</UserId>") && xml.contains("<Arguments>--tray</Arguments>"), "{xml}");
        assert!(xml.contains(r"<WorkingDirectory>D:\Игры &amp; софт\Пипо</WorkingDirectory>"), "{xml}");
        // Windows хранит его в UTF-16
        let raw: Vec<u8> = xml.encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(command_of(&from_utf16(&raw)).as_deref(), Some(exe));
        assert!(same(&command_of(r#"<Command>"d:\игры &amp; софт\пипо\pipoalexey.exe"</Command>"#).unwrap(), exe));
        assert_eq!(command_of("<Task/>"), None);
    }

    /// Разметку проверяет сам Планировщик, ничего не записывая: cargo test -- --ignored scheduler_accepts
    #[test]
    #[ignore]
    fn scheduler_accepts_the_task() {
        assert_eq!(winutil::session_user().map(|u| u.to_lowercase()), var("USERNAME").map(|u| u.to_lowercase()));
        let file = std::env::temp_dir().join(format!("pipo-task-{}.xml", std::process::id()));
        std::fs::write(&file, task(&std::env::current_exe().unwrap(), &user().unwrap())).unwrap();
        // 1 — TASK_VALIDATE_ONLY, 3 — вход пользователя
        let script = format!(
            "$ErrorActionPreference='Stop'; $s=New-Object -ComObject Schedule.Service; $s.Connect(); \
             $x=[IO.File]::ReadAllText('{}'); $null=$s.GetFolder('\\').RegisterTask('{TASK}-check',$x,1,$null,$null,3); 'valid'",
            file.display()
        );
        let out = winutil::run(&["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", &script], Duration::from_secs(60)).unwrap();
        std::fs::remove_file(&file).unwrap();
        assert!(out.stdout.contains("valid"), "{} {}", out.stdout, out.stderr);
    }
}

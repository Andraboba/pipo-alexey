//! Обёртки над Windows: утилиты без окон, права, процессы, ping, curl, версии exe, реестр.
//! Перенесено из app/winutil.py; процессы — через Toolhelp32, а не tasklist/taskkill.

use std::collections::HashSet;
use std::ffi::{c_void, OsStr, OsString};
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER, ERROR_MORE_DATA, ERROR_SUCCESS, FILETIME, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Globalization::{GetOEMCP, MultiByteToWideChar};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetBestInterface, GetBestRoute2, GetExtendedTcpTable, GetExtendedUdpTable, GetIfEntry2, GetIpInterfaceTable,
    GetUnicastIpAddressEntry, Icmp6CreateFile, Icmp6SendEcho2, IcmpCloseHandle, IcmpCreateFile, IcmpSendEcho, ICMPV6_ECHO_REPLY_LH,
    ICMP_ECHO_REPLY, MIB_IF_ROW2, MIB_IPFORWARD_ROW2, MIB_IPINTERFACE_ROW, MIB_UNICASTIPADDRESS_ROW, TCP_TABLE_OWNER_PID_CONNECTIONS,
    UDP_TABLE_OWNER_PID,
};
use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows_sys::Win32::NetworkManagement::Rras::RASCONNW;
use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6, IN_ADDR, IN_ADDR_0, SOCKADDR_IN, SOCKADDR_IN6, SOCKADDR_INET};
use windows_sys::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, VS_FIXEDFILEINFO,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
use windows_sys::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_SYSTEM_REQUIRED};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegEnumValueW, RegGetValueW, RegOpenKeyExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_NOEXPAND,
    RRF_RT_REG_DWORD, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ,
};
use windows_sys::Win32::System::RemoteDesktop::{WTSFreeMemory, WTSQuerySessionInformationW, WTSUserName, WTS_CURRENT_SESSION};
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};
use windows_sys::Win32::UI::Shell::IsUserAnAdmin;

use super::{Error, Res};

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const DETACHED_PROCESS: u32 = 0x0000_0008;
const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;

/// Результат консольной утилиты. stdout/stderr уже раскодированы из OEM-кодировки консоли.
#[derive(Debug, Clone, Default)]
pub struct Output {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Текст системной ошибки Windows по коду, без хвоста « (os error N)».
pub(crate) fn win_error(code: u32) -> String {
    let s = io::Error::from_raw_os_error(code as i32).to_string();
    match s.rfind(" (os error ") {
        Some(i) => s[..i].trim().to_owned(),
        None => s,
    }
}

/// Последняя ошибка Windows текстом.
pub(crate) fn last_error() -> String {
    let code = io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32;
    win_error(code)
}

pub(crate) fn last_error_code() -> u32 {
    io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32
}

/// Строка для W-функций, с нулём в конце.
pub(crate) fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(std::iter::once(0)).collect()
}

fn decode_oem(b: &[u8]) -> String {
    if b.is_empty() {
        return String::new();
    }
    let len = b.len().min(i32::MAX as usize) as i32;
    unsafe {
        let cp = GetOEMCP();
        let n = MultiByteToWideChar(cp, 0, b.as_ptr(), len, std::ptr::null_mut(), 0);
        if n <= 0 {
            return String::from_utf8_lossy(b).into_owned();
        }
        let mut w = vec![0u16; n as usize];
        let n = MultiByteToWideChar(cp, 0, b.as_ptr(), len, w.as_mut_ptr(), n);
        w.truncate(n.max(0) as usize);
        String::from_utf16_lossy(&w)
    }
}

/// Как текстовый режим subprocess: \r\n и \r → \n.
fn universal_newlines(s: String) -> String {
    if s.contains('\r') {
        s.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        s
    }
}

/// «30», «1.5» — как {timeout:g} в Python.
fn fmt_secs(d: Duration) -> String {
    let s = d.as_secs_f64();
    if s.fract() == 0.0 {
        format!("{}", s as u64)
    } else {
        format!("{s}")
    }
}

enum RunError {
    Spawn(String),
    Timeout(String),
}

impl From<RunError> for Error {
    fn from(e: RunError) -> Self {
        match e {
            RunError::Spawn(s) | RunError::Timeout(s) => Error(s),
        }
    }
}

fn terminate_pid(pid: u32) {
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if !h.is_null() {
            TerminateProcess(h, 1);
            CloseHandle(h);
        }
    }
}

fn run_raw(args: &[&str], timeout: Duration, utf8: bool) -> Result<Output, RunError> {
    let Some((exe, rest)) = args.split_first() else {
        return Err(RunError::Spawn("пустая команда".into()));
    };
    let name = Path::new(exe).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| exe.to_string());
    let child = Command::new(exe)
        .args(rest)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| RunError::Spawn(format!("не удалось запустить {name}: {e}")))?;
    let pid = child.id();
    let (tx, rx) = mpsc::channel();
    // wait_with_output читает оба канала сразу (перекрытым вводом-выводом) — без лишних потоков
    let waiter = std::thread::Builder::new()
        .name("run-wait".into())
        .stack_size(256 * 1024)
        .spawn(move || {
            let _ = tx.send(child.wait_with_output());
        });
    if let Err(e) = waiter {
        terminate_pid(pid);
        return Err(RunError::Spawn(format!("не удалось дождаться {name}: {e}")));
    }
    let out = match rx.recv_timeout(timeout) {
        Ok(r) => r.map_err(|e| RunError::Spawn(format!("{name}: {e}")))?,
        Err(_) => {
            terminate_pid(pid);
            // поток сам закончится, когда закроются каналы; долго его не ждём
            let _ = rx.recv_timeout(Duration::from_secs(2));
            return Err(RunError::Timeout(format!("{name} не ответил за {} с", fmt_secs(timeout))));
        }
    };
    let dec = |b: &[u8]| {
        let s = if utf8 { String::from_utf8_lossy(b).into_owned() } else { decode_oem(b) };
        universal_newlines(s)
    };
    Ok(Output { code: out.status.code().unwrap_or(-1), stdout: dec(&out.stdout), stderr: dec(&out.stderr) })
}

/// Запустить утилиту без окна и дождаться. Не уложилась в timeout — процесс убит,
/// ошибка «<имя exe> не ответил за N с».
pub fn run(args: &[&str], timeout: Duration) -> Res<Output> {
    Ok(run_raw(args, timeout, false)?)
}

/// То же, но вывод в UTF-8 (curl.exe пишет так).
pub fn run_utf8(args: &[&str], timeout: Duration) -> Res<Output> {
    Ok(run_raw(args, timeout, true)?)
}


/// Командная строка службы («"C:\x\winws.exe" --a --b») → exe и хвост аргументов как есть.
pub fn split_cmdline(cmd: &str) -> (String, String) {
    let cmd = cmd.trim();
    if let Some(rest) = cmd.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            return (rest[..end].to_owned(), rest[end + 1..].trim().to_owned());
        }
    }
    match cmd.split_once(' ') {
        Some((exe, args)) => (exe.to_owned(), args.trim().to_owned()),
        None => (cmd.to_owned(), String::new()),
    }
}

/// Запустить программу с той же командной строкой, что у службы, и подождать `wait`.
/// Some — процесс сам завершился (код и вывод), None — работал всё это время (его убили).
pub fn probe(cmdline: &str, wait: Duration) -> Res<Option<Output>> {
    let (exe, args) = split_cmdline(cmdline);
    let name = Path::new(&exe).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| exe.clone());
    let mut cmd = Command::new(&exe);
    if let Some(dir) = Path::new(&exe).parent() {
        // как у службы списки ищутся относительно exe — запускаем из его папки
        cmd.current_dir(dir);
    }
    let child = cmd
        .raw_arg(&args)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| Error(format!("не удалось запустить {name}: {e}")))?;
    let pid = child.id();
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("probe-wait".into())
        .stack_size(256 * 1024)
        .spawn(move || {
            let _ = tx.send(child.wait_with_output());
        })
        .map_err(|e| {
            terminate_pid(pid);
            Error(format!("не удалось дождаться {name}: {e}"))
        })?;
    match rx.recv_timeout(wait) {
        Ok(Ok(out)) => {
            let dec = |b: &[u8]| universal_newlines(decode_oem(b));
            Ok(Some(Output { code: out.status.code().unwrap_or(-1), stdout: dec(&out.stdout), stderr: dec(&out.stderr) }))
        }
        Ok(Err(e)) => Err(Error(format!("{name}: {e}"))),
        Err(_) => {
            terminate_pid(pid);
            let _ = rx.recv_timeout(Duration::from_secs(2));
            Ok(None)
        }
    }
}

/// Общие папки пользователя, куда бы их ни перенесли: «Загрузки», рабочий стол, документы.
pub fn user_folders() -> Vec<PathBuf> {
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, SHGetKnownFolderPath};
    let path = |id: &windows_sys::core::GUID| unsafe {
        let mut raw = std::ptr::null_mut();
        let ok = SHGetKnownFolderPath(id, 0, std::ptr::null_mut(), &mut raw) == 0;
        let path = ok.then(|| {
            let len = (0..).take_while(|&i| *raw.add(i) != 0).count();
            PathBuf::from(OsString::from_wide(std::slice::from_raw_parts(raw, len)))
        });
        CoTaskMemFree(raw as _);
        path
    };
    [&FOLDERID_Downloads, &FOLDERID_Desktop, &FOLDERID_Documents].into_iter().filter_map(path).collect()
}

/// Поговорить с частями Windows через COM. Всё, что work от них получила, она должна и отпустить.
pub fn with_com<T>(work: impl FnOnce() -> T) -> T {
    use windows_sys::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
    let ours = unsafe { CoInitializeEx(std::ptr::null(), COINIT_MULTITHREADED as u32) } >= 0;
    let done = work();
    if ours {
        unsafe { CoUninitialize() };
    }
    done
}

/// Обычное окно Windows «Открыть» или «Сохранить как» для файлов .json; save — предложенное имя. None — передумали.
/// Звать не из потока окна: оно ждёт ответа.
pub fn ask_file(title: &str, save: Option<&str>) -> Res<Option<PathBuf>> {
    use windows_sys::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE};
    use windows_sys::Win32::UI::Controls::Dialogs::*;
    let mut path = vec![0u16; 32 * 1024];
    if let Some(name) = save {
        let name = wide(name);
        path[..name.len()].copy_from_slice(&name);
    }
    let filter: Vec<u16> = "Перенос Пипо Алексея (*.json)\0*.json\0Все файлы\0*.*\0\0".encode_utf16().collect();
    let (title, ext) = (wide(title), wide("json"));
    let ask = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: our_window(),
        lpstrFilter: filter.as_ptr(),
        lpstrFile: path.as_mut_ptr(),
        nMaxFile: path.len() as u32,
        lpstrTitle: title.as_ptr(),
        lpstrDefExt: ext.as_ptr(),
        Flags: OFN_EXPLORER | OFN_NOCHANGEDIR | OFN_DONTADDTORECENT | if save.is_some() { OFN_OVERWRITEPROMPT } else { OFN_FILEMUSTEXIST },
        ..unsafe { std::mem::zeroed() }
    };
    let mut ask = ask;
    let failed = unsafe {
        CoInitializeEx(std::ptr::null(), (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32);
        let ok = if save.is_some() { GetSaveFileNameW(&mut ask) } else { GetOpenFileNameW(&mut ask) };
        if ok == 0 { CommDlgExtendedError() } else { 0 }
    };
    if failed != 0 {
        return Err(Error(format!("не открылось окно выбора файла (код {failed})")));
    }
    let len = path.iter().position(|&c| c == 0).unwrap_or(0);
    // при отказе в буфере остаётся предложенное имя без папки
    let chosen = PathBuf::from(OsString::from_wide(&path[..len]));
    Ok(Some(chosen).filter(|p| p.is_absolute()))
}

/// Окно программы, если оно сейчас впереди: чужому окну наш вопрос не хозяин.
fn our_window() -> windows_sys::Win32::Foundation::HWND {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    unsafe {
        let (front, mut pid) = (GetForegroundWindow(), 0);
        GetWindowThreadProcessId(front, &mut pid);
        if pid == std::process::id() { front } else { std::ptr::null_mut() }
    }
}

/// На встроенном диске: не на флешке, не в сети и не на компакт-диске.
pub fn on_fixed_drive(dir: &Path) -> bool {
    const FIXED: u32 = 3;
    let root = dir.ancestors().last().unwrap_or(dir);
    unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(wide(root).as_ptr()) == FIXED }
}

/// Подождать процесс: код выхода или None, если он всё ещё работает.
pub fn exit_code_within(child: &mut std::process::Child, wait: Duration) -> Option<i32> {
    let until = std::time::Instant::now() + wait;
    loop {
        if let Ok(Some(st)) = child.try_wait() {
            return Some(st.code().unwrap_or(-1));
        }
        let left = until.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return None;
        }
        std::thread::sleep(left.min(Duration::from_millis(50)));
    }
}

/// curl.exe из System32 (как scan.CURL в Python).
pub fn curl_path() -> PathBuf {
    let root = std::env::var_os("SystemRoot").filter(|v| !v.is_empty()).unwrap_or_else(|| r"C:\Windows".into());
    PathBuf::from(root).join("System32").join("curl.exe")
}

/// curl.exe с аргументами: (код выхода, stdout.trim(), stderr.trim()). Таймаут — код 28 и "timeout".
pub fn curl(args: &[&str], timeout: Duration) -> (i32, String, String) {
    let exe = curl_path().to_string_lossy().into_owned();
    let mut all = Vec::with_capacity(args.len() + 1);
    all.push(exe.as_str());
    all.extend_from_slice(args);
    match run_raw(&all, timeout, true) {
        Ok(o) => (o.code, o.stdout.trim().to_owned(), o.stderr.trim().to_owned()),
        Err(RunError::Timeout(_)) => (28, String::new(), "timeout".into()),
        // curl не запустился: такого кода у curl нет, причина — в stderr
        Err(RunError::Spawn(e)) => (-1, String::new(), e),
    }
}

pub fn is_admin() -> bool {
    unsafe { IsUserAnAdmin() != 0 }
}

/// Кто вошёл в Windows за этим компьютером. Программе права мог дать другой: «Запуск от имени администратора».
pub fn session_user() -> Option<String> {
    let (mut name, mut bytes) = (std::ptr::null_mut(), 0);
    unsafe {
        if WTSQuerySessionInformationW(std::ptr::null_mut(), WTS_CURRENT_SESSION, WTSUserName, &mut name, &mut bytes) == 0 || name.is_null() {
            return None;
        }
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(name, bytes as usize / 2));
        WTSFreeMemory(name.cast());
        Some(text.trim_end_matches('\0').to_owned()).filter(|t| !t.is_empty())
    }
}

/// Все процессы: (pid, имя образа). Пустой список — если снимок не удался.
pub(crate) fn processes() -> Vec<(u32, String)> {
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE || snap.is_null() {
            return out;
        }
        let mut pe: PROCESSENTRY32W = std::mem::zeroed();
        pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut pe) != 0;
        while ok {
            let len = pe.szExeFile.iter().position(|&c| c == 0).unwrap_or(pe.szExeFile.len());
            out.push((pe.th32ProcessID, String::from_utf16_lossy(&pe.szExeFile[..len])));
            ok = Process32NextW(snap, &mut pe) != 0;
        }
        CloseHandle(snap);
    }
    out
}

/// Процессы, у которых сейчас есть соединения TCP или открыт порт UDP. Разговоры внутри компьютера не в счёт.
pub(crate) fn pids_online() -> HashSet<u32> {
    // строка таблицы — числа по 4 байта: адреса, порты и последним — номер процесса
    let rows = |len: usize, ask: &dyn Fn(*mut c_void, *mut u32) -> u32| -> Vec<Vec<u32>> {
        let mut size = 16 * 1024u32;
        for _ in 0..5 {
            let mut buf = vec![0u32; size as usize / 4 + 1];
            size = buf.len() as u32 * 4;
            match ask(buf.as_mut_ptr().cast(), &mut size) {
                ERROR_SUCCESS => return buf[1..].chunks_exact(len).take(buf[0] as usize).map(<[u32]>::to_vec).collect(),
                ERROR_INSUFFICIENT_BUFFER => size += 4096, // пока спрашивали, соединений прибавилось
                _ => break,
            }
        }
        Vec::new()
    };
    let (v4, v6) = (u32::from(AF_INET), u32::from(AF_INET6));
    let tcp = |family| move |p, n: *mut u32| unsafe { GetExtendedTcpTable(p, n, 0, family, TCP_TABLE_OWNER_PID_CONNECTIONS, 0) };
    let udp = |family| move |p, n: *mut u32| unsafe { GetExtendedUdpTable(p, n, 0, family, UDP_TABLE_OWNER_PID, 0) };
    let own4 = |ip: u32| ip.to_ne_bytes()[0] == 127;
    let own6 = |ip: &[u32]| ip[..3] == [0; 3] && ip[3] == u32::from_ne_bytes([0, 0, 0, 1]);
    let mut out = HashSet::new();
    let mut take = |rows: Vec<Vec<u32>>, own: &dyn Fn(&[u32]) -> bool| out.extend(rows.iter().filter(|r| !own(r)).filter_map(|r| r.last()));
    take(rows(6, &tcp(v4)), &|r| own4(r[3])); // состояние, свой адрес и порт, чужой адрес и порт
    take(rows(14, &tcp(v6)), &|r| own6(&r[6..10]));
    take(rows(3, &udp(v4)), &|r| own4(r[0]));
    take(rows(7, &udp(v6)), &|r| own6(&r[..4]));
    out
}

/// Полный путь к exe процесса; None — процесса уже нет или он защищён.
pub(crate) fn process_path(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut buf = [0u16; 1024];
        let mut n = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut n);
        CloseHandle(h);
        (ok != 0).then(|| String::from_utf16_lossy(&buf[..n as usize]))
    }
}

/// Когда запущен процесс, мс с 1970 года; None — процесса уже нет или он защищён.
pub(crate) fn process_started(pid: u32) -> Option<u64> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let (mut started, mut rest) = (FILETIME::default(), [FILETIME::default(); 3]);
        let [exited, kernel, user] = &mut rest;
        let ok = GetProcessTimes(h, &mut started, exited, kernel, user);
        CloseHandle(h);
        // Windows считает сотни наносекунд с 1601 года
        let ms = (u64::from(started.dwHighDateTime) << 32 | u64::from(started.dwLowDateTime)) / 10_000;
        (ok != 0).then(|| ms.saturating_sub(11_644_473_600_000))
    }
}

/// Запущен ли процесс с таким именем образа (без учёта регистра), через Toolhelp, без tasklist.
pub fn process_running(image: &str) -> bool {
    let want = image.to_lowercase();
    processes().iter().any(|(_, n)| n.to_lowercase() == want)
}

/// Завершить все процессы с таким именем образа (TerminateProcess).
pub fn kill_process(image: &str) {
    let want = image.to_lowercase();
    for (pid, n) in processes() {
        if pid != 0 && n.to_lowercase() == want {
            terminate_pid(pid);
        }
    }
}

/// Запустить программу с нашими правами, и пусть живёт сама по себе.
pub fn spawn_detached(exe: &Path, args: &[&str]) -> Res<()> {
    let start = |flags: u32| Command::new(exe).args(args).creation_flags(flags).spawn();
    // выходим из задания, в котором могли запустить нас: его закрытие закрыло бы и её. Не разрешает — запускаем как есть
    start(DETACHED_PROCESS | CREATE_BREAKAWAY_FROM_JOB)
        .or_else(|_| start(DETACHED_PROCESS))
        .map_err(|e| Error(format!("не удалось запустить {}: {e}", exe.display())))?;
    Ok(())
}

/// Дождаться, пока процесс закроется. Его уже нет — сразу.
pub fn wait_process(pid: u32, timeout: Duration) {
    unsafe {
        let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if !h.is_null() {
            WaitForSingleObject(h, timeout.as_millis() as u32);
            CloseHandle(h);
        }
    }
}

/// GUI-программа от обычного пользователя, даже если мы под админом (через explorer.exe).
pub fn launch_unelevated(exe: &Path) -> Res<()> {
    let fail = |e: io::Error| Error(format!("не удалось запустить {}: {e}", exe.display()));
    if is_admin() {
        // explorer.exe всегда работает без повышения и запускает файл от своего имени
        Command::new("explorer.exe").arg(exe).creation_flags(CREATE_NO_WINDOW).spawn().map_err(fail)?;
        return Ok(());
    }
    // программа живёт сама по себе: выходим из задания окна, иначе его закрытие закрыло бы и её.
    // Если задание выход не разрешает — запускаем как есть
    let dir = exe.parent().map(Path::to_path_buf).unwrap_or_default();
    let first = Command::new(exe).current_dir(&dir).creation_flags(DETACHED_PROCESS | CREATE_BREAKAWAY_FROM_JOB).spawn();
    if first.is_err() {
        Command::new(exe).current_dir(&dir).creation_flags(DETACHED_PROCESS).spawn().map_err(fail)?;
    }
    Ok(())
}

/// Открыть ссылку (https:, tg:) программой по умолчанию.
///
/// Голую ссылку explorer.exe не берёт: «=» и «,» в ней он читает как свои ключи и открывает папку
/// (tg://proxy?server=…&secret=… так и уходил в Проводник). Под админом нужен именно explorer —
/// иначе Telegram запустится с правами администратора, — поэтому ему отдаём ярлык .url со ссылкой.
pub fn open_url(url: &str) {
    if !is_admin() {
        shell_open(url);
        return;
    }
    let path = std::env::temp_dir().join(format!("pipo-link-{}.url", std::process::id()));
    let body = format!("[InternetShortcut]
URL={url}
");
    if std::fs::write(&path, body).is_err() {
        shell_open(url);
        return;
    }
    let _ = Command::new("explorer.exe").arg(&path).creation_flags(CREATE_NO_WINDOW).spawn();
    // explorer читает ярлык не сразу — удаляем потом, в фоне
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(30));
        let _ = std::fs::remove_file(&path);
    });
}

fn shell_open(url: &str) {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let (verb, target) = (wide(std::ffi::OsStr::new("open")), wide(std::ffi::OsStr::new(url)));
    unsafe {
        ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), target.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL);
    }
}

/// Открыть папку в Проводнике.
pub fn open_folder(path: &Path) {
    let _ = Command::new("explorer.exe").arg(path).creation_flags(CREATE_NO_WINDOW).spawn();
}

/// Показать файл в Проводнике.
pub fn show_file(path: &Path) {
    // кавычки — только вокруг пути: «"/select,…"» целиком Проводник не понимает
    let _ = Command::new("explorer.exe").raw_arg(format!("/select,\"{}\"", path.display())).creation_flags(CREATE_NO_WINDOW).spawn();
}

/// ProductVersion из ресурсов exe, например "1.11.4.0".
pub fn file_version(path: &Path) -> Option<String> {
    let name = wide(path.as_os_str());
    unsafe {
        let size = GetFileVersionInfoSizeW(name.as_ptr(), std::ptr::null_mut());
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        if GetFileVersionInfoW(name.as_ptr(), 0, size, buf.as_mut_ptr().cast()) == 0 {
            return None;
        }
        let root = wide("\\");
        let mut ptr: *mut core::ffi::c_void = std::ptr::null_mut();
        let mut len = 0u32;
        if VerQueryValueW(buf.as_ptr().cast(), root.as_ptr(), &mut ptr, &mut len) == 0 || ptr.is_null() {
            return None;
        }
        if (len as usize) < std::mem::size_of::<VS_FIXEDFILEINFO>() {
            return None;
        }
        let fi: VS_FIXEDFILEINFO = std::ptr::read_unaligned(ptr as *const VS_FIXEDFILEINFO);
        let (ms, ls) = (fi.dwProductVersionMS, fi.dwProductVersionLS);
        Some(format!("{}.{}.{}.{}", ms >> 16, ms & 0xFFFF, ls >> 16, ls & 0xFFFF))
    }
}

/// Пока жив — компьютер не уснёт (SetThreadExecutionState на этом потоке).
pub struct KeepAwake(());

pub fn keep_awake() -> KeepAwake {
    unsafe {
        SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED);
    }
    KeepAwake(())
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        unsafe {
            SetThreadExecutionState(ES_CONTINUOUS);
        }
    }
}

fn resolve(host: &str) -> Option<SocketAddr> {
    let h = host.trim().trim_start_matches('[').trim_end_matches(']');
    if h.is_empty() {
        return None;
    }
    if let Ok(ip) = h.parse::<IpAddr>() {
        return Some(SocketAddr::new(ip, 0));
    }
    (h, 0u16).to_socket_addrs().ok()?.next()
}

const PING_DATA: [u8; 32] = *b"abcdefghijklmnopqrstuvwabcdefghi";

/// ping одним ICMP-эхо (IcmpSendEcho / Icmp6SendEcho2): время ответа в мс или None.
/// host — IPv4/IPv6 или имя.
pub fn ping(host: &str, timeout: Duration) -> Option<u32> {
    let ms = timeout.as_millis().clamp(1, u32::MAX as u128) as u32;
    match resolve(host)? {
        SocketAddr::V4(a) => unsafe {
            let h: HANDLE = IcmpCreateFile();
            if h == INVALID_HANDLE_VALUE || h.is_null() {
                return None;
            }
            let mut buf = vec![0u8; std::mem::size_of::<ICMP_ECHO_REPLY>() + PING_DATA.len() + 8 + 64];
            let n = IcmpSendEcho(
                h,
                u32::from_ne_bytes(a.ip().octets()),
                PING_DATA.as_ptr().cast(),
                PING_DATA.len() as u16,
                std::ptr::null(),
                buf.as_mut_ptr().cast(),
                buf.len() as u32,
                ms,
            );
            IcmpCloseHandle(h);
            if n == 0 {
                return None;
            }
            let r: ICMP_ECHO_REPLY = std::ptr::read_unaligned(buf.as_ptr() as *const ICMP_ECHO_REPLY);
            (r.Status == 0).then_some(r.RoundTripTime)
        },
        SocketAddr::V6(a) => unsafe {
            let h: HANDLE = Icmp6CreateFile();
            if h == INVALID_HANDLE_VALUE || h.is_null() {
                return None;
            }
            let mut src: SOCKADDR_IN6 = std::mem::zeroed();
            src.sin6_family = AF_INET6;
            let mut dst: SOCKADDR_IN6 = std::mem::zeroed();
            dst.sin6_family = AF_INET6;
            dst.sin6_addr.u.Byte = a.ip().octets();
            dst.Anonymous.sin6_scope_id = a.scope_id();
            let mut buf = vec![0u8; std::mem::size_of::<ICMPV6_ECHO_REPLY_LH>() + PING_DATA.len() + 8 + 64];
            let n = Icmp6SendEcho2(
                h,
                std::ptr::null_mut(),
                None,
                std::ptr::null(),
                &src,
                &dst,
                PING_DATA.as_ptr().cast(),
                PING_DATA.len() as u16,
                std::ptr::null(),
                buf.as_mut_ptr().cast(),
                buf.len() as u32,
                ms,
            );
            IcmpCloseHandle(h);
            if n == 0 {
                return None;
            }
            let r: ICMPV6_ECHO_REPLY_LH = std::ptr::read_unaligned(buf.as_ptr() as *const ICMPV6_ECHO_REPLY_LH);
            (r.Status == 0).then_some(r.RoundTripTime)
        },
    }
}

/// Сетевая карта, через которую Windows знает дорогу до адреса.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetCard {
    pub index: u32,
    /// с этого адреса пакет уйдёт именно через неё
    pub ip: Ipv4Addr,
    /// тип по IANA: 6 — Ethernet, 71 — Wi-Fi, 23 — PPP, 53 и 131 — туннели
    pub kind: u32,
    /// железная, а не нарисованная программой
    pub real: bool,
    /// меньше — Windows предпочитает её
    pub metric: u32,
    /// сколько первых бит адреса общие у всей её сети
    pub prefix: u8,
}

/// Все включённые карты, через которые можно дойти до адреса.
pub fn cards_to(ip: Ipv4Addr) -> Vec<NetCard> {
    let mut table = std::ptr::null_mut();
    if unsafe { GetIpInterfaceTable(AF_INET, &mut table) } != ERROR_SUCCESS {
        return Vec::new();
    }
    let to = SOCKADDR_INET { Ipv4: SOCKADDR_IN { sin_family: AF_INET, sin_addr: IN_ADDR { S_un: IN_ADDR_0 { S_addr: in_addr(ip) } }, ..Default::default() } };
    let rows = unsafe { std::ptr::addr_of!((*table).Table).cast::<MIB_IPINTERFACE_ROW>() };
    let card = |i: u32| unsafe {
        let own = rows.add(i as usize);
        let (index, metric) = ((*own).InterfaceIndex, (*own).Metric);
        let (mut route, mut from) = (MIB_IPFORWARD_ROW2::default(), SOCKADDR_INET::default());
        // нет дороги через эту карту — здесь ошибка
        if GetBestRoute2(std::ptr::null(), index, std::ptr::null(), &to, 0, &mut route, &mut from) != ERROR_SUCCESS {
            return None;
        }
        let mut row = MIB_IF_ROW2 { InterfaceIndex: index, ..Default::default() };
        if GetIfEntry2(&mut row) != ERROR_SUCCESS || row.OperStatus != IfOperStatusUp {
            return None;
        }
        let mut own = MIB_UNICASTIPADDRESS_ROW { Address: from, InterfaceIndex: index, ..Default::default() };
        let known = GetUnicastIpAddressEntry(&mut own) == ERROR_SUCCESS;
        Some(NetCard {
            index,
            ip: Ipv4Addr::from(from.Ipv4.sin_addr.S_un.S_addr.to_ne_bytes()),
            kind: row.Type,
            real: row.InterfaceAndOperStatusFlags._bitfield & 1 != 0, // HardwareInterface — младший бит
            metric: route.Metric.saturating_add(metric),
            prefix: if known { own.OnLinkPrefixLength } else { 32 },
        })
    };
    let cards = (0..unsafe { (*table).NumEntries }).filter_map(card).collect();
    unsafe { FreeMibTable(table.cast()) };
    cards
}

/// Как Windows отличает сетевую карту от других.
pub struct CardName {
    /// постоянный номер: порядковый у карты может смениться
    pub id: u128,
    /// «happ-tun», «Ethernet 3»
    pub alias: String,
    /// «WireGuard Tunnel», «TAP-Windows Adapter V9»
    pub driver: String,
}

pub fn card_name(index: u32) -> Option<CardName> {
    let mut row = MIB_IF_ROW2 { InterfaceIndex: index, ..Default::default() };
    if unsafe { GetIfEntry2(&mut row) } != ERROR_SUCCESS {
        return None;
    }
    let g = row.InterfaceGuid;
    let id = (u128::from(g.data1) << 96) | (u128::from(g.data2) << 80) | (u128::from(g.data3) << 64) | u128::from(u64::from_be_bytes(g.data4));
    Some(CardName { id, alias: until_nul(&row.Alias), driver: until_nul(&row.Description) })
}

/// Текст в буфере Windows кончается нулём, дальше мусор.
fn until_nul(w: &[u16]) -> String {
    String::from_utf16_lossy(w.split(|c| *c == 0).next().unwrap_or_default())
}

/// Номер карты, через которую Windows сама отправит пакет к адресу.
pub fn card_for(ip: Ipv4Addr) -> Option<u32> {
    let mut index = 0;
    (unsafe { GetBestInterface(in_addr(ip), &mut index) } == ERROR_SUCCESS).then_some(index)
}

/// Чем установлены нынешние подключения самой Windows: «WAN Miniport (IKEv2)», «WAN Miniport (PPPOE)». Её библиотеку
/// грузим только здесь: у большинства таких подключений нет.
pub fn dialups() -> Vec<String> {
    type Any = unsafe extern "system" fn() -> isize;
    type Enum = unsafe extern "system" fn(*mut RASCONNW, *mut u32, *mut u32) -> u32;
    let mut all = [RASCONNW { dwSize: size_of::<RASCONNW>() as u32, ..Default::default() }; 8];
    let (mut bytes, mut count) = (size_of_val(&all) as u32, 0);
    let ok = unsafe {
        let dll = LoadLibraryExW(wide("rasapi32.dll").as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
        GetProcAddress(dll, c"RasEnumConnectionsW".as_ptr().cast())
            .is_some_and(|f| std::mem::transmute::<Any, Enum>(f)(all.as_mut_ptr(), &mut bytes, &mut count) == ERROR_SUCCESS)
    };
    let name = |c: &RASCONNW| {
        let name = c.szDeviceName;
        until_nul(&name)
    };
    all.iter().take(if ok { count as usize } else { 0 }).map(name).collect()
}

/// IPv4 так, как его ждёт Windows: байты в сетевом порядке.
fn in_addr(ip: Ipv4Addr) -> u32 {
    u32::from_ne_bytes(ip.octets())
}

/// Открыт ли TCP-порт (connect с таймаутом). "0.0.0.0", "::" и "" считаются 127.0.0.1.
pub fn port_open(host: &str, port: u16, timeout: Duration) -> bool {
    let host = if matches!(host, "0.0.0.0" | "::" | "") { "127.0.0.1" } else { host };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let Ok(addrs) = (host, port).to_socket_addrs() else { return false };
    addrs.into_iter().any(|a| TcpStream::connect_timeout(&a, timeout).is_ok())
}

fn root(hklm: bool) -> HKEY {
    if hklm {
        HKEY_LOCAL_MACHINE
    } else {
        HKEY_CURRENT_USER
    }
}

/// Чтение/запись строковых значений реестра.
pub fn reg_get_string(hklm: bool, key: &str, value: &str) -> Option<String> {
    let k = wide(key);
    let v = wide(value);
    let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND;
    let mut size = 0u32;
    unsafe {
        let rc = RegGetValueW(root(hklm), k.as_ptr(), v.as_ptr(), flags, std::ptr::null_mut(), std::ptr::null_mut(), &mut size);
        if rc != ERROR_SUCCESS {
            return None;
        }
        // значение могли поменять между вызовами — пробуем ещё пару раз
        for _ in 0..3 {
            let mut buf = vec![0u16; (size as usize).div_ceil(2) + 1];
            let mut cb = (buf.len() * 2) as u32;
            let rc = RegGetValueW(root(hklm), k.as_ptr(), v.as_ptr(), flags, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut cb);
            if rc == ERROR_MORE_DATA {
                size = cb;
                continue;
            }
            if rc != ERROR_SUCCESS {
                return None;
            }
            buf.truncate((cb as usize) / 2);
            while buf.last() == Some(&0) {
                buf.pop();
            }
            return Some(String::from_utf16_lossy(&buf));
        }
    }
    None
}

/// Все строковые значения раздела. Раздела нет — пусто.
pub fn reg_strings(hklm: bool, key: &str) -> Vec<String> {
    let k = wide(key);
    let mut out = Vec::new();
    let (mut name, mut data) = (vec![0u16; 16 * 1024], vec![0u16; 32 * 1024]);
    unsafe {
        let mut hk: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(root(hklm), k.as_ptr(), 0, KEY_QUERY_VALUE, &mut hk) != ERROR_SUCCESS {
            return out;
        }
        for i in 0.. {
            let (mut n, mut cb, mut kind) = (name.len() as u32, (data.len() * 2) as u32, 0);
            match RegEnumValueW(hk, i, name.as_mut_ptr(), &mut n, std::ptr::null_mut(), &mut kind, data.as_mut_ptr().cast(), &mut cb) {
                ERROR_SUCCESS if kind == REG_SZ => out.push(String::from_utf16_lossy(&data[..cb as usize / 2]).trim_end_matches('\0').to_owned()),
                ERROR_SUCCESS | ERROR_MORE_DATA => {} // не строка или не влезла
                _ => break,
            }
        }
        RegCloseKey(hk);
    }
    out
}

/// Числовое (REG_DWORD) значение реестра.
pub fn reg_get_u32(hklm: bool, key: &str, value: &str) -> Option<u32> {
    let (k, v) = (wide(key), wide(value));
    let (mut data, mut cb) = (0u32, size_of::<u32>() as u32);
    let rc = unsafe {
        RegGetValueW(root(hklm), k.as_ptr(), v.as_ptr(), RRF_RT_REG_DWORD, std::ptr::null_mut(), (&mut data as *mut u32).cast(), &mut cb)
    };
    (rc == ERROR_SUCCESS).then_some(data)
}

pub fn reg_set_string(hklm: bool, key: &str, value: &str, data: &str) -> Res<()> {
    let k = wide(key);
    let v = wide(value);
    let d = wide(data);
    unsafe {
        let mut hk: HKEY = std::ptr::null_mut();
        let rc = RegCreateKeyExW(
            root(hklm),
            k.as_ptr(),
            0,
            std::ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            std::ptr::null(),
            &mut hk,
            std::ptr::null_mut(),
        );
        if rc != ERROR_SUCCESS {
            return Err(Error(format!("не удалось открыть раздел реестра {key}: {}", win_error(rc))));
        }
        let rc = RegSetValueExW(hk, v.as_ptr(), 0, REG_SZ, d.as_ptr().cast(), (d.len() * 2) as u32);
        RegCloseKey(hk);
        if rc != ERROR_SUCCESS {
            return Err(Error(format!("не удалось записать {value} в реестр: {}", win_error(rc))));
        }
    }
    Ok(())
}

/// Удалить значение; если его нет — не ошибка.
pub fn reg_delete_value(hklm: bool, key: &str, value: &str) -> Res<()> {
    let k = wide(key);
    let v = wide(value);
    unsafe {
        let mut hk: HKEY = std::ptr::null_mut();
        let rc = RegOpenKeyExW(root(hklm), k.as_ptr(), 0, KEY_SET_VALUE, &mut hk);
        if rc == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        if rc != ERROR_SUCCESS {
            return Err(Error(format!("не удалось открыть раздел реестра {key}: {}", win_error(rc))));
        }
        let rc = RegDeleteValueW(hk, v.as_ptr());
        RegCloseKey(hk);
        if rc != ERROR_SUCCESS && rc != ERROR_FILE_NOT_FOUND {
            return Err(Error(format!("не удалось удалить {value} из реестра: {}", win_error(rc))));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_captures_output_and_code() {
        let o = run(&["cmd", "/c", "echo hello& exit 3"], Duration::from_secs(10)).unwrap();
        assert_eq!(o.code, 3);
        assert_eq!(o.stdout.trim(), "hello");
        assert!(!o.stdout.contains('\r'));
    }

    #[test]
    fn run_timeout_kills() {
        let t0 = std::time::Instant::now();
        let e = run(&["ping", "-n", "30", "127.0.0.1"], Duration::from_millis(1500)).unwrap_err();
        assert_eq!(e.0, "ping не ответил за 1.5 с");
        assert!(t0.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn run_missing_exe_is_error() {
        assert!(run(&["no-such-tool-pipo.exe"], Duration::from_secs(5)).is_err());
    }

    #[test]
    fn own_process_is_visible() {
        let me = std::env::current_exe().unwrap();
        let name = me.file_name().unwrap().to_string_lossy().to_uppercase();
        assert!(process_running(&name));
        assert!(!process_running("no-such-process-pipo.exe"));
    }

    #[test]
    fn ping_localhost() {
        assert!(ping("127.0.0.1", Duration::from_secs(2)).is_some());
        assert!(ping("", Duration::from_millis(200)).is_none());
    }

    #[test]
    fn port_open_sees_listener() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        assert!(port_open("0.0.0.0", port, Duration::from_secs(1)));
        drop(l);
        assert!(!port_open("127.0.0.1", port, Duration::from_millis(300)));
    }

    #[test]
    fn registry_roundtrip_in_hkcu() {
        let key = format!(r"Software\PipoAlexeyTest-{}", std::process::id());
        reg_set_string(false, &key, "v", "значение \"с кавычками\"").unwrap();
        assert_eq!(reg_get_string(false, &key, "v").as_deref(), Some("значение \"с кавычками\""));
        reg_delete_value(false, &key, "v").unwrap();
        reg_delete_value(false, &key, "v").unwrap(); // второй раз — не ошибка
        assert_eq!(reg_get_string(false, &key, "v"), None);
        reg_delete_value(false, r"Software\PipoAlexeyNoSuchKey", "v").unwrap();
        unsafe {
            windows_sys::Win32::System::Registry::RegDeleteKeyW(HKEY_CURRENT_USER, wide(&key).as_ptr());
        }
    }

    #[test]
    fn own_process_started_recently() {
        let now = (crate::core::now() * 1000.0) as u64;
        let at = process_started(std::process::id()).unwrap();
        assert!(at <= now && now - at < 3_600_000, "{at} {now}");
        assert_eq!(process_started(std::process::id()), Some(at));
        assert_eq!(process_started(u32::MAX), None);
    }

    #[test]
    fn curl_path_in_system32() {
        assert!(curl_path().ends_with(r"System32\curl.exe"));
    }

    #[test]
    fn file_version_of_system_exe() {
        let v = file_version(&PathBuf::from(std::env::var("SystemRoot").unwrap()).join(r"System32\cmd.exe"));
        assert!(v.is_some_and(|v| v.split('.').count() == 4));
        assert_eq!(file_version(Path::new(r"C:\no\such.exe")), None);
    }

    #[test]
    fn win_error_has_no_suffix() {
        assert!(!win_error(5).contains("os error"));
    }
}

#[cfg(test)]
mod probe_tests {
    use super::*;

    #[test]
    fn split_service_cmdline() {
        assert_eq!(
            split_cmdline(r#""C:\Zapret\bin\winws.exe" --wf-tcp=80,443 --hostlist="C:\Zapret\lists\a b.txt""#),
            (r"C:\Zapret\bin\winws.exe".to_owned(), r#"--wf-tcp=80,443 --hostlist="C:\Zapret\lists\a b.txt""#.to_owned())
        );
        assert_eq!(split_cmdline("winws.exe --x"), ("winws.exe".to_owned(), "--x".to_owned()));
    }

    #[test]
    fn probe_reports_exit_and_output() {
        let out = probe(r#""C:\Windows\System32\cmd.exe" /c echo lua-error 1>&2 & exit 3"#, Duration::from_secs(5)).unwrap().unwrap();
        assert_eq!(out.code, 3);
        assert!(out.stderr.contains("lua-error"), "{:?}", out.stderr);
    }

    #[test]
    fn probe_kills_long_running() {
        let r = probe(r#""C:\Windows\System32\ping.exe" -n 30 127.0.0.1"#, Duration::from_millis(800)).unwrap();
        assert!(r.is_none());
    }

    /// Настоящее окно выбора файла: мелькнёт на экране и закроется само. cargo test -- --ignored live_file_dialog
    #[test]
    #[ignore]
    fn live_file_dialog() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW, WM_COMMAND};
        let answer = |title: &'static str, save: Option<&'static str>, button: usize| {
            let asked = std::thread::spawn(move || ask_file(title, save));
            for _ in 0..200 {
                let w = unsafe { FindWindowW(std::ptr::null(), wide(title).as_ptr()) };
                if !w.is_null() {
                    std::thread::sleep(Duration::from_millis(400));
                    unsafe { PostMessageW(w, WM_COMMAND, button, 0) };
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            asked.join().unwrap().unwrap()
        };
        let (ok, cancel) = (1, 2);
        assert_eq!(answer("Пипо: проверка отказа", Some("Перенос.json"), cancel), None);
        let saved = answer("Пипо: проверка сохранения", Some("Пипо Алексей 28.12.2026"), ok).unwrap();
        assert!(saved.is_absolute() && saved.ends_with("Пипо Алексей 28.12.2026.json"), "{}", saved.display());
        assert!(!saved.exists(), "окно только спрашивает");
        assert_eq!(answer("Пипо: проверка открытия", None, cancel), None);
    }
}

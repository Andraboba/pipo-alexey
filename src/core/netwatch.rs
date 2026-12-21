//! Какая программа с какими серверами говорит: сетевые события ядра Windows (ETW).
//!
//! В событиях есть номер процесса, адреса, порты и размер, но не содержимое пакетов. На диск ничего
//! не пишется. Нужны права администратора.

use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, ERROR_SUCCESS};
use windows_sys::Win32::System::Diagnostics::Etw::{
    CloseTrace, ControlTraceW, EnableTraceEx2, OpenTraceW, ProcessTrace, StartTraceW, CONTROLTRACE_HANDLE,
    EVENT_CONTROL_CODE_ENABLE_PROVIDER, EVENT_RECORD, EVENT_TRACE_CONTROL_STOP, EVENT_TRACE_LOGFILEW,
    EVENT_TRACE_PROPERTIES, EVENT_TRACE_REAL_TIME_MODE, PROCESSTRACE_HANDLE, PROCESS_TRACE_MODE_EVENT_RECORD,
    PROCESS_TRACE_MODE_REAL_TIME, TRACE_LEVEL_INFORMATION, WNODE_FLAG_TRACED_GUID,
};

use super::{winutil, Error, Res};
use crate::bail;

/// Microsoft-Windows-Kernel-Network
const PROVIDER: GUID = GUID::from_u128(0x7dd42a49_5329_4832_8dfd_43d979153a88);
/// KERNEL_NETWORK_KEYWORD_IPV4 | KERNEL_NETWORK_KEYWORD_IPV6
const KEYWORDS: u64 = 0x10 | 0x20;
const SESSION: &str = "PipoAlexeyGameCheck";
/// Больше разных соединений за одну проверку не запоминаем.
const MAX_PEERS: usize = 50_000;

/// Сервер, с которым говорила программа.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    pub ip: IpAddr,
    pub port: u16,
    pub udp: bool,
    /// пакетов туда и обратно
    pub sent: u32,
    pub recv: u32,
}

/// Программа и все её серверы; процессы с одним именем exe сложены вместе.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    pub name: String,
    pub path: String,
    pub peers: Vec<Peer>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct Key {
    pid: u32,
    ip: IpAddr,
    port: u16,
    udp: bool,
}

/// Событие → (с кем и через какой процесс, исходящее ли).
fn parse(id: u16, b: &[u8]) -> Option<(Key, bool)> {
    let (udp, v6, out) = match id {
        10 | 12 | 16 => (false, false, true),
        11 => (false, false, false),
        26 | 28 | 32 => (false, true, true),
        27 => (false, true, false),
        42 => (true, false, true),
        43 => (true, false, false),
        58 => (true, true, true),
        59 => (true, true, false),
        _ => return None,
    };
    // PID u32, size u32, daddr, saddr, dport, sport; адреса и порты в сетевом порядке байт
    let n = if v6 { 16 } else { 4 };
    if b.len() < 12 + 2 * n {
        return None;
    }
    let pid = u32::from_le_bytes(b[..4].try_into().ok()?);
    // TCP всегда пишет сервер в daddr, а у входящего UDP отправитель — в saddr
    let i = (udp && !out) as usize;
    let addr = &b[8 + i * n..8 + (i + 1) * n];
    let ip = if v6 {
        let a = Ipv6Addr::from(<[u8; 16]>::try_from(addr).ok()?);
        a.to_ipv4_mapped().map_or(IpAddr::V6(a), IpAddr::V4)
    } else {
        IpAddr::V4(Ipv4Addr::from(<[u8; 4]>::try_from(addr).ok()?))
    };
    let p = 8 + 2 * n + 2 * i;
    Some((Key { pid, ip, port: u16::from_be_bytes([b[p], b[p + 1]]), udp }, out))
}

/// Адрес в интернете: не локальная сеть, не широковещательный и не служебный.
fn is_public(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => {
            let o = a.octets();
            !(a.is_private()
                || a.is_loopback()
                || a.is_link_local()
                || a.is_multicast()
                || a.is_broadcast()
                || o[0] == 0
                || o[0] >= 240
                || (o[0] == 100 && (64..128).contains(&o[1])) // CGNAT
                || (o[0] == 198 && (18..20).contains(&o[1]))) // FakeIP у VPN-клиентов
        }
        IpAddr::V6(a) => a.segments()[0] & 0xe000 == 0x2000,
    }
}

#[derive(Default)]
struct Table(Mutex<HashMap<Key, (u32, u32)>>);

impl Table {
    fn lock(&self) -> MutexGuard<'_, HashMap<Key, (u32, u32)>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn add(&self, id: u16, data: &[u8]) {
        let Some((key, out)) = parse(id, data) else { return };
        // DNS, время и поиск устройств — не серверы игры
        if !is_public(&key.ip) || matches!(key.port, 53 | 123 | 853 | 1900 | 5353) {
            return;
        }
        let mut g = self.lock();
        if g.len() >= MAX_PEERS && !g.contains_key(&key) {
            return;
        }
        let e = g.entry(key).or_default();
        let n = if out { &mut e.0 } else { &mut e.1 };
        *n = n.saturating_add(1);
    }

    fn programs(&self, paths: &HashMap<u32, String>) -> Vec<Program> {
        let mut by: BTreeMap<String, (String, BTreeMap<(IpAddr, u16, bool), (u32, u32)>)> = BTreeMap::new();
        for (k, &(sent, recv)) in self.lock().iter() {
            let path = paths.get(&k.pid).cloned().unwrap_or_default();
            let name = Path::new(&path).file_name().map_or_else(|| format!("процесс {}", k.pid), |n| n.to_string_lossy().into_owned());
            let e = by.entry(name).or_insert_with(|| (path, BTreeMap::new())).1.entry((k.ip, k.port, k.udp)).or_default();
            e.0 = e.0.saturating_add(sent);
            e.1 = e.1.saturating_add(recv);
        }
        by.into_iter()
            .map(|(name, (path, peers))| Program {
                name,
                path,
                peers: peers.into_iter().map(|((ip, port, udp), (sent, recv))| Peer { ip, port, udp, sent, recv }).collect(),
            })
            .collect()
    }
}

unsafe extern "system" fn on_event(rec: *mut EVENT_RECORD) {
    // SAFETY: Windows передаёт живую запись; UserContext — наша Table, она переживает ProcessTrace
    unsafe {
        let Some(r) = rec.as_ref() else { return };
        let p = &r.EventHeader.ProviderId;
        if (p.data1, p.data2, p.data3, p.data4) != (PROVIDER.data1, PROVIDER.data2, PROVIDER.data3, PROVIDER.data4) {
            return;
        }
        let Some(table) = (r.UserContext as *const Table).as_ref() else { return };
        if !r.UserData.is_null() {
            table.add(r.EventHeader.EventDescriptor.Id, std::slice::from_raw_parts(r.UserData as *const u8, r.UserDataLength as usize));
        }
    }
}

/// Прочитать все события источника в table: живой сеанс (до его остановки) или файл .etl.
fn consume(session: Option<&str>, file: Option<&Path>, table: &Table) -> Res<()> {
    let mut name = session.map(winutil::wide);
    let mut path = file.map(winutil::wide);
    // SAFETY: структура из нулей допустима, строки и table живут до конца функции
    unsafe {
        let mut log: EVENT_TRACE_LOGFILEW = std::mem::zeroed();
        log.LoggerName = name.as_mut().map_or(std::ptr::null_mut(), |n| n.as_mut_ptr());
        log.LogFileName = path.as_mut().map_or(std::ptr::null_mut(), |n| n.as_mut_ptr());
        log.Anonymous1.ProcessTraceMode = PROCESS_TRACE_MODE_EVENT_RECORD | if session.is_some() { PROCESS_TRACE_MODE_REAL_TIME } else { 0 };
        log.Anonymous2.EventRecordCallback = Some(on_event);
        log.Context = table as *const Table as *mut c_void;
        let h: PROCESSTRACE_HANDLE = OpenTraceW(&mut log);
        if h.Value == u64::MAX || h.Value == u32::MAX as u64 {
            bail!("не удалось прочитать события сети: {}", winutil::last_error());
        }
        let rc = ProcessTrace(&h, 1, std::ptr::null(), std::ptr::null());
        CloseTrace(h);
        if rc != ERROR_SUCCESS {
            bail!("чтение событий сети прервалось: {}", winutil::win_error(rc));
        }
    }
    Ok(())
}

#[repr(C)]
struct Props {
    p: EVENT_TRACE_PROPERTIES,
    /// сюда Windows пишет имя сеанса
    name: [u16; 128],
}

fn props() -> Props {
    // SAFETY: простые числа, нули допустимы
    let mut p: Props = unsafe { std::mem::zeroed() };
    p.p.Wnode.BufferSize = std::mem::size_of::<Props>() as u32;
    p.p.Wnode.Flags = WNODE_FLAG_TRACED_GUID;
    p.p.Wnode.ClientContext = 1;
    p.p.BufferSize = 64; // КБ
    p.p.LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
    p.p.FlushTimer = 1;
    p.p.LoggerNameOffset = std::mem::offset_of!(Props, name) as u32;
    p
}

/// Живой сеанс. Windows не закрывает его вместе с программой, поэтому останавливаем сами.
struct Session(());

impl Session {
    fn start() -> Res<Session> {
        let name = winutil::wide(SESSION);
        let mut h: CONTROLTRACE_HANDLE = unsafe { std::mem::zeroed() };
        // SAFETY: Props целиком наш, имя с нулём на конце
        let mut rc = unsafe { StartTraceW(&mut h, name.as_ptr(), &mut props().p) };
        if rc == ERROR_ALREADY_EXISTS {
            // остался после аварийного завершения
            stop_session();
            rc = unsafe { StartTraceW(&mut h, name.as_ptr(), &mut props().p) };
        }
        if rc != ERROR_SUCCESS {
            bail!("Windows не дала слушать сеть: {}", winutil::win_error(rc));
        }
        let s = Session(());
        let rc = unsafe {
            EnableTraceEx2(h, &PROVIDER, EVENT_CONTROL_CODE_ENABLE_PROVIDER, TRACE_LEVEL_INFORMATION as u8, KEYWORDS, 0, 0, std::ptr::null())
        };
        if rc != ERROR_SUCCESS {
            bail!("Windows не дала слушать сеть: {}", winutil::win_error(rc));
        }
        Ok(s)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        stop_session();
    }
}

fn stop_session() {
    let name = winutil::wide(SESSION);
    // SAFETY: останавливаем по имени, структура наша
    unsafe {
        ControlTraceW(std::mem::zeroed(), name.as_ptr(), &mut props().p, EVENT_TRACE_CONTROL_STOP);
    }
}

/// Слушать сеть, пока go возвращает true (примерно дважды в секунду, с тем, что уже видно).
pub fn listen(mut go: impl FnMut(&[Program]) -> bool) -> Res<Vec<Program>> {
    let session = Session::start()?;
    let table = Arc::new(Table::default());
    let t = table.clone();
    let reader = std::thread::Builder::new()
        .name("netwatch".into())
        .spawn(move || consume(Some(SESSION), None, &t))
        .map_err(|e| Error(e.to_string()))?;
    let mut paths = HashMap::new();
    loop {
        std::thread::sleep(Duration::from_millis(500));
        // пути — сразу: к концу проверки игру могут уже закрыть
        learn_paths(&table, &mut paths);
        if !go(&table.programs(&paths)) || reader.is_finished() {
            break;
        }
    }
    drop(session); // дочитает остаток и закончит поток
    reader.join().map_err(|_| Error("сбой чтения событий сети".into()))??;
    learn_paths(&table, &mut paths);
    Ok(table.programs(&paths))
}

fn learn_paths(table: &Table, paths: &mut HashMap<u32, String>) {
    let mut new: Vec<u32> = table.lock().keys().map(|k| k.pid).filter(|p| !paths.contains_key(p)).collect();
    new.sort_unstable();
    new.dedup();
    if new.is_empty() {
        return;
    }
    let names: HashMap<u32, String> = winutil::processes().into_iter().collect();
    for pid in new {
        // защищённый процесс путь не отдаёт — хватит и имени
        if let Some(p) = winutil::process_path(pid).or_else(|| names.get(&pid).cloned()) {
            paths.insert(pid, p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(pid: u32, daddr: &str, dport: u16, saddr: &str, sport: u16) -> Vec<u8> {
        let mut b = pid.to_le_bytes().to_vec();
        b.extend(100u32.to_le_bytes());
        for a in [daddr, saddr] {
            match a.parse::<IpAddr>().unwrap() {
                IpAddr::V4(a) => b.extend(a.octets()),
                IpAddr::V6(a) => b.extend(a.octets()),
            }
        }
        b.extend(dport.to_be_bytes());
        b.extend(sport.to_be_bytes());
        b.extend([0; 8]);
        b
    }

    fn peer(id: u16, b: &[u8]) -> (String, u16, bool, bool) {
        let (k, out) = parse(id, b).unwrap();
        assert_eq!(k.pid, 7);
        (k.ip.to_string(), k.port, k.udp, out)
    }

    #[test]
    fn server_side_is_picked_by_direction() {
        let (me, srv) = ("192.168.1.5", "166.117.146.97");
        assert_eq!(peer(42, &ev(7, srv, 15032, me, 53046)), (srv.into(), 15032, true, true));
        assert_eq!(peer(43, &ev(7, me, 53046, srv, 15032)), (srv.into(), 15032, true, false));
        assert_eq!(peer(10, &ev(7, srv, 443, me, 5000)), (srv.into(), 443, false, true));
        assert_eq!(peer(11, &ev(7, srv, 443, me, 5000)), (srv.into(), 443, false, false));
        let (me6, srv6) = ("2a00:1::5", "2600:9000:a505::1");
        assert_eq!(peer(58, &ev(7, srv6, 15001, me6, 1)), (srv6.into(), 15001, true, true));
        assert_eq!(peer(59, &ev(7, me6, 1, srv6, 15001)), (srv6.into(), 15001, true, false));
        // IPv4 внутри IPv6-сокета — это обычный IPv4
        assert_eq!(peer(26, &ev(7, "::ffff:1.2.3.4", 443, "::ffff:10.0.0.1", 1)).0, "1.2.3.4");
        assert!(parse(42, &[0; 10]).is_none());
        assert!(parse(17, &[0; 64]).is_none());
    }

    #[test]
    fn only_internet_servers_are_counted() {
        for ip in ["10.0.0.1", "192.168.1.1", "127.0.0.1", "169.254.1.1", "224.0.0.251", "255.255.255.255", "100.64.0.1", "198.18.0.5", "::1", "fe80::1", "ff02::fb", "fd00::1"] {
            assert!(!is_public(&ip.parse().unwrap()), "{ip}");
        }
        for ip in ["166.117.146.97", "100.128.0.1", "2600:9000::1"] {
            assert!(is_public(&ip.parse().unwrap()), "{ip}");
        }
        let t = Table::default();
        t.add(42, &ev(1, "8.8.8.8", 53, "10.0.0.1", 9)); // DNS
        t.add(42, &ev(1, "10.0.0.9", 5000, "10.0.0.1", 9));
        assert!(t.lock().is_empty());
    }

    #[test]
    fn processes_of_one_program_are_merged() {
        let t = Table::default();
        for pid in [1, 2] {
            t.add(42, &ev(pid, "1.2.3.4", 9000, "10.0.0.1", 5));
        }
        t.add(43, &ev(1, "10.0.0.1", 5, "1.2.3.4", 9000));
        t.add(42, &ev(3, "5.6.7.8", 9000, "10.0.0.1", 5));
        let paths = HashMap::from([(1, r"C:\Game\game.exe".to_string()), (2, r"C:\Game\game.exe".to_string())]);
        let p = t.programs(&paths);
        assert_eq!(p.len(), 2);
        assert_eq!((p[0].name.as_str(), p[0].path.as_str()), ("game.exe", r"C:\Game\game.exe"));
        assert_eq!(p[0].peers, [Peer { ip: "1.2.3.4".parse().unwrap(), port: 9000, udp: true, sent: 2, recv: 1 }]);
        assert_eq!(p[1].name, "процесс 3");
    }

    /// Живая сеть, 3 секунды; нужны права администратора: cargo test live_session -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_session() {
        let mut n = 0;
        let r = listen(|_| {
            n += 1;
            n < 6
        });
        match r {
            Ok(p) => p.iter().for_each(|p| println!("{} — серверов {}", p.name, p.peers.len())),
            Err(e) => println!("ошибка: {e}"),
        }
    }

    /// Настоящая запись сети: PIPO_ETL=путь cargo test replay_etl -- --ignored --nocapture
    #[test]
    #[ignore]
    fn replay_etl() {
        let t = Table::default();
        consume(None, Some(Path::new(&std::env::var_os("PIPO_ETL").unwrap())), &t).unwrap();
        for p in t.programs(&HashMap::new()) {
            println!("{}", p.name);
            for x in p.peers.iter().filter(|x| x.udp) {
                println!("  {}:{} туда {} обратно {}", x.ip, x.port, x.sent, x.recv);
            }
        }
    }
}

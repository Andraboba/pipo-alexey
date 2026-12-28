//! Правила по программам. С версии 1.0.9 winws2 узнаёт, какой exe открыл соединение, и по нему выбирает профиль: игру
//! можно вести через запрет, не зная адресов её серверов, а VPN-клиент — не трогать, куда бы он ни ходил.
//!
//! Имена exe пишет «Сплит» двумя списками в lists\, команда winws2 собирается с ними. Сам winws2 их не перечитывает:
//! чтобы новое правило подействовало, запрет надо запустить заново.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use super::settings::read_text;
use super::{winutil, zapret};

/// Чьи соединения запрет не трогает и чьи обходит, к каким бы адресам они ни шли.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Programs {
    pub direct: Vec<String>,
    pub through: Vec<String>,
}

const DIRECT_FILE: &str = "apps-exclude-user.txt";
const THROUGH_FILE: &str = "apps-general-user.txt";
const DIRECT: &str = "pipo-direct";
const THROUGH: &str = "pipo-zapret";

impl Programs {
    pub fn read(zdir: &Path) -> Programs {
        let list = |name: &str| read_text(&zdir.join("lists").join(name)).map_or_else(|_| Vec::new(), |t| t.lines().filter_map(exe_name).collect());
        Programs { direct: list(DIRECT_FILE), through: list(THROUGH_FILE) }
    }

    /// Списки, как их читает read: (файл, текст).
    pub fn files(&self) -> [(&'static str, String); 2] {
        let text = |v: &[String]| v.iter().map(|exe| format!("{exe}\n")).collect::<String>();
        [(DIRECT_FILE, text(&self.direct)), (THROUGH_FILE, text(&self.through))]
    }

    /// Объявления списков для winws2: они должны стоять раньше профилей, которые на них ссылаются.
    pub fn lists(&self) -> Vec<String> {
        let list = |name: &str, exes: &[String]| (!exes.is_empty()).then(|| format!("--applist={name}:{}", exes.join(",")));
        [list(DIRECT, &self.direct), list(THROUGH, &self.through)].into_iter().flatten().collect()
    }

    /// Команда стратегии, которая знает эти программы. Соединения первых ловит пустой профиль впереди остальных. Для
    /// вторых у каждого профиля по IPSet рядом встаёт двойник: приёмы те же, но адрес может быть любым.
    pub fn teach(&self, args: Vec<String>) -> Vec<String> {
        // без учёта соединений winws2 с такими профилями не запускается
        if (self.direct.is_empty() && self.through.is_empty()) || zapret::untracked(&args) {
            return args;
        }
        let mut out = Vec::with_capacity(args.len() + 32);
        let mut args = args.into_iter().peekable();
        out.extend(args.next_if(|a| a == "--chdir"));
        out.extend(self.lists().into_iter().map(quoted));
        if !self.direct.is_empty() {
            out.extend([format!("--name={DIRECT}"), format!("--filter-applist={DIRECT}"), "--new".into()]);
        }
        let mut profile = Vec::new();
        loop {
            let arg = args.next();
            if let Some(a) = arg.as_ref().filter(|a| !is_new(a)) {
                profile.push(a.clone());
                continue;
            }
            let twin = (!self.through.is_empty()).then(|| twin(&profile)).flatten();
            out.append(&mut profile);
            if let Some(twin) = twin {
                out.push("--new".into());
                out.extend(twin);
            }
            match arg {
                Some(new) => out.push(new),
                None => return out,
            }
        }
    }
}

fn is_new(arg: &str) -> bool {
    arg == "--new" || arg.starts_with("--new=")
}

/// Тот же профиль по общему IPSet, но для программ. None — профиль не по IPSet.
fn twin(profile: &[String]) -> Option<Vec<String>> {
    // остальное — общие настройки: они стоят в команде вместе с первым профилем, а повторить можно не все
    const OF_PROFILE: [&str; 9] =
        ["--cookie", "--import=", "--filter-", "--ipset-exclude", "--hostlist-exclude", "--payload=", "--in-range=", "--out-range=", "--lua-desync="];
    let by_ipset = |a: &String| a.starts_with("--ipset=") && a.trim_end_matches('"').to_lowercase().ends_with("ipset-all.txt");
    if !profile.iter().any(by_ipset) || profile.iter().any(|a| a.starts_with("--template")) {
        return None;
    }
    let mut out: Vec<String> = profile.iter().filter(|a| OF_PROFILE.iter().any(|o| a.starts_with(o))).cloned().collect();
    out.push(format!("--filter-applist={THROUGH}"));
    Some(out)
}

/// Аргумент «ключ=значение», готовый для командной строки: кавычки нужны только значениям с пробелами.
pub(super) fn quoted(arg: String) -> String {
    match arg.split_once('=') {
        Some((key, value)) if value.contains(' ') => format!("{key}=\"{value}\""),
        _ => arg,
    }
}

/// «C:\Program Files\Happ\Happ.exe» и «Happ.exe» → «happ.exe». None — это не программа. Запятую winws2 принял бы за
/// начало следующего имени, а «%…%» Windows подменила бы в команде службы.
pub fn exe_name(raw: &str) -> Option<String> {
    let v = raw.trim().trim_matches('"').trim();
    let name = v.rsplit('\\').next()?.trim().to_lowercase();
    let odd = |c: char| c.is_control() || matches!(c, '/' | ':' | ',' | '%' | '"' | '<' | '>' | '|' | '*' | '?');
    let stem = name.strip_suffix(".exe")?;
    (!stem.is_empty() && !name.contains(odd) && !v.contains('/') && name.chars().count() <= 120).then_some(name)
}

/// Программа, у которой сейчас есть соединения.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Online {
    /// с него начинается порядок: VPN-клиенты первыми
    not_vpn: bool,
    pub exe: String,
}

impl Online {
    pub fn vpn(&self) -> bool {
        !self.not_vpn
    }
}

/// Клиенты, которые сами держат соединение со своим сервером: для обхода блокировок и рабочие. WireGuard здесь нет: его
/// ведёт драйвер, а не программа.
const VPN: &[&str] = &[
    "xray", "v2ray", "v2rayn", "sing-box", "happ", "happd", "hiddify", "hiddifycli", "nekoray", "nekobox", "nekobox_core", "throne", "clash",
    "clash-verge", "verge-mihomo", "mihomo", "flclash", "flclashcore", "tun2socks", "outline", "openvpn",
    // Cisco, Fortinet, Palo Alto, Check Point, Ivanti, SoftEther и сети поверх интернета
    "openvpnconnect", "vpnagent", "fortisslvpndaemon", "pangps", "tracsrvwrapper", "pulsesecureservice", "vpnclient_x64", "tailscaled",
    "zerotier-one_x64", "netbird",
];

/// Части Windows и сам запрет: правил для них не заводят.
const NOT_FOR_RULES: &[&str] =
    &["svchost.exe", "lsass.exe", "services.exe", "wininit.exe", "spoolsv.exe", "searchhost.exe", "winws.exe", "winws2.exe", "pipoalexey.exe"];

/// Программы, которые сейчас ходят в сеть: из них выбирают, для кого завести правило.
pub fn online() -> Vec<Online> {
    let pids = winutil::pids_online();
    let names = winutil::processes().into_iter().filter(|(pid, _)| pids.contains(pid)).filter_map(|(_, name)| exe_name(&name));
    sorted(names)
}

fn sorted(names: impl Iterator<Item = String>) -> Vec<Online> {
    let vpn = |exe: &str| VPN.contains(&exe.trim_end_matches(".exe"));
    let known = |exe: &String| !NOT_FOR_RULES.contains(&exe.as_str());
    let all: BTreeSet<Online> = names.filter(known).map(|exe| Online { not_vpn: !vpn(&exe), exe }).collect();
    all.into_iter().collect()
}

/// Понимает ли winws2 этого набора правила по программам.
pub fn known_to(pack: &Path) -> bool {
    type Seen = BTreeMap<PathBuf, (u64, Option<SystemTime>, bool)>;
    static SEEN: Mutex<Seen> = Mutex::new(BTreeMap::new());
    const OPTION: &[u8] = b"filter-applist";
    let exe = zapret::winws_exe(pack);
    let Ok(meta) = std::fs::metadata(&exe) else { return false };
    let stamp = (meta.len(), meta.modified().ok());
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((len, at, known)) = seen.get(&exe) {
        if (*len, *at) == stamp {
            return *known;
        }
    }
    let known = std::fs::read(&exe).is_ok_and(|b| b.windows(OPTION.len()).any(|w| w == OPTION));
    seen.insert(exe, (stamp.0, stamp.1, known));
    known
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &str) -> Vec<String> {
        s.split(' ').map(str::to_owned).collect()
    }

    fn programs(direct: &[&str], through: &[&str]) -> Programs {
        let own = |v: &[&str]| v.iter().map(|s| s.to_string()).collect();
        Programs { direct: own(direct), through: own(through) }
    }

    const STRATEGY: &str = "--chdir --wf-tcp-out=80,443 --lua-init=@C:\\Z\\lua\\blobs.lua --name=quic --filter-udp=443 \
         --ipset=C:\\Z\\lists\\ipset-all.txt --ipset-exclude=C:\\Z\\lists\\ipset-exclude.txt --payload=quic_initial --lua-desync=fake \
         --new --name=domain --filter-tcp=443 --hostlist=C:\\Z\\lists\\list-general.txt --lua-desync=multisplit --new=games \
         --filter-udp=1024-65535 --ipset=C:\\Z\\lists\\ipset-all.txt --import=i --out-range=-n2 --lua-desync=fake:repeats=10";

    #[test]
    fn excluded_programs_meet_an_empty_profile_first() {
        let got = programs(&["happ.exe", "my vpn.exe"], &[]).teach(args(STRATEGY)).join(" ");
        let head = "--chdir --applist=\"pipo-direct:happ.exe,my vpn.exe\" --name=pipo-direct --filter-applist=pipo-direct --new ";
        assert_eq!(got, STRATEGY.replacen("--chdir ", head, 1), "сама стратегия не изменилась");
    }

    #[test]
    fn chosen_programs_get_a_twin_of_every_address_profile() {
        let got = programs(&[], &["game.exe"]).teach(args(STRATEGY));
        let profiles: Vec<Vec<String>> = got.split(|a| is_new(a)).map(<[String]>::to_vec).collect();
        assert_eq!(profiles.len(), 5, "три своих и двойники у двух, что идут по адресам: {got:?}");
        assert_eq!(got[..2], ["--chdir", "--applist=pipo-zapret:game.exe"], "список объявлен раньше, чем понадобится");
        let twin = "--filter-udp=443 --ipset-exclude=C:\\Z\\lists\\ipset-exclude.txt --payload=quic_initial --lua-desync=fake --filter-applist=pipo-zapret";
        assert_eq!(profiles[1], args(twin), "без IPSet, без общих настроек, исключения на месте");
        assert_eq!(profiles[2], args("--name=domain --filter-tcp=443 --hostlist=C:\\Z\\lists\\list-general.txt --lua-desync=multisplit"));
        // --filter-applist последним: --import заменяет то, что задано до него
        assert_eq!(profiles[4], args("--filter-udp=1024-65535 --import=i --out-range=-n2 --lua-desync=fake:repeats=10 --filter-applist=pipo-zapret"));
        assert!(got.contains(&"--new=games".to_owned()), "имя следующего профиля не потерялось");
    }

    #[test]
    fn nothing_changes_without_rules_or_connection_tracking() {
        assert_eq!(Programs::default().teach(args(STRATEGY)), args(STRATEGY));
        let blind = STRATEGY.replacen("--chdir", "--chdir --ctrack-disable=1", 1);
        assert_eq!(programs(&["a.exe"], &["b.exe"]).teach(args(&blind)), args(&blind), "с таким фильтром winws2 не запустился бы");
        let tracked = STRATEGY.replacen("--chdir", "--chdir --ctrack-disable=0", 1);
        assert_ne!(programs(&["a.exe"], &[]).teach(args(&tracked)), args(&tracked));
    }

    #[test]
    fn exe_is_told_from_sites_and_paths() {
        assert_eq!(exe_name(r#" "C:\Program Files\Happ\Happ.exe" "#).as_deref(), Some("happ.exe"));
        assert_eq!(exe_name("Мир Танков.EXE").as_deref(), Some("мир танков.exe"));
        for no in ["example.com", "https://site.com/setup.exe", "site.com/setup.exe", ".exe", "a,b.exe", "%temp%.exe", "", "exe", "*.exe"] {
            assert_eq!(exe_name(no), None, "{no}");
        }
    }

    #[test]
    fn vpn_clients_come_first() {
        let names = ["Discord.exe", "svchost.exe", "xray.exe", "chrome.exe", "PanGPS.exe", "Discord.exe", "Happ.exe", "winws2.exe"];
        let got = sorted(names.iter().filter_map(|n| exe_name(n)));
        assert_eq!(got.iter().map(|o| o.exe.as_str()).collect::<Vec<_>>(), ["happ.exe", "pangps.exe", "xray.exe", "chrome.exe", "discord.exe"]);
        assert_eq!(got.iter().filter(|o| o.vpn()).count(), 3);
    }

    /// Кто сейчас в сети: cargo test -- --ignored --nocapture live_online
    #[test]
    #[ignore]
    fn live_online() {
        let start = std::time::Instant::now();
        let all = online();
        println!("за {:?}: {}", start.elapsed(), all.iter().map(|o| format!("{}{}", o.exe, if o.vpn() { " (VPN)" } else { "" })).collect::<Vec<_>>().join(", "));
        assert!(!all.is_empty());
    }

    #[test]
    fn new_enough_winws_is_recognised_even_after_an_update() {
        let pack = zapret::testkit::temp_dir("programs");
        let exe = zapret::winws_exe(&pack);
        assert!(!known_to(&pack), "набора ещё нет");
        zapret::testkit::write(&exe, "winws2 1.0.8 hostlist-auto");
        assert!(!known_to(&pack));
        zapret::testkit::write(&exe, "winws2 1.0.9 hostlist-auto\0filter-applist\0");
        assert!(known_to(&pack));
        let _ = std::fs::remove_dir_all(&pack);
    }
}

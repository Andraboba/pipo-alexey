//! Брандмауэр Windows: пустить к программе соединения из домашней сети. Правило у нас одно, для прокси Telegram. Сеть
//! в нём названа подсетью: ноутбук в кафе не должен пускать соседей по столикам.
//!
//! Действующие правила читаем из реестра: перебирать сотни их через COM долго, а смотрим часто. Меняем через COM, как и
//! полагается: реестр брандмауэр сам не перечитывает.

use std::path::Path;

use windows::core::BSTR;
use windows::Win32::Foundation::VARIANT_TRUE;
use windows::Win32::NetworkManagement::WindowsFirewall::{
    INetFwPolicy2, INetFwRule, INetFwRules, NetFwPolicy2, NetFwRule, NET_FW_ACTION_ALLOW, NET_FW_PROFILE2_ALL, NET_FW_RULE_DIR_IN,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};

use super::{winutil, zapret, Error, Res};

const NAME: &str = "Пипо Алексей: прокси Telegram";
const RULES: &str = r"SYSTEM\CurrentControlSet\Services\SharedAccess\Parameters\FirewallPolicy\FirewallRules";
const TCP: &str = "6";

/// Действующее правило для входящих соединений.
#[derive(Debug, PartialEq)]
struct Incoming {
    block: bool,
    name: String,
    app: String,
    /// None — любой
    port: Option<String>,
    /// откуда; None — откуда угодно
    from: Option<String>,
}

/// Строка реестра: «v2.33|Action=Allow|Active=TRUE|Dir=In|Protocol=6|LPort=1443|RA4=192.168.1.0/255.255.255.0|App=C:\…\TgWsProxy.exe|Name=…|».
fn incoming(line: &str) -> Option<Incoming> {
    let field = |key: &str| line.split('|').find_map(|f| f.strip_prefix(key)?.strip_prefix('=')).map(str::to_owned);
    let tcp = field("Protocol").is_none_or(|p| p == TCP);
    (field("Active")? == "TRUE" && field("Dir")? == "In" && tcp).then_some(())?;
    Some(Incoming { block: field("Action")? == "Block", name: field("Name")?, app: field("App")?, port: field("LPort"), from: field("RA4") })
}

/// Правила для этой программы.
fn rules_for(exe: &Path) -> Vec<Incoming> {
    rules_of(&winutil::reg_strings(true, RULES), exe)
}

fn rules_of(lines: &[String], exe: &Path) -> Vec<Incoming> {
    let exe = exe.to_string_lossy().to_lowercase();
    lines.iter().filter_map(|l| incoming(l)).filter(|r| r.app.to_lowercase() == exe).collect()
}

/// Запрет сильнее разрешения: Windows ставит его сама, если на её вопрос о программе ответили «Отмена».
fn opened(rules: &[Incoming], port: u16, subnet: &str) -> bool {
    let port = port.to_string();
    let ours = |r: &Incoming| r.name == NAME && r.port.as_ref() == Some(&port) && r.from.as_deref() == Some(subnet);
    rules.iter().any(|r| !r.block && ours(r)) && !rules.iter().any(|r| r.block)
}

/// Брандмауэр не работает: пускают всех, а правила менять некому.
fn off() -> bool {
    zapret::service_state("MpsSvc").as_deref() != Some("running")
}

/// Пускает ли брандмауэр эту подсеть к программе на этот порт.
pub fn is_open(exe: &Path, port: u16, subnet: &str) -> bool {
    off() || opened(&rules_for(exe), port, subnet)
}

/// Пускать к программе на этот порт соединения из этой подсети. Сеть одна: вторую называют вместо первой.
pub fn open(exe: &Path, port: u16, subnet: &str) -> Res<()> {
    if off() {
        return Ok(());
    }
    with_rules(|rules| unsafe {
        let _ = rules.Remove(&BSTR::from(NAME)); // от прежней папки или порта
        // запреты Windows ставит парой, для TCP и UDP, под одним именем, а убирается за раз только один
        for _ in 0..8 {
            let Some(block) = rules_for(exe).into_iter().find(|r| r.block) else { break };
            rules.Remove(&BSTR::from(block.name))?;
        }
        rules.Add(&rule(exe, port, subnet)?)
    })
}

/// Больше не пускать.
pub fn close() -> Res<()> {
    with_rules(|rules| unsafe { rules.Remove(&BSTR::from(NAME)) })
}

unsafe fn rule(exe: &Path, port: u16, subnet: &str) -> windows::core::Result<INetFwRule> {
    unsafe {
        let r: INetFwRule = CoCreateInstance(&NetFwRule, None, CLSCTX_INPROC_SERVER)?;
        r.SetName(&BSTR::from(NAME))?;
        r.SetDescription(&BSTR::from("Телефон в домашней сети ходит в Telegram через TG WS Proxy на этом компьютере"))?;
        r.SetApplicationName(&BSTR::from(exe.to_string_lossy().as_ref()))?;
        r.SetProtocol(6)?; // порт можно назвать только после протокола
        r.SetLocalPorts(&BSTR::from(port.to_string()))?;
        r.SetRemoteAddresses(&BSTR::from(subnet))?;
        r.SetDirection(NET_FW_RULE_DIR_IN)?;
        // домашнюю сеть Windows часто считает общедоступной, поэтому профили все
        r.SetProfiles(NET_FW_PROFILE2_ALL.0)?;
        r.SetAction(NET_FW_ACTION_ALLOW)?;
        r.SetEnabled(VARIANT_TRUE)?;
        Ok(r)
    }
}

fn with_rules(work: impl FnOnce(&INetFwRules) -> windows::core::Result<()>) -> Res<()> {
    let policy = || unsafe { CoCreateInstance::<_, INetFwPolicy2>(&NetFwPolicy2, None, CLSCTX_INPROC_SERVER) };
    winutil::with_com(|| policy().and_then(|p| unsafe { p.Rules() }).and_then(|rules| work(&rules)))
        .map_err(|e| Error(format!("брандмауэр Windows не принял правило: {}", e.message())))
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = r"C:\Users\me\TgWsProxy.exe";
    const HOME: &str = "192.168.1.0/255.255.255.0";

    fn line(action: &str, active: &str, dir: &str, protocol: &str, name: &str) -> String {
        format!(r"v2.33|Action={action}|Active={active}|Dir={dir}|{protocol}LPort=1443|RA4=192.168.1.0/255.255.255.0|App=c:\users\ME\tgwsproxy.exe|Name={name}|")
    }

    #[test]
    fn telegram_is_let_in_only_by_our_rule() {
        let open = |lines: &[String], port| opened(&rules_of(lines, Path::new(EXE)), port, HOME);
        let ours = line("Allow", "TRUE", "In", "Protocol=6|", NAME);
        assert!(open(std::slice::from_ref(&ours), 1443));
        assert!(!open(std::slice::from_ref(&ours), 1444), "в прокси сменили порт");
        for other in [
            line("Allow", "FALSE", "In", "Protocol=6|", NAME),
            line("Allow", "TRUE", "Out", "Protocol=6|", NAME),
            line("Allow", "TRUE", "In", "Protocol=17|", NAME),
            ours.replace("tgwsproxy.exe", "other.exe"),
            ours.replace("192.168.1.0", "192.168.0.0"), // открывали в другой сети
        ] {
            assert!(!open(std::slice::from_ref(&other), 1443), "{other}");
        }
        assert!(!open(&[], 1443));
    }

    #[test]
    fn refusal_in_the_windows_question_beats_our_rule() {
        let ours = line("Allow", "TRUE", "In", "Protocol=6|", NAME);
        let open = |other: String| opened(&rules_of(&[ours.clone(), other], Path::new(EXE)), 1443, HOME);
        assert!(!open(line("Block", "TRUE", "In", "Protocol=6|", "tgwsproxy.exe")));
        assert!(!open(line("Block", "TRUE", "In", "", "tgwsproxy.exe")), "для любого протокола");
        assert!(open(line("Block", "TRUE", "In", "Protocol=17|", "tgwsproxy.exe")), "UDP прокси не нужен");
        assert!(open(line("Block", "FALSE", "In", "Protocol=6|", "tgwsproxy.exe")));
    }

    /// Правила этого компьютера читаются, а наше Windows понимает. Ничего не меняет.
    #[test]
    #[ignore]
    fn live_rules() {
        let t = std::time::Instant::now();
        let lines = winutil::reg_strings(true, RULES);
        let found = lines.iter().filter_map(|l| incoming(l)).count();
        println!("правил {}, входящих для программ {found}, {} мс", lines.len(), t.elapsed().as_millis());
        assert!(lines.len() > 50 && found > 5 && !off());
        with_rules(|_| unsafe {
            let r = rule(Path::new(EXE), 1443, HOME)?;
            println!("{} | {} | {} | {} | {}", r.Name()?, r.ApplicationName()?, r.LocalPorts()?, r.RemoteAddresses()?, r.Profiles()?);
            assert_eq!(r.RemoteAddresses()?.to_string(), HOME, "так подсеть и ляжет в реестр");
            Ok(())
        })
        .unwrap();
    }
}

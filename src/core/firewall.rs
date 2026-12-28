//! Брандмауэр Windows: пустить к программе соединения из домашней сети. Правило у нас одно, для прокси Telegram.
//!
//! Действующие правила читаем из реестра: перебирать сотни их через COM долго, а смотрим часто. Меняем через COM, как и
//! полагается: реестр брандмауэр сам не перечитывает.

use std::path::Path;

use windows::core::BSTR;
use windows::Win32::Foundation::VARIANT_TRUE;
use windows::Win32::NetworkManagement::WindowsFirewall::{
    INetFwPolicy2, INetFwRule, INetFwRules, NetFwPolicy2, NetFwRule, NET_FW_ACTION_ALLOW, NET_FW_PROFILE2_ALL, NET_FW_RULE_DIR_IN,
};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};

use super::{winutil, Error, Res};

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
}

/// Строка реестра: «v2.33|Action=Allow|Active=TRUE|Dir=In|Protocol=6|LPort=1443|App=C:\…\TgWsProxy.exe|Name=…|».
fn incoming(line: &str) -> Option<Incoming> {
    let field = |key: &str| line.split('|').find_map(|f| f.strip_prefix(key)?.strip_prefix('=')).map(str::to_owned);
    let tcp = field("Protocol").is_none_or(|p| p == TCP);
    (field("Active")? == "TRUE" && field("Dir")? == "In" && tcp).then_some(())?;
    Some(Incoming { block: field("Action")? == "Block", name: field("Name")?, app: field("App")?, port: field("LPort") })
}

/// Правила для этой программы.
fn rules_of(lines: &[String], exe: &Path) -> Vec<Incoming> {
    let exe = exe.to_string_lossy().to_lowercase();
    lines.iter().filter_map(|l| incoming(l)).filter(|r| r.app.to_lowercase() == exe).collect()
}

/// Запрет сильнее разрешения: Windows ставит его сама, если на её вопрос о программе ответили «Отмена».
fn lets(rules: &[Incoming], port: u16) -> bool {
    let port = port.to_string();
    rules.iter().any(|r| !r.block && r.name == NAME && r.port.as_ref() == Some(&port)) && !rules.iter().any(|r| r.block)
}

/// Пускает ли брандмауэр домашнюю сеть к программе на этот порт.
pub fn lets_in(exe: &Path, port: u16) -> bool {
    lets(&rules_of(&winutil::reg_strings(true, RULES), exe), port)
}

/// Пускать к программе на этот порт соединения из своей сети, но не из интернета.
pub fn let_in(exe: &Path, port: u16) -> Res<()> {
    let blocks: Vec<String> = rules_of(&winutil::reg_strings(true, RULES), exe).into_iter().filter(|r| r.block).map(|r| r.name).collect();
    with_rules(|rules| unsafe {
        let _ = rules.Remove(&BSTR::from(NAME)); // от прежней папки или порта
        for name in &blocks {
            rules.Remove(&BSTR::from(name))?;
        }
        rules.Add(&rule(exe, port)?)
    })
}

/// Больше не пускать.
pub fn shut() -> Res<()> {
    with_rules(|rules| unsafe { rules.Remove(&BSTR::from(NAME)) })
}

unsafe fn rule(exe: &Path, port: u16) -> windows::core::Result<INetFwRule> {
    unsafe {
        let r: INetFwRule = CoCreateInstance(&NetFwRule, None, CLSCTX_INPROC_SERVER)?;
        r.SetName(&BSTR::from(NAME))?;
        r.SetDescription(&BSTR::from("Телефон в домашней сети ходит в Telegram через TG WS Proxy на этом компьютере"))?;
        r.SetApplicationName(&BSTR::from(exe.to_string_lossy().as_ref()))?;
        r.SetProtocol(6)?; // порт можно назвать только после протокола
        r.SetLocalPorts(&BSTR::from(port.to_string()))?;
        r.SetRemoteAddresses(&BSTR::from("LocalSubnet"))?;
        r.SetDirection(NET_FW_RULE_DIR_IN)?;
        // домашнюю сеть Windows часто считает общедоступной, поэтому профили все
        r.SetProfiles(NET_FW_PROFILE2_ALL.0)?;
        r.SetAction(NET_FW_ACTION_ALLOW)?;
        r.SetEnabled(VARIANT_TRUE)?;
        Ok(r)
    }
}

fn with_rules(work: impl FnOnce(&INetFwRules) -> windows::core::Result<()>) -> Res<()> {
    unsafe {
        let ours = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let done = CoCreateInstance::<_, INetFwPolicy2>(&NetFwPolicy2, None, CLSCTX_INPROC_SERVER).and_then(|p| p.Rules()).and_then(|rules| work(&rules));
        if ours {
            CoUninitialize();
        }
        done.map_err(|e| Error(format!("брандмауэр Windows не принял правило: {}", e.message())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = r"C:\Users\me\TgWsProxy.exe";

    fn line(action: &str, active: &str, dir: &str, protocol: &str, name: &str) -> String {
        format!(r"v2.33|Action={action}|Active={active}|Dir={dir}|{protocol}LPort=1443|RA4=LocalSubnet|RA6=LocalSubnet|App=c:\users\ME\tgwsproxy.exe|Name={name}|")
    }

    #[test]
    fn telegram_is_let_in_only_by_our_rule() {
        let lets = |lines: &[String], port| lets(&rules_of(lines, Path::new(EXE)), port);
        let ours = line("Allow", "TRUE", "In", "Protocol=6|", NAME);
        assert!(lets(std::slice::from_ref(&ours), 1443));
        assert!(!lets(std::slice::from_ref(&ours), 1444), "в прокси сменили порт");
        for other in [
            line("Allow", "FALSE", "In", "Protocol=6|", NAME),
            line("Allow", "TRUE", "Out", "Protocol=6|", NAME),
            line("Allow", "TRUE", "In", "Protocol=17|", NAME),
            ours.replace("tgwsproxy.exe", "other.exe"),
        ] {
            assert!(!lets(std::slice::from_ref(&other), 1443), "{other}");
        }
        assert!(!lets(&[], 1443));
    }

    #[test]
    fn refusal_in_the_windows_question_beats_our_rule() {
        let ours = line("Allow", "TRUE", "In", "Protocol=6|", NAME);
        let lets = |other: String| lets(&rules_of(&[ours.clone(), other], Path::new(EXE)), 1443);
        assert!(!lets(line("Block", "TRUE", "In", "Protocol=6|", "tgwsproxy.exe")));
        assert!(!lets(line("Block", "TRUE", "In", "", "tgwsproxy.exe")), "для любого протокола");
        assert!(lets(line("Block", "TRUE", "In", "Protocol=17|", "tgwsproxy.exe")), "UDP прокси не нужен");
        assert!(lets(line("Block", "FALSE", "In", "Protocol=6|", "tgwsproxy.exe")));
    }

    /// Правила этого компьютера читаются, а наше Windows понимает. Ничего не меняет.
    #[test]
    #[ignore]
    fn live_rules() {
        let t = std::time::Instant::now();
        let lines = winutil::reg_strings(true, RULES);
        let found = lines.iter().filter_map(|l| incoming(l)).count();
        println!("правил {}, входящих для программ {found}, {} мс", lines.len(), t.elapsed().as_millis());
        assert!(lines.len() > 50 && found > 5);
        with_rules(|_| unsafe {
            let r = rule(Path::new(EXE), 1443)?;
            println!("{} | {} | {} | {} | {}", r.Name()?, r.ApplicationName()?, r.LocalPorts()?, r.RemoteAddresses()?, r.Profiles()?);
            Ok(())
        })
        .unwrap();
    }
}

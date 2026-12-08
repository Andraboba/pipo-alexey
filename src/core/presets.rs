//! Каталог игровых пресетов: домены + ASN серверов + адреса для проверки.
//! КОНТРАКТ: данные переносятся из app/presets.py без изменений.
#![allow(unused)]

pub struct Asn {
    pub asn: u32,
    pub holder: &'static str,
}

pub struct Preset {
    pub id: &'static str,
    pub name: &'static str,
    /// high | medium | low
    pub confidence: &'static str,
    /// zapret | direct
    pub default_route: &'static str,
    pub probe: &'static [&'static str],
    pub domains: &'static [&'static str],
    pub asns: &'static [Asn],
    pub note: &'static str,
}

pub static PRESETS: &[Preset] = &[];

pub fn get(id: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.id == id)
}

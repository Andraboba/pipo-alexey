//! Цвета тёмной и светлой темы — те же токены, что были в tokens.css.

use super::gfx::Color;

#[derive(Clone, Copy)]
pub struct Theme {
    pub dark: bool,
    pub bg: Color,
    pub sunk: Color,
    pub panel: Color,
    pub raised: Color,
    pub line: Color,
    pub line2: Color,
    pub text: Color,
    pub muted: Color,
    pub faint: Color,
    pub btn: Color,
    pub btn_ink: Color,
    pub amber: Color,
    pub amber_soft: Color,
    pub teal: Color,
    pub teal_soft: Color,
    pub green: Color,
    pub red: Color,
    pub red_soft: Color,
}

pub const DARK: Theme = Theme {
    dark: true,
    bg: Color::rgb(0x14, 0x14, 0x15),
    sunk: Color::rgb(0x0f, 0x0f, 0x10),
    panel: Color::rgb(0x19, 0x19, 0x1b),
    raised: Color::rgb(0x23, 0x23, 0x25),
    line: Color::rgba(237, 237, 237, 0.08),
    line2: Color::rgba(237, 237, 237, 0.14),
    text: Color::rgb(0xed, 0xed, 0xed),
    muted: Color::rgb(0xa1, 0xa1, 0xa6),
    faint: Color::rgb(0x85, 0x85, 0x8b),
    btn: Color::rgb(0xed, 0xed, 0xed),
    btn_ink: Color::rgb(0x14, 0x14, 0x15),
    amber: Color::rgb(0xf2, 0xb3, 0x3d),
    amber_soft: Color::rgba(242, 179, 61, 0.12),
    teal: Color::rgb(0x4c, 0xc4, 0xbd),
    teal_soft: Color::rgba(76, 196, 189, 0.12),
    green: Color::rgb(0x4c, 0xc3, 0x8a),
    red: Color::rgb(0xe5, 0x48, 0x4d),
    red_soft: Color::rgba(229, 72, 77, 0.1),
};

pub const LIGHT: Theme = Theme {
    dark: false,
    bg: Color::rgb(0xfa, 0xfa, 0xfa),
    sunk: Color::rgb(0xf4, 0xf4, 0xf5),
    panel: Color::rgb(0xff, 0xff, 0xff),
    raised: Color::rgb(0xf4, 0xf4, 0xf5),
    line: Color::rgba(23, 23, 23, 0.08),
    line2: Color::rgba(23, 23, 23, 0.14),
    text: Color::rgb(0x17, 0x17, 0x17),
    muted: Color::rgb(0x52, 0x52, 0x52),
    faint: Color::rgb(0x73, 0x73, 0x73),
    btn: Color::rgb(0x17, 0x17, 0x17),
    btn_ink: Color::rgb(0xff, 0xff, 0xff),
    amber: Color::rgb(0xa8, 0x6b, 0x00),
    amber_soft: Color::rgba(201, 138, 15, 0.12),
    teal: Color::rgb(0x13, 0x75, 0x6f),
    teal_soft: Color::rgba(27, 143, 136, 0.1),
    green: Color::rgb(0x16, 0xa3, 0x4a),
    red: Color::rgb(0xdc, 0x26, 0x26),
    red_soft: Color::rgba(220, 38, 38, 0.07),
};

/// Светлая ли тема у приложений Windows (Параметры → Персонализация → Цвета).
pub fn system_light() -> bool {
    use windows_sys::Win32::System::Registry::*;
    let key: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\0".encode_utf16().collect();
    let val: Vec<u16> = "AppsUseLightTheme\0".encode_utf16().collect();
    let mut data: u32 = 0;
    let mut size = 4u32;
    let rc = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), val.as_ptr(), RRF_RT_REG_DWORD, std::ptr::null_mut(), &mut data as *mut u32 as *mut _, &mut size)
    };
    rc == 0 && data != 0
}

pub fn pick(setting: &str) -> Theme {
    match setting {
        "light" => LIGHT,
        "dark" => DARK,
        _ if system_light() => LIGHT,
        _ => DARK,
    }
}

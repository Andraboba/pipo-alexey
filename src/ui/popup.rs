//! Меню значка в трее, нарисованное тем же движком, что и окно (вместо серого системного меню).
//!
//! Работает как TrackPopupMenu: `track` показывает всплывающее окно у курсора, крутит свой цикл
//! сообщений и возвращает выбранный пункт (None — закрыли мимо или Esc).

use std::cell::RefCell;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, InvalidateRect, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::gfx::{self, Cmd, Color, Fonts, Rect};
use super::theme::Theme;
use super::ui::{Input, Persist, Ui};

const CLASS: &str = "PipoAlexeyPopup";

/// Строка меню.
pub enum Row {
    /// заголовок: логотип и название, не нажимается
    Head(String),
    /// переключатель: лампа, название, состояние справа
    Toggle { id: u32, lamp: String, label: String, state: String, on: bool, enabled: bool },
    /// обычный пункт
    Item { id: u32, label: String, danger: bool },
    Sep,
}

impl Row {
    fn id(&self) -> Option<u32> {
        match self {
            Row::Toggle { id, enabled: true, .. } | Row::Item { id, .. } => Some(*id),
            _ => None,
        }
    }
}

struct State {
    rows: Vec<Row>,
    th: Theme,
    s: f32,
    fonts: Fonts,
    st: Persist,
    cmds: Vec<Cmd>,
    w: i32,
    h: i32,
    hot: Option<usize>,
    done: bool,
    chosen: Option<u32>,
}

thread_local! {
    static POPUP: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Высоты строк в пикселях.
fn row_h(r: &Row, s: f32) -> i32 {
    let px = |v: f32| (v * s).round() as i32;
    match r {
        Row::Head(_) => px(44.0),
        Row::Toggle { .. } => px(40.0),
        Row::Item { .. } => px(34.0),
        Row::Sep => px(9.0),
    }
}

const PAD: f32 = 6.0;
const WIDTH: f32 = 272.0;

/// Прямоугольники строк внутри окна.
fn layout(rows: &[Row], s: f32) -> (Vec<Rect>, i32, i32) {
    let px = |v: f32| (v * s).round() as i32;
    let w = px(WIDTH);
    let mut y = px(PAD);
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let h = row_h(r, s);
        out.push(Rect::new(px(PAD), y, w - 2 * px(PAD), h));
        y += h;
    }
    (out, w, y + px(PAD))
}

fn hit(rows: &[Row], s: f32, x: i32, y: i32) -> Option<usize> {
    let (rects, ..) = layout(rows, s);
    rects.iter().position(|r| r.contains(x, y)).filter(|&i| rows[i].id().is_some())
}

fn draw(p: &mut State) {
    let inp = Input::default();
    let (rects, w, h) = layout(&p.rows, p.s);
    let mut ui = Ui::new(&p.fonts, p.th, p.s, &inp, &mut p.st, w, h);
    let th = ui.th;
    // фон: окно уже скруглено системой, рисуем панель с рамкой
    ui.rrect(Rect::new(0, 0, w, h), 8.0, th.panel, Some(th.line2));
    ui.under = th.panel;
    let f = ui.font(13.0, false);
    let fb = ui.font(13.0, true);
    for (i, (row, r)) in p.rows.iter().zip(&rects).enumerate() {
        let hot = p.hot == Some(i);
        if hot {
            ui.rrect(*r, 6.0, th.raised, None);
        }
        ui.under = if hot { th.raised } else { th.panel };
        match row {
            Row::Head(title) => {
                let sz = ui.px(22.0);
                ui.app_icon(r.x + ui.px(8.0), r.y + (r.h - sz) / 2, sz);
                ui.under = th.panel;
                ui.text(r.x + ui.px(40.0), r.y + (r.h - ui.lh(fb)) / 2, fb, th.text, title);
            }
            Row::Toggle { lamp, label, state, on, enabled, .. } => {
                let cy = r.y + r.h / 2;
                ui.lamp(r.x + ui.px(18.0), cy, lamp, true);
                let c = if *enabled { th.text } else { th.faint };
                ui.text(r.x + ui.px(36.0), r.y + (r.h - ui.lh(f)) / 2, f, c, label);
                // переключатель справа, как на «Пульте»
                let (sw, sh) = (ui.px(32.0), ui.px(18.0));
                let sr = Rect::new(r.r() - ui.px(10.0) - sw, cy - sh / 2, sw, sh);
                let track = if *on { th.green } else { th.line2 };
                ui.rrect(sr, 9.0, if *enabled { track } else { track.with_alpha(0.4) }, None);
                let kr = ui.px(6.0);
                let kx = if *on { sr.r() - ui.px(9.0) } else { sr.x + ui.px(9.0) };
                ui.circle(kx, cy, kr, if *enabled { Color::rgb(255, 255, 255) } else { th.faint });
                let fs = ui.font(12.0, false);
                ui.text_right(sr.x - ui.px(8.0), r.y + (r.h - ui.lh(fs)) / 2, fs, th.muted, state);
            }
            Row::Item { label, danger, .. } => {
                let c = if *danger && hot { th.red } else { th.text };
                ui.text(r.x + ui.px(12.0), r.y + (r.h - ui.lh(f)) / 2, f, c, label);
            }
            Row::Sep => ui.hline(r.x + ui.px(4.0), r.y + r.h / 2, r.w - ui.px(8.0), th.line),
        }
        ui.under = th.panel;
    }
    p.cmds = ui.finish().cmds;
    p.w = w;
    p.h = h;
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    POPUP.with(|p| p.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

fn lo(lp: LPARAM) -> i32 {
    (lp & 0xFFFF) as u16 as i16 as i32
}

fn hi(lp: LPARAM) -> i32 {
    ((lp >> 16) & 0xFFFF) as u16 as i16 as i32
}

unsafe extern "system" fn proc_(hw: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let redraw = |hw: HWND| unsafe { InvalidateRect(hw, null_mut(), 0) };
    match msg {
        WM_PAINT => {
            let done = with(|p| gfx::paint(hw, &p.cmds, &p.fonts, p.th.panel, null_mut()));
            if done.is_none() {
                return unsafe { DefWindowProcW(hw, msg, wp, lp) };
            }
            0
        }
        WM_ERASEBKGND => 1,
        WM_MOUSEMOVE => {
            let (x, y) = (lo(lp), hi(lp));
            if with(|p| {
                let h = hit(&p.rows, p.s, x, y);
                let ch = h != p.hot;
                p.hot = h;
                if ch {
                    draw(p);
                }
                ch
            }) == Some(true)
            {
                redraw(hw);
            }
            0
        }
        WM_LBUTTONUP => {
            let (x, y) = (lo(lp), hi(lp));
            with(|p| {
                if let Some(i) = hit(&p.rows, p.s, x, y) {
                    p.chosen = p.rows[i].id();
                    p.done = true;
                }
            });
            0
        }
        WM_KEYDOWN => {
            let vk = wp as u32;
            with(|p| {
                let ids: Vec<usize> = (0..p.rows.len()).filter(|&i| p.rows[i].id().is_some()).collect();
                if ids.is_empty() {
                    p.done = true;
                    return;
                }
                let cur = p.hot.and_then(|h| ids.iter().position(|&i| i == h));
                match vk {
                    0x1B => p.done = true,
                    0x26 => p.hot = Some(ids[cur.map(|c| (c + ids.len() - 1) % ids.len()).unwrap_or(ids.len() - 1)]),
                    0x28 => p.hot = Some(ids[cur.map(|c| (c + 1) % ids.len()).unwrap_or(0)]),
                    0x0D | 0x20 => {
                        if let Some(h) = p.hot {
                            p.chosen = p.rows[h].id();
                            p.done = true;
                        }
                    }
                    _ => {}
                }
                draw(p);
            });
            redraw(hw);
            0
        }
        // увели фокус (щелчок мимо, Alt+Tab) — закрыть, как системное меню
        WM_ACTIVATE if (wp & 0xFFFF) == 0 => {
            with(|p| p.done = true);
            0
        }
        WM_MOUSEACTIVATE => MA_ACTIVATE as LRESULT,
        _ => unsafe { DefWindowProcW(hw, msg, wp, lp) },
    }
}

fn register() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        let name = wide(CLASS);
        let mut wc: WNDCLASSEXW = std::mem::zeroed();
        wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        // тень, как у системных меню
        wc.style = CS_DROPSHADOW;
        wc.lpfnWndProc = Some(proc_);
        wc.hInstance = GetModuleHandleW(null_mut());
        wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        wc.lpszClassName = name.as_ptr();
        RegisterClassExW(&wc);
        std::mem::forget(name);
    });
}

/// Показать меню у точки `at` (экранные координаты курсора) и дождаться выбора.
/// `scale` — масштаб интерфейса из настроек (без учёта DPI).
pub fn track(rows: Vec<Row>, at: POINT, th: Theme, scale: f32, owner: HWND) -> Option<u32> {
    register();
    let name = wide(CLASS);
    let hw = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            name.as_ptr(),
            null_mut(),
            WS_POPUP,
            at.x,
            at.y,
            1,
            1,
            owner,
            null_mut(),
            GetModuleHandleW(null_mut()),
            null_mut(),
        )
    };
    if hw.is_null() {
        return None;
    }
    unsafe {
        // скруглённые углы Windows 11 (на Windows 10 просто прямые)
        let round: u32 = 3; // DWMWCP_ROUNDSMALL
        DwmSetWindowAttribute(hw, 33, &round as *const u32 as _, 4);
        let dark: i32 = th.dark as i32;
        DwmSetWindowAttribute(hw, 20, &dark as *const i32 as _, 4);
    }
    let s = unsafe { GetDpiForWindow(hw) }.max(96) as f32 / 96.0 * scale;
    let mut st = State { rows, th, s, fonts: Fonts::new(), st: Persist::default(), cmds: Vec::new(), w: 0, h: 0, hot: None, done: false, chosen: None };
    draw(&mut st);
    let (w, h) = (st.w, st.h);
    POPUP.with(|p| *p.borrow_mut() = Some(st));

    // к углу курсора, внутрь рабочей области монитора (трей обычно внизу справа — меню вверх и влево)
    let mut mi: MONITORINFO = unsafe { std::mem::zeroed() };
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    let work = unsafe {
        let mon = MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST);
        if GetMonitorInfoW(mon, &mut mi) != 0 { mi.rcWork } else { RECT { left: 0, top: 0, right: 1920, bottom: 1080 } }
    };
    let x = if at.x + w > work.right { at.x - w } else { at.x }.clamp(work.left, (work.right - w).max(work.left));
    let y = if at.y + h > work.bottom { at.y - h } else { at.y }.clamp(work.top, (work.bottom - h).max(work.top));
    unsafe {
        SetWindowPos(hw, HWND_TOPMOST, x, y, w, h, SWP_SHOWWINDOW);
        SetForegroundWindow(hw);
        SetFocus(hw);
    }

    let mut msg: MSG = unsafe { std::mem::zeroed() };
    loop {
        if with(|p| p.done).unwrap_or(true) {
            break;
        }
        let r = unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) };
        if r <= 0 {
            // выход из программы во время меню — вернуть WM_QUIT главному циклу
            unsafe { PostQuitMessage(msg.wParam as i32) };
            break;
        }
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    let chosen = POPUP.with(|p| p.borrow_mut().take()).and_then(|p| p.chosen);
    unsafe { DestroyWindow(hw) };
    chosen
}

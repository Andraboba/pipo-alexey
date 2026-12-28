//! Окно, цикл сообщений и значок в трее.
//!
//! Скрытое окно-приёмник живёт всё время: трей, почтовый ящик фоновых задач, опрос состояния.
//! Главное окно создаётся по требованию и уничтожается при закрытии вместе со шрифтами и кешами —
//! в трее программа держит только состояние приложения.

use std::cell::RefCell;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::time::Duration;

use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{InvalidateRect, ScreenToClient};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{GetProcessHeap, HeapCompact};
use windows_sys::Win32::System::Threading::{CreateMutexW, GetCurrentProcess, SetProcessWorkingSetSize};
use windows_sys::Win32::UI::Controls::WM_MOUSELEAVE;
use windows_sys::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_CONTROL, VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::app::{self, tg_view, zapret_view, App, Tab};
use crate::core::autopilot::Autopilot;
use crate::core::{api, autorun, jobs, selfupdate};

use super::gfx::{self, Cmd, Fonts};
use super::popup::{self, Row};
use super::theme;
use super::tray::{self, Look, Tray};
use super::ui::{Cursor, Input, Key, Persist, Ui};

const HIDDEN_CLASS: &str = "PipoAlexeyHidden";
const MAIN_CLASS: &str = "PipoAlexeyWindow";

const WM_APP_MAIL: u32 = WM_APP + 1;
const WM_APP_JOB: u32 = WM_APP + 2;
const WM_APP_SHOW: u32 = WM_APP + 3;
const WM_APP_TRAY: u32 = WM_APP + 4;
const WM_APP_RELAUNCH: u32 = WM_APP + 5;

const TIMER_WAKE: usize = 1;
const TIMER_BLINK: usize = 2;
const TIMER_STATUS: usize = 3;

/// Как часто смотрим на систему, мс: с окном и без него.
const LOOK_OPEN: u32 = 3000;
const LOOK_CLOSED: u32 = 5000;

static HIDDEN: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(null_mut());
static JOB_POSTED: AtomicBool = AtomicBool::new(false);

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn hidden() -> HWND {
    HIDDEN.load(Ordering::Acquire)
}

fn wake_mail() {
    unsafe { PostMessageW(hidden(), WM_APP_MAIL, 0, 0) };
}

fn wake_job() {
    if !JOB_POSTED.swap(true, Ordering::AcqRel) {
        unsafe { PostMessageW(hidden(), WM_APP_JOB, 0, 0) };
    }
}

struct Win {
    hwnd: HWND,
    fonts: Fonts,
    st: Persist,
    inp: Input,
    cmds: Vec<Cmd>,
    w: i32,
    h: i32,
    dpi: u32,
    tracking: bool,
    dark: Option<bool>,
    bg: gfx::Color,
}

struct Main {
    app: App,
    win: Option<Win>,
    icon: HICON,
    tray: Tray,
    /// что открыть по щелчку на уведомлении
    told: Option<Tab>,
}

thread_local! {
    static MAIN: RefCell<Option<Main>> = const { RefCell::new(None) };
}

/// Выполнить f над состоянием, если оно сейчас не занято (повторный вход из вложенного цикла сообщений).
fn with<R>(f: impl FnOnce(&mut Main) -> R) -> Option<R> {
    MAIN.with(|m| m.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

/// Действия, которые шлют окну сообщения синхронно, — только вне заимствования состояния.
enum After {
    None,
    Destroy(HWND),
    TrayMenu,
    Exit,
}

pub fn run() {
    selfupdate::wait_for_previous();
    unsafe {
        let name = wide("Local\\PipoAlexey");
        let _mutex = CreateMutexW(null_mut(), 0, name.as_ptr());
        // отладочный показ меню трея может идти рядом с рабочей копией
        let demo = cfg!(debug_assertions) && (std::env::var_os("PIPO_DEMO_MENU").is_some() || std::env::var_os("PIPO_DATA_DIR").is_some());
        if GetLastError() == ERROR_ALREADY_EXISTS && !demo {
            let cls = wide(HIDDEN_CLASS);
            let other = FindWindowW(cls.as_ptr(), null_mut());
            if !other.is_null() {
                PostMessageW(other, WM_APP_SHOW, 0, 0);
            }
            return;
        }
        let hinst = GetModuleHandleW(null_mut());
        let icon = LoadImageW(hinst, 1 as _, IMAGE_ICON, 64, 64, LR_DEFAULTCOLOR) as HICON;
        let icon_sm = LoadImageW(hinst, 1 as _, IMAGE_ICON, GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON), LR_DEFAULTCOLOR) as HICON;

        let hidden_cls = wide(HIDDEN_CLASS);
        let mut wc: WNDCLASSEXW = std::mem::zeroed();
        wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        wc.lpfnWndProc = Some(hidden_proc);
        wc.hInstance = hinst;
        wc.lpszClassName = hidden_cls.as_ptr();
        RegisterClassExW(&wc);

        let main_cls = wide(MAIN_CLASS);
        let mut wc: WNDCLASSEXW = std::mem::zeroed();
        wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        wc.style = CS_DBLCLKS;
        wc.lpfnWndProc = Some(main_proc);
        wc.hInstance = hinst;
        wc.hIcon = icon;
        wc.hIconSm = icon_sm;
        wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        wc.lpszClassName = main_cls.as_ptr();
        RegisterClassExW(&wc);

        let title = wide("Пипо Алексей");
        let hw = CreateWindowExW(0, hidden_cls.as_ptr(), title.as_ptr(), WS_OVERLAPPED, 0, 0, 0, 0, null_mut(), null_mut(), hinst, null_mut());
        HIDDEN.store(hw, Ordering::Release);

        let quiet = std::env::args().any(|a| a == autorun::TRAY);
        let mut app = App::new();
        // без окна запускаемся и после обновления: это не вход в Windows, запрет останется таким, каким был
        app.autopilot = Autopilot::new(quiet && !selfupdate::relaunched(), app.settings.places.clone());
        let tray = Tray::new(hw, WM_APP_TRAY, "Пипо Алексей");
        MAIN.with(|m| *m.borrow_mut() = Some(Main { app, win: None, icon, tray, told: None }));
        SetTimer(hw, TIMER_STATUS, LOOK_CLOSED, None);
        // только для отладки: сразу показать меню трея (снимок без щелчка по значку)
        #[cfg(debug_assertions)]
        if std::env::var_os("PIPO_DEMO_MENU").is_some() {
            PostMessageW(hw, WM_APP_TRAY, 0, WM_RBUTTONUP as LPARAM);
        }

        app::set_waker(wake_mail);
        jobs::set_notify(wake_job);
        // после аварийного завершения вернуть службу и списки как были
        app::spawn(|| {
            api::on_start();
            api::recover_after_crash();
            wake_job();
            match api::repair_blob_names() {
                Ok(false) => {}
                Ok(true) => app::post(Box::new(|app: &mut App| {
                    app.restart_needed = true;
                    app.toast("Исправлен обход для игр и голоса Discord. Перезапустите запрет");
                })),
                Err(e) => app::post(Box::new(move |app: &mut App| app.toast_err(e.0))),
            }
        });

        if quiet {
            with(|m| m.app.refresh_status());
        } else {
            open_window();
        }

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        with(|m| m.tray.remove());
    }
}

// ---------- трей ----------

/// Значок показывает, что с запретом сейчас, и уведомляет о том, чего без окна не увидеть.
fn tray_update(m: &mut Main) {
    let th = theme::DARK; // панель задач бывает и светлой, но лампы тёмной темы видны на обеих
    let lamp = m.app.status.as_ref().map(|s| match zapret_view(&s.zapret).lamp {
        "green" => th.green,
        "amber" => th.amber,
        "red" => th.red,
        _ => th.faint,
    });
    m.tray.show(Look { lamp, tip: m.app.tray_tip() });
    let seen = m.win.as_ref().is_some_and(|w| unsafe { GetForegroundWindow() } == w.hwnd);
    for n in std::mem::take(&mut m.app.notices) {
        if !seen {
            m.tray.say("Пипо Алексей", &n.text, m.icon);
            m.told = Some(n.tab);
        }
    }
}

fn tray_menu() {
    // первого взгляда ещё не было — меню откроется со следующего щелчка
    let Some(s) = with(|m| m.app.status.clone()).flatten() else { return };
    let (z, t) = (zapret_view(&s.zapret), tg_view(&s.tg));
    // своё меню в стиле окна вместо серого системного
    let (th, scale) = with(|m| (theme::pick(&m.app.settings.ui_theme), m.app.settings.scale())).unwrap_or((theme::DARK, 1.0));
    let state = |on: bool| if on { "вкл" } else { "выкл" }.to_string();
    let rows = vec![
        Row::Head("Пипо Алексей".into()),
        Row::Sep,
        Row::Toggle { id: 1, lamp: z.lamp.into(), label: "Запрет".into(), state: state(z.on), on: z.on, enabled: s.admin },
        Row::Toggle { id: 2, lamp: t.lamp.into(), label: "Прокси Telegram".into(), state: state(t.on), on: t.on, enabled: true },
        Row::Sep,
        Row::Item { id: 3, label: "Открыть Пипо Алексея".into(), danger: false },
        Row::Item { id: 4, label: "Выход".into(), danger: true },
    ];
    let mut pt: POINT = unsafe { std::mem::zeroed() };
    unsafe { GetCursorPos(&mut pt) };
    let cmd = popup::track(rows, pt, th, scale, hidden()).unwrap_or(0);
    {
        match cmd {
            1 => {
                let installed = s.zapret.service.is_some();
                if z.on {
                    with(|m| m.app.run("lamp", || api::zapret_action(api::ZAction::Stop), |app, z| app.set_zapret(z)));
                } else if installed {
                    with(|m| m.app.run("lamp", || api::zapret_action(api::ZAction::Start), |app, z| app.set_zapret(z)));
                } else {
                    with(|m| m.app.go(Tab::Panel));
                    open_window();
                }
            }
            2 => {
                if !s.tg.installed {
                    with(|m| m.app.go(Tab::Updates));
                    open_window();
                } else if t.on {
                    with(|m| m.app.run("tg", || api::tg_action(api::TgAction::Stop), |app, t| app.set_tg(t)));
                } else {
                    with(|m| m.app.run("tg", || api::tg_action(api::TgAction::Start), |app, t| app.set_tg(t)));
                }
            }
            3 => open_window(),
            4 => exit(),
            _ => {}
        }
    }
}

fn exit() {
    let hwnd = with(|m| m.win.as_ref().map(|w| w.hwnd)).flatten();
    with(|m| m.tray.remove());
    unsafe {
        if let Some(h) = hwnd {
            DestroyWindow(h);
        }
    }
    // подбор и эволюция возвращают службу как была — дать им закончить
    if let Some(j) = jobs::current() {
        j.cancel();
    }
    jobs::shutdown(Duration::from_secs(30));
    unsafe { PostQuitMessage(0) };
}

// ---------- скрытое окно ----------

unsafe extern "system" fn hidden_proc(hw: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_APP_MAIL => {
            with(|m| {
                for f in app::take_mail() {
                    f(&mut m.app);
                }
                after_change(m);
            });
            0
        }
        WM_APP_JOB => {
            JOB_POSTED.store(false, Ordering::Release);
            with(|m| {
                m.app.on_job_event();
                after_change(m);
            });
            0
        }
        WM_APP_SHOW => {
            open_window();
            0
        }
        WM_APP_RELAUNCH => {
            let quiet = with(|m| m.win.is_none()).unwrap_or(false);
            match selfupdate::relaunch(quiet) {
                Ok(()) => exit(),
                Err(e) => {
                    with(|m| {
                        m.app.toast_err(format!("Новая версия установлена, но не запустилась: {e}. Закройте программу и откройте её сами"));
                        after_change(m);
                    });
                }
            }
            0
        }
        WM_APP_TRAY => {
            match (lp & 0xFFFF) as u32 {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => open_window(),
                WM_RBUTTONUP | WM_CONTEXTMENU => tray_menu(),
                tray::CLICKED => {
                    with(|m| {
                        if let Some(tab) = m.told.take() {
                            m.app.go(tab);
                        }
                    });
                    open_window();
                }
                _ => {}
            }
            0
        }
        WM_TIMER if wp == TIMER_STATUS => {
            with(|m| m.app.refresh_status());
            0
        }
        _ => {
            if msg >= 0xC000 && msg == tray::taskbar_created() {
                with(|m| m.tray.restore());
                return 0;
            }
            unsafe { DefWindowProcW(hw, msg, wp, lp) }
        }
    }
}

/// Состояние поменялось: обновить значок и перерисовать окно, если оно открыто.
fn after_change(m: &mut Main) {
    tray_update(m);
    if std::mem::take(&mut m.app.relaunch) {
        unsafe { PostMessageW(hidden(), WM_APP_RELAUNCH, 0, 0) }; // не отсюда: состояние сейчас занято
    }
    if m.app.dirty {
        if m.win.is_some() {
            frame(m);
        } else {
            m.app.dirty = false;
        }
    }
}

// ---------- главное окно ----------

fn open_window() {
    let existing = with(|m| m.win.as_ref().map(|w| w.hwnd)).flatten();
    unsafe {
        if let Some(h) = existing {
            if IsIconic(h) != 0 {
                ShowWindow(h, SW_RESTORE);
            }
            ShowWindow(h, SW_SHOW);
            SetForegroundWindow(h);
            return;
        }
        let dpi = GetDpiForSystem().max(96);
        let k = dpi as f32 / 96.0;
        let mut work: RECT = std::mem::zeroed();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut work as *mut RECT as _, 0);
        let (aw, ah) = (work.right - work.left, work.bottom - work.top);
        let w = ((1360.0 * k) as i32).min(aw - 40);
        let h = ((900.0 * k) as i32).min(ah - 40);
        let x = work.left + (aw - w) / 2;
        let y = work.top + (ah - h) / 2;
        let cls = wide(MAIN_CLASS);
        let title = wide("Пипо Алексей");
        let hwnd = CreateWindowExW(0, cls.as_ptr(), title.as_ptr(), WS_OVERLAPPEDWINDOW, x, y, w, h, null_mut(), null_mut(), GetModuleHandleW(null_mut()), null_mut());
        if hwnd.is_null() {
            return;
        }
        let mut rc: RECT = std::mem::zeroed();
        GetClientRect(hwnd, &mut rc);
        with(|m| {
            m.win = Some(Win {
                hwnd,
                fonts: Fonts::new(),
                st: Persist::default(),
                inp: Input::default(),
                cmds: Vec::new(),
                w: rc.right,
                h: rc.bottom,
                dpi: GetDpiForWindow(hwnd).max(96),
                tracking: false,
                dark: None,
                bg: gfx::Color(0),
            });
            m.app.on_open();
            frame(m);
        });
        SetTimer(hidden(), TIMER_STATUS, LOOK_OPEN, None);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
    }
}

/// Закрыли окно: отдать системе всё, что держали ради него.
fn on_destroyed() {
    with(|m| {
        m.win = None;
        m.app.on_close();
    });
    unsafe {
        SetTimer(hidden(), TIMER_STATUS, LOOK_CLOSED, None);
        HeapCompact(GetProcessHeap(), 0);
        SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

fn set_dark(hwnd: HWND, dark: bool) {
    let v: i32 = dark as i32;
    unsafe { DwmSetWindowAttribute(hwnd, 20, &v as *const i32 as _, 4) };
}

/// Прогнать кадр: обработать накопленный ввод, при необходимости ещё раз (виджет сменил состояние), и перерисовать.
fn frame(m: &mut Main) {
    let Some(win) = m.win.as_mut() else { return };
    let th = theme::pick(&m.app.settings.ui_theme);
    let dark = th.bg.luma() < 0.5;
    if win.dark != Some(dark) {
        set_dark(win.hwnd, dark);
        win.dark = Some(dark);
    }
    win.bg = th.bg;
    let s = win.dpi as f32 / 96.0 * m.app.settings.scale();
    let mut cmds = Vec::new();
    for pass in 0..3 {
        let keep = Input { mx: win.inp.mx, my: win.inp.my, inside: win.inp.inside, down: win.inp.down, ..Default::default() };
        let inp = if pass == 0 { std::mem::replace(&mut win.inp, keep) } else { keep };
        m.app.dirty = false;
        let mut ui = Ui::new(&win.fonts, th, s, &inp, &mut win.st, win.w, win.h);
        app::draw(&mut m.app, &mut ui);
        cmds = ui.finish().cmds;
        if !(win.st.again || m.app.dirty) {
            break;
        }
    }
    m.app.dirty = false;
    win.cmds = cmds;
    unsafe {
        match win.st.wake_ms {
            Some(ms) => {
                SetTimer(win.hwnd, TIMER_WAKE, ms.max(10), None);
            }
            None => {
                KillTimer(win.hwnd, TIMER_WAKE);
            }
        }
        if win.st.focus.is_some() {
            SetTimer(win.hwnd, TIMER_BLINK, 530, None);
        } else {
            KillTimer(win.hwnd, TIMER_BLINK);
        }
        set_cursor(win.st.cursor);
        InvalidateRect(win.hwnd, null_mut(), 0);
    }
}

fn set_cursor(c: Cursor) {
    let id = match c {
        Cursor::Arrow => IDC_ARROW,
        Cursor::Hand => IDC_HAND,
        Cursor::IBeam => IDC_IBEAM,
    };
    unsafe { SetCursor(LoadCursorW(null_mut(), id)) };
}

fn lo(lp: LPARAM) -> i32 {
    (lp & 0xFFFF) as u16 as i16 as i32
}

fn hi(lp: LPARAM) -> i32 {
    ((lp >> 16) & 0xFFFF) as u16 as i16 as i32
}

/// Обработать событие ввода: изменить Input и прогнать кадр.
fn input(f: impl FnOnce(&mut Win)) {
    with(|m| {
        if let Some(w) = m.win.as_mut() {
            f(w);
            frame(m);
        }
    });
}

unsafe extern "system" fn main_proc(hw: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let mut after = After::None;
    let handled: Option<LRESULT> = match msg {
        WM_PAINT => {
            let done = with(|m| {
                if let Some(w) = &m.win {
                    gfx::paint(hw, &w.cmds, &w.fonts, w.bg, m.icon);
                    true
                } else {
                    false
                }
            });
            if done == Some(true) {
                Some(0)
            } else {
                None
            }
        }
        WM_ERASEBKGND => Some(1),
        WM_SIZE => {
            let (w, h) = (lo(lp), hi(lp));
            if wp as u32 != SIZE_MINIMIZED && w > 0 {
                input(|win| {
                    win.w = w;
                    win.h = h;
                });
            }
            Some(0)
        }
        WM_GETMINMAXINFO => {
            let mmi = lp as *mut MINMAXINFO;
            let dpi = unsafe { GetDpiForWindow(hw) }.max(96) as i32;
            unsafe {
                (*mmi).ptMinTrackSize.x = 960 * dpi / 96;
                (*mmi).ptMinTrackSize.y = 640 * dpi / 96;
            }
            Some(0)
        }
        WM_DPICHANGED => {
            let r = unsafe { &*(lp as *const RECT) };
            with(|m| {
                if let Some(w) = m.win.as_mut() {
                    w.dpi = (wp & 0xFFFF) as u32;
                }
            });
            unsafe { SetWindowPos(hw, null_mut(), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE) };
            Some(0)
        }
        WM_SETTINGCHANGE => {
            // тема Windows сменилась — для «Как в Windows»
            with(|m| frame(m));
            None
        }
        WM_MOUSEMOVE => {
            let (x, y) = (lo(lp), hi(lp));
            input(|w| {
                if !w.tracking {
                    let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hw, dwHoverTime: 0 };
                    unsafe { TrackMouseEvent(&mut t) };
                    w.tracking = true;
                }
                w.inp.mx = x;
                w.inp.my = y;
                w.inp.inside = true;
            });
            Some(0)
        }
        WM_MOUSELEAVE => {
            input(|w| {
                w.tracking = false;
                w.inp.inside = false;
                w.inp.mx = -10000;
                w.inp.my = -10000;
            });
            Some(0)
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            unsafe { SetCapture(hw) };
            let (x, y) = (lo(lp), hi(lp));
            input(|w| {
                w.inp.mx = x;
                w.inp.my = y;
                w.inp.down = true;
                w.inp.pressed = true;
                w.inp.double = msg == WM_LBUTTONDBLCLK;
            });
            Some(0)
        }
        WM_LBUTTONUP => {
            unsafe { ReleaseCapture() };
            let (x, y) = (lo(lp), hi(lp));
            input(|w| {
                w.inp.mx = x;
                w.inp.my = y;
                w.inp.down = false;
                w.inp.released = true;
            });
            Some(0)
        }
        WM_RBUTTONUP => {
            let (x, y) = (lo(lp), hi(lp));
            input(|w| {
                w.inp.mx = x;
                w.inp.my = y;
                w.inp.right = true;
            });
            Some(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp >> 16) & 0xFFFF) as u16 as i16 as i32;
            let mut pt = POINT { x: lo(lp), y: hi(lp) };
            unsafe { ScreenToClient(hw, &mut pt) };
            input(|w| {
                w.inp.mx = pt.x;
                w.inp.my = pt.y;
                w.inp.wheel += delta;
            });
            Some(0)
        }
        WM_KEYDOWN => {
            let ctrl = unsafe { GetKeyState(VK_CONTROL as i32) } < 0;
            let shift = unsafe { GetKeyState(VK_SHIFT as i32) } < 0;
            input(|w| w.inp.keys.push(Key { vk: wp as u32, ctrl, shift }));
            Some(0)
        }
        WM_CHAR => {
            let c = wp as u32;
            thread_local! { static HIGH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) }; }
            let ch = if (0xD800..0xDC00).contains(&c) {
                HIGH.with(|h| h.set(c));
                None
            } else if (0xDC00..0xE000).contains(&c) {
                let h = HIGH.with(|h| h.replace(0));
                char::from_u32(0x10000 + ((h - 0xD800) << 10) + (c - 0xDC00))
            } else {
                char::from_u32(c)
            };
            if let Some(ch) = ch.filter(|ch| !ch.is_control()) {
                input(|w| w.inp.chars.push(ch));
            }
            Some(0)
        }
        WM_SETCURSOR => {
            if (lp & 0xFFFF) as u32 == HTCLIENT {
                let c = with(|m| m.win.as_ref().map(|w| w.st.cursor)).flatten().unwrap_or_default();
                set_cursor(c);
                Some(1)
            } else {
                None
            }
        }
        WM_TIMER => {
            match wp {
                TIMER_WAKE => {
                    unsafe { KillTimer(hw, TIMER_WAKE) };
                    with(|m| frame(m));
                }
                TIMER_BLINK => {
                    with(|m| {
                        if let Some(w) = m.win.as_mut() {
                            w.st.caret_on = !w.st.caret_on;
                        }
                        frame(m);
                    });
                }
                _ => {}
            }
            Some(0)
        }
        WM_ACTIVATE => {
            // ушли в другое окно — отпустить зажатую кнопку
            if (wp & 0xFFFF) as u32 == WA_INACTIVE {
                input(|w| w.inp.down = false);
            }
            None
        }
        WM_CLOSE => {
            after = After::Destroy(hw);
            Some(0)
        }
        WM_DESTROY => {
            on_destroyed();
            Some(0)
        }
        _ => None,
    };
    match after {
        After::Destroy(h) => unsafe {
            DestroyWindow(h);
        },
        After::TrayMenu => tray_menu(),
        After::Exit => exit(),
        After::None => {}
    }
    match handled {
        Some(r) => r,
        None => unsafe { DefWindowProcW(hw, msg, wp, lp) },
    }
}

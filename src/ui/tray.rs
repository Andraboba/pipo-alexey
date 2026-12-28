//! Значок в трее: лампа запрета на нём, подсказка и уведомления Windows.

use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::gfx::Color;

/// По уведомлению щёлкнули (приходит в lparam сообщения значка).
pub const CLICKED: u32 = NIN_BALLOONUSERCLICK;

/// Каким значок должен быть.
#[derive(Clone, PartialEq, Default)]
pub struct Look {
    /// None — состояние ещё не знаем, лампы нет
    pub lamp: Option<Color>,
    pub tip: String,
}

pub struct Tray {
    hw: HWND,
    message: u32,
    look: Look,
    icon: HICON,
}

impl Tray {
    /// Поставить значок. О щелчках он сообщает окну hw сообщением message.
    pub fn new(hw: HWND, message: u32, tip: &str) -> Self {
        let look = Look { lamp: None, tip: tip.into() };
        let tray = Tray { hw, message, icon: icon(None), look };
        // проводник перезапустился: он шлёт об этом сообщение, но программе с правами администратора без разрешения
        // не доставит
        unsafe { ChangeWindowMessageFilterEx(hw, taskbar_created(), MSGFLT_ALLOW, null_mut()) };
        tray.put(NIM_ADD);
        tray
    }

    /// Сменить вид, если он другой.
    pub fn show(&mut self, look: Look) {
        if look == self.look {
            return;
        }
        let old = (look.lamp != self.look.lamp).then(|| std::mem::replace(&mut self.icon, icon(look.lamp)));
        self.look = look;
        self.put(NIM_MODIFY);
        if let Some(old) = old {
            unsafe { DestroyIcon(old) };
        }
    }

    /// Перезапустился Проводник — вернуть значок.
    pub fn restore(&self) {
        self.put(NIM_ADD);
    }

    pub fn remove(&self) {
        unsafe { Shell_NotifyIconW(NIM_DELETE, &self.data()) };
    }

    /// Уведомление Windows. В режиме «Не беспокоить» она сложит его в центр уведомлений сама.
    pub fn say(&self, title: &str, text: &str, icon: HICON) {
        let mut d = self.data();
        d.uFlags = NIF_INFO;
        d.dwInfoFlags = NIIF_USER | NIIF_LARGE_ICON | NIIF_RESPECT_QUIET_TIME;
        d.hBalloonIcon = icon;
        put(&mut d.szInfoTitle, title);
        put(&mut d.szInfo, text);
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &d) };
    }

    fn data(&self) -> NOTIFYICONDATAW {
        let mut d: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        d.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        d.hWnd = self.hw;
        d.uID = 1;
        d
    }

    fn put(&self, how: NOTIFY_ICON_MESSAGE) {
        let mut d = self.data();
        d.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        d.uCallbackMessage = self.message;
        d.hIcon = self.icon;
        put(&mut d.szTip, &self.look.tip);
        // при входе в Windows программа бывает раньше панели задач: значка ещё нет, менять нечего — ставим
        if unsafe { Shell_NotifyIconW(how, &d) } == 0 && how == NIM_MODIFY {
            unsafe { Shell_NotifyIconW(NIM_ADD, &d) };
        }
    }
}

/// Сообщение, которым Проводник говорит, что панель задач создана заново.
pub fn taskbar_created() -> u32 {
    let name: Vec<u16> = "TaskbarCreated\0".encode_utf16().collect();
    unsafe { RegisterWindowMessageW(name.as_ptr()) }
}

/// Записать строку в поле фиксированной длины; не влезла — обрезать многоточием.
fn put(field: &mut [u16], s: &str) {
    let mut text: Vec<u16> = s.encode_utf16().collect();
    if text.len() >= field.len() {
        text.truncate(field.len() - 2);
        if text.last().is_some_and(|c| (0xD800..0xDC00).contains(c)) {
            text.pop(); // половина знака из двух
        }
        text.push('…' as u16);
    }
    field[..text.len()].copy_from_slice(&text);
    field[text.len()] = 0;
}

/// Значок программы нужного трею размера с лампой в углу.
fn icon(lamp: Option<Color>) -> HICON {
    unsafe {
        let module = GetModuleHandleW(null());
        let (w, h) = (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON));
        let plain = || LoadImageW(module, 1 as _, IMAGE_ICON, w, h, LR_DEFAULTCOLOR) as HICON;
        // в файле одна картинка 256×256: Windows сжимает её до 16 грубо, поэтому сжимаем сами
        const BIG: i32 = 256;
        let big = LoadImageW(module, 1 as _, IMAGE_ICON, BIG, BIG, LR_DEFAULTCOLOR) as HICON;
        let Some(px) = pixels(big, BIG) else { return plain() };
        DestroyIcon(big);
        let mut small = shrink(&px, BIG as usize, w as usize, h as usize);
        if let Some(c) = lamp {
            dot(&mut small, w as usize, c);
        }
        let dc = GetDC(null_mut());
        let color = CreateCompatibleBitmap(dc, w, h);
        SetDIBits(dc, color, 0, h as u32, small.as_ptr().cast(), &header(w, h), DIB_RGB_COLORS);
        ReleaseDC(null_mut(), dc);
        let mask = CreateBitmap(w, h, 1, 1, vec![0u8; ((w + 15) / 16 * 2 * h) as usize].as_ptr().cast());
        let made = CreateIconIndirect(&ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color });
        DeleteObject(color);
        DeleteObject(mask);
        if made.is_null() { plain() } else { made }
    }
}

fn header(w: i32, h: i32) -> BITMAPINFO {
    let mut bi: BITMAPINFO = unsafe { std::mem::zeroed() };
    bi.bmiHeader = BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..bi.bmiHeader };
    bi
}

/// Точки значка (0xAARRGGBB), сторона — size.
unsafe fn pixels(icon: HICON, size: i32) -> Option<Vec<u32>> {
    let mut info: ICONINFO = std::mem::zeroed();
    if icon.is_null() || GetIconInfo(icon, &mut info) == 0 {
        return None;
    }
    let mut px = vec![0u32; (size * size) as usize];
    let dc = GetDC(null_mut());
    let rows = GetDIBits(dc, info.hbmColor, 0, size as u32, px.as_mut_ptr().cast(), &mut header(size, size), DIB_RGB_COLORS);
    ReleaseDC(null_mut(), dc);
    DeleteObject(info.hbmColor);
    DeleteObject(info.hbmMask);
    (rows == size).then_some(px)
}

/// Сжать квадрат со стороной from до w×h: каждая точка — среднее по своему кусочку.
fn shrink(px: &[u32], from: usize, w: usize, h: usize) -> Vec<u32> {
    let span = |i: usize, n: usize| i * from / n..((i + 1) * from / n).max(i * from / n + 1);
    let mut out = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            let (mut sum, mut alpha, mut n) = ([0u64; 3], 0u64, 0u64);
            for row in span(y, h) {
                for p in &px[row * from + span(x, w).start..row * from + span(x, w).end] {
                    let a = u64::from(p >> 24);
                    for (s, shift) in sum.iter_mut().zip([16, 8, 0]) {
                        *s += u64::from(p >> shift & 0xff) * a; // прозрачная точка цвета не добавляет
                    }
                    (alpha, n) = (alpha + a, n + 1);
                }
            }
            let [r, g, b] = sum.map(|s| (s / alpha.max(1)) as u32);
            out.push(((alpha / n) as u32) << 24 | r << 16 | g << 8 | b);
        }
    }
    out
}

/// Лампа в правом нижнем углу, вокруг неё прозрачная полоска: иначе она сливалась бы с буквой.
fn dot(px: &mut [u32], w: usize, c: Color) {
    let h = px.len() / w;
    let r = (w as f32 * 0.23).max(3.0);
    let gap = (w as f32 / 16.0).max(1.0);
    let (cx, cy) = (w as f32 - r - 0.4, h as f32 - r - 0.4);
    for (i, p) in px.iter_mut().enumerate() {
        let d = ((i % w) as f32 + 0.5 - cx).hypot((i / w) as f32 + 0.5 - cy);
        let inside = |radius: f32| (radius + 0.5 - d).clamp(0.0, 1.0);
        let (lamp, under) = (inside(r), (*p >> 24) as f32 / 255.0 * (1.0 - inside(r + gap)));
        let alpha = lamp + under * (1.0 - lamp);
        if alpha <= 0.0 {
            *p = 0;
            continue;
        }
        let mix = |shift: u32| {
            let (a, b) = ((c.0 >> shift & 0xff) as f32, (*p >> shift & 0xff) as f32);
            (((a * lamp + b * under * (1.0 - lamp)) / alpha).round() as u32) << shift
        };
        *p = ((alpha * 255.0).round() as u32) << 24 | mix(16) | mix(8) | mix(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lamp_sits_in_the_corner_with_a_gap_around() {
        let green = Color::rgb(0x4c, 0xc3, 0x8a);
        for w in [16usize, 20, 24, 32] {
            let white = 0xffff_ffff;
            let mut px = shrink(&vec![white; 256 * 256], 256, w, w);
            assert!(px.iter().all(|p| *p == white), "{w}: сплошной квадрат сжался во что-то другое");
            dot(&mut px, w, green);
            let center = w - (w as f32 * 0.23).max(3.0) as usize - 1;
            assert_eq!(px[center * w + center], green.0, "{w}");
            assert_eq!((px[0], px[w - 1], px[(w - 1) * w]), (white, white, white), "{w}: остальные углы не тронуты");
            let gap = px[center * w..center * w + center].iter().map(|p| p >> 24).min();
            assert!(gap < Some(128), "{w}: слева от лампы щели нет, самая прозрачная точка — {gap:?}");
        }
    }

    #[test]
    fn half_transparent_pixels_keep_their_colour() {
        // половина кусочка прозрачная: цвет остаётся красным, прозрачность — половина
        let px: Vec<u32> = (0..64).map(|i| if i % 2 == 0 { 0xffff_0000 } else { 0 }).collect();
        assert!(shrink(&px, 8, 2, 2).iter().all(|p| *p == 0x7fff_0000));
    }

    #[test]
    fn long_text_is_cut_with_an_ellipsis() {
        let mut f = [7u16; 8];
        put(&mut f, "запрет");
        assert_eq!(String::from_utf16_lossy(&f[..6]), "запрет");
        assert_eq!(f[6], 0);
        put(&mut f, "остановился");
        assert_eq!((String::from_utf16(&f[..7]).unwrap().as_str(), f[7]), ("остано…", 0));
        put(&mut f, "12345😀😀");
        assert_eq!(String::from_utf16(&f[..6]).unwrap(), "12345…");
    }

    /// Значок целиком, как его увидит трей: PIPO_ICON=out.bmp cargo test -- --ignored tray_icon_to_file
    #[test]
    #[ignore]
    fn tray_icon_to_file() {
        let th = crate::ui::theme::DARK;
        let size = unsafe { GetSystemMetrics(SM_CXSMICON) };
        let icons: Vec<Vec<u32>> = [None, Some(th.green), Some(th.faint), Some(th.amber), Some(th.red)]
            .into_iter()
            .map(|c| unsafe { pixels(icon(c), size) }.expect("значок не создался"))
            .collect();
        let (w, h) = (size as usize * icons.len(), size as usize);
        let mut out = Vec::new();
        out.extend(b"BM");
        for v in [54 + (w * h * 4) as u32, 0, 54, 40, w as u32, (-(h as i32)) as u32] {
            out.extend(v.to_le_bytes());
        }
        out.extend([1, 0, 32, 0]);
        out.extend([0u8; 24]);
        for y in 0..h {
            for px in &icons {
                for p in &px[y * h..(y + 1) * h] {
                    out.extend(Color(*p).over(Color::rgb(32, 32, 32)).0.to_le_bytes());
                }
            }
        }
        std::fs::write(std::env::var("PIPO_ICON").expect("PIPO_ICON"), out).unwrap();
    }
}

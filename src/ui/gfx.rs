//! Рисование окна без WebView и без GPU.
//!
//! Кадр — это список команд (прямоугольники, скругления, круги, текст). Выводится он полосами:
//! буфер всего на BAND строк пикселей, а не на всё окно — так окно 1360×900 держит ~0,5 МБ вместо 5–11 МБ.
//! Фигуры рисуем сами (сглаживание углов), текст — GDI с ClearType поверх уже нарисованного фона.

use std::collections::HashMap;

use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Gdi::*;

/// Высота полосы в пикселях.
const BAND: i32 = 96;

/// Цвет 0xAARRGGBB.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Color(pub u32);

impl Color {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Color(0xff00_0000 | (r as u32) << 16 | (g as u32) << 8 | b as u32)
    }
    pub const fn rgba(r: u8, g: u8, b: u8, a: f32) -> Self {
        Color(((a * 255.0) as u32) << 24 | (r as u32) << 16 | (g as u32) << 8 | b as u32)
    }
    pub fn a(self) -> u32 {
        self.0 >> 24
    }
    pub fn with_alpha(self, a: f32) -> Self {
        Color((((self.a() as f32) * a) as u32).min(255) << 24 | (self.0 & 0x00ff_ffff))
    }
    /// Яркость 0..1 — тёмная тема или светлая.
    pub fn luma(self) -> f32 {
        let (r, g, b) = ((self.0 >> 16) & 0xff, (self.0 >> 8) & 0xff, self.0 & 0xff);
        (0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32) / 255.0
    }
    /// Смешать поверх непрозрачного фона — для текста GDI, который прозрачность не понимает.
    pub fn over(self, bg: Color) -> Color {
        Color(blend(bg.0 | 0xff00_0000, self.0, self.a()))
    }
    fn colorref(self) -> u32 {
        // COLORREF — 0x00BBGGRR
        let r = (self.0 >> 16) & 0xff;
        let g = (self.0 >> 8) & 0xff;
        let b = self.0 & 0xff;
        r | g << 8 | b << 16
    }
}

#[inline]
fn blend(dst: u32, src: u32, a: u32) -> u32 {
    if a >= 255 {
        return src | 0xff00_0000;
    }
    if a == 0 {
        return dst;
    }
    let inv = 255 - a;
    let ch = |s: u32| -> u32 {
        let d = (dst >> s) & 0xff;
        let v = (src >> s) & 0xff;
        ((v * a + d * inv + 127) / 255) << s
    };
    0xff00_0000 | ch(16) | ch(8) | ch(0)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Rect { x, y, w, h }
    }
    pub fn r(&self) -> i32 {
        self.x + self.w
    }
    pub fn b(&self) -> i32 {
        self.y + self.h
    }
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && x < self.r() && y >= self.y && y < self.b()
    }
    pub fn intersect(&self, o: &Rect) -> Rect {
        let x = self.x.max(o.x);
        let y = self.y.max(o.y);
        let r = self.r().min(o.r());
        let b = self.b().min(o.b());
        Rect::new(x, y, (r - x).max(0), (b - y).max(0))
    }
    pub fn inset(&self, d: i32) -> Rect {
        Rect::new(self.x + d, self.y + d, (self.w - 2 * d).max(0), (self.h - 2 * d).max(0))
    }
    pub fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }
}

/// Шрифт кадра: семейство, кегль в пикселях, жирность.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Font {
    pub family: Family,
    pub px: i32,
    pub bold: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Family {
    Sans,
    Mono,
    Icons,
}

#[derive(Clone, Debug)]
pub enum Cmd {
    Rect(Rect, Color),
    /// скруглённый прямоугольник: радиус, заливка, (цвет рамки, толщина)
    RRect(Rect, i32, Color, Option<(Color, i32)>),
    Circle(i32, i32, i32, Color),
    /// текст: левый верх строки, шрифт, цвет, фон под текстом (для смешивания полупрозрачного цвета)
    Text(i32, i32, Font, Color, Color, String),
    Clip(Option<Rect>),
    /// значок приложения из ресурсов: x, y, размер
    AppIcon(i32, i32, i32),
    Nop,
}

impl Cmd {
    /// Вертикальные границы для отсечения полосами (None — команда состояния, нужна всегда).
    fn span(&self, fonts: &Fonts) -> Option<(i32, i32)> {
        match self {
            Cmd::Rect(r, _) | Cmd::RRect(r, ..) => Some((r.y, r.b())),
            Cmd::Circle(_, cy, rad, _) => Some((cy - rad - 1, cy + rad + 1)),
            Cmd::Text(_, y, f, ..) => Some((*y, y + fonts.metrics(*f).height + 2)),
            Cmd::AppIcon(_, y, s) => Some((*y, y + s)),
            Cmd::Clip(_) | Cmd::Nop => None,
        }
    }
}

pub struct Metrics {
    pub height: i32,
    pub ascent: i32,
}

/// Шрифты GDI и измерение текста. Живут, пока открыто окно.
pub struct Fonts {
    dc: HDC,
    cache: std::cell::RefCell<HashMap<Font, (HFONT, Metrics)>>,
    sans: Vec<u16>,
    mono: Vec<u16>,
    icons: Vec<u16>,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn font_exists(dc: HDC, name: &str) -> bool {
    unsafe extern "system" fn cb(_: *const LOGFONTW, _: *const TEXTMETRICW, _: u32, found: isize) -> i32 {
        *(found as *mut bool) = true;
        0
    }
    let mut lf: LOGFONTW = unsafe { std::mem::zeroed() };
    lf.lfCharSet = DEFAULT_CHARSET as u8;
    for (i, c) in name.encode_utf16().take(31).enumerate() {
        lf.lfFaceName[i] = c;
    }
    let mut found = false;
    unsafe { EnumFontFamiliesExW(dc, &lf, Some(cb), &mut found as *mut bool as isize, 0) };
    found
}

impl Fonts {
    pub fn new() -> Self {
        let dc = unsafe { CreateCompatibleDC(std::ptr::null_mut()) };
        let pick = |names: &[&str]| {
            let n = names.iter().find(|n| font_exists(dc, n)).unwrap_or(names.last().unwrap());
            wide(n)
        };
        Fonts {
            dc,
            cache: Default::default(),
            sans: pick(&["Segoe UI Variable Text", "Segoe UI"]),
            mono: pick(&["Cascadia Mono", "Consolas"]),
            icons: pick(&["Segoe Fluent Icons", "Segoe MDL2 Assets"]),
        }
    }

    fn get(&self, f: Font) -> HFONT {
        if let Some((h, _)) = self.cache.borrow().get(&f) {
            return *h;
        }
        let face = match f.family {
            Family::Sans => &self.sans,
            Family::Mono => &self.mono,
            Family::Icons => &self.icons,
        };
        let mut lf: LOGFONTW = unsafe { std::mem::zeroed() };
        lf.lfHeight = -f.px.max(1);
        lf.lfWeight = if f.bold { FW_SEMIBOLD as i32 } else { FW_NORMAL as i32 };
        lf.lfCharSet = DEFAULT_CHARSET as u8;
        lf.lfQuality = CLEARTYPE_QUALITY as u8;
        for (i, c) in face.iter().take(31).enumerate() {
            lf.lfFaceName[i] = *c;
        }
        let h = unsafe { CreateFontIndirectW(&lf) };
        let mut tm: TEXTMETRICW = unsafe { std::mem::zeroed() };
        unsafe {
            SelectObject(self.dc, h);
            GetTextMetricsW(self.dc, &mut tm);
        }
        self.cache.borrow_mut().insert(f, (h, Metrics { height: tm.tmHeight, ascent: tm.tmAscent }));
        h
    }

    pub fn metrics(&self, f: Font) -> Metrics {
        self.get(f);
        let c = self.cache.borrow();
        let m = &c.get(&f).unwrap().1;
        Metrics { height: m.height, ascent: m.ascent }
    }

    /// Ширина строки в пикселях.
    pub fn width(&self, f: Font, s: &str) -> i32 {
        if s.is_empty() {
            return 0;
        }
        let w: Vec<u16> = s.encode_utf16().collect();
        let mut size = windows_sys::Win32::Foundation::SIZE { cx: 0, cy: 0 };
        unsafe {
            SelectObject(self.dc, self.get(f));
            GetTextExtentPoint32W(self.dc, w.as_ptr(), w.len() as i32, &mut size);
        }
        size.cx
    }

    /// Смещения после каждого UTF-16 знака (для курсора в поле ввода).
    pub fn offsets(&self, f: Font, s: &str) -> Vec<i32> {
        let w: Vec<u16> = s.encode_utf16().collect();
        if w.is_empty() {
            return Vec::new();
        }
        let mut dx = vec![0i32; w.len()];
        let mut fit = 0;
        let mut size = windows_sys::Win32::Foundation::SIZE { cx: 0, cy: 0 };
        unsafe {
            SelectObject(self.dc, self.get(f));
            GetTextExtentExPointW(self.dc, w.as_ptr(), w.len() as i32, i32::MAX, &mut fit, dx.as_mut_ptr(), &mut size);
        }
        dx
    }

    /// Перенос по словам в пределах ширины. Явные \n — тоже переносы.
    pub fn wrap(&self, f: Font, s: &str, max_w: i32) -> Vec<String> {
        let mut out = Vec::new();
        for para in s.split('\n') {
            let mut line = String::new();
            for word in para.split(' ') {
                let cand = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
                if self.width(f, &cand) <= max_w || line.is_empty() {
                    line = cand;
                    // слово длиннее строки — режем по знакам
                    while self.width(f, &line) > max_w && line.chars().count() > 1 {
                        let mut cut = String::new();
                        for ch in line.chars() {
                            if self.width(f, &format!("{cut}{ch}")) > max_w && !cut.is_empty() {
                                break;
                            }
                            cut.push(ch);
                        }
                        let rest = line[cut.len()..].to_string();
                        out.push(cut);
                        line = rest;
                    }
                } else {
                    out.push(std::mem::take(&mut line));
                    line = word.to_string();
                }
            }
            out.push(line);
        }
        out
    }

    /// Обрезать с «…», чтобы влезло в ширину.
    pub fn ellipsize(&self, f: Font, s: &str, max_w: i32) -> String {
        if self.width(f, s) <= max_w {
            return s.to_string();
        }
        let mut chars: Vec<char> = s.chars().collect();
        while !chars.is_empty() {
            chars.pop();
            let t: String = chars.iter().collect::<String>() + "…";
            if self.width(f, &t) <= max_w {
                return t;
            }
        }
        "…".into()
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        unsafe {
            for (h, _) in self.cache.borrow().values() {
                DeleteObject(*h);
            }
            DeleteDC(self.dc);
        }
    }
}

/// Вывести кадр в окно полосами.
pub fn paint(hwnd: HWND, cmds: &[Cmd], fonts: &Fonts, bg: Color, icon: windows_sys::Win32::UI::WindowsAndMessaging::HICON) {
    unsafe {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let hdc = BeginPaint(hwnd, &mut ps);
        let mut rc: RECT = std::mem::zeroed();
        windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rc);
        let width = rc.right - rc.left;
        let dirty = ps.rcPaint;
        if width > 0 {
            let mut band = Band::new(hdc, width);
            let mut y = dirty.top - dirty.top.rem_euclid(BAND);
            while y < dirty.bottom {
                band.render(y, cmds, fonts, bg, icon);
                BitBlt(hdc, 0, y, width, BAND, band.dc, 0, 0, SRCCOPY);
                y += BAND;
            }
        }
        EndPaint(hwnd, &ps);
    }
}

struct Band {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
    w: i32,
    y0: i32,
    clip: Rect,
}

impl Band {
    fn new(hdc: HDC, w: i32) -> Self {
        unsafe {
            let dc = CreateCompatibleDC(hdc);
            let mut bi: BITMAPINFO = std::mem::zeroed();
            bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = w;
            bi.bmiHeader.biHeight = -BAND; // сверху вниз
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            bi.bmiHeader.biCompression = BI_RGB;
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            let old = SelectObject(dc, bmp);
            SetBkMode(dc, TRANSPARENT as i32);
            SetTextAlign(dc, TA_TOP | TA_LEFT);
            Band { dc, bmp, old, bits: bits as *mut u32, w, y0: 0, clip: Rect::default() }
        }
    }

    fn full(&self) -> Rect {
        Rect::new(0, self.y0, self.w, BAND)
    }

    fn render(&mut self, y0: i32, cmds: &[Cmd], fonts: &Fonts, bg: Color, icon: windows_sys::Win32::UI::WindowsAndMessaging::HICON) {
        self.y0 = y0;
        self.clip = self.full();
        let px = unsafe { std::slice::from_raw_parts_mut(self.bits, (self.w * BAND) as usize) };
        px.fill(bg.0 | 0xff00_0000);
        unsafe { SelectClipRgn(self.dc, std::ptr::null_mut()) };
        let (top, bottom) = (y0, y0 + BAND);
        for c in cmds {
            if let Some((a, b)) = c.span(fonts) {
                if b <= top || a >= bottom {
                    continue;
                }
            }
            match c {
                Cmd::Rect(r, col) => self.fill(px, *r, *col),
                Cmd::RRect(r, rad, fill, border) => self.rrect(px, *r, *rad, *fill, *border),
                Cmd::Circle(cx, cy, rad, col) => self.circle(px, *cx, *cy, *rad, *col),
                Cmd::Text(x, y, f, col, under, s) => self.text(fonts, *x, *y, *f, col.over(*under), s),
                Cmd::Clip(r) => {
                    self.clip = r.map(|r| r.intersect(&self.full())).unwrap_or(self.full());
                    unsafe {
                        if r.is_some() {
                            let c = self.clip;
                            let rgn = CreateRectRgn(c.x, c.y - y0, c.r(), c.b() - y0);
                            SelectClipRgn(self.dc, rgn);
                            DeleteObject(rgn);
                        } else {
                            SelectClipRgn(self.dc, std::ptr::null_mut());
                        }
                    }
                }
                Cmd::AppIcon(x, y, s) => unsafe {
                    windows_sys::Win32::UI::WindowsAndMessaging::DrawIconEx(
                        self.dc, *x, y - y0, icon, *s, *s, 0, std::ptr::null_mut(), 3,
                    );
                },
                Cmd::Nop => {}
            }
        }
    }

    fn fill(&self, px: &mut [u32], r: Rect, col: Color) {
        let r = r.intersect(&self.clip);
        if r.is_empty() || col.a() == 0 {
            return;
        }
        for y in r.y..r.b() {
            let row = ((y - self.y0) * self.w) as usize;
            for p in &mut px[row + r.x as usize..row + r.r() as usize] {
                *p = blend(*p, col.0, col.a());
            }
        }
    }

    /// Пиксель с покрытием cov (0..1).
    #[inline]
    fn put(&self, px: &mut [u32], x: i32, y: i32, col: Color, cov: f32) {
        if !self.clip.contains(x, y) || cov <= 0.0 {
            return;
        }
        let i = ((y - self.y0) * self.w + x) as usize;
        let a = (col.a() as f32 * cov.min(1.0)) as u32;
        px[i] = blend(px[i], col.0, a);
    }

    fn rrect(&self, px: &mut [u32], r: Rect, rad: i32, fill: Color, border: Option<(Color, i32)>) {
        let rad = rad.min(r.w / 2).min(r.h / 2).max(0);
        // фон и рамку считаем одним проходом по покрытию: снаружи → рамка → внутри
        let (bw, bcol) = border.map(|(c, w)| (w, c)).unwrap_or((0, fill));
        let span = r.intersect(&self.clip);
        if span.is_empty() {
            return;
        }
        let radf = rad as f32;
        for y in span.y..span.b() {
            for x in span.x..span.r() {
                // расстояние от пикселя до скруглённой фигуры (отрицательное — внутри)
                let fx = x as f32 + 0.5;
                let fy = y as f32 + 0.5;
                let cx = fx.clamp(r.x as f32 + radf, r.r() as f32 - radf);
                let cy = fy.clamp(r.y as f32 + radf, r.b() as f32 - radf);
                let in_corner = (fx - cx).abs() > 0.0 && (fy - cy).abs() > 0.0;
                let d = if in_corner {
                    ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt() - radf
                } else {
                    // по сторонам: до ближайшего края
                    let dx = (r.x as f32 - fx).max(fx - r.r() as f32);
                    let dy = (r.y as f32 - fy).max(fy - r.b() as f32);
                    dx.max(dy)
                };
                let outer = (0.5 - d).clamp(0.0, 1.0);
                if outer <= 0.0 {
                    continue;
                }
                if bw > 0 {
                    let inner = (0.5 - (d + bw as f32)).clamp(0.0, 1.0);
                    if inner > 0.0 {
                        self.put(px, x, y, fill, inner);
                    }
                    self.put(px, x, y, bcol, outer - inner);
                } else {
                    self.put(px, x, y, fill, outer);
                }
            }
        }
    }

    fn circle(&self, px: &mut [u32], cx: i32, cy: i32, rad: i32, col: Color) {
        let r = Rect::new(cx - rad - 1, cy - rad - 1, 2 * rad + 2, 2 * rad + 2).intersect(&self.clip);
        for y in r.y..r.b() {
            for x in r.x..r.r() {
                let d = ((x as f32 + 0.5 - cx as f32).powi(2) + (y as f32 + 0.5 - cy as f32).powi(2)).sqrt() - rad as f32;
                self.put(px, x, y, col, 0.5 - d);
            }
        }
    }

    fn text(&self, fonts: &Fonts, x: i32, y: i32, f: Font, col: Color, s: &str) {
        let w: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            SelectObject(self.dc, fonts.get(f));
            SetTextColor(self.dc, col.colorref());
            TextOutW(self.dc, x, y - self.y0, w.as_ptr(), w.len() as i32);
        }
    }
}

impl Drop for Band {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bmp);
            DeleteDC(self.dc);
        }
    }
}

//! Рисование окна без WebView и без GPU.
//!
//! Кадр — это список команд (прямоугольники, скругления, круги, текст, иконки). Выводится он полосами:
//! буфер всего на BAND строк пикселей, а не на всё окно — так окно 1360×900 держит ~0,5 МБ вместо 5–11 МБ.
//! Фигуры и иконки рисуем сами, текст растеризует DirectWrite (как браузер в старом интерфейсе),
//! а смешиваем его с фоном тоже сами — с гамма-коррекцией.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use windows::core::{Interface, BOOL, PCWSTR};
use windows::Win32::Graphics::DirectWrite::*;
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Gdi::*;

pub use super::icons::Icon;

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

/// Шрифт кадра: семейство, кегль в пикселях, вес (400 — обычный, 500 — средний, как font-weight в CSS).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Font {
    pub family: Family,
    pub px: i32,
    pub weight: u16,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Family {
    Sans,
    Mono,
}

#[derive(Clone, Debug)]
pub enum Cmd {
    Rect(Rect, Color),
    /// скруглённый прямоугольник: радиус, заливка, (цвет рамки, толщина)
    RRect(Rect, i32, Color, Option<(Color, i32)>),
    Circle(i32, i32, i32, Color),
    Flow(Flow),
    /// текст: левый верх, шрифт, цвет (с прозрачностью), строка
    Text(i32, i32, Font, Color, String),
    /// иконка: левый верх, размер, цвет
    Icon(i32, i32, i32, Color, Icon),
    Clip(Option<Rect>),
    /// значок приложения из ресурсов: x, y, размер
    AppIcon(i32, i32, i32),
    Nop,
}

/// Плавная линия между двумя точками: уходит и приходит прямо, посередине перетекает вбок.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Flow {
    pub from: (i32, i32),
    pub to: (i32, i32),
    pub width: i32,
    pub color: Color,
    /// сверху вниз; иначе слева направо
    pub down: bool,
}

impl Cmd {
    /// Вертикальные границы для отсечения полосами (None — команда состояния, нужна всегда).
    fn span(&self, fonts: &Fonts) -> Option<(i32, i32)> {
        match self {
            Cmd::Rect(r, _) | Cmd::RRect(r, ..) => Some((r.y, r.b())),
            Cmd::Circle(_, cy, rad, _) => Some((cy - rad - 1, cy + rad + 1)),
            Cmd::Flow(f) => Some((f.from.1.min(f.to.1) - f.width - 1, f.from.1.max(f.to.1) + f.width + 1)),
            // хвосты букв и диакритика выходят за строку — с запасом
            Cmd::Text(_, y, f, ..) => Some((y - f.px / 2, y + fonts.metrics(*f).height + f.px / 2)),
            Cmd::Icon(_, y, s, ..) | Cmd::AppIcon(_, y, s) => Some((*y, y + s)),
            Cmd::Clip(_) | Cmd::Nop => None,
        }
    }
}

pub struct Metrics {
    pub height: i32,
    pub ascent: i32,
}

/// Начертание: грань DirectWrite и кеш знаков (глиф и ширина в пикселях).
struct Face {
    face: IDWriteFontFace,
    face1: Option<IDWriteFontFace1>,
    em: f32,
    ascent: f32,
    descent: f32,
    glyphs: RefCell<HashMap<char, (u16, f32)>>,
}

/// Шрифты DirectWrite, измерение текста и маски иконок. Живут, пока открыто окно.
pub struct Fonts {
    factory: IDWriteFactory,
    sans: Option<IDWriteFontFamily>,
    mono: Option<IDWriteFontFamily>,
    faces: RefCell<HashMap<Font, Rc<Face>>>,
    icons: RefCell<HashMap<(Icon, i32), Rc<Vec<u8>>>>,
}

fn family(coll: &IDWriteFontCollection, names: &[&str]) -> Option<IDWriteFontFamily> {
    for n in names {
        let w: Vec<u16> = n.encode_utf16().chain(std::iter::once(0)).collect();
        let (mut idx, mut exists) = (0u32, BOOL(0));
        unsafe {
            if coll.FindFamilyName(PCWSTR(w.as_ptr()), &mut idx, &mut exists).is_ok() && exists.as_bool() {
                if let Ok(f) = coll.GetFontFamily(idx) {
                    return Some(f);
                }
            }
        }
    }
    None
}

/// Флаг (пара «региональных букв») в шрифтах Windows не нарисовать — показываем буквы: GE.
fn display_char(ch: char) -> char {
    match ch as u32 {
        c @ 0x1F1E6..=0x1F1FF => char::from(b'A' + (c - 0x1F1E6) as u8),
        _ => ch,
    }
}

impl Fonts {
    pub fn new() -> Self {
        let factory: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }.expect("DirectWrite недоступен");
        let mut coll = None;
        unsafe {
            let _ = factory.GetSystemFontCollection(&mut coll, false);
        }
        let coll = coll.expect("нет системных шрифтов");
        Fonts {
            sans: family(&coll, &["Segoe UI Variable Text", "Segoe UI"]),
            mono: family(&coll, &["Cascadia Mono", "Cascadia Code", "Consolas"]),
            factory,
            faces: Default::default(),
            icons: Default::default(),
        }
    }

    fn face(&self, f: Font) -> Rc<Face> {
        if let Some(x) = self.faces.borrow().get(&f) {
            return x.clone();
        }
        let fam = match f.family {
            Family::Sans => self.sans.as_ref(),
            Family::Mono => self.mono.as_ref(),
        }
        .or(self.sans.as_ref())
        .expect("нет шрифта");
        let px = f.px.max(1) as f32;
        // именованное начертание семейства (Regular/Semibold с оптикой «Text») — так выбирал шрифт WebView2
        let face = unsafe {
            let font = fam.GetFirstMatchingFont(DWRITE_FONT_WEIGHT(f.weight as i32), DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL).expect("нет начертания");
            font.CreateFontFace().expect("нет грани шрифта")
        };
        let mut m = DWRITE_FONT_METRICS::default();
        unsafe { face.GetMetrics(&mut m) };
        let k = px / m.designUnitsPerEm as f32;
        let x = Rc::new(Face {
            face1: face.cast::<IDWriteFontFace1>().ok().filter(|f1| unsafe { f1.HasKerningPairs().as_bool() }),
            face,
            em: px,
            ascent: m.ascent as f32 * k,
            descent: m.descent as f32 * k,
            glyphs: Default::default(),
        });
        self.faces.borrow_mut().insert(f, x.clone());
        x
    }

    /// Глифы строки и их ширины (с кернингом). Третий массив — сколько UTF-16 знаков на глиф.
    fn shape(&self, face: &Face, s: &str) -> (Vec<u16>, Vec<f32>, Vec<u8>) {
        let mut ids = Vec::with_capacity(s.len());
        let mut adv = Vec::with_capacity(s.len());
        let mut units = Vec::with_capacity(s.len());
        let mut cache = face.glyphs.borrow_mut();
        for ch in s.chars() {
            let (g, a) = *cache.entry(ch).or_insert_with(|| unsafe {
                let index = |c: char| {
                    let mut g = 0u16;
                    let _ = face.face.GetGlyphIndices(&(c as u32), 1, &mut g);
                    g
                };
                let mut g = index(display_char(ch));
                let mut gm = DWRITE_GLYPH_METRICS::default();
                let _ = face.face.GetDesignGlyphMetrics(&g, 1, &mut gm, false);
                let mut m = DWRITE_FONT_METRICS::default();
                face.face.GetMetrics(&mut m);
                if crate::core::is_emoji(ch) || (g == 0 && !ch.is_control()) {
                    // эмодзи не показываем; знака нет в шрифте — тоже пусто, а не ромбик-заглушка
                    g = index(' ');
                    return (g, 0.0);
                }
                (g, gm.advanceWidth as f32 * face.em / m.designUnitsPerEm as f32)
            });
            ids.push(g);
            adv.push(a);
            units.push(ch.len_utf16() as u8);
        }
        if let Some(f1) = &face.face1 {
            if ids.len() > 1 {
                let mut adj = vec![0i32; ids.len()];
                unsafe {
                    if f1.GetKerningPairAdjustments(ids.len() as u32, ids.as_ptr(), adj.as_mut_ptr()).is_ok() {
                        let mut m = DWRITE_FONT_METRICS::default();
                        face.face.GetMetrics(&mut m);
                        let k = face.em / m.designUnitsPerEm as f32;
                        for (a, d) in adv.iter_mut().zip(adj) {
                            *a += d as f32 * k;
                        }
                    }
                }
            }
        }
        (ids, adv, units)
    }

    pub fn metrics(&self, f: Font) -> Metrics {
        let x = self.face(f);
        Metrics { height: (x.ascent + x.descent).round() as i32, ascent: x.ascent.round() as i32 }
    }

    /// Ширина строки в пикселях.
    pub fn width(&self, f: Font, s: &str) -> i32 {
        if s.is_empty() {
            return 0;
        }
        let x = self.face(f);
        self.shape(&x, s).1.iter().sum::<f32>().ceil() as i32
    }

    /// Смещения после каждого UTF-16 знака (для курсора в поле ввода).
    pub fn offsets(&self, f: Font, s: &str) -> Vec<i32> {
        let x = self.face(f);
        let (_, adv, units) = self.shape(&x, s);
        let mut out = Vec::with_capacity(s.len());
        let mut acc = 0.0;
        for (a, u) in adv.iter().zip(units) {
            acc += a;
            for _ in 0..u {
                out.push(acc.round() as i32);
            }
        }
        out
    }

    /// Маска иконки нужного размера (из кеша).
    fn icon(&self, i: Icon, size: i32) -> Rc<Vec<u8>> {
        self.icons.borrow_mut().entry((i, size)).or_insert_with(|| Rc::new(super::icons::render(i, size))).clone()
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
                } else {
                    out.push(std::mem::replace(&mut line, word.to_string()));
                }
                // слово длиннее строки (путь, ссылка) — режем по знакам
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
                Cmd::Flow(f) => self.flow(px, f),
                Cmd::Text(x, y, f, col, s) => self.text(px, fonts, *x, *y, *f, *col, s),
                Cmd::Icon(x, y, s, col, i) => self.icon(px, fonts, *x, *y, *s, *col, *i),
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
        // внутри (дальше радиуса и рамки от краёв) покрытие полное: там сплошная заливка строкой,
        // формулу скругления считаем только у краёв и в углах — карточка во всё окно в разы дешевле
        let inset = rad.max(bw) + 1;
        let (ix0, ix1) = ((r.x + inset).max(span.x), (r.r() - inset).min(span.r()));
        for y in span.y..span.b() {
            let mid = y >= r.y + inset && y < r.b() - inset && ix0 < ix1;
            let (a, b) = if mid { (ix0, ix1) } else { (span.r(), span.r()) };
            if mid && fill.a() > 0 {
                let row = ((y - self.y0) * self.w) as usize;
                for p in &mut px[row + ix0 as usize..row + ix1 as usize] {
                    *p = blend(*p, fill.0, fill.a());
                }
            }
            for x in (span.x..a).chain(b..span.r()) {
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

    /// Идём вдоль линии по пикселю и закрашиваем её поперечник; на крутом склоне он шире, а толщина та же.
    fn flow(&self, px: &mut [u32], f: &Flow) {
        let turn = |(x, y): (i32, i32)| if f.down { (y, x) } else { (x, y) };
        let ((a, side_a), (b, side_b)) = (turn(f.from), turn(f.to));
        let c = self.clip;
        let ((lo, hi), (side_lo, side_hi)) = if f.down { ((c.y, c.b()), (c.x, c.r())) } else { ((c.x, c.r()), (c.y, c.b())) };
        let (len, shift, half) = ((b - a) as f32, (side_b - side_a) as f32, f.width as f32 / 2.0);
        for s in a.max(lo)..b.min(hi) {
            let t = ((s - a) as f32 + 0.5) / len;
            let mid = side_a as f32 + shift * t * t * (3.0 - 2.0 * t);
            let slope = shift * 6.0 * t * (1.0 - t) / len;
            let steep = (1.0 + slope * slope).sqrt();
            let reach = (half + 0.5) * steep;
            for o in ((mid - reach).floor() as i32).max(side_lo)..((mid + reach).ceil() as i32).min(side_hi) {
                let cover = half + 0.5 - (o as f32 + 0.5 - mid).abs() / steep;
                let (x, y) = turn((s, o));
                self.put(px, x, y, f.color, cover);
            }
        }
    }

    /// Строка: DirectWrite даёт покрытие по субпикселям (ClearType), смешиваем в линейном свете.
    #[allow(clippy::too_many_arguments)]
    fn text(&self, px: &mut [u32], fonts: &Fonts, x: i32, y: i32, f: Font, col: Color, s: &str) {
        if s.is_empty() || col.a() == 0 {
            return;
        }
        let face = fonts.face(f);
        let (ids, adv, _) = fonts.shape(&face, s);
        let run = DWRITE_GLYPH_RUN {
            fontFace: std::mem::ManuallyDrop::new(Some(face.face.clone())),
            fontEmSize: face.em,
            glyphCount: ids.len() as u32,
            glyphIndices: ids.as_ptr(),
            glyphAdvances: adv.as_ptr(),
            glyphOffsets: std::ptr::null(),
            isSideways: BOOL(0),
            bidiLevel: 0,
        };
        // строка во всю высоту, как в CSS: базовая линия = верх + подъём
        let baseline = (y - self.y0) as f32 + face.ascent.round();
        // оттенки серого без ClearType — так рисовал WebView2 в старом интерфейсе
        let ana = unsafe {
            match fonts.factory.cast::<IDWriteFactory2>() {
                Ok(f2) => f2.CreateGlyphRunAnalysis(
                    &run,
                    None,
                    DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC,
                    DWRITE_MEASURING_MODE_NATURAL,
                    DWRITE_GRID_FIT_MODE_DEFAULT,
                    DWRITE_TEXT_ANTIALIAS_MODE_GRAYSCALE,
                    x as f32,
                    baseline,
                ),
                Err(e) => Err(e),
            }
        };
        let mut run = run;
        unsafe { std::mem::ManuallyDrop::drop(&mut run.fontFace) };
        let Ok(ana) = ana else { return };
        let Ok(b) = (unsafe { ana.GetAlphaTextureBounds(DWRITE_TEXTURE_ALIASED_1x1) }) else { return };
        let (w, h) = (b.right - b.left, b.bottom - b.top);
        if w <= 0 || h <= 0 {
            return;
        }
        let mut cov = vec![0u8; (w * h) as usize];
        let rect = windows::Win32::Foundation::RECT { left: b.left, top: b.top, right: b.right, bottom: b.bottom };
        if unsafe { ana.CreateAlphaTexture(DWRITE_TEXTURE_ALIASED_1x1, &rect, &mut cov) }.is_err() {
            return;
        }
        // смешиваем в sRGB, как Chromium: светлые буквы на тёмном фоне не истончаются
        for j in 0..h {
            for i in 0..w {
                let m = cov[(j * w + i) as usize];
                if m > 0 {
                    self.put(px, b.left + i, self.y0 + b.top + j, col, m as f32 / 255.0);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn icon(&self, px: &mut [u32], fonts: &Fonts, x: i32, y: i32, size: i32, col: Color, i: Icon) {
        let mask = fonts.icon(i, size);
        for j in 0..size {
            for k in 0..size {
                let m = mask[(j * size + k) as usize];
                if m > 0 {
                    self.put(px, x + k, y + j, col, m as f32 / 255.0);
                }
            }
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

#[cfg(test)]
mod dw_tests {
    use super::*;

    #[test]
    fn flags_become_letters_and_emoji_take_no_space() {
        assert_eq!(display_char('\u{1F1EC}'), 'G');
        assert_eq!(display_char('\u{1F1EA}'), 'E');
        let f = Fonts::new();
        let font = Font { family: Family::Sans, px: 14, weight: 400 };
        assert_eq!(f.width(font, "Fastly \u{1F1EC}\u{1F1EA}"), f.width(font, "Fastly GE"));
        assert_eq!(f.width(font, "Self check \u{1F9E0}"), f.width(font, "Self check "));
        assert_eq!(f.width(font, "\u{2705}ok\u{2B50}"), f.width(font, "ok"));
    }

    #[test]
    fn long_word_after_short_one_is_cut_to_width() {
        let f = Fonts::new();
        let font = Font { family: Family::Sans, px: 13, weight: 400 };
        let lines = f.wrap(font, r"в C:\Users\someone\AppData\Local\Programs\zapret-discord-youtube", 120);
        assert!(lines.len() > 2, "{lines:?}");
        assert!(lines.iter().all(|l| f.width(font, l) <= 120), "{lines:?}");
    }

    #[test]
    fn flow_joins_its_ends_with_an_even_line() {
        let ink = Color::rgb(255, 255, 255);
        let mut band = Band::new(std::ptr::null_mut(), 60);
        let mut paint = |cmds: &[Cmd]| -> Vec<u32> {
            band.render(0, cmds, &Fonts::new(), Color::rgb(0, 0, 0), std::ptr::null_mut());
            unsafe { std::slice::from_raw_parts(band.bits, (60 * BAND) as usize) }.iter().map(|p| p & 0xff).collect()
        };
        let line = |from, to, down| Cmd::Flow(Flow { from, to, width: 2, color: ink, down });
        let across = paint(&[line((10, 10), (50, 30), false)]);
        let at = |px: &[u32], x: i32, y: i32| px[(y * 60 + x) as usize];
        // начинается и кончается ровно, в середине — посередине
        assert!(at(&across, 11, 9) > 200 && at(&across, 11, 10) > 200 && at(&across, 48, 29) > 200, "концы");
        assert!(at(&across, 30, 20) > 150 && at(&across, 30, 10) == 0, "середина");
        assert_eq!((at(&across, 9, 10), at(&across, 50, 30)), (0, 0), "за концы не выходит");
        // толщина везде одна: столбец закрашен не меньше чем на два пикселя
        let ink_in = |x: i32| (0..BAND).map(|y| at(&across, x, y)).sum::<u32>() as f32 / 255.0;
        assert!((12..48).all(|x| (1.9..3.2).contains(&ink_in(x))), "{:?}", (12..48).map(ink_in).collect::<Vec<_>>());
        // сверху вниз — та же линия, повёрнутая набок
        let down = paint(&[line((10, 10), (30, 50), true)]);
        assert!((10..50).all(|s| (10..30).all(|o| at(&down, o, s) == at(&across, s, o))));
        // обрезается
        let cut = paint(&[Cmd::Clip(Some(Rect::new(0, 0, 30, 60))), line((10, 10), (50, 30), false)]);
        assert!(at(&cut, 11, 10) > 200 && (30..60).all(|x| (0..BAND).all(|y| at(&cut, x, y) == 0)));
    }

    #[test]
    fn semibold_is_wider() {
        let f = Fonts::new();
        let w = |wt| f.width(Font { family: Family::Sans, px: 28, weight: wt }, "Остановлен Запустить");
        assert!(w(400) < w(600), "полужирное начертание не нашлось");
    }
}

/// Отрисовать кадр целиком в память, без окна (для замеров).
#[cfg(test)]
pub fn render_offscreen(cmds: &[Cmd], fonts: &Fonts, width: i32, height: i32, bg: Color) {
    let mut band = Band::new(std::ptr::null_mut(), width);
    let mut y = 0;
    while y < height {
        band.render(y, cmds, fonts, bg, std::ptr::null_mut());
        y += BAND;
    }
}

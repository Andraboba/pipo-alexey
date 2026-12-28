//! Интерфейс в немедленном режиме: страница каждый кадр заново описывает, что нарисовать,
//! а виджеты по ходу отвечают, нажали ли на них. Состояние между кадрами — в `Persist`.
//!
//! Событие мыши или клавиатуры прогоняет кадр (обработка), потом ещё один (отрисовка нового состояния).

use std::collections::HashMap;
use std::time::Instant;

use super::gfx::{Cmd, Color, Family, Flow, Font, Fonts, Icon, Rect};
use super::theme::Theme;

pub type Id = u64;

/// Ключ виджета по строке (FNV-1a).
pub fn id(s: &str) -> Id {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

pub fn id2(a: Id, s: &str) -> Id {
    let mut h = a ^ 0x9e37_79b9_7f4a_7c15;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

#[derive(Clone, Copy, Debug)]
pub struct Key {
    pub vk: u32,
    pub ctrl: bool,
    pub shift: bool,
}

/// Ввод за один кадр.
#[derive(Default, Debug)]
pub struct Input {
    pub mx: i32,
    pub my: i32,
    pub inside: bool,
    /// левая кнопка зажата
    pub down: bool,
    /// нажата в этом кадре
    pub pressed: bool,
    /// отпущена в этом кадре
    pub released: bool,
    pub double: bool,
    /// правая кнопка отпущена в этом кадре
    pub right: bool,
    pub wheel: i32,
    pub keys: Vec<Key>,
    pub chars: Vec<char>,
}

#[derive(Default, Clone, Copy)]
pub struct EditState {
    pub caret: usize,
    pub anchor: usize,
    /// по горизонтали (поле) или вертикали (многострочное), в пикселях
    pub scroll: i32,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Cursor {
    #[default]
    Arrow,
    Hand,
    IBeam,
}

/// Пункт выпадающего списка: заголовок группы или значение.
#[derive(Clone)]
pub enum Item {
    Group(String),
    Value(String, String),
}

struct OpenSelect {
    id: Id,
    anchor: Rect,
    items: Vec<Item>,
    value: String,
    scroll: i32,
}

/// Состояние интерфейса между кадрами.
#[derive(Default)]
pub struct Persist {
    pub active: Option<Id>,
    pub focus: Option<Id>,
    pub edits: HashMap<Id, EditState>,
    pub scroll: HashMap<Id, i32>,
    select: Option<OpenSelect>,
    select_result: Option<(Id, String)>,
    tip: Option<(Id, Instant)>,
    drag: Option<(Id, i32, i32)>,
    pub caret_on: bool,
    pub cursor: Cursor,
    /// виджет что-то поменял — нужен ещё один кадр
    pub again: bool,
    /// через сколько мс перерисовать (подсказка, мигание курсора)
    pub wake_ms: Option<u32>,
    /// место курсора ввода для IME
    pub caret_rect: Option<Rect>,
}

impl Persist {
    pub fn popup_open(&self) -> bool {
        self.select.is_some()
    }
    pub fn close_popups(&mut self) {
        self.select = None;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Btn {
    /// главная кнопка: светлая на тёмном
    Solid,
    Normal,
    Ghost,
    Danger,
    /// ссылка
    Link,
    LinkDanger,
}

pub struct Ui<'a> {
    pub cmds: Vec<Cmd>,
    pub fonts: &'a Fonts,
    pub th: Theme,
    /// пикселей на «CSS-пиксель» (DPI × масштаб интерфейса)
    pub s: f32,
    pub inp: &'a Input,
    pub st: &'a mut Persist,
    /// ввод для основного слоя выключен (открыт список или диалог)
    pub blocked: bool,
    clip: Vec<Rect>,
    /// фон, на котором сейчас рисуем (для смешивания полупрозрачного текста)
    pub under: Color,
    pub width: i32,
    pub height: i32,
    tip_hover: Option<(Id, Rect, String)>,
    edit_claimed: bool,
    wheel_used: bool,
    /// что можно нажать в этом кадре: тесты проверяют, что кнопки не налезают друг на друга
    #[cfg(test)]
    pub zones: Vec<Rect>,
}

pub struct Frame {
    pub cmds: Vec<Cmd>,
}

impl<'a> Ui<'a> {
    pub fn new(fonts: &'a Fonts, th: Theme, s: f32, inp: &'a Input, st: &'a mut Persist, width: i32, height: i32) -> Self {
        st.cursor = Cursor::Arrow;
        st.again = false;
        st.wake_ms = None;
        st.caret_rect = None;
        let blocked = st.select.is_some();
        if !inp.down && !inp.released {
            st.active = None;
            st.drag = None;
        }
        Ui {
            cmds: Vec::with_capacity(512),
            fonts,
            th,
            s,
            inp,
            st,
            blocked,
            clip: Vec::new(),
            under: th.bg,
            width,
            height,
            #[cfg(test)]
            zones: Vec::new(),
            tip_hover: None,
            edit_claimed: false,
            wheel_used: false,
        }
    }

    // ---------- размеры и шрифты ----------

    pub fn px(&self, v: f32) -> i32 {
        (v * self.s).round() as i32
    }

    pub fn font(&self, size: f32, bold: bool) -> Font {
        // в CSS было 500, но WebView2 подбирал ближайшее именованное начертание — Semibold
        Font { family: Family::Sans, px: self.px(size), weight: if bold { 600 } else { 400 } }
    }

    pub fn mono(&self, size: f32) -> Font {
        Font { family: Family::Mono, px: self.px(size), weight: 400 }
    }


    pub fn tw(&self, f: Font, s: &str) -> i32 {
        self.fonts.width(f, s)
    }

    /// Высота строки для шрифта (как line-height в CSS).
    pub fn lh(&self, f: Font) -> i32 {
        ((f.px as f32) * 1.43).round() as i32
    }

    // ---------- ввод ----------

    pub fn live(&self) -> bool {
        !self.blocked
    }

    pub fn clip_rect(&self) -> Option<Rect> {
        self.clip.last().copied()
    }

    pub fn hover(&self, r: Rect) -> bool {
        self.live()
            && self.inp.inside
            && r.contains(self.inp.mx, self.inp.my)
            && self.clip.last().is_none_or(|c| c.contains(self.inp.mx, self.inp.my))
    }

    /// Общая логика нажатия: true — нажали и отпустили на этом же виджете.
    pub fn click(&mut self, id: Id, r: Rect) -> bool {
        #[cfg(test)]
        self.zones.push(r);
        let hot = self.hover(r);
        if hot {
            self.st.cursor = Cursor::Hand;
            if self.inp.pressed {
                self.st.active = Some(id);
            }
        }
        if self.inp.released && self.st.active == Some(id) {
            self.st.active = None;
            if hot {
                self.st.again = true;
                return true;
            }
        }
        false
    }

    pub fn right_click(&self, r: Rect) -> bool {
        self.hover(r) && self.inp.right
    }

    pub fn pressed_on(&self, id: Id) -> bool {
        self.st.active == Some(id) && self.inp.down
    }

    /// Колесо мыши над областью (один раз за кадр — самая вложенная область забирает).
    pub fn take_wheel(&mut self, r: Rect) -> i32 {
        if self.wheel_used || self.inp.wheel == 0 || !self.hover(r) {
            return 0;
        }
        self.wheel_used = true;
        self.inp.wheel
    }

    // ---------- рисование ----------

    pub fn rect(&mut self, r: Rect, c: Color) {
        self.cmds.push(Cmd::Rect(r, c));
    }

    pub fn rrect(&mut self, r: Rect, rad: f32, fill: Color, border: Option<Color>) {
        let rad = self.px(rad);
        let b = border.map(|c| (c, self.px(1.0).max(1)));
        self.cmds.push(Cmd::RRect(r, rad, fill, b));
    }

    pub fn circle(&mut self, cx: i32, cy: i32, rad: i32, c: Color) {
        self.cmds.push(Cmd::Circle(cx, cy, rad, c));
    }

    /// Плавная линия от точки к точке: вниз или вправо.
    pub fn flow(&mut self, from: (i32, i32), to: (i32, i32), width: f32, color: Color, down: bool) {
        self.cmds.push(Cmd::Flow(Flow { from, to, width: self.px(width).max(1), color, down }));
    }

    /// Текст: (x, y) — левый верх строки высотой lh(f); текст по центру строки.
    pub fn text(&mut self, x: i32, y: i32, f: Font, c: Color, s: &str) -> i32 {
        if s.is_empty() {
            return 0;
        }
        let m = self.fonts.metrics(f);
        let ty = y + (self.lh(f) - m.height) / 2;
        self.cmds.push(Cmd::Text(x, ty, f, c, s.to_string()));
        self.tw(f, s)
    }

    pub fn text_right(&mut self, right: i32, y: i32, f: Font, c: Color, s: &str) {
        let w = self.tw(f, s);
        self.text(right - w, y, f, c, s);
    }

    pub fn text_center(&mut self, r: Rect, f: Font, c: Color, s: &str) {
        let w = self.tw(f, s);
        let y = r.y + (r.h - self.lh(f)) / 2;
        self.text(r.x + (r.w - w) / 2, y, f, c, s);
    }

    /// Текст с переносом по словам; возвращает высоту.
    pub fn para(&mut self, x: i32, y: i32, w: i32, f: Font, c: Color, s: &str) -> i32 {
        let lh = self.lh(f);
        let lines = self.fonts.wrap(f, s, w.max(1));
        for (i, l) in lines.iter().enumerate() {
            self.text(x, y + i as i32 * lh, f, c, l);
        }
        lines.len() as i32 * lh
    }

    /// Высота абзаца без рисования.
    pub fn para_h(&self, w: i32, f: Font, s: &str) -> i32 {
        self.fonts.wrap(f, s, w.max(1)).len() as i32 * self.lh(f)
    }

    /// Текст в одну строку, обрезанный «…» по ширине.
    pub fn text_fit(&mut self, x: i32, y: i32, w: i32, f: Font, c: Color, s: &str) {
        let t = self.fonts.ellipsize(f, s, w);
        self.text(x, y, f, c, &t);
    }

    /// Иконка size×size (в CSS-пикселях) с левым верхом в (x, y).
    pub fn icon(&mut self, x: i32, y: i32, size: f32, c: Color, i: Icon) {
        let s = self.px(size);
        self.cmds.push(Cmd::Icon(x, y, s, c, i));
    }

    pub fn push_clip(&mut self, r: Rect) {
        let r = match self.clip.last() {
            Some(c) => c.intersect(&r),
            None => r,
        };
        self.clip.push(r);
        self.cmds.push(Cmd::Clip(Some(r)));
    }

    /// Виден ли прямоугольник (с учётом текущей области отсечения и окна). Длинные списки
    /// рисуют только видимые строки, остальные лишь занимают место.
    pub fn visible(&self, r: Rect) -> bool {
        let view = self.clip.last().copied().unwrap_or(Rect::new(0, 0, self.width, self.height));
        r.b() > view.y && r.y < view.b()
    }

    pub fn pop_clip(&mut self) {
        self.clip.pop();
        self.cmds.push(Cmd::Clip(self.clip.last().copied()));
    }

    /// Место под фон, который станет известен после содержимого (карточка растёт по высоте).
    pub fn reserve(&mut self) -> usize {
        self.cmds.push(Cmd::Nop);
        self.cmds.len() - 1
    }

    pub fn fill_reserved(&mut self, idx: usize, cmd: Cmd) {
        self.cmds[idx] = cmd;
    }

    /// Карточка: фон под содержимое, нарисованное после `begin_card`.
    pub fn begin_card(&mut self) -> usize {
        self.under = self.th.panel;
        self.reserve()
    }

    pub fn end_card(&mut self, idx: usize, r: Rect) {
        let rad = self.px(12.0);
        let b = (self.th.line, self.px(1.0).max(1));
        self.cmds[idx] = Cmd::RRect(r, rad, self.th.panel, Some(b));
        self.under = self.th.bg;
    }

    pub fn hline(&mut self, x: i32, y: i32, w: i32, c: Color) {
        let t = self.px(1.0).max(1);
        self.rect(Rect::new(x, y, w, t), c);
    }

    /// Знак: монограмма «П» янтарём на плашке, как Logo в старом интерфейсе.
    pub fn app_icon(&mut self, x: i32, y: i32, size: i32) {
        let r = Rect::new(x, y, size, size);
        self.rrect(r, size as f32 / 4.0 / self.s, self.th.raised, None);
        self.cmds.push(Cmd::Icon(x, y, size, self.th.amber, Icon::Logo));
    }

    // ---------- виджеты ----------

    pub fn btn_h(&self, small: bool) -> i32 {
        self.px(if small { 28.0 } else { 36.0 })
    }

    pub fn btn_w(&self, label: &str, small: bool) -> i32 {
        let f = self.font(if small { 12.0 } else { 13.0 }, true);
        self.tw(f, label) + self.px(if small { 24.0 } else { 32.0 })
    }

    /// Ширина кнопки со значком.
    pub fn icon_btn_w(&self, label: &str, small: bool) -> i32 {
        self.btn_w(label, small) + self.px(22.0)
    }

    /// Кнопка в точке (x, y). Возвращает (прямоугольник, нажата).
    /// Ссылки (Btn::Link) — только чтобы раскрыть или скрыть; всё, что выполняет действие, рисуем с рамкой.
    pub fn button(&mut self, key: Id, x: i32, y: i32, label: &str, kind: Btn, enabled: bool, small: bool) -> (Rect, bool) {
        self.button_impl(key, x, y, None, label, kind, enabled, small)
    }

    /// Кнопка со значком слева: для действий, которые должны находиться взглядом.
    #[allow(clippy::too_many_arguments)]
    pub fn icon_button(&mut self, key: Id, x: i32, y: i32, icon: Icon, label: &str, kind: Btn, enabled: bool, small: bool) -> (Rect, bool) {
        self.button_impl(key, x, y, Some(icon), label, kind, enabled, small)
    }

    #[allow(clippy::too_many_arguments)]
    fn button_impl(&mut self, key: Id, x: i32, y: i32, icon: Option<Icon>, label: &str, kind: Btn, enabled: bool, small: bool) -> (Rect, bool) {
        let f = self.font(if small { 12.0 } else { 13.0 }, true);
        let (w, h) = match kind {
            Btn::Link | Btn::LinkDanger => (self.tw(f, label), self.lh(f)),
            _ if icon.is_some() => (self.icon_btn_w(label, small), self.btn_h(small)),
            _ => (self.btn_w(label, small), self.btn_h(small)),
        };
        let r = Rect::new(x, y, w, h);
        let clicked = enabled && self.click(key, r);
        let hot = enabled && self.hover(r);
        let pressed = self.pressed_on(key);
        let th = self.th;
        let (bg, fg, border) = match kind {
            Btn::Solid => (if hot { th.btn.with_alpha(0.88) } else { th.btn }, th.btn_ink, None),
            Btn::Normal => (th.raised, th.text, Some(th.text.with_alpha(if hot { 0.34 } else { 0.2 }))),
            Btn::Ghost => (if hot { th.raised } else { Color(0) }, if hot { th.text } else { th.muted }, None),
            Btn::Danger => (if hot { th.red_soft.with_alpha(2.0) } else { th.red_soft }, th.red, Some(th.red.with_alpha(0.4))),
            Btn::Link => (Color(0), if hot { th.text } else { th.muted }, None),
            Btn::LinkDanger => (Color(0), th.red, None),
        };
        let (bg, fg, border) = match (enabled, kind) {
            (true, _) => (bg, fg, border),
            // недоступная главная кнопка не должна быть самым ярким пятном экрана
            (false, Btn::Solid) => (th.raised.with_alpha(0.5), th.text.with_alpha(0.45), Some(th.line)),
            (false, Btn::Normal) => (bg.with_alpha(0.5), fg.with_alpha(0.45), Some(th.line)),
            (false, _) => (bg.with_alpha(0.5), fg.with_alpha(0.45), border),
        };
        if !matches!(kind, Btn::Link | Btn::LinkDanger) {
            let rr = if pressed { r.inset(self.px(1.0)) } else { r };
            self.rrect(rr, 8.0, bg, border);
            let under = self.under;
            self.under = bg.over(under);
            match icon {
                Some(i) => {
                    let (iw, gap) = (self.px(16.0), self.px(6.0));
                    let ix = r.x + (r.w - iw - gap - self.tw(f, label)) / 2;
                    self.icon(ix, r.y + (r.h - iw) / 2, 16.0, fg, i);
                    self.text(ix + iw + gap, r.y + (r.h - self.lh(f)) / 2, f, fg, label);
                }
                None => self.text_center(r, f, fg, label),
            }
            self.under = under;
        } else {
            self.text(x, y, f, fg, label);
            if hot {
                let t = self.px(1.0).max(1);
                self.rect(Rect::new(x, y + h - t, w, t), fg);
            }
        }
        (r, clicked)
    }

    /// Переключатель: возвращает новое значение, если щёлкнули.
    pub fn switch(&mut self, key: Id, x: i32, y: i32, on: bool, enabled: bool, label: &str) -> (Rect, Option<bool>) {
        let f = self.font(14.0, true);
        let tw = self.px(40.0);
        let th_ = self.px(24.0);
        let lw = self.tw(f, label);
        let r = Rect::new(x, y, tw + self.px(12.0) + lw, th_);
        let clicked = enabled && self.click(key, r);
        let t = self.th;
        let track = Rect::new(x, y, tw, th_);
        let alpha = if enabled { 1.0 } else { 0.4 };
        if on {
            self.rrect(track, 12.0, t.green.with_alpha(alpha), None);
        } else {
            self.rrect(track, 12.0, t.raised.with_alpha(alpha), Some(t.line2));
        }
        let knob = self.px(8.0);
        let kx = if on { track.r() - self.px(11.0) } else { track.x + self.px(11.0) };
        self.circle(kx, track.y + th_ / 2, knob, (if on { Color::rgb(255, 255, 255) } else { t.muted }).with_alpha(alpha));
        self.text(x + tw + self.px(12.0), y + (r.h - self.lh(f)) / 2, f, t.text.with_alpha(alpha.max(0.6)), label);
        (r, if clicked { Some(!on) } else { None })
    }

    /// Флажок с подписью.
    pub fn checkbox(&mut self, key: Id, x: i32, y: i32, on: bool, label: &str, enabled: bool) -> (Rect, bool) {
        let f = self.font(14.0, false);
        let b = self.px(16.0);
        let lw = self.tw(f, label);
        let h = self.lh(f).max(b);
        let r = Rect::new(x, y, b + self.px(8.0) + lw, h);
        let clicked = enabled && self.click(key, r);
        let t = self.th;
        let box_r = Rect::new(x, y + (h - b) / 2, b, b);
        let a = if enabled { 1.0 } else { 0.45 };
        if on {
            self.rrect(box_r, 4.0, t.text.with_alpha(a), None);
            let under = self.under;
            self.under = t.text;
            self.icon(box_r.x, box_r.y, 16.0, t.bg, Icon::Tick);
            self.under = under;
        } else {
            self.rrect(box_r, 4.0, Color(0), Some(t.line2.with_alpha(a * 2.0)));
        }
        self.text(x + b + self.px(8.0), y, f, t.text.with_alpha(a), label);
        (r, clicked)
    }

    /// Сегментированный выбор. Возвращает выбранное значение, если сменили.
    pub fn seg(&mut self, key: Id, x: i32, y: i32, opts: &[(&str, &str)], value: &str, enabled: bool) -> (Rect, Option<String>) {
        self.seg_sized(key, x, y, opts, value, enabled, false)
    }

    /// Сегменты; small — компактные (строки списков). Значения direct/zapret красятся цветами маршрутов.
    pub fn seg_sized(&mut self, key: Id, x: i32, y: i32, opts: &[(&str, &str)], value: &str, enabled: bool, small: bool) -> (Rect, Option<String>) {
        let f = self.font(if small { 12.0 } else { 13.0 }, false);
        let pad = self.px(if small { 8.0 } else { 12.0 });
        let h = self.px(if small { 32.0 } else { 38.0 });
        let inner = self.px(3.0);
        let widths: Vec<i32> = opts.iter().map(|(_, l)| self.tw(f, l) + 2 * pad).collect();
        let total: i32 = widths.iter().sum::<i32>() + 2 * inner;
        let r = Rect::new(x, y, total, h);
        let t = self.th;
        self.rrect(r, 9.0, t.sunk, Some(t.line));
        let mut cx = x + inner;
        let mut out = None;
        for ((v, l), w) in opts.iter().zip(widths) {
            let cell = Rect::new(cx, y + inner, w, h - 2 * inner);
            let sel = *v == value;
            if enabled && self.click(id2(key, v), cell) && !sel {
                out = Some(v.to_string());
            }
            let (on_bg, on_fg, on_line) = match *v {
                "direct" => (t.teal_soft, t.teal, t.teal.with_alpha(0.36)),
                "zapret" => (t.amber_soft, t.amber, t.amber.with_alpha(0.36)),
                _ => (t.raised, t.text, t.line2),
            };
            if sel {
                self.rrect(cell, 7.0, on_bg, Some(on_line));
            }
            let c = if sel { on_fg } else if enabled && self.hover(cell) { t.text } else { t.muted };
            self.text_center(cell, f, c.with_alpha(if enabled { 1.0 } else { 0.5 }), l);
            cx += w;
        }
        (r, out)
    }

    /// Сигнальная лампа: "green" | "amber" | "red" | "".
    pub fn lamp(&mut self, cx: i32, cy: i32, state: &str, small: bool) {
        let t = self.th;
        let c = match state {
            "green" => t.green,
            "amber" => t.amber,
            "red" => t.red,
            _ => t.faint.with_alpha(0.6),
        };
        let r = self.px(if small { 4.0 } else { 6.0 });
        if !state.is_empty() {
            self.circle(cx, cy, r * 2 + self.px(1.0), c.with_alpha(0.14));
        }
        self.circle(cx, cy, r, c);
    }

    /// Метка вида [текст] моноширинным шрифтом.
    pub fn tag(&mut self, x: i32, y: i32, s: &str, fg: Option<Color>, bg: Option<Color>) -> Rect {
        let f = self.mono(12.0);
        let w = self.tw(f, s) + self.px(16.0);
        let h = self.px(20.0);
        let r = Rect::new(x, y, w, h);
        let bgc = bg.unwrap_or(self.th.raised);
        self.rrect(r, 4.0, bgc, None);
        let under = self.under;
        self.under = bgc.over(under);
        self.text(x + self.px(8.0), y + (h - self.lh(f)) / 2, f, fg.unwrap_or(self.th.muted), s);
        self.under = under;
        r
    }

    /// Полоса прогресса 0..1 (None — бегущая).
    pub fn progress(&mut self, r: Rect, p: Option<f64>) {
        let t = self.th;
        self.rrect(r, 3.0, t.raised, None);
        let w = match p {
            Some(p) => ((r.w as f64) * p.clamp(0.0, 1.0)) as i32,
            None => r.w / 3,
        };
        if w > 0 {
            self.rrect(Rect::new(r.x, r.y, w.max(r.h), r.h), 3.0, t.text, None);
        }
    }

    /// Подсказка при наведении (показывается через полсекунды).
    pub fn tooltip(&mut self, key: Id, r: Rect, text: &str) {
        if self.hover(r) {
            self.tip_hover = Some((key, r, text.to_string()));
        }
    }

    // ---------- выпадающий список ----------

    /// Выпадающий список в прямоугольнике r. Возвращает новое значение.
    pub fn select(&mut self, key: Id, r: Rect, items: &[Item], value: &str, enabled: bool) -> Option<String> {
        let mut out = None;
        if let Some((rid, v)) = self.st.select_result.take() {
            if rid == key {
                out = Some(v);
                self.st.again = true;
            } else {
                self.st.select_result = Some((rid, v));
            }
        }
        let t = self.th;
        let open = self.st.select.as_ref().is_some_and(|s| s.id == key);
        if enabled && self.click(key, r) {
            self.st.select = Some(OpenSelect { id: key, anchor: r, items: items.to_vec(), value: value.to_string(), scroll: 0 });
        }
        let border = if open { t.muted } else { t.line2 };
        self.rrect(r, 8.0, t.sunk, Some(border));
        let f = self.font(14.0, false);
        let label = items
            .iter()
            .find_map(|i| match i {
                Item::Value(v, l) if v == value => Some(l.clone()),
                _ => None,
            })
            .unwrap_or_else(|| value.to_string());
        let under = self.under;
        self.under = t.sunk.over(under);
        let pad = self.px(12.0);
        self.text_fit(r.x + pad, r.y + (r.h - self.lh(f)) / 2, r.w - 2 * pad - self.px(16.0), f, t.text.with_alpha(if enabled { 1.0 } else { 0.5 }), &label);
        self.icon(r.r() - pad - self.px(16.0), r.y + (r.h - self.px(16.0)) / 2, 16.0, t.muted, Icon::ChevronDown);
        self.under = under;
        out
    }

    // ---------- поля ввода ----------

    fn edit_state(&mut self, key: Id, len: usize) -> EditState {
        let e = self.st.edits.entry(key).or_default();
        e.caret = e.caret.min(len);
        e.anchor = e.anchor.min(len);
        *e
    }

    /// Однострочное поле. Возвращает (изменилось, нажали Enter).
    pub fn edit(&mut self, key: Id, r: Rect, text: &mut String, placeholder: &str, enabled: bool) -> (bool, bool) {
        let f = self.font(14.0, false);
        self.edit_impl(key, r, text, placeholder, enabled, f, false)
    }

    /// Многострочное поле (без переноса строк). Возвращает «изменилось».
    pub fn textarea(&mut self, key: Id, r: Rect, text: &mut String, placeholder: &str, enabled: bool) -> bool {
        let f = self.mono(13.0);
        self.edit_impl(key, r, text, placeholder, enabled, f, true).0
    }

    fn edit_impl(&mut self, key: Id, r: Rect, text: &mut String, placeholder: &str, enabled: bool, f: Font, multi: bool) -> (bool, bool) {
        let t = self.th;
        let focused = self.st.focus == Some(key);
        let hot = enabled && self.hover(r);
        if hot {
            self.st.cursor = Cursor::IBeam;
        }
        let pad = self.px(12.0);
        let lh = self.lh(f);
        let inner = Rect::new(r.x + pad, r.y + if multi { self.px(8.0) } else { (r.h - lh) / 2 }, r.w - 2 * pad, if multi { r.h - self.px(16.0) } else { lh });
        let mut chars: Vec<char> = text.chars().collect();
        let mut es = self.edit_state(key, chars.len());
        let mut changed = false;
        let mut enter = false;

        // мышь: позиция курсора по координатам
        let pick = |ui: &Self, chars: &[char], es: &EditState, mx: i32, my: i32| -> usize {
            let (line_start, line_text) = if multi {
                // строка под мышью; ниже последней — последняя
                let row = ((my - inner.y + es.scroll) / lh).max(0) as usize;
                let mut start = 0;
                for _ in 0..row {
                    match chars[start..].iter().position(|c| *c == '\n') {
                        Some(p) => start += p + 1,
                        None => break,
                    }
                }
                let end = chars[start..].iter().position(|c| *c == '\n').map(|p| start + p).unwrap_or(chars.len());
                (start, chars[start..end].iter().collect::<String>())
            } else {
                (0, chars.iter().collect::<String>())
            };
            let offs = ui.fonts.offsets(f, &line_text);
            let x = mx - inner.x + if multi { 0 } else { es.scroll };
            let mut col = 0;
            let mut prev = 0;
            for (i, o) in offs.iter().enumerate() {
                if x < (prev + o) / 2 {
                    break;
                }
                col = i + 1;
                prev = *o;
            }
            // offsets считаются в UTF-16, а у нас знаки; для кириллицы и латиницы это одно и то же
            line_start + col.min(line_text.chars().count())
        };

        if enabled && self.live() && self.inp.pressed && r.contains(self.inp.mx, self.inp.my) && self.clip_rect().is_none_or(|c| c.contains(self.inp.mx, self.inp.my)) {
            self.st.focus = Some(key);
            self.st.active = Some(key);
            self.edit_claimed = true;
            let p = pick(self, &chars, &es, self.inp.mx, self.inp.my);
            es.caret = p;
            if !(self.inp.keys.iter().any(|k| k.shift)) {
                es.anchor = p;
            }
            if self.inp.double {
                // двойной щелчок — выделить слово
                let is_w = |c: char| c.is_alphanumeric() || c == '_' || c == '.' || c == '-';
                let mut a = p;
                while a > 0 && is_w(chars[a - 1]) {
                    a -= 1;
                }
                let mut b = p;
                while b < chars.len() && is_w(chars[b]) {
                    b += 1;
                }
                es.anchor = a;
                es.caret = b;
            }
            self.st.caret_on = true;
        } else if self.st.active == Some(key) && self.inp.down {
            es.caret = pick(self, &chars, &es, self.inp.mx, self.inp.my);
        }

        let focused = focused || self.st.focus == Some(key);
        if focused && enabled {
            let sel = |es: &EditState| (es.caret.min(es.anchor), es.caret.max(es.anchor));
            for ch in self.inp.chars.clone() {
                if ch == '\r' || ch == '\n' {
                    if multi {
                        let (a, b) = sel(&es);
                        chars.splice(a..b, ['\n']);
                        es.caret = a + 1;
                        es.anchor = es.caret;
                        changed = true;
                    } else {
                        enter = true;
                    }
                    continue;
                }
                if ch == '\t' || (ch as u32) < 0x20 || ch == '\u{7f}' {
                    continue;
                }
                let (a, b) = sel(&es);
                chars.splice(a..b, [ch]);
                es.caret = a + 1;
                es.anchor = es.caret;
                changed = true;
            }
            for k in self.inp.keys.clone() {
                let (a, b) = sel(&es);
                let line_bounds = |chars: &[char], p: usize| {
                    let s = chars[..p].iter().rposition(|c| *c == '\n').map(|i| i + 1).unwrap_or(0);
                    let e = chars[p..].iter().position(|c| *c == '\n').map(|i| p + i).unwrap_or(chars.len());
                    (s, e)
                };
                let word_left = |chars: &[char], mut p: usize| {
                    while p > 0 && !chars[p - 1].is_alphanumeric() {
                        p -= 1;
                    }
                    while p > 0 && chars[p - 1].is_alphanumeric() {
                        p -= 1;
                    }
                    p
                };
                let word_right = |chars: &[char], mut p: usize| {
                    while p < chars.len() && !chars[p].is_alphanumeric() {
                        p += 1;
                    }
                    while p < chars.len() && chars[p].is_alphanumeric() {
                        p += 1;
                    }
                    p
                };
                let mut moved = None;
                match k.vk {
                    0x25 => moved = Some(if k.ctrl { word_left(&chars, es.caret) } else if a != b && !k.shift { a } else { es.caret.saturating_sub(1) }),
                    0x27 => moved = Some(if k.ctrl { word_right(&chars, es.caret) } else if a != b && !k.shift { b } else { (es.caret + 1).min(chars.len()) }),
                    0x24 => moved = Some(if multi && !k.ctrl { line_bounds(&chars, es.caret).0 } else { 0 }),
                    0x23 => moved = Some(if multi && !k.ctrl { line_bounds(&chars, es.caret).1 } else { chars.len() }),
                    0x26 | 0x28 if multi => {
                        let (s, _) = line_bounds(&chars, es.caret);
                        let col = es.caret - s;
                        if k.vk == 0x26 {
                            if s > 0 {
                                let (ps, pe) = line_bounds(&chars, s - 1);
                                moved = Some(ps + col.min(pe - ps));
                            } else {
                                moved = Some(0);
                            }
                        } else {
                            let (_, e) = line_bounds(&chars, es.caret);
                            if e < chars.len() {
                                let (ns, ne) = line_bounds(&chars, e + 1);
                                moved = Some(ns + col.min(ne - ns));
                            } else {
                                moved = Some(chars.len());
                            }
                        }
                    }
                    0x08 => {
                        if a != b {
                            chars.drain(a..b);
                            es.caret = a;
                        } else if es.caret > 0 {
                            let from = if k.ctrl { word_left(&chars, es.caret) } else { es.caret - 1 };
                            chars.drain(from..es.caret);
                            es.caret = from;
                        }
                        es.anchor = es.caret;
                        changed = true;
                    }
                    0x2E => {
                        if a != b {
                            chars.drain(a..b);
                            es.caret = a;
                        } else if es.caret < chars.len() {
                            let to = if k.ctrl { word_right(&chars, es.caret) } else { es.caret + 1 };
                            chars.drain(es.caret..to);
                        }
                        es.anchor = es.caret;
                        changed = true;
                    }
                    0x41 if k.ctrl => {
                        es.anchor = 0;
                        es.caret = chars.len();
                    }
                    0x43 | 0x58 if k.ctrl => {
                        if a != b {
                            set_clipboard(&chars[a..b].iter().collect::<String>());
                            if k.vk == 0x58 {
                                chars.drain(a..b);
                                es.caret = a;
                                es.anchor = a;
                                changed = true;
                            }
                        }
                    }
                    0x56 if k.ctrl => {
                        if let Some(clip) = get_clipboard() {
                            let clip = clip.replace("\r\n", "\n").replace('\r', "\n");
                            // в одну строку столбик ложится списком через запятую: пробелы бывают и внутри имён
                            let ins: Vec<char> = if multi { clip.chars().collect() } else { clip.trim_matches('\n').replace('\n', ", ").chars().collect() };
                            let n = ins.len();
                            chars.splice(a..b, ins);
                            es.caret = a + n;
                            es.anchor = es.caret;
                            changed = true;
                        }
                    }
                    0x1B => {
                        self.st.focus = None;
                    }
                    _ => {}
                }
                if let Some(p) = moved {
                    es.caret = p;
                    if !k.shift {
                        es.anchor = p;
                    }
                }
                self.st.caret_on = true;
            }
            if changed {
                *text = chars.iter().collect();
                self.st.again = true;
            }
        }

        // рисование
        let border = if focused { t.muted } else if hot { t.line2.with_alpha(1.6) } else { t.line2 };
        let bg = if enabled { t.sunk } else { t.sunk.with_alpha(0.5) };
        self.rrect(r, 8.0, bg, Some(border));
        let under = self.under;
        self.under = bg.over(under);
        self.push_clip(inner.inset(-self.px(2.0)));
        let sel_c = t.text.with_alpha(0.18);
        if multi {
            // строки, курсор и выделение
            let lines: Vec<String> = chars.iter().collect::<String>().split('\n').map(str::to_string).collect();
            let (cl, cc) = {
                let before: String = chars[..es.caret].iter().collect();
                let cl = before.matches('\n').count();
                let cc = before.rsplit('\n').next().map(|s| s.chars().count()).unwrap_or(0);
                (cl, cc)
            };
            // прокрутка к курсору
            let cy = cl as i32 * lh;
            if focused {
                if cy - es.scroll < 0 {
                    es.scroll = cy;
                } else if cy + lh - es.scroll > inner.h {
                    es.scroll = cy + lh - inner.h;
                }
            }
            let wheel = self.take_wheel(r);
            if wheel != 0 {
                es.scroll -= wheel / 120 * lh * 3;
            }
            let max_scroll = (lines.len() as i32 * lh - inner.h).max(0);
            es.scroll = es.scroll.clamp(0, max_scroll);
            let (sa, sb) = (es.caret.min(es.anchor), es.caret.max(es.anchor));
            let mut pos = 0usize;
            for (i, l) in lines.iter().enumerate() {
                let y = inner.y + i as i32 * lh - es.scroll;
                let n = l.chars().count();
                if y + lh >= inner.y && y <= inner.b() {
                    if sa != sb {
                        let a = sa.max(pos).min(pos + n);
                        let b = sb.max(pos).min(pos + n);
                        let offs = self.fonts.offsets(f, l);
                        let xo = |c: usize| if c == 0 { 0 } else { offs.get(c - 1).copied().unwrap_or(0) };
                        let extra = if sb > pos + n && sa <= pos + n { self.px(4.0) } else { 0 };
                        if b > a || extra > 0 {
                            self.rect(Rect::new(inner.x + xo(a - pos), y, xo(b - pos) - xo(a - pos) + extra, lh), sel_c);
                        }
                    }
                    self.text(inner.x, y, f, t.text, l);
                }
                pos += n + 1;
            }
            if chars.is_empty() && !placeholder.is_empty() {
                let ph: Vec<&str> = placeholder.split('\n').collect();
                for (i, l) in ph.iter().enumerate() {
                    self.text(inner.x, inner.y + i as i32 * lh, f, t.faint, l);
                }
            }
            if focused {
                let line = &lines[cl.min(lines.len() - 1)];
                let offs = self.fonts.offsets(f, line);
                let x = inner.x + if cc == 0 { 0 } else { offs.get(cc - 1).copied().unwrap_or(0) };
                let cr = Rect::new(x, inner.y + cy - es.scroll, self.px(1.0).max(1), lh);
                self.st.caret_rect = Some(cr);
                if self.st.caret_on {
                    self.rect(cr, t.text);
                }
            }
        } else {
            let s: String = chars.iter().collect();
            let offs = self.fonts.offsets(f, &s);
            let xo = |c: usize| if c == 0 { 0 } else { offs.get(c - 1).copied().unwrap_or(0) };
            let cx = xo(es.caret);
            if focused {
                if cx - es.scroll > inner.w {
                    es.scroll = cx - inner.w;
                } else if cx - es.scroll < 0 {
                    es.scroll = cx;
                }
            } else {
                es.scroll = 0;
            }
            let total = offs.last().copied().unwrap_or(0);
            es.scroll = es.scroll.clamp(0, (total - inner.w + self.px(2.0)).max(0));
            let (sa, sb) = (es.caret.min(es.anchor), es.caret.max(es.anchor));
            if focused && sa != sb {
                self.rect(Rect::new(inner.x + xo(sa) - es.scroll, inner.y, xo(sb) - xo(sa), lh), sel_c);
            }
            if s.is_empty() {
                self.text(inner.x, inner.y, f, t.faint, placeholder);
            } else {
                self.text(inner.x - es.scroll, inner.y, f, t.text.with_alpha(if enabled { 1.0 } else { 0.5 }), &s);
            }
            if focused {
                let cr = Rect::new(inner.x + cx - es.scroll, inner.y, self.px(1.0).max(1), lh);
                self.st.caret_rect = Some(cr);
                if self.st.caret_on {
                    self.rect(cr, t.text);
                }
            }
        }
        self.pop_clip();
        self.under = under;
        if focused {
            self.st.wake_ms = Some(530);
        }
        self.st.edits.insert(key, es);
        (changed, enter)
    }

    // ---------- прокрутка ----------

    /// Вертикальная прокрутка области: возвращает текущее смещение (уже ограниченное) и рисует ползунок.
    pub fn scrollbar(&mut self, key: Id, view: Rect, content_h: i32) -> i32 {
        let max = (content_h - view.h).max(0);
        let mut off = *self.st.scroll.get(&key).unwrap_or(&0);
        let wheel = self.take_wheel(view);
        if wheel != 0 {
            off -= wheel * self.px(48.0) / 120;
        }
        if max > 0 {
            let track = Rect::new(view.r() - self.px(8.0), view.y + self.px(2.0), self.px(6.0), view.h - self.px(4.0));
            let th_h = ((track.h as i64 * view.h as i64 / content_h.max(1) as i64) as i32).max(self.px(32.0));
            let ty = track.y + ((track.h - th_h) as i64 * off.clamp(0, max) as i64 / max as i64) as i32;
            let thumb = Rect::new(track.x, ty, track.w, th_h);
            let sid = id2(key, "thumb");
            if self.hover(thumb) && self.inp.pressed {
                self.st.drag = Some((sid, self.inp.my, off));
                self.st.active = Some(sid);
            }
            if let Some((d, y0, off0)) = self.st.drag {
                if d == sid && self.inp.down {
                    off = off0 + ((self.inp.my - y0) as i64 * max as i64 / (track.h - th_h).max(1) as i64) as i32;
                }
            }
            let c = if self.st.drag.is_some_and(|d| d.0 == sid) || self.hover(track) { self.th.muted } else { self.th.line2 };
            self.rrect(thumb, 3.0, c, None);
        }
        off = off.clamp(0, max);
        self.st.scroll.insert(key, off);
        off
    }

    pub fn set_scroll(&mut self, key: Id, v: i32) {
        self.st.scroll.insert(key, v);
    }

    // ---------- конец кадра ----------

    /// Нарисовать всплывающие слои (список, подсказку) и обработать их ввод.
    pub fn finish(mut self) -> Frame {
        // щелчок мимо полей — снять фокус
        if self.inp.pressed && !self.edit_claimed && !self.blocked {
            self.st.focus = None;
        }
        self.blocked = false;
        self.clip.clear();
        self.cmds.push(Cmd::Clip(None));
        if let Some(mut sel) = self.st.select.take() {
            let keep = self.draw_select(&mut sel);
            if keep {
                self.st.select = Some(sel);
            }
        }
        // подсказка
        match self.tip_hover.take() {
            Some((k, r, text)) => {
                let since = match self.st.tip {
                    Some((pk, t)) if pk == k => t,
                    _ => {
                        let n = Instant::now();
                        self.st.tip = Some((k, n));
                        n
                    }
                };
                let waited = since.elapsed().as_millis() as u32;
                if waited >= 450 && !self.inp.down {
                    self.draw_tip(r, &text);
                } else {
                    self.st.wake_ms = Some(self.st.wake_ms.unwrap_or(u32::MAX).min(460 - waited.min(450)));
                }
            }
            None => self.st.tip = None,
        }
        Frame { cmds: self.cmds }
    }

    fn draw_tip(&mut self, anchor: Rect, text: &str) {
        let f = self.font(13.0, false);
        let maxw = self.px(380.0);
        let lines = self.fonts.wrap(f, text, maxw);
        let w = lines.iter().map(|l| self.tw(f, l)).max().unwrap_or(0) + self.px(20.0);
        let h = lines.len() as i32 * self.lh(f) + self.px(14.0);
        let mut x = self.inp.mx + self.px(12.0);
        let mut y = anchor.b() + self.px(6.0);
        if x + w > self.width - self.px(8.0) {
            x = (self.width - w - self.px(8.0)).max(0);
        }
        if y + h > self.height - self.px(8.0) {
            y = anchor.y - h - self.px(6.0);
        }
        let t = self.th;
        let r = Rect::new(x, y, w, h);
        self.rrect(r, 8.0, t.raised, Some(t.line2));
        self.under = t.raised;
        for (i, l) in lines.iter().enumerate() {
            self.text(x + self.px(10.0), y + self.px(7.0) + i as i32 * self.lh(f), f, t.text, l);
        }
        self.under = t.bg;
    }

    /// true — список остаётся открытым.
    fn draw_select(&mut self, sel: &mut OpenSelect) -> bool {
        let t = self.th;
        let f = self.font(14.0, false);
        let fg = self.font(12.0, false);
        let row = self.px(32.0);
        let grow = self.px(26.0);
        let content: i32 = sel.items.iter().map(|i| if matches!(i, Item::Group(_)) { grow } else { row }).sum();
        let pad = self.px(4.0);
        let maxh = self.px(360.0).min(self.height - self.px(16.0));
        let h = (content + 2 * pad).min(maxh);
        let mut y = sel.anchor.b() + self.px(4.0);
        if y + h > self.height - self.px(8.0) {
            y = (sel.anchor.y - h - self.px(4.0)).max(self.px(8.0));
        }
        let w = sel.anchor.w.max(self.px(220.0));
        let r = Rect::new(sel.anchor.x, y, w, h);
        let inside = r.contains(self.inp.mx, self.inp.my);
        // колесо
        if inside && self.inp.wheel != 0 {
            sel.scroll -= self.inp.wheel * self.px(40.0) / 120;
        }
        sel.scroll = sel.scroll.clamp(0, (content + 2 * pad - h).max(0));
        self.rrect(Rect::new(r.x, r.y + self.px(2.0), r.w, r.h), 10.0, Color::rgba(0, 0, 0, 0.25), None);
        self.rrect(r, 10.0, t.raised, Some(t.line2));
        self.under = t.raised;
        self.push_clip(r.inset(self.px(1.0)));
        let mut cy = r.y + pad - sel.scroll;
        let mut chosen = None;
        for it in &sel.items {
            match it {
                Item::Group(g) => {
                    self.text(r.x + self.px(12.0), cy + (grow - self.lh(fg)) / 2, fg, t.faint, g);
                    cy += grow;
                }
                Item::Value(v, l) => {
                    let rr = Rect::new(r.x + pad, cy, r.w - 2 * pad, row);
                    let hot = rr.contains(self.inp.mx, self.inp.my) && inside;
                    if hot || *v == sel.value {
                        self.rrect(rr, 6.0, if hot { t.line2 } else { t.line }, None);
                    }
                    if hot {
                        self.st.cursor = Cursor::Hand;
                        if self.inp.released {
                            chosen = Some(v.clone());
                        }
                    }
                    self.text_fit(rr.x + self.px(8.0), cy + (row - self.lh(f)) / 2, rr.w - self.px(16.0), f, t.text, l);
                    cy += row;
                }
            }
        }
        self.pop_clip();
        self.under = t.bg;
        if let Some(v) = chosen {
            self.st.select_result = Some((sel.id, v));
            self.st.again = true;
            return false;
        }
        let esc = self.inp.keys.iter().any(|k| k.vk == 0x1B);
        // щелчок мимо — закрыть (на самом поле — тоже: это повторный щелчок)
        if esc || (self.inp.pressed && !inside) {
            self.st.again = true;
            return false;
        }
        true
    }
}

// ---------- буфер обмена ----------

pub fn set_clipboard(s: &str) {
    use windows_sys::Win32::System::DataExchange::*;
    use windows_sys::Win32::System::Memory::*;
    let w: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return;
        }
        EmptyClipboard();
        let h = GlobalAlloc(GMEM_MOVEABLE, w.len() * 2);
        if !h.is_null() {
            let p = GlobalLock(h) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
                GlobalUnlock(h);
                SetClipboardData(13, h as _); // CF_UNICODETEXT
            }
        }
        CloseClipboard();
    }
}

pub fn get_clipboard() -> Option<String> {
    use windows_sys::Win32::System::DataExchange::*;
    use windows_sys::Win32::System::Memory::*;
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return None;
        }
        let h = GetClipboardData(13);
        let mut out = None;
        if !h.is_null() {
            let p = GlobalLock(h as _) as *const u16;
            if !p.is_null() {
                let mut n = 0;
                while *p.add(n) != 0 {
                    n += 1;
                }
                out = Some(String::from_utf16_lossy(std::slice::from_raw_parts(p, n)));
                GlobalUnlock(h as _);
            }
        }
        CloseClipboard();
        out
    }
}

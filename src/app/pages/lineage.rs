//! Картина эволюции: лестница, по которой поколения поднимаются к цели, и родословная выбранного варианта.

use std::iter::once;
use std::time::Instant;

use crate::core::evolve::{Score, POP};
use crate::core::lineage::{Birth, Mark, Part, Row, Tree};
use crate::core::scan::{lat_short, lat_text};
use crate::ui::gfx::{Color, Icon, Rect};
use crate::ui::ui::{id, id2, Btn, Id, Ui};

use super::{hint, plural, title};

#[derive(Default)]
pub struct State {
    /// чьи предки показаны; None — лучшего
    picked: Option<usize>,
    /// показаны все предки, а не только последние
    whole: bool,
    /// показ с первого поколения начался в этот момент
    played: Option<Instant>,
    /// вариант, на строку которого навели в родословной
    pointed: Option<usize>,
    /// новичок, который ждёт результата
    waiting: Option<usize>,
    /// проверенный новичок взлетает на свою ступень с этого момента
    flight: Option<(usize, Instant)>,
    /// ширина и самая большая высота «Сейчас проверяется»: место под ним держим, чтобы картина не прыгала
    room: (i32, i32),
}

/// Поперечник точки и шаг между точками.
const DOT: f32 = 6.0;
const PITCH: f32 = 8.0;
/// Сколько последних предков видно сразу.
const LAST: usize = 10;
/// Сколько секунд проверенный новичок взлетает на свою ступень.
const FLIGHT: f32 = 0.7;
/// Насколько виден столбик отсеявшихся.
const BAR: f32 = 0.28;
/// Подпись строки, где новичок ждёт результата.
const WAITS: &str = "проверяется";

/// Что на картине выделено.
struct View<'a> {
    tree: &'a Tree,
    /// чья родословная показана: лучший или выбранный щелчком
    hero: usize,
    best: usize,
    /// его предки и он сам
    line: &'a [Row],
    /// до какого поколения дошёл показ, с долей; None — видно всё
    shown: Option<f32>,
}

pub fn draw(st: &mut State, ui: &mut Ui, x: i32, y: i32, w: i32, tree: &Tree, running: bool) -> i32 {
    let tested = |i: usize| tree.nodes.get(i).is_some_and(|n| n.score.is_some());
    let next = tree.testing.filter(|_| running);
    let newcomer = next.filter(|&i| !tested(i));
    if let Some(i) = st.waiting.filter(|&i| Some(i) != newcomer && tested(i)) {
        st.flight = Some((i, Instant::now()));
    }
    st.waiting = newcomer;
    let shown = playing(st, ui, tree.generation).filter(|_| !running);

    // пока никто ничего не открыл, лестницы нет
    let best = tree.best().filter(|_| tree.goal > 0);
    st.picked = st.picked.filter(|&i| tested(i) && Some(i) != best);
    let line = st.picked.or(best).map(|i| tree.line(i, usize::MAX)).unwrap_or_default();
    let view = best.map(|best| View { tree, hero: st.picked.unwrap_or(best), best, line: &line, shown });

    let head = if running { "Как идёт эволюция" } else { "Как шла эволюция" };
    let sub = shown.map(|g| format!("поколение {}", g as u32)).unwrap_or_default();
    let mut top = title(ui, x, y, head, &sub);
    if !running && view.is_some() && tree.generation > 0 {
        let (label, icon) = if shown.is_some() { ("Остановить", Icon::Pause) } else { ("Проиграть", Icon::Play) };
        let bx = x + w - ui.icon_btn_w(label, true);
        if ui.icon_button(id("kin-play"), bx, y - ui.px(3.0), icon, label, Btn::Normal, true, true).1 {
            st.played = if shown.is_some() { None } else { Some(Instant::now()) };
        }
    }
    if let Some(view) = &view {
        let about = format!(
            "Точка — вариант стратегии: чем выше, тем больше целей он открыл. {POP} лучших становятся родителями следующего поколения, остальные отсеиваются; при равном счёте лучше тот, с кем соединение быстрее. Нажмите на точку, чтобы увидеть её предков"
        );
        top = hint(ui, x, top, w, &about);
        top = ladder(st, ui, x, top, w, view);
    } else {
        top = hint(ui, x, top, w, "Ни один вариант ещё ничего не открыл");
    }

    let hidden = if line.len() > LAST + 2 && !st.whole { line.len() - LAST } else { 0 };
    // у обеих таблиц столбцы на одних местах; у скрещивания дорожек две
    let lanes = lanes(&line[hidden..]).max(if next.is_some() { 2 } else { 1 });
    let mut pointed = None;
    if let Some(i) = next {
        let (head, sub) = if tested(i) { ("Перепроверяется", "лучших проверяю по нескольку раз: сеть шумит") } else { ("Сейчас проверяется", "") };
        top = title(ui, x, top + ui.px(20.0), head, sub);
        let (bottom, above) = Table { tree, rows: &tree.line(i, 1), lanes, until: None, plain: true }.draw(ui, x, top, w);
        pointed = above;
        let tall = if st.room.0 == w { st.room.1 } else { 0 };
        st.room = (w, tall.max(bottom - top));
        top += st.room.1;
    }
    let Some(view) = view else { return top };

    top = heading(st, ui, x, top + ui.px(20.0), w, &view, hidden);
    top = hint(
        ui,
        x,
        top,
        w,
        "Фейки — поддельные пакеты для DPI, разрез — где делится настоящий. Скрещивание берёт фейки у одного родителя, а разрез у другого; мутация меняет что-то одно. Яркое появилось на этом шаге, зачёркнутое ушло, кружок — досталось от второго родителя",
    );
    let (bottom, below) = Table { tree, rows: &line[hidden..], lanes, until: shown.map(|g| g as u32), plain: false }.draw(ui, x, top, w);
    top = bottom;
    // точка на лестнице уже нарисована: загорится со следующего кадра
    let pointed = pointed.or(below);
    ui.st.again |= st.pointed != pointed;
    st.pointed = pointed;
    if tree.guessed {
        top = hint(ui, x, top + ui.px(4.0), w, "Прежние версии родителей не записывали. Здесь они найдены по совпадению фейков и разрезов, местами возможны неточности");
    }
    top
}

/// Заголовок родословной: чья она, сколько предков, кнопки «К лучшему» и «Показать ещё».
fn heading(st: &mut State, ui: &mut Ui, x: i32, y: i32, w: i32, v: &View, hidden: usize) -> i32 {
    let whose = if v.hero == v.best { "Родословная лучшего варианта".into() } else { format!("Родословная варианта {}", number(v.hero)) };
    let older = v.line.len() - 1;
    let sub = if older > 0 { format!("{older} {}", plural(older, "предок", "предка", "предков")) } else { String::new() };
    let mut right = x + w;
    if v.hero != v.best {
        right -= ui.btn_w("К лучшему", true);
        if ui.button(id("kin-best"), right, y - ui.px(3.0), "К лучшему", Btn::Normal, true, true).1 {
            st.picked = None;
        }
        right -= ui.px(16.0);
    }
    if v.line.len() > LAST + 2 {
        let label = if st.whole { "Только последние".to_string() } else { format!("Показать ещё {hidden}") };
        let f = ui.font(13.0, true);
        if ui.button(id("kin-whole"), right - ui.tw(f, &label), y, &label, Btn::Link, true, false).1 {
            st.whole = !st.whole;
        }
    }
    title(ui, x, y, &whose, &sub)
}

/// Номер варианта — его очередь в поиске.
fn number(i: usize) -> String {
    format!("№\u{202F}{}", i + 1)
}

fn node_id(name: &str, i: usize) -> Id {
    id2(id(name), &i.to_string())
}

/// Вариант в двух словах — подсказка к точке.
fn about(tree: &Tree, i: usize) -> String {
    let n = &tree.nodes[i];
    let mut out = vec![if n.born > 0 { format!("{}, поколение {}", number(i), n.born) } else { number(i) }];
    match n.score {
        None => out.push("Проверяется".into()),
        Some(_) if n.refused => out.push("winws2 с такими аргументами не запустился".into()),
        Some(s) => {
            let broke = if s.broke > 0 { format!("ломает {}", s.broke) } else { "ничего не ломает".into() };
            let speed = n.ms.map(|ms| format!(", {}", lat_text(ms))).unwrap_or_default();
            out.push(format!("Открывает {} из {}, {broke}{speed}", s.fixed, tree.goal));
        }
    }
    out.push(match n.birth {
        Birth::Mutation(p) => format!("Мутация: родитель {}", number(p)),
        Birth::Crossing(fakes, cut) => format!("Скрещивание: фейки от {}, разрез от {}", number(fakes), number(cut)),
        Birth::Ready(_) | Birth::Friend(_) => birth(tree, i).join(": "),
        Birth::Random | Birth::Orphan => birth(tree, i)[0].clone(),
    });
    match n.out {
        _ if n.score.is_none() => {}
        None => out.push(format!("Сейчас среди {POP} лучших")),
        Some(g) if g == n.born => out.push("Отсеялся сразу".into()),
        Some(g) => out.push(format!("Вытеснен в поколении {g}")),
    }
    out.join("\n")
}

/// Как вариант появился: заголовок строки и подпись под ним.
fn birth(tree: &Tree, i: usize) -> [String; 2] {
    let n = &tree.nodes[i];
    let what = match &n.birth {
        Birth::Ready(name) => return ["Готовая".into(), name.clone()],
        Birth::Friend(note) => return ["Код друга".into(), note.clone()],
        Birth::Random => "Случайная",
        Birth::Mutation(_) => "Мутация",
        Birth::Crossing(..) => "Скрещивание",
        // поиск начат заново с лучших вариантов прошлого
        Birth::Orphan if n.born == 0 => "Из прошлого поиска",
        Birth::Orphan => "Родители неизвестны",
    };
    [what.into(), if n.born > 0 { format!("поколение {}", n.born) } else { String::new() }]
}

// ---------- показ с первого поколения ----------

/// До какого поколения дошёл показ, с долей; None — показа нет, видно всё. Весь поиск проходит примерно за десять секунд.
fn playing(st: &mut State, ui: &mut Ui, generations: u32) -> Option<f32> {
    let sec = st.played?.elapsed().as_secs_f32();
    let one = (10.0 / generations.max(1) as f32).clamp(0.05, 0.6);
    let at = if sec < 1.0 { sec } else { 1.0 + (sec - 1.0) / one };
    if at >= generations as f32 + 1.0 {
        st.played = None;
        return None;
    }
    ui.st.wake_ms = Some(30);
    Some(at)
}

// ---------- лестница ----------

/// Ступени сверху вниз: сколько целей открыто, от и до. Возле цели важна каждая, внизу они идут группами.
fn steps(goal: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut left = 0; // сколько целей осталось закрыто
    for last in [0, 1, 2, 3, 5, 10, 20, usize::MAX] {
        if left > goal {
            break;
        }
        out.push((goal - last.min(goal), goal - left));
        left = last.saturating_add(1);
    }
    out
}

fn step_label(goal: usize, (lo, hi): (usize, usize)) -> String {
    if hi == goal {
        format!("{hi} — все")
    } else if lo == hi {
        hi.to_string()
    } else {
        format!("{lo}–{hi}")
    }
}

/// Края столбцов: готовые, поколения и правый край последнего. Точкам тесно — столбцы поколений из busy остаются
/// широкими, остальные сжаты, и вторым возвращается ширина сжатого.
fn columns(x: i32, w: i32, busy: &[bool], px: impl Fn(f32) -> i32) -> (Vec<i32>, Option<f32>) {
    let ready = (w / 8).clamp(px(72.0), px(120.0));
    let (room, roomy, gens) = ((w - ready) as f32, px(22.0) as f32, busy.len() as f32);
    let even = room / gens.max(1.0);
    let crowded = even < roomy;
    let (wide, narrow) = if crowded {
        let n = busy.iter().filter(|b| **b).count() as f32;
        let wide = (room * 0.6 / n.max(1.0)).clamp(even, roomy);
        (wide, (room - n * wide) / (gens - n).max(1.0))
    } else {
        let even = even.min(px(64.0) as f32);
        (even, even)
    };
    let mut edge = (x + ready) as f32;
    let mut out = vec![x, x + ready];
    for busy in busy {
        edge += if *busy { wide } else { narrow };
        out.push(edge.round() as i32);
    }
    (out, crowded.then_some(narrow))
}

/// Где на лестнице стоит каждый вариант.
struct Ladder {
    area: Rect,
    /// подпись, верх и высота каждой ступени
    steps: Vec<(String, i32, i32)>,
    /// левый край каждого поколения и правый край последнего
    columns: Vec<i32>,
    /// середина точки; None — вариант сосчитан в столбике или ждёт очереди
    spots: Vec<Option<(i32, i32)>>,
    /// когда отдельным точкам тесно: столбик и сколько вариантов он заменил
    bars: Vec<(Rect, usize)>,
    /// отсюда проверенный новичок взлетает на свою ступень
    wait: i32,
}

impl Ladder {
    /// own — кого показать точкой в любой тесноте.
    fn new(tree: &Tree, own: impl Fn(usize) -> bool, x: i32, y: i32, w: i32, px: impl Fn(f32) -> i32) -> Ladder {
        let gens = tree.nodes.iter().map(|n| n.born).max().unwrap_or(0) as usize;
        let mut busy = vec![false; gens];
        for (_, n) in tree.nodes.iter().enumerate().filter(|(i, n)| n.born > 0 && own(*i)) {
            busy[n.born as usize - 1] = true;
        }
        let (columns, narrow) = columns(x, w, &busy, &px);
        let (dot, pitch) = (px(DOT), px(PITCH));
        // столбики одной толщины, иначе широкий казался бы важнее
        let thin = narrow.map_or(0, |n| (n as i32 - 1).max(1));
        let per: Vec<usize> = columns.windows(2).map(|c| ((c[1] - c[0] - px(4.0)) / pitch).max(1) as usize).collect();

        // кто на какой ступени в каком поколении, лучшие первыми
        let levels = steps(tree.goal);
        let level = |fixed: usize| levels.iter().position(|(lo, _)| fixed >= *lo).unwrap_or(levels.len() - 1);
        let mut order: Vec<usize> = (0..tree.nodes.len()).collect();
        order.sort_by_key(|&i| tree.nodes[i].place);
        let mut cells = vec![vec![Vec::new(); gens + 1]; levels.len()];
        for i in order {
            if let Some(s) = tree.nodes[i].score {
                cells[level(s.fixed)][tree.nodes[i].born as usize].push(i);
            }
        }

        let area = Rect::new(x, y, w, 0);
        let mut out = Ladder { area, steps: Vec::new(), columns, spots: vec![None; tree.nodes.len()], bars: Vec::new(), wait: y };
        for (row, &level) in cells.iter().zip(&levels) {
            let dotted = if narrow.is_some() { 1 } else { gens + 1 };
            let rows = row[..dotted].iter().zip(&per).map(|(c, per)| c.len().div_ceil(*per)).max().unwrap_or(0) as i32;
            let h = (rows * pitch + px(10.0)).max(px(if narrow.is_some() { 28.0 } else { 26.0 }));
            let floor = out.area.b() + h - px(5.0);
            for (g, cell) in row.iter().enumerate() {
                let (middle, tight) = (out.middle(g), g >= dotted);
                let (dots, rest): (Vec<usize>, Vec<usize>) = cell.iter().partition(|&&i| !tight || own(i));
                if !rest.is_empty() {
                    let tall = (px(20.0) * rest.len() as i32 / POP as i32).clamp(px(2.0), px(20.0));
                    out.bars.push((Rect::new(middle - thin / 2, floor - tall, thin, tall), rest.len()));
                }
                // точки стоят посередине столбца, над номером поколения; в тесноте выше третьего ряда не лезут
                for (up, row) in dots.chunks(per[g]).enumerate() {
                    let up = if tight { up.min(2) } else { up } as i32;
                    let first = middle - (row.len() as i32 * pitch - (pitch - dot)) / 2 + dot / 2;
                    for (k, &i) in row.iter().enumerate() {
                        out.spots[i] = Some((first + k as i32 * pitch, floor - up * pitch - dot / 2));
                    }
                }
            }
            out.step(step_label(tree.goal, level), h);
        }
        // новичок ждёт результата под лестницей; строка остаётся и на время перепроверки, чтобы картина не прыгала
        out.wait = out.area.b();
        if let Some(i) = tree.testing {
            out.wait += px(13.0);
            if tree.nodes[i].score.is_none() {
                out.spots[i] = Some((out.middle(tree.nodes[i].born as usize), out.wait));
            }
            out.step(WAITS.into(), px(26.0));
        }
        out
    }

    fn step(&mut self, label: String, h: i32) {
        self.steps.push((label, self.area.b(), h));
        self.area.h += h;
    }

    /// Середина столбца поколения.
    fn middle(&self, born: usize) -> i32 {
        (self.columns[born] + self.columns[born + 1]) / 2
    }

    /// Ступени с подписями слева и номера поколений снизу. Возвращает низ.
    fn axes(&self, ui: &mut Ui) -> i32 {
        let (th, fs) = (ui.th, ui.font(12.0, false));
        for (label, top, h) in &self.steps {
            ui.text_right(self.area.x - ui.px(12.0), top + (h - ui.lh(fs)) / 2, fs, th.faint, label);
            ui.hline(self.area.x, top + h - 1, self.area.w, th.line);
        }
        let (y, gens) = (self.area.b() + ui.px(4.0), self.columns.len() - 2);
        let wide = self.columns[gens + 1] - self.columns[1];
        let every = [1, 2, 5, 10, 20, 50, 100].into_iter().find(|e| wide * e >= ui.px(28.0) * gens as i32).unwrap_or(200);
        let mut free = self.area.x;
        for g in (0..=gens).step_by(every as usize) {
            let label = if g == 0 { "готовые".to_string() } else { g.to_string() };
            let left = self.middle(g) - ui.tw(fs, &label) / 2;
            if left >= free {
                free = left + ui.text(left, y, fs, th.faint, &label) + ui.px(8.0);
            }
        }
        y + ui.lh(fs)
    }

    /// Линии от варианта к его родителям.
    fn links(&self, ui: &mut Ui, tree: &Tree, i: usize, width: f32, c: Color) {
        let (main, second) = tree.parents(i);
        for p in main.into_iter().chain(second) {
            if let (Some(from), Some(to)) = (self.spots[p], self.spots[i]) {
                ui.flow(from, to, width, c, false);
            }
        }
    }

    /// Вариант крупно; halo — с кольцом вокруг.
    fn mark(&self, ui: &mut Ui, i: usize, c: Color, halo: bool) {
        if let Some((cx, cy)) = self.spots[i] {
            let r = ui.px(DOT) / 2;
            if halo {
                ui.circle(cx, cy, r + ui.px(5.0), ui.th.text.with_alpha(0.25));
            }
            ui.circle(cx, cy, r + ui.px(1.0), c);
        }
    }

    /// Вариант, чья точка ближе всех к мышке.
    fn under_mouse(&self, ui: &Ui) -> Option<usize> {
        let far = |(cx, cy): (i32, i32)| (cx - ui.inp.mx).pow(2) + (cy - ui.inp.my).pow(2);
        let near = self.spots.iter().enumerate().filter_map(|(i, s)| Some((far((*s)?), i))).min();
        near.filter(|(d, _)| ui.hover(self.area) && *d <= ui.px(9.0).pow(2)).map(|(_, i)| i)
    }
}

fn ladder(st: &mut State, ui: &mut Ui, x: i32, y: i32, w: i32, v: &View) -> i32 {
    let (th, tree) = (ui.th, v.tree);
    let fs = ui.font(12.0, false);
    let labels = steps(tree.goal).into_iter().map(|s| step_label(tree.goal, s)).chain(tree.testing.map(|_| WAITS.into()));
    let left = labels.map(|l| ui.tw(fs, &l)).max().unwrap_or(0) + ui.px(12.0);
    let mut own = vec![false; tree.nodes.len()];
    v.line.iter().for_each(|r| own[r.node] = true);
    let living = tree.living();
    // последние два поколения идущего поиска — тоже точками: видно, куда взлетел новичок
    let young = tree.nodes.last().map(|n| n.born.saturating_sub(1)).filter(|_| tree.testing.is_some());
    let dotted = |i: usize| own[i] || living[i] || young.is_some_and(|g| tree.nodes[i].born >= g);
    let mut l = Ladder::new(tree, dotted, x + left, y, w - left, |v| ui.px(v));
    take_off(st, ui, &mut l, tree);
    let axis = l.axes(ui);

    // показ открывает картину слева направо
    if let Some(at) = v.shown {
        let (g, gens) = (at as usize, l.columns.len() - 2);
        let (a, b) = (l.columns[g.min(gens)], l.columns[(g + 1).min(gens + 1)]);
        let right = a + ((b - a) as f32 * at.fract()) as i32;
        ui.push_clip(Rect::new(l.area.x, y - ui.px(8.0), right - l.area.x, l.area.h + ui.px(16.0)));
    }
    let now = v.shown.map_or(tree.generation, |g| g as u32);
    let r = ui.px(DOT) / 2;
    for (bar, _) in &l.bars {
        ui.rect(*bar, th.text.with_alpha(BAR));
    }
    for (i, lives) in living.iter().enumerate() {
        l.links(ui, tree, i, 1.0, th.text.with_alpha(if *lives { 0.16 } else { 0.05 }));
    }
    for (i, spot) in l.spots.iter().enumerate().filter(|(i, _)| !own[*i]) {
        if let Some((cx, cy)) = *spot {
            ui.circle(cx, cy, r, th.text.with_alpha(if tree.alive(i, now) { 0.6 } else { 0.2 }));
        }
    }
    for row in v.line {
        l.links(ui, tree, row.node, 2.0, th.text.with_alpha(0.85));
    }
    for row in v.line {
        if let Some((cx, cy)) = l.spots[row.node] {
            ui.circle(cx, cy, r + ui.px(3.0), th.panel);
        }
        l.mark(ui, row.node, th.text, row.node == v.hero);
    }
    let own_color = |i: usize| if i == v.best { th.green } else { th.text };
    l.mark(ui, v.best, th.green, false);
    if let Some(i) = tree.testing {
        l.links(ui, tree, i, 1.0, th.text.with_alpha(0.6));
        // вокруг проверяемого мигает кольцо
        l.mark(ui, i, own_color(i), crate::core::now() as i64 % 2 == 0);
        ui.st.wake_ms = Some(ui.st.wake_ms.unwrap_or(u32::MAX).min(1000));
    }
    let hot = l.under_mouse(ui);
    if let Some(i) = hot.or(st.pointed).filter(|&i| i < tree.nodes.len()) {
        l.links(ui, tree, i, 1.0, th.text);
        l.mark(ui, i, own_color(i), true);
    }
    if v.shown.is_some() {
        ui.pop_clip();
    } else {
        tips(st, ui, &l, tree, hot);
    }
    legend(ui, Rect::new(l.area.x + ui.px(4.0), axis + ui.px(10.0), l.area.w, 0), v, !l.bars.is_empty())
}

/// Проверенный новичок взлетает из строки «проверяется» на свою ступень.
fn take_off(st: &mut State, ui: &mut Ui, l: &mut Ladder, tree: &Tree) {
    let Some((i, since)) = st.flight else { return };
    let k = since.elapsed().as_secs_f32() / FLIGHT;
    if k >= 1.0 {
        st.flight = None;
    } else if let Some((cx, cy)) = l.spots.get(i).copied().flatten() {
        let k = k * k * (3.0 - 2.0 * k);
        let between = |a: i32, b: i32| a + ((b - a) as f32 * k) as i32;
        l.spots[i] = Some((between(l.middle(tree.nodes[i].born as usize), cx), between(l.wait, cy)));
        ui.st.wake_ms = Some(15);
    }
}

/// Подсказка под мышкой: о точке, а в тесноте — о поколении. Щелчок по точке показывает её родословную.
fn tips(st: &mut State, ui: &mut Ui, l: &Ladder, tree: &Tree, hot: Option<usize>) {
    if let Some((i, (cx, cy))) = hot.and_then(|i| Some((i, l.spots[i]?))) {
        let d = ui.px(9.0);
        let (key, spot) = (node_id("kin-dot", i), Rect::new(cx - d, cy - d, 2 * d, 2 * d));
        if ui.click(key, spot) {
            st.picked = Some(i);
        }
        ui.tooltip(key, spot, &about(tree, i));
        return;
    }
    let column = |g: usize| Rect::new(l.columns[g], l.area.y, l.columns[g + 1] - l.columns[g], l.area.h);
    if let Some(g) = (1..l.columns.len() - 1).find(|&g| !l.bars.is_empty() && ui.hover(column(g))) {
        let born = tree.nodes.iter().filter(|n| n.born as usize == g);
        let (n, best) = (born.clone().count(), born.filter_map(|n| n.score).map(|s| s.fixed).max().unwrap_or(0));
        let text = format!("Поколение {g}: {n} {}\nЛучший открыл {best} из {}", plural(n, "вариант", "варианта", "вариантов"), tree.goal);
        ui.tooltip(node_id("kin-gen", g), column(g), &text);
    }
}

/// Что значат точки и столбики. Возвращает низ.
fn legend(ui: &mut Ui, at: Rect, v: &View, bars: bool) -> i32 {
    let (th, fs, r) = (ui.th, ui.font(12.0, false), ui.px(DOT) / 2);
    let whose = if v.hero == v.best { "его предки".into() } else { format!("{} и его предки", number(v.hero)) };
    let keys = [
        (true, Some(th.green), "лучший".into()),
        (v.hero != v.best || v.line.len() > 1, Some(th.text), whose),
        (true, Some(th.text.with_alpha(0.6)), format!("сейчас среди {POP} лучших")),
        (v.tree.nodes.iter().any(|n| n.out.is_some()), Some(th.text.with_alpha(0.2)), "отсеялись".into()),
        (bars, None, "сколько отсеялось в поколении".into()),
    ];
    let (mut x, mut y) = (at.x, at.y);
    for (_, dot, label) in keys.into_iter().filter(|(here, ..)| *here) {
        let (icon, wide) = (2 * r + ui.px(8.0), ui.tw(fs, &label));
        if x + icon + wide > at.r() {
            (x, y) = (at.x, y + ui.lh(fs) + ui.px(4.0));
        }
        let mid = y + ui.lh(fs) / 2;
        match dot {
            Some(c) => ui.circle(x + r, mid, r, c),
            None => ui.rect(Rect::new(x + r - ui.px(1.0), mid - ui.px(5.0), ui.px(3.0), ui.px(10.0)), th.text.with_alpha(BAR)),
        }
        ui.text(x + icon, y, fs, th.muted, &label);
        x += icon + wide + ui.px(20.0);
    }
    y + ui.lh(fs)
}

// ---------- родословная ----------

/// Самая низкая строка.
const ROW: f32 = 46.0;

/// Сколько дорожек занимают линии родства.
fn lanes(rows: &[Row]) -> i32 {
    rows.iter().flat_map(|r| once(r.lane).chain(r.links.iter().map(|l| l.lane))).max().map_or(1, |l| l as i32 + 1)
}

/// Родословная строками: слева линии родства, дальше из чего собран вариант и сколько открыл.
struct Table<'a> {
    tree: &'a Tree,
    rows: &'a [Row],
    lanes: i32,
    /// варианты моложе этого поколения ещё не показаны
    until: Option<u32>,
    /// у предков сами гены и счёт, без пометок, что поменялось
    plain: bool,
}

/// Где у родословной дорожки и строки.
struct Grid {
    /// середина первой дорожки
    x: i32,
    lane_w: i32,
    /// верх каждой строки и низ последней
    tops: Vec<i32>,
}

impl Grid {
    fn lane(&self, lane: usize) -> i32 {
        self.x + lane as i32 * self.lane_w
    }

    fn middle(&self, row: usize) -> i32 {
        (self.tops[row] + self.tops[row + 1]) / 2
    }
}

impl Table<'_> {
    /// Возвращает низ и вариант, на строку которого навели.
    fn draw(&self, ui: &mut Ui, x: i32, y: i32, w: i32) -> (i32, Option<usize>) {
        let (th, fs, gap) = (ui.th, ui.font(12.0, false), ui.px(16.0));
        let mut grid = Grid { x: x + ui.px(8.0), lane_w: gap.min(ui.px(112.0) / self.lanes), tops: Vec::new() };
        let name_x = grid.lane(0) + self.lanes * grid.lane_w + ui.px(4.0);
        // в узком окне имена уступают место генам
        let (name_w, score_w) = (ui.px(if w < ui.px(720.0) { 110.0 } else { 150.0 }), ui.px(108.0));
        let part_w = (x + w - score_w - name_x - name_w) / 3;
        let part_x = |k: usize| name_x + name_w + k as i32 * part_w;
        for (k, head) in ["Фейк 1", "Фейк 2", "Разрез"].into_iter().enumerate() {
            ui.text(part_x(k), y, fs, th.faint, head);
        }
        ui.text_right(x + w, y, fs, th.faint, "Открывает");

        let cells: Vec<[Cell; 3]> = (0..self.rows.len()).map(|k| self.cells(ui, k, part_w - gap)).collect();
        let mut top = y + ui.lh(fs) + ui.px(8.0);
        for row in &cells {
            grid.tops.push(top);
            let words = row.iter().map(|c| c.height(ui)).max().unwrap_or(0);
            top += (words + gap).max(ui.px(ROW));
        }
        grid.tops.push(top);

        let line = |k: usize| Rect::new(x, grid.tops[k], w, grid.tops[k + 1] - grid.tops[k]);
        let pointed = (0..self.rows.len()).find(|&k| self.visible(k) && ui.hover(line(k)));
        if let Some(k) = pointed {
            let r = line(k);
            ui.rrect(Rect::new(r.x - ui.px(8.0), r.y, r.w + gap, r.h), 8.0, th.text.with_alpha(0.04), None);
        }

        self.kinship(ui, &grid);
        for (k, row) in cells.iter().enumerate().filter(|(k, _)| self.visible(*k)) {
            let (i, mid, r) = (self.rows[k].node, grid.middle(k), line(k));
            ui.hline(name_x, r.y, x + w - name_x, th.line);
            knot(ui, (grid.lane(self.rows[k].lane), mid), if Some(i) == self.tree.best() { th.green } else { th.text }, self.rows[k].lane == 0);
            let [what, more] = birth(self.tree, i);
            let (fb, wide) = (ui.font(13.0, true), name_w - ui.px(12.0));
            let y = mid - (ui.lh(fb) + if more.is_empty() { 0 } else { ui.lh(fs) }) / 2;
            ui.text_fit(name_x, y, wide, fb, th.text, &what);
            ui.text_fit(name_x, y + ui.lh(fb), wide, fs, th.faint, &more);
            for (key, x, w) in [("kin-name", name_x, name_w), ("kin-score", x + w - score_w, score_w)] {
                ui.tooltip(node_id(key, i), Rect::new(x, r.y, w, r.h), &about(self.tree, i));
            }
            for (n, cell) in row.iter().enumerate() {
                cell.draw(ui, part_x(n), mid - cell.height(ui) / 2);
                if !cell.raw.is_empty() {
                    ui.tooltip(id2(node_id("kin-part", i), &n.to_string()), Rect::new(part_x(n), r.y, part_w - gap, r.h), &cell.raw);
                }
            }
            self.score(ui, k, x + w, mid);
        }
        (top, pointed.map(|k| self.rows[k].node))
    }

    fn at(&self, node: usize) -> Option<usize> {
        self.rows.iter().position(|r| r.node == node)
    }

    fn visible(&self, row: usize) -> bool {
        self.until.is_none_or(|g| self.tree.nodes[self.rows[row].node].born <= g)
    }

    /// Предок в таблице без пометок: ни что поменялось, ни сколько прибавил, здесь не говорим.
    fn bare(&self, row: usize) -> bool {
        self.plain && row + 1 < self.rows.len()
    }

    fn cells(&self, ui: &Ui, row: usize, w: i32) -> [Cell; 3] {
        let i = self.rows[row].node;
        let [first, other, cut] = if self.bare(row) { self.tree.genes(i) } else { self.tree.parts(i) };
        [Cell::new(ui, first, Some("без фейков"), w), Cell::new(ui, other, None, w), Cell::new(ui, cut, Some("без разреза"), w)]
    }

    /// Линии родства: сперва боковые, главная поверх.
    fn kinship(&self, ui: &mut Ui, grid: &Grid) {
        let th = ui.th;
        let (t, turn) = (ui.px(2.0), ui.px(28.0));
        let links = self.rows.iter().enumerate().flat_map(|(k, r)| r.links.iter().map(move |l| (k, r, l)));
        let mut links: Vec<_> = links.filter(|(k, ..)| self.visible(*k)).collect();
        links.sort_by_key(|(_, _, l)| std::cmp::Reverse(l.lane));
        for (k, r, l) in links {
            let c = if l.lane == 0 { th.text } else { th.text.with_alpha(0.4) };
            let (via, to) = (grid.lane(l.lane), (grid.lane(r.lane), grid.middle(k)));
            // родитель выше показанных строк: линия идёт от верха таблицы
            let from = self.at(l.parent).map_or((via, grid.tops[0]), |p| (grid.lane(self.rows[p].lane), grid.middle(p)));
            let half = (to.1 - from.1) / 2;
            let leaves = if from.0 == via { from.1 } else { from.1 + turn.min(half) };
            let comes = if to.0 == via { to.1 } else { to.1 - turn.min(half) };
            if from.0 != via && to.0 != via && half <= turn {
                ui.flow(from, to, 2.0, c, true);
                continue;
            }
            if leaves > from.1 {
                ui.flow(from, (via, leaves), 2.0, c, true);
            }
            ui.rect(Rect::new(via - t / 2, leaves, t, comes - leaves), c);
            if comes < to.1 {
                ui.flow((via, comes), to, 2.0, c, true);
            }
        }
    }

    /// Сколько открыл, а под этим — что ломает или насколько обошёл главного родителя, и задержка соединения.
    fn score(&self, ui: &mut Ui, row: usize, right: i32, mid: i32) {
        let (th, i) = (ui.th, self.rows[row].node);
        let (f, fs) = (ui.font(13.0, false), ui.font(12.0, false));
        let n = &self.tree.nodes[i];
        let Some(Score { fixed, broke, .. }) = n.score.filter(|_| !n.refused) else {
            let why = if n.refused { "не запустился" } else if self.tree.testing == Some(i) { "проверяю…" } else { "ждёт" };
            return ui.text_right(right, mid - ui.lh(f) / 2, f, th.muted, why);
        };
        let parent = self.tree.parents(i).0.filter(|_| !self.bare(row));
        let before = parent.and_then(|p| self.tree.nodes[p].score).map_or(fixed, |p| p.fixed);
        let change = if broke > 0 {
            Some((format!("ломает {broke}"), th.red))
        } else if fixed > before {
            Some((format!("+{}", fixed - before), th.green))
        } else {
            (fixed < before).then(|| (format!("−{}", before - fixed), th.faint))
        };
        let more: Vec<_> = n.ms.map(|ms| (lat_short(ms), th.faint)).into_iter().chain(change).collect();
        let y = mid - (ui.lh(f) + if more.is_empty() { 0 } else { ui.lh(fs) }) / 2;
        ui.text_right(right, y, f, th.text, &format!("{fixed} из {}", self.tree.goal));
        let mut x = right;
        for (text, c) in more {
            x -= ui.tw(fs, &text);
            ui.text(x, y + ui.lh(f), fs, c, &text);
            x -= ui.px(8.0);
        }
    }
}

/// Узел родословной: на главной линии точка, на боковой колечко.
fn knot(ui: &mut Ui, (cx, cy): (i32, i32), c: Color, main: bool) {
    let r = ui.px(4.0);
    ui.circle(cx, cy, r + ui.px(3.0), ui.th.panel);
    if main {
        ui.circle(cx, cy, r + ui.px(1.0), c);
    } else {
        ui.circle(cx, cy, r + ui.px(1.0), ui.th.muted);
        ui.circle(cx, cy, r - ui.px(1.0), ui.th.panel);
    }
}

/// Кусок строки: где начинается, текст и пометка.
type Run = (i32, String, Mark);

/// Часть стратегии, разложенная по строкам своего столбца.
struct Cell {
    lines: Vec<Vec<Run>>,
    /// досталась от второго родителя: перед словами колечко
    second: bool,
    raw: String,
}

impl Cell {
    /// absent — что написать, если у второго родителя такой части нет; None — о ней молчим.
    fn new(ui: &Ui, part: Part, absent: Option<&str>, w: i32) -> Cell {
        let f = ui.font(13.0, false);
        let second = part.second && (absent.is_some() || !part.words.is_empty());
        let none = absent.filter(|_| second).unwrap_or("—");
        let words = if part.words.is_empty() { vec![(none.to_string(), Mark::Kept)] } else { part.words };
        let lines = wrap(&words, if second { ui.px(16.0) } else { 0 }, w, ui.tw(f, " "), |s| ui.tw(f, s));
        Cell { lines, second, raw: part.raw }
    }

    fn height(&self, ui: &Ui) -> i32 {
        self.lines.len() as i32 * ui.lh(ui.font(13.0, false))
    }

    /// Новое ярко, ушедшее зачёркнуто.
    fn draw(&self, ui: &mut Ui, x: i32, y: i32) {
        let (th, f) = (ui.th, ui.font(13.0, false));
        let lh = ui.lh(f);
        if self.second {
            ui.circle(x + ui.px(5.0), y + lh / 2, ui.px(4.0), th.muted);
            ui.circle(x + ui.px(5.0), y + lh / 2, ui.px(2.0), th.panel);
        }
        for (k, line) in self.lines.iter().enumerate() {
            let y = y + k as i32 * lh;
            for (at, text, mark) in line {
                let c = match mark {
                    Mark::New => th.text,
                    Mark::Kept if self.second => th.muted,
                    _ => th.faint,
                };
                let w = ui.text(x + at, y, f, c, text);
                if *mark == Mark::Gone {
                    ui.hline(x + at, y + lh / 2 + ui.px(1.0), w, th.faint);
                }
            }
        }
    }
}

/// Слова по строкам шириной w, первая начинается с first. Соседние с одной пометкой идут цельным куском.
fn wrap(words: &[(String, Mark)], first: i32, w: i32, space: i32, tw: impl Fn(&str) -> i32) -> Vec<Vec<Run>> {
    let mut lines = vec![Vec::<Run>::new()];
    for (word, mark) in words.iter().flat_map(|(text, mark)| text.split(' ').map(move |word| (word, *mark))) {
        let line = lines.last_mut().unwrap();
        let mut at = first;
        if let Some((x, text, m)) = line.last_mut() {
            let longer = format!("{text} {word}");
            if *m == mark && *x + tw(&longer) <= w {
                *text = longer;
                continue;
            }
            at = *x + tw(text) + space;
        }
        if at > 0 && at + tw(word) > w {
            lines.push(vec![(0, word.into(), mark)]);
        } else {
            line.push((at, word.into(), mark));
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::evolve::{Cand, Grader};
    use crate::core::lineage;

    #[test]
    fn steps_are_finer_near_the_goal() {
        assert_eq!(steps(31), [(31, 31), (30, 30), (29, 29), (28, 28), (26, 27), (21, 25), (11, 20), (0, 10)]);
        assert_eq!(steps(5), [(5, 5), (4, 4), (3, 3), (2, 2), (0, 1)]);
        assert_eq!(steps(1), [(1, 1), (0, 0)]);
        assert_eq!(steps(0), [(0, 0)]);
        // каждому числу открытых целей — ровно одна ступень
        for goal in 0..80 {
            let s = steps(goal);
            assert!((0..=goal).all(|v| s.iter().filter(|(lo, hi)| (*lo..=*hi).contains(&v)).count() == 1), "{goal}: {s:?}");
        }
    }

    #[test]
    fn words_of_one_mark_stay_together_and_wrap_at_the_edge() {
        // каждый знак шириной 10, строка вмещает 12 знаков
        let wrap = |words: &[(&str, Mark)], first| {
            let words: Vec<_> = words.iter().map(|(t, m)| (t.to_string(), *m)).collect();
            let lines = super::wrap(&words, first, 120, 10, |s| 10 * s.chars().count() as i32);
            lines.into_iter().map(|l| l.into_iter().map(|(x, t, _)| format!("{x} {t}")).collect::<Vec<_>>().join("|")).collect::<Vec<_>>()
        };
        use Mark::{Gone, Kept, New};
        assert_eq!(wrap(&[("STUN", Kept), ("×6", Kept)], 0), ["0 STUN ×6"]);
        assert_eq!(wrap(&[("STUN", Kept), ("×6", Gone), ("×4", New)], 0), ["0 STUN|50 ×6|80 ×4"]);
        assert_eq!(wrap(&[("STUN", Kept), ("с чужим номером", Kept)], 0), ["0 STUN с чужим", "0 номером"]);
        assert_eq!(wrap(&[("без", Kept), ("разреза", Kept)], 20), ["20 без", "0 разреза"]);
        assert_eq!(wrap(&[("оченьдлинноеслово", New), ("и", Kept)], 0), ["0 оченьдлинноеслово", "0 и"]);
    }

    #[test]
    fn every_kind_of_variant_is_told_in_words() {
        let goal = 4;
        let cand = |seqovl: usize, opens: usize, origin: &str, born, from| {
            let eval = (0..goal).map(|t| if t < opens { 1.0 } else { 0.0 }).collect();
            (seqovl.to_string(), Cand { evals: vec![eval], ms: vec![100], from, ..Cand::new(vec![lineage_step(seqovl)], origin, born) })
        };
        let mut pool = vec![
            cand(1, 1, "general (ALT)", 0, None),
            cand(2, 2, "импорт: чинит 6 из 6", 0, None),
            cand(3, 1, "мутация", 0, None),
            cand(4, 0, "случайная", 5, None),
            cand(5, 3, "мутация", 5, Some([0, 0])),
            cand(6, 4, "скрещивание", 6, Some([4, 1])),
            cand(7, 0, "мутация", 6, Some([4, 4])),
            cand(8, 0, "случайная", 6, None),
        ];
        pool[6].1.invalid = true;
        pool[6..].iter_mut().for_each(|(_, c)| c.evals.clear());
        let grader = Grader::of(vec![0.0; goal], &pool);
        let t = lineage::Tree { testing: Some(7), ..lineage::Tree::grow(&pool, &grader, 6) };
        let told: Vec<String> = (0..pool.len()).map(|i| about(&t, i).replace('\u{202F}', " ").replace('\n', " | ")).collect();
        assert_eq!(told, [
            "№ 1 | Открывает 1 из 4, ничего не ломает, соединение 100 мс | Готовая: general (ALT) | Сейчас среди 16 лучших",
            "№ 2 | Открывает 2 из 4, ничего не ломает, соединение 100 мс | Код друга: чинит 6 из 6 | Сейчас среди 16 лучших",
            "№ 3 | Открывает 1 из 4, ничего не ломает, соединение 100 мс | Из прошлого поиска | Сейчас среди 16 лучших",
            "№ 4, поколение 5 | Открывает 0 из 4, ничего не ломает, соединение 100 мс | Случайная | Сейчас среди 16 лучших",
            "№ 5, поколение 5 | Открывает 3 из 4, ничего не ломает, соединение 100 мс | Мутация: родитель № 1 | Сейчас среди 16 лучших",
            "№ 6, поколение 6 | Открывает 4 из 4, ничего не ломает, соединение 100 мс | Скрещивание: фейки от № 5, разрез от № 2 | Сейчас среди 16 лучших",
            "№ 7, поколение 6 | winws2 с такими аргументами не запустился | Мутация: родитель № 5 | Отсеялся сразу",
            "№ 8, поколение 6 | Проверяется | Случайная",
        ]);
        assert_eq!([1, 2, 5].map(|i| birth(&t, i).join(" / ")), ["Код друга / чинит 6 из 6", "Из прошлого поиска / ", "Скрещивание / поколение 6"]);
    }

    /// Поиск, где в каждом из gens поколений по 12 вариантов, а потомки понемногу открывают всё больше.
    fn tree(gens: u32) -> Tree {
        let goal = 20;
        let cand = |n: usize, born: u32, opens: usize, from| {
            let steps = vec![lineage_step(n)];
            let eval = (0..goal).map(|t| if t < opens { 1.0 } else { 0.0 }).collect();
            (n.to_string(), Cand { evals: vec![eval], ms: vec![100], from, ..Cand::new(steps, "x", born) })
        };
        let mut pool: Vec<(String, Cand)> = (0..54).map(|n| cand(n, 0, n % 18, None)).collect();
        for g in 1..=gens {
            for k in 0..12 {
                let n = pool.len();
                pool.push(cand(n, g, (k + g as usize * 8 / gens.max(1) as usize).min(goal), Some([n - 12, n - 13])));
            }
        }
        let grader = Grader::of(vec![0.0; goal], &pool);
        lineage::Tree::grow(&pool, &grader, gens)
    }

    fn lineage_step(n: usize) -> crate::core::evolve::Step {
        crate::core::evolve::parse_step(&format!("multisplit:pos=2:seqovl={}", n + 1)).unwrap()
    }

    #[test]
    fn every_variant_has_its_own_place_on_the_ladder() {
        for (gens, w) in [(0, 900), (1, 900), (17, 900), (17, 620), (36, 1200)] {
            let t = tree(gens);
            let l = Ladder::new(&t, |_| false, 100, 50, w, |v| v.round() as i32);
            assert!(l.bars.is_empty(), "{gens} поколений в {w} px помещаются точками");
            let mut spots: Vec<(i32, i32)> = l.spots.iter().map(|s| s.unwrap()).collect();
            for (i, (x, y)) in spots.iter().enumerate() {
                let g = t.nodes[i].born as usize;
                assert!((l.columns[g]..l.columns[g + 1]).contains(x), "{gens}/{w}: вариант вне своего поколения");
                assert!((50..l.area.b()).contains(y));
                let step = l.steps.iter().position(|(_, top, h)| (*top..top + h).contains(y)).unwrap();
                let (lo, hi) = steps(t.goal)[step];
                assert!((lo..=hi).contains(&t.nodes[i].score.unwrap().fixed));
            }
            spots.sort();
            spots.dedup();
            assert_eq!(spots.len(), t.nodes.len(), "{gens}/{w}: точки налезли друг на друга");
            assert!(*l.columns.last().unwrap() <= 100 + w);
        }
    }

    #[test]
    fn long_search_folds_into_bars_but_keeps_the_ancestors() {
        let t = tree(230);
        let best = t.best().unwrap();
        let line: Vec<usize> = t.line(best, usize::MAX).iter().map(|r| r.node).collect();
        let l = Ladder::new(&t, |i| line.contains(&i), 0, 0, 900, |v| v.round() as i32);
        let dots = (54..t.nodes.len()).filter(|&i| l.spots[i].is_some()).count();
        assert_eq!(l.bars.iter().map(|(_, n)| n).sum::<usize>() + dots, 230 * 12, "каждый вариант — или точка, или в столбике");
        assert!(line.iter().all(|&i| l.spots[i].is_some()));
        assert!(l.area.h < 300, "лестница не растёт с числом поколений: {}", l.area.h);
        assert!(l.bars.iter().all(|(r, _)| r.x >= 0 && r.r() <= 900 && r.w >= 1 && r.h >= 2));
    }
}

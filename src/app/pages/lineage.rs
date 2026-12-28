//! Картина эволюции: лестница, по которой поколения поднимаются к цели, и родословная выбранного варианта.

use std::iter::once;
use std::time::Instant;

use crate::core::evolve::POP;
use crate::core::lineage::{Mark, Part, Row, Tree};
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

pub fn draw(st: &mut State, ui: &mut Ui, x: i32, y: i32, w: i32, tree: &Tree, running: bool) -> i32 {
    let tested = |i: usize| tree.nodes.get(i).is_some_and(|n| n.score.is_some());
    st.picked = st.picked.filter(|&i| tested(i) && Some(i) != tree.best());
    let hero = st.picked.or(tree.best()).filter(|_| tree.goal > 0);
    let line = hero.map(|i| tree.line(i, usize::MAX)).unwrap_or_default();
    let next = tree.testing.filter(|_| running);
    let shown = playing(st, ui, tree.generation).filter(|_| !running);
    let newcomer = next.filter(|&i| !tested(i));
    if let Some(i) = st.waiting.filter(|&i| Some(i) != newcomer && tested(i)) {
        st.flight = Some((i, Instant::now()));
    }
    st.waiting = newcomer;

    let head = if running { "Как идёт эволюция" } else { "Как шла эволюция" };
    let sub = shown.map(|g| format!("поколение {}", g as u32)).unwrap_or_default();
    let mut top = title(ui, x, y, head, &sub);
    if !running && hero.is_some() && tree.generation > 0 {
        let (label, icon) = if shown.is_some() { ("Остановить", Icon::Pause) } else { ("Проиграть", Icon::Play) };
        let bx = x + w - ui.icon_btn_w(label, true);
        if ui.icon_button(id("kin-play"), bx, y - ui.px(3.0), icon, label, Btn::Normal, true, true).1 {
            st.played = if shown.is_some() { None } else { Some(Instant::now()) };
        }
    }
    if let Some(hero) = hero {
        let about = format!(
            "Точка — вариант стратегии: чем выше, тем больше целей он открыл. {POP} лучших становятся родителями следующего поколения, остальные отсеиваются. Нажмите на точку, чтобы увидеть её предков"
        );
        top = hint(ui, x, top, w, &about);
        top = ladder(st, ui, x, top, w, tree, &line, hero, shown);
    } else {
        top = hint(ui, x, top, w, "Ни один вариант ещё ничего не открыл");
    }

    let hidden = if line.len() > LAST + 2 && !st.whole { line.len() - LAST } else { 0 };
    let next = next.map(|i| (i, tree.line(i, 1)));
    // у обеих таблиц столбцы на одних местах; у скрещивания дорожек две
    let wide = lanes(&line[hidden..]).max(if next.is_some() { 2 } else { 1 });
    if let Some((i, rows)) = &next {
        let again = tested(*i);
        let sub = if again { "лучших проверяю по нескольку раз: сеть шумит" } else { "" };
        top = title(ui, x, top + ui.px(20.0), if again { "Перепроверяется" } else { "Сейчас проверяется" }, sub);
        let bottom = Table { tree, rows, lanes: wide, until: None, plain: true }.draw(st, ui, x, top, w);
        let tall = if st.room.0 == w { st.room.1 } else { 0 };
        st.room = (w, tall.max(bottom - top));
        top += st.room.1;
    }

    let Some(hero) = hero else { return top };
    let whose = if st.picked.is_some() { format!("Родословная варианта {}", number(hero)) } else { "Родословная лучшего варианта".into() };
    let y = top + ui.px(20.0);
    let older = line.len() - 1;
    let sub = if older > 0 { format!("{older} {}", plural(older, "предок", "предка", "предков")) } else { String::new() };
    top = title(ui, x, y, &whose, &sub);
    let mut right = x + w;
    if st.picked.is_some() {
        right -= ui.btn_w("К лучшему", true);
        if ui.button(id("kin-best"), right, y - ui.px(3.0), "К лучшему", Btn::Normal, true, true).1 {
            st.picked = None;
        }
        right -= ui.px(16.0);
    }
    if line.len() > LAST + 2 {
        let label = if st.whole { "Только последние".to_string() } else { format!("Показать ещё {hidden}") };
        let f = ui.font(13.0, true);
        if ui.button(id("kin-whole"), right - ui.tw(f, &label), y, &label, Btn::Link, true, false).1 {
            st.whole = !st.whole;
        }
    }
    top = hint(
        ui,
        x,
        top,
        w,
        "Фейки — поддельные пакеты для DPI, разрез — где делится настоящий. Скрещивание берёт фейки у одного родителя, а разрез у другого; мутация меняет что-то одно. Яркое появилось на этом шаге, зачёркнутое ушло, кружок — досталось от второго родителя",
    );
    top = Table { tree, rows: &line[hidden..], lanes: wide, until: shown.map(|g| g as u32), plain: false }.draw(st, ui, x, top, w);
    if tree.guessed {
        top = hint(ui, x, top + ui.px(4.0), w, "Прежние версии родителей не записывали. Здесь они найдены по совпадению фейков и разрезов, местами возможны неточности");
    }
    top
}

/// Номер варианта — его очередь в поиске.
fn number(i: usize) -> String {
    format!("№\u{202F}{}", i + 1)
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

/// Где на лестнице стоит каждый вариант.
struct Ladder {
    /// подпись, верх и высота каждой ступени
    steps: Vec<(String, i32, i32)>,
    /// левый край каждого поколения и правый край последнего
    columns: Vec<i32>,
    /// середина точки; None — вариант сосчитан в столбике или ещё не проверен
    spots: Vec<Option<(i32, i32)>>,
    /// когда отдельным точкам тесно: столбик и сколько вариантов он значит
    bars: Vec<(Rect, usize)>,
    bottom: i32,
    /// отсюда проверенный новичок взлетает на свою ступень
    wait: i32,
}

impl Ladder {
    /// own — кого показать точкой в любой тесноте. Когда поколений много, их столбцы шире, а пустые сжаты.
    fn new(tree: &Tree, own: impl Fn(usize) -> bool, x: i32, y: i32, w: i32, px: impl Fn(f32) -> i32) -> Ladder {
        let gens = tree.nodes.iter().map(|n| n.born).max().unwrap_or(0) as usize;
        let ready = (w / 8).clamp(px(72.0), px(120.0));
        let (room, roomy) = ((w - ready) as f32, px(22.0) as f32);
        let even = room / gens.max(1) as f32;
        let crowded = even < roomy;
        let mut busy = vec![false; gens + 1];
        (0..tree.nodes.len()).filter(|&i| crowded && own(i)).for_each(|i| busy[tree.nodes[i].born as usize] = true);
        let n = busy[1..].iter().filter(|b| **b).count() as f32;
        let wide = (room * 0.6 / n.max(1.0)).clamp(even, roomy.max(even));
        let narrow = if crowded { (room - n * wide) / (gens as f32 - n).max(1.0) } else { even.min(px(64.0) as f32) };
        let mut edge = (x + ready) as f32;
        let mut columns = vec![x, x + ready];
        for b in &busy[1..] {
            edge += if *b { wide } else { narrow };
            columns.push(edge.round() as i32);
        }
        let (dot, pitch) = (px(DOT), px(PITCH));
        // столбики одной толщины, иначе широкий казался бы важнее
        let thin = (narrow as i32 - 1).max(1);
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

        let mut out = Ladder { steps: Vec::new(), columns, spots: vec![None; tree.nodes.len()], bars: Vec::new(), bottom: y, wait: y };
        for (row, &(lo, hi)) in cells.iter().zip(&levels) {
            let dotted = if crowded { 1 } else { gens + 1 };
            let rows = row[..dotted].iter().zip(&per).map(|(c, per)| c.len().div_ceil(*per)).max().unwrap_or(0) as i32;
            let h = (rows * pitch + px(10.0)).max(px(if crowded { 28.0 } else { 26.0 }));
            let floor = out.bottom + h - px(5.0);
            for (g, cell) in row.iter().enumerate() {
                let left = out.columns[g];
                if crowded && g > 0 {
                    let middle = (left + out.columns[g + 1]) / 2;
                    if !cell.is_empty() {
                        let tall = (px(20.0) * cell.len() as i32 / POP as i32).clamp(px(2.0), px(20.0));
                        out.bars.push((Rect::new(middle - thin / 2, floor - tall, thin, tall), cell.len()));
                    }
                    for (k, &i) in cell.iter().filter(|&&i| own(i)).enumerate() {
                        out.spots[i] = Some((middle, floor - dot / 2 - k.min(2) as i32 * pitch));
                    }
                } else {
                    // точки стоят посередине столбца, над номером поколения
                    let middle = (left + out.columns[g + 1]) / 2;
                    for (up, row) in cell.chunks(per[g]).enumerate() {
                        let first = middle - (row.len() as i32 * pitch - (pitch - dot)) / 2 + dot / 2;
                        for (k, &i) in row.iter().enumerate() {
                            out.spots[i] = Some((first + k as i32 * pitch, floor - up as i32 * pitch - dot / 2));
                        }
                    }
                }
            }
            let label = if hi == tree.goal { format!("{hi} — все") } else if lo == hi { hi.to_string() } else { format!("{lo}–{hi}") };
            out.steps.push((label, out.bottom, h));
            out.bottom += h;
        }
        // новичок ждёт результата под лестницей; строка остаётся и на время перепроверки, чтобы картина не прыгала
        out.wait = out.bottom;
        if let Some(i) = tree.testing {
            let h = px(26.0);
            out.wait += h / 2;
            if tree.nodes[i].score.is_none() {
                out.spots[i] = Some((out.middle(tree.nodes[i].born), out.wait));
            }
            out.steps.push(("проверяется".into(), out.bottom, h));
            out.bottom += h;
        }
        out
    }

    /// Середина столбца поколения.
    fn middle(&self, born: u32) -> i32 {
        let g = born as usize;
        (self.columns[g] + self.columns[g + 1]) / 2
    }
}

#[allow(clippy::too_many_arguments)]
fn ladder(st: &mut State, ui: &mut Ui, x: i32, y: i32, w: i32, tree: &Tree, line: &[Row], hero: usize, shown: Option<f32>) -> i32 {
    let th = ui.th;
    let fs = ui.font(12.0, false);
    let now = shown.map_or(tree.generation, |g| g as u32);
    let mut own = vec![false; tree.nodes.len()];
    line.iter().for_each(|r| own[r.node] = true);
    let living = tree.kin();
    let widest = if tree.testing.is_some() { "проверяется".into() } else { format!("{} — все", tree.goal) };
    let labels = ui.tw(fs, &widest) + ui.px(12.0);
    let (gx, gw, s) = (x + labels, w - labels, ui.s);
    let mut l = Ladder::new(tree, |i| own[i] || living[i], gx, y, gw, |v| (v * s).round() as i32);
    if let Some((i, since)) = st.flight {
        let k = since.elapsed().as_secs_f32() / FLIGHT;
        if k >= 1.0 {
            st.flight = None;
        } else if let Some((cx, cy)) = l.spots.get(i).copied().flatten() {
            let k = k * k * (3.0 - 2.0 * k);
            let between = |a: i32, b: i32| a + ((b - a) as f32 * k) as i32;
            l.spots[i] = Some((between(l.middle(tree.nodes[i].born), cx), between(l.wait, cy)));
            ui.st.wake_ms = Some(15);
        }
    }

    for (label, top, h) in &l.steps {
        ui.text_right(gx - ui.px(12.0), top + (h - ui.lh(fs)) / 2, fs, th.faint, label);
        ui.hline(gx, top + h - 1, gw, th.line);
    }
    let axis = l.bottom + ui.px(4.0);
    let under = |g: usize| Rect::new(l.columns[g], axis, l.columns[g + 1] - l.columns[g], ui.lh(fs));
    let (gens, ready) = (l.columns.len() - 2, under(0));
    let every = [1, 2, 5, 10, 20, 50, 100].into_iter().find(|e| gens == 0 || (l.columns[gens + 1] - l.columns[1]) * e / gens as i32 >= ui.px(28.0)).unwrap_or(200);
    let marks: Vec<(usize, Rect)> = (1..=gens).filter(|g| *g as i32 % every == 0).map(|g| (g, under(g))).collect();
    ui.text_center(ready, fs, th.faint, "готовые");
    let mut free = ready.r();
    for (g, r) in marks {
        let left = r.x + (r.w - ui.tw(fs, &g.to_string())) / 2;
        if left >= free {
            free = left + ui.text(left, axis, fs, th.faint, &g.to_string()) + ui.px(8.0);
        }
    }

    // показ открывает картину слева направо
    if let Some(at) = shown {
        let g = at as usize;
        let (a, b) = (l.columns[g.min(gens)], l.columns[(g + 1).min(gens + 1)]);
        ui.push_clip(Rect::new(gx, y - ui.px(8.0), a + ((b - a) as f32 * at.fract()) as i32 - gx, l.bottom - y + ui.px(16.0)));
    }
    let r = ui.px(DOT) / 2;
    let kin = |ui: &mut Ui, i: usize, width: f32, c: Color| {
        let (main, second) = tree.parents(i);
        for p in main.into_iter().chain(second) {
            if let (Some(a), Some(b)) = (l.spots[p], l.spots[i]) {
                ui.flow(a, b, width, c, false);
            }
        }
    };
    for (bar, _) in &l.bars {
        ui.rect(*bar, th.text.with_alpha(0.28));
    }
    for (i, lives) in living.iter().enumerate() {
        kin(ui, i, 1.0, th.text.with_alpha(if *lives { 0.16 } else { 0.05 }));
    }
    for (i, spot) in l.spots.iter().enumerate().filter(|(i, _)| !own[*i]) {
        if let Some((cx, cy)) = *spot {
            ui.circle(cx, cy, r, th.text.with_alpha(if tree.alive(i, now) { 0.6 } else { 0.2 }));
        }
    }
    for row in line {
        kin(ui, row.node, 2.0, th.text.with_alpha(0.85));
    }
    for row in line {
        if let Some((cx, cy)) = l.spots[row.node] {
            ui.circle(cx, cy, r + ui.px(3.0), th.panel);
            ui.circle(cx, cy, r + ui.px(1.0), th.text);
        }
    }
    if let Some((cx, cy)) = l.spots[hero] {
        ui.circle(cx, cy, r + ui.px(5.0), th.text.with_alpha(0.25));
        ui.circle(cx, cy, r + ui.px(1.0), th.text);
    }
    let best = tree.best().unwrap_or(hero);
    if let Some((cx, cy)) = l.spots[best] {
        ui.circle(cx, cy, r + ui.px(1.0), th.green);
    }
    if let Some(i) = tree.testing {
        kin(ui, i, 1.0, th.text.with_alpha(0.6));
        if let Some((cx, cy)) = l.spots[i].filter(|_| tree.nodes[i].score.is_none()) {
            ui.circle(cx, cy, r + ui.px(1.0), th.text);
        }
    }

    // под мышкой: ближайшая точка, а в тесноте — поколение
    let area = Rect::new(gx, y, gw, l.bottom - y);
    let near = |ui: &Ui| {
        let far = |(cx, cy): (i32, i32)| (cx - ui.inp.mx).pow(2) + (cy - ui.inp.my).pow(2);
        let close = l.spots.iter().enumerate().filter_map(|(i, s)| Some((far((*s)?), i)));
        close.min().filter(|(d, _)| ui.hover(area) && *d <= ui.px(9.0).pow(2)).map(|(_, i)| i)
    };
    let hot = near(ui);
    let ring = |ui: &mut Ui, i: usize| {
        if let Some((cx, cy)) = l.spots[i] {
            kin(ui, i, 1.0, th.text);
            ui.circle(cx, cy, r + ui.px(5.0), th.text.with_alpha(0.25));
            ui.circle(cx, cy, r + ui.px(1.0), if i == best { th.green } else { th.text });
        }
    };
    if let Some(i) = hot.or(st.pointed.filter(|&i| i < tree.nodes.len())) {
        ring(ui, i);
    } else if let Some(i) = tree.testing.filter(|_| crate::core::now() as i64 % 2 == 0) {
        ring(ui, i);
    }
    if shown.is_some() {
        ui.pop_clip();
    } else if tree.testing.is_some() {
        ui.st.wake_ms = Some(ui.st.wake_ms.unwrap_or(u32::MAX).min(1000));
    }
    if let Some(i) = hot.filter(|_| shown.is_none()) {
        let (cx, cy) = l.spots[i].unwrap();
        let d = ui.px(9.0);
        let (key, spot) = (node_id("kin-dot", i), Rect::new(cx - d, cy - d, 2 * d, 2 * d));
        if ui.click(key, spot) {
            st.picked = Some(i);
        }
        ui.tooltip(key, spot, &about(tree, i));
    } else if let Some(g) = (1..=gens).find(|&g| !l.bars.is_empty() && (l.columns[g]..l.columns[g + 1]).contains(&ui.inp.mx)) {
        let born = tree.nodes.iter().filter(|n| n.born as usize == g);
        let (n, best) = (born.clone().count(), born.filter_map(|n| n.score).map(|s| s.fixed).max().unwrap_or(0));
        let col = Rect::new(l.columns[g], y, l.columns[g + 1] - l.columns[g], l.bottom - y);
        ui.tooltip(node_id("kin-gen", g), col, &format!("Поколение {g}: {n} {}\nЛучший открыл {best} из {}", plural(n, "вариант", "варианта", "вариантов"), tree.goal));
    }

    // что значат точки
    let mut lx = gx + ui.px(4.0);
    let ly = axis + ui.lh(fs) + ui.px(10.0);
    let whose = if hero == best { "его предки".into() } else { format!("{} и его предки", number(hero)) };
    let keys = [
        (true, th.green, "лучший".into()),
        (hero != best || line.len() > 1, th.text, whose),
        (true, th.text.with_alpha(0.6), format!("сейчас среди {POP} лучших")),
        (tree.nodes.iter().any(|n| n.out.is_some()), th.text.with_alpha(0.2), "отсеялись".into()),
    ];
    for (_, c, label) in keys.into_iter().filter(|(here, ..)| *here) {
        ui.circle(lx + r, ly + ui.lh(fs) / 2, r, c);
        lx += 2 * r + ui.px(8.0);
        lx += ui.text(lx, ly, fs, th.muted, &label) + ui.px(20.0);
    }
    ly + ui.lh(fs)
}

fn node_id(name: &str, i: usize) -> Id {
    id2(id(name), &i.to_string())
}

/// Вариант в двух словах — подсказка к точке.
fn about(tree: &Tree, i: usize) -> String {
    let n = &tree.nodes[i];
    let mut out = vec![format!("{}, поколение {}", number(i), n.born)];
    match n.score {
        None => out.push("Проверяется".into()),
        Some(_) if n.refused() => out.push("winws2 не принял такие аргументы".into()),
        Some(s) => {
            let broke = if s.broke > 0 { format!("ломает {}", s.broke) } else { "ничего не ломает".into() };
            out.push(format!("Открывает {} из {}, {broke}", s.fixed, tree.goal));
        }
    }
    out.push(match n.from {
        Some([a, b]) if a == b => format!("Мутация: родитель {}", number(a)),
        Some([a, b]) => format!("Скрещивание: фейки от {}, разрез от {}", number(a), number(b)),
        None => birth(tree, i).join(" "),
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
    let later = format!("поколение {}", n.born);
    let [what, more] = match (n.from, n.origin.as_str()) {
        (Some([a, b]), _) => [if a == b { "Мутация" } else { "Скрещивание" }, &later],
        (None, "случайная") => ["Случайная", if n.born > 0 { &later } else { "" }],
        (None, "мутация" | "скрещивание") if n.born == 0 => ["Из прошлого поиска", ""],
        (None, "мутация" | "скрещивание") => ["Родители неизвестны", &later],
        (None, name) => match name.strip_prefix("импорт: ") {
            Some(note) => ["Код друга", note],
            None => ["Готовая", name],
        },
    };
    [what.into(), more.into()]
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

impl Table<'_> {
    fn draw(&self, st: &mut State, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
        let Table { tree, rows: seen, lanes, until, plain } = *self;
        let th = ui.th;
        let (f, fs, fb) = (ui.font(13.0, false), ui.font(12.0, false), ui.font(13.0, true));
        let lane_w = ui.px(16.0).min(ui.px(112.0) / lanes);
        let first_x = x + ui.px(8.0);
        let lane_x = |lane: usize| first_x + lane as i32 * lane_w;
        let name_x = lane_x(0) + lanes * lane_w + ui.px(4.0);
        let (name_w, score_w) = (ui.px(150.0), ui.px(76.0));
        let part_w = (x + w - score_w - name_x - name_w) / 3;
        let part_x = |k: usize| name_x + name_w + k as i32 * part_w;
        for (k, head) in ["Фейк 1", "Фейк 2", "Разрез"].into_iter().enumerate() {
            ui.text(part_x(k), y, fs, th.faint, head);
        }
        ui.text_right(x + w, y, fs, th.faint, "Открывает");
        let top = y + ui.lh(fs) + ui.px(8.0);

        // высоты строк: сколько места займут слова
        let gap = ui.px(16.0);
        let mut parts: Vec<[Part; 3]> = seen.iter().map(|r| tree.parts(r.node)).collect();
        for p in parts.iter_mut().rev().skip(1).flatten().filter(|_| plain) {
            p.second = false;
            p.words.retain(|(_, mark)| *mark != Mark::Gone);
            p.words.iter_mut().for_each(|(_, mark)| *mark = Mark::Kept);
        }
        let mut tops = vec![top];
        for p in &parts {
            let words = p.iter().enumerate().map(|(k, p)| words(ui, None, part_w - gap, p, k)).max().unwrap_or(0);
            tops.push(tops[tops.len() - 1] + (words + ui.px(16.0)).max(ui.px(ROW)));
        }
        let middle = |k: usize| (tops[k] + tops[k + 1]) / 2;
        let there = |node: usize| seen.iter().position(|r| r.node == node);
        let visible = |node: usize| until.is_none_or(|g| tree.nodes[node].born <= g);

        let pointed = seen.iter().enumerate().find(|(k, r)| visible(r.node) && ui.hover(Rect::new(x, tops[*k], w, tops[k + 1] - tops[*k])));
        let pointed = pointed.map(|(k, r)| {
            ui.rrect(Rect::new(x - ui.px(8.0), tops[k], w + ui.px(16.0), tops[k + 1] - tops[k]), 8.0, th.text.with_alpha(0.04), None);
            r.node
        });
        if pointed.is_some() || st.pointed.is_some_and(|p| there(p).is_some()) {
            ui.st.again |= st.pointed != pointed;
            st.pointed = pointed;
        }

        // линии: сперва боковые, главная поверх
        let t = ui.px(2.0);
        let turn = ui.px(28.0);
        let links = seen.iter().enumerate().flat_map(|(k, r)| r.links.iter().map(move |l| (k, r, l)));
        let mut links: Vec<_> = links.filter(|(_, r, _)| visible(r.node)).collect();
        links.sort_by_key(|(_, _, l)| std::cmp::Reverse(l.lane));
        for (k, r, l) in links {
            let c = if l.lane == 0 { th.text } else { th.text.with_alpha(0.4) };
            let (via, to) = (lane_x(l.lane), (lane_x(r.lane), middle(k)));
            let from = there(l.parent).map(|p| (lane_x(seen[p].lane), middle(p))).unwrap_or((via, top));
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

        for (k, (r, parts)) in seen.iter().zip(&parts).enumerate() {
            if !visible(r.node) {
                continue;
            }
            let (n, mid) = (&tree.nodes[r.node], middle(k));
            ui.hline(name_x, tops[k], x + w - name_x, th.line);
            knot(ui, (lane_x(r.lane), mid), if Some(r.node) == tree.best() { th.green } else { th.text }, r.lane == 0);
            // строка из двух частей: главное и подпись под ним
            let pair = |ui: &mut Ui, main: &str, c: Color, more: &str, mc: Color, right: bool| {
                let two = ui.lh(f) + if more.is_empty() { 0 } else { ui.lh(fs) };
                let at = mid - two / 2;
                if right {
                    ui.text_right(x + w, at, f, c, main);
                    ui.text_right(x + w, at + ui.lh(f), fs, mc, more);
                } else {
                    ui.text_fit(name_x, at, name_w - ui.px(12.0), fb, c, main);
                    ui.text_fit(name_x, at + ui.lh(f), name_w - ui.px(12.0), fs, mc, more);
                }
            };
            let [what, more] = birth(tree, r.node);
            pair(ui, &what, th.text, &more, th.faint, false);
            ui.tooltip(node_id("kin-name", r.node), Rect::new(name_x, tops[k], name_w - gap, tops[k + 1] - tops[k]), &about(tree, r.node));
            for (i, p) in parts.iter().enumerate() {
                let h = words(ui, None, part_w - gap, p, i);
                words(ui, Some((part_x(i), mid - h / 2)), part_w - gap, p, i);
                if !p.raw.is_empty() {
                    let cell = Rect::new(part_x(i), tops[k], part_w - gap, tops[k + 1] - tops[k]);
                    ui.tooltip(id2(node_id("kin-part", r.node), &i.to_string()), cell, &p.raw);
                }
            }
            match n.score {
                None => pair(ui, if tree.testing == Some(r.node) { "проверяю…" } else { "ждёт" }, th.muted, "", th.faint, true),
                Some(_) if n.refused() => pair(ui, "не запустился", th.muted, "", th.faint, true),
                Some(s) => {
                    let parent = tree.parents(r.node).0.filter(|_| !plain || k + 1 == seen.len());
                    let before = parent.and_then(|p| tree.nodes[p].score).map_or(s.fixed, |p| p.fixed);
                    let (more, c) = match s.fixed.cmp(&before) {
                        _ if s.broke > 0 => (format!("ломает {}", s.broke), th.red),
                        std::cmp::Ordering::Greater => (format!("+{}", s.fixed - before), th.green),
                        std::cmp::Ordering::Less => (format!("−{}", before - s.fixed), th.faint),
                        std::cmp::Ordering::Equal => (String::new(), th.faint),
                    };
                    pair(ui, &format!("{} из {}", s.fixed, tree.goal), th.text, &more, c, true);
                }
            }
        }
        tops[seen.len()]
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

/// Часть стратегии словами в столбце шириной w: новое ярко, ушедшее зачёркнуто. Рисует, если сказано где, и возвращает
/// высоту.
fn words(ui: &mut Ui, at: Option<(i32, i32)>, w: i32, part: &Part, index: usize) -> i32 {
    let th = ui.th;
    let f = ui.font(13.0, false);
    let (lh, space) = (ui.lh(f), ui.tw(f, " "));
    let none = match index {
        0 if part.second => "без фейков",
        2 if part.second => "без разреза",
        _ => "—",
    };
    let absent = [(none.to_string(), Mark::Kept)];
    let from_second = part.second && (index != 1 || !part.words.is_empty());
    let first = if from_second { ui.px(16.0) } else { 0 };
    let lines = wrap(if part.words.is_empty() { &absent } else { &part.words }, first, w, space, |s| ui.tw(f, s));
    if let Some((x, y)) = at {
        if from_second {
            ui.circle(x + ui.px(5.0), y + lh / 2, ui.px(4.0), th.muted);
            ui.circle(x + ui.px(5.0), y + lh / 2, ui.px(2.0), th.panel);
        }
        for (k, line) in lines.iter().enumerate() {
            let y = y + k as i32 * lh;
            for (cx, text, mark) in line {
                let c = match mark {
                    Mark::New => th.text,
                    Mark::Kept if from_second => th.muted,
                    _ => th.faint,
                };
                let ww = ui.text(x + cx, y, f, c, text);
                if *mark == Mark::Gone {
                    ui.hline(x + cx, y + lh / 2 + ui.px(1.0), ww, th.faint);
                }
            }
        }
    }
    lines.len() as i32 * lh
}

/// Слова по строкам шириной w, первая начинается с first. Соседние с одной пометкой идут цельным куском: его место,
/// текст и пометка.
fn wrap(words: &[(String, Mark)], first: i32, w: i32, space: i32, tw: impl Fn(&str) -> i32) -> Vec<Vec<(i32, String, Mark)>> {
    let mut lines = vec![Vec::<(i32, String, Mark)>::new()];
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
        let mut grader = Grader::new(vec![0.0; goal]);
        pool.iter().for_each(|(_, c)| grader.see(c));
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
                assert!((50..l.bottom).contains(y));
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
        assert_eq!(l.bars.iter().map(|(_, n)| n).sum::<usize>(), 230 * 12);
        assert!(line.iter().all(|&i| l.spots[i].is_some()));
        assert!(l.bottom < 300, "лестница не растёт с числом поколений: {}", l.bottom);
        assert!(l.bars.iter().all(|(r, _)| r.x >= 0 && r.r() <= 900 && r.w >= 1 && r.h >= 2));
    }
}

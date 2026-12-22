//! Иконки старого веб-интерфейса: Material Symbols Rounded (заливка, viewBox 0 -960 960 960)
//! и линейные 16×16 со штрихом 1,6. Контуры — те же SVG-пути, что в frontend/src/ui/icons.jsx.
//!
//! Растеризуем сами в маску покрытия нужного размера; маски кешируются, пока открыто окно.

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Icon {
    Panel,
    Scan,
    Telegram,
    Services,
    Games,
    Split,
    Diag,
    Evolve,
    Updates,
    Settings,
    NavCollapse,
    NavExpand,
    /// лупа — «проверить доступ»
    Check,
    Pause,
    Play,
    Trash,
    /// «добавить»
    Plus,
    /// карандаш — «править вручную»
    Edit,
    Refresh,
    /// галочка флажка
    Tick,
    ChevronDown,
    ChevronRight,
    /// «П» логотипа (штрих 3,2 в квадрате 32)
    Logo,
}

enum Paint {
    /// заливка по правилу nonzero
    Fill,
    /// штрих заданной толщины в единицах viewBox, скруглённые концы и стыки
    Stroke(f32),
}

struct Def {
    /// viewBox: x, y, ширина (квадратный)
    vb: (f32, f32, f32),
    paint: Paint,
    paths: &'static [&'static str],
}

fn def(i: Icon) -> Def {
    const SYM: (f32, f32, f32) = (0.0, -960.0, 960.0);
    const LINE: (f32, f32, f32) = (0.0, 0.0, 16.0);
    let sym = |p: &'static [&'static str]| Def { vb: SYM, paint: Paint::Fill, paths: p };
    let line = |p: &'static [&'static str]| Def { vb: LINE, paint: Paint::Stroke(1.6), paths: p };
    match i {
        Icon::Panel => sym(&[PANEL]),
        Icon::Scan => sym(&[SCAN]),
        Icon::Services => sym(&[SERVICES]),
        Icon::Games => sym(&[GAMES]),
        Icon::Split => sym(&[SPLIT]),
        Icon::Diag => sym(&[DIAG]),
        Icon::Evolve => sym(&[EVOLVE]),
        Icon::Updates => sym(&[UPDATES]),
        Icon::Settings => sym(&[SETTINGS]),
        Icon::NavCollapse => sym(&[NAVCOLLAPSE]),
        Icon::NavExpand => sym(&[NAVEXPAND]),
        Icon::Telegram => Def { vb: LINE, paint: Paint::Stroke(1.3), paths: &["M14 2 2 7.2l4.5 1.8 1.6 4.5 2.4-2.6 3.3 2.3z", "M6.5 9 14 2"] },
        Icon::Check => line(&["M2.5 7a4.5 4.5 0 1 0 9 0a4.5 4.5 0 1 0 -9 0", "m10.5 10.5 3 3"]),
        Icon::Pause => line(&["M2.5 8a5.5 5.5 0 1 0 11 0a5.5 5.5 0 1 0 -11 0", "M6.5 6v4M9.5 6v4"]),
        Icon::Play => line(&["M2.5 8a5.5 5.5 0 1 0 11 0a5.5 5.5 0 1 0 -11 0", "m7 5.8 3 2.2-3 2.2z"]),
        Icon::Trash => line(&["M3.5 4.5h9M6.5 4.5V3h3v1.5M5 4.5l.5 8.5h5l.5-8.5"]),
        Icon::Plus => line(&["M8 3.5v9", "M3.5 8h9"]),
        Icon::Edit => line(&["M3.2 12.8l.7-3 6.9-6.9 2.3 2.3-6.9 6.9z", "M9.3 4.4l2.3 2.3"]),
        Icon::Refresh => line(&["M13 8a5 5 0 1 1 -1.46 -3.54", "M11.8 1.9v2.7H9.1"]),
        Icon::Tick => Def { vb: LINE, paint: Paint::Stroke(2.0), paths: &["M3.5 8.3 6.6 11.3 12.5 4.8"] },
        Icon::ChevronDown => line(&["M4 6l4 4 4-4"]),
        Icon::ChevronRight => line(&["M6 4l4 4-4 4"]),
        Icon::Logo => Def { vb: (0.0, 0.0, 32.0), paint: Paint::Stroke(3.2), paths: &["M10 24V9h12v15"] },
    }
}

// ---------- разбор SVG-пути ----------

type Pt = (f32, f32);

/// Контуры пути, разбитые на отрезки (в единицах viewBox). closed — был ли z.
fn flatten(d: &str) -> Vec<(Vec<Pt>, bool)> {
    let mut out: Vec<(Vec<Pt>, bool)> = Vec::new();
    let mut cur: Vec<Pt> = Vec::new();
    let b = d.as_bytes();
    let mut i = 0;
    let (mut x, mut y) = (0.0f32, 0.0f32);
    let (mut sx, mut sy) = (0.0f32, 0.0f32);
    // последняя контрольная точка для S/T
    let mut last_c: Option<Pt> = None;
    let mut last_q: Option<Pt> = None;
    let mut cmd = b'M';

    let skip = |i: &mut usize| {
        while *i < b.len() && (b[*i] == b' ' || b[*i] == b',' || b[*i] == b'\n' || b[*i] == b'\t') {
            *i += 1;
        }
    };
    let num = |i: &mut usize| -> Option<f32> {
        skip(i);
        let st = *i;
        if *i < b.len() && (b[*i] == b'-' || b[*i] == b'+') {
            *i += 1;
        }
        let mut dot = false;
        while *i < b.len() && (b[*i].is_ascii_digit() || (b[*i] == b'.' && !dot)) {
            if b[*i] == b'.' {
                dot = true;
            }
            *i += 1;
        }
        if *i < b.len() && (b[*i] == b'e' || b[*i] == b'E') {
            *i += 1;
            if *i < b.len() && (b[*i] == b'-' || b[*i] == b'+') {
                *i += 1;
            }
            while *i < b.len() && b[*i].is_ascii_digit() {
                *i += 1;
            }
        }
        std::str::from_utf8(&b[st..*i]).ok()?.parse().ok()
    };
    // флаг дуги — одна цифра, может идти без пробела
    let flag = |i: &mut usize| -> Option<bool> {
        skip(i);
        let v = *b.get(*i)?;
        *i += 1;
        Some(v == b'1')
    };

    let push_cubic = |cur: &mut Vec<Pt>, p0: Pt, p1: Pt, p2: Pt, p3: Pt| {
        let n = 12;
        for k in 1..=n {
            let t = k as f32 / n as f32;
            let u = 1.0 - t;
            let a = u * u * u;
            let bb = 3.0 * u * u * t;
            let c = 3.0 * u * t * t;
            let e = t * t * t;
            cur.push((a * p0.0 + bb * p1.0 + c * p2.0 + e * p3.0, a * p0.1 + bb * p1.1 + c * p2.1 + e * p3.1));
        }
    };
    let push_quad = |cur: &mut Vec<Pt>, p0: Pt, p1: Pt, p2: Pt| {
        let n = 10;
        for k in 1..=n {
            let t = k as f32 / n as f32;
            let u = 1.0 - t;
            cur.push((u * u * p0.0 + 2.0 * u * t * p1.0 + t * t * p2.0, u * u * p0.1 + 2.0 * u * t * p1.1 + t * t * p2.1));
        }
    };

    loop {
        skip(&mut i);
        if i >= b.len() {
            break;
        }
        if b[i].is_ascii_alphabetic() {
            cmd = b[i];
            i += 1;
        }
        let rel = cmd.is_ascii_lowercase();
        let (ox, oy) = if rel { (x, y) } else { (0.0, 0.0) };
        match cmd.to_ascii_uppercase() {
            b'Z' => {
                if !cur.is_empty() {
                    out.push((std::mem::take(&mut cur), true));
                }
                x = sx;
                y = sy;
                last_c = None;
                last_q = None;
                continue;
            }
            b'M' => {
                let (Some(a), Some(c)) = (num(&mut i), num(&mut i)) else { break };
                if !cur.is_empty() {
                    out.push((std::mem::take(&mut cur), false));
                }
                x = ox + a;
                y = oy + c;
                sx = x;
                sy = y;
                cur.push((x, y));
                // после M идут неявные L
                cmd = if rel { b'l' } else { b'L' };
                last_c = None;
                last_q = None;
            }
            b'L' => {
                let (Some(a), Some(c)) = (num(&mut i), num(&mut i)) else { break };
                x = ox + a;
                y = oy + c;
                cur.push((x, y));
                last_c = None;
                last_q = None;
            }
            b'H' => {
                let Some(a) = num(&mut i) else { break };
                x = ox + a;
                cur.push((x, y));
                last_c = None;
                last_q = None;
            }
            b'V' => {
                let Some(a) = num(&mut i) else { break };
                y = oy + a;
                cur.push((x, y));
                last_c = None;
                last_q = None;
            }
            b'C' | b'S' => {
                let p1 = if cmd.to_ascii_uppercase() == b'C' {
                    let (Some(a), Some(c)) = (num(&mut i), num(&mut i)) else { break };
                    (ox + a, oy + c)
                } else {
                    last_c.map(|(cx, cy)| (2.0 * x - cx, 2.0 * y - cy)).unwrap_or((x, y))
                };
                let (Some(a), Some(c), Some(e), Some(f)) = (num(&mut i), num(&mut i), num(&mut i), num(&mut i)) else { break };
                let p2 = (ox + a, oy + c);
                let p3 = (ox + e, oy + f);
                push_cubic(&mut cur, (x, y), p1, p2, p3);
                last_c = Some(p2);
                last_q = None;
                x = p3.0;
                y = p3.1;
            }
            b'Q' | b'T' => {
                let p1 = if cmd.to_ascii_uppercase() == b'Q' {
                    let (Some(a), Some(c)) = (num(&mut i), num(&mut i)) else { break };
                    (ox + a, oy + c)
                } else {
                    last_q.map(|(cx, cy)| (2.0 * x - cx, 2.0 * y - cy)).unwrap_or((x, y))
                };
                let (Some(a), Some(c)) = (num(&mut i), num(&mut i)) else { break };
                let p2 = (ox + a, oy + c);
                push_quad(&mut cur, (x, y), p1, p2);
                last_q = Some(p1);
                last_c = None;
                x = p2.0;
                y = p2.1;
            }
            b'A' => {
                let (Some(rx), Some(ry), Some(rot)) = (num(&mut i), num(&mut i), num(&mut i)) else { break };
                let (Some(large), Some(sweep)) = (flag(&mut i), flag(&mut i)) else { break };
                let (Some(a), Some(c)) = (num(&mut i), num(&mut i)) else { break };
                let (x2, y2) = (ox + a, oy + c);
                arc(&mut cur, (x, y), (x2, y2), rx, ry, rot, large, sweep);
                x = x2;
                y = y2;
                last_c = None;
                last_q = None;
            }
            _ => break,
        }
    }
    if !cur.is_empty() {
        out.push((cur, false));
    }
    out
}

/// Эллиптическая дуга SVG (из конечных точек в центр), разбитая на отрезки.
#[allow(clippy::too_many_arguments)]
fn arc(cur: &mut Vec<Pt>, p0: Pt, p1: Pt, rx: f32, ry: f32, rot: f32, large: bool, sweep: bool) {
    let (mut rx, mut ry) = (rx.abs(), ry.abs());
    if rx == 0.0 || ry == 0.0 {
        cur.push(p1);
        return;
    }
    let phi = rot.to_radians();
    let (sp, cp) = phi.sin_cos();
    let dx = (p0.0 - p1.0) / 2.0;
    let dy = (p0.1 - p1.1) / 2.0;
    let x1 = cp * dx + sp * dy;
    let y1 = -sp * dx + cp * dy;
    let lam = (x1 * x1) / (rx * rx) + (y1 * y1) / (ry * ry);
    if lam > 1.0 {
        rx *= lam.sqrt();
        ry *= lam.sqrt();
    }
    let num = (rx * rx * ry * ry - rx * rx * y1 * y1 - ry * ry * x1 * x1).max(0.0);
    let den = rx * rx * y1 * y1 + ry * ry * x1 * x1;
    let mut k = if den > 0.0 { (num / den).sqrt() } else { 0.0 };
    if large == sweep {
        k = -k;
    }
    let cxp = k * rx * y1 / ry;
    let cyp = -k * ry * x1 / rx;
    let cx = cp * cxp - sp * cyp + (p0.0 + p1.0) / 2.0;
    let cy = sp * cxp + cp * cyp + (p0.1 + p1.1) / 2.0;
    let ang = |ux: f32, uy: f32, vx: f32, vy: f32| {
        let d = (ux * vx + uy * vy) / ((ux * ux + uy * uy).sqrt() * (vx * vx + vy * vy).sqrt());
        let a = d.clamp(-1.0, 1.0).acos();
        if ux * vy - uy * vx < 0.0 { -a } else { a }
    };
    let t1 = ang(1.0, 0.0, (x1 - cxp) / rx, (y1 - cyp) / ry);
    let mut dt = ang((x1 - cxp) / rx, (y1 - cyp) / ry, (-x1 - cxp) / rx, (-y1 - cyp) / ry);
    if !sweep && dt > 0.0 {
        dt -= std::f32::consts::TAU;
    } else if sweep && dt < 0.0 {
        dt += std::f32::consts::TAU;
    }
    let n = ((dt.abs() / std::f32::consts::TAU) * 32.0).ceil().max(2.0) as i32;
    for s in 1..=n {
        let t = t1 + dt * s as f32 / n as f32;
        let (st, ct) = t.sin_cos();
        cur.push((cx + rx * ct * cp - ry * st * sp, cy + rx * ct * sp + ry * st * cp));
    }
}

// ---------- растеризация ----------

/// Маска покрытия size×size (0..255).
pub fn render(i: Icon, size: i32) -> Vec<u8> {
    let d = def(i);
    let n = size.max(1) as usize;
    let k = size as f32 / d.vb.2;
    let contours: Vec<(Vec<Pt>, bool)> = d
        .paths
        .iter()
        .flat_map(|p| flatten(p))
        .map(|(pts, closed)| (pts.into_iter().map(|(x, y)| ((x - d.vb.0) * k, (y - d.vb.1) * k)).collect(), closed))
        .collect();
    let mut mask = vec![0u8; n * n];
    match d.paint {
        Paint::Fill => {
            // 4×4 выборок на пиксель, правило nonzero
            let mut edges: Vec<(Pt, Pt)> = Vec::new();
            for (pts, _) in &contours {
                for w in 0..pts.len() {
                    let a = pts[w];
                    let b = pts[(w + 1) % pts.len()];
                    if a.1 != b.1 {
                        edges.push((a, b));
                    }
                }
            }
            const S: usize = 4;
            let mut row_cov = vec![0u16; n];
            let mut xs: Vec<(f32, i32)> = Vec::new();
            for py in 0..n {
                row_cov.iter_mut().for_each(|c| *c = 0);
                for sy in 0..S {
                    let fy = py as f32 + (sy as f32 + 0.5) / S as f32;
                    xs.clear();
                    for &(a, b) in &edges {
                        let (lo, hi, dir) = if a.1 < b.1 { (a, b, 1) } else { (b, a, -1) };
                        if fy >= lo.1 && fy < hi.1 {
                            let t = (fy - lo.1) / (hi.1 - lo.1);
                            xs.push((lo.0 + t * (hi.0 - lo.0), dir));
                        }
                    }
                    xs.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
                    let mut wind = 0;
                    for w in 0..xs.len() {
                        wind += xs[w].1;
                        if wind != 0 && w + 1 < xs.len() {
                            let (x0, x1) = (xs[w].0, xs[w + 1].0);
                            for sx in 0..S {
                                // выборки по x: для каждого пикселя
                                let off = (sx as f32 + 0.5) / S as f32;
                                let first = (x0 - off).ceil().max(0.0) as i32;
                                let last = ((x1 - off).ceil() as i32 - 1).min(n as i32 - 1);
                                for px in first..=last {
                                    row_cov[px as usize] += 1;
                                }
                            }
                        }
                    }
                }
                for px in 0..n {
                    mask[py * n + px] = ((row_cov[px] as u32 * 255) / (S * S) as u32).min(255) as u8;
                }
            }
        }
        Paint::Stroke(w) => {
            let hw = w * k / 2.0;
            let mut segs: Vec<(Pt, Pt)> = Vec::new();
            for (pts, closed) in &contours {
                for s in 0..pts.len().saturating_sub(1) {
                    segs.push((pts[s], pts[s + 1]));
                }
                if *closed && pts.len() > 1 {
                    segs.push((pts[pts.len() - 1], pts[0]));
                }
            }
            for py in 0..n {
                for px in 0..n {
                    // 2×2 выборки: тонкие штрихи без лесенки
                    let mut cov = 0.0;
                    for (ox, oy) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
                        let p = (px as f32 + ox, py as f32 + oy);
                        let dmin = segs.iter().map(|&(a, b)| seg_dist(p, a, b)).fold(f32::MAX, f32::min);
                        cov += (hw - dmin + 0.25).clamp(0.0, 0.5) * 2.0;
                    }
                    mask[py * n + px] = ((cov / 4.0) * 255.0).round() as u8;
                }
            }
        }
    }
    mask
}

fn seg_dist(p: Pt, a: Pt, b: Pt) -> f32 {
    let (vx, vy) = (b.0 - a.0, b.1 - a.1);
    let (wx, wy) = (p.0 - a.0, p.1 - a.1);
    let l2 = vx * vx + vy * vy;
    let t = if l2 > 0.0 { ((wx * vx + wy * vy) / l2).clamp(0.0, 1.0) } else { 0.0 };
    let (dx, dy) = (p.0 - (a.0 + t * vx), p.1 - (a.1 + t * vy));
    (dx * dx + dy * dy).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_draws_something() {
        for i in [
            Icon::Panel, Icon::Scan, Icon::Telegram, Icon::Services, Icon::Games, Icon::Split, Icon::Diag, Icon::Evolve,
            Icon::Updates, Icon::Settings, Icon::NavCollapse, Icon::NavExpand, Icon::Check, Icon::Pause, Icon::Play,
            Icon::Trash, Icon::Plus, Icon::Edit, Icon::Refresh, Icon::Tick, Icon::ChevronDown, Icon::ChevronRight, Icon::Logo,
        ] {
            let m = render(i, 20);
            let ink = m.iter().map(|&v| v as u32).sum::<u32>();
            assert!(ink > 255 * 8, "{i:?} почти пустая: {ink}");
            assert!(ink < 255 * 20 * 20 * 3 / 4, "{i:?} залита целиком: {ink}");
        }
    }

    #[test]
    fn square_fill_is_solid() {
        let c = flatten("M0 0H10V10H0z");
        assert_eq!(c.len(), 1);
        assert!(c[0].1);
    }
}

// ---------- контуры Material Symbols Rounded (Apache 2.0) ----------

const PANEL: &str = "M444-468v-312q0-15.3 10.29-25.65Q464.58-816 479.79-816t25.71 10.35Q516-795.3 516-780v312q0 15.3-10.29 25.65Q495.42-432 480.21-432t-25.71-10.35Q444-452.7 444-468Zm36 324q-70 0-130.92-26.51-60.92-26.5-106.49-72.08-45.58-45.57-72.08-106.49Q144-410 144-480.44q0-65.67 25-126.12 25-60.44 69.99-107.21Q249.75-725 266.37-725 283-725 294-714t10 24.63q-1 13.63-12 24.37-35.89 37.2-55.94 84.67Q216-532.86 216-480q0 110 77.25 187t186.53 77Q590-216 667-293t77-187q0-53-19-100.5T669-665q-11-11-12-25t9.04-24.04Q677-725 693.63-725t27.39 11.23Q767-667 791.5-606.56 816-546.11 816-480.44q0 70.44-26.6 131.36-26.6 60.92-71.87 106.49-45.26 45.58-106.4 72.08Q550-144 480-144Z";
const SPLIT: &str = "M444-132v-156q0-54-16.5-81T384-421l51-51q12 11 23.5 23.5T480-421q13-19 28-33.5t30-28.5q38-35 68-81t30-162l-32 32q-11 11-25 10.5T554-695q-11-11-11-25.5t11-25.5l93-93q5-5 11.5-7.5T672-849q7 0 13.5 2.5T697-839l94 94q11 11 11 25t-11 25q-11 11-25.5 11T740-695l-32-31q-1 140-41 199.5T586-430q-31 28-50.5 55.5T516-288v156q0 15-10.5 25.5T480-96q-15 0-25.5-10.5T444-132ZM261-624q-4-22-6.5-47.5T252-726l-32 32q-11 11-25 10.5T170-695q-11-11-11-25.5t11-25.5l93-93q5-5 11.5-7.5T288-849q7 0 13.5 2.5T313-839l94 94q11 11 11 25t-11 25q-11 11-25.5 11T356-695l-32-31q0 25 1.5 46t4.5 39l-69 17Zm88 170q-22-22-42.5-50T272-577l70-18q11 31 26 52.5t32 38.5l-51 50Z";
const GAMES: &str = "M188-240q-44 0-71.5-33.5T97-350l57-297q8-42 40.85-69.5T272-744h416q44.3 0 77.15 27.5Q798-689 806-646l57 297q8 43-20 76t-72 33q-16 0-31-4.5T714-260l-95-76H341l-95 76q-11 11-26.5 15.5T188-240Zm13-76 114-92h330l114 92q1 1 12 5 10 0 16.5-7.5T792-336l-57-297q-3-17-16.5-28T688-672H272q-17 0-30.5 11T225-633l-57 297q-2 10 4 17.5t15 7.5q3 0 14-5Zm458.79-140q15.21 0 25.71-10.29t10.5-25.5q0-15.21-10.29-25.71t-25.5-10.5q-15.21 0-25.71 10.29t-10.5 25.5q0 15.21 10.29 25.71t25.5 10.5Zm-72-96q15.21 0 25.71-10.29t10.5-25.5q0-15.21-10.29-25.71t-25.5-10.5q-15.21 0-25.71 10.29t-10.5 25.5q0 15.21 10.29 25.71t25.5 10.5ZM481-480Zm-145-36v36q0 10.4 6.8 17.2 6.8 6.8 17.2 6.8 10.4 0 17.2-6.8 6.8-6.8 6.8-17.2v-36h36q10.4 0 17.2-6.8 6.8-6.8 6.8-17.2 0-10.4-6.8-17.2-6.8-6.8-17.2-6.8h-36v-36q0-10.4-6.8-17.2-6.8-6.8-17.2-6.8-10.4 0-17.2 6.8-6.8 6.8-6.8 17.2v36h-36q-10.4 0-17.2 6.8-6.8 6.8-6.8 17.2 0 10.4 6.8 17.2 6.8 6.8 17.2 6.8h36Z";
const SCAN: &str = "M132-216q-15.3 0-25.65-10.29Q96-236.58 96-251.79t10.35-25.71Q116.7-288 132-288h312q15.3 0 25.65 10.29Q480-267.42 480-252.21t-10.35 25.71Q459.3-216 444-216H132Zm0-180q-15.3 0-25.65-10.29Q96-416.58 96-431.79t10.35-25.71Q116.7-468 132-468h120q15.3 0 25.65 10.29Q288-447.42 288-432.21t-10.35 25.71Q267.3-396 252-396H132Zm0-180q-15.3 0-25.65-10.29Q96-596.58 96-611.79t10.35-25.71Q116.7-648 132-648h120q15.3 0 25.65 10.29Q288-627.42 288-612.21t-10.35 25.71Q267.3-576 252-576H132Zm420 240q-79.68 0-135.84-56.23-56.16-56.22-56.16-136Q360-608 416.23-664q56.22-56 136-56Q632-720 688-663.84q56 56.16 56 135.84 0 30-8.5 57.5T711-420l127.84 127.84Q850-281 850-267t-11 25q-11 11-25.5 11t-25.66-11.08L660-369q-23 16-50.5 24.5T552-336Zm0-72q50 0 85-35t35-85q0-50-35-85t-85-35q-50 0-85 35t-35 85q0 50 35 85t85 35Z";
const EVOLVE: &str = "M216-87q0-136 56-220.5T426-480q-98-88-154-172.5T216-873v-13q0-15 10.5-25.5T252-922q15 0 25.5 10.5T288-886v29.5q0 8.5 1 16.5h382q1-8 1-16.5V-886q0-15 10.5-25.5T708-922q15 0 25.5 10.5T744-886v13q0 136-56 220.5T534-480q98 88 154 172.5T744-87v13q0 15-10.5 25.5T708-38q-15 0-25.5-10.5T672-74v-29.5q0-8.5-1-16.5H289q-1 8-1 16.5V-74q0 15-10.5 25.5T252-38q-15 0-25.5-10.5T216-74v-13Zm115-609h298q10-17 17.5-34.5T659-768H301q5 20 12.5 37.5T331-696Zm149 168q28-25 53-48.5t46-47.5H381q21 24 45.5 47.5T480-528Zm-99 192h198q-21-24-46-47.5T480-432q-29 25-53.5 48.5T381-336Zm-80 144h358q-5-20-13-37.5T628-264H331q-10 17-17.5 34.5T301-192Z";
const DIAG: &str = "M533-96q-97.62 0-166.31-68.98Q298-233.97 298-332v-30q-85-11-143.5-74.5T96-588v-192q0-15.3 10.35-25.65Q116.7-816 132-816h84v-12q0-15.3 10.29-25.65Q236.58-864 251.79-864t25.71 10.35Q288-843.3 288-828v96q0 15.3-10.29 25.65Q267.42-696 252.21-696t-25.71-10.35Q216-716.7 216-732v-12h-48v156.46q0 64.54 45.5 110.04T324-432q65 0 110.5-45.5T480-587.54V-744h-48v12q0 15.3-10.29 25.65Q411.42-696 396.21-696t-25.71-10.35Q360-716.7 360-732v-96q0-15.3 10.29-25.65Q380.58-864 395.79-864t25.71 10.35Q432-843.3 432-828v12h84q15.3 0 25.65 10.35Q552-795.3 552-780v192q0 84.35-51.5 146.67Q449-379 370-364v33q0 68.33 47.56 116.17Q465.12-167 533.06-167t115.44-47.83Q696-262.67 696-331v-58.63Q659-401 635.5-432T612-504q0-50 35-85t85-35q50 0 85 35t35 85q0 41-23.5 72T768-389.79V-332q0 98.03-68.69 167.02Q630.62-96 533-96Zm199-360q20.4 0 34.2-13.8Q780-483.6 780-504q0-20.4-13.8-34.2Q752.4-552 732-552q-20.4 0-34.2 13.8Q684-524.4 684-504q0 20.4 13.8 34.2Q711.6-456 732-456Zm0-48Z";
const SERVICES: &str = "M215.74-528Q186-528 165-549.5 144-571 144-600v-144q0-29.7 21.18-50.85Q186.35-816 216.09-816h144.17Q390-816 411-794.85q21 21.15 21 50.85v144q0 29-21.18 50.5-21.17 21.5-50.91 21.5H215.74Zm0 384Q186-144 165-165.18q-21-21.17-21-50.91v-144.17Q144-390 165.18-411q21.17-21 50.91-21h144.17Q390-432 411-410.82q21 21.17 21 50.91v144.17Q432-186 410.82-165q-21.17 21-50.91 21H215.74ZM600-528q-29 0-50.5-21.5T528-600v-144q0-29.7 21.5-50.85Q571-816 600-816h144q29.7 0 50.85 21.15Q816-773.7 816-744v144q0 29-21.15 50.5T744-528H600Zm0 384q-29 0-50.5-21.18-21.5-21.17-21.5-50.91v-144.17Q528-390 549.5-411q21.5-21 50.5-21h144q29.7 0 50.85 21.18Q816-389.65 816-359.91v144.17Q816-186 794.85-165 773.7-144 744-144H600ZM216-600h144v-144H216v144Zm384 0h144v-144H600v144Zm0 384h144v-144H600v144Zm-384 0h144v-144H216v144Zm384-384Zm0 240Zm-240 0Zm0-240Z";
const UPDATES: &str = "M479.8-351q-7.2 0-13.5-2.5T455-361L313-503q-11-10.91-10.5-25.45Q303-543 313.52-554q11.48-11 25.98-11t25.5 11l79 80v-306q0-15.3 10.29-25.65Q464.58-816 479.79-816t25.71 10.35Q516-795.3 516-780v306l80-80q10.67-11 25.33-10.5 14.67.5 26.15 11.5Q658-542 658-527.5T647-502L505-361q-5.4 5-11.7 7.5-6.3 2.5-13.5 2.5ZM263.72-192Q234-192 213-213.15T192-264v-36q0-15.3 10.29-25.65Q212.58-336 227.79-336t25.71 10.35Q264-315.3 264-300v36h432v-36q0-15.3 10.29-25.65Q716.58-336 731.79-336t25.71 10.35Q768-315.3 768-300v36q0 29.7-21.16 50.85Q725.68-192 695.96-192H263.72Z";
const SETTINGS: &str = "M440-96q-17 0-29-10t-15-26l-15-78q-23-9-44.5-21T296-259l-75 26q-15 5-30.5-.5T167-253l-40-70q-8-14-5-29.5t15-26.5l59-52q-2-12-3-24t-1-25q0-13 1-25t3-24l-59-52q-12-11-15-26.5t5-29.5l40-70q8-14 23.5-19.5t30.5-.5l75 26q19-16 40.5-28t44.5-21l15-78q3-16 15-26t29-10h80q17 0 29 10t15 26l15 78q23 9 44.5 21t40.5 28l75-26q15-5 30.5.5T793-707l40 70q8 14 5 29.5T823-581l-59 52q2 12 3 24t1 25q0 13-1 25t-3 24l59 52q12 11 15 26.5t-5 29.5l-40 70q-8 14-23.5 19.5t-30.5.5l-75-26q-19 16-40.5 28T579-210l-15 78q-3 16-15 26t-29 10h-80Zm22-72h36l19-99q38-7 71-26t57-48l96 32 18-30-76-67q6-17 9.5-35.5T696-480q0-20-3.5-38.5T683-554l76-67-18-30-96 32q-24-29-57-48t-71-26l-19-99h-36l-19 99q-38 7-71 26t-57 48l-96-32-18 30 76 67q-6 17-9.5 35.5T264-480q0 20 3.5 38.5T277-406l-76 67 18 30 96-32q24 29 57 48t71 26l19 99Zm18-168q60 0 102-42t42-102q0-60-42-102t-102-42q-60 0-102 42t-42 102q0 60 42 102t102 42Zm0-144Z";
const NAVCOLLAPSE: &str = "M648-365v-230q0-12.25-10.5-16.63Q627-616 618-608L508-506q-11 11.18-11 26.09T508-454l110 102q8.82 8 19.41 3.5T648-365ZM211-144q-27.64 0-47.32-19.68T144-211v-538q0-27.64 19.68-47.32T211-816h538q27.64 0 47.32 19.68T816-749v538q0 27.64-19.68 47.32T749-144H211Zm125-72v-528H216v528h120Zm72 0h336v-528H408v528Zm-72 0H216h120Z";
const NAVEXPAND: &str = "M504-595v230q0 12.25 10.5 16.62Q525-344 534-352l110-102q11-11.18 11-26.09T644-506L534-608q-8.82-8-19.41-3.5T504-595ZM211-144q-27.64 0-47.32-19.68T144-211v-538q0-27.64 19.68-47.32T211-816h538q27.64 0 47.32 19.68T816-749v538q0 27.64-19.68 47.32T749-144H211Zm125-72v-528H216v528h120Zm72 0h336v-528H408v528Zm-72 0H216h120Z";

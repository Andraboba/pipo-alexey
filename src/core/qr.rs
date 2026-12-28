//! QR-код для ссылки: байтовый режим, уровень коррекции M (читается, даже если испорчено 15 %), версии 1–10. Больше
//! 213 байт не нужно: в коде едет одна ссылка на прокси.

/// Готовый код без светлых полей вокруг.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Qr {
    pub size: usize,
    dark: Vec<bool>,
}

impl Qr {
    /// None — текст не помещается.
    pub fn new(text: &str) -> Option<Qr> {
        let v = VERSIONS.iter().find(|v| text.len() <= v.room())?;
        let bits = v.interleave(&v.fill(text.as_bytes()));
        let mut base = Canvas::new(v.n);
        base.put_data(&bits);
        let tried = (0..8).map(|mask| base.masked(mask));
        let best = tried.min_by_key(Canvas::penalty)?;
        Some(Qr { size: best.size, dark: best.dark })
    }

    pub fn dark(&self, x: usize, y: usize) -> bool {
        self.dark[y * self.size + x]
    }
}

/// Версия кода уровня M: сколько в ней байт данных и как они поделены на блоки.
struct Version {
    n: usize,
    /// байт коррекции в каждом блоке
    ec: usize,
    /// блоков покороче и байт данных в каждом; остальные блоки на байт длиннее
    short: (usize, usize),
    long: usize,
}

const fn version(n: usize, ec: usize, short: (usize, usize), long: usize) -> Version {
    Version { n, ec, short, long }
}

/// ISO/IEC 18004, таблица 9.
const VERSIONS: [Version; 10] = [
    version(1, 10, (1, 16), 0),
    version(2, 16, (1, 28), 0),
    version(3, 26, (1, 44), 0),
    version(4, 18, (2, 32), 0),
    version(5, 24, (2, 43), 0),
    version(6, 16, (4, 27), 0),
    version(7, 18, (4, 31), 0),
    version(8, 22, (2, 38), 2),
    version(9, 22, (3, 36), 2),
    version(10, 26, (4, 43), 1),
];

impl Version {
    fn data(&self) -> usize {
        self.short.0 * self.short.1 + self.long * (self.short.1 + 1)
    }

    /// Счётчик длины: у первых девяти версий байт, дальше два.
    fn length_bits(&self) -> usize {
        if self.n < 10 { 8 } else { 16 }
    }

    /// Сколько байт текста поместится.
    fn room(&self) -> usize {
        (self.data() * 8 - 4 - self.length_bits()) / 8
    }

    /// Текст с заголовком и набивкой до полного объёма.
    fn fill(&self, text: &[u8]) -> Vec<u8> {
        let mut bits = Vec::new();
        let mut push = |value: usize, n: usize| bits.extend((0..n).rev().map(|i| value >> i & 1 == 1));
        push(0b0100, 4);
        push(text.len(), self.length_bits());
        text.iter().for_each(|b| push(usize::from(*b), 8));
        let full = self.data() * 8;
        bits.resize((bits.len() + 4).min(full).next_multiple_of(8), false);
        let mut out: Vec<u8> = bits.chunks(8).map(|c| c.iter().fold(0, |b, on| b << 1 | u8::from(*on))).collect();
        let pad = self.data() - out.len();
        out.extend([0xEC, 0x11].iter().cycle().take(pad));
        out
    }

    /// Блоки данных вперемешку, за ними так же байты коррекции. → биты в том порядке, в каком их кладут на поле.
    fn interleave(&self, data: &[u8]) -> Vec<bool> {
        let (short, len) = self.short;
        let (head, tail) = data.split_at(short * len);
        let blocks: Vec<&[u8]> = head.chunks(len).chain(tail.chunks(len + 1)).collect();
        let checks: Vec<Vec<u8>> = blocks.iter().map(|b| reed_solomon(b, self.ec)).collect();
        let mixed_data = (0..=len).flat_map(|i| blocks.iter().filter_map(move |b| b.get(i).copied()));
        let mixed_checks = (0..self.ec).flat_map(|i| checks.iter().map(move |c| c[i]));
        mixed_data.chain(mixed_checks).flat_map(|b| (0..8).rev().map(move |i| b >> i & 1 == 1)).collect()
    }
}

/// Умножение в GF(256) по модулю 0x11D.
fn times(mut a: u8, mut b: u8) -> u8 {
    let mut out = 0;
    while b > 0 {
        if b & 1 == 1 {
            out ^= a;
        }
        a = a << 1 ^ if a & 0x80 > 0 { 0x1D } else { 0 };
        b >>= 1;
    }
    out
}

/// n байт коррекции Рида — Соломона.
fn reed_solomon(data: &[u8], n: usize) -> Vec<u8> {
    // порождающий многочлен (x − 1)(x − 2)(x − 4)…, без старшего коэффициента
    let mut poly = vec![0; n];
    poly[n - 1] = 1;
    let mut root = 1;
    for _ in 0..n {
        for i in 0..n {
            poly[i] = times(poly[i], root) ^ poly.get(i + 1).copied().unwrap_or(0);
        }
        root = times(root, 2);
    }
    let mut rest = vec![0; n];
    for b in data {
        let lead = b ^ rest[0];
        rest.rotate_left(1);
        rest[n - 1] = 0;
        rest.iter_mut().zip(&poly).for_each(|(r, p)| *r ^= times(*p, lead));
    }
    rest
}

/// Поле, на котором собирается код.
#[derive(Clone)]
struct Canvas {
    size: usize,
    dark: Vec<bool>,
    /// служебные клетки: данные их обходят, маска не трогает
    fixed: Vec<bool>,
}

impl Canvas {
    /// Поле со всеми служебными узорами, кроме сведений о маске: место под них занято.
    fn new(version: usize) -> Canvas {
        let size = 17 + 4 * version;
        let mut c = Canvas { size, dark: vec![false; size * size], fixed: vec![false; size * size] };
        for i in 0..size {
            c.fix(i, 6, i % 2 == 0);
            c.fix(6, i, i % 2 == 0);
        }
        for (x, y) in [(3, 3), (size - 4, 3), (3, size - 4)] {
            c.finder(x as isize, y as isize);
        }
        let marks = align(version);
        for (i, x) in marks.iter().enumerate() {
            for (j, y) in marks.iter().enumerate() {
                // три угла заняты большими метками
                let corner = (i == 0 && j == 0) || (i == 0 && j + 1 == marks.len()) || (j == 0 && i + 1 == marks.len());
                if !corner {
                    c.square(*x as isize, *y as isize, 2, |d| d != 1);
                }
            }
        }
        c.format(0);
        if version >= 7 {
            let info = bch(version as u32, 12, 0x1F25);
            for i in 0..18 {
                let (a, b, on) = (size - 11 + i % 3, i / 3, info >> i & 1 == 1);
                c.fix(a, b, on);
                c.fix(b, a, on);
            }
        }
        c
    }

    fn fix(&mut self, x: usize, y: usize, dark: bool) {
        let i = y * self.size + x;
        (self.dark[i], self.fixed[i]) = (dark, true);
    }

    /// Квадрат с центром в (x, y): какой клетке быть тёмной, решает её расстояние до центра.
    fn square(&mut self, x: isize, y: isize, r: isize, dark: impl Fn(isize) -> bool) {
        let inside = |v: isize| (0..self.size as isize).contains(&v);
        let cells: Vec<_> = (-r..=r).flat_map(|dy| (-r..=r).map(move |dx| (x + dx, y + dy, dx.abs().max(dy.abs())))).filter(|(x, y, _)| inside(*x) && inside(*y)).collect();
        for (x, y, d) in cells {
            self.fix(x as usize, y as usize, dark(d));
        }
    }

    /// Большая метка угла со светлой каймой.
    fn finder(&mut self, x: isize, y: isize) {
        self.square(x, y, 4, |d| d != 2 && d != 4);
    }

    /// Уровень коррекции и маска, в двух местах.
    fn format(&mut self, mask: u32) {
        // уровень M — 00
        let info = bch(mask, 10, 0x537) ^ 0x5412;
        let n = self.size;
        for i in 0..15 {
            let on = info >> i & 1 == 1;
            let near = match i {
                0..=5 => (8, i),
                6 | 7 => (8, i + 1),
                8 => (7, 8),
                _ => (14 - i, 8),
            };
            let far = if i < 8 { (n - 1 - i, 8) } else { (8, n - 15 + i) };
            self.fix(near.0, near.1, on);
            self.fix(far.0, far.1, on);
        }
        self.fix(8, n - 8, true);
    }

    /// Разложить данные змейкой по две клетки, справа налево.
    fn put_data(&mut self, bits: &[bool]) {
        let mut bits = bits.iter();
        let n = self.size;
        let columns = (0..n).rev().step_by(2).map(|right| if right <= 6 { right.wrapping_sub(1) } else { right }).filter(|r| *r < n && *r > 0);
        for (k, right) in columns.enumerate() {
            for i in 0..n {
                let y = if k % 2 == 0 { n - 1 - i } else { i };
                for x in [right, right - 1] {
                    if !self.fixed[y * n + x] {
                        self.dark[y * n + x] = *bits.next().unwrap_or(&false);
                    }
                }
            }
        }
    }

    fn masked(&self, mask: u32) -> Canvas {
        let mut c = self.clone();
        for y in 0..c.size {
            for x in 0..c.size {
                let flip = match mask {
                    0 => (x + y) % 2 == 0,
                    1 => y % 2 == 0,
                    2 => x % 3 == 0,
                    3 => (x + y) % 3 == 0,
                    4 => (x / 3 + y / 2) % 2 == 0,
                    5 => x * y % 2 + x * y % 3 == 0,
                    6 => (x * y % 2 + x * y % 3) % 2 == 0,
                    _ => ((x + y) % 2 + x * y % 3) % 2 == 0,
                };
                let i = y * c.size + x;
                c.dark[i] ^= flip && !c.fixed[i];
            }
        }
        c.format(mask);
        c
    }

    /// Насколько код неудобен читалке: длинные полосы, пятна, узоры, похожие на метку угла, перекос по тону.
    fn penalty(&self) -> usize {
        let n = self.size;
        let at = |x: usize, y: usize| self.dark[y * n + x];
        let mut bad = 0;
        for line in 0..n {
            for across in [true, false] {
                let cells: Vec<bool> = (0..n).map(|i| if across { at(i, line) } else { at(line, i) }).collect();
                bad += cells.chunk_by(|a, b| a == b).filter(|run| run.len() >= 5).map(|run| run.len() - 2).sum::<usize>();
                const MARK: [bool; 7] = [true, false, true, true, true, false, true];
                let light = |from: usize, to: usize| (from..to).all(|i| !cells.get(i).copied().unwrap_or(false));
                bad += 40 * (0..=n - 7).filter(|&i| cells[i..i + 7] == MARK && (light(i + 7, i + 11) || light(i.saturating_sub(4), i))).count();
            }
        }
        let spots = (0..n - 1).flat_map(|y| (0..n - 1).map(move |x| (x, y)));
        bad += 3 * spots.filter(|&(x, y)| at(x, y) == at(x + 1, y) && at(x, y) == at(x, y + 1) && at(x, y) == at(x + 1, y + 1)).count();
        let dark = self.dark.iter().filter(|d| **d).count() * 100 / (n * n);
        bad + dark.abs_diff(50) / 5 * 10
    }
}

/// Где стоят малые метки: по этим координатам и по вертикали, и по горизонтали.
fn align(version: usize) -> Vec<usize> {
    match version {
        1 => Vec::new(),
        2..=6 => vec![6, 4 * version + 10],
        _ => vec![6, 2 * version + 8, 4 * version + 10],
    }
}

/// Значение с проверочными битами БЧХ.
fn bch(value: u32, check: u32, poly: u32) -> u32 {
    let mut rest = value << check;
    while rest >> check > 0 {
        rest ^= poly << (rest.ilog2() - check);
    }
    value << check | rest
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Клетки служебных узоров и данных — из стандарта.
    #[test]
    fn tables_add_up() {
        for v in &VERSIONS {
            let c = Canvas::new(v.n);
            let free = c.fixed.iter().filter(|f| !**f).count();
            let blocks = v.short.0 + v.long;
            assert_eq!(free / 8, v.data() + blocks * v.ec, "версия {}", v.n);
        }
        let rooms: Vec<usize> = VERSIONS.iter().map(Version::room).collect();
        assert_eq!(rooms, [14, 26, 42, 62, 84, 106, 122, 152, 180, 213]);
        assert_eq!((align(2), align(7), align(10)), (vec![6, 18], vec![6, 22, 38], vec![6, 28, 50]));
    }

    /// Примеры из приложений стандарта.
    #[test]
    fn check_codes_match_the_standard() {
        let data = [0x10, 0x20, 0x0C, 0x56, 0x61, 0x80, 0xEC, 0x11, 0xEC, 0x11, 0xEC, 0x11, 0xEC, 0x11, 0xEC, 0x11];
        assert_eq!(reed_solomon(&data, 10), [0xA5, 0x24, 0xD4, 0xC1, 0xED, 0x36, 0xC7, 0x87, 0x2C, 0x55]);
        assert_eq!(bch(0b00101, 10, 0x537) ^ 0x5412, 0b100_0000_1100_1110);
        assert_eq!(bch(7, 12, 0x1F25), 0b00_0111_1100_1001_0100);
    }

    #[test]
    fn size_grows_with_the_text_until_it_does_not_fit() {
        let size = |n: usize| Qr::new(&"a".repeat(n)).map(|q| q.size);
        assert_eq!([0, 14, 15, 106, 107, 213, 214].map(size), [Some(21), Some(21), Some(25), Some(41), Some(45), Some(57), None]);
    }

    /// Написать коды для сторонней читалки: PIPO_QR="папка" cargo test -- --ignored qr_files. В папке lines.txt с
    /// текстами построчно, рядом появятся 0.txt, 1.txt… — рисунок из нулей и единиц.
    #[test]
    #[ignore]
    fn qr_files() {
        let dir = std::path::PathBuf::from(std::env::var("PIPO_QR").expect("PIPO_QR"));
        for (i, text) in std::fs::read_to_string(dir.join("lines.txt")).unwrap().lines().enumerate() {
            let q = Qr::new(text).expect("не помещается");
            let rows: String = (0..q.size).map(|y| (0..q.size).map(|x| if q.dark(x, y) { '1' } else { '0' }).chain(['\n']).collect::<String>()).collect();
            std::fs::write(dir.join(format!("{i}.txt")), rows).unwrap();
        }
    }
}

//! Родословная поиска стратегий: кто от кого произошёл, кто выжил и что поменялось на каждом шаге.
//! Строится из вариантов поиска заново, на диске лежат только места родителей. Рисует её pages::lineage.

use std::collections::{BTreeSet, HashMap};

use super::evolve::{halves, is_hex_blob, ranked, Cand, Genome, Grader, Parents, Score, Step, CROSSING, GENES, IMPORT, MUTATION, POP, RANDOM};
use super::scan::py_round_int;

/// Откуда взялся вариант. Числа — места родителей среди вариантов.
#[derive(Debug, Clone, PartialEq)]
pub enum Birth {
    /// готовая стратегия с таким именем
    Ready(String),
    /// из кода друга с такой подписью
    Friend(String),
    Random,
    Mutation(usize),
    /// фейки от первого, разрез от второго
    Crossing(usize, usize),
    /// потомок, чьих родителей здесь нет
    Orphan,
}

impl Birth {
    fn from(parents: Parents) -> Birth {
        let [fakes, cut] = parents;
        if fakes == cut {
            Birth::Mutation(fakes)
        } else {
            Birth::Crossing(fakes, cut)
        }
    }

    /// Кто дал фейки и кто разрез.
    fn donors(&self) -> Option<Parents> {
        match *self {
            Birth::Mutation(p) => Some([p, p]),
            Birth::Crossing(fakes, cut) => Some([fakes, cut]),
            _ => None,
        }
    }
}

/// Вариант на дереве.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub genome: Genome,
    pub birth: Birth,
    pub born: u32,
    /// None — ещё не проверен
    pub score: Option<Score>,
    /// winws2 с такими аргументами не запустился
    pub refused: bool,
    pub evals: usize,
    /// задержка соединения; None — не открылось ничего
    pub ms: Option<u64>,
    /// место среди проверенных, 0 — лучший
    pub place: usize,
    /// поколение, после которого вылетел из круга родителей (по нынешним баллам, см. cull); None — ещё в нём
    pub out: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Tree {
    /// в порядке появления: родители всегда раньше детей
    pub nodes: Vec<Node>,
    /// сколько целей закрыто без запрета: столько надо открыть
    pub goal: usize,
    pub generation: u32,
    /// кого проверяют прямо сейчас
    pub testing: Option<usize>,
    /// родителей записывали не всегда: недостающие найдены по генам
    pub guessed: bool,
}

/// Строка родословной.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub node: usize,
    /// дорожка, на которой стоит вариант
    pub lane: usize,
    pub links: Vec<Link>,
}

/// Линия от родителя: идёт вниз по своей дорожке и у потомка сворачивает к нему.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Link {
    pub parent: usize,
    pub lane: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mark {
    Kept,
    New,
    Gone,
}

/// Часть стратегии словами: первый фейк, второй или разрез.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Part {
    pub words: Vec<(String, Mark)>,
    /// досталась от второго родителя
    pub second: bool,
    /// шаг winws2, как он есть
    pub raw: String,
}

impl Tree {
    pub fn grow(pool: &[(String, Cand)], grader: &Grader, generation: u32) -> Tree {
        let birth = |i: usize, c: &Cand| match (c.from, c.origin.as_str()) {
            (Some(from), _) if from.iter().all(|&p| p < i) => Birth::from(from),
            (_, MUTATION | CROSSING) => Birth::Orphan,
            (_, RANDOM) => Birth::Random,
            (_, name) => name.strip_prefix(IMPORT).map_or_else(|| Birth::Ready(name.into()), |note| Birth::Friend(note.into())),
        };
        let node = |(i, (_, c)): (usize, &(String, Cand))| Node {
            genome: c.genome.clone(),
            birth: birth(i, c),
            born: c.born,
            score: None,
            refused: c.invalid,
            evals: c.evals.len(),
            ms: c.delay().map(py_round_int).filter(|ms| *ms > 0),
            place: usize::MAX,
            out: None,
        };
        let mut nodes: Vec<Node> = pool.iter().enumerate().map(node).collect();
        for (place, (score, i)) in ranked(pool, grader).into_iter().enumerate() {
            nodes[i].score = Some(score);
            nodes[i].place = place;
        }
        let guessed = adopt(&mut nodes, pool);
        cull(&mut nodes);
        Tree { nodes, goal: grader.blocked().len(), generation, testing: None, guessed }
    }

    pub fn best(&self) -> Option<usize> {
        self.nodes.iter().position(|n| n.place == 0 && !n.refused)
    }

    /// Был ли вариант среди родителей после поколения gen.
    pub fn alive(&self, i: usize, gen: u32) -> bool {
        let n = &self.nodes[i];
        n.score.is_some() && n.born <= gen && n.out.is_none_or(|o| o > gen)
    }

    /// Родители: сначала главный, чью линию потомок продолжает (младший, а из ровесников лучший), потом второй.
    pub fn parents(&self, i: usize) -> (Option<usize>, Option<usize>) {
        let rank = |p: usize| (self.nodes[p].born, std::cmp::Reverse(self.nodes[p].place));
        match self.nodes[i].birth {
            Birth::Mutation(p) => (Some(p), None),
            Birth::Crossing(a, b) if rank(a) > rank(b) => (Some(a), Some(b)),
            Birth::Crossing(a, b) => (Some(b), Some(a)),
            _ => (None, None),
        }
    }

    /// Живые ветви: кто сейчас среди родителей и все их предки.
    pub fn living(&self) -> Vec<bool> {
        let mut living: Vec<bool> = (0..self.nodes.len()).map(|i| self.alive(i, u32::MAX)).collect();
        for i in (0..living.len()).rev() {
            if living[i] {
                self.nodes[i].birth.donors().into_iter().flatten().for_each(|p| living[p] = true);
            }
        }
        living
    }

    /// Предки варианта не дальше depth колен и он сам, от старших к младшим, разложенные по дорожкам.
    pub fn line(&self, i: usize, depth: usize) -> Vec<Row> {
        let mut kin = BTreeSet::from([i]);
        let mut last = vec![i];
        for _ in 0..depth {
            let older = last.iter().flat_map(|&n| <[Option<usize>; 2]>::from(self.parents(n))).flatten();
            last = older.filter(|p| !kin.contains(p)).collect::<BTreeSet<_>>().into_iter().collect();
            if last.is_empty() {
                break;
            }
            kin.extend(&last);
        }
        // идём от потомка к предкам: каждая дорожка ждёт, когда встретится её вариант
        let mut lanes = vec![Some(i)];
        let mut rows = Vec::new();
        for &node in kin.iter().rev() {
            let lane = lanes.iter().position(|l| *l == Some(node)).unwrap_or(0);
            lanes.iter_mut().filter(|l| **l == Some(node)).for_each(|l| *l = None);
            let (main, second) = self.parents(node);
            let mut links = Vec::new();
            if let Some(parent) = main.filter(|p| kin.contains(p)) {
                lanes[lane] = Some(parent);
                links.push(Link { parent, lane });
            }
            if let Some(parent) = second.filter(|p| kin.contains(p)) {
                let at = |who| lanes.iter().position(|l| *l == who);
                let lane = at(Some(parent)).or_else(|| at(None)).unwrap_or(lanes.len());
                lanes.resize(lanes.len().max(lane + 1), None);
                lanes[lane] = Some(parent);
                links.push(Link { parent, lane });
            }
            rows.push(Row { node, lane, links });
        }
        rows.reverse();
        rows
    }

    /// Фейки и разрез варианта с пометкой, что поменялось по сравнению с тем родителем, от которого они достались.
    pub fn parts(&self, i: usize) -> [Part; 3] {
        let genome = |i: usize| halves(&self.nodes[i].genome);
        let (fakes, cut) = genome(i);
        let donors = self.nodes[i].birth.donors();
        let (old_fakes, old_cut) = donors.map_or(Default::default(), |[f, c]| (genome(f).0, genome(c).1));
        let second = |half: usize| donors.is_some_and(|d| self.parents(i).1 == Some(d[half]));
        let [a, b] = pair_fakes(old_fakes, fakes);
        let of = |(old, new), half| {
            let part = Part::new(old, new);
            // целиком новое придумала мутация, от второго родителя тут ничего нет
            let made_up = !part.words.is_empty() && part.words.iter().all(|(_, mark)| *mark == Mark::New);
            Part { second: second(half) && !made_up, ..part }
        };
        [of(a, 0), of(b, 0), of((old_cut.first(), cut.first()), 1)]
    }

    /// То же без сравнения с родителями.
    pub fn genes(&self, i: usize) -> [Part; 3] {
        let (fakes, cut) = halves(&self.nodes[i].genome);
        [fakes.first(), fakes.get(1), cut.first()].map(|step| Part::new(step, step))
    }
}

impl Part {
    fn new(old: Option<&Step>, new: Option<&Step>) -> Part {
        Part { words: changes(old, new), second: false, raw: new.or(old).map(|s| s.to_string()).unwrap_or_default() }
    }
}

/// Отбор: после каждого поколения в круге родителей остаются POP лучших. Баллы известны только нынешние, а по ходу
/// поиска они менялись, и слабый теперь вариант мог успеть побыть сильным. Дал потомков — до них дожил; перепроверяли —
/// тоже: перепроверяют только лучших и не чаще раза в поколение.
fn cull(nodes: &mut [Node]) {
    let mut circle = BTreeSet::new();
    for i in 0..nodes.len() {
        let gen = nodes[i].born;
        if nodes[i].refused {
            nodes[i].out = Some(gen);
        } else if nodes[i].score.is_some() {
            circle.insert((nodes[i].place, i));
        }
        if nodes.get(i + 1).is_none_or(|next| next.born != gen) {
            while circle.len() > POP {
                let (_, loser) = circle.pop_last().unwrap();
                nodes[loser].out = Some(gen);
            }
        }
    }
    for i in 0..nodes.len() {
        let born = nodes[i].born;
        let checked = born + (nodes[i].evals as u32).saturating_sub(1);
        nodes[i].out = nodes[i].out.map(|out| out.max(checked));
        for p in nodes[i].birth.donors().into_iter().flatten() {
            nodes[p].out = nodes[p].out.map(|out| out.max(born));
        }
    }
}

// ---------- родители по генам ----------

/// Поменялся ровно один ген шага; seqovl и его узор меняются вместе.
fn one_gene_apart(a: &Step, b: &Step) -> bool {
    let mut changed = GENES.iter().filter(|g| a.get(g) != b.get(g));
    let first_three = (changed.next(), changed.next(), changed.next());
    let one = matches!(first_three, (Some(_), None, _) | (Some(&"seqovl"), Some(&"seqovl_pattern"), None));
    one && a.func == b.func && a.extra == b.extra
}

/// Далеко ли фейки потомка от родительских: 0 — те же, 1 — поменялся ген, 2 — фейк добавлен или убран.
/// None — одной мутацией не получить.
fn fakes_gap(old: &[Step], new: &[Step]) -> Option<u32> {
    if old.len() == new.len() {
        let mut differ = old.iter().zip(new).filter(|(a, b)| a != b);
        return match (differ.next(), differ.next()) {
            (None, _) => Some(0),
            (Some((a, b)), None) if one_gene_apart(a, b) => Some(1),
            _ => None,
        };
    }
    let (short, long) = if old.len() < new.len() { (old, new) } else { (new, old) };
    let without = |i: usize| long[..i].iter().chain(&long[i + 1..]);
    (long.len() == short.len() + 1 && (0..long.len()).any(|i| without(i).eq(short))).then_some(2)
}

/// То же для разрезателя; его мутация меняет и целиком.
fn cut_gap(old: &[Step], new: &[Step]) -> Option<u32> {
    Some(match (old.first(), new.first()) {
        (a, b) if a == b => 0,
        (Some(a), Some(b)) if one_gene_apart(a, b) => 1,
        _ => 2,
    })
}

/// Прежние выпуски родителей не записывали. Потомок отличается от них не больше чем на одну мутацию, значит хотя бы
/// одна половина досталась ему целой. Из подходящих берём лучшего: его и выбирали чаще всех.
/// Возвращает, пришлось ли кого-нибудь искать.
fn adopt(nodes: &mut [Node], pool: &[(String, Cand)]) -> bool {
    let orphans: Vec<usize> = (0..nodes.len()).filter(|&i| nodes[i].birth == Birth::Orphan && nodes[i].born > 0).collect();
    if orphans.is_empty() {
        return false;
    }
    let half = |i: usize| halves(&pool[i].1.genome);
    let (mut with_fakes, mut with_cut) = (HashMap::<&[Step], Vec<usize>>::new(), HashMap::<&[Step], Vec<usize>>::new());
    for i in (0..nodes.len()).filter(|&i| nodes[i].evals > 0) {
        let (fakes, cut) = half(i);
        with_fakes.entry(fakes).or_default().push(i);
        with_cut.entry(cut).or_default().push(i);
    }
    let mut found = false;
    for i in orphans {
        let (fakes, cut) = half(i);
        let older = |p: &usize| nodes[*p].born < nodes[i].born;
        // ближайший по генам, а из одинаково близких — лучший
        let nearest = |who: &mut dyn Iterator<Item = usize>, gap: &dyn Fn(usize) -> Option<u32>| {
            who.filter(older).filter_map(|p| Some(((gap(p)?, nodes[p].place), p))).min().map(|(_, p)| p)
        };
        let of_fakes = |p: usize| fakes_gap(half(p).0, fakes);
        let of_cut = |p: usize| cut_gap(half(p).1, cut);
        let same = |half: Option<&Vec<usize>>| half.cloned().unwrap_or_default().into_iter();
        let (mut same_fakes, mut same_cut) = (same(with_fakes.get(fakes)), same(with_cut.get(cut)));
        let parents = if pool[i].1.origin == MUTATION {
            let both = |p: usize| Some(of_fakes(p)? + of_cut(p)?);
            nearest(&mut same_fakes.chain(same_cut), &both).map(|p| [p, p])
        } else {
            match (nearest(&mut same_fakes, &of_fakes), nearest(&mut same_cut, &of_cut)) {
                (Some(a), Some(b)) => Some([a, b]),
                (Some(a), None) => nearest(&mut (0..i), &of_cut).map(|b| [a, b]),
                (None, Some(b)) => nearest(&mut (0..i), &of_fakes).map(|a| [a, b]),
                (None, None) => None,
            }
        };
        if let Some(parents) = parents {
            nodes[i].birth = Birth::from(parents);
            found = true;
        }
    }
    found
}

// ---------- гены словами ----------

/// Какой фейк потомка из какого родительского вышел. Лишний родительский занимает свободное место.
fn pair_fakes<'a>(old: &'a [Step], new: &'a [Step]) -> [(Option<&'a Step>, Option<&'a Step>); 2] {
    let mut left: Vec<Option<&Step>> = old.iter().map(Some).collect();
    let mut out = [(None, None); 2];
    for (slot, step) in out.iter_mut().zip(new) {
        slot.1 = Some(step);
        slot.0 = left.iter_mut().find(|o| **o == Some(step)).and_then(Option::take);
    }
    for (i, slot) in out.iter_mut().enumerate() {
        let same_count = old.len() == new.len();
        if slot.0.is_none() && (slot.1.is_none() || same_count) {
            let own = if same_count { left.get_mut(i) } else { left.iter_mut().find(|o| o.is_some()) };
            slot.0 = own.and_then(Option::take);
        }
    }
    out
}

/// Порядок, в котором гены читаются вслух.
const ALOUD: [&str; 10] = ["func", "blob", "repeats", "pos", "host", "midhost", "fool", "tls_mod", "seqovl", "seqovl_pattern"];

fn changes(old: Option<&Step>, new: Option<&Step>) -> Vec<(String, Mark)> {
    // сменился сам приём: сравнивать гены не с чем
    let old = old.filter(|o| new.is_none_or(|n| n.func == o.func));
    let mut out: Vec<(String, Mark)> = Vec::new();
    for gene in ALOUD {
        let value = |s: Option<&Step>| s.map(|s| if gene == "func" { s.func.clone() } else { s.get(gene).to_string() });
        let (was, now) = (value(old), value(new));
        let [mut was_text, mut now_text] = [(old, &was), (new, &now)].map(|(s, v)| s.zip(v.as_deref()).and_then(|(s, v)| aloud(&s.func, gene, v)));
        if out.is_empty() || (gene == "fool" && new.or(old).is_some_and(|s| s.func == "fake")) || gene == "repeats" || gene == "seqovl_pattern" {
            // продолжает сказанное
        } else if was_text.is_some() || now_text.is_some() {
            out.last_mut().unwrap().0.push(',');
        }
        if was == now {
            out.extend(now_text.map(|t| (t, Mark::Kept)));
            continue;
        }
        if was_text.is_some() && was_text == now_text {
            // словами одно и то же — отличие видно только в самих значениях
            for (text, value) in [(&mut was_text, &was), (&mut now_text, &now)] {
                *text = text.take().zip(value.as_deref()).map(|(t, v)| format!("{t} ({})", v.rsplit('=').next().unwrap_or(v)));
            }
        }
        out.extend(was_text.map(|t| (t, Mark::Gone)));
        out.extend(now_text.map(|t| (t, Mark::New)));
    }
    out
}

/// Ген словами; None — говорить нечего.
fn aloud(func: &str, gene: &str, v: &str) -> Option<String> {
    let host = |h: &str| h.trim_start_matches("www.").to_string();
    Some(match gene {
        "func" => match v {
            "multidisorder" => "в обратном порядке",
            "fakedsplit" => "с фейками между частями",
            "fakeddisorder" => "в обратном порядке с фейками",
            "hostfakesplit" => "с подменой имени сайта",
            _ => return None,
        }
        .into(),
        // без pos winws2 режет после второго байта, а подмене имени место не нужно
        "pos" if func != "fake" && func != "hostfakesplit" => places(if v.is_empty() { "2" } else { v }),
        _ if v.is_empty() || (gene == "repeats" && v == "1") => return None,
        "blob" | "seqovl_pattern" => blob(v),
        "repeats" => format!("×{v}"),
        "host" => format!("под видом {}", host(v)),
        "midhost" => format!("и разрез {}", places(v)),
        "seqovl" => format!("нахлёст {v}"),
        "fool" => match v.split('=').next().unwrap_or(v) {
            "tcp_md5" => "с подписью MD5".into(),
            "tcp_seq" => "с чужим номером".into(),
            "tcp_ack" => "с чужим подтверждением".into(),
            "tcp_ts" => "со старой меткой времени".into(),
            "badsum" => "с битой суммой".into(),
            "ip_ttl" | "ip_autottl" => "не долетит до сайта".into(),
            _ => v.into(),
        },
        "tls_mod" => match v.split(',').find_map(|m| m.strip_prefix("sni=")) {
            Some(name) => format!("под видом {}", host(name)),
            None if v.contains("rndsni") => "со случайным именем сайта".into(),
            None => "со случайными полями".into(),
        },
        _ => return None,
    })
}

/// Чьё приветствие в фейке: «tls_steam_chat» → «Steam chat».
fn blob(name: &str) -> String {
    match name {
        "fake_default_tls" => "обычный TLS".into(),
        "tls_4pda" => "4PDA".into(),
        "tls_onetrust" => "OneTrust".into(),
        "tls_teamspeak" => "TeamSpeak".into(),
        _ if is_hex_blob(name) && name[4..].bytes().all(|c| c == b'0') => "нули".into(),
        _ if is_hex_blob(name) => format!("байты {}", name[4..].chars().take(8).collect::<String>()),
        _ => {
            let word = name.strip_prefix("tls_").unwrap_or(name).replace('_', " ");
            let split = word.find(|c: char| c.is_ascii_digit()).filter(|&i| i > 0).unwrap_or(word.len());
            let (word, number) = word.split_at(split);
            let word = if word.starts_with("stun") {
                word.to_uppercase()
            } else {
                word.chars().take(1).flat_map(char::to_uppercase).chain(word.chars().skip(1)).collect()
            };
            format!("{word} {number}").trim_end().to_string()
        }
    }
}

/// Где режут пакет: «2,midsld» → «после 2-го байта и посередине имени».
fn places(pos: &str) -> String {
    let place = |p: &str| match p {
        "host" => "перед именем сайта".to_string(),
        "midsld" => "посередине имени".to_string(),
        "sniext+1" => "в начале SNI".to_string(),
        _ if p.bytes().all(|c| c.is_ascii_digit()) => format!("после {p}-го байта"),
        _ => match p.strip_prefix("host+") {
            Some(n) => format!("после {n}-й буквы имени"),
            None => format!("у {p}"),
        },
    };
    let all: Vec<&str> = pos.split(',').collect();
    match all[..] {
        [one] => place(one),
        [a, b] => format!("{} и {}", place(a), place(b)),
        _ => format!("в {} местах", all.len()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::evolve::parse_step;

    const GOAL: usize = 10;

    /// Вариант, который открывает opens целей из GOAL.
    fn cand(steps: &str, opens: usize, origin: &str, born: u32, from: Option<Parents>) -> (String, Cand) {
        let genome: Genome = steps.split(" → ").map(|s| parse_step(s).unwrap()).collect();
        let eval = (0..GOAL).map(|t| if t < opens { 1.0 } else { 0.0 }).collect();
        (steps.into(), Cand { evals: vec![eval], ms: vec![100], from, ..Cand::new(genome, origin, born) })
    }

    fn grow(pool: &[(String, Cand)]) -> Tree {
        let grader = Grader::of(vec![0.0; GOAL], pool);
        Tree::grow(pool, &grader, pool.iter().map(|(_, c)| c.born).max().unwrap_or(0))
    }

    /// Слова части: «=» осталось, «+» новое, «-» ушло.
    fn read(p: &Part) -> String {
        let word = |(t, m): &(String, Mark)| format!("{}{t}", match m { Mark::Kept => "=", Mark::New => "+", Mark::Gone => "-" });
        p.words.iter().map(word).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn only_the_best_stay_parents() {
        let seed = |i: usize| cand(&format!("fake:blob=stun:repeats={i}"), i.min(9), "general", 0, None);
        let mut pool: Vec<_> = (2..22).map(seed).collect();
        let t = grow(&pool);
        assert_eq!((0..20).filter(|&i| t.alive(i, 0)).count(), POP);
        // слабейшие четверо не прошли сразу
        assert!((0..4).all(|i| t.nodes[i].out == Some(0)), "{:?}", t.nodes.iter().map(|n| n.out).collect::<Vec<_>>());
        pool.push(cand("multisplit:pos=1", GOAL, "мутация", 1, Some([19, 19])));
        pool.push(cand("multisplit:pos=2", 0, "мутация", 1, Some([19, 19])));
        let t = grow(&pool);
        assert_eq!(t.best(), Some(20));
        assert!(t.alive(4, 0) && !t.alive(4, 1), "новый лучший вытеснил последнего");
        assert_eq!(t.nodes[4].out, Some(1));
        assert_eq!(t.nodes[21].out, Some(1), "слабый потомок отсеялся сразу");
        assert!(!t.alive(20, 0), "ещё не родился");
        // ветвь слабейшего из готовых не оборвалась: от него родился живой
        pool.push(cand("multisplit:pos=3", GOAL, "мутация", 2, Some([0, 0])));
        let t = grow(&pool);
        let living = t.living();
        assert!(living[0] && !living[1] && living[22], "{living:?}");
        assert_eq!(living.iter().filter(|k| **k).count(), POP + 1);
        assert_eq!((t.nodes[0].out, t.nodes[1].out), (Some(2), Some(0)), "раз дал потомка во втором поколении, до него дожил");
        // открыл много, а две перепроверки этого не подтвердили: два поколения он всё же был среди лучших
        pool[3].1.evals = vec![vec![1.0; GOAL], vec![0.0; GOAL], vec![0.0; GOAL]];
        assert_eq!(grow(&pool).nodes[3].out, Some(2));
    }

    #[test]
    fn refused_and_untested_variants_are_not_the_best() {
        let mut refused = cand("multisplit:pos=1", 0, "general", 0, None);
        refused.1.evals.clear();
        refused.1.invalid = true;
        let mut waiting = cand("multisplit:pos=2", 0, "general", 0, None);
        waiting.1.evals.clear();
        let t = grow(&[refused, waiting]);
        assert_eq!(t.best(), None);
        assert!(t.nodes[0].refused && !t.nodes[1].refused);
        assert!(!t.alive(0, 0), "такой родителем не станет, даже если других мало");
        assert_eq!((t.nodes[1].score, t.alive(1, 0)), (None, false));
        assert_eq!(Tree::default().best(), None);
    }

    #[test]
    fn old_search_finds_parents_by_genes() {
        let pool = [
            cand("fake:blob=stun:repeats=6:tcp_md5 → multisplit:pos=2", 5, "general (A)", 0, None),
            cand("fake:blob=tls_google:repeats=6:badsum → multidisorder:pos=1", 6, "general (B)", 0, None),
            cand("fake:blob=stun:repeats=8:tcp_md5 → multisplit:pos=2", 7, "мутация", 1, None),
            cand("fake:blob=stun:repeats=6:tcp_md5 → multidisorder:pos=1", 7, "скрещивание", 1, None),
            // фейки от четвёртого варианта, разрез от третьего и заодно изменённый
            cand("fake:blob=stun:repeats=6:tcp_md5 → multisplit:pos=3", 8, "скрещивание", 2, None),
            cand("fake:blob=stun:repeats=8:tcp_md5", 8, "мутация", 2, None),
            cand("fake:blob=tls_firpo:repeats=1:tcp_ts=1 → fakedsplit:pos=1", 8, "мутация", 2, None),
            cand("hostfakesplit:host=ya.ru", 1, "случайная", 2, None),
        ];
        let t = grow(&pool);
        let birth: Vec<_> = t.nodes.iter().map(|n| n.birth.clone()).collect();
        use Birth::*;
        assert_eq!(birth[1..], [Ready("general (B)".into()), Mutation(0), Crossing(0, 1), Crossing(3, 2), Mutation(2), Orphan, Random]);
        assert!(t.guessed);
        // записанных родителей не пересматриваем
        let known = [pool[0].clone(), pool[1].clone(), cand("multisplit:pos=2", 3, "мутация", 1, Some([1, 1]))];
        let t = grow(&known);
        assert_eq!((&t.nodes[2].birth, t.guessed), (&Mutation(1), false));
    }

    #[test]
    fn line_lists_ancestors_first_and_gives_each_branch_a_lane() {
        let v = |n: usize, born, from| cand(&format!("multisplit:pos=2:seqovl={n}"), 5, "x", born, from);
        let pool = [
            v(1, 0, None),
            v(2, 0, None),
            v(3, 0, None), // ничей предок
            v(4, 1, Some([0, 1])),
            v(5, 2, Some([3, 3])),
            v(6, 3, Some([1, 4])),
        ];
        let t = grow(&pool);
        let rows = t.line(5, usize::MAX);
        assert_eq!(rows.iter().map(|r| (r.node, r.lane)).collect::<Vec<_>>(), [(0, 0), (1, 1), (3, 0), (4, 0), (5, 0)]);
        // главный родитель — младший, второй подходит сбоку; общий предок обоих детей стоит на одной дорожке
        assert_eq!(rows[4].links, [Link { parent: 4, lane: 0 }, Link { parent: 1, lane: 1 }]);
        assert_eq!(rows[2].links, [Link { parent: 0, lane: 0 }, Link { parent: 1, lane: 1 }]);
        let near = t.line(5, 1);
        assert_eq!(near.iter().map(|r| r.node).collect::<Vec<_>>(), [1, 4, 5]);
        assert!(near[0].links.is_empty() && near[1].links.is_empty());
        assert_eq!(t.line(2, usize::MAX), [Row { node: 2, lane: 0, links: vec![] }]);
    }

    #[test]
    fn parts_show_what_came_from_whom_and_what_mutated() {
        let pool = [
            cand("fake:blob=stun:repeats=6:tcp_ts=-600000 → fake:blob=tls_sferum:repeats=6 → multisplit:pos=2:seqovl=661:seqovl_pattern=tls_sferum", 5, "general (A)", 0, None),
            cand("fake:blob=tls_google:tcp_seq=2 → multidisorder:pos=1,midsld", 5, "general (B)", 0, None),
            // мутация: другое число повторов, второй фейк ушёл
            cand("fake:blob=stun:repeats=4:tcp_ts=-600000 → fake:blob=tls_sferum:repeats=6 → multisplit:pos=2:seqovl=661:seqovl_pattern=tls_sferum", 6, "мутация", 1, Some([0, 0])),
            cand("fake:blob=tls_sferum:repeats=6 → multisplit:pos=2:seqovl=661:seqovl_pattern=tls_sferum", 6, "мутация", 1, Some([0, 0])),
            // фейки от старшего, разрез от младшего, у разреза новый узор
            cand("fake:blob=tls_google:tcp_seq=2 → multisplit:pos=2:seqovl=661:seqovl_pattern=stun2", 7, "скрещивание", 2, Some([1, 3])),
            cand("fake:blob=tls_google:tcp_seq=-10000", 7, "скрещивание", 3, Some([4, 1])),
        ];
        let t = grow(&pool);
        let parts = |i: usize| t.parts(i).map(|p| (read(&p), p.second));
        assert_eq!(parts(0), [
            ("+STUN +×6 +со старой меткой времени".into(), false),
            ("+Sferum +×6".into(), false),
            ("+после 2-го байта, +нахлёст 661 +Sferum".into(), false),
        ]);
        assert_eq!(parts(2)[0].0, "=STUN -×6 +×4 =со старой меткой времени");
        assert_eq!(parts(2)[1].0, "=Sferum =×6");
        // уцелевший фейк встал первым, ушедший виден на освободившемся месте
        assert_eq!([&parts(3)[0].0, &parts(3)[1].0], ["=Sferum =×6", "-STUN -×6 -со старой меткой времени"]);
        assert_eq!(parts(4), [
            ("=Google =с чужим номером".into(), true),
            (String::new(), true),
            ("=после 2-го байта, =нахлёст 661 -Sferum +STUN 2".into(), false),
        ]);
        // словами номера одинаковы — показаны сами значения; у второго родителя разрез был, а здесь его нет
        assert_eq!(parts(5)[0], ("=Google -с чужим номером (2) +с чужим номером (-10000)".into(), false));
        assert_eq!(parts(5)[2], ("-в обратном порядке, -после 1-го байта и посередине имени".into(), true));
        assert_eq!(t.parts(5)[0].raw, "fake:blob=tls_google:tcp_seq=-10000");
        // фейки обоих родителей пропали, вместо них мутация придумала свой: второму родителю он не обязан ничем
        let made_up = [pool[1].clone(), cand("multisplit:pos=3", 5, "general", 1, None), cand("fake:blob=stun → multidisorder:pos=1,midsld", 5, "скрещивание", 2, Some([1, 0]))];
        assert_eq!(grow(&made_up).parts(2).map(|p| p.second), [false, false, true]);
        // без сравнения: ни ушедшего, ни нового
        assert_eq!(t.genes(5).map(|p| (read(&p), p.second)), [("=Google =с чужим номером".into(), false), (String::new(), false), (String::new(), false)]);
    }

    /// Настоящий поиск: PIPO_DATA_DIR=… cargo test -- --ignored --nocapture live_line
    #[test]
    #[ignore]
    fn live_line() {
        let started = std::time::Instant::now();
        let st = crate::core::evolve::load_state().expect("нет evolve-state.json");
        let t = crate::core::evolve::last_of(&st).unwrap().tree;
        let children = t.nodes.iter().filter(|n| n.born > 0).count();
        let known = t.nodes.iter().filter(|n| n.birth.donors().is_some()).count();
        eprintln!("{:?}: вариантов {}, потомков {children}, с родителями {known}", started.elapsed(), t.nodes.len());
        for r in t.line(t.best().unwrap(), usize::MAX) {
            let n = &t.nodes[r.node];
            let parts = t.parts(r.node).map(|p| format!("{}{}", if p.second { "○ " } else { "" }, read(&p)));
            let opens = n.score.map(|s| (s.fixed, s.broke));
            eprintln!("{:w$}● №{} пок. {} {:?} {opens:?}: {}", "", r.node + 1, n.born, n.birth, parts.join(" | "), w = r.lane * 2);
        }
    }

    #[test]
    fn genes_are_read_aloud() {
        let say = |s: &str| changes(None, parse_step(s).as_ref()).into_iter().map(|(t, _)| t).collect::<Vec<_>>().join(" ");
        assert_eq!(say("fake:blob=hex_00000000:tls_mod=rnd,dupsid,sni=www.google.com"), "нули, под видом google.com");
        assert_eq!(say("fake:blob=hex_0f0e:tls_mod=rndsni"), "байты 0f0e, со случайным именем сайта");
        assert_eq!(say("fake:blob=fake_default_tls:ip_autottl=-1,3-20:tls_mod=rnd"), "обычный TLS не долетит до сайта, со случайными полями");
        assert_eq!(say("fake:blob=tls_steam_chat:repeats=1:badsum"), "Steam chat с битой суммой");
        assert_eq!(say("multisplit"), "после 2-го байта");
        assert_eq!(say("multisplit:pos=1,sniext+1,host+1,midsld"), "в 4 местах");
        assert_eq!(say("fakedsplit:pos=host+1:repeats=4:tcp_md5"), "с фейками между частями ×4, после 1-й буквы имени, с подписью MD5");
        assert_eq!(say("hostfakesplit:host=vk.com:midhost=midsld"), "с подменой имени сайта, под видом vk.com, и разрез посередине имени");
        assert_eq!(say("multisplit:pos=endhost-1"), "у endhost-1");
    }
}

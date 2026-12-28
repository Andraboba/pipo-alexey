//! Перенос на другой компьютер одним файлом: правила «Сплита», игры, найденные стратегии и настройки.
//!
//! Файл мог прислать кто угодно, поэтому всё из него проверяется заново. Стратегии лежат в нём шагами, а не готовым .bat:
//! winws2 работает с правами системы, и чужой .bat запустил бы что угодно.

use std::path::Path;

use serde::{Deserialize, Serialize};

use super::split::{self, Fetch, Game, Merged, Rule};
use super::zapret::{self, GameFilter};
use super::{evolve, lights, plural, settings, Error, Res};
use crate::bail;

/// Версия формата. В файле больше — его сохранила программа новее.
const FORMAT: u32 = 1;

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Parcel {
    #[serde(rename = "pipo_alexey")]
    format: u32,
    /// когда сохранён: «28.12.2026»
    #[serde(default)]
    pub made: String,
    #[serde(default)]
    rules: Vec<Rule>,
    #[serde(default)]
    games: Vec<Game>,
    #[serde(default)]
    strategies: Vec<Found>,
    /// какая стратегия там стояла
    #[serde(default)]
    strategy: Option<String>,
    #[serde(default)]
    pub game_filter: Option<GameFilter>,
    #[serde(default)]
    pub youtube_ws: Option<String>,
    #[serde(default)]
    pub ipset_mode: Option<String>,
    #[serde(default)]
    pub settings: Option<Taste>,
}

/// Стратегия «Эволюции»: первый приём главный, остальные про запас.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
struct Found {
    name: String,
    tricks: Vec<Vec<String>>,
}

/// Настройки программы, которые не зависят от компьютера.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Taste {
    #[serde(default)]
    ui_theme: String,
    #[serde(default)]
    ui_scale: String,
    #[serde(default)]
    vpn_switch: bool,
    #[serde(default)]
    notify: bool,
    #[serde(default)]
    by_network: bool,
    /// сайты, за которыми следит «Пульт»
    sites: Option<Vec<String>>,
}

impl Taste {
    fn of(s: &settings::Settings) -> Taste {
        Taste {
            ui_theme: s.ui_theme.clone(),
            ui_scale: s.ui_scale.clone(),
            vpn_switch: s.vpn_switch,
            notify: s.notify,
            by_network: s.by_network,
            sites: Some(s.sites.clone()),
        }
    }

    pub fn put(&self, s: &mut settings::Settings) {
        if settings::THEMES.contains(&self.ui_theme.as_str()) {
            s.ui_theme = self.ui_theme.clone();
        }
        if settings::SCALES.contains(&self.ui_scale.as_str()) {
            s.ui_scale = self.ui_scale.clone();
        }
        (s.vpn_switch, s.notify, s.by_network) = (self.vpn_switch, self.notify, self.by_network);
        if let Some(sites) = &self.sites {
            let own = sites.iter().filter_map(|v| split::normalize(v).ok()).filter(|(kind, _)| kind == "domain");
            s.sites = own.map(|(_, host)| host).take(lights::SITES_MAX).collect();
        }
    }
}

/// Что вышло.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Unpacked {
    pub split: Merged,
    pub strategies: usize,
    /// стратегия, которая стояла на том компьютере, под здешним именем
    pub strategy: Option<String>,
    pub trouble: Vec<String>,
}

/// Собрать всё с этого компьютера.
pub fn gather(zdir: &Path) -> Res<Parcel> {
    let kdir = zapret::kinlay0_dir(zdir);
    let mut p = gather_at(&settings::data_dir(), zdir, kdir.as_deref())?;
    p.strategy = zapret::installed_strategy(zdir);
    p.settings = Some(Taste::of(&settings::load()));
    Ok(p)
}

fn gather_at(d: &Path, zdir: &Path, kdir: Option<&Path>) -> Res<Parcel> {
    let (rules, games) = split::everything_at(d, zdir)?;
    let t = super::local_time();
    Ok(Parcel {
        format: FORMAT,
        made: format!("{:02}.{:02}.{}", t.2, t.1, t.0),
        rules,
        games,
        strategies: kdir.map(evolve::found).unwrap_or_default().into_iter().map(|(name, tricks)| Found { name, tricks }).collect(),
        game_filter: Some(zapret::read_game_filter(zdir)),
        youtube_ws: Some(zapret::read_youtube_ws(zdir)),
        ipset_mode: Some(zapret::ipset_mode(zdir)),
        ..Parcel::default()
    })
}

/// Прочитать файл. Содержимое проверит распаковка.
pub fn read(path: &Path) -> Res<Parcel> {
    const LIMIT: u64 = 20 << 20;
    if std::fs::metadata(path)?.len() > LIMIT {
        bail!("файл слишком большой: это не перенос Пипо Алексея");
    }
    parse(&settings::read_text(path)?)
}

fn parse(text: &str) -> Res<Parcel> {
    let p: Parcel = serde_json::from_str(text).map_err(|_| Error("это не файл переноса Пипо Алексея, или он повреждён".into()))?;
    if p.format > FORMAT {
        bail!("этот файл сохранила более новая версия программы. Обновитесь и повторите");
    }
    Ok(p)
}

impl Parcel {
    pub fn text(&self) -> Res<String> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    /// «12 правил, 3 игры, 2 найденные стратегии и настройки».
    pub fn contents(&self) -> String {
        let (r, g, s) = (self.rules.len(), self.games.len(), self.strategies.len());
        let mut out = Vec::new();
        if r > 0 {
            out.push(format!("{r} {}", plural(r, "правило", "правила", "правил")));
        }
        if g > 0 {
            out.push(format!("{g} {}", plural(g, "игра", "игры", "игр")));
        }
        if s > 0 {
            out.push(format!("{s} {}", plural(s, "найденная стратегия", "найденные стратегии", "найденных стратегий")));
        }
        if out.is_empty() { "только настройки".into() } else { format!("{} и настройки", out.join(", ")) }
    }

    /// Добавить правила, игры и стратегии к здешним. Настройки и фильтры применяет api: они касаются службы.
    pub fn unpack(&self, zdir: &Path) -> Res<Unpacked> {
        split::with_lock(|| self.unpack_at(&settings::data_dir(), zdir, zapret::kinlay0_dir(zdir).as_deref(), &split::geo_fetch, &split::asn_fetch))
    }

    fn unpack_at(&self, d: &Path, zdir: &Path, kdir: Option<&Path>, geo: Fetch, asn: Fetch) -> Res<Unpacked> {
        let mut out = Unpacked { split: split::merge_at(d, zdir, &self.rules, &self.games, geo, asn)?, ..Default::default() };
        out.trouble.append(&mut out.split.trouble.clone());
        let kdir = kdir.filter(|k| zapret::winws_exe(k).is_file());
        if kdir.is_none() && !self.strategies.is_empty() {
            out.trouble.push("найденные стратегии пропущены: они работают на наборе kinlay0. Установите его во вкладке «Обновления» и загрузите файл ещё раз".into());
        }
        out.strategy = self.strategy.clone();
        for (f, k) in self.strategies.iter().filter_map(|f| Some((f, kdir?))) {
            match evolve::save_found(k, &f.tricks) {
                Ok(name) => {
                    out.strategies += 1;
                    if self.strategy.as_ref().is_some_and(|s| *s == format!("{}{}", f.name, zapret::KINLAY_TAG)) {
                        out.strategy = Some(name);
                    }
                }
                Err(e) => out.trouble.push(format!("стратегия «{}» пропущена: {e}", super::scan::head(&f.name, 60))),
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::zapret::testkit::{make_zapret, temp_dir, write};
    use std::path::PathBuf;

    struct Pc {
        d: PathBuf,
        z: PathBuf,
        k: PathBuf,
    }

    fn pc(tmp: &Path, name: &str) -> Pc {
        let dir = tmp.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        let (z, k) = (make_zapret(&dir), dir.join("kinlay0"));
        for (file, text) in [("bin/winws2.exe", ""), ("bin/a.bin", ""), ("lua/blobs.lua", "tls_google = read(\"a.bin\")\n"), ("lua/zapret-auto.lua", "function circular(ctx)\nend\n")] {
            write(&k.join(file), text);
        }
        Pc { d: dir.join("data"), z, k }
    }

    fn no_net(url: &str) -> Res<String> {
        Err(Error(format!("нет сети: {url}")))
    }

    #[test]
    fn sites_of_the_panel_move_too() {
        let there = settings::Settings { sites: ["https://Rutracker.org/forum", "1.1.1.1", "не сайт"].map(String::from).into(), ..Default::default() };
        let mut here = settings::Settings::default();
        Taste::of(&there).put(&mut here);
        assert_eq!(here.sites, ["rutracker.org"], "в чужом файле может лежать что угодно");
        let old: Taste = serde_json::from_str(r#"{"notify": true}"#).unwrap();
        old.put(&mut here);
        assert_eq!(here.sites, ["rutracker.org"], "прежняя версия о них не знала");
    }

    #[test]
    fn everything_moves_to_another_computer() {
        let tmp = temp_dir("transfer");
        let (old, new) = (pc(&tmp, "старый"), pc(&tmp, "новый"));
        let steps = |s: &str| s.split('|').map(str::to_owned).collect::<Vec<_>>();
        let tricks = [steps("fake:blob=hex_00000000:repeats=6:tcp_md5|multisplit:pos=midsld"), steps("multidisorder:pos=1,midsld")];
        evolve::save_found(&old.k, &tricks[..1]).unwrap();
        evolve::save_found(&old.k, &tricks).unwrap();
        split::merge_at(
            &old.d,
            &old.z,
            &serde_json::from_str::<Vec<Rule>>(r#"[{"value":"a.com","kind":"domain","route":"zapret","note":"форум"},{"value":"5.6.7.0/24","kind":"ip","route":"direct","enabled":false}]"#).unwrap(),
            &serde_json::from_str::<Vec<Game>>(r#"[{"name":"Моя игра","slug":"x","route":"zapret","domains":["game.com"],"networks":["9.9.9.0/24"]}]"#).unwrap(),
            &no_net,
            &no_net,
        )
        .unwrap();
        let mut p = gather_at(&old.d, &old.z, Some(&old.k)).unwrap();
        p.strategy = Some("general (PIPO EVO 2) [kinlay0]".into());
        let p = parse(&p.text().unwrap()).unwrap();
        assert!(p.contents().ends_with("2 найденные стратегии и настройки"), "{}", p.contents());

        // на новом уже есть своя найденная стратегия и такое же правило с другим маршрутом
        evolve::save_found(&new.k, &[steps("multisplit:pos=1")]).unwrap();
        split::merge_at(&new.d, &new.z, &serde_json::from_str::<Vec<Rule>>(r#"[{"value":"a.com","kind":"domain","route":"direct"},{"value":"mine.com","kind":"domain","route":"direct"}]"#).unwrap(), &[], &no_net, &no_net).unwrap();
        // без сети игра всё равно добавится, но без подсетей, которые надо качать
        let offline = pc(&tmp, "без сети");
        let got = p.unpack_at(&offline.d, &offline.z, None, &no_net, &no_net).unwrap();
        assert!(got.trouble.iter().any(|t| t.contains("iRacing") && t.contains("AS397127")), "{:?}", got.trouble);
        let asn = |_: &str| Ok(r#"{"data":{"prefixes":[{"prefix":"8.8.8.0/24"}]}}"#.to_owned());
        let got = p.unpack_at(&new.d, &new.z, Some(&new.k), &no_net, &asn).unwrap();
        assert_eq!((got.strategies, got.trouble.as_slice()), (2, &[][..]));
        assert_eq!(got.strategy.as_deref(), Some("general (PIPO EVO 3) [kinlay0]"), "имя на этом компьютере другое");
        let after = gather_at(&new.d, &new.z, Some(&new.k)).unwrap();
        let rule = |v: &str| after.rules.iter().find(|r| r.value == v).cloned().unwrap();
        assert_eq!((rule("a.com").route.as_str(), rule("a.com").note.as_str()), ("zapret", "форум"));
        assert!(!rule("5.6.7.0/24").enabled, "выключенное остаётся выключенным");
        assert_eq!(rule("mine.com").route, "direct");
        let game = after.games.iter().find(|g| g.profile.name == "Моя игра").unwrap();
        assert_eq!((game.profile.route.as_str(), game.networks.as_slice()), ("zapret", &["9.9.9.0/24".to_owned()][..]));
        assert_eq!(after.strategies.iter().map(|f| f.tricks.len()).collect::<Vec<_>>(), [1, 1, 2]);

        // второй раз ничего не прибавится
        p.unpack_at(&new.d, &new.z, Some(&new.k), &no_net, &no_net).unwrap();
        let again = gather_at(&new.d, &new.z, Some(&new.k)).unwrap();
        assert_eq!((again.rules.len(), again.games.len(), again.strategies.len()), (after.rules.len(), after.games.len(), 3));
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn foreign_file_cannot_bring_code() {
        let tmp = temp_dir("transfer-bad");
        let here = pc(&tmp, "пк");
        let bad = r#"{"pipo_alexey":1,
            "rules":[{"value":"a.com\" & calc & \"","kind":"domain","route":"zapret"},{"value":"b.com","kind":"domain","route":"proxy"},{"value":"ok.com","kind":"domain","route":"zapret"}],
            "games":[{"name":"x","slug":"..\\..\\evil","route":"zapret","domains":["a b"],"networks":["9.9.9.0/24"]}],
            "strategies":[{"name":"a","tricks":[["luaexec:code=os.execute('calc')"]]},{"name":"b","tricks":[["fake:blob=tls_google\" & calc"]]},{"name":"c","tricks":[]}]}"#;
        let got = parse(bad).unwrap().unpack_at(&here.d, &here.z, Some(&here.k), &no_net, &no_net).unwrap();
        assert_eq!((got.strategies, got.split.rules), (0, 1));
        assert_eq!(got.trouble.len(), 6, "{:?}", got.trouble);
        assert!(evolve::found(&here.k).is_empty());
        assert!(!here.z.parent().unwrap().join("evil.txt").exists());
        // без kinlay0 стратегии ждут
        let one = r#"{"pipo_alexey":1,"strategies":[{"name":"a","tricks":[["multisplit:pos=1"]]}]}"#;
        let got = parse(one).unwrap().unpack_at(&here.d, &here.z, None, &no_net, &no_net).unwrap();
        assert!(got.strategies == 0 && got.trouble[0].contains("Установите его"));
        assert!(parse("{}").is_err() && parse("не то").is_err());
        assert!(parse(r#"{"pipo_alexey":2}"#).unwrap_err().0.contains("Обновитесь"));
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    /// Что уедет с этого компьютера: PIPO_DATA_DIR=копия данных cargo test -- --ignored --nocapture live_gather
    #[test]
    #[ignore]
    fn live_gather() {
        let text = gather(&settings::zapret_dir()).unwrap().text().unwrap();
        let p = parse(&text).unwrap();
        println!("{} байт: {}. Стратегия {:?}, {:?}", text.len(), p.contents(), p.strategy, p.game_filter);
        for f in &p.strategies {
            println!("{}: {:?}", f.name, f.tricks);
        }
    }
}

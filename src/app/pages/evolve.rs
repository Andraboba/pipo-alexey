//! «Эволюция»: поиск своей стратегии на ночь, результаты, обмен кодами.

use std::collections::BTreeSet;

use crate::app::{page_id, App, Tab};
use crate::core::api::{self, EvolveInfo};
use crate::core::evolve::{Summary, Top};
use crate::core::jobs::{Job, Kind, Output, State as JState};
use crate::core::scan::lat_text;
use crate::ui::gfx::{Icon, Rect};
use crate::ui::ui::{id, id2, set_clipboard, Btn, Ui};

use super::scan::target_picker;
use super::{card, cols2, hint, intro, job_console, lineage, plural, title, two_cols, vpn_kind, Row, GAP};

const DPI_SUITE_SIZE: usize = 36;

#[derive(Default)]
pub struct State {
    info: Option<EvolveInfo>,
    picked: BTreeSet<String>,
    custom: String,
    dpi: bool,
    hours: Option<u32>,
    code: String,
    /// раскрыт ли список целей в результате
    names_open: bool,
    /// применять без приёмов про запас
    no_spares: bool,
    picture: lineage::State,
    /// показаны все лучшие, а не только первые
    all_leaders: bool,
    /// на сколько прокрутить страницу до настроек нового поиска; 0 — они и так наверху
    setup: i32,
}

/// Сколько лучших видно сразу: дальше картина эволюции.
const LEADERS: usize = 3;

pub fn load(app: &mut App) {
    app.run("evolve-load", || Ok(api::evolve_info()), |app, mut info| {
        // IP и ping по TLS не проверить
        info.targets.retain(|t| t.kind != "ip");
        let st = &mut app.pages.evolve;
        if st.picked.is_empty() {
            st.picked = info.targets.iter().filter(|t| t.group.starts_with("Discord") || t.group.starts_with("YouTube") || t.group.starts_with("Игра:")).map(|t| t.id.clone()).collect();
        }
        st.info = Some(info);
    });
}

pub fn on_job_finished(app: &mut App, job: &Job) {
    if job.kind() == Kind::Evolve && app.window_open {
        // пока файл поиска перечитывается, показываем уже этот итог, а не прошлый
        if let (Some(info), Some(Output::Evolve(s))) = (&mut app.pages.evolve.info, &job.lock().result) {
            if s.phase == "done" {
                info.last = Some(s.clone());
            }
        }
        load(app);
    }
}

fn hm(sec: f64) -> String {
    let m = (sec / 60.0).round().max(0.0) as i64;
    if m >= 60 {
        format!("{} ч {} мин", m / 60, m % 60)
    } else {
        format!("{m} мин")
    }
}

pub fn draw(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let (gap, start) = (ui.px(GAP), y);
    if app.pages.evolve.info.is_none() {
        let y = intro(ui, x, y, w, "Эволюция стратегий", "") + ui.px(12.0);
        let f = ui.font(14.0, false);
        ui.text(x, y, f, ui.th.faint, "Загрузка…");
        return y + ui.lh(f);
    }
    if !app.pages.evolve.info.as_ref().is_some_and(|i| i.kinlay0) {
        let y = intro(ui, x, y, w, "Эволюция стратегий", "") + ui.px(12.0);
        return card(app, ui, x, y, w, |app, ui, x, y, w| {
            let f = ui.font(14.0, false);
            let y = y + ui.para(x, y, w, f, ui.th.text, "Эволюция собирает стратегии из шагов на Lua и фейков набора kinlay0. Установите его, это пара минут") + ui.px(12.0);
            if ui.button(id("evo-install"), x, y, "Установить kinlay0", Btn::Solid, true, false).1 {
                app.go(Tab::Updates);
            }
            y + ui.btn_h(false)
        });
    }
    let mut y = intro(
        ui,
        x,
        y,
        w,
        "Эволюция стратегий",
        "Подбирает стратегию под вашего провайдера: скрещивает и мутирует стратегии сборки и проверяет каждый вариант на ваших целях и на задержку соединения. Запустите на ночь, утром выберите лучшую",
    ) + ui.px(20.0);
    let job = app.job.clone().filter(|j| j.kind() == Kind::Evolve);
    let running = job.as_ref().is_some_and(|j| j.state() == JState::Running);
    let live = job.as_ref().filter(|_| running).and_then(|j| match &j.lock().result {
        Some(Output::Evolve(s)) => Some(s.clone()),
        _ => None,
    });
    // пока новый поиск ничего не сообщил, прошлый под его заголовком сбивал бы с толку
    let res = if running { live } else { app.pages.evolve.info.as_ref().and_then(|i| i.last.clone()) };
    if let (None, true, Some(j)) = (&res, running, &job) {
        y = card(app, ui, x, y, w, |_, ui, x, y, w| {
            let y = under_way(ui, x, y, w, j);
            hint(ui, x, y, w, "Готовлюсь. На время поиска запрет остановится, потом вернётся")
        }) + gap;
    }
    let below = res.is_some();
    if let Some(res) = res {
        let j = job.clone().filter(|_| running);
        let picture = |app: &mut App, ui: &mut Ui, y: i32| {
            if res.tree.best().or(res.tree.testing).is_none() {
                return y;
            }
            card(app, ui, x, y, w, |app, ui, x, y, w| lineage::draw(&mut app.pages.evolve.picture, ui, x, y, w, &res.tree, running)) + gap
        };
        // пока поиск идёт, смотрят на его ход, а после — сперва на то, что можно применить
        if running {
            y = card(app, ui, x, y, w, |app, ui, x, y, w| progress(app, ui, x, y, w, &res, j.as_ref())) + gap;
            y = picture(app, ui, y);
            y = card(app, ui, x, y, w, |app, ui, x, y, w| {
                let y = title(ui, x, y, "Лучшие варианты", "") + ui.px(8.0);
                leaders(app, ui, x, y, w, &res, true)
            }) + gap;
        } else {
            y = card(app, ui, x, y, w, |app, ui, x, y, w| {
                let y = progress(app, ui, x, y, w, &res, None);
                leaders(app, ui, x, y, w, &res, false)
            }) + gap;
            y = picture(app, ui, y);
        }
    }
    if let Some(j) = &job {
        y = job_console(app, ui, x, y, w, j) + gap;
    }
    if running {
        return y - gap;
    }
    // настройки нового поиска — под итогом прошлого: утром открывают вкладку ради него
    app.pages.evolve.setup = if below { y - start } else { 0 };
    let two = two_cols(ui, w);
    let (c1, _) = cols2(ui, w);
    let mut col_y = [y, y];
    // каждая карточка — в более короткую колонку, чтобы под ней не оставалась дыра
    let cards: [fn(&mut App, &mut Ui, i32, i32, i32) -> i32; 4] = [picker, own_targets, freeze, hours];
    for f in cards {
        let ci = usize::from(two && col_y[1] < col_y[0]);
        col_y[ci] = card(app, ui, x + ci as i32 * (c1 + gap), col_y[ci], c1, f) + gap;
    }
    card(app, ui, x, col_y[0].max(col_y[1]), w, import_card)
}

fn picker(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let st = &mut app.pages.evolve;
    let Some(info) = &st.info else { return y };
    target_picker(ui, x, y, w, &info.targets, &mut st.picked, false)
}

fn own_targets(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let y = title(ui, x, y, "Свои цели", "");
    let y = hint(ui, x, y, w, "Сайты, которые у вас не открываются, по одному в строке. Нужен хотя бы один заблокированный");
    let r = Rect::new(x, y, w, ui.px(120.0));
    ui.textarea(id("evo-custom"), r, &mut app.pages.evolve.custom, "youtube.com\nx.com", true);
    r.b()
}

fn freeze(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let (_, v) = ui.switch(id("evo-dpi"), x, y, app.pages.evolve.dpi, true, "Проверка заморозки 16–20 КБ");
    if let Some(v) = v {
        app.pages.evolve.dpi = v;
    }
    let f = ui.font(13.0, false);
    let yy = y + ui.px(32.0);
    yy + ui.para(x, yy, w, f, ui.th.muted, "36 серверов hyperion-cs. Каждая проверка дольше, зато видно замедление Cloudflare и YouTube")
}

fn hours(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let y = title(ui, x, y, "Сколько искать", "") + ui.px(8.0);
    let h = app.pages.evolve.hours.unwrap_or(6).to_string();
    let (r, v) = ui.seg(id("evo-hours"), x, y, &[("1", "1 ч"), ("3", "3 ч"), ("6", "6 ч"), ("8", "8 ч")], &h, true);
    if let Some(v) = v {
        app.pages.evolve.hours = v.parse().ok();
    }
    let f = ui.font(13.0, false);
    let yy = r.b() + ui.px(10.0);
    yy + ui.para(x, yy, w, f, ui.th.muted, "За час проверяется около 350 вариантов. Если найдётся стратегия, которая чинит всё и ничего не ломает, поиск закончится раньше")
}

fn is_running(app: &App) -> bool {
    app.job.as_ref().is_some_and(|j| j.kind() == Kind::Evolve && j.state() == JState::Running)
}

/// Во время поиска полосы нет: «Остановить» стоит наверху, рядом с ходом поиска.
pub fn has_footer(app: &App) -> bool {
    app.pages.evolve.info.as_ref().is_some_and(|i| i.kinlay0) && !is_running(app)
}

pub fn footer(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) {
    bar(app, ui, x, y, w);
}

fn bar(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let st = &app.pages.evolve;
    let custom_n = st.custom.lines().filter(|l| !l.trim().is_empty() && !l.trim().starts_with('#')).count();
    let n = st.picked.len() + custom_n + if st.dpi { DPI_SUITE_SIZE } else { 0 };
    let hours = st.hours.unwrap_or(6);
    let can_resume = st.info.as_ref().is_some_and(|i| i.can_resume);
    let f = ui.font(14.0, false);
    let bh = ui.btn_h(false);
    let sw = ui.text(x, y + (bh - ui.lh(f)) / 2, f, ui.th.text, &format!("{n} {} · до {hours} ч", plural(n, "цель", "цели", "целей")));
    let by = y + (bh - ui.btn_h(true)) / 2;
    if st.setup > 0 && ui.button(id("evo-setup"), x + sw + ui.px(12.0), by, "Изменить", Btn::Normal, true, true).1 {
        ui.set_scroll(page_id(Tab::Evolve), st.setup);
        ui.st.again = true;
    }
    let admin = app.status.as_ref().is_some_and(|s| s.admin);
    let free = admin && !app.job_running();
    let sw = ui.btn_w("Начать поиск", false);
    let (_, go) = ui.button(id("evo-start"), x + w - sw, y, "Начать поиск", Btn::Solid, n > 0 && free, false);
    if go {
        start(app, false);
    }
    if can_resume {
        let rw = ui.btn_w("Продолжить прошлый", false);
        if ui.button(id("evo-resume"), x + w - sw - ui.px(8.0) - rw, y, "Продолжить прошлый", Btn::Normal, free, false).1 {
            start(app, true);
        }
    }
    y + bh
}

fn start(app: &mut App, resume: bool) {
    if let Err(why) = api::without_vpn() {
        return app.toast_err(why.0);
    }
    let hours = app.pages.evolve.hours.unwrap_or(6);
    let until = crate::core::now() + hours as f64 * 3600.0;
    let (_, _, _, h, mi) = crate::core::local_from_unix(until);
    let title = if resume { format!("Продолжить поиск ещё {hours} ч?") } else { format!("Искать стратегию {hours} ч, до {h:02}:{mi:02}?") };
    let mut body = "• Запрет остановится; всё это время winws2 запускается с разными вариантами по нескольку секунд, интернет будет то работать, то нет. Можно ложиться спать.\n• Компьютер не уснёт, пока идёт поиск. Не закрывайте Пипо Алексея.\n• Пропадёт интернет или включится VPN, поиск подождёт, а не испортит результаты.\n• В конце служба вернётся как была. Найденное ничего не меняет само: утром выберите стратегию и нажмите «Применить».".to_string();
    if resume {
        body += "\n• Продолжу на тех же целях, что и в прошлый раз.";
    } else if app.pages.evolve.info.as_ref().is_some_and(|i| i.can_resume) {
        body += "\n• Прошлый поиск сотрётся. Чтобы искать дальше от него, нажмите «Продолжить прошлый».";
    }
    app.confirm(title, body, if resume { "Продолжить" } else { "Начать" }, false, move |app| {
        app.pages.evolve.picture = Default::default();
        let st = &app.pages.evolve;
        let ids: Vec<String> = st.picked.iter().cloned().collect();
        let (custom, dpi) = (st.custom.clone(), st.dpi);
        app.run("evo-start", move || api::evolve_run(&ids, &custom, dpi, hours as f64, resume), |app, job| app.watch(job));
    });
}

/// Сохранить стратегию и переключить на неё службу (обе части — в одном фоновом потоке).
fn save_and_install(app: &mut App, save: impl FnOnce() -> crate::core::Res<api::Saved> + Send + 'static, friend: bool) {
    app.run(
        "evo-apply",
        move || {
            let saved = save()?;
            let inst = api::zapret_install(&saved.strategy, false);
            Ok((saved, inst))
        },
        move |app, (saved, inst)| {
            if !saved.added.is_empty() {
                app.toast(format!("В сплит «через запрет» добавлено: {}", saved.added.join(", ")));
            }
            match inst {
                Ok(z) => {
                    if z.service.as_deref() == Some("running") {
                        app.restart_needed = true;
                    }
                    app.set_zapret(z);
                    app.toast(if friend { format!("Стратегия друга сохранена и выбрана в службе: {}", saved.strategy) } else { format!("Стратегия применена: {}", saved.strategy) });
                }
                Err(e) => app.toast_err(format!("Стратегия сохранена как «{}», но служба не перенастроилась: {}. Выберите её на «Пульте»", saved.strategy, e.0)),
            }
            app.pages.evolve.code.clear();
            app.load_split();
            load(app);
        },
    );
}

fn apply(app: &mut App, b: &Top) {
    let (key, steps, with_spares) = (b.key.clone(), b.steps.join(" → "), !app.pages.evolve.no_spares);
    let find = {
        let key = key.clone();
        move || Ok(if with_spares { api::evolve_spares(&key) } else { Vec::new() })
    };
    app.run("evo-spares", find, move |app, spares| {
        let installed = app.status.as_ref().is_some_and(|s| s.zapret.service.is_some());
        let list: Vec<String> = spares.iter().map(|s| format!("• {}", s.join(" → "))).collect();
        let about = if !with_spares {
            String::new()
        } else if list.is_empty() {
            "\n\nПриёмов про запас не будет: непохожих на этот поиск не нашёл.".into()
        } else {
            format!("\n\nПро запас:\n{}\nНе открылся сайт дважды подряд — для него включится следующий приём.", list.join("\n"))
        };
        let body = format!(
            "Сохраню её как «general (PIPO EVO N).bat» в набор kinlay0. QUIC, Discord и игры останутся как в «SIMPLE FAKE», а TLS (YouTube, сайты из списков и IPSet) пойдёт по найденной цепочке:\n{steps}{about}\n\nВаши собственные цели (если были) добавлю в «Сплит» через запрет, иначе стратегия их не тронет.\n\n{}",
            if installed { "Служба переключится на неё. Если запрет работает, перезапустите его." } else { "Служба будет создана без автозапуска и не запустится сама." }
        );
        app.confirm("Применить найденную стратегию?", body, "Применить", false, move |app| {
            save_and_install(app, move || api::evolve_save(&key, spares), false);
        });
    });
}

/// «Hetzner DE, Hetzner DE, AWS US» → «Hetzner DE ×2, AWS US»: у серверов одного хостинга имена совпадают.
fn grouped(names: &[String]) -> String {
    let mut out: Vec<(&str, usize)> = Vec::new();
    for n in names {
        match out.iter_mut().find(|x| x.0 == n) {
            Some(x) => x.1 += 1,
            None => out.push((n, 1)),
        }
    }
    out.iter().map(|(n, k)| if *k > 1 { format!("{n} ×{k}") } else { n.to_string() }).collect::<Vec<_>>().join(", ")
}

/// Что поиск чинит и что бережёт: счёт одной строкой, имена — по кнопке.
fn target_names(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32, res: &Summary) -> i32 {
    let th = ui.th;
    let f = ui.font(13.0, false);
    let mut line = match res.blocked.len() {
        0 => "Ни одна закрытая цель ещё не открылась".to_string(),
        n => format!("Чиним {n} {}", plural(n, "цель", "цели", "целей")),
    };
    if !res.controls.is_empty() {
        line += &format!(", следим, чтобы не сломать ещё {}", res.controls.len());
    }
    if !res.dead.is_empty() && !res.blocked.is_empty() {
        // до конца первого поколения судить рано
        let what = if res.generation == 0 { "Пока не открылись ни разу" } else { "Не открываются нигде и не учитываются" };
        line += &format!(". {what}: {}", res.dead.len());
    }
    let open = app.pages.evolve.names_open;
    let l = if open { "Скрыть список" } else { "Показать список" };
    let bw = ui.btn_w(l, true);
    let tw = w - bw - ui.px(16.0);
    let th_ = ui.para_h(tw, f, &line);
    let h = th_.max(ui.btn_h(true));
    ui.para(x, y + (h - th_) / 2, tw, f, th.muted, &line);
    if ui.button(id("evo-names"), x + w - bw, y + (h - ui.btn_h(true)) / 2, l, Btn::Normal, true, true).1 {
        app.pages.evolve.names_open = !open;
    }
    let mut y = y + h + ui.px(8.0);
    if open {
        let kw = ui.tw(f, "Не открываются") + ui.px(16.0);
        for (k, list) in [("Чиним", &res.blocked), ("Не ломаем", &res.controls), ("Не открываются", &res.dead)] {
            if !list.is_empty() {
                ui.text(x, y, f, th.text, k);
                y += ui.para(x + kw, y, w - kw, f, th.muted, &grouped(list)) + ui.px(8.0);
            }
        }
    }
    y
}

/// Заголовок идущего поиска: кнопка «Остановить» и полоса.
fn under_way(ui: &mut Ui, x: i32, y: i32, w: i32, j: &Job) -> i32 {
    let y = title(ui, x, y, "Идёт поиск", "");
    let cancelled = j.cancelled();
    let l = if cancelled { "Останавливаю…" } else { "Остановить" };
    if ui.button(id("evo-stop"), x + w - ui.btn_w(l, false), y - ui.px(33.0), l, Btn::Normal, !cancelled, false).1 {
        j.cancel();
    }
    ui.progress(Rect::new(x, y + ui.px(8.0), w, ui.px(6.0)), j.lock().progress);
    y + ui.px(22.0)
}

/// Сколько прошло и сколько проверено.
fn progress(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32, res: &Summary, job: Option<&Job>) -> i32 {
    let th = ui.th;
    let mut y = match job {
        Some(j) => under_way(ui, x, y, w, j),
        None => title(ui, x, y, if res.phase == "done" { "Результат" } else { "Прошлый поиск (прерван)" }, ""),
    };
    // цифры
    let now = crate::core::now();
    let left = res.deadline - now;
    let mut stats = vec![
        (res.generation.to_string(), "поколение"),
        (res.evaluated.to_string(), "вариантов проверено"),
        ((res.blocked_count + res.dead.len()).to_string(), "заблокировано без запрета"),
        (hm(if job.is_some() { now - res.started } else { res.elapsed }), if job.is_some() { "идёт" } else { "искали" }),
    ];
    if job.is_some() && left > 0.0 {
        stats.push((hm(left), "осталось"));
    }
    let fb = ui.font(22.0, true);
    let fs = ui.font(12.0, false);
    let mut row = Row::new(ui, x, y + ui.px(8.0), w);
    for (v, l) in &stats {
        let cell = ui.tw(fb, v).max(ui.tw(fs, l)) + ui.px(24.0);
        let (x, y) = row.place(ui, cell, ui.lh(fb) + ui.lh(fs));
        ui.text(x, y, fb, th.text, v);
        ui.text(x, y + ui.lh(fb), fs, th.faint, l);
    }
    y = row.bottom() + ui.px(8.0);
    let vpn = app.status.as_ref().filter(|s| job.is_some() && s.scene.opened_by_vpn()).map(|s| s.vpn.clone());
    if let Some(vpn) = vpn {
        let f = ui.font(14.0, false);
        y += ui.px(4.0);
        y += ui.para(x, y, w, f, th.text, "Включён VPN, через него открыто всё. Поиск ждёт, пока вы его выключите. Если VPN рабочий, отметьте это") + ui.px(8.0);
        if let Some(vpn) = vpn {
            y = vpn_kind(app, ui, x, y, &vpn, true).b() + ui.px(8.0);
        }
    }
    if !res.blocked.is_empty() || !res.dead.is_empty() {
        y = target_names(app, ui, x, y + ui.px(4.0), w, res);
    }
    y
}

/// Лучшие варианты: из чего собраны, что открывают, кнопка «Применить».
fn leaders(app: &mut App, ui: &mut Ui, x: i32, mut y: i32, w: i32, res: &Summary, running: bool) -> i32 {
    let th = ui.th;
    let admin = app.status.as_ref().is_some_and(|s| s.admin);
    if res.best.is_empty() {
        let f = ui.font(14.0, false);
        ui.text(x, y, f, th.faint, "Пока ничего не проверено");
        y += ui.lh(f) + ui.px(8.0);
    }
    if !res.best.is_empty() {
        let (r, v) = ui.switch(id("evo-spares"), x, y, !app.pages.evolve.no_spares, true, "Применять с приёмами про запас");
        if let Some(on) = v {
            app.pages.evolve.no_spares = !on;
        }
        y = hint(ui, x, r.b(), w, "В стратегию войдут ещё до двух приёмов из этого поиска, устроенных иначе. Перестал открываться сайт — запрет сам перейдёт для него на следующий, без перезапуска");
    }
    let mut apply_b = None;
    let f = ui.font(13.0, false);
    let all = app.pages.evolve.all_leaders;
    let shown = if all { res.best.len() } else { LEADERS };
    for (i, b) in res.best.iter().enumerate().take(shown) {
        ui.hline(x, y, w, th.line);
        y += ui.px(10.0);
        let fr = ui.font(16.0, true);
        ui.text(x, y, fr, th.faint, &(i + 1).to_string());
        let block = if !admin {
            Some("Нужны права администратора")
        } else if running {
            Some("Идёт поиск. Остановите его или дождитесь конца")
        } else if b.fixed == 0 && b.helped == 0 {
            Some("Этот вариант ничего не открывает")
        } else {
            None
        };
        let aw = ui.btn_w("Применить", true);
        let shw = if b.code.is_empty() { 0 } else { ui.btn_w("Поделиться", true) + ui.px(8.0) };
        let sx0 = x + ui.px(32.0);
        let steps_w = w - ui.px(32.0) - aw - shw - ui.px(16.0);
        // шаги цепочки
        let mut row = Row::new(ui, sx0, y, steps_w);
        row.h = ui.px(20.0);
        let fa = ui.font(12.0, false);
        for (j, s) in b.steps.iter().enumerate() {
            if j > 0 {
                let (ax, ay) = row.place(ui, ui.tw(fa, "→"), ui.px(20.0));
                ui.text(ax, ay + ui.px(2.0), fa, th.faint, "→");
            }
            let s = ui.fonts.ellipsize(ui.mono(12.0), s, steps_w - ui.px(16.0));
            let tw = ui.tw(ui.mono(12.0), &s) + ui.px(16.0);
            let (tx, ty) = row.place(ui, tw, ui.px(20.0));
            ui.tag(tx, ty, &s, None, None);
        }
        let mut my = row.bottom() + ui.px(6.0);
        let mut fixed = format!("чинит {} из {}", b.fixed, res.blocked_count);
        if b.helped > b.fixed {
            fixed += &format!(", частично ещё {}", b.helped - b.fixed);
        }
        let all_ok = b.fixed >= res.blocked_count && b.broke == 0;
        let mut mx = sx0;
        mx += ui.text(mx, my, f, if all_ok { th.green } else { th.text }, &fixed) + ui.px(16.0);
        let broke = if b.broke > 0 { format!("ломает {}", b.broke) } else { "ничего не ломает".into() };
        mx += ui.text(mx, my, f, if b.broke > 0 { th.red } else { th.muted }, &broke) + ui.px(16.0);
        // задержка соединения: сколько ждёт браузер, пока стратегия «пробивает» TLS
        if let Some(ms) = b.ms.filter(|m| *m > 0) {
            let c = if ms >= 400 { th.red } else if ms >= 200 { th.text } else { th.muted };
            let l = lat_text(ms);
            let lr = Rect::new(mx, my, ui.tw(f, &l), ui.lh(f));
            mx += ui.text(mx, my, f, c, &l) + ui.px(16.0);
            ui.tooltip(id2(id("evo-lat"), &b.key), lr, "Сколько занимает установка защищённого соединения через эту стратегию: на медленных сайтах (один случайный выброс не в счёт), в среднем по проверкам. Меряется и как у curl, и как у браузера или Discord.
Чем меньше, тем быстрее открываются сайты. Секунды — это выпадение из звонка, когда Discord переподключается");
        }
        let ev = format!("проверено {} {} · {}", b.evals, plural(b.evals as usize, "раз", "раза", "раз"), b.origin);
        if mx + ui.tw(f, &ev) > sx0 + steps_w {
            (mx, my) = (sx0, my + ui.lh(f));
        }
        ui.text_fit(mx, my, sx0 + steps_w - mx, f, th.faint, &ev);
        my += ui.lh(f);
        let by = y;
        let (ar, go) = ui.button(id2(id("evo-apply"), &b.key), x + w - aw, by, "Применить", if i == 0 { Btn::Solid } else { Btn::Normal }, block.is_none(), true);
        if let Some(why) = block {
            ui.tooltip(id2(id("evo-why"), &b.key), ar, why);
        }
        if go {
            apply_b = Some(b.clone());
        }
        if !b.code.is_empty() && ui.button(id2(id("evo-share"), &b.key), ar.x - shw, by, "Поделиться", Btn::Normal, true, true).1 {
            set_clipboard(&b.code);
            app.toast("Код скопирован, отправьте его другу");
        }
        y = my.max(ar.b()) + ui.px(10.0);
    }
    if res.best.len() > LEADERS {
        let l = if all { "Скрыть остальные".into() } else { format!("Показать ещё {}", res.best.len() - LEADERS) };
        ui.hline(x, y, w, th.line);
        let (r, more) = ui.button(id("evo-leaders"), x, y + ui.px(10.0), &l, Btn::Link, true, false);
        if more {
            app.pages.evolve.all_leaders = !all;
        }
        y = r.b() + ui.px(8.0);
    }
    if let Some(b) = apply_b {
        apply(app, &b);
    }
    if !admin {
        let fr = ui.font(13.0, false);
        y += ui.px(6.0) + ui.para(x, y + ui.px(6.0), w, fr, th.red, "Применить нельзя: Пипо Алексей запущен без прав администратора. Перезапустите его и разрешите запрос");
    } else if running {
        y = hint(ui, x, y, w, "Применить можно после поиска. Не хотите ждать? Нажмите «Остановить», результат сохранится");
    }
    if let Some(cur) = app.pages.evolve.info.as_ref().and_then(|i| i.current.clone()) {
        y = hint(ui, x, y, w, &format!("Сейчас в службе: {cur}"));
    }
    y
}

fn import_card(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let imports = app.pages.evolve.info.as_ref().map(|i| i.imports.clone()).unwrap_or_default();
    let sub = if imports.is_empty() { String::new() } else { format!("{} в стартовом поколении", imports.len()) };
    let mut y = title(ui, x, y, "Код от друга", &sub);
    y = hint(ui, x, y, w, "Строку вида pipo:v1:fake:… даёт кнопка «Поделиться». Код со своего второго компьютера в той же сети применяйте сразу. Код друга надёжнее положить в стартовое поколение: DPI у провайдеров разный, и поиск доведёт стратегию под ваше подключение");
    let r = Rect::new(x, y, w, ui.px(60.0));
    ui.textarea(id("evo-code"), r, &mut app.pages.evolve.code, "pipo:v1:…", true);
    y = r.b() + ui.px(12.0);
    let code = app.pages.evolve.code.trim().to_string();
    let admin = app.status.as_ref().is_some_and(|s| s.admin);
    let en = !code.is_empty() && admin && !app.job_running() && !app.is_busy("evo-apply");
    let mut row = Row::new(ui, x, y, w);
    if super::row_btn(ui, &mut row, id("evo-imp"), "В стартовое поколение", Btn::Normal, en) {
        let c = code.clone();
        app.run("evo-import", move || api::evolve_import(&c), |app, list| {
            if let Some(i) = &mut app.pages.evolve.info {
                i.imports = list;
            }
            app.pages.evolve.code.clear();
            app.toast("Добавлено в стартовое поколение следующего поиска");
        });
    }
    if super::row_btn(ui, &mut row, id("evo-imp-save"), "Сразу применить", Btn::Normal, en) {
        let c = code.clone();
        save_and_install(app, move || api::evolve_import_save(&c), true);
    }
    if !imports.is_empty() {
        let l = "Очистить импорт";
        let (bx, by) = row.place(ui, ui.icon_btn_w(l, false), ui.btn_h(false));
        if ui.icon_button(id("evo-imp-clear"), bx, by, Icon::Trash, l, Btn::Normal, admin && !app.job_running(), false).1 {
            app.run("evo-import", api::evolve_imports_clear, |app, ()| {
                if let Some(i) = &mut app.pages.evolve.info {
                    i.imports.clear();
                }
            });
        }
    }
    y = row.bottom();
    if !imports.is_empty() {
        let mut tr = Row::new(ui, x, y + ui.px(12.0), w);
        tr.h = ui.px(20.0);
        for im in &imports {
            let s = if im.note.is_empty() { im.steps.join(" → ") } else { im.note.clone() };
            let tw = (ui.tw(ui.mono(12.0), &s) + ui.px(16.0)).min(w);
            let (tx, ty) = tr.place(ui, tw, ui.px(20.0));
            let rr = ui.tag(tx, ty, &s, None, None);
            ui.tooltip(id2(id("evo-imp-tip"), &im.code), rr, &im.steps.join(" → "));
        }
        y = tr.bottom();
    }
    y
}

#[cfg(test)]
mod tests {
    #[test]
    fn grouped_merges_repeated_names_and_keeps_order() {
        let names: Vec<String> = ["Hetzner DE", "AWS US", "Hetzner DE", "Vultr"].map(String::from).to_vec();
        assert_eq!(super::grouped(&names), "Hetzner DE ×2, AWS US, Vultr");
        assert_eq!(super::grouped(&[]), "");
    }
}

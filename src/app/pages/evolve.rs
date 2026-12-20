//! «Эволюция»: поиск своей стратегии на ночь, результаты, обмен кодами.

use std::collections::BTreeSet;

use crate::app::{App, Tab};
use crate::core::api::{self, EvolveInfo};
use crate::core::evolve::{Summary, Top};
use crate::core::jobs::{Job, Kind, Output, State as JState};
use crate::ui::gfx::Rect;
use crate::ui::ui::{id, id2, set_clipboard, Btn, Ui};

use super::scan::target_picker;
use super::{card, cols2, hint, intro, job_console, plural, title, two_cols, Row, GAP};

const DPI_SUITE_SIZE: usize = 36;

#[derive(Default)]
pub struct State {
    info: Option<EvolveInfo>,
    picked: BTreeSet<String>,
    custom: String,
    dpi: bool,
    hours: Option<u32>,
    code: String,
}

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
    let gap = ui.px(GAP);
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
            let y = y + ui.para(x, y, w, f, ui.th.text, "Эволюция собирает стратегии из шагов на Lua и фейков набора kinlay0 — установите его, это пара минут.") + ui.px(12.0);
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

    if !running {
        let (c1, c2) = cols2(ui, w);
        if two_cols(ui, w) {
            let a = card(app, ui, x, y, c1, picker);
            let b = right_stack(app, ui, x + c1 + gap, y, c2);
            y = a.max(b) + gap;
        } else {
            y = card(app, ui, x, y, w, picker) + gap;
            y = right_stack(app, ui, x, y, w) + gap;
        }
        y = card(app, ui, x, y, w, bar) + gap;
        y = card(app, ui, x, y, w, import_card) + gap;
    }
    let live = job.as_ref().filter(|_| running).and_then(|j| match &j.lock().result {
        Some(Output::Evolve(s)) => Some(s.clone()),
        _ => None,
    });
    let res = live.or_else(|| app.pages.evolve.info.as_ref().and_then(|i| i.last.clone()));
    if let Some(res) = res {
        let j = job.clone().filter(|_| running);
        y = card(app, ui, x, y, w, |app, ui, x, y, w| results(app, ui, x, y, w, &res, j.as_ref())) + gap;
    }
    if let Some(j) = &job {
        y = job_console(app, ui, x, y, w, j);
    }
    y
}

fn picker(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let st = &mut app.pages.evolve;
    let Some(info) = &st.info else { return y };
    target_picker(ui, x, y, w, &info.targets, &mut st.picked, false)
}

fn right_stack(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let gap = ui.px(GAP);
    let y = card(app, ui, x, y, w, |app, ui, x, y, w| {
        let y = title(ui, x, y, "Свои цели", "");
        let y = hint(ui, x, y, w, "Сайты, которые у вас не открываются, — по одному в строке. Нужен хотя бы один заблокированный");
        let r = Rect::new(x, y, w, ui.px(120.0));
        ui.textarea(id("evo-custom"), r, &mut app.pages.evolve.custom, "youtube.com\nx.com", true);
        r.b()
    }) + gap;
    let y = card(app, ui, x, y, w, |app, ui, x, y, w| {
        let (_, v) = ui.switch(id("evo-dpi"), x, y, app.pages.evolve.dpi, true, "Проверка заморозки 16–20 КБ");
        if let Some(v) = v {
            app.pages.evolve.dpi = v;
        }
        let f = ui.font(13.0, false);
        let yy = y + ui.px(32.0);
        yy + ui.para(x, yy, w, f, ui.th.muted, "36 серверов hyperion-cs — дольше каждая проверка, зато видно замедление Cloudflare и YouTube")
    }) + gap;
    card(app, ui, x, y, w, |app, ui, x, y, w| {
        let y = title(ui, x, y, "Сколько искать", "") + ui.px(8.0);
        let h = app.pages.evolve.hours.unwrap_or(6).to_string();
        let (r, v) = ui.seg(id("evo-hours"), x, y, &[("1", "1 ч"), ("3", "3 ч"), ("6", "6 ч"), ("8", "8 ч")], &h, true);
        if let Some(v) = v {
            app.pages.evolve.hours = v.parse().ok();
        }
        let f = ui.font(13.0, false);
        let yy = r.b() + ui.px(10.0);
        yy + ui.para(x, yy, w, f, ui.th.muted, "Один вариант — около 10 секунд, за час ~350. Найдёт стратегию, которая чинит всё и ничего не ломает, — остановится раньше")
    })
}

fn bar(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let st = &app.pages.evolve;
    let custom_n = st.custom.lines().filter(|l| !l.trim().is_empty() && !l.trim().starts_with('#')).count();
    let n = st.picked.len() + custom_n + if st.dpi { DPI_SUITE_SIZE } else { 0 };
    let hours = st.hours.unwrap_or(6);
    let can_resume = st.info.as_ref().is_some_and(|i| i.can_resume);
    let f = ui.font(14.0, false);
    let bh = ui.btn_h(false);
    ui.text(x, y + (bh - ui.lh(f)) / 2, f, ui.th.text, &format!("{n} {} · до {hours} ч", plural(n, "цель", "цели", "целей")));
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
    let hours = app.pages.evolve.hours.unwrap_or(6);
    let until = crate::core::now() + hours as f64 * 3600.0;
    let (_, _, _, h, mi) = crate::core::local_from_unix(until);
    let title = if resume { format!("Продолжить поиск ещё {hours} ч?") } else { format!("Искать стратегию {hours} ч, до {h:02}:{mi:02}?") };
    let mut body = "• Запрет остановится; всё это время winws2 запускается с разными вариантами по нескольку секунд, интернет будет то работать, то нет. Можно ложиться спать.\n• Компьютер не уснёт, пока идёт поиск. Не закрывайте Пипо Алексея.\n• Пропадёт интернет — поиск подождёт, а не испортит результаты.\n• В конце служба вернётся как была. Найденное ничего не меняет само: утром выберите стратегию и нажмите «Применить».".to_string();
    if resume {
        body += "\n• Продолжу на тех же целях, что и в прошлый раз.";
    }
    app.confirm(title, body, if resume { "Продолжить" } else { "Начать" }, false, move |app| {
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
    let installed = app.status.as_ref().is_some_and(|s| s.zapret.service.is_some());
    let body = format!(
        "Сохраню её как «general (PIPO EVO N).bat» в набор kinlay0 — QUIC, Discord и игры как в «SIMPLE FAKE», а для TLS (YouTube, сайты из списков и IPSet) — найденная цепочка:\n{}\n\nВаши собственные цели (если были) добавлю в «Сплит» через запрет — иначе стратегия их не тронет.\n\n{}",
        b.steps.join(" → "),
        if installed { "Служба переключится на неё. Если запрет работает — перезапустите его." } else { "Служба будет создана без автозапуска и не запустится сама." }
    );
    let key = b.key.clone();
    app.confirm("Применить найденную стратегию?", body, "Применить", false, move |app| {
        save_and_install(app, move || api::evolve_save(&key), false);
    });
}

fn results(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32, res: &Summary, job: Option<&Job>) -> i32 {
    let th = ui.th;
    let head = if job.is_some() { "Идёт поиск" } else if res.phase == "done" { "Результат" } else { "Прошлый поиск (прерван)" };
    let mut y = title(ui, x, y, head, "");
    if let Some(j) = job {
        let cancelled = j.cancelled();
        let l = if cancelled { "Останавливаю…" } else { "Остановить" };
        if ui.button(id("evo-stop"), x + w - ui.btn_w(l, false), y - ui.px(26.0), l, Btn::Normal, !cancelled, false).1 {
            j.cancel();
        }
        ui.progress(Rect::new(x, y + ui.px(8.0), w, ui.px(6.0)), j.lock().progress);
        y += ui.px(22.0);
    }
    // цифры
    let now = crate::core::now();
    let left = res.deadline - now;
    let mut stats = vec![
        (res.generation.to_string(), "поколение"),
        (res.evaluated.to_string(), "вариантов проверено"),
        (res.blocked_count.to_string(), "заблокировано без запрета"),
        (hm(if job.is_some() { now - res.started } else { res.elapsed }), if job.is_some() { "идёт" } else { "искали" }),
    ];
    if job.is_some() && left > 0.0 {
        stats.push((hm(left), "осталось"));
    }
    let fb = ui.font(22.0, true);
    let fs = ui.font(12.0, false);
    let mut sx = x;
    y += ui.px(8.0);
    for (v, l) in &stats {
        let vw = ui.text(sx, y, fb, th.text, v);
        ui.text(sx, y + ui.lh(fb), fs, th.faint, l);
        sx += vw.max(ui.tw(fs, l)) + ui.px(32.0);
    }
    y += ui.lh(fb) + ui.lh(fs) + ui.px(8.0);
    if !res.blocked.is_empty() {
        let c = if res.controls.is_empty() { "—".to_string() } else { res.controls.join(", ") };
        y = hint(ui, x, y, w, &format!("Чиним: {}. Не ломаем: {c}", res.blocked.join(", ")));
    }
    if !res.dead.is_empty() {
        y = hint(ui, x, y, w, &format!("Не открываются ни без запрета, ни с одним вариантом — не учитываются: {}", res.dead.join(", ")));
    }
    // график лучшего результата по поколениям
    let hist = &res.history[res.history.len().saturating_sub(120)..];
    if hist.len() > 1 {
        let gh = ui.px(48.0);
        let max = hist.iter().map(|h| h.fitness).fold(1e-6, f64::max);
        let bw = ((w as f64) / hist.len() as f64).min(ui.px(8.0) as f64);
        for (i, h) in hist.iter().enumerate() {
            let bh = ((h.fitness.max(0.0) / max) * gh as f64).max(ui.px(4.0) as f64) as i32;
            let top = h.fixed >= res.blocked_count && h.broke == 0;
            let bx = x + (i as f64 * bw) as i32;
            ui.rect(Rect::new(bx, y + gh - bh, (bw as i32 - 1).max(1), bh), if top { th.green } else { th.amber.with_alpha(0.6) });
        }
        ui.tooltip(id("evo-spark"), Rect::new(x, y, (bw * hist.len() as f64) as i32, gh), "Лучший результат по поколениям");
        y += gh + ui.px(12.0);
    }
    let admin = app.status.as_ref().is_some_and(|s| s.admin);
    if res.best.is_empty() {
        let f = ui.font(14.0, false);
        ui.text(x, y, f, th.faint, "Пока ничего не проверено");
        y += ui.lh(f) + ui.px(8.0);
    }
    let mut apply_b = None;
    let f = ui.font(13.0, false);
    for (i, b) in res.best.iter().enumerate() {
        ui.hline(x, y, w, th.line);
        y += ui.px(10.0);
        let fr = ui.font(16.0, true);
        ui.text(x, y, fr, th.faint, &(i + 1).to_string());
        let block = if !admin {
            Some("Нужны права администратора")
        } else if job.is_some() {
            Some("Идёт поиск — остановите его или дождитесь конца")
        } else if b.fixed == 0 && b.helped == 0 {
            Some("Этот вариант ничего не открывает")
        } else {
            None
        };
        let aw = ui.btn_w("Применить", true);
        let shw = if b.code.is_empty() { 0 } else { ui.tw(ui.font(12.0, true), "Поделиться") + ui.px(12.0) };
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
            let tw = ui.tw(ui.mono(12.0), s) + ui.px(16.0);
            let (tx, ty) = row.place(ui, tw.min(steps_w), ui.px(20.0));
            ui.tag(tx, ty, s, None, None);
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
            let c = if ms >= 400 { th.red } else if ms >= 200 { th.amber } else { th.muted };
            let lr = Rect::new(mx, my, ui.tw(f, "соединение 0000 мс"), ui.lh(f));
            mx += ui.text(mx, my, f, c, &format!("соединение {ms} мс")) + ui.px(16.0);
            ui.tooltip(id2(id("evo-lat"), &b.key), lr, "Сколько занимает установка защищённого соединения через эту стратегию: на медленных сайтах (один случайный выброс не в счёт), в среднем по проверкам. Меряется и как у curl, и как у браузера или Discord.
Чем меньше, тем быстрее открываются сайты. Секунды — это выпадение из звонка, когда Discord переподключается");
        }
        let ev = if b.evals > 1 { format!("проверено {} раза", b.evals) } else { "проверено 1 раз".into() };
        ui.text_fit(mx, my, sx0 + steps_w - mx, f, th.faint, &format!("{ev} · {}", b.origin));
        my += ui.lh(f);
        let by = y;
        let (ar, go) = ui.button(id2(id("evo-apply"), &b.key), x + w - aw, by, "Применить", if i == 0 { Btn::Solid } else { Btn::Normal }, block.is_none(), true);
        if let Some(why) = block {
            ui.tooltip(id2(id("evo-why"), &b.key), ar, why);
        }
        if go {
            apply_b = Some(b.clone());
        }
        if !b.code.is_empty() && ui.button(id2(id("evo-share"), &b.key), ar.x - shw, by + ui.px(5.0), "Поделиться", Btn::Link, true, true).1 {
            set_clipboard(&b.code);
            app.toast("Код скопирован — отправьте его другу");
        }
        y = my.max(ar.b()) + ui.px(10.0);
    }
    if let Some(b) = apply_b {
        apply(app, &b);
    }
    if !admin {
        let fr = ui.font(13.0, false);
        y += ui.px(6.0) + ui.para(x, y + ui.px(6.0), w, fr, th.red, "Применить нельзя: Пипо Алексей запущен без прав администратора — перезапустите его и разрешите запрос");
    } else if job.is_some() {
        y = hint(ui, x, y, w, "Применить можно после поиска — или нажмите «Остановить», результат сохранится");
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
    y = hint(ui, x, y, w, "Строка вида pipo:v1:fake:…|multisplit:… — её даёт кнопка «Поделиться». Что сработало у друга, у вас может не сработать: DPI у провайдеров разный. С другого компьютера в той же сети — применяйте сразу: стратегия будет точно такой же, а сайты из «своих целей» встанут в «Сплит». У друга с тем же провайдером надёжнее положить код в стартовое поколение — эволюция начнёт с него и доведёт под его подключение");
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
    if !imports.is_empty() && super::row_btn(ui, &mut row, id("evo-imp-clear"), "Очистить импорт", Btn::LinkDanger, admin && !app.job_running()) {
        app.run("evo-import", api::evolve_imports_clear, |app, ()| {
            if let Some(i) = &mut app.pages.evolve.info {
                i.imports.clear();
            }
        });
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

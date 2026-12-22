//! «Сервисы»: ChatGPT, Gemini и другие — через обратные прокси в hosts.

use std::collections::{BTreeMap, BTreeSet};

use crate::app::App;
use crate::core::api;
use crate::core::hosts::{HostCheck, Overview, SectionView};
use crate::ui::gfx::{Color, Icon, Rect};
use crate::ui::ui::{id, id2, Btn, Ui};

use super::{card, domains, hint, inline_banner, intro, plural, title, when, GAP};

#[derive(Default)]
pub struct State {
    loaded: bool,
    data: Option<Overview>,
    source: String,
    picked: BTreeSet<String>,
    query: String,
    checks: BTreeMap<String, HostCheck>,
}

pub fn load(app: &mut App) {
    if app.pages.services.loaded {
        return;
    }
    app.pages.services.loaded = true;
    app.run("hosts-load", || Ok(api::hosts_get()), sync);
}

fn sync(app: &mut App, d: Overview) {
    let st = &mut app.pages.services;
    st.source = if d.status.source.is_empty() { "geohide".into() } else { d.status.source.clone() };
    st.picked = d.status.sections.iter().cloned().collect();
    st.data = Some(d);
}

const CHECK: [&str; 3] = ["chatgpt.com", "gemini.google.com", "grok.com"];

pub fn draw(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let gap = ui.px(GAP);
    let mut y = intro(
        ui,
        x,
        y,
        w,
        "Сервисы",
        "ChatGPT, Gemini, Grok и другие сервисы сами закрыли доступ из России, запрет тут не поможет. Через hosts их домены направляются на обратные прокси из открытых списков. Claude и Anthropic не поддерживаются",
    ) + ui.px(20.0);
    let Some(data) = app.pages.services.data.clone() else {
        let f = ui.font(14.0, false);
        ui.text(x, y, f, ui.th.faint, "Загрузка…");
        return y + ui.lh(f);
    };
    let st = &data.status;
    if st.reverted {
        y = inline_banner(
            ui,
            x,
            y,
            w,
            &format!("Правил Пипо Алексея больше нет в hosts. Скорее всего, их откатил Защитник Windows (он считает такие правки «захватом hosts»). Добавьте файл {} в исключения Защитника и запишите правила заново", st.hosts_path),
            ui.th.red_soft,
        ) + gap;
    }
    let source = app.pages.services.source.clone();
    let Some(src) = data.sources.iter().find(|s| s.key == source).or(data.sources.first()).cloned() else { return y };
    let empty = src.sections.is_empty();

    // источник и что сейчас в hosts
    y = card(app, ui, x, y, w, |app, ui, x, y, w| {
        let th = ui.th;
        let name = data.sources.iter().find(|s| s.key == st.source).map(|s| s.name.clone()).unwrap_or_default();
        let sub = if st.in_hosts > 0 { format!("{} {} · {name}", st.sections.len(), plural(st.sections.len(), "сервис", "сервиса", "сервисов")) } else { "ничего".into() };
        let label = if empty { "Загрузить списки" } else { "Обновить списки" };
        // правая колонка ровно по своему содержимому — кнопка стоит у края карточки
        let side = ui.btn_w(label, false).max(ui.tw(ui.font(12.0, false), &sub));
        let ty = title(ui, x, y, "Источник", "") + ui.px(8.0);
        let opts: Vec<(&str, &str)> = data.sources.iter().map(|s| (s.key.as_str(), s.name.as_str())).collect();
        let (r, v) = ui.seg(id("svc-src"), x, ty, &opts, &src.key, true);
        if let Some(v) = v {
            app.pages.services.source = v;
            app.pages.services.picked.clear();
        }
        let upd = match src.updated {
            Some(t) => format!("Список от {}", when(t)),
            None => "Список ещё не загружен".into(),
        };
        let note = format!("{upd} · {}", src.page.trim_start_matches("https://"));
        let f = ui.font(13.0, false);
        let b = r.b() + ui.px(10.0) + ui.para(x, r.b() + ui.px(10.0), w - side - ui.px(16.0), f, th.muted, &note);
        // справа: состояние и кнопка
        let sx = x + w - side;
        let fe = ui.font(12.0, false);
        ui.text(sx, y, fe, th.faint, "Сейчас в hosts");
        let fb = ui.font(22.0, true);
        ui.text(sx, y + ui.lh(fe), fb, th.text, &st.in_hosts.to_string());
        ui.text(sx, y + ui.lh(fe) + ui.lh(fb), fe, th.faint, &sub);
        let by = y + ui.lh(fe) + ui.lh(fb) + ui.lh(fe) + ui.px(10.0);
        let busy = app.is_busy("hosts");
        if ui.button(id("svc-refresh"), sx, by, if busy { "Загружаю…" } else { label }, Btn::Normal, !busy && !app.job_running(), false).1 {
            app.run("hosts", api::hosts_refresh, |app, (d, errors)| {
                app.pages.services.data = Some(d);
                if errors.is_empty() {
                    app.toast("Списки обновлены");
                } else {
                    app.toast_err(errors.join("; "));
                }
            });
        }
        b.max(by + ui.btn_h(false))
    }) + gap;

    if !empty {
        y = card(app, ui, x, y, w, |app, ui, x, y, w| sections(app, ui, x, y, w, &src.sections)) + gap;
    }

    // быстрая проверка
    card(app, ui, x, y, w, |app, ui, x, y, w| {
        let th = ui.th;
        let mut y = title(ui, x, y, "Проверка", "");
        y = hint(ui, x, y, w, "Куда сейчас резолвится домен и отвечает ли он. После записи в hosts браузер нужно перезапустить");
        let fm = ui.mono(13.0);
        let f = ui.font(13.0, false);
        for d in CHECK {
            let bw = ui.btn_w("Проверить", true);
            let bh = ui.btn_h(true);
            ui.text(x, y + (bh - ui.lh(fm)) / 2, fm, th.text, d);
            if let Some(c) = app.pages.services.checks.get(d) {
                let s = format!("{} · {}", c.ip.as_deref().unwrap_or("—"), c.detail);
                ui.text_fit(x + ui.px(200.0), y + (bh - ui.lh(f)) / 2, w - ui.px(200.0) - bw - ui.px(12.0), f, if c.ok { th.teal } else { th.red }, &s);
            }
            let key: &'static str = match d {
                "chatgpt.com" => "chk-0",
                "gemini.google.com" => "chk-1",
                _ => "chk-2",
            };
            let busy = app.is_busy(key);
            if ui.button(id2(id("svc-check"), d), x + w - bw, y, if busy { "…" } else { "Проверить" }, Btn::Normal, !busy, true).1 {
                app.run(key, move || api::hosts_check(d), move |app, r| {
                    app.pages.services.checks.insert(d.to_string(), r);
                });
            }
            y += bh + ui.px(8.0);
        }
        y - ui.px(8.0)
    })
}

pub fn has_footer(app: &App) -> bool {
    app.pages.services.data.is_some()
}

/// Итог выбора и запись в hosts.
pub fn footer(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) {
    let Some(data) = app.pages.services.data.clone() else { return };
    let source = app.pages.services.source.clone();
    let Some(src) = data.sources.iter().find(|s| s.key == source).or(data.sources.first()).cloned() else { return };
    let (st, empty) = (&data.status, src.sections.is_empty());
    let pst = &app.pages.services;
    let a: BTreeSet<&String> = pst.picked.iter().collect();
    let b: BTreeSet<&String> = st.sections.iter().collect();
    let dirty = pst.source != st.source || a != b;
    let n = pst.picked.len();
    let f = ui.font(14.0, false);
    let bh = ui.btn_h(false);
    let admin = app.status.as_ref().is_some_and(|s| s.admin);
    let busy = app.is_busy("hosts") || app.job_running();
    let mut bx = x + w - ui.btn_w("Записать в hosts", false);
    if ui.button(id("svc-apply"), bx, y, "Записать в hosts", Btn::Solid, dirty && admin && !busy && !(empty && n > 0), false).1 {
        let names: Vec<String> = app.pages.services.picked.iter().cloned().collect();
        apply(app, names, src.name.clone());
    }
    if st.in_hosts > 0 {
        bx -= ui.px(8.0) + ui.btn_w("Убрать всё", false);
        if ui.button(id("svc-remove"), bx, y, "Убрать всё", Btn::Normal, admin && !busy, false).1 {
            apply(app, Vec::new(), src.name.clone());
        }
    }
    let line = format!("Выбрано {n} · {}", if dirty { "изменения не записаны" } else { "совпадает с hosts" });
    ui.text_fit(x, y + (bh - ui.lh(f)) / 2, bx - x - ui.px(16.0), f, ui.th.text, &line);
}

fn apply(app: &mut App, names: Vec<String>, src_name: String) {
    let n = names.len();
    let source = app.pages.services.source.clone();
    let (title, ok, body) = if n > 0 {
        (
            format!("Записать {n} {} в hosts?", plural(n, "сервис", "сервиса", "сервисов")),
            "Записать",
            format!("• Запросы к этим сервисам пойдут через обратные прокси {src_name}: владелец прокси видит, к какому сервису и с какого IP вы ходите (содержимое HTTPS — нет).\n• Это обход ограничений самих сервисов, а не РКН: их правила такое запрещают, аккаунт могут заблокировать.\n• Ваши строки в hosts не трогаю; исходный файл сохранён в data\\backups\\hosts.original."),
        )
    } else {
        ("Убрать все правила из hosts?".to_string(), "Убрать", "Блок Пипо Алексея будет удалён, остальное содержимое hosts останется.".to_string())
    };
    app.confirm(title, body, ok, n == 0, move |app| {
        app.run(
            "hosts",
            move || if names.is_empty() { api::hosts_remove() } else { api::hosts_apply(&source, &names) },
            move |app, d| {
                sync(app, d);
                app.toast(if n > 0 { "Записано в hosts. Перезапустите браузер" } else { "Правила убраны из hosts" });
            },
        );
    });
}

fn sections(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32, all: &[SectionView]) -> i32 {
    let th = ui.th;
    title(ui, x, y, "Все сервисы", &all.len().to_string());
    let sw = ui.px(260.0).min(w / 2);
    ui.edit(id("svc-q"), Rect::new(x + w - sw, y - ui.px(4.0), sw, ui.px(32.0)), &mut app.pages.services.query, "Поиск: сервис или домен", true);
    let mut y = y + ui.px(40.0);
    let q = app.pages.services.query.trim().to_lowercase();
    let visible: Vec<&SectionView> = all.iter().filter(|s| q.is_empty() || s.name.to_lowercase().contains(&q) || s.domains.iter().any(|d| d.contains(&q))).collect();
    if visible.is_empty() {
        let f = ui.font(14.0, false);
        ui.text(x, y, f, th.faint, "Ничего не найдено");
        return y + ui.lh(f);
    }
    let mut flip = None;
    for (gname, ai) in [("Нейросети", true), ("Остальное", false)] {
        let items: Vec<&&SectionView> = visible.iter().filter(|s| s.ai == ai).collect();
        if items.is_empty() {
            continue;
        }
        y = title(ui, x, y, gname, &items.len().to_string()) + ui.px(6.0);
        let cols = ((w + ui.px(8.0)) / ui.px(220.0)).max(1);
        let cw = (w - (cols - 1) * ui.px(8.0)) / cols;
        let ch = ui.px(52.0);
        for (i, s) in items.iter().enumerate() {
            let cx = x + (i as i32 % cols) * (cw + ui.px(8.0));
            let cy = y + (i as i32 / cols) * (ch + ui.px(8.0));
            let r = Rect::new(cx, cy, cw, ch);
            let on = app.pages.services.picked.contains(&s.name);
            if ui.click(id2(id("svc"), &s.name), r) {
                flip = Some(s.name.clone());
            }
            let hot = ui.hover(r);
            let (bg, line) = if on { (th.raised, th.text.with_alpha(0.3)) } else { (Color(0), if hot { th.line2 } else { th.line }) };
            ui.rrect(r, 10.0, bg, Some(line));
            let under = ui.under;
            ui.under = bg.over(th.panel);
            let b = ui.px(16.0);
            let br = Rect::new(cx + ui.px(12.0), cy + (ch - b) / 2, b, b);
            if on {
                ui.rrect(br, 4.0, th.text, None);
                ui.icon(br.x, br.y, 16.0, th.bg, Icon::Tick);
            } else {
                ui.rrect(br, 4.0, Color(0), Some(th.line2.with_alpha(0.9)));
            }
            let fn_ = ui.font(13.0, true);
            let fs = ui.font(12.0, false);
            let tx = br.r() + ui.px(10.0);
            let name = s.name.strip_suffix(" AI").unwrap_or(&s.name);
            ui.text_fit(tx, cy + ui.px(8.0), cx + cw - tx - ui.px(8.0), fn_, th.text, name);
            ui.text(tx, cy + ui.px(8.0) + ui.lh(fn_), fs, th.faint, &format!("{} {}", s.count, domains(s.count)));
            ui.under = under;
            let mut tip = s.domains.iter().take(8).cloned().collect::<Vec<_>>().join("\n");
            if s.domains.len() > 8 {
                tip += &format!("\n… и ещё {}", s.domains.len() - 8);
            }
            ui.tooltip(id2(id("svc-tip"), &s.name), r, &tip);
        }
        let rows = (items.len() as i32 + cols - 1) / cols;
        y += rows * (ch + ui.px(8.0)) + ui.px(8.0);
    }
    if let Some(n) = flip {
        let p = &mut app.pages.services.picked;
        if !p.remove(&n) {
            p.insert(n);
        }
    }
    y - ui.px(16.0)
}

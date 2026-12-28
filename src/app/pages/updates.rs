//! «Обновления»: сама программа, запрет Flowseal, стратегии kinlay0, TG WS Proxy и списки.

use crate::app::App;
use crate::core::api::{self, UpdateTarget};
use crate::core::jobs::Kind;
use crate::core::updater::Check;
use crate::ui::ui::{id, Btn, Ui};

use super::{card, fmt, hint, job_console, nets, row_btn, title, Row, GAP};

#[derive(Default)]
pub struct State;

fn message(d: Option<&Check>, tg: bool, pack: bool) -> String {
    let Some(d) = d else { return "Проверяю…".into() };
    if let Some(e) = &d.error {
        return e.clone();
    }
    if tg && !d.installed {
        return "Не установлен. Кнопка ниже скачает его в папку запрета".into();
    }
    if d.legacy {
        return "У вас zapret 1. Flowseal перешёл на ядро zapret2, старые стратегии с winws.exe больше не обновляются".into();
    }
    if pack && !d.installed {
        return format!("Не установлен. Кнопка ниже скачает стратегии в {}, и они появятся в общем списке на «Пульте»", d.dir.as_deref().unwrap_or("папку kinlay0"));
    }
    if !d.installed {
        return format!("Не установлен. Кнопка ниже скачает запрет в {}", d.dir.as_deref().unwrap_or("папку запрета"));
    }
    if d.newer {
        let date = released(d).map(|d| format!(" · {d}")).unwrap_or_default();
        return format!("Вышла новая версия{date}. Установится только после вашего подтверждения");
    }
    "У вас последняя версия".into()
}

/// Когда вышла: «28.12.2026».
fn released(d: &Check) -> Option<String> {
    let v: Vec<&str> = d.published.as_deref()?.get(..10)?.split('-').collect();
    (v.len() == 3).then(|| format!("{}.{}.{}", v[2], v[1], v[0]))
}

/// Номер новой версии без «v» из имени выпуска.
fn number(d: &Check) -> &str {
    d.latest.as_deref().unwrap_or("").trim_start_matches('v')
}

/// Сама программа.
fn own(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let d = app.updates.as_ref().map(|u| u.own.clone());
    let y = title(ui, x, y, "Пипо Алексей", &format!("у вас {}", api::VERSION));
    let newer = d.as_ref().is_some_and(|d| d.newer);
    let text = match &d {
        None => "Проверяю…".to_string(),
        Some(Check { error: Some(e), .. }) => e.clone(),
        Some(d) if newer => {
            let date = released(d).map(|d| format!(" от {d}")).unwrap_or_default();
            format!("Вышла {}{date}. Программа скачает её, проверит и перезапустится сама. Настройки, правила и запрет останутся как есть", number(d))
        }
        Some(_) => "Это последняя версия".into(),
    };
    let y = hint(ui, x, y, w, &text);
    let Some(d) = d else { return y - ui.px(12.0) };
    let busy = app.job_running() || app.is_busy("update");
    let mut row = Row::new(ui, x, y, w);
    if newer && row_btn(ui, &mut row, id("upd-own"), "Обновить и перезапустить", Btn::Solid, !busy) {
        run(app, UpdateTarget::Program);
    }
    if let Some(page) = d.page.filter(|_| row_btn(ui, &mut row, id("upd-notes"), "Что нового", Btn::Normal, true)) {
        api::open_page(&page);
    }
    row.bottom()
}

fn confirm_text(app: &App, t: UpdateTarget, d: &Check) -> (String, String, &'static str) {
    let running = app.status.as_ref().is_some_and(|s| s.zapret.service.as_deref() == Some("running"));
    let latest = d.latest.clone().unwrap_or_default();
    let local = d.local.clone().unwrap_or_else(|| "—".into());
    match t {
        UpdateTarget::Program => (
            format!("Обновить Пипо Алексея {local} → {}?", number(d)),
            "• Скачаю PipoAlexey.exe с GitHub и проверю sha256.\n• Заменю программу и запущу её заново. Настройки, правила и служба запрета не изменятся.".into(),
            "Обновить",
        ),
        UpdateTarget::Zapret => {
            let title = if d.legacy {
                format!("Перейти на zapret2: Flowseal {} → {latest}?", d.local.as_deref().unwrap_or(""))
            } else if !d.installed {
                format!("Установить запрет {latest}?")
            } else if d.newer {
                format!("Обновить запрет {local} → {latest}?")
            } else {
                format!("Переустановить запрет {latest}?")
            };
            let mut b = String::new();
            if d.installed && !d.newer {
                b += "У вас уже последняя версия, файлы будут перезаписаны той же версией.\n\n";
            }
            b += "• Скачаю релиз с GitHub и проверю sha256.\n• Остановлю запрет и драйвер WinDivert, сохраню бэкап заменяемых файлов в data\\backups.\n";
            if d.legacy {
                b += "• Flowseal теперь на ядре zapret2 (winws2.exe): старые стратегии с winws.exe и сам winws.exe уберу (копии останутся в бэкапе).\n";
            }
            b += "• Не трогаю: ваши *-user.txt, ipset-all.txt, игровые профили и настройки игрового фильтра.\n";
            b += if running { "• Служба останется с той же стратегией, если она есть в новой версии, и запустится снова." } else { "• Служба останется с той же стратегией, если она есть в новой версии, и не будет запущена, как и сейчас." };
            (title, b, "Скачать и установить")
        }
        UpdateTarget::Kinlay0 => {
            let title = if !d.installed {
                format!("Установить стратегии kinlay0 {latest}?")
            } else if d.newer {
                format!("Обновить kinlay0 {local} → {latest}?")
            } else {
                format!("Переустановить kinlay0 {latest}?")
            };
            let b = format!(
                "• Скачаю сборку {} с GitHub и проверю sha256: стратегии general*.bat на том же ядре zapret2 со своими winws2.exe и lua.\n• Папка: {}{}.\n• Стратегии появятся в общем списке на «Пульте» с пометкой [kinlay0]; списки, сплит и игровой фильтр у них общие с Flowseal.\n• На время установки запрет остановится{}.",
                d.repo.as_deref().unwrap_or("kinlay0"),
                d.dir.as_deref().unwrap_or(""),
                if d.installed { ", бэкап заменяемых файлов в data\\backups" } else { "" },
                if running { " и потом запустится снова" } else { "" }
            );
            (title, b, "Скачать и установить")
        }
        UpdateTarget::Tg => {
            let title = if d.installed {
                if d.newer { format!("Обновить TG WS Proxy {local} → {latest}?") } else { format!("Переустановить TG WS Proxy {latest}?") }
            } else {
                format!("Установить TG WS Proxy {latest}?")
            };
            let b = format!(
                "• Скачаю TgWsProxy_windows.exe с GitHub (Flowseal/tg-ws-proxy) и проверю sha256.\n• {}\n• Конфиг и secret в %APPDATA%\\TgWsProxy не меняются, Telegram переподключать не нужно.",
                if d.installed { "Остановлю прокси, старый exe сохраню в data\\backups." } else { "Положу его в папку запрета." }
            );
            (title, b, "Скачать и установить")
        }
        UpdateTarget::Ipset => (
            "Обновить списки?".into(),
            "Скачаю свежий ipset-service.txt от Flowseal, диапазоны стран из GeoIP-правил и префиксы ASN игр из RIPEstat. Ваши правила и профили наложатся поверх.".into(),
            "Обновить",
        ),
    }
}

fn run(app: &mut App, t: UpdateTarget) {
    let Some(u) = app.updates.clone() else {
        app.check_updates(true);
        return;
    };
    let d = match t {
        UpdateTarget::Program => u.own.clone(),
        UpdateTarget::Zapret | UpdateTarget::Ipset => u.zapret.clone(),
        UpdateTarget::Kinlay0 => u.kinlay0.clone(),
        UpdateTarget::Tg => u.tg.clone(),
    };
    let (title, body, ok) = confirm_text(app, t, &d);
    let version = if t == UpdateTarget::Ipset { None } else { d.latest.clone() };
    app.confirm(title, body, ok, false, move |app| {
        app.run("update", move || api::update_run(t, version), |app, job| app.watch(job));
    });
}

pub fn draw(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let th = ui.th;
    let gap = ui.px(GAP);
    let fh = ui.font(20.0, true);
    ui.text(x, y, fh, th.text, "Обновления");
    let checking = app.is_busy("updates");
    let l = if checking { "Проверяю…" } else { "Проверить сейчас" };
    let bw = ui.btn_w(l, false);
    if ui.button(id("upd-check"), x + w - bw, y, l, Btn::Normal, !checking, false).1 {
        app.check_updates(true);
    }
    // подпись держится у заголовка, а не у карточек; кнопка справа её не перекрывает
    let btn_b = y + ui.btn_h(false) + ui.px(16.0);
    let mut y = y + ui.lh(fh);
    if let Some(u) = &app.updates {
        if u.checked_at > 0.0 {
            let (_, _, _, h, mi) = crate::core::local_from_unix(u.checked_at);
            y = hint(ui, x, y, w - bw - ui.px(16.0), &format!("Проверено в {h:02}:{mi:02}. Проверка только сравнивает номера версий, ничего не скачивается")) + ui.px(8.0);
        }
    }
    let y = y.max(btn_b);
    let mut y = card(app, ui, x, y, w, own) + gap;
    let u = app.updates.clone();
    let busy = app.job_running() || app.is_busy("update");
    let cards: [(&str, String, Option<Check>, bool, bool, String, UpdateTarget); 3] = [
        (
            "Запрет · Flowseal",
            "Flowseal/zapret-discord-youtube".into(),
            u.as_ref().map(|u| u.zapret.clone()),
            false,
            false,
            if u.as_ref().is_some_and(|u| u.zapret.legacy) { "Перейти на zapret2".into() } else if u.as_ref().is_some_and(|u| !u.zapret.installed) { "Установить запрет".into() } else { "Обновить запрет".into() },
            UpdateTarget::Zapret,
        ),
        (
            "Стратегии kinlay0",
            u.as_ref().and_then(|u| u.kinlay0.repo.clone()).unwrap_or_else(|| "kinlay0".into()),
            u.as_ref().map(|u| u.kinlay0.clone()),
            false,
            true,
            if u.as_ref().is_some_and(|u| !u.kinlay0.installed) { "Установить kinlay0".into() } else { "Обновить kinlay0".into() },
            UpdateTarget::Kinlay0,
        ),
        ("TG WS Proxy", "Flowseal/tg-ws-proxy".into(), u.as_ref().map(|u| u.tg.clone()), true, false, if u.as_ref().is_some_and(|u| !u.tg.installed) { "Установить TG WS Proxy".into() } else { "Обновить TG WS Proxy".into() }, UpdateTarget::Tg),
    ];
    // карточки в ряд по ширине
    let cols = if w >= ui.px(900.0) { 3 } else if w >= ui.px(600.0) { 2 } else { 1 };
    let cw = (w - (cols - 1) * gap) / cols;
    // кнопки в ряду стоят на одной линии: место под текст — по самому длинному
    let msg_h = cards.iter().map(|c| ui.para_h(cw - ui.px(40.0), ui.font(13.0, false), &message(c.2.as_ref(), c.3, c.4))).max().unwrap_or(0);
    let mut row_b = y;
    let mut row_y = y;
    for (i, (t, repo, d, tg, pack, action, target)) in cards.into_iter().enumerate() {
        if i as i32 % cols == 0 && i > 0 {
            row_y = row_b + gap;
        }
        let cx = x + (i as i32 % cols) * (cw + gap);
        let b = card(app, ui, cx, row_y, cw, |app, ui, x, y, w| {
            let th = ui.th;
            let y = title(ui, x, y, t, "");
            let fs = ui.font(12.0, false);
            ui.text_fit(x, y, w, fs, th.faint, &repo);
            let mut y = y + ui.lh(fs) + ui.px(12.0);
            let fb = ui.font(16.0, true);
            let missing = d.as_ref().is_some_and(|d| !d.installed && !d.legacy);
            let local = d.as_ref().and_then(|d| d.local.clone()).filter(|_| !missing).unwrap_or_else(|| if missing { "нет".into() } else { "—".into() });
            let latest = d.as_ref().and_then(|d| d.latest.clone()).unwrap_or_else(|| "—".into());
            let half = w / 2;
            ui.text(x, y, fs, th.faint, "Установлен");
            ui.text(x + half, y, fs, th.faint, "На GitHub");
            y += ui.lh(fs);
            // отличается — старая версия гаснет, новая остаётся яркой
            let newer = d.as_ref().is_some_and(|d| d.newer);
            ui.text_fit(x, y, half - ui.px(8.0), fb, if newer { th.muted } else { th.text }, &local);
            ui.text_fit(x + half, y, half, fb, th.text, &latest);
            y += ui.lh(fb) + ui.px(10.0);
            let f = ui.font(13.0, false);
            let own_h = ui.para(x, y, w, f, th.muted, &message(d.as_ref(), tg, pack));
            y += if cols > 1 { msg_h } else { own_h } + ui.px(16.0);
            // последняя версия уже стоит — кнопка не обещает обновления, а предлагает переустановить
            let current = d.as_ref().is_some_and(|d| d.installed && !d.newer && d.local.is_some()) && !action.starts_with("Перейти");
            if current {
                let (r, go) = ui.button(id(t), x, y, "Переустановить", Btn::Normal, !busy, false);
                if go {
                    run(app, target);
                }
                r.b()
            } else {
                if ui.button(id(t), x, y, &action, if newer { Btn::Solid } else { Btn::Normal }, !busy, false).1 {
                    run(app, target);
                }
                y + ui.btn_h(false)
            }
        });
        row_b = row_b.max(b);
    }
    y = row_b + gap;
    y = card(app, ui, x, y, w, |app, ui, x, y, w| {
        let base = app.split.as_ref().map(|s| s.base_size).unwrap_or(0);
        let sub = if base > 0 { format!("{} {} в базе Flowseal", fmt(base), nets(base)) } else { String::new() };
        let y = title(ui, x, y, "Списки", &sub);
        let y = hint(ui, x, y, w, "Базовый IPSet Flowseal, диапазоны стран из GeoIP-правил и подсети игр по ASN. Ваши правила накладываются поверх");
        if ui.button(id("upd-ipset"), x, y, "Обновить списки", Btn::Normal, !busy, false).1 {
            run(app, UpdateTarget::Ipset);
        }
        y + ui.btn_h(false)
    }) + gap;
    // проверка связи журнала не пишет: вместо него был бы пустой чёрный прямоугольник
    if let Some(j) = app.job.clone().filter(|j| j.kind() != Kind::GameLink) {
        y = job_console(app, ui, x, y, w, &j);
    }
    y
}

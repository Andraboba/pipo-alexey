//! «Настройки»: работа в фоне, папки запрета и прокси, тема, масштаб, гайд, версия.

use crate::app::App;
use crate::core::vpns::Vpn;
use crate::core::{api, settings};
use crate::ui::gfx::Rect;
use crate::ui::theme;
use crate::ui::ui::{id, Btn, Ui};

use super::{card, hint, intro, kv, label, row_btn, title, vpn_kind, Row, GAP, VPN_KINDS};

#[derive(Default)]
pub struct State {
    loaded: bool,
    /// запускает ли Windows программу при входе; None — ещё не узнали
    autorun: Option<bool>,
    zdir: String,
    z2dir: String,
    tg: String,
}

pub fn load(app: &mut App) {
    let s = &app.settings;
    app.pages.settings = State { loaded: true, autorun: None, zdir: s.zapret_dir.clone(), z2dir: s.zapret2_dir.clone(), tg: s.tg_exe.clone().unwrap_or_default() };
    app.run("autorun", || Ok(api::autorun()), |app, on| app.pages.settings.autorun = Some(on));
}

pub fn draw(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    if !app.pages.settings.loaded {
        load(app);
    }
    let gap = ui.px(GAP);
    let y = intro(ui, x, y, w, "Настройки", "") + ui.px(16.0);
    let y = card(app, ui, x, y, w, background) + gap;
    let y = card(app, ui, x, y, w, paths) + gap;
    let y = card(app, ui, x, y, w, transfer) + gap;
    let y = card(app, ui, x, y, w, look) + gap;
    card(app, ui, x, y, w, |app, ui, x, y, w| {
        let y = title(ui, x, y, "О программе", "") + ui.px(8.0);
        let rows = [("Версия", format!("Пипо Алексей {}", api::VERSION)), ("Данные", settings::data_dir().display().to_string())];
        let mut y = kv(ui, x, y, w, &rows) + ui.px(16.0);
        if app.settings.in_one_folder() {
            let about = "Программа, наборы и данные лежат в одной папке. Её можно перенести целиком: остановите запрет, перенесите и запустите программу на новом месте";
            y = hint(ui, x, y - ui.px(8.0), w, about);
        }
        let mut row = Row::new(ui, x, y, w);
        if row_btn(ui, &mut row, id("s-tour"), "Пройти гайд ещё раз", Btn::Normal, true) {
            app.tour = Some(0);
            app.go(crate::app::Tab::Panel);
        }
        if row_btn(ui, &mut row, id("s-log"), "Показать журнал", Btn::Normal, true) {
            api::show_log();
        }
        row.bottom()
    })
}

/// Что программа помнит о сетях.
fn by_network(app: &App) -> String {
    let known = &app.settings.places.known;
    if !app.settings.by_network || known.is_empty() {
        return "Дома одна, на работе или с раздачей телефона другая. Программа запомнит, что вы выбрали в каждой сети, и вернёт сама".into();
    }
    let list: Vec<String> = known.iter().take(4).map(|p| format!("«{}» — {}", p.name, p.strategy)).collect();
    let more = known.len().saturating_sub(list.len());
    format!("{}{}. Чтобы поменять, выберите другую стратегию, пока подключены к этой сети", list.join(", "), if more > 0 { format!(" и ещё {more}") } else { String::new() })
}

/// Что программа делает, когда окно закрыто.
fn background(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let y = title(ui, x, y, "Работа в фоне", "") + ui.px(12.0);
    let admin = app.status.as_ref().is_some_and(|s| s.admin);
    let (autorun, busy) = (app.pages.settings.autorun, app.is_busy("autorun"));
    let (y, v) = option(ui, x, y, w, "s-autorun", autorun == Some(true), autorun.is_some() && admin && !busy, "Запускать вместе с Windows",
        "Окно не откроется, появится только значок в трее. Прав администратора при входе не спросит");
    if let Some(on) = v {
        app.run("autorun", move || api::autorun_set(on), |app, on| {
            app.pages.settings.autorun = Some(on);
            app.toast(if on { "Пипо Алексей будет запускаться вместе с Windows" } else { "Запуск вместе с Windows выключен" });
        });
    }
    let (y, v) = option(ui, x, y, w, "s-vpn", app.settings.vpn_switch, admin, VPN_SWITCH,
        "VPN включился — запрет выключится, VPN выключился — запустится снова: вместе они мешают друг другу. При рабочем VPN запрет остаётся: закрытых сайтов такой VPN не открывает. Работает, пока программа запущена, хотя бы в трее");
    if let Some(on) = v {
        follow_vpn(app, on);
    }
    let y = known_vpns(app, ui, x, y, w);
    let (y, v) = option(ui, x, y, w, "s-nets", app.settings.by_network, admin, "Своя стратегия для каждой сети", &by_network(app));
    if let Some(on) = v {
        app.settings.by_network = on;
        app.save_ui(move |s| s.by_network = on);
        app.refresh_status(); // запомнить нынешнюю сеть сразу
    }
    let (y, v) = option(ui, x, y, w, "s-notify", app.settings.notify, true, "Уведомления Windows",
        "Когда закончился подбор, остановился запрет, сменилась стратегия вслед за сетью, нашёлся закрытый сайт или вышло обновление. Только если окна программы не видно");
    if let Some(on) = v {
        app.settings.notify = on;
        app.save_ui(move |s| s.notify = on);
    }
    y - ui.px(20.0)
}

/// Какие VPN здесь включали и для чего каждый.
fn known_vpns(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let all: Vec<Vpn> = app.settings.vpns.all().iter().map(|k| k.vpn.clone()).collect();
    let now = app.status.as_ref().and_then(|s| s.vpn.as_ref()).map(|v| v.id.clone());
    let (f, fs, gap) = (ui.font(14.0, false), ui.font(12.0, false), ui.px(12.0));
    let kind_w = VPN_KINDS.iter().map(|(_, l)| ui.tw(fs, l) + ui.px(16.0)).sum::<i32>() + ui.px(6.0);
    let mut y = y - ui.px(8.0);
    for vpn in &all {
        let wide = w - kind_w - gap >= ui.px(220.0); // тесно — выбор под именем
        let name_w = if wide { w - kind_w - gap } else { w };
        let on = if now.as_ref() == Some(&vpn.id) { "включён" } else { "" };
        let on_w = if on.is_empty() { 0 } else { ui.tw(fs, on) + gap };
        let (row_h, lh) = (ui.px(32.0), ui.lh(f));
        let ty = if wide { y + (row_h - lh) / 2 } else { y };
        let tw = ui.tw(f, vpn.name()).min(name_w - on_w);
        ui.text_fit(x, ty, tw, f, ui.th.text, vpn.name());
        ui.text(x + tw + gap, ty + (lh - ui.lh(fs)) / 2, fs, ui.th.faint, on);
        let (kx, ky) = if wide { (x + w - kind_w, y) } else { (x, y + lh + ui.px(6.0)) };
        y = vpn_kind(app, ui, kx, ky, vpn, true).b() + ui.px(8.0);
    }
    let about = if all.is_empty() {
        "Включите VPN, и он появится здесь: отметите, рабочий он или для выхода в сеть"
    } else {
        "VPN, который ведёт только к серверам компании, здесь не появится: запрету он не мешает"
    };
    hint(ui, x, y - ui.px(4.0), w, about) + ui.px(8.0)
}

pub const VPN_SWITCH: &str = "Переключать запрет вслед за VPN";

pub fn follow_vpn(app: &mut App, on: bool) {
    app.settings.vpn_switch = on;
    app.save_ui(move |s| s.vpn_switch = on);
}

/// Переключатель с пояснением под ним. → (низ с отступом, новое значение)
#[allow(clippy::too_many_arguments)]
fn option(ui: &mut Ui, x: i32, y: i32, w: i32, key: &str, on: bool, enabled: bool, name: &str, about: &str) -> (i32, Option<bool>) {
    let (r, v) = ui.switch(id(key), x, y, on, enabled, name);
    (hint(ui, x, r.b(), w, about) + ui.px(8.0), v)
}

fn field(ui: &mut Ui, key: &str, x: i32, y: i32, w: i32, text: &mut String, placeholder: &str) -> i32 {
    let r = Rect::new(x, y, w, ui.px(36.0));
    ui.edit(id(key), r, text, placeholder, true);
    r.b()
}

fn paths(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let busy = app.is_busy("settings");
    let st = &mut app.pages.settings;
    let y = title(ui, x, y, "Папки", "") + ui.px(12.0);
    let mut y = label(ui, x, y, "Папка запрета (Flowseal)");
    y = field(ui, "s-zdir", x, y, w, &mut st.zdir, r"C:\Zapret");
    y = hint(ui, x, y, w, "Основной набор: service.bat, bin\\winws2.exe и lists\\. Списки, игровой фильтр и сплит отсюда работают для всех стратегий") + ui.px(8.0);
    y = label(ui, x, y, "Папка стратегий kinlay0");
    y = field(ui, "s-z2dir", x, y, w, &mut st.z2dir, r"C:\Zapret2");
    y = hint(ui, x, y, w, "Дополнительный набор стратегий на том же ядре zapret2. У него свои bin\\winws2.exe и lua\\, поэтому папка отдельная. Если его ещё нет, установите во вкладке «Обновления», папка создастся сама") + ui.px(8.0);
    y = label(ui, x, y, "Путь к TgWsProxy.exe");
    y = field(ui, "s-tg", x, y, w, &mut st.tg, "Если пусто, ищу рядом с запретом") + ui.px(16.0);
    let (zd, z2, tg) = (st.zdir.trim().to_string(), st.z2dir.trim().to_string(), st.tg.trim().to_string());
    if ui.button(id("s-save"), x, y, "Сохранить", Btn::Solid, !busy, false).1 {
        app.run("settings", move || api::settings_save(&zd, &z2, &tg), |app, (s, warn)| {
            app.settings = s;
            app.toast(warn.unwrap_or("Сохранено"));
            app.refresh_status();
            app.load_split();
        });
    }
    y + ui.btn_h(false)
}

/// Перенос на другой компьютер одним файлом.
fn transfer(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let y = title(ui, x, y, "Перенос на другой компьютер", "");
    let about = "Правила «Сплита», игры, найденные «Эволюцией» стратегии и настройки одним файлом. Пригодится и перед переустановкой Windows, и чтобы поделиться с другом";
    let y = hint(ui, x, y - ui.px(2.0), w, about);
    let admin = app.status.as_ref().is_some_and(|s| s.admin);
    let free = !app.is_busy("transfer") && !app.job_running();
    let mut row = Row::new(ui, x, y, w);
    if row_btn(ui, &mut row, id("s-save-file"), "Сохранить в файл", Btn::Normal, free) {
        app.run("transfer", api::transfer_save, |app, saved| {
            if let Some(path) = saved {
                app.toast(format!("Сохранено: {}", path.display()));
            }
        });
    }
    if row_btn(ui, &mut row, id("s-load-file"), "Загрузить из файла", Btn::Normal, free && admin) {
        app.run("transfer", api::transfer_open, |app, parcel| {
            let Some(p) = parcel else { return };
            let body = format!(
                "В файле от {}: {}.\n\nПравила, игры и стратегии добавятся к вашим. Если правило у вас уже есть, маршрут станет как в файле. Настройки заменятся: игровой фильтр, режимы IPSet и YouTube WS, сайты на «Пульте», переключение вслед за VPN и сетью, уведомления, вид.\n\nНынешнее сохраню в data\\backups. Если загрузить его этой же кнопкой, маршруты и настройки вернутся, а добавленное останется.",
                p.made,
                p.contents()
            );
            app.confirm("Загрузить из файла?", body, "Загрузить", false, move |app| app.run("transfer", move || api::transfer_apply(&p), received));
        });
    }
    row.bottom()
}

fn received(app: &mut App, t: api::Transferred) {
    app.settings = t.settings;
    app.apply_split(t.split);
    app.set_zapret(t.status);
    let here = |name: &String| app.status.as_ref().is_some_and(|s| s.zapret.strategies.contains(name));
    let mut said = vec!["Загружено".to_owned()];
    if let Some(s) = t.done.strategy {
        let next = if here(&s) { "выбрать её можно на «Пульте»" } else { "а здесь её нет: установите или обновите наборы на вкладке «Обновления»" };
        said.push(format!("Там стояла стратегия «{s}», {next}"));
    }
    app.toast(said.join(". "));
    if !t.done.trouble.is_empty() {
        app.toast_err(format!("Не всё получилось: {}", t.done.trouble.join("; ")));
    }
}

fn look(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let y = title(ui, x, y, "Внешний вид", "") + ui.px(12.0);
    let mut y = label(ui, x, y, "Тема");
    let pref = app.settings.ui_theme.clone();
    let (r, v) = ui.seg(id("s-theme"), x, y, &[("system", "Как в Windows"), ("dark", "Тёмная"), ("light", "Светлая")], &pref, true);
    if let Some(v) = v {
        app.settings.ui_theme = v.clone();
        app.save_ui(move |s| s.ui_theme = v);
    }
    let note = if pref == "system" {
        format!("Сейчас в Windows {}", if theme::system_light() { "светлая тема" } else { "тёмная тема" })
    } else {
        "Не зависит от темы Windows".into()
    };
    y = hint(ui, x, r.b(), w, &note) + ui.px(8.0);
    y = label(ui, x, y, "Масштаб интерфейса");
    let scale = app.settings.ui_scale.clone();
    let (r, v) = ui.seg(id("s-scale"), x, y, &[("0.9", "90%"), ("1", "100%"), ("1.1", "110%"), ("1.25", "125%"), ("1.4", "140%")], &scale, true);
    if let Some(v) = v {
        app.settings.ui_scale = v.clone();
        app.save_ui(move |s| s.ui_scale = v);
    }
    // hint добавляет отступ под следующий блок — у последнего он лишний
    hint(ui, x, r.b(), w, "Если текст кажется мелким или крупным на вашем мониторе. Системный масштаб Windows уже учтён") - ui.px(12.0)
}

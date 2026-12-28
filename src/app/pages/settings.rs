//! «Настройки»: папки запрета и прокси, тема, масштаб, гайд, версия.

use crate::app::App;
use crate::core::api;
use crate::ui::gfx::Rect;
use crate::ui::theme;
use crate::ui::ui::{id, Btn, Ui};

use super::{card, hint, intro, kv, label, row_btn, title, Row, GAP};

#[derive(Default)]
pub struct State {
    loaded: bool,
    zdir: String,
    z2dir: String,
    tg: String,
}

pub fn load(app: &mut App) {
    let s = &app.settings;
    app.pages.settings = State { loaded: true, zdir: s.zapret_dir.clone(), z2dir: s.zapret2_dir.clone(), tg: s.tg_exe.clone().unwrap_or_default() };
}

pub fn draw(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    if !app.pages.settings.loaded {
        load(app);
    }
    let gap = ui.px(GAP);
    let y = intro(ui, x, y, w, "Настройки", "") + ui.px(16.0);
    let y = card(app, ui, x, y, w, paths) + gap;
    let y = card(app, ui, x, y, w, look) + gap;
    card(app, ui, x, y, w, |app, ui, x, y, w| {
        let y = title(ui, x, y, "О программе", "") + ui.px(8.0);
        let rows = [("Версия", format!("Пипо Алексей {}", api::VERSION)), ("Данные", crate::core::settings::data_dir().display().to_string())];
        let y = kv(ui, x, y, w, &rows) + ui.px(16.0);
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
        app.run("settings", move || api::settings_save(&zd, &z2, &tg), |app, (s, replaces)| {
            app.settings = s;
            app.toast(if replaces {
                "Сохранено. Правила «Сплита» заменят списки этой папки, копия будет в data\\backups"
            } else {
                "Сохранено"
            });
            app.refresh_status();
            app.load_split();
        });
    }
    y + ui.btn_h(false)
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

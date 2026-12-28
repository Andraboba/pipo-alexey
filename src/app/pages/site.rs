//! «Сайт не открывается?»: одно поле, причина и кнопка, которая чинит.

use crate::app::{App, Tab};
use crate::core::api;
use crate::core::doctor::{Cause, Fix, Report};
use crate::core::lights::Via;
use crate::ui::gfx::Rect;
use crate::ui::ui::{id, id2, Btn, Ui};

use super::panel::big_lamp;
use super::lights::OTHER_VPN;
use super::{hint, lights, title, Row};

#[derive(Default)]
pub struct State {
    pub site: String,
    pub report: Option<Report>,
    /// пока проверялся прежний сайт, спросили о другом
    again: bool,
}

/// Перейти к проверке этого сайта.
pub fn open(app: &mut App, site: &str) {
    app.pages.site.site = site.trim().to_owned();
    app.go(Tab::Diag);
    check(app);
}

fn check(app: &mut App) {
    let site = app.pages.site.site.trim().to_owned();
    if site.is_empty() {
        app.toast_err("Введите адрес сайта");
        return;
    }
    app.pages.site.report = None;
    if app.is_busy("site") {
        app.pages.site.again = true;
        return;
    }
    app.run("site", move || Ok(api::site_check(&site)), |app, r| match r {
        _ if std::mem::take(&mut app.pages.site.again) => check(app),
        Ok(r) => app.pages.site.report = Some(r),
        Err(e) => app.toast_err(e.0),
    });
}

pub fn draw(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let y = title(ui, x, y, "Сайт не открывается?", "");
    let y = hint(ui, x, y - ui.px(2.0), w, "Найду, что мешает: подмена DNS, блокировка провайдером или сам сайт. Если это чинится, предложу кнопку");
    let checking = app.is_busy("site");
    let curing = app.is_busy("site-fix") || app.is_busy("dns-set");
    let label = if checking { "Проверяю…" } else { "Найти причину" };
    let bw = ui.btn_w(label, false);
    let field = Rect::new(x, y, w - bw - ui.px(8.0), ui.px(36.0));
    let (_, enter) = ui.edit(id("site"), field, &mut app.pages.site.site, "example.com или ссылка на страницу", true);
    let can = !checking && !curing && !app.job_running();
    // нашлось чем чинить — главная кнопка уже ниже
    let cure = app.pages.site.report.as_ref().is_some_and(|r| !r.fixes.is_empty());
    let kind = if cure { Btn::Normal } else { Btn::Solid };
    let (b, go) = ui.button(id("site-run"), field.r() + ui.px(8.0), y, label, kind, can, false);
    if go || (enter && can) {
        check(app);
    }
    if checking || curing {
        let y = b.b() + ui.px(16.0);
        ui.progress(Rect::new(x, y, w, ui.px(4.0)), None);
        let text = if curing { "Чиню, потом проверю ещё раз" } else { "Иду той же дорогой, что браузер. Открытый сайт видно за пару секунд, закрытый — до полуминуты" };
        return hint(ui, x, y + ui.px(6.0), w, text) - ui.px(12.0);
    }
    match app.pages.site.report.clone() {
        Some(r) => result(app, ui, x, b.b() + ui.px(16.0), w, &r),
        None => b.b(),
    }
}

fn result(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32, r: &Report) -> i32 {
    let th = ui.th;
    ui.hline(x, y, w, th.line);
    let y = y + ui.px(16.0);
    let s = say(r);
    let (fb, f, fs) = (ui.font(15.0, true), ui.font(13.0, false), ui.font(12.0, false));
    big_lamp(ui, x, y + ui.px(4.0), s.lamp, true);
    let tx = x + ui.px(48.0);
    let host = if r.found.host == r.asked { r.asked.clone() } else { format!("{} → {}", r.asked, r.found.host) };
    let road = lights::road(ui, x + w, y, r.road.via);
    ui.text_fit(tx, y, road - ui.px(12.0) - tx, f, th.muted, &host);
    let mut y = y + ui.lh(f) + ui.px(2.0);
    y += ui.para(tx, y, x + w - tx, fb, th.text, &s.title) + ui.px(6.0);
    y += ui.para(tx, y, x + w - tx, f, th.muted, &s.text) + ui.px(12.0);
    // из чего сделан вывод
    let mut row = Row::new(ui, tx, y, x + w - tx);
    for s in &r.found.steps {
        let c = if s.ok { th.green } else { th.red };
        let text = ui.fonts.ellipsize(fs, &format!("{}: {}", s.name, s.text), x + w - tx - ui.px(16.0));
        let (cx, cy) = row.place(ui, ui.tw(fs, &text) + ui.px(16.0), ui.px(24.0));
        let chip = Rect::new(cx, cy, ui.tw(fs, &text) + ui.px(16.0), ui.px(24.0));
        let bg = c.with_alpha(0.12).over(th.panel);
        ui.rrect(chip, 6.0, bg, Some(c.with_alpha(0.35)));
        let under = std::mem::replace(&mut ui.under, bg);
        ui.text(cx + ui.px(8.0), cy + (chip.h - ui.lh(fs)) / 2, fs, th.text, &text);
        ui.under = under;
    }
    y = row.bottom();
    if r.fixes.is_empty() {
        return y;
    }
    let free = !app.job_running() && !app.zapret_busy();
    let mut row = Row::new(ui, tx, y + ui.px(16.0), x + w - tx);
    for (i, fix) in r.fixes.iter().enumerate() {
        let label = label(fix, r);
        let (bx, by) = row.place(ui, ui.btn_w(label, false), ui.btn_h(false));
        let kind = if i == 0 { Btn::Solid } else { Btn::Normal };
        if ui.button(id2(id("site-fix"), label), bx, by, label, kind, free, false).1 {
            apply(app, fix.clone());
        }
    }
    row.bottom()
}

fn label(f: &Fix, r: &Report) -> &'static str {
    match f {
        Fix::Cover(_) if r.road.running => "Пустить через запрет",
        Fix::Cover(_) => "Включить запрет",
        Fix::Direct(_) => "Пустить напрямую",
        Fix::Scan(_) => "Подобрать стратегию",
        Fix::SecureDns => "Включить шифрованный DNS",
        Fix::UsualDns => "Вернуть прежний DNS",
        Fix::Services => "Открыть «Сервисы»",
        Fix::Install => "Выбрать стратегию",
        Fix::Rules => "Открыть «Сплит»",
    }
}

fn apply(app: &mut App, f: Fix) {
    match f {
        Fix::Cover(hosts) => reroute(app, hosts, true, |app, _| check(app)),
        Fix::Direct(hosts) => reroute(app, hosts, false, |app, _| check(app)),
        Fix::Scan(hosts) => super::scan::aim(app, &hosts),
        Fix::SecureDns => super::diag::set_dns(app, true, check),
        Fix::UsualDns => super::diag::set_dns(app, false, check),
        Fix::Services => app.go(Tab::Services),
        Fix::Install => app.go(Tab::Panel),
        Fix::Rules => app.go(Tab::Split),
    }
}

/// Пустить сайты через запрет или мимо него. then — что сделать потом; второе значение — работает ли теперь запрет.
pub(super) fn reroute(app: &mut App, hosts: Vec<String>, through: bool, then: impl FnOnce(&mut App, bool) + Send + 'static) {
    app.run("site-fix", move || api::site_route(&hosts, through), move |app, (snap, status)| {
        let on = status.service.as_deref() == Some("running");
        app.restart_needed &= !on; // он только что запущен заново
        app.apply_split((snap, false));
        app.set_zapret(status);
        then(app, on);
    });
}

/// Что сказать рядом с большой лампой.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Say {
    pub lamp: &'static str,
    pub title: String,
    pub text: String,
}

fn say(r: &Report) -> Say {
    const BROWSER: &str = "Если в браузере его всё равно нет, перезапустите браузер: он мог запомнить неудачу";
    let via = r.road.via;
    let vpn = via == Via::Vpn;
    // что делать с тем, что закрыл провайдер
    let (it, its) = match &r.found.cause {
        Cause::Parts(p) if p.len() > 1 => ("эти серверы", "этих серверов"),
        Cause::Parts(_) => ("этот сервер", "этого сервера"),
        _ => ("этот сайт", "этого сайта"),
    };
    let closed = match via {
        Via::Vpn => format!("Через VPN то же самое. {OTHER_VPN}"),
        Via::Zapret => {
            let direct = if r.fixes.iter().any(|f| matches!(f, Fix::Direct(_))) { ". Если раньше всё открывалось и без запрета, пустите напрямую" } else { "" };
            format!("Запрет берёт {it}, но стратегия не справляется: подберите другую{direct}")
        }
        _ if !r.road.installed => "Это обходит запрет, но служба не установлена. Выберите стратегию на «Пульте»".into(),
        _ if r.road.barred => format!("Запрет обошёл бы это, но другое правило в «Сплите» пускает {it} напрямую"),
        Via::Past => format!("Запрет работает, но {its} нет в его списках"),
        Via::Direct => "Это обходит запрет, а он сейчас выключен".into(),
    };
    let (lamp, title, text): (_, String, String) = match &r.found.cause {
        Cause::Open => match via {
            Via::Vpn => ("green", "Открывается через VPN".into(), "Без VPN может быть иначе. Чтобы узнать, выключите его и проверьте ещё раз".into()),
            Via::Zapret => ("green", "Открывается через запрет".into(), BROWSER.into()),
            _ => ("green", "Открывается и без запрета".into(), format!("Провайдер этот сайт не закрывает. {BROWSER}")),
        },
        Cause::Parts(hosts) => {
            ("half", "Открывается, но не целиком".into(), format!("Провайдер закрыл серверы, с которых сайт берёт картинки, стили или скрипты: {}. {closed}", hosts.join(", ")))
        }
        Cause::Offline => {
            let what = if vpn { "VPN" } else { "подключение" };
            ("", "Нет интернета".into(), format!("Не отвечают и ya.ru, и vk.com. Проверьте {what}"))
        }
        Cause::NoSuchSite => ("", "Такого сайта нет".into(), "Этого имени не знает ни один сервер DNS. Проверьте, нет ли в адресе опечатки".into()),
        Cause::Dns if vpn => ("red", "Адрес сайта неверный".into(), format!("Адреса сайтов сейчас выдаёт VPN, и этот он не знает. {OTHER_VPN}")),
        Cause::Dns => {
            let how = if r.fixes.is_empty() { "Включите «Безопасный DNS» в настройках браузера" } else { "Нужен шифрованный DNS: его провайдер не прочитает и не подменит" };
            ("red", "Провайдер подменяет адрес сайта".into(), format!("Браузер идёт не туда ещё до того, как вмешается запрет, поэтому запрет не поможет. {how}"))
        }
        Cause::DnsSilent => {
            let how = match r.fixes.first() {
                Some(Fix::UsualDns) => "Молчит шифрованный DNS, который включила программа: верните прежний",
                Some(Fix::SecureDns) => "Шифрованный идёт другой дорогой, включите его",
                _ if vpn => OTHER_VPN,
                _ => "Перезагрузите роутер",
            };
            ("red", "DNS не отвечает".into(), format!("Интернет есть, но узнать адрес сайта Windows не у кого. {how}"))
        }
        Cause::Hosts => {
            let text = "Файл hosts для Windows важнее DNS, а сервер, который там записан, не отвечает. Обновите список или снимите сервис на вкладке «Сервисы»";
            ("red", "В файле hosts записан неработающий адрес".into(), text.into())
        }
        Cause::Name => ("red", "Провайдер обрывает соединение по имени сайта".into(), format!("Пока имя не названо, сервер отвечает. {closed}")),
        Cause::Freeze => ("red", "Соединение замирает на полпути".into(), format!("Сервер начал отвечать и замолчал: так провайдеры душат зарубежные сайты. {closed}")),
        Cause::Address if vpn => ("red", "Сервер сайта не отвечает".into(), format!("Не отвечает и через VPN: похоже, сайт не работает. {OTHER_VPN}")),
        Cause::Address => {
            let text = "Провайдер закрыл сам адрес, или сайт не работает. Запрет тут не поможет: он меняет содержимое пакетов, а до этого сервера не доходит ни один. Откроется через VPN — значит, закрыл провайдер";
            ("red", "Сервер сайта не отвечает".into(), text.into())
        }
        Cause::Cert => {
            let text = "Браузер предупредит об этом и сайт не откроет. Виноват сам сайт, или кто-то встал между вами и ним: не вводите там паролей";
            ("red", "У сайта чужой или просроченный сертификат".into(), text.into())
        }
        Cause::Refused(code) => {
            let how = if vpn {
                "Возможно, сайту не нравится адрес вашего VPN. Попробуйте другой сервер или откройте сайт без VPN"
            } else {
                "Запрет не поможет: так сайты закрываются от посетителей из России. Нужен VPN, а для ChatGPT и похожих есть вкладка «Сервисы»"
            };
            ("half", format!("Сайт сам отвечает отказом: код {code}"), format!("Провайдер ни при чём. {how}. Если в браузере сайт открыт, всё в порядке: некоторые отказывают только проверкам"))
        }
        Cause::Broken(code) => ("half", format!("Сбой на самом сайте: код {code}"), "С соединением всё в порядке, ошибка на той стороне. Попробуйте позже".into()),
    };
    Say { lamp, title, text }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::doctor::{Finding, Road};

    fn report(cause: Cause, via: Via, fixes: &[Fix]) -> Report {
        let road = Road { via, installed: true, running: matches!(via, Via::Zapret | Via::Past), barred: false, bound: false };
        Report { asked: "site.com".into(), found: Finding::told("site.com", cause), road, fixes: fixes.to_vec(), at: 0.0 }
    }

    #[test]
    fn advice_matches_the_road() {
        let text = |cause, via, fixes: &[Fix]| say(&report(cause, via, fixes)).text;
        let site = || vec!["site.com".to_string()];
        assert!(text(Cause::Name, Via::Direct, &[Fix::Cover(site())]).ends_with("а он сейчас выключен"));
        assert!(text(Cause::Name, Via::Past, &[Fix::Cover(site())]).ends_with("нет в его списках"));
        assert!(text(Cause::Freeze, Via::Zapret, &[Fix::Scan(site())]).contains("стратегия не справляется"));
        assert!(text(Cause::Dns, Via::Direct, &[Fix::SecureDns]).ends_with("не прочитает и не подменит"));
        assert!(text(Cause::Dns, Via::Direct, &[]).ends_with("в настройках браузера"));
        assert!(text(Cause::DnsSilent, Via::Direct, &[Fix::UsualDns]).ends_with("верните прежний"));
        let mut r = report(Cause::Name, Via::Direct, &[Fix::Install]);
        r.road.installed = false;
        assert!(say(&r).text.ends_with("Выберите стратегию на «Пульте»"));
        let parts = |hosts: &[&str]| Cause::Parts(hosts.iter().map(|h| h.to_string()).collect());
        assert!(text(parts(&["a.com"]), Via::Past, &[]).ends_with("этого сервера нет в его списках"));
        assert!(text(parts(&["a.com", "b.com"]), Via::Past, &[]).ends_with("этих серверов нет в его списках"));
        // напрямую — только когда это поможет
        assert!(!text(Cause::Name, Via::Zapret, &[Fix::Scan(site())]).contains("напрямую"));
        assert!(text(Cause::Name, Via::Zapret, &[Fix::Scan(site()), Fix::Direct(site())]).ends_with("пустите напрямую"));
        // про VPN — только когда он включён, и наоборот
        for cause in [Cause::Open, Cause::Offline, Cause::Dns, Cause::DnsSilent, Cause::Name, Cause::Freeze, Cause::Address, Cause::Refused(403)] {
            assert!(text(cause.clone(), Via::Vpn, &[]).contains("VPN"), "{cause:?}");
            assert!(!text(cause.clone(), Via::Vpn, &[]).contains("запрет"), "{cause:?}: через VPN запрет ни при чём");
        }
    }

    #[test]
    fn button_says_what_will_happen() {
        let cover = Fix::Cover(vec!["site.com".into()]);
        assert_eq!(label(&cover, &report(Cause::Name, Via::Past, &[])), "Пустить через запрет");
        assert_eq!(label(&cover, &report(Cause::Name, Via::Direct, &[])), "Включить запрет");
    }
}

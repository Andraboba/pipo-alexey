//! «Диагностика»: почему не открывается сайт, шифрованный DNS и подменяет ли провайдер обычный.

use crate::app::App;
use crate::core::api;
use crate::core::dnscheck::{Report, Row as DRow};
use crate::core::dnsset;
use crate::ui::gfx::Rect;
use crate::ui::ui::{id, id2, Btn, Ui};

use super::panel::big_lamp;
use super::site::Say;
use super::{card, domains, hint, inline_banner, intro, site, title, when, GAP};

#[derive(Default)]
pub struct State {
    loaded: bool,
    report: Option<Report>,
    domains: String,
    dns: Option<dnsset::State>,
}

pub fn load(app: &mut App) {
    // могли поменять и в «Параметрах» Windows
    app.run("dns-state", || Ok(api::dns_state()), |app, s| app.pages.diag.dns = Some(s));
    if app.pages.diag.loaded {
        return;
    }
    app.pages.diag.loaded = true;
    app.run("diag-load", || Ok(api::dns_last()), |app, r| {
        if app.pages.diag.report.is_none() {
            app.pages.diag.report = r;
        }
    });
}

/// Включить шифрованный DNS или вернуть прежний. then — что сделать, когда получится.
pub fn set_dns(app: &mut App, on: bool, then: fn(&mut App)) {
    let go = move |app: &mut App| {
        app.run("dns-set", move || api::dns_secure(on), move |app, s| {
            app.toast(match (on, s.away.as_slice()) {
                (true, _) => format!("Шифрованный DNS включён: {}", s.secure.join(" и ")),
                (false, []) => "DNS снова такой, как был".into(),
                (false, away) => format!("DNS снова такой, как был. Не подключены: {}. Подключите и нажмите «Вернуть как было» ещё раз", away.join(", ")),
            });
            app.pages.diag.dns = Some(s);
            then(app);
        });
    };
    if !on {
        return go(app);
    }
    let body = "Windows будет спрашивать адреса сайтов по HTTPS у двух самых быстрых серверов из тех, что отвечают в вашей сети: Cloudflare, Google, AdGuard или DNS.SB. Провайдер перестанет видеть эти запросы и не сможет подменить ответ. Зато запросы увидят выбранные серверы.\n\nНастройка меняется у сетевых карт этого компьютера. Не заработает — сразу верну как было. Передумаете — вернуть можно здесь же, на «Диагностике».";
    app.confirm("Включить шифрованный DNS?", body, "Включить", false, go);
}

fn dns(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let th = ui.th;
    let y = title(ui, x, y, "Шифрованный DNS", "") + ui.px(4.0);
    let Some(s) = app.pages.diag.dns.clone() else { return hint(ui, x, y, w, "Смотрю настройки…") - ui.px(12.0) };
    let (vpn, admin) = app.status.as_ref().map_or((false, false), |s| (s.scene.vpn, s.admin));
    let say = say_dns(&s, vpn);
    let busy = app.is_busy("dns-set");
    let button = match () {
        _ if s.ours => Some((false, if busy { "Возвращаю…" } else { "Вернуть как было" })),
        _ if s.can && s.secure.is_empty() => Some((true, if busy { "Включаю…" } else { "Включить" })),
        _ => None,
    };
    let bw = button.map_or(0, |(_, l)| ui.btn_w(l, false) + ui.px(16.0));
    let (fb, f) = (ui.font(14.0, true), ui.font(13.0, false));
    let (tx, tw) = (x + ui.px(48.0), w - ui.px(48.0) - bw);
    let (h1, h2) = (ui.para_h(tw, fb, &say.title), ui.para_h(tw, f, &say.text));
    let h = (h1 + ui.px(2.0) + h2).max(ui.btn_h(false));
    big_lamp(ui, x, y + (h - ui.px(32.0)) / 2, say.lamp, true);
    ui.para(tx, y, tw, fb, th.text, &say.title);
    ui.para(tx, y + h1 + ui.px(2.0), tw, f, th.muted, &say.text);
    if let Some((on, label)) = button {
        let can = admin && !busy && !(on && vpn) && !app.is_busy("site");
        if ui.button(id("dns-set"), x + w - bw + ui.px(16.0), y + (h - ui.btn_h(false)) / 2, label, Btn::Normal, can, false).1 {
            set_dns(app, on, |_| {});
        }
    }
    y + h
}

fn say_dns(s: &dnsset::State, vpn: bool) -> Say {
    let list = |names: &[String]| names.iter().map(|n| server(n)).collect::<Vec<_>>().join(" и ");
    let say = |lamp, title: &str, text| Say { lamp, title: title.into(), text };
    if !s.secure.is_empty() && (s.plain.is_empty() || vpn) {
        let now = if vpn { ". Пока включён VPN, адреса выдаёт он" } else { ". Провайдер этих запросов не видит и подменить ответ не может" };
        return say("green", "Windows узнаёт адреса сайтов по HTTPS", format!("Серверы: {}{now}", list(&s.secure)));
    }
    if !s.secure.is_empty() {
        return say("half", "Шифруются не все запросы", format!("По HTTPS — {}, открытым текстом — {}", list(&s.secure), list(&s.plain)));
    }
    if vpn {
        return say("", "Адреса сайтов сейчас выдаёт VPN", "Включить шифрованный DNS можно без VPN: я проверю, какие серверы отвечают у вашего провайдера".into());
    }
    let who = match s.plain.len() {
        0 => String::new(),
        1 => format!("Отвечает {}. ", list(&s.plain)),
        _ => format!("Отвечают {}. ", list(&s.plain)),
    };
    let how = if s.can { "" } else { ". Windows 10 не умеет их шифровать: включите «Безопасный DNS» в настройках браузера" };
    say("", "Windows узнаёт адреса сайтов открытым текстом", format!("{who}Провайдер видит эти запросы и может подменить ответ{how}"))
}

/// «Роутер 192.168.1.1» понятнее голого адреса.
fn server(name: &str) -> String {
    let home = match name.parse() {
        Ok(std::net::IpAddr::V4(ip)) => ip.is_private(),
        Ok(std::net::IpAddr::V6(ip)) => ip.is_unicast_link_local() || ip.is_unique_local(),
        Err(_) => false,
    };
    if home { format!("роутер {name}") } else { name.to_owned() }
}

fn verdict(v: &str) -> (&'static str, u8) {
    // 0 — норма, 1 — серый, 2 — плохо
    match v {
        "ok" => ("верно", 0),
        "other" => ("другой адрес", 1),
        "stub" => ("заглушка", 2),
        "nxdomain" => ("«нет такого»", 2),
        "empty" => ("пустой ответ", 2),
        "junk" => ("ложный адрес", 2),
        "fakeip" => ("FakeIP вашего VPN", 1),
        "timeout" => ("нет ответа", 1),
        "refused" => ("отказ", 1),
        "unknown" => ("не с чем сравнить", 1),
        _ => ("", 1),
    }
}

/// can — эта Windows умеет шифровать DNS сама, и кнопка для этого есть.
fn summary(v: &str, can: bool) -> (bool, &'static str, String) {
    // (предупреждение красное?, заголовок, текст)
    let secure = if can { "шифрованный DNS, кнопка выше" } else { "«Безопасный DNS» в настройках браузера" };
    match v {
        "system" => (true, "Провайдер подменяет ваш DNS", format!("Windows получает неправильные адреса заблокированных сайтов. Запрет тут не поможет: браузер идёт не туда ещё до него. Включите {secure}")),
        "udp" => (false, "Ваш DNS честный, но обычные DNS-запросы портят по дороге", format!("Сейчас всё в порядке, но если вы впишете в настройки сети 8.8.8.8 или 1.1.1.1 без шифрования, ответы могут подменяться. Надёжнее {secure}")),
        "offline" => (true, "Не ответил ни один DNS-сервер", "Похоже, сейчас нет интернета, и проверить подмену не с чем. Проверьте подключение и запустите ещё раз".into()),
        "fakeip" => (false, "Включён VPN-клиент с FakeIP", "Windows получает адреса 198.18.x.x от вашего VPN (sing-box, Clash и т. п.), а не от провайдера. Подмену провайдером так не проверить: выключите VPN и повторите".into()),
        _ => (false, "DNS не подменяется", "Адреса заблокированных сайтов приходят настоящие. Если сайт не открывается, дело в DPI: тогда поможет запрет и «Подбор»".into()),
    }
}

pub fn draw(app: &mut App, ui: &mut Ui, x: i32, y: i32, w: i32) -> i32 {
    let th = ui.th;
    let gap = ui.px(GAP);
    let mut y = intro(
        ui,
        x,
        y,
        w,
        "Диагностика",
        "Почему не открывается сайт и не подменяет ли провайдер ответы DNS",
    ) + ui.px(20.0);
    y = card(app, ui, x, y, w, site::draw) + gap;
    y = card(app, ui, x, y, w, dns) + gap;
    y = card(app, ui, x, y, w, |app, ui, x, y, w| {
        let y = title(ui, x, y, "Подменяет ли провайдер DNS", "");
        let about = "Сравню адреса заблокированных сайтов с ответами по шифрованным каналам: их провайдер прочитать и подменить не может. В системе ничего не меняется";
        let y = hint(ui, x, y - ui.px(2.0), w, about);
        let fl = ui.font(12.0, false);
        let lw = ui.text(x, y, fl, ui.th.faint, "Свои домены");
        ui.text(x + lw + ui.px(6.0), y, fl, ui.th.faint.with_alpha(0.6), "необязательно");
        let y = y + ui.lh(fl) + ui.px(8.0);
        let r = Rect::new(x, y, w, ui.px(36.0));
        let (_, enter) = ui.edit(id("d-domains"), r, &mut app.pages.diag.domains, "например: x.com, instagram.com", true);
        let y = hint(ui, x, r.b(), w, "Проверю и их вместе со стандартными: rutor.info, flibusta.is, rezka.ag и другими");
        let running = app.is_busy("dns");
        let label = if running { "Проверяю… ~5 с" } else { "Проверить DNS" };
        let (br, go) = ui.button(id("d-run"), x, y, label, Btn::Normal, !running && !app.job_running(), false);
        if go || (enter && !running) {
            let d = app.pages.diag.domains.clone();
            app.run("dns", move || api::dns_run(&d), |app, r| app.pages.diag.report = Some(r));
        }
        if let Some(r) = &app.pages.diag.report {
            let f = ui.font(13.0, false);
            ui.text(br.r() + ui.px(12.0), br.y + (br.h - ui.lh(f)) / 2, f, ui.th.muted, &format!("Проверено {} за {:.1} с", when(r.checked_at), r.ms as f64 / 1000.0));
        }
        br.b()
    }) + gap;

    let Some(r) = app.pages.diag.report.clone() else { return y };
    // итог
    let can = app.pages.diag.dns.as_ref().is_none_or(|s| s.can);
    let (warn, t, text) = summary(&r.verdict, can);
    let mut body = format!("{t}\n{text}");
    if !r.stubs.is_empty() {
        body += &format!("\nАдрес заглушки: {}", r.stubs.join(", "));
    }
    for h in &r.hijack {
        body += &format!("\nПерехват UDP/53: {} на самом деле отвечают из одной сети {}. Запросы к ним заворачивает к себе провайдер", h.names.join(", "), h.net);
    }
    let bg = if warn { th.red_soft } else { th.panel };
    y = inline_banner(ui, x, y, w, &body, bg) + gap;

    // таблица ответов
    y = card(app, ui, x, y, w, |_, ui, x, y, w| table(ui, x, y, w, &r)) + gap;

    // рабочий шифрованный DNS
    y = card(app, ui, x, y, w, move |_, ui, x, y, w| {
        let th = ui.th;
        let mut y = title(ui, x, y, "Шифрованный DNS, который у вас работает", &r.working_encrypted.len().to_string()) + ui.px(8.0);
        if r.working_encrypted.is_empty() {
            y = hint(ui, x, y, w, "Ни один DoH/DoT-сервер не ответил. Похоже, провайдер блокирует и их");
        }
        let f = ui.font(13.0, true);
        let fm = ui.mono(12.0);
        let fs = ui.font(12.0, false);
        for e in &r.working_encrypted {
            let tr = ui.tag(x, y, if e.kind == "doh" { "DoH" } else { "DoT" }, None, None);
            let mut cx = tr.r() + ui.px(10.0);
            cx += ui.text(cx, y, f, th.text, &e.name) + ui.px(10.0);
            cx += ui.text(cx, y + ui.px(1.0), fm, th.muted, &e.addr) + ui.px(10.0);
            let mut sub = e.ms.map(|m| format!("{m} мс")).unwrap_or_default();
            if e.rewrites {
                sub += " · сам подставляет свои прокси для заблокированного";
            }
            ui.text_fit(cx, y + ui.px(1.0), x + w - cx, fs, th.faint, &sub);
            y += ui.px(28.0);
        }
        let how = if can {
            "Для всего компьютера включается кнопкой выше, для одного браузера — в его настройках: «Конфиденциальность» → «Безопасный DNS»"
        } else {
            "Включается в настройках браузера: «Конфиденциальность» → «Безопасный DNS»"
        };
        y = hint(ui, x, y + ui.px(4.0), w, how);
        if !r.no_truth.is_empty() {
            let n = r.no_truth.len();
            y = hint(ui, x, y, w, &format!("Не с чем сравнить ({n} {} {}): шифрованный DNS не вернул по ним адресов", domains(n), r.no_truth.join(", ")));
        }
        y - ui.px(12.0)
    }) + gap;
    hint(ui, x, y, w, "Методика и списки серверов: dpi-detector (Runnin4ik, MIT), github.com/Runnin4ik/dpi-detector")
}

fn table(ui: &mut Ui, x: i32, y: i32, w: i32, r: &Report) -> i32 {
    let th = ui.th;
    let mut y = title(ui, x, y, "Ответы по доменам", "") + ui.px(8.0);
    let cols: Vec<&String> = r.blocked.iter().chain(r.control.iter()).collect();
    let first = ui.px(200.0);
    let cw = if cols.is_empty() { 0 } else { ((w - first) / cols.len() as i32).max(ui.px(84.0)) };
    let total_w = first + cw * cols.len() as i32;
    // широкая таблица — мельче шрифт, но без горизонтальной прокрутки: столбцы сжимаются
    let cw = if total_w > w && !cols.is_empty() { (w - first) / cols.len() as i32 } else { cw };
    let fh = ui.mono(11.0);
    let f = ui.font(12.0, false);
    let fb = ui.font(13.0, true);
    ui.text(x, y, ui.font(12.0, true), th.faint, "Сервер");
    for (i, d) in cols.iter().enumerate() {
        let cx = x + first + i as i32 * cw;
        let s = ui.fonts.ellipsize(fh, d, cw - ui.px(6.0));
        let rr = Rect::new(cx, y, cw, ui.lh(fh));
        ui.text(cx, y, fh, th.faint, &s);
        ui.tooltip(id2(id("dh"), d), rr, &format!("{d}\n{}", r.truth.get(*d).map(|v| v.join(", ")).unwrap_or_default()));
    }
    y += ui.lh(fh) + ui.px(8.0);
    let rows: Vec<&DRow> = std::iter::once(&r.system).chain(r.udp.iter()).collect();
    for row in rows {
        ui.hline(x, y, w, th.line);
        y += ui.px(6.0);
        let sub = if row.kind == "system" {
            "как видит Windows".to_string()
        } else if !row.alive {
            "не отвечает".into()
        } else if row.hijacked {
            format!("перехвачен · отвечает {}", row.egress.as_deref().unwrap_or("?"))
        } else if row.ru {
            "российский резолвер".into()
        } else {
            row.addr.clone()
        };
        let nm = ui.fonts.ellipsize(fb, &row.name, first - ui.px(8.0));
        ui.text(x, y, fb, th.text, &nm);
        let s = ui.fonts.ellipsize(f, &sub, first - ui.px(8.0));
        ui.text(x, y + ui.lh(fb), f, if row.hijacked { th.red } else { th.faint }, &s);
        for (i, d) in cols.iter().enumerate() {
            let cx = x + first + i as i32 * cw;
            if let Some(a) = row.domains.get(*d) {
                let (label, cls) = verdict(&a.verdict);
                let label = if label.is_empty() { a.verdict.as_str() } else { label };
                let c = match cls {
                    // норма не должна спорить с находками: выделяем только плохое
                    0 => th.faint,
                    2 => th.red,
                    _ => th.muted,
                };
                let s = ui.fonts.ellipsize(f, label, cw - ui.px(6.0));
                let tw = ui.tw(f, &s);
                ui.text(cx, y + ui.px(6.0), f, c, &s);
                let tip = if a.ips.is_empty() { a.error.clone().unwrap_or_default() } else { a.ips.join(", ") };
                if !tip.is_empty() {
                    ui.tooltip(id2(id2(id("dv"), &row.addr), d), Rect::new(cx, y + ui.px(6.0), tw, ui.lh(f)), &tip);
                }
            }
        }
        y += ui.lh(fb) + ui.lh(f) + ui.px(6.0);
    }
    hint(ui, x, y + ui.px(4.0), w, "«Другой адрес» не всегда означает подмену: у сайтов за CDN разные серверы отдают разные адреса. Подмена выглядит как заглушка, «нет такого», пустой или ложный ответ. Российские резолверы (MSK-IX, НСДИ, Яндекс) обязаны выполнять блокировки, поэтому их ответы в вывод не идут") - ui.px(12.0)
}

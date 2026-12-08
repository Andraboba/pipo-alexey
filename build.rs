//! Ресурсы exe: значок и манифест (права администратора, DPI, сегментная куча).
use std::path::PathBuf;

fn rc_path(p: &std::path::Path) -> String {
    // в .rc обратная косая — экранирующий символ
    p.display().to_string().replace('\\', "/")
}

fn main() {
    let release = std::env::var("PROFILE").as_deref() == Ok("release");
    // Релиз просит права администратора: без них нельзя управлять службой и писать списки.
    // Отладочная сборка — без UAC, чтобы `cargo run` работал из обычной консоли (только просмотр).
    // PIPO_AS_INVOKER=1 — релиз без UAC, только для замеров памяти и скриншотов.
    println!("cargo:rerun-if-env-changed=PIPO_AS_INVOKER");
    let invoker = std::env::var("PIPO_AS_INVOKER").is_ok_and(|v| v == "1");
    let level = if release && !invoker { "requireAdministrator" } else { "asInvoker" };
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let manifest = std::fs::read_to_string(root.join("res/app.manifest.in")).unwrap().replace("{LEVEL}", level);
    std::fs::write(out.join("app.manifest"), manifest).unwrap();
    let rc = format!(
        "#pragma code_page(65001)\n1 ICON \"{}\"\n1 24 \"{}\"\n",
        rc_path(&root.join("assets").join("icon.ico")),
        rc_path(&out.join("app.manifest"))
    );
    std::fs::write(out.join("app.rc"), rc).unwrap();
    embed_resource::compile(out.join("app.rc"), embed_resource::NONE).manifest_required().unwrap();
    println!("cargo:rerun-if-changed=res/app.manifest.in");
    println!("cargo:rerun-if-changed=assets/icon.ico");
}

//! Ресурсы exe: значок и манифест (права администратора, DPI, сегментная куча).
use std::path::PathBuf;

fn rc_path(p: &std::path::Path) -> String {
    // в .rc обратная косая — экранирующий символ
    p.display().to_string().replace('\\', "/")
}

/// Название и версия в свойствах exe: их показывают запрос прав, уведомления Windows и диспетчер задач, а по версии
/// программа узнаёт, то ли скачала при обновлении.
fn version_info() -> String {
    let version = std::env::var("CARGO_PKG_VERSION").unwrap();
    let numbers = format!("{},0", version.replace('.', ","));
    let texts = [
        ("FileDescription", "Пипо Алексей"),
        ("ProductName", "Пипо Алексей"),
        ("FileVersion", &version),
        ("ProductVersion", &version),
        ("OriginalFilename", "PipoAlexey.exe"),
    ];
    let texts: String = texts.iter().map(|(k, v)| format!("VALUE \"{k}\", \"{v}\"\n")).collect();
    // 1 — VS_VERSION_INFO, 0x40004 — программа для Windows, 0419 и 1200 — русский, Юникод
    format!(
        "1 VERSIONINFO\nFILEVERSION {numbers}\nPRODUCTVERSION {numbers}\nFILEOS 0x40004\nFILETYPE 1\nBEGIN\n\
         BLOCK \"StringFileInfo\"\nBEGIN\nBLOCK \"041904b0\"\nBEGIN\n{texts}END\nEND\n\
         BLOCK \"VarFileInfo\"\nBEGIN\nVALUE \"Translation\", 0x419, 1200\nEND\nEND\n"
    )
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
        "#pragma code_page(65001)\n1 ICON \"{}\"\n1 24 \"{}\"\n{}",
        rc_path(&root.join("assets").join("icon.ico")),
        rc_path(&out.join("app.manifest")),
        version_info()
    );
    std::fs::write(out.join("app.rc"), rc).unwrap();
    embed_resource::compile(out.join("app.rc"), embed_resource::NONE).manifest_required().unwrap();
    println!("cargo:rerun-if-changed=res/app.manifest.in");
    println!("cargo:rerun-if-changed=assets/icon.ico");
}

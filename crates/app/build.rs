// Icona e dati di versione dentro l'exe. Serve rc.exe, quindi solo con toolchain MSVC
// (quella usata per le release); con GNU l'exe funziona ma resta senza icona del file.
fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico")
            .set("ProductName", "AstroDesk")
            .set("FileDescription", "AstroDesk")
            .set("LegalCopyright", "Copyright (c) 2026 astroplanet04");
        res.compile().expect("risorse di Windows");
    }
}

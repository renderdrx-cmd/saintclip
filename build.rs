//! Bettet das Anwendungsicon und Versionsinfos in die Windows-Exe ein.
//!
//! Das klappt nur bei einem echten Windows-Build (rc.exe aus den MSVC Build
//! Tools). Cross-Builds (z. B. cargo-xwin unter Linux) ueberspringen diesen
//! Schritt; das Tray-/Fenstericon wird zur Laufzeit erzeugt.

fn main() {
    println!("cargo:rerun-if-changed=assets/saintclip.ico");
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let host = std::env::var("HOST").unwrap_or_default();
    if target_os != "windows" || !host.contains("windows") {
        return;
    }
    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/saintclip.ico");
    res.set("ProductName", "saintclip");
    res.set("FileDescription", "saintclip - Clipping fuer schwache PCs");
    res.set("CompanyName", "saintclip");
    res.set("LegalCopyright", "saintclip");
    res.set("OriginalFilename", "saintclip.exe");
    if let Err(e) = res.compile() {
        println!("cargo:warning=Icon-Ressource konnte nicht eingebettet werden: {e}");
    }
}

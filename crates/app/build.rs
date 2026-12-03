// Windows: put the icon, the program's name and who makes it into
// jury-replay.exe. Explorer, the Start-menu and desktop shortcuts, the taskbar
// and "Installed apps" all take the icon from the exe; Task Manager shows the
// description. A complete version resource (with company and copyright, as in
// LICENSE) also makes virus scanners less suspicious of the exe. Version
// numbers come from Cargo.toml by themselves.
// Elsewhere this does nothing (the macOS icon comes with the .app bundle).

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let ico = "../../packaging/icons/jury-replay.ico";
        println!("cargo:rerun-if-changed={ico}");
        let mut res = winresource::WindowsResource::new();
        res.set_icon(ico)
            .set("ProductName", "Jury Replay")
            .set("FileDescription", "Jury Replay")
            .set("OriginalFilename", "jury-replay.exe")
            .set("InternalName", "jury-replay")
            .set("CompanyName", "Lars Eppinger")
            .set("LegalCopyright", "Copyright (c) 2026 Lars Eppinger. MIT licence.");
        if let Err(e) = res.compile() {
            // Needs the Windows SDK's resource compiler (comes with the MSVC
            // build tools). Fail loudly rather than ship an exe without icon.
            panic!("couldn't embed the Windows icon: {e}");
        }
    }
}

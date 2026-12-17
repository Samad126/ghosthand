//! Embeds the application icon in `ghostwright-ui.exe` (Windows only), so Explorer, the taskbar
//! and the Start-menu shortcut show it. Elsewhere there is nothing to do.

fn main() {
    println!("cargo:rerun-if-changed=../../packaging/icon.ico");
    #[cfg(windows)]
    {
        if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
            let mut res = winresource::WindowsResource::new();
            res.set_icon("../../packaging/icon.ico");
            res.set("ProductName", "Ghostwright");
            res.set("FileDescription", "Ghostwright");
            if let Err(e) = res.compile() {
                // A missing resource compiler must not stop the build; the app just has no icon.
                println!("cargo:warning=could not embed the Windows icon: {e}");
            }
        }
    }
}

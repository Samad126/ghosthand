//! Ghostwright desktop UI.

// On Windows this is a window app: no console box behind it. (Logs then go nowhere; run it with
// `RUST_LOG` from a terminal of the CLI build if you need them.)
#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
mod engine;
mod speech;
mod theme;
mod timeline;
mod titlebar;
mod updater;
mod widgets;

/// The window / taskbar icon: the same file the installers are made from.
fn app_icon() -> Option<eframe::egui::IconData> {
    let img = image::load_from_memory(include_bytes!("../../../packaging/icon.png")).ok()?;
    let img = img.resize(256, 256, image::imageops::FilterType::Lanczos3);
    let rgba = img.to_rgba8();
    Some(eframe::egui::IconData {
        width: rgba.width(),
        height: rgba.height(),
        rgba: rgba.into_raw(),
    })
}

fn main() -> eframe::Result {
    ghostwright_core::paths::migrate_legacy_dirs();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .with_writer(std::io::stderr)
        .init();
    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_title("Ghostwright")
        // Ghostwright draws its own title bar (see titlebar.rs).
        .with_decorations(false)
        .with_app_id("ghostwright")
        .with_inner_size([1180.0, 760.0])
        .with_min_inner_size([920.0, 600.0]);
    if let Some(icon) = app_icon() {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "Ghostwright",
        options,
        Box::new(|cc| Ok(Box::new(app::App::new(cc)))),
    )
}

//! Ghosthand desktop UI.

mod app;
mod engine;
mod speech;
mod theme;
mod timeline;
mod titlebar;
mod widgets;

fn main() -> eframe::Result {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .with_writer(std::io::stderr)
        .init();
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Ghosthand")
            // Ghosthand draws its own title bar (see titlebar.rs).
            .with_decorations(false)
            .with_app_id("ghosthand")
            .with_inner_size([1180.0, 760.0])
            .with_min_inner_size([920.0, 600.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Ghosthand",
        options,
        Box::new(|cc| Ok(Box::new(app::App::new(cc)))),
    )
}

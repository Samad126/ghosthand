//! Visual language: warm graphite, bone-white text, one signal colour reserved for "stop".
//! Nothing glows, nothing is gradient, nothing is emoji.

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Stroke,
    TextStyle,
};
use std::sync::Arc;

pub const BG: Color32 = Color32::from_rgb(0x14, 0x15, 0x17);
pub const RAIL: Color32 = Color32::from_rgb(0x10, 0x11, 0x12);
pub const SURFACE: Color32 = Color32::from_rgb(0x1a, 0x1c, 0x1f);
pub const RAISED: Color32 = Color32::from_rgb(0x21, 0x24, 0x28);
pub const LINE: Color32 = Color32::from_rgb(0x2c, 0x30, 0x35);
pub const TEXT: Color32 = Color32::from_rgb(0xe7, 0xe5, 0xdf);
pub const MUTED: Color32 = Color32::from_rgb(0x8d, 0x92, 0x98);
pub const FAINT: Color32 = Color32::from_rgb(0x5d, 0x62, 0x68);
/// Primary action: bone fill, dark text.
pub const BONE: Color32 = Color32::from_rgb(0xe3, 0xdf, 0xd3);
pub const INK: Color32 = Color32::from_rgb(0x16, 0x17, 0x18);
pub const OK: Color32 = Color32::from_rgb(0x7f, 0xb6, 0x91);
pub const WARN: Color32 = Color32::from_rgb(0xd2, 0xa8, 0x5c);
/// Reserved for stopping things and for errors.
pub const STOP: Color32 = Color32::from_rgb(0xe0, 0x5d, 0x4f);

pub const R_SM: u8 = 4;
pub const R_MD: u8 = 7;

pub fn sans() -> FontFamily {
    FontFamily::Proportional
}

pub fn mono() -> FontFamily {
    FontFamily::Monospace
}

fn load_first(paths: &[&str]) -> Option<Vec<u8>> {
    paths.iter().find_map(|p| std::fs::read(p).ok())
}

/// Use the system's UI font when we can find a good one; egui's built-ins otherwise.
fn fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let sans = load_first(&[
        "/usr/share/fonts/truetype/inter/Inter-Regular.ttf",
        "/usr/share/fonts/opentype/inter/Inter-Regular.otf",
        "/usr/share/fonts/truetype/inter/InterVariable.ttf",
        "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/truetype/cantarell/Cantarell-Regular.otf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    ]);
    let mono = load_first(&[
        "/usr/share/fonts/truetype/jetbrains-mono/JetBrainsMono-Regular.ttf",
        "/usr/share/fonts/truetype/noto/NotoSansMono-Regular.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf",
    ]);
    if let Some(b) = sans {
        fonts
            .font_data
            .insert("ui-sans".into(), Arc::new(FontData::from_owned(b)));
        fonts
            .families
            .get_mut(&FontFamily::Proportional)
            .unwrap()
            .insert(0, "ui-sans".into());
    }
    if let Some(b) = mono {
        fonts
            .font_data
            .insert("ui-mono".into(), Arc::new(FontData::from_owned(b)));
        fonts
            .families
            .get_mut(&FontFamily::Monospace)
            .unwrap()
            .insert(0, "ui-mono".into());
    }
    fonts
}

pub fn apply(ctx: &egui::Context) {
    ctx.set_fonts(fonts());
    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = SURFACE;
    v.extreme_bg_color = RAIL; // text edit / scroll track background
    v.faint_bg_color = SURFACE;
    v.override_text_color = Some(TEXT);
    v.window_stroke = Stroke::new(1.0, LINE);
    v.window_corner_radius = CornerRadius::same(R_MD + 2);
    v.window_shadow = egui::epaint::Shadow::NONE;
    v.popup_shadow = egui::epaint::Shadow::NONE;
    v.selection.bg_fill = Color32::from_rgba_unmultiplied(0xe3, 0xdf, 0xd3, 0x38);
    v.selection.stroke = Stroke::new(1.0, BONE);
    v.hyperlink_color = BONE;
    v.warn_fg_color = WARN;
    v.error_fg_color = STOP;
    let r = CornerRadius::same(R_SM);
    for w in [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.corner_radius = r;
        w.expansion = 0.0;
    }
    v.widgets.noninteractive.bg_fill = SURFACE;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    v.widgets.inactive.bg_fill = RAISED;
    v.widgets.inactive.weak_bg_fill = RAISED;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, LINE);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    v.widgets.hovered.bg_fill = Color32::from_rgb(0x29, 0x2d, 0x32);
    v.widgets.hovered.weak_bg_fill = Color32::from_rgb(0x29, 0x2d, 0x32);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x3d, 0x42, 0x48));
    v.widgets.hovered.fg_stroke = Stroke::new(1.0, TEXT);
    v.widgets.active.bg_fill = Color32::from_rgb(0x30, 0x34, 0x3a);
    v.widgets.active.weak_bg_fill = Color32::from_rgb(0x30, 0x34, 0x3a);
    v.widgets.active.bg_stroke = Stroke::new(1.0, BONE);
    v.widgets.active.fg_stroke = Stroke::new(1.0, TEXT);
    v.widgets.open = v.widgets.hovered;
    ctx.set_visuals(v);

    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 8.0);
        s.spacing.button_padding = egui::vec2(12.0, 6.0);
        s.spacing.window_margin = Margin::same(14);
        s.spacing.interact_size.y = 30.0;
        s.spacing.scroll.bar_width = 6.0;
        s.spacing.scroll.floating = true;
        s.text_styles = [
            (TextStyle::Heading, FontId::new(20.0, sans())),
            (TextStyle::Body, FontId::new(13.5, sans())),
            (TextStyle::Button, FontId::new(13.0, sans())),
            (TextStyle::Small, FontId::new(11.5, sans())),
            (TextStyle::Monospace, FontId::new(12.5, mono())),
        ]
        .into();
    });
}

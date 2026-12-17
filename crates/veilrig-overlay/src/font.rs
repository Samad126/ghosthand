//! Anti-aliased text using a system font, with the built-in bitmap font as a fallback.
//! Used on opaque surfaces (the top bar, the cursor label), where smooth edges look right
//! even though the window shape itself is 1-bit.

use ab_glyph::{Font as _, FontArc, PxScale, ScaleFont};
use std::sync::OnceLock;
use tiny_skia::Pixmap;
use veilrig_core::overlay::Color;

static FONT: OnceLock<Option<FontArc>> = OnceLock::new();
static BOLD: OnceLock<Option<FontArc>> = OnceLock::new();

const BOLD_CANDIDATES: &[&str] = &[
    // Windows (relative to the Windows directory) and macOS.
    "Fonts/segoeuib.ttf",
    "Fonts/arialbd.ttf",
    "Fonts/tahomabd.ttf",
    "/System/Library/Fonts/Supplemental/Arial Bold.ttf",
    "/Library/Fonts/Arial Bold.ttf",
    "/usr/share/fonts/truetype/inter/Inter-Bold.ttf",
    "/usr/share/fonts/truetype/noto/NotoSans-Bold.ttf",
    "/usr/share/fonts/noto/NotoSans-Bold.ttf",
    "/usr/share/fonts/truetype/cantarell/Cantarell-Bold.otf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
    "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
    "/usr/share/fonts/dejavu/DejaVuSans-Bold.ttf",
    "/usr/share/fonts/liberation/LiberationSans-Bold.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
];

/// Where a candidate lives: a path starting with `Fonts/` is under the Windows directory
/// (`%WINDIR%`, `C:\\Windows` if unset); anything else is used as given.
fn resolve(candidate: &str, windir: Option<&str>) -> Option<std::path::PathBuf> {
    let Some(rest) = candidate.strip_prefix("Fonts/") else {
        return Some(candidate.into());
    };
    let base = match windir {
        Some(d) => d,
        None if cfg!(windows) => "C:\\Windows",
        None => return None,
    };
    Some(std::path::Path::new(base).join("Fonts").join(rest))
}

fn load_first(candidates: &[&str]) -> Option<FontArc> {
    let windir = std::env::var("WINDIR").ok();
    candidates
        .iter()
        .filter_map(|c| resolve(c, windir.as_deref()))
        .find_map(|p| std::fs::read(p).ok())
        .and_then(|b| FontArc::try_from_vec(b).ok())
}

/// The bold face if one is installed; otherwise bold is faked by drawing the regular face twice.
fn bold_font() -> Option<&'static FontArc> {
    BOLD.get_or_init(|| load_first(BOLD_CANDIDATES)).as_ref()
}

const CANDIDATES: &[&str] = &[
    // Windows (relative to the Windows directory) and macOS. These cover Latin Extended
    // (Azerbaijani, Turkish, ...), Cyrillic and Greek, which the bitmap fallback does not.
    "Fonts/segoeui.ttf",
    "Fonts/arial.ttf",
    "Fonts/tahoma.ttf",
    "/System/Library/Fonts/Supplemental/Arial.ttf",
    "/Library/Fonts/Arial.ttf",
    "/usr/share/fonts/truetype/inter/Inter-Regular.ttf",
    "/usr/share/fonts/truetype/inter/InterVariable.ttf",
    "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/truetype/cantarell/Cantarell-Regular.otf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/TTF/DejaVuSans.ttf",
    "/usr/share/fonts/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/liberation/LiberationSans-Regular.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
];

fn font() -> Option<&'static FontArc> {
    FONT.get_or_init(|| load_first(CANDIDATES)).as_ref()
}

/// Width of `text` at pixel size `size`.
pub fn measure(text: &str, size: f32) -> f32 {
    measure_styled(text, size, false)
}

/// Like [`measure`], for bold text when `bold`.
pub fn measure_styled(text: &str, size: f32, bold: bool) -> f32 {
    let face = if bold { bold_font().or(font()) } else { font() };
    match face {
        Some(f) => {
            let sc = f.as_scaled(PxScale::from(size));
            let mut w = 0.0;
            let mut prev = None;
            for c in text.chars() {
                let id = sc.glyph_id(c);
                if let Some(p) = prev {
                    w += sc.kern(p, id);
                }
                w += sc.h_advance(id);
                prev = Some(id);
            }
            w
        }
        None => text.chars().count() as f32 * 8.0 * (size / 12.0).round().max(1.0),
    }
}

/// `text` shortened with an ellipsis so it fits in `max_w` pixels.
pub fn fit(text: &str, size: f32, max_w: f32) -> String {
    if measure(text, size) <= max_w {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut keep = chars.len();
    while keep > 0 {
        let candidate: String = chars[..keep].iter().collect::<String>() + "…";
        if measure(&candidate, size) <= max_w {
            return candidate;
        }
        keep -= 1;
    }
    "…".into()
}

/// Draw `text` with its left edge at `x` and vertical centre at `cy`.
pub fn draw(pm: &mut Pixmap, x: f32, cy: f32, size: f32, text: &str, color: Color) {
    draw_styled(pm, x, cy, size, text, color, false);
}

/// Like [`draw`], in bold when `bold`.
pub fn draw_styled(
    pm: &mut Pixmap,
    x: f32,
    cy: f32,
    size: f32,
    text: &str,
    color: Color,
    bold: bool,
) {
    let face = if bold { bold_font() } else { None };
    // No bold face installed: thicken the regular one with a second, offset pass.
    if bold && face.is_none() && font().is_some() {
        draw_with(pm, x + 0.7, cy, size, text, color, font());
    }
    draw_with(pm, x, cy, size, text, color, face.or(font()));
}

fn draw_with(
    pm: &mut Pixmap,
    x: f32,
    cy: f32,
    size: f32,
    text: &str,
    color: Color,
    face: Option<&'static FontArc>,
) {
    let Some(f) = face else {
        crate::render::draw_bitmap_text(pm, x as i32, (cy - 8.0) as i32, text, color);
        return;
    };
    let sc = f.as_scaled(PxScale::from(size));
    let baseline = cy + (sc.ascent() + sc.descent()) / 2.0;
    let (w, h) = (pm.width() as i32, pm.height() as i32);
    let mut pen = x;
    let mut prev = None;
    for c in text.chars() {
        let id = sc.glyph_id(c);
        if let Some(p) = prev {
            pen += sc.kern(p, id);
        }
        let glyph = id.with_scale_and_position(PxScale::from(size), ab_glyph::point(pen, baseline));
        pen += sc.h_advance(id);
        prev = Some(id);
        if let Some(og) = f.outline_glyph(glyph) {
            let b = og.px_bounds();
            let data = pm.data_mut();
            og.draw(|gx, gy, cov| {
                let px = b.min.x as i32 + gx as i32;
                let py = b.min.y as i32 + gy as i32;
                if px < 0 || py < 0 || px >= w || py >= h || cov <= 0.0 {
                    return;
                }
                let a = (cov * color.3 as f32 / 255.0).clamp(0.0, 1.0);
                let i = ((py * w + px) * 4) as usize;
                let inv = 1.0 - a;
                data[i] = (color.0 as f32 * a + data[i] as f32 * inv) as u8;
                data[i + 1] = (color.1 as f32 * a + data[i + 1] as f32 * inv) as u8;
                data[i + 2] = (color.2 as f32 * a + data[i + 2] as f32 * inv) as u8;
                data[i + 3] = (255.0 * a + data[i + 3] as f32 * inv) as u8;
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_windows_font_paths() {
        let p = resolve("Fonts/segoeui.ttf", Some("D:\\Win")).unwrap();
        assert!(p.ends_with("segoeui.ttf") && p.starts_with("D:\\Win"));
        assert_eq!(
            resolve("/usr/share/x.ttf", None).unwrap(),
            std::path::PathBuf::from("/usr/share/x.ttf")
        );
        #[cfg(not(windows))]
        assert!(resolve("Fonts/segoeui.ttf", None).is_none());
    }

    #[test]
    fn fit_shortens_with_ellipsis() {
        let long = "the quick brown fox jumps over the lazy dog ".repeat(5);
        let s = fit(&long, 14.0, 200.0);
        assert!(s.ends_with('…'));
        assert!(measure(&s, 14.0) <= 200.0);
        assert_eq!(fit("hi", 14.0, 200.0), "hi");
    }

    #[test]
    fn draws_pixels() {
        let mut pm = Pixmap::new(120, 30).unwrap();
        pm.fill(tiny_skia::Color::from_rgba8(20, 20, 30, 255));
        let before = pm.data().to_vec();
        draw(&mut pm, 4.0, 15.0, 14.0, "Hello", Color(240, 240, 240, 255));
        assert_ne!(before, pm.data());
        assert!(measure("Hello", 14.0) > measure("He", 14.0));
    }
}

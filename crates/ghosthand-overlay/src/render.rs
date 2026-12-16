//! Software rendering of overlay items (tiny-skia) and conversion to X11 formats.
//! Pure functions — unit-testable without a display.

use font8x8::{UnicodeFonts, BASIC_FONTS, LATIN_FONTS};
use ghosthand_core::geometry::{Point, Rect};
use ghosthand_core::overlay::{Color, OverlayItem};
use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Stroke, Transform};

pub const STOP_W: u32 = 132;
pub const STOP_H: u32 = 44;
const STOP_MARGIN: i32 = 24;
const GLYPH: i32 = 8;
const TEXT_SCALE: i32 = 2;

pub fn stop_button_rect(screen_w: u32, screen_h: u32) -> Rect {
    Rect::new(
        screen_w as i32 - STOP_W as i32 - STOP_MARGIN,
        screen_h as i32 - STOP_H as i32 - STOP_MARGIN,
        STOP_W,
        STOP_H,
    )
}

fn paint(c: Color) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8(c.0, c.1, c.2, 255); // opaque: the X shape mask is 1-bit
    p.anti_alias = true;
    p
}

fn fill_rect(pm: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, c: Color) {
    if let Some(r) = tiny_skia::Rect::from_xywh(x, y, w, h) {
        let mut p = paint(c);
        p.anti_alias = false;
        pm.fill_rect(r, &p, Transform::identity(), None);
    }
}

fn stroke_rect(pm: &mut Pixmap, r: Rect, width: f32, c: Color) {
    let mut pb = PathBuilder::new();
    if let Some(rect) =
        tiny_skia::Rect::from_xywh(r.x as f32, r.y as f32, r.width as f32, r.height as f32)
    {
        pb.push_rect(rect);
        if let Some(path) = pb.finish() {
            pm.stroke_path(
                &path,
                &paint(c),
                &Stroke {
                    width,
                    ..Default::default()
                },
                Transform::identity(),
                None,
            );
        }
    }
}

fn glyph_bits(c: char) -> [u8; 8] {
    BASIC_FONTS
        .get(c)
        .or_else(|| LATIN_FONTS.get(c))
        .unwrap_or([0x7E, 0x81, 0xA5, 0x81, 0xBD, 0x99, 0x81, 0x7E])
}

/// Bitmap-font text (fallback when no system font is available).
pub fn draw_bitmap_text(pm: &mut Pixmap, x: i32, y: i32, text: &str, c: Color) {
    draw_text(pm, x, y, text, c);
}

pub fn text_size(text: &str) -> (i32, i32) {
    (
        text.chars().count() as i32 * GLYPH * TEXT_SCALE,
        GLYPH * TEXT_SCALE,
    )
}

fn draw_text(pm: &mut Pixmap, x: i32, y: i32, text: &str, c: Color) {
    for (i, ch) in text.chars().enumerate() {
        let bits = glyph_bits(ch);
        for (row, b) in bits.iter().enumerate() {
            for col in 0..8 {
                if b & (1 << col) != 0 {
                    fill_rect(
                        pm,
                        (x + (i as i32 * GLYPH + col) * TEXT_SCALE) as f32,
                        (y + row as i32 * TEXT_SCALE) as f32,
                        TEXT_SCALE as f32,
                        TEXT_SCALE as f32,
                        c,
                    );
                }
            }
        }
    }
}

fn label(pm: &mut Pixmap, x: i32, y: i32, text: &str, fg: Color, bg: Color) {
    let (w, h) = text_size(text);
    fill_rect(
        pm,
        (x - 4) as f32,
        (y - 3) as f32,
        (w + 8) as f32,
        (h + 6) as f32,
        bg,
    );
    draw_text(pm, x, y, text, fg);
}

const DARK: Color = Color(24, 24, 32, 255);
const WHITE: Color = Color(255, 255, 255, 255);

fn arrow(pm: &mut Pixmap, from: Point, to: Point, c: Color) {
    let (fx, fy, tx, ty) = (from.x as f32, from.y as f32, to.x as f32, to.y as f32);
    let mut pb = PathBuilder::new();
    pb.move_to(fx, fy);
    pb.line_to(tx, ty);
    if let Some(path) = pb.finish() {
        pm.stroke_path(
            &path,
            &paint(c),
            &Stroke {
                width: 4.0,
                ..Default::default()
            },
            Transform::identity(),
            None,
        );
    }
    let ang = (ty - fy).atan2(tx - fx);
    let head = 18.0f32;
    let wing = 0.45f32;
    let mut pb = PathBuilder::new();
    pb.move_to(tx, ty);
    pb.line_to(
        tx - head * (ang - wing).cos(),
        ty - head * (ang - wing).sin(),
    );
    pb.line_to(
        tx - head * (ang + wing).cos(),
        ty - head * (ang + wing).sin(),
    );
    pb.close();
    if let Some(path) = pb.finish() {
        pm.fill_path(
            &path,
            &paint(c),
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

fn draw_item(pm: &mut Pixmap, item: &OverlayItem, screen: (u32, u32)) {
    match item {
        OverlayItem::Box {
            rect,
            color,
            label: l,
        } => {
            stroke_rect(pm, *rect, 4.0, *color);
            if let Some(l) = l {
                label(pm, rect.x + 6, (rect.y - 24).max(4), l, WHITE, *color);
            }
        }
        OverlayItem::Highlight { at, color } => {
            let mut pb = PathBuilder::new();
            pb.push_circle(at.x as f32, at.y as f32, 20.0);
            if let Some(path) = pb.finish() {
                pm.stroke_path(
                    &path,
                    &paint(*color),
                    &Stroke {
                        width: 4.0,
                        ..Default::default()
                    },
                    Transform::identity(),
                    None,
                );
            }
            let mut pb = PathBuilder::new();
            pb.push_circle(at.x as f32, at.y as f32, 4.0);
            if let Some(path) = pb.finish() {
                pm.fill_path(
                    &path,
                    &paint(*color),
                    FillRule::Winding,
                    Transform::identity(),
                    None,
                );
            }
        }
        OverlayItem::Arrow { from, to, color } => arrow(pm, *from, *to, *color),
        OverlayItem::Text { at, text, color } => label(pm, at.x, at.y, text, WHITE, *color),
        OverlayItem::Status { text } => {
            let (w, _) = text_size(text);
            let x = ((screen.0 as i32 - w) / 2).max(8);
            label(pm, x, 10, text, WHITE, DARK);
        }
        // These three live in their own small windows (see `cursor` and `bar`).
        OverlayItem::Cursor { .. } | OverlayItem::Click { .. } | OverlayItem::Bar { .. } => {}
    }
}

pub struct Scene<'a> {
    pub items: &'a [OverlayItem],
    pub stop_button: bool,
    /// Draw a coloured frame around the whole screen while the agent is working.
    pub active_frame: Option<Color>,
}

/// Render a scene on a transparent pixmap. Alpha > 0 marks pixels that belong to the overlay.
pub fn render(scene: &Scene, w: u32, h: u32) -> Option<Pixmap> {
    let mut pm = Pixmap::new(w, h)?;
    if let Some(c) = scene.active_frame {
        stroke_rect(
            &mut pm,
            Rect::new(2, 2, w.saturating_sub(4), h.saturating_sub(4)),
            4.0,
            c,
        );
    }
    for it in scene.items {
        draw_item(&mut pm, it, (w, h));
    }
    if scene.stop_button {
        let r = stop_button_rect(w, h);
        fill_rect(
            &mut pm,
            r.x as f32,
            r.y as f32,
            r.width as f32,
            r.height as f32,
            Color(200, 40, 40, 255),
        );
        stroke_rect(&mut pm, r, 3.0, WHITE);
        let (tw, th) = text_size("STOP");
        draw_text(
            &mut pm,
            r.x + (r.width as i32 - tw) / 2,
            r.y + (r.height as i32 - th) / 2,
            "STOP",
            WHITE,
        );
    }
    Some(pm)
}

/// Whether any pixel is part of the overlay.
pub fn is_empty(pm: &Pixmap) -> bool {
    pm.data().chunks(4).all(|p| p[3] < 128)
}

/// Pack "alpha >= 128" into a 1-bit-per-pixel bitmap.
/// `pad_bits`: scanline pad (8/16/32/64); `lsb_first`: bit order within each byte.
pub fn pack_mask(pm: &Pixmap, pad_bits: usize, lsb_first: bool) -> (Vec<u8>, usize) {
    let (w, h) = (pm.width() as usize, pm.height() as usize);
    let stride = w.div_ceil(pad_bits) * pad_bits / 8;
    let mut out = vec![0u8; stride * h];
    let data = pm.data();
    for y in 0..h {
        for x in 0..w {
            if data[(y * w + x) * 4 + 3] >= 128 {
                let bit = if lsb_first { x % 8 } else { 7 - x % 8 };
                out[y * stride + x / 8] |= 1 << bit;
            }
        }
    }
    (out, stride)
}

/// Convert to the server's ZPixmap layout for the given channel masks (24/32 bpp, LSB or MSB first).
/// Colours are un-premultiplied; alpha is dropped (shape handles transparency).
pub fn to_zpixmap(
    pm: &Pixmap,
    masks: (u32, u32, u32),
    bpp: usize,
    msb_first: bool,
    stride: usize,
) -> Vec<u8> {
    let (w, h) = (pm.width() as usize, pm.height() as usize);
    let bytes = bpp / 8;
    let shift = |m: u32| m.trailing_zeros();
    let (rs, gs, bs) = (shift(masks.0), shift(masks.1), shift(masks.2));
    let mut out = vec![0u8; stride * h];
    let data = pm.data();
    for y in 0..h {
        for x in 0..w {
            let i = (y * w + x) * 4;
            let a = data[i + 3] as u32;
            let un = |c: u8| (c as u32 * 255).checked_div(a).map_or(0, |v| v.min(255));
            let px = (un(data[i]) << rs) | (un(data[i + 1]) << gs) | (un(data[i + 2]) << bs);
            let o = y * stride + x * bytes;
            for b in 0..bytes {
                let byte = if msb_first {
                    (px >> (8 * (bytes - 1 - b))) as u8
                } else {
                    (px >> (8 * b)) as u8
                };
                out[o + b] = byte;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: Color = Color(255, 0, 0, 255);

    fn px(pm: &Pixmap, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * pm.width() + x) * 4) as usize;
        pm.data()[i..i + 4].try_into().unwrap()
    }

    #[test]
    fn box_outline_only() {
        let items = [OverlayItem::Box {
            rect: Rect::new(20, 20, 60, 40),
            color: RED,
            label: None,
        }];
        let pm = render(
            &Scene {
                items: &items,
                stop_button: false,
                active_frame: None,
            },
            200,
            100,
        )
        .unwrap();
        assert_eq!(px(&pm, 20, 40)[3], 255, "edge is painted");
        assert_eq!(px(&pm, 50, 40)[3], 0, "interior is untouched");
        assert_eq!(px(&pm, 150, 90)[3], 0);
        assert!(!is_empty(&pm));
    }

    #[test]
    fn empty_scene_is_empty() {
        let pm = render(
            &Scene {
                items: &[],
                stop_button: false,
                active_frame: None,
            },
            50,
            50,
        )
        .unwrap();
        assert!(is_empty(&pm));
    }

    #[test]
    fn stop_button_and_text() {
        let items = [OverlayItem::Status {
            text: "Hello".into(),
        }];
        let pm = render(
            &Scene {
                items: &items,
                stop_button: true,
                active_frame: None,
            },
            800,
            600,
        )
        .unwrap();
        let r = stop_button_rect(800, 600);
        let c = r.center();
        // Button body is red (not the white label) away from the text.
        assert_eq!(px(&pm, (r.x + 8) as u32, c.y as u32)[..3], [200, 40, 40]);
        // Status bar is near the top centre.
        assert_eq!(px(&pm, 400, 14)[3], 255);
        assert!(r.contains(c));
    }

    #[test]
    fn highlight_is_a_ring() {
        let items = [OverlayItem::Highlight {
            at: Point::new(50, 50),
            color: RED,
        }];
        let pm = render(
            &Scene {
                items: &items,
                stop_button: false,
                active_frame: None,
            },
            100,
            100,
        )
        .unwrap();
        assert_eq!(px(&pm, 70, 50)[3], 255); // on the ring (r=20)
        assert_eq!(px(&pm, 50, 50)[3], 255); // centre dot
        assert_eq!(px(&pm, 60, 50)[3], 0); // between dot and ring
    }

    #[test]
    fn mask_packing_bit_orders() {
        let items = [OverlayItem::Box {
            rect: Rect::new(0, 0, 8, 2),
            color: RED,
            label: None,
        }];
        let pm = render(
            &Scene {
                items: &items,
                stop_button: false,
                active_frame: None,
            },
            16,
            4,
        )
        .unwrap();
        let (lsb, stride) = pack_mask(&pm, 32, true);
        assert_eq!(stride, 4);
        let (msb, _) = pack_mask(&pm, 32, false);
        assert_eq!(lsb.len(), 16);
        // pixel (0,0) is set: bit 0 in LSB-first, bit 7 in MSB-first.
        assert_eq!(lsb[0] & 1, 1);
        assert_eq!(msb[0] & 0x80, 0x80);
    }

    #[test]
    fn zpixmap_channel_order() {
        let items = [OverlayItem::Highlight {
            at: Point::new(5, 5),
            color: Color(10, 200, 30, 255),
        }];
        let pm = render(
            &Scene {
                items: &items,
                stop_button: false,
                active_frame: None,
            },
            12,
            12,
        )
        .unwrap();
        // Typical little-endian BGRX: red mask 0xff0000.
        let z = to_zpixmap(&pm, (0xff0000, 0x00ff00, 0x0000ff), 32, false, 12 * 4);
        let i = (5 * 12 + 5) * 4;
        assert_eq!(&z[i..i + 3], &[30, 200, 10]); // B, G, R
        assert_eq!(
            to_zpixmap(&pm, (0xff0000, 0x00ff00, 0x0000ff), 32, true, 12 * 4)[i + 3],
            30
        );
    }
}

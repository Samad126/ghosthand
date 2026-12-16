//! The AI's own pointer: a distinct arrow with a small "ghosthand" tag that glides to each
//! target and ripples when it clicks, so you can always tell it apart from your cursor.

use crate::font;
use crate::surface::Surface;
use ghosthand_core::geometry::Point;
use ghosthand_core::overlay::Color;
use ghosthand_core::Result;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};
use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Stroke, Transform};
use x11rb::protocol::xproto::EventMask;

pub const W: u32 = 176;
pub const H: u32 = 100;
/// Where the arrow's tip sits inside the window.
pub const TIP: (f32, f32) = (50.0, 50.0);
const RIPPLE_MS: u128 = 460;
const IDLE_HIDE: Duration = Duration::from_secs(8);

const BONE: Color = Color(227, 223, 211, 255);
const INK: Color = Color(22, 23, 24, 255);
const TAG: Color = Color(24, 24, 32, 255);

fn paint(c: Color) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8(c.0, c.1, c.2, 255);
    p.anti_alias = true;
    p
}

/// Render the cursor window. `ripple` is the click animation progress in 0..1.
pub fn render(ripple: Option<f32>) -> Pixmap {
    let mut pm = Pixmap::new(W, H).expect("pixmap");
    if let Some(p) = ripple {
        let r = 8.0 + 26.0 * (1.0 - (1.0 - p).powi(3));
        let width = (3.2 * (1.0 - p)).max(1.0);
        let mut pb = PathBuilder::new();
        pb.push_circle(TIP.0, TIP.1, r);
        if let Some(path) = pb.finish() {
            pm.stroke_path(
                &path,
                &paint(BONE),
                &Stroke {
                    width,
                    ..Default::default()
                },
                Transform::identity(),
                None,
            );
        }
    }
    // Arrow
    let pts: [(f32, f32); 7] = [
        (0.0, 0.0),
        (0.0, 19.0),
        (4.6, 14.8),
        (7.9, 22.0),
        (11.3, 20.4),
        (8.1, 13.6),
        (14.0, 13.6),
    ];
    let mut pb = PathBuilder::new();
    pb.move_to(TIP.0 + pts[0].0, TIP.1 + pts[0].1);
    for (x, y) in &pts[1..] {
        pb.line_to(TIP.0 + x, TIP.1 + y);
    }
    pb.close();
    if let Some(path) = pb.finish() {
        pm.stroke_path(
            &path,
            &paint(INK),
            &Stroke {
                width: 3.2,
                ..Default::default()
            },
            Transform::identity(),
            None,
        );
        pm.fill_path(
            &path,
            &paint(BONE),
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
    // Tag
    let label = "ghosthand";
    let size = 11.0;
    let tw = font::measure(label, size);
    let (tx, ty) = (TIP.0 + 16.0, TIP.1 + 20.0);
    let (bw, bh) = (tw + 14.0, 19.0);
    if let Some(r) = tiny_skia::Rect::from_xywh(tx, ty, bw, bh) {
        let mut pb = PathBuilder::new();
        pb.push_rect(r);
        if let Some(path) = pb.finish() {
            pm.fill_path(
                &path,
                &paint(TAG),
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }
    font::draw(&mut pm, tx + 7.0, ty + bh / 2.0, size, label, BONE);
    pm
}

/// Ease-out cubic position between two points.
pub fn glide(from: (f32, f32), to: (f32, f32), t: f32) -> (f32, f32) {
    let t = t.clamp(0.0, 1.0);
    let e = 1.0 - (1.0 - t).powi(3);
    (from.0 + (to.0 - from.0) * e, from.1 + (to.1 - from.1) * e)
}

/// Longer trips take a bit longer, but always feel snappy.
pub fn glide_ms(distance: f32) -> f32 {
    (distance * 0.32).clamp(90.0, 260.0)
}

enum Cmd {
    MoveTo(Point),
    Click(Point),
    Hide,
    Quit,
}

pub struct AiCursor {
    tx: Sender<Cmd>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl AiCursor {
    pub fn start(display: Option<&str>) -> Result<Self> {
        let surf = Surface::new(display, W, H, EventMask::EXPOSURE)?;
        let (tx, rx) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("ghosthand-ai-cursor".into())
            .spawn(move || {
                if let Err(e) = run(surf, rx) {
                    tracing::error!("AI cursor stopped: {e}");
                }
            })
            .map_err(ghosthand_core::Error::platform)?;
        Ok(Self {
            tx,
            thread: Some(thread),
        })
    }

    pub fn move_to(&self, p: Point) {
        let _ = self.tx.send(Cmd::MoveTo(p));
    }

    pub fn click(&self, p: Point) {
        let _ = self.tx.send(Cmd::Click(p));
    }

    pub fn hide(&self) {
        let _ = self.tx.send(Cmd::Hide);
    }
}

impl Drop for AiCursor {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Quit);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct Glide {
    from: (f32, f32),
    to: (f32, f32),
    t0: Instant,
    dur_ms: f32,
}

fn run(mut surf: Surface, rx: mpsc::Receiver<Cmd>) -> Result<()> {
    let mut pos: Option<(f32, f32)> = None;
    let mut glide_state: Option<Glide> = None;
    let mut ripple: Option<Instant> = None;
    let mut last_cmd = Instant::now();
    surf.present(&render(None))?;

    let place = |surf: &mut Surface, p: (f32, f32)| {
        surf.move_to((p.0 - TIP.0).round() as i32, (p.1 - TIP.1).round() as i32)
    };

    loop {
        let animating = glide_state.is_some() || ripple.is_some();
        let wait = if animating {
            Duration::from_millis(14)
        } else {
            Duration::from_millis(120)
        };
        let cmd = match rx.recv_timeout(wait) {
            Ok(c) => Some(c),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        match cmd {
            Some(Cmd::Quit) => break,
            Some(Cmd::Hide) => {
                surf.hide()?;
                pos = None;
                glide_state = None;
                ripple = None;
            }
            Some(Cmd::MoveTo(p)) | Some(Cmd::Click(p)) if true => {
                let is_click = matches!(cmd, Some(Cmd::Click(_)));
                let target = (p.x as f32, p.y as f32);
                last_cmd = Instant::now();
                match pos {
                    None => {
                        pos = Some(target);
                        place(&mut surf, target)?;
                        surf.present(&render(None))?;
                        surf.show()?;
                    }
                    Some(cur) if is_click => {
                        // The click lands where the cursor is: finish any glide first.
                        let _ = cur;
                        pos = Some(target);
                        glide_state = None;
                        place(&mut surf, target)?;
                    }
                    Some(cur) => {
                        let d = ((target.0 - cur.0).powi(2) + (target.1 - cur.1).powi(2)).sqrt();
                        glide_state = Some(Glide {
                            from: cur,
                            to: target,
                            t0: Instant::now(),
                            dur_ms: glide_ms(d),
                        });
                        surf.show()?;
                    }
                }
                if is_click {
                    ripple = Some(Instant::now());
                    surf.show()?;
                }
            }
            _ => {}
        }
        if let Some(g) = &glide_state {
            let t = g.t0.elapsed().as_secs_f32() * 1000.0 / g.dur_ms;
            let p = glide(g.from, g.to, t);
            pos = Some(p);
            place(&mut surf, p)?;
            if t >= 1.0 {
                glide_state = None;
            }
        }
        if let Some(t0) = ripple {
            if t0.elapsed().as_millis() >= RIPPLE_MS {
                ripple = None;
                surf.present(&render(None))?;
            } else {
                surf.present(&render(Some(
                    t0.elapsed().as_millis() as f32 / RIPPLE_MS as f32,
                )))?;
            }
        }
        let _ = surf.events()?;
        if surf.is_shown()
            && glide_state.is_none()
            && ripple.is_none()
            && last_cmd.elapsed() > IDLE_HIDE
        {
            surf.hide()?;
            pos = None;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha(pm: &Pixmap, x: u32, y: u32) -> u8 {
        pm.data()[((y * pm.width() + x) * 4 + 3) as usize]
    }

    #[test]
    fn arrow_tip_and_tag_are_drawn_ripple_only_when_asked() {
        let pm = render(None);
        assert!(alpha(&pm, 52, 56) > 200, "arrow body");
        assert_eq!(alpha(&pm, 10, 10), 0, "far corner empty");
        let tag_y = (TIP.1 + 29.0) as u32;
        assert!(
            alpha(&pm, (TIP.0 + 20.0) as u32, tag_y) > 200,
            "tag background"
        );
        assert_eq!(alpha(&pm, 20, 50), 0, "no ripple yet");
        let r = render(Some(0.5));
        let hit = (8..60u32).any(|d| alpha(&r, TIP.0 as u32 - d, TIP.1 as u32) > 200 && d > 12);
        assert!(hit, "ripple ring present at 50%");
    }

    #[test]
    fn glide_is_monotone_ease_out_and_bounded() {
        let (a, b) = ((0.0, 0.0), (100.0, 40.0));
        assert_eq!(glide(a, b, 0.0), a);
        assert_eq!(glide(a, b, 1.0), b);
        assert_eq!(glide(a, b, 2.0), b);
        let mut prev = 0.0;
        for i in 0..=10 {
            let x = glide(a, b, i as f32 / 10.0).0;
            assert!(x >= prev);
            prev = x;
        }
        assert!(glide(a, b, 0.5).0 > 50.0, "ease-out is front-loaded");
        assert_eq!(glide_ms(1.0), 90.0);
        assert_eq!(glide_ms(10_000.0), 260.0);
    }
}

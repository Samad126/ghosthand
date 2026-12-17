//! The window's own title bar, replacing the desktop's: brand and status on the left, drag to
//! move, double-click to maximize, and minimize / maximize / close on the right. Without OS
//! decorations the window also needs its own resize edges ([`resize_edges`]).

use crate::theme::*;
use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontId, Pos2, Rect, ResizeDirection, Sense, Stroke,
    StrokeKind, Ui, Vec2, ViewportCommand,
};

pub const HEIGHT: f32 = 36.0;
const BUTTON_W: f32 = 44.0;
/// How far in from the window edge a press starts a resize.
const EDGE: f32 = 5.0;

#[derive(Clone, Copy, PartialEq)]
enum Glyph {
    Minimize,
    Maximize,
    Restore,
    Close,
}

fn glyph(ui: &Ui, rect: Rect, g: Glyph, color: Color32) {
    let c = rect.center();
    let s = Stroke::new(1.2, color);
    let p = ui.painter();
    match g {
        Glyph::Minimize => {
            p.line_segment([c + Vec2::new(-5.0, 0.0), c + Vec2::new(5.0, 0.0)], s);
        }
        Glyph::Maximize => {
            p.rect_stroke(
                Rect::from_center_size(c, Vec2::splat(10.0)),
                1.0,
                s,
                StrokeKind::Inside,
            );
        }
        Glyph::Restore => {
            p.rect_stroke(
                Rect::from_center_size(c + Vec2::new(-1.0, 1.0), Vec2::splat(8.0)),
                1.0,
                s,
                StrokeKind::Inside,
            );
            p.line_segment([c + Vec2::new(-1.0, -5.0), c + Vec2::new(5.0, -5.0)], s);
            p.line_segment([c + Vec2::new(5.0, -5.0), c + Vec2::new(5.0, 2.0)], s);
        }
        Glyph::Close => {
            p.line_segment([c + Vec2::new(-4.5, -4.5), c + Vec2::new(4.5, 4.5)], s);
            p.line_segment([c + Vec2::new(-4.5, 4.5), c + Vec2::new(4.5, -4.5)], s);
        }
    }
}

/// Draw the bar. `badge` is the colour and word of the app's state ("ready", "working", ...).
pub fn show(ui: &mut Ui, badge: (Color32, &str)) {
    let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
    let (rect, bar) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), HEIGHT),
        Sense::click_and_drag(),
    );
    if bar.drag_started_by(egui::PointerButton::Primary) {
        ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
    }
    if bar.double_clicked() {
        ui.ctx()
            .send_viewport_cmd(ViewportCommand::Maximized(!maximized));
    }
    let mid = rect.center().y;
    let p = ui.painter();
    p.line_segment(
        [rect.left_bottom(), rect.right_bottom()],
        Stroke::new(1.0, LINE),
    );

    // Brand: a bone dot and the name, then the state.
    p.circle_filled(Pos2::new(rect.left() + 20.0, mid), 4.0, BONE);
    let name = p.text(
        Pos2::new(rect.left() + 34.0, mid),
        Align2::LEFT_CENTER,
        "Ghostwright",
        FontId::new(13.0, sans()),
        TEXT,
    );
    let x = name.right() + 16.0;
    p.circle_filled(Pos2::new(x + 4.0, mid), 3.0, badge.0);
    p.text(
        Pos2::new(x + 14.0, mid),
        Align2::LEFT_CENTER,
        badge.1,
        FontId::new(12.0, sans()),
        MUTED,
    );

    // Window buttons, right to left: close, maximize / restore, minimize.
    let buttons = [
        (Glyph::Close, ViewportCommand::Close),
        (
            if maximized {
                Glyph::Restore
            } else {
                Glyph::Maximize
            },
            ViewportCommand::Maximized(!maximized),
        ),
        (Glyph::Minimize, ViewportCommand::Minimized(true)),
    ];
    for (i, (g, cmd)) in buttons.into_iter().enumerate() {
        let r = Rect::from_min_size(
            Pos2::new(rect.right() - BUTTON_W * (i as f32 + 1.0), rect.top()),
            Vec2::new(BUTTON_W, HEIGHT - 1.0),
        );
        let resp = ui.interact(r, ui.scope_id().with(("window-button", i)), Sense::click());
        let hot = resp.hovered();
        if hot {
            ui.painter()
                .rect_filled(r, 0.0, if g == Glyph::Close { STOP } else { RAISED });
        }
        glyph(ui, r, g, if hot && g == Glyph::Close { INK } else { TEXT });
        if resp.clicked() {
            ui.ctx().send_viewport_cmd(cmd);
        }
    }
}

/// Which edge or corner of a window of `rect` the point `p` is on, if any.
fn edge_at(rect: Rect, p: Pos2) -> Option<ResizeDirection> {
    if !rect.contains(p) {
        return None;
    }
    let left = p.x - rect.left() < EDGE;
    let right = rect.right() - p.x < EDGE;
    let top = p.y - rect.top() < EDGE;
    let bottom = rect.bottom() - p.y < EDGE;
    Some(match (left, right, top, bottom) {
        (true, _, true, _) => ResizeDirection::NorthWest,
        (_, true, true, _) => ResizeDirection::NorthEast,
        (true, _, _, true) => ResizeDirection::SouthWest,
        (_, true, _, true) => ResizeDirection::SouthEast,
        (true, ..) => ResizeDirection::West,
        (_, true, ..) => ResizeDirection::East,
        (_, _, true, _) => ResizeDirection::North,
        (_, _, _, true) => ResizeDirection::South,
        _ => return None,
    })
}

fn cursor_for(d: ResizeDirection) -> CursorIcon {
    match d {
        ResizeDirection::North => CursorIcon::ResizeNorth,
        ResizeDirection::South => CursorIcon::ResizeSouth,
        ResizeDirection::East => CursorIcon::ResizeEast,
        ResizeDirection::West => CursorIcon::ResizeWest,
        ResizeDirection::NorthEast => CursorIcon::ResizeNorthEast,
        ResizeDirection::NorthWest => CursorIcon::ResizeNorthWest,
        ResizeDirection::SouthEast => CursorIcon::ResizeSouthEast,
        ResizeDirection::SouthWest => CursorIcon::ResizeSouthWest,
    }
}

/// Resize handles on the window's edges (a window without decorations has none of its own), and
/// a thin outline so it does not melt into the desktop. Call once per frame, after the panels.
pub fn resize_edges(ctx: &egui::Context) {
    let rect = ctx.content_rect();
    let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
    if !maximized {
        let hover = ctx.input(|i| i.pointer.hover_pos());
        if let Some(d) = hover.and_then(|p| edge_at(rect, p)) {
            ctx.set_cursor_icon(cursor_for(d));
            if ctx.input(|i| i.pointer.primary_pressed()) {
                ctx.send_viewport_cmd(ViewportCommand::BeginResize(d));
            }
        }
    }
    ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::unique("window-outline"),
    ))
    .rect_stroke(rect, 0.0, Stroke::new(1.0, LINE), StrokeKind::Inside);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edges_and_corners_are_found_and_the_middle_is_not() {
        let r = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0));
        assert_eq!(
            edge_at(r, Pos2::new(500.0, 1.0)),
            Some(ResizeDirection::North)
        );
        assert_eq!(
            edge_at(r, Pos2::new(999.0, 350.0)),
            Some(ResizeDirection::East)
        );
        assert_eq!(
            edge_at(r, Pos2::new(1.0, 699.0)),
            Some(ResizeDirection::SouthWest)
        );
        assert_eq!(
            edge_at(r, Pos2::new(998.0, 2.0)),
            Some(ResizeDirection::NorthEast)
        );
        assert_eq!(edge_at(r, Pos2::new(500.0, 350.0)), None);
        assert_eq!(edge_at(r, Pos2::new(-3.0, 350.0)), None);
    }
}

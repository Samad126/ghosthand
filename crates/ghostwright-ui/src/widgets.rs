//! Small hand-drawn controls so the app doesn't look like a stock widget gallery.

use crate::theme::*;
use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Response, Sense, Stroke, StrokeKind, Ui, Vec2,
};

pub fn label_caps(ui: &mut Ui, text: &str) {
    ui.label(
        egui::RichText::new(text.to_uppercase())
            .size(10.5)
            .color(FAINT)
            .extra_letter_spacing(1.2),
    );
}

/// Filled bone button for the one primary action on a screen.
pub fn primary(ui: &mut Ui, text: &str, enabled: bool) -> Response {
    button(ui, text, enabled, BONE, INK, None)
}

/// Quiet outlined button.
pub fn secondary(ui: &mut Ui, text: &str, enabled: bool) -> Response {
    button(ui, text, enabled, Color32::TRANSPARENT, TEXT, Some(LINE))
}

/// Only for stopping a run.
pub fn danger(ui: &mut Ui, text: &str, enabled: bool) -> Response {
    button(
        ui,
        text,
        enabled,
        STOP,
        Color32::from_rgb(0x1a, 0x0e, 0x0c),
        None,
    )
}

fn button(
    ui: &mut Ui,
    text: &str,
    enabled: bool,
    fill: Color32,
    fg: Color32,
    stroke: Option<Color32>,
) -> Response {
    let font = FontId::new(13.0, sans());
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, fg);
    let size = Vec2::new(galley.size().x + 28.0, 32.0);
    let (rect, resp) = ui.allocate_exact_size(
        size,
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let hover = enabled && resp.hovered();
    let down = enabled && resp.is_pointer_button_down_on();
    let mut f = fill;
    if hover && fill != Color32::TRANSPARENT {
        f = f.gamma_multiply(1.06);
    }
    if hover && fill == Color32::TRANSPARENT {
        f = RAISED;
    }
    if down {
        f = f.gamma_multiply(0.92);
    }
    let alpha = if enabled { 1.0 } else { 0.38 };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(R_SM), f.gamma_multiply(alpha));
    if let Some(s) = stroke {
        let s = if hover {
            Color32::from_rgb(0x4a, 0x50, 0x57)
        } else {
            s
        };
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(R_SM),
            Stroke::new(1.0, s.gamma_multiply(alpha)),
            StrokeKind::Inside,
        );
    }
    ui.painter().galley(
        rect.center() - galley.size() / 2.0,
        galley,
        fg.gamma_multiply(alpha),
    );
    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

/// Segmented control; returns true when the selection changed.
pub fn segmented(ui: &mut Ui, selected: &mut usize, options: &[&str]) -> bool {
    let font = FontId::new(12.5, sans());
    let widths: Vec<f32> = options
        .iter()
        .map(|o| {
            ui.painter()
                .layout_no_wrap(o.to_string(), font.clone(), TEXT)
                .size()
                .x
                + 22.0
        })
        .collect();
    let total: f32 = widths.iter().sum::<f32>() + 4.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(total, 30.0), Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(R_SM + 1), RAIL);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(R_SM + 1),
        Stroke::new(1.0, LINE),
        StrokeKind::Inside,
    );
    let mut x = rect.left() + 2.0;
    let mut changed = false;
    for (i, o) in options.iter().enumerate() {
        let seg =
            egui::Rect::from_min_size(egui::pos2(x, rect.top() + 2.0), Vec2::new(widths[i], 26.0));
        let r = ui.interact(seg, ui.make_persistent_id(("seg", i, *o)), Sense::click());
        let on = *selected == i;
        if on {
            ui.painter()
                .rect_filled(seg, CornerRadius::same(R_SM), RAISED);
            ui.painter().rect_stroke(
                seg,
                CornerRadius::same(R_SM),
                Stroke::new(1.0, Color32::from_rgb(0x3d, 0x42, 0x48)),
                StrokeKind::Inside,
            );
        } else if r.hovered() {
            ui.painter().rect_filled(
                seg,
                CornerRadius::same(R_SM),
                Color32::from_rgb(0x1b, 0x1d, 0x20),
            );
        }
        ui.painter().text(
            seg.center(),
            Align2::CENTER_CENTER,
            o,
            font.clone(),
            if on { TEXT } else { MUTED },
        );
        if r.clicked() && !on {
            *selected = i;
            changed = true;
        }
        x += widths[i];
    }
    changed
}

/// A status dot + word, e.g. "running".
pub fn status(ui: &mut Ui, color: Color32, text: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 7.0;
        let (r, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
        ui.painter().circle_filled(r.center(), 3.5, color);
        ui.label(egui::RichText::new(text).size(12.5).color(MUTED));
    });
}

/// A one-pixel horizontal rule.
pub fn rule(ui: &mut Ui) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(r, 0.0, LINE);
}

/// Nav item for the left rail.
pub fn nav_item(ui: &mut Ui, text: &str, active: bool) -> Response {
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 32.0), Sense::click());
    if active {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(R_SM), RAISED);
        let bar =
            egui::Rect::from_min_size(rect.left_top() + Vec2::new(0.0, 7.0), Vec2::new(2.0, 18.0));
        ui.painter().rect_filled(bar, 1.0, BONE);
    } else if resp.hovered() {
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(R_SM),
            Color32::from_rgb(0x18, 0x1a, 0x1c),
        );
    }
    ui.painter().text(
        rect.left_center() + Vec2::new(14.0, 0.0),
        Align2::LEFT_CENTER,
        text,
        FontId::new(13.5, sans()),
        if active { TEXT } else { MUTED },
    );
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A bordered, full-width surface used for settings groups and the preview.
pub fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0, LINE))
        .corner_radius(CornerRadius::same(R_MD))
        .inner_margin(egui::Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// A card containing a two-column form. Rows are added with [`field`].
pub fn form<R>(ui: &mut Ui, id: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    card(ui, |ui| {
        egui::Grid::new(id)
            .num_columns(2)
            .min_col_width(220.0)
            .spacing([20.0, 16.0])
            .show(ui, add)
            .inner
    })
}

/// One row of a [`form`]: caption (and optional hint) on the left, control on the right.
pub fn field<R>(
    ui: &mut Ui,
    caption: &str,
    hint: Option<&str>,
    add: impl FnOnce(&mut Ui) -> R,
) -> R {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.label(egui::RichText::new(caption).size(13.0));
        if let Some(h) = hint {
            ui.label(egui::RichText::new(h).size(11.0).color(FAINT));
        }
    });
    let r = ui.horizontal(|ui| add(ui)).inner;
    ui.end_row();
    r
}

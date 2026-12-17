//! Mapping between the (downscaled) screenshot the model sees and real screen pixels.

use ghostwright_core::geometry::Rect;
use ghostwright_core::Action;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Scale {
    pub x: f64,
    pub y: f64,
    /// Top-left of the viewed area on the combined desktop (non-zero for a second monitor).
    pub origin: (i32, i32),
}

impl Scale {
    pub const IDENTITY: Scale = Scale {
        x: 1.0,
        y: 1.0,
        origin: (0, 0),
    };

    /// Scale for a screen of `real` pixels shown to the model as `shown` pixels.
    pub fn new(real: (u32, u32), shown: (u32, u32)) -> Self {
        Self {
            x: real.0 as f64 / shown.0.max(1) as f64,
            y: real.1 as f64 / shown.1.max(1) as f64,
            origin: (0, 0),
        }
    }

    /// Scale for viewing `view` (a monitor, or the whole desktop) shown as `shown` pixels.
    pub fn for_view(view: Rect, shown: (u32, u32)) -> Self {
        Self {
            origin: (view.x, view.y),
            ..Self::new((view.width, view.height), shown)
        }
    }

    /// Real desktop point -> screenshot point (inverse of `to_real` for points).
    pub fn to_shown(&self, p: ghostwright_core::Point) -> ghostwright_core::Point {
        ghostwright_core::Point::new(
            ((p.x - self.origin.0) as f64 / self.x).round() as i32,
            ((p.y - self.origin.1) as f64 / self.y).round() as i32,
        )
    }

    /// Real desktop rectangle -> screenshot rectangle.
    pub fn rect_to_shown(&self, r: Rect) -> Rect {
        let tl = self.to_shown(ghostwright_core::Point::new(r.x, r.y));
        Rect::new(
            tl.x,
            tl.y,
            (r.width as f64 / self.x).round() as u32,
            (r.height as f64 / self.y).round() as u32,
        )
    }

    fn px(&self, v: i32) -> i32 {
        (v as f64 * self.x).round() as i32 + self.origin.0
    }
    fn py(&self, v: i32) -> i32 {
        (v as f64 * self.y).round() as i32 + self.origin.1
    }

    /// Convert an action expressed in screenshot coordinates to real screen coordinates.
    pub fn to_real(&self, a: &Action) -> Action {
        let mut a = a.clone();
        match &mut a {
            Action::MouseMove { x, y }
            | Action::Click { x, y, .. }
            | Action::Point { x, y, .. }
            | Action::Scroll { x, y, .. } => {
                *x = self.px(*x);
                *y = self.py(*y);
            }
            Action::Drag {
                from_x,
                from_y,
                to_x,
                to_y,
            } => {
                *from_x = self.px(*from_x);
                *from_y = self.py(*from_y);
                *to_x = self.px(*to_x);
                *to_y = self.py(*to_y);
            }
            Action::Screenshot { region: Some(r) } => {
                *r = Rect::new(
                    self.px(r.x),
                    self.py(r.y),
                    (r.width as f64 * self.x).round() as u32,
                    (r.height as f64 * self.y).round() as u32,
                );
            }
            _ => {}
        }
        a
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ghostwright_core::MouseButton;

    #[test]
    fn scales_points_and_regions() {
        let s = Scale::new((2560, 1440), (1280, 720));
        assert_eq!((s.x, s.y), (2.0, 2.0));
        assert_eq!(
            s.to_real(&Action::Click {
                x: 10,
                y: 20,
                button: MouseButton::Left,
                count: 1
            }),
            Action::Click {
                x: 20,
                y: 40,
                button: MouseButton::Left,
                count: 1
            }
        );
        assert_eq!(
            s.to_real(&Action::Screenshot {
                region: Some(Rect::new(1, 2, 3, 4))
            }),
            Action::Screenshot {
                region: Some(Rect::new(2, 4, 6, 8))
            }
        );
        assert_eq!(s.to_real(&Action::Wait { ms: 5 }), Action::Wait { ms: 5 });
        assert_eq!(
            s.to_real(&Action::Point {
                x: 3,
                y: 4,
                label: Some("x".into())
            }),
            Action::Point {
                x: 6,
                y: 8,
                label: Some("x".into())
            }
        );
    }

    #[test]
    fn second_monitor_offsets_and_round_trips() {
        let view = Rect::new(1920, 0, 1920, 1080);
        let s = Scale::for_view(view, (1280, 720));
        assert_eq!(s.origin, (1920, 0));
        // screenshot (100, 50) -> real desktop (1920 + 150, 75)
        assert_eq!(
            s.to_real(&Action::Click {
                x: 100,
                y: 50,
                button: MouseButton::Left,
                count: 1
            }),
            Action::Click {
                x: 2070,
                y: 75,
                button: MouseButton::Left,
                count: 1
            }
        );
        assert_eq!(
            s.to_real(&Action::Drag {
                from_x: 0,
                from_y: 0,
                to_x: 1280,
                to_y: 720
            }),
            Action::Drag {
                from_x: 1920,
                from_y: 0,
                to_x: 3840,
                to_y: 1080
            }
        );
        assert_eq!(
            s.to_real(&Action::Screenshot {
                region: Some(Rect::new(10, 10, 100, 100))
            }),
            Action::Screenshot {
                region: Some(Rect::new(1935, 15, 150, 150))
            }
        );
        let back = s.to_shown(ghostwright_core::Point::new(2070, 75));
        assert_eq!((back.x, back.y), (100, 50));
        assert_eq!(
            s.rect_to_shown(Rect::new(1920, 0, 960, 540)),
            Rect::new(0, 0, 640, 360)
        );
    }
}

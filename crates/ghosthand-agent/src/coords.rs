//! Mapping between the (downscaled) screenshot the model sees and real screen pixels.

use ghosthand_core::geometry::Rect;
use ghosthand_core::Action;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Scale {
    pub x: f64,
    pub y: f64,
}

impl Scale {
    pub const IDENTITY: Scale = Scale { x: 1.0, y: 1.0 };

    /// Scale for a screen of `real` pixels shown to the model as `shown` pixels.
    pub fn new(real: (u32, u32), shown: (u32, u32)) -> Self {
        Self {
            x: real.0 as f64 / shown.0.max(1) as f64,
            y: real.1 as f64 / shown.1.max(1) as f64,
        }
    }

    fn px(&self, v: i32) -> i32 {
        (v as f64 * self.x).round() as i32
    }
    fn py(&self, v: i32) -> i32 {
        (v as f64 * self.y).round() as i32
    }

    /// Convert an action expressed in screenshot coordinates to real screen coordinates.
    pub fn to_real(&self, a: &Action) -> Action {
        let mut a = a.clone();
        match &mut a {
            Action::MouseMove { x, y }
            | Action::Click { x, y, .. }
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
    use ghosthand_core::MouseButton;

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
    }
}

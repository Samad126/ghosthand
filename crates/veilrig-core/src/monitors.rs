//! Multi-monitor support: which displays exist, and which one the agent works on.

use crate::geometry::{Point, Rect};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorInfo {
    /// Zero-based position in left-to-right, top-to-bottom order.
    pub index: usize,
    pub name: String,
    /// Position and size on the combined desktop.
    pub rect: Rect,
    pub primary: bool,
}

/// Which monitor the agent looks at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MonitorChoice {
    /// The monitor the mouse pointer is on when the task starts (default).
    #[default]
    Pointer,
    Primary,
    /// The whole combined desktop, all monitors at once.
    All,
    /// A specific monitor, zero-based internally (users type it 1-based).
    Index(usize),
}

impl std::str::FromStr for MonitorChoice {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "pointer" | "mouse" | "cursor" | "current" => Ok(Self::Pointer),
            "primary" | "main" => Ok(Self::Primary),
            "all" | "desktop" => Ok(Self::All),
            n => match n.parse::<usize>() {
                Ok(i) if i >= 1 => Ok(Self::Index(i - 1)),
                _ => Err(format!(
                    "monitor must be pointer, primary, all, or a number starting at 1 (got '{s}')"
                )),
            },
        }
    }
}

impl std::fmt::Display for MonitorChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Pointer => write!(f, "pointer"),
            Self::Primary => write!(f, "primary"),
            Self::All => write!(f, "all"),
            Self::Index(i) => write!(f, "{}", i + 1),
        }
    }
}

/// Index of the monitor containing `p`.
pub fn monitor_at(monitors: &[MonitorInfo], p: Point) -> Option<usize> {
    monitors
        .iter()
        .find(|m| m.rect.contains(p))
        .map(|m| m.index)
}

pub fn primary(monitors: &[MonitorInfo]) -> Option<usize> {
    monitors
        .iter()
        .find(|m| m.primary)
        .or_else(|| monitors.first())
        .map(|m| m.index)
}

/// Resolve a choice to a monitor index; `None` means "the whole desktop".
/// Falls back to the primary monitor when the requested one does not exist (unplugged display).
pub fn resolve(
    choice: MonitorChoice,
    monitors: &[MonitorInfo],
    pointer: Option<Point>,
) -> Option<usize> {
    match choice {
        MonitorChoice::All => None,
        MonitorChoice::Primary => primary(monitors),
        MonitorChoice::Pointer => pointer
            .and_then(|p| monitor_at(monitors, p))
            .or_else(|| primary(monitors)),
        MonitorChoice::Index(i) => {
            if monitors.iter().any(|m| m.index == i) {
                Some(i)
            } else {
                primary(monitors)
            }
        }
    }
}

/// The smallest rectangle containing every monitor.
pub fn bounding(monitors: &[MonitorInfo]) -> Rect {
    let (mut x1, mut y1, mut x2, mut y2) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
    for m in monitors {
        x1 = x1.min(m.rect.x);
        y1 = y1.min(m.rect.y);
        x2 = x2.max(m.rect.x + m.rect.width as i32);
        y2 = y2.max(m.rect.y + m.rect.height as i32);
    }
    if monitors.is_empty() {
        return Rect::default();
    }
    Rect::new(x1, y1, (x2 - x1) as u32, (y2 - y1) as u32)
}

/// Order left-to-right then top-to-bottom and number them from 0.
pub fn normalize(mut list: Vec<MonitorInfo>) -> Vec<MonitorInfo> {
    list.retain(|m| m.rect.width > 0 && m.rect.height > 0);
    list.sort_by_key(|m| (m.rect.x, m.rect.y));
    for (i, m) in list.iter_mut().enumerate() {
        m.index = i;
    }
    if !list.is_empty() && !list.iter().any(|m| m.primary) {
        list[0].primary = true;
    }
    list
}

/// One line per monitor, for prompts and CLI output: `1: eDP-1 1920×1080 at 0,0 (primary)`.
pub fn describe(monitors: &[MonitorInfo]) -> String {
    monitors
        .iter()
        .map(|m| {
            format!(
                "{}: {} {}×{} at {},{}{}",
                m.index + 1,
                m.name,
                m.rect.width,
                m.rect.height,
                m.rect.x,
                m.rect.y,
                if m.primary { " (primary)" } else { "" }
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn two() -> Vec<MonitorInfo> {
        normalize(vec![
            MonitorInfo {
                index: 9,
                name: "HDMI".into(),
                rect: Rect::new(1920, 0, 1920, 1080),
                primary: false,
            },
            MonitorInfo {
                index: 9,
                name: "eDP".into(),
                rect: Rect::new(0, 0, 1920, 1080),
                primary: true,
            },
        ])
    }

    #[test]
    fn normalizes_order_and_numbers() {
        let m = two();
        assert_eq!((m[0].name.as_str(), m[0].index), ("eDP", 0));
        assert_eq!((m[1].name.as_str(), m[1].index), ("HDMI", 1));
        let none_primary = normalize(vec![MonitorInfo {
            index: 0,
            name: "a".into(),
            rect: Rect::new(0, 0, 10, 10),
            primary: false,
        }]);
        assert!(none_primary[0].primary);
        assert!(
            normalize(vec![MonitorInfo {
                index: 0,
                name: "z".into(),
                rect: Rect::new(0, 0, 0, 0),
                primary: false
            }])
            .is_empty()
        );
    }

    #[test]
    fn parses_choices() {
        assert_eq!("pointer".parse(), Ok(MonitorChoice::Pointer));
        assert_eq!("".parse(), Ok(MonitorChoice::Pointer));
        assert_eq!("Primary".parse(), Ok(MonitorChoice::Primary));
        assert_eq!("all".parse(), Ok(MonitorChoice::All));
        assert_eq!("2".parse(), Ok(MonitorChoice::Index(1)));
        assert!("0".parse::<MonitorChoice>().is_err());
        assert!("left".parse::<MonitorChoice>().is_err());
        assert_eq!(MonitorChoice::Index(1).to_string(), "2");
    }

    #[test]
    fn resolves_with_fallbacks() {
        let m = two();
        assert_eq!(
            resolve(MonitorChoice::Pointer, &m, Some(Point::new(2000, 50))),
            Some(1)
        );
        assert_eq!(
            resolve(MonitorChoice::Pointer, &m, Some(Point::new(5, 5))),
            Some(0)
        );
        assert_eq!(resolve(MonitorChoice::Pointer, &m, None), Some(0));
        assert_eq!(
            resolve(MonitorChoice::Pointer, &m, Some(Point::new(99999, 5))),
            Some(0)
        );
        assert_eq!(resolve(MonitorChoice::Index(1), &m, None), Some(1));
        assert_eq!(
            resolve(MonitorChoice::Index(7), &m, None),
            Some(0),
            "unplugged monitor falls back to primary"
        );
        assert_eq!(resolve(MonitorChoice::All, &m, None), None);
        assert_eq!(resolve(MonitorChoice::Primary, &m, None), Some(0));
    }

    #[test]
    fn bounds_and_description() {
        let m = two();
        assert_eq!(bounding(&m), Rect::new(0, 0, 3840, 1080));
        assert_eq!(bounding(&[]), Rect::default());
        assert!(describe(&m).starts_with("1: eDP 1920×1080 at 0,0 (primary); 2: HDMI"));
    }

    #[test]
    fn negative_origins_work() {
        let m = normalize(vec![
            MonitorInfo {
                index: 0,
                name: "L".into(),
                rect: Rect::new(-1280, 0, 1280, 1024),
                primary: false,
            },
            MonitorInfo {
                index: 0,
                name: "M".into(),
                rect: Rect::new(0, 0, 1920, 1080),
                primary: true,
            },
        ]);
        assert_eq!(m[0].name, "L");
        assert_eq!(bounding(&m), Rect::new(-1280, 0, 3200, 1080));
        assert_eq!(monitor_at(&m, Point::new(-5, 10)), Some(0));
    }
}

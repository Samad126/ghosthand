//! Workspace and window helpers shared by the executor and the instant-command grammar: which
//! workspace does "next" or "2" mean, and which window does "firefox" mean.

use crate::error::{Error, Result};
use crate::platform::{DesktopInfo, WindowInfo};

/// The 0-based workspace that `to` names, given where we are now.
///
/// `next` / `previous` wrap around (also `right`, `left`, `forward`, `back`); a number is 1-based,
/// as people say it ("workspace 2" is the second one).
pub fn resolve_workspace(to: &str, d: DesktopInfo) -> Result<u32> {
    if d.count <= 1 {
        return Err(Error::InvalidAction(
            "there is only one workspace, so there is nothing to switch to".into(),
        ));
    }
    let t = to.trim().to_lowercase();
    match t.as_str() {
        "next" | "right" | "forward" => Ok((d.current + 1) % d.count),
        "previous" | "prev" | "left" | "back" | "backward" => {
            Ok((d.current + d.count - 1) % d.count)
        }
        _ => match t.parse::<u32>() {
            Ok(n) if (1..=d.count).contains(&n) => Ok(n - 1),
            Ok(n) => Err(Error::InvalidAction(format!(
                "there is no workspace {n}; there are {} (numbered from 1)",
                d.count
            ))),
            Err(_) => Err(Error::InvalidAction(format!(
                "workspace must be next, previous or a number from 1 to {}, not \"{to}\"",
                d.count
            ))),
        },
    }
}

/// The window `query` means: an exact title or application name first, then a title containing
/// it, then an application name containing it (all ignoring case). Among equal matches a window
/// that is not already in front wins, so "switch to firefox" moves somewhere when there are two.
pub fn find_window<'a>(windows: &'a [WindowInfo], query: &str) -> Option<&'a WindowInfo> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return None;
    }
    let tiers: [&dyn Fn(&WindowInfo) -> bool; 3] = [
        &|w| w.title.to_lowercase() == q || w.class.to_lowercase() == q,
        &|w| w.title.to_lowercase().contains(&q),
        &|w| w.class.to_lowercase().contains(&q),
    ];
    for tier in tiers {
        let hits: Vec<&WindowInfo> = windows.iter().filter(|w| tier(w)).collect();
        if let Some(w) = hits.iter().find(|w| !w.active).or(hits.first()) {
            return Some(w);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Rect;

    fn d(current: u32, count: u32) -> DesktopInfo {
        DesktopInfo { current, count }
    }

    fn win(id: u64, title: &str, class: &str, active: bool) -> WindowInfo {
        WindowInfo {
            id,
            title: title.into(),
            class: class.into(),
            rect: Rect::new(0, 0, 100, 100),
            active,
        }
    }

    #[test]
    fn next_and_previous_wrap_around() {
        assert_eq!(resolve_workspace("next", d(0, 4)).unwrap(), 1);
        assert_eq!(resolve_workspace("next", d(3, 4)).unwrap(), 0);
        assert_eq!(resolve_workspace("Previous", d(0, 4)).unwrap(), 3);
        assert_eq!(resolve_workspace("left", d(2, 4)).unwrap(), 1);
        assert_eq!(resolve_workspace("right", d(2, 4)).unwrap(), 3);
        // Two workspaces: "switch" always goes to the other one.
        assert_eq!(resolve_workspace("next", d(0, 2)).unwrap(), 1);
        assert_eq!(resolve_workspace("next", d(1, 2)).unwrap(), 0);
    }

    #[test]
    fn numbers_are_one_based_and_checked() {
        assert_eq!(resolve_workspace("1", d(2, 4)).unwrap(), 0);
        assert_eq!(resolve_workspace(" 4 ", d(0, 4)).unwrap(), 3);
        for bad in ["0", "5", "-1", "second", ""] {
            assert!(resolve_workspace(bad, d(0, 4)).is_err(), "{bad:?}");
        }
        let e = resolve_workspace("9", d(0, 4)).unwrap_err().to_string();
        assert!(e.contains("no workspace 9") && e.contains("4"), "{e}");
    }

    #[test]
    fn one_workspace_means_nothing_to_switch_to() {
        let e = resolve_workspace("next", d(0, 1)).unwrap_err().to_string();
        assert!(e.contains("only one workspace"), "{e}");
    }

    #[test]
    fn windows_are_found_by_title_or_application_name() {
        let w = vec![
            win(1, "Inbox - Mozilla Firefox", "firefox", true),
            win(2, "Documents", "nemo", false),
            win(3, "Terminal", "gnome-terminal-server", false),
            win(4, "GitHub - Mozilla Firefox", "firefox", false),
        ];
        assert_eq!(find_window(&w, "documents").unwrap().id, 2);
        assert_eq!(find_window(&w, "TERMINAL").unwrap().id, 3);
        assert_eq!(find_window(&w, "nemo").unwrap().id, 2);
        // Two Firefox windows: the one that is not already in front.
        assert_eq!(find_window(&w, "firefox").unwrap().id, 4);
        assert_eq!(find_window(&w, "github").unwrap().id, 4);
        // An exact match beats a looser one.
        let w2 = vec![win(1, "Notes app", "x", false), win(2, "Notes", "y", false)];
        assert_eq!(find_window(&w2, "notes").unwrap().id, 2);
        assert!(find_window(&w, "spotify").is_none());
        assert!(find_window(&w, "  ").is_none());
    }
}

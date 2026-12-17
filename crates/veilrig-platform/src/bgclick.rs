//! The platform-independent parts of background clicks (a click handed straight to the window
//! under a point, without moving the person's pointer). The OS-specific delivery lives in the
//! backends; this holds the pieces that can be unit-tested anywhere.

/// Pack client coordinates into a Win32 mouse-message `lParam`: x in the low word, y in the high
/// word, each a signed 16-bit value (windows left of or above their parent get negative values).
pub fn mouse_lparam(x: i32, y: i32) -> isize {
    let (x, y) = (x as i16 as u16 as u32, y as i16 as u16 as u32);
    ((y << 16) | x) as i32 as isize
}

/// Window classes that do not read posted mouse messages, because they take input through their
/// own pipeline (UWP/XAML shells). Posting a click to one would "succeed" and do nothing, so the
/// backend declines and the caller makes a normal click.
pub fn class_takes_posted_clicks(class: &str) -> bool {
    const NO: [&str; 5] = [
        "Windows.UI.Core.CoreWindow",
        "ApplicationFrameInputSinkWindow",
        "Windows.UI.Composition.DesktopWindowContentBridge",
        "Microsoft.UI.Content.DesktopChildSiteBridge",
        "XamlExplorerHostIslandWindow",
    ];
    !NO.iter().any(|n| n.eq_ignore_ascii_case(class))
}

/// The process that owns the frontmost window containing `at`, from a front-to-back list of
/// `(pid, window rectangle)`. `None` when no window is there, or when the frontmost one is our
/// own (we never click our own overlay or app).
pub fn owner_at(
    windows: &[(i32, veilrig_core::geometry::Rect)],
    at: veilrig_core::geometry::Point,
    own_pid: i32,
) -> Option<i32> {
    let (pid, _) = windows.iter().find(|(_, r)| r.contains(at))?;
    (*pid != own_pid).then_some(*pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lparam_packs_x_low_and_y_high() {
        assert_eq!(mouse_lparam(10, 20), (20 << 16) | 10);
        assert_eq!(mouse_lparam(0, 0), 0);
    }

    #[test]
    fn lparam_keeps_negative_coordinates_in_16_bits() {
        let l = mouse_lparam(-1, -2);
        assert_eq!(l as u32 & 0xffff, 0xffff);
        assert_eq!((l as u32 >> 16) & 0xffff, 0xfffe);
        // Unpacks back to the same signed values, as the receiving window does.
        assert_eq!((l as u32 & 0xffff) as u16 as i16, -1);
        assert_eq!(((l as u32 >> 16) & 0xffff) as u16 as i16, -2);
    }

    #[test]
    fn the_frontmost_window_at_the_point_decides_the_owner() {
        use veilrig_core::geometry::{Point, Rect};
        let w = [
            (10, Rect::new(0, 0, 100, 100)),
            (20, Rect::new(0, 0, 500, 500)),
            (30, Rect::new(300, 300, 50, 50)),
        ];
        assert_eq!(owner_at(&w, Point::new(50, 50), 99), Some(10));
        assert_eq!(owner_at(&w, Point::new(200, 200), 99), Some(20));
        assert_eq!(owner_at(&w, Point::new(320, 320), 99), Some(20));
        assert_eq!(owner_at(&w, Point::new(600, 600), 99), None);
        // our own window in front: decline rather than click through it
        assert_eq!(owner_at(&w, Point::new(50, 50), 10), None);
    }

    #[test]
    fn xaml_hosts_are_declined_and_ordinary_windows_are_not() {
        assert!(!class_takes_posted_clicks("Windows.UI.Core.CoreWindow"));
        assert!(!class_takes_posted_clicks("windows.ui.core.corewindow"));
        assert!(class_takes_posted_clicks("Notepad"));
        assert!(class_takes_posted_clicks("Button"));
    }
}

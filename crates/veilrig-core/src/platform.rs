//! The OS abstraction. Backends (X11, mock, later macOS/Windows) implement [`Platform`].

use crate::action::MouseButton;
use crate::error::Result;
use crate::frame::Frame;
use crate::geometry::{Point, Rect, ScreenInfo};
use crate::monitors::MonitorInfo;
use serde::{Deserialize, Serialize};

/// The workspaces (virtual desktops) of the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopInfo {
    /// The current workspace, 0-based.
    pub current: u32,
    pub count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowInfo {
    pub id: u64,
    pub title: String,
    pub class: String,
    pub rect: Rect,
    pub active: bool,
}

/// Primitive screen/input/window/clipboard operations.
///
/// Higher-level behaviour (smooth mouse paths, chords, double clicks) lives in
/// [`crate::executor::Executor`] so every backend gets it for free.
pub trait Platform: Send + Sync {
    fn name(&self) -> &str;
    fn screen_info(&self) -> Result<ScreenInfo>;
    /// The connected monitors, left to right. Backends without monitor knowledge report
    /// the whole screen as one monitor.
    fn monitors(&self) -> Result<Vec<MonitorInfo>> {
        let s = self.screen_info()?;
        Ok(vec![MonitorInfo {
            index: 0,
            name: "screen".into(),
            rect: Rect::new(0, 0, s.width, s.height),
            primary: true,
        }])
    }
    /// Capture the screen, or a region of it, in physical pixels.
    fn capture(&self, region: Option<Rect>) -> Result<Frame>;

    fn cursor_position(&self) -> Result<Point>;
    fn mouse_move(&self, to: Point) -> Result<()>;
    fn mouse_button(&self, button: MouseButton, down: bool) -> Result<()>;
    /// Click at `at` by handing the click to the window under that point, without moving the
    /// person's pointer or taking focus from what they are doing. `Ok(true)` when it was
    /// delivered; `Ok(false)` when this backend or this window cannot take it, in which case the
    /// caller falls back to a normal click. Never leaves a button pressed.
    fn background_click(&self, _at: Point, _button: MouseButton, _count: u32) -> Result<bool> {
        Ok(false)
    }
    /// Scroll by whole wheel notches; positive `dy` scrolls down, positive `dx` right.
    fn scroll(&self, dx: i32, dy: i32) -> Result<()>;
    /// Press or release one key, named by X keysym-style name (`Return`, `a`, `ctrl`, `F5`).
    fn key(&self, key: &str, down: bool) -> Result<()>;
    fn type_text(&self, text: &str) -> Result<()>;

    fn list_windows(&self) -> Result<Vec<WindowInfo>>;
    fn active_window(&self) -> Result<Option<WindowInfo>>;
    fn focus_window(&self, id: u64) -> Result<()>;

    fn clipboard_get(&self) -> Result<String>;
    fn clipboard_set(&self, text: &str) -> Result<()>;

    fn open_url(&self, url: &str) -> Result<()>;

    /// Whether this backend can list and press the controls of the focused application.
    fn a11y_available(&self) -> bool {
        false
    }
    /// The controls of the focused application only (never other apps), at most `limit`.
    /// Password fields must be reported with `sensitive = true`; contents are never read.
    fn a11y_snapshot(&self, _limit: usize) -> Result<Vec<crate::a11y::A11yNode>> {
        Err(crate::error::Error::Unsupported(
            "accessibility controls are not available on this backend".into(),
        ))
    }
    /// Activate a control. The backend must first check that it still is the control `node`
    /// describes (same role and name, about the same place) and refuse otherwise.
    fn a11y_press(&self, _node: &crate::a11y::A11yNode) -> Result<()> {
        Err(crate::error::Error::Unsupported(
            "accessibility controls are not available on this backend".into(),
        ))
    }
    /// Replace the text of an editable control (same re-check as `a11y_press`).
    fn a11y_set_text(&self, _node: &crate::a11y::A11yNode, _text: &str) -> Result<()> {
        Err(crate::error::Error::Unsupported(
            "accessibility controls are not available on this backend".into(),
        ))
    }

    /// Start an installed application by (display or file) name. The name has already passed the
    /// safety policy; backends must never hand it to a shell.
    /// The workspaces and which one is showing.
    fn desktops(&self) -> Result<DesktopInfo> {
        Err(crate::error::Error::Unsupported(format!(
            "workspaces are not supported by the {} backend",
            self.name()
        )))
    }
    /// Show workspace `index` (0-based).
    fn switch_desktop(&self, _index: u32) -> Result<()> {
        Err(crate::error::Error::Unsupported(format!(
            "workspaces are not supported by the {} backend",
            self.name()
        )))
    }
    /// Minimize / maximize / restore / fullscreen / close the *active* window, or show the
    /// desktop. (`WindowOp::Focus` is handled by the executor with `list_windows` and
    /// `focus_window`.)
    fn window_op(&self, _op: crate::action::WindowOp) -> Result<()> {
        Err(crate::error::Error::Unsupported(format!(
            "window management is not supported by the {} backend",
            self.name()
        )))
    }

    fn launch_app(&self, name: &str) -> Result<()> {
        Err(crate::error::Error::Unsupported(format!(
            "launching '{name}' is not supported by the {} backend",
            self.name()
        )))
    }
}

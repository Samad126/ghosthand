//! The OS abstraction. Backends (X11, mock, later macOS/Windows) implement [`Platform`].

use crate::action::MouseButton;
use crate::error::Result;
use crate::frame::Frame;
use crate::geometry::{Point, Rect, ScreenInfo};
use crate::monitors::MonitorInfo;
use serde::{Deserialize, Serialize};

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

    /// Start an installed application by (display or file) name. The name has already passed the
    /// safety policy; backends must never hand it to a shell.
    fn launch_app(&self, name: &str) -> Result<()> {
        Err(crate::error::Error::Unsupported(format!(
            "launching '{name}' is not supported by the {} backend",
            self.name()
        )))
    }
}

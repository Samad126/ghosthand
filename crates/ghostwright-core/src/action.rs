//! The action vocabulary: everything Ghostwright can do to a computer.

use crate::frame::EncodedImage;
use crate::geometry::Rect;
use crate::overlay::OverlayItem;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    #[default]
    Left,
    Right,
    Middle,
}

fn one() -> u32 {
    1
}

/// What [`Action::Window`] does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowOp {
    /// Bring the window whose title or application name contains `title` to the front.
    Focus,
    /// Minimize the active window.
    Minimize,
    /// Maximize the active window.
    Maximize,
    /// Undo maximize / minimize / fullscreen of the active window.
    Restore,
    Fullscreen,
    ExitFullscreen,
    /// Minimize everything to show the desktop (or bring the windows back).
    ShowDesktop,
    /// Close the active window. Always asks the user first: unsaved work can be lost.
    Close,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    MouseMove {
        x: i32,
        y: i32,
    },
    Click {
        x: i32,
        y: i32,
        #[serde(default)]
        button: MouseButton,
        /// 1 = single, 2 = double, 3 = triple.
        #[serde(default = "one")]
        count: u32,
    },
    Drag {
        from_x: i32,
        from_y: i32,
        to_x: i32,
        to_y: i32,
    },
    Scroll {
        x: i32,
        y: i32,
        #[serde(default)]
        dx: i32,
        /// Positive scrolls down.
        #[serde(default)]
        dy: i32,
    },
    /// Type literal text.
    Type {
        text: String,
    },
    /// Press a key or chord, e.g. `Return`, `ctrl+c`, `ctrl+shift+t`.
    Key {
        keys: String,
    },
    Wait {
        ms: u64,
    },
    Screenshot {
        #[serde(default)]
        region: Option<Rect>,
    },
    CursorPosition,
    /// List the connected monitors.
    ListMonitors,
    /// Switch which monitor the screenshots show (1-based). Handled by the agent / MCP server.
    FocusMonitor {
        index: usize,
    },
    ListWindows,
    FocusWindow {
        id: u64,
    },
    ClipboardGet,
    ClipboardSet {
        text: String,
    },
    OpenUrl {
        url: String,
    },
    /// Press (activate) control number `n` of the latest controls list.
    PressControl {
        n: usize,
    },
    /// Replace the text of editable control number `n` of the latest controls list.
    SetText {
        n: usize,
        text: String,
    },
    /// Show the user a place on screen (a ring and an optional label) without touching it.
    /// Used by guide mode.
    Point {
        x: i32,
        y: i32,
        #[serde(default)]
        label: Option<String>,
    },
    /// Start an installed application by name (matched against desktop entries; never a shell).
    Launch {
        name: String,
    },
    /// Switch workspace (virtual desktop): `next`, `previous` (both wrap around) or a 1-based
    /// number such as `2`.
    Workspace {
        to: String,
    },
    /// Manage windows: focus one by name, or minimize / maximize / restore / fullscreen the
    /// active one, show the desktop, or close the active window (always asks first).
    Window {
        op: WindowOp,
        /// With `focus`: part of the window's title or application name.
        #[serde(default)]
        title: Option<String>,
    },
    /// Draw something on the overlay.
    Annotate {
        item: OverlayItem,
    },
    ClearOverlay,
    /// The agent declares the task complete.
    Done {
        #[serde(default)]
        summary: String,
    },
}

impl Action {
    /// Stable snake_case name (matches the serde tag and tool name).
    pub fn name(&self) -> &'static str {
        match self {
            Action::MouseMove { .. } => "mouse_move",
            Action::Click { .. } => "click",
            Action::Drag { .. } => "drag",
            Action::Scroll { .. } => "scroll",
            Action::Type { .. } => "type",
            Action::Key { .. } => "key",
            Action::Wait { .. } => "wait",
            Action::Screenshot { .. } => "screenshot",
            Action::CursorPosition => "cursor_position",
            Action::ListMonitors => "list_monitors",
            Action::FocusMonitor { .. } => "focus_monitor",
            Action::ListWindows => "list_windows",
            Action::FocusWindow { .. } => "focus_window",
            Action::ClipboardGet => "clipboard_get",
            Action::ClipboardSet { .. } => "clipboard_set",
            Action::OpenUrl { .. } => "open_url",
            Action::Launch { .. } => "launch",
            Action::Workspace { .. } => "workspace",
            Action::Window { .. } => "window",
            Action::PressControl { .. } => "press_control",
            Action::Point { .. } => "point",
            Action::SetText { .. } => "set_text",
            Action::Annotate { .. } => "annotate",
            Action::ClearOverlay => "clear_overlay",
            Action::Done { .. } => "done",
        }
    }

    /// Whether this action changes state on the machine (input, clipboard, focus).
    pub fn is_mutating(&self) -> bool {
        !matches!(
            self,
            Action::Screenshot { .. }
                | Action::CursorPosition
                | Action::ListMonitors
                | Action::FocusMonitor { .. }
                | Action::ListWindows
                | Action::ClipboardGet
                | Action::Wait { .. }
                | Action::Annotate { .. }
                | Action::Point { .. }
                | Action::ClearOverlay
                | Action::Done { .. }
        )
    }

    /// Whether this action counts as a "click" for the clicks-per-minute cap.
    pub fn is_click(&self) -> bool {
        matches!(
            self,
            Action::Click { .. } | Action::Drag { .. } | Action::PressControl { .. }
        )
    }
}

impl Action {
    /// A short plain-language description ("click at 10, 20"), used in dry runs and logs.
    /// Typed text is shortened.
    pub fn describe(&self) -> String {
        let clip = |s: &str| -> String {
            let one: String = s.chars().take(40).collect();
            if s.chars().count() > 40 {
                format!("{one}…")
            } else {
                one
            }
        };
        match self {
            Action::MouseMove { x, y } => format!("move the pointer to {x}, {y}"),
            Action::Click {
                x,
                y,
                button,
                count,
            } => format!(
                "{}{:?} click at {x}, {y}",
                if *count > 1 {
                    format!("{count}x ")
                } else {
                    String::new()
                },
                button
            )
            .to_lowercase(),
            Action::Drag {
                from_x,
                from_y,
                to_x,
                to_y,
            } => {
                format!("drag from {from_x}, {from_y} to {to_x}, {to_y}")
            }
            Action::Scroll { x, y, dx, dy } => format!("scroll by {dx}, {dy} at {x}, {y}"),
            Action::Type { text } => format!("type “{}”", clip(text)),
            Action::Key { keys } => format!("press {keys}"),
            Action::ClipboardSet { .. } => "replace the clipboard text".into(),
            Action::OpenUrl { url } => format!("open {}", clip(url)),
            Action::Launch { name } => format!("start {}", clip(name)),
            Action::Workspace { to } => format!("switch to workspace {}", clip(to)),
            Action::Window { op, title } => match (op, title.as_deref()) {
                (WindowOp::Focus, Some(t)) => {
                    format!("bring the window “{}” to the front", clip(t))
                }
                (WindowOp::Focus, None) => "bring a window to the front".into(),
                (WindowOp::Minimize, _) => "minimize the active window".into(),
                (WindowOp::Maximize, _) => "maximize the active window".into(),
                (WindowOp::Restore, _) => "restore the active window".into(),
                (WindowOp::Fullscreen, _) => "make the active window fullscreen".into(),
                (WindowOp::ExitFullscreen, _) => "leave fullscreen".into(),
                (WindowOp::ShowDesktop, _) => "show the desktop".into(),
                (WindowOp::Close, _) => "close the active window".into(),
            },
            Action::FocusWindow { id } => format!("bring window {id} to the front"),
            Action::PressControl { n } => format!("press control #{n}"),
            Action::SetText { n, .. } => format!("set the text of control #{n}"),
            other => other.name().replace('_', " "),
        }
    }
}

/// Result of executing one action.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ActionOutcome {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<EncodedImage>,
}

impl ActionOutcome {
    pub fn ok() -> Self {
        Self {
            ok: true,
            ..Default::default()
        }
    }
    pub fn msg(message: impl Into<String>) -> Self {
        Self {
            ok: true,
            message: Some(message.into()),
            ..Default::default()
        }
    }
    pub fn err(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            message: Some(message.into()),
            ..Default::default()
        }
    }
    pub fn with_data(mut self, data: serde_json::Value) -> Self {
        self.data = Some(data);
        self
    }
    pub fn with_image(mut self, image: EncodedImage) -> Self {
        self.image = Some(image);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn click_defaults() {
        let a: Action = serde_json::from_str(r#"{"type":"click","x":1,"y":2}"#).unwrap();
        assert_eq!(
            a,
            Action::Click {
                x: 1,
                y: 2,
                button: MouseButton::Left,
                count: 1
            }
        );
        assert_eq!(a.name(), "click");
    }

    #[test]
    fn workspace_and_window_actions_roundtrip_and_describe() {
        let a: Action = serde_json::from_str(r#"{"type":"workspace","to":"next"}"#).unwrap();
        assert_eq!(a, Action::Workspace { to: "next".into() });
        assert_eq!((a.name(), a.is_mutating()), ("workspace", true));
        let w: Action =
            serde_json::from_str(r#"{"type":"window","op":"focus","title":"firefox"}"#).unwrap();
        assert_eq!(
            w,
            Action::Window {
                op: WindowOp::Focus,
                title: Some("firefox".into())
            }
        );
        let m: Action = serde_json::from_str(r#"{"type":"window","op":"maximize"}"#).unwrap();
        assert_eq!(m.describe(), "maximize the active window");
        assert!(w.describe().contains("firefox"));
        assert!(serde_json::from_str::<Action>(r#"{"type":"window","op":"explode"}"#).is_err());
    }

    #[test]
    fn roundtrip_all_simple() {
        let a = Action::Key {
            keys: "ctrl+c".into(),
        };
        let s = serde_json::to_string(&a).unwrap();
        assert!(s.contains(r#""type":"key""#));
        assert_eq!(serde_json::from_str::<Action>(&s).unwrap(), a);
    }
}

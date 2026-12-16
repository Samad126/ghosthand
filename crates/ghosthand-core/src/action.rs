//! The action vocabulary: everything Ghosthand can do to a computer.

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
    /// Start an installed application by name (matched against desktop entries; never a shell).
    Launch {
        name: String,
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
            Action::PressControl { .. } => "press_control",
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
    fn roundtrip_all_simple() {
        let a = Action::Key {
            keys: "ctrl+c".into(),
        };
        let s = serde_json::to_string(&a).unwrap();
        assert!(s.contains(r#""type":"key""#));
        assert_eq!(serde_json::from_str::<Action>(&s).unwrap(), a);
    }
}

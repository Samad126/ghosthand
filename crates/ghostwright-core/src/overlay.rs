//! On-screen annotations (what Skydive draws while it works).

use crate::error::Result;
use crate::geometry::{Point, Rect};
use serde::{Deserialize, Serialize};

/// RGBA colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Color(pub u8, pub u8, pub u8, pub u8);

impl Color {
    pub const ACCENT: Color = Color(124, 92, 255, 230);
    pub const RED: Color = Color(235, 64, 52, 230);
}

fn accent() -> Color {
    Color::ACCENT
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OverlayItem {
    /// Rectangle outline.
    Box {
        rect: Rect,
        #[serde(default = "accent")]
        color: Color,
        #[serde(default)]
        label: Option<String>,
    },
    /// Pulsing ring around a point (used to show where a click will land).
    Highlight {
        at: Point,
        #[serde(default = "accent")]
        color: Color,
    },
    Arrow {
        from: Point,
        to: Point,
        #[serde(default = "accent")]
        color: Color,
    },
    /// Floating caption.
    Text {
        at: Point,
        text: String,
        #[serde(default = "accent")]
        color: Color,
    },
    /// Persistent status line ("what I'm doing"), shown in the top bar.
    Status { text: String },
    /// The AI's own pointer: glides to `at` and stays there (distinct from the user's cursor).
    Cursor { at: Point },
    /// A click ripple at `at` (the AI cursor jumps there first if it is elsewhere).
    Click { at: Point },
    /// The display area (a monitor) the agent is working on; the top bar moves there.
    Focus { rect: Rect },
    /// Text for the floating top bar: the current action, thought or live transcript.
    Bar { text: String },
    /// The AI's answer for the top bar, as light Markdown (**bold**, lists, `code`). It grows the
    /// bar and goes away by itself after a few seconds.
    Reply { text: String },
}

pub type OverlayId = u64;

/// Something that can render [`OverlayItem`]s above all windows without
/// intercepting input.
pub trait Overlay: Send + Sync {
    fn draw(&self, item: OverlayItem) -> Result<OverlayId>;
    fn remove(&self, id: OverlayId) -> Result<()>;
    fn clear(&self) -> Result<()>;
}

/// Overlay that draws nothing.
#[derive(Debug, Default, Clone, Copy)]
pub struct NullOverlay;

impl Overlay for NullOverlay {
    fn draw(&self, _item: OverlayItem) -> Result<OverlayId> {
        Ok(0)
    }
    fn remove(&self, _id: OverlayId) -> Result<()> {
        Ok(())
    }
    fn clear(&self) -> Result<()> {
        Ok(())
    }
}

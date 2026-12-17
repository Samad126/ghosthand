//! Events emitted by a running session (consumed by the CLI, SSE/WS API, overlay).

use crate::action::{Action, ActionOutcome};
use crate::frame::EncodedImage;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    Pending,
    Running,
    Paused,
    Finished,
    Stopped,
    Failed,
}

impl SessionState {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Finished | Self::Stopped | Self::Failed)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    State {
        state: SessionState,
    },
    /// The user steered the agent (text or transcribed voice).
    UserMessage {
        text: String,
    },
    /// Streaming model text.
    Thinking {
        text: String,
    },
    ActionStarted {
        index: u64,
        action: Action,
    },
    ActionFinished {
        index: u64,
        action: Action,
        outcome: ActionOutcome,
        /// What is known when the action ends (observe, transport, inference, dispatch). The
        /// batch-level clocks arrive later and live in the latency log.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timings: Option<crate::timing::Timings>,
    },
    /// A frame the agent looked at (only if the session asked for frames).
    Frame {
        image: EncodedImage,
        /// The part of the desktop this image shows (a monitor, or everything); lets a viewer
        /// map click positions onto the picture. `None` for crops.
        #[serde(default)]
        view: Option<crate::geometry::Rect>,
    },
    Finished {
        summary: String,
    },
    Stopped {
        reason: String,
    },
    Error {
        message: String,
    },
}

//! Wire types of the Veilrig HTTP/WebSocket API (shared by server, SDK and MCP).

use crate::action::{Action, ActionOutcome};
use crate::config::SpeedProfile;
use crate::event::SessionState;
use crate::overlay::OverlayItem;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CreateSessionRequest {
    pub task: String,
    #[serde(default)]
    pub speed: Option<SpeedProfile>,
    #[serde(default)]
    pub mouse_speed: Option<f32>,
    #[serde(default)]
    pub max_steps: Option<u32>,
    /// Click through the window under the target without moving the real pointer, when possible
    /// (default: `agent.background_click`).
    #[serde(default)]
    pub background_click: Option<bool>,
    /// drive | dry_run | guide | background (default: the server's configuration).
    #[serde(default)]
    pub mode: Option<crate::config::InputMode>,
    /// Stream the frames the agent looks at as `frame` events.
    #[serde(default)]
    pub emit_frames: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: Uuid,
    pub task: String,
    pub state: SessionState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Number of events emitted so far.
    pub events: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessageRequest {
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionRequest {
    pub action: Action,
    /// Pre-approve actions the safety policy would normally ask about.
    #[serde(default)]
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchActionRequest {
    pub actions: Vec<Action>,
    #[serde(default)]
    pub confirm: bool,
    /// Stop at the first failing action (default true).
    #[serde(default = "yes")]
    pub stop_on_error: bool,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionResult {
    pub outcome: ActionOutcome,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BatchActionResponse {
    pub results: Vec<BatchItem>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BatchItem {
    pub action: Action,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<ActionOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClipboardBody {
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverlayRequest {
    pub item: OverlayItem,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OverlayResponse {
    pub id: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelInfo {
    pub provider: String,
    pub model: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiErrorBody {
    pub error: ApiErrorDetail,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiErrorDetail {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioResponse {
    pub text: String,
    /// What was done with the transcript: `message`, `stop`, `pause`, `resume` or `ignored`.
    pub action: String,
}

/// Messages a WebSocket client can send to a session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    Message {
        text: String,
    },
    Pause,
    Resume,
    Stop {
        #[serde(default)]
        reason: Option<String>,
    },
}

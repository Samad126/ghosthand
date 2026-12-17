//! Provider-neutral model interface (vision + tool use + streaming).

use crate::error::{Error, Result};
use crate::frame::EncodedImage;
use async_trait::async_trait;
use futures::StreamExt;
use futures::stream::BoxStream;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Assistant,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    Text {
        text: String,
    },
    Image {
        image: EncodedImage,
    },
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        tool_use_id: String,
        content: Vec<ContentBlock>,
        is_error: bool,
    },
}

impl ContentBlock {
    pub fn text(t: impl Into<String>) -> Self {
        ContentBlock::Text { text: t.into() }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub content: Vec<ContentBlock>,
}

impl Message {
    pub fn user_text(t: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: vec![ContentBlock::text(t)],
        }
    }
    pub fn assistant(content: Vec<ContentBlock>) -> Self {
        Self {
            role: Role::Assistant,
            content,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    /// JSON Schema (object) for the tool input.
    pub input_schema: Value,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModelRequest {
    pub system: Option<String>,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolSpec>,
    pub max_tokens: u32,
    pub temperature: Option<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u32,
    pub output_tokens: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    EndTurn,
    ToolUse,
    MaxTokens,
    Other,
}

/// One incremental piece of a streamed response. Tool calls are emitted only once
/// complete, so the agent can execute them while the rest of the response streams.
#[derive(Debug, Clone, PartialEq)]
pub enum ModelChunk {
    TextDelta(String),
    ToolCall {
        id: String,
        name: String,
        input: Value,
    },
    Done {
        stop_reason: StopReason,
        usage: Usage,
    },
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ModelResponse {
    pub content: Vec<ContentBlock>,
    pub stop_reason: Option<StopReason>,
    pub usage: Usage,
}

impl ModelResponse {
    pub fn tool_calls(&self) -> impl Iterator<Item = (&str, &str, &Value)> {
        self.content.iter().filter_map(|b| match b {
            ContentBlock::ToolUse { id, name, input } => Some((id.as_str(), name.as_str(), input)),
            _ => None,
        })
    }
    pub fn text(&self) -> String {
        self.content
            .iter()
            .filter_map(|b| {
                if let ContentBlock::Text { text } = b {
                    Some(text.as_str())
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join("")
    }
}

pub type ChunkStream = BoxStream<'static, Result<ModelChunk>>;

#[async_trait]
pub trait ModelProvider: Send + Sync {
    fn name(&self) -> &str;
    fn model(&self) -> &str;

    async fn stream(&self, req: ModelRequest) -> Result<ChunkStream>;

    /// Non-streaming convenience: drains [`ModelProvider::stream`].
    async fn complete(&self, req: ModelRequest) -> Result<ModelResponse> {
        let mut s = self.stream(req).await?;
        collect(&mut s).await
    }
}

/// Collect a chunk stream into a full response.
pub async fn collect(s: &mut ChunkStream) -> Result<ModelResponse> {
    let mut out = ModelResponse::default();
    let mut text = String::new();
    while let Some(chunk) = s.next().await {
        match chunk? {
            ModelChunk::TextDelta(t) => text.push_str(&t),
            ModelChunk::ToolCall { id, name, input } => {
                if !text.is_empty() {
                    out.content.push(ContentBlock::Text {
                        text: std::mem::take(&mut text),
                    });
                }
                out.content.push(ContentBlock::ToolUse { id, name, input });
            }
            ModelChunk::Done { stop_reason, usage } => {
                out.stop_reason = Some(stop_reason);
                out.usage = usage;
            }
        }
    }
    if !text.is_empty() {
        out.content.push(ContentBlock::Text { text });
    }
    if out.stop_reason.is_none() && out.content.is_empty() {
        return Err(Error::model("empty response"));
    }
    Ok(out)
}

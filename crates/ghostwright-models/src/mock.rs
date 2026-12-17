//! Scripted provider for tests, demos and offline use. Each call to `stream`
//! consumes the next scripted turn.

use async_trait::async_trait;
use futures::StreamExt;
use ghostwright_core::model::*;
use ghostwright_core::{Error, Result};
use serde::Deserialize;
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::Mutex;

/// One scripted assistant turn.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Turn {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub tool_calls: Vec<ScriptedCall>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ScriptedCall {
    pub name: String,
    #[serde(default)]
    pub input: Value,
}

pub struct MockProvider {
    turns: Mutex<VecDeque<Turn>>,
    requests: Mutex<Vec<ModelRequest>>,
}

impl MockProvider {
    pub fn new(turns: Vec<Turn>) -> Self {
        Self {
            turns: Mutex::new(turns.into()),
            requests: Mutex::new(vec![]),
        }
    }

    /// Parse a JSON script: `[{"text": "...", "tool_calls": [{"name": "click", "input": {...}}]}, ...]`.
    pub fn from_json(s: &str) -> Result<Self> {
        Ok(Self::new(serde_json::from_str(s)?))
    }

    /// Requests received so far (for assertions).
    pub fn requests(&self) -> Vec<ModelRequest> {
        self.requests.lock().unwrap().clone()
    }
}

#[async_trait]
impl ModelProvider for MockProvider {
    fn name(&self) -> &str {
        "mock"
    }
    fn model(&self) -> &str {
        "mock"
    }

    async fn stream(&self, req: ModelRequest) -> Result<ChunkStream> {
        self.requests.lock().unwrap().push(req);
        let turn = self
            .turns
            .lock()
            .unwrap()
            .pop_front()
            .ok_or_else(|| Error::model("mock script exhausted"))?;
        let mut chunks = vec![];
        if !turn.text.is_empty() {
            chunks.push(Ok(ModelChunk::TextDelta(turn.text.clone())));
        }
        let has_calls = !turn.tool_calls.is_empty();
        for (i, c) in turn.tool_calls.into_iter().enumerate() {
            chunks.push(Ok(ModelChunk::ToolCall {
                id: format!("mock_{i}_{}", self.requests.lock().unwrap().len()),
                name: c.name,
                input: if c.input.is_null() {
                    Value::Object(Default::default())
                } else {
                    c.input
                },
            }));
        }
        chunks.push(Ok(ModelChunk::Done {
            stop_reason: if has_calls {
                StopReason::ToolUse
            } else {
                StopReason::EndTurn
            },
            usage: Usage::default(),
        }));
        Ok(futures::stream::iter(chunks).boxed())
    }
}

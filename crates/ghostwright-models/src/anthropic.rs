//! Anthropic Messages API (vision + tool use + SSE streaming).

use crate::http;
use crate::sse::{self, Processor, SseEvent};
use async_trait::async_trait;
use ghostwright_core::model::*;
use ghostwright_core::{Error, Result};
use serde_json::{json, Value};
use std::collections::HashMap;

pub struct Anthropic {
    client: reqwest::Client,
    base_url: String,
    api_key: String,
    model: String,
}

impl Anthropic {
    pub fn new(
        base_url: impl Into<String>,
        api_key: impl Into<String>,
        model: impl Into<String>,
    ) -> Self {
        Self {
            client: http::client(),
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key: api_key.into(),
            model: model.into(),
        }
    }
}

fn block_to_json(b: &ContentBlock) -> Value {
    match b {
        ContentBlock::Text { text } => json!({"type": "text", "text": text}),
        ContentBlock::Image { image } => json!({
            "type": "image",
            "source": {"type": "base64", "media_type": image.mime, "data": image.data},
        }),
        ContentBlock::ToolUse { id, name, input } => {
            json!({"type": "tool_use", "id": id, "name": name, "input": input})
        }
        ContentBlock::ToolResult {
            tool_use_id,
            content,
            is_error,
        } => json!({
            "type": "tool_result",
            "tool_use_id": tool_use_id,
            "content": content.iter().map(block_to_json).collect::<Vec<_>>(),
            "is_error": is_error,
        }),
    }
}

pub fn build_body(model: &str, req: &ModelRequest) -> Value {
    let mut body = json!({
        "model": model,
        "max_tokens": if req.max_tokens == 0 { 4096 } else { req.max_tokens },
        "stream": true,
        "messages": req.messages.iter().map(|m| json!({
            "role": match m.role { Role::User => "user", Role::Assistant => "assistant" },
            "content": m.content.iter().map(block_to_json).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    });
    if let Some(s) = &req.system {
        body["system"] = json!(s);
    }
    if let Some(t) = req.temperature {
        body["temperature"] = json!(t);
    }
    if !req.tools.is_empty() {
        body["tools"] = json!(req
            .tools
            .iter()
            .map(|t| json!({"name": t.name, "description": t.description, "input_schema": t.input_schema}))
            .collect::<Vec<_>>());
    }
    body
}

#[derive(Default)]
struct State {
    tools: HashMap<u64, (String, String, String)>,
    usage: Usage,
    stop: Option<StopReason>,
    done: bool,
}

impl Processor for State {
    fn event(&mut self, ev: SseEvent) -> Result<Vec<ModelChunk>> {
        if ev.data.is_empty() {
            return Ok(vec![]);
        }
        let v: Value = serde_json::from_str(&ev.data)?;
        let ty = v["type"].as_str().or(ev.event.as_deref()).unwrap_or("");
        let idx = v["index"].as_u64().unwrap_or(0);
        let mut out = vec![];
        match ty {
            "message_start" => {
                self.usage.input_tokens =
                    v["message"]["usage"]["input_tokens"].as_u64().unwrap_or(0) as u32;
            }
            "content_block_start" => {
                let b = &v["content_block"];
                if b["type"] == "tool_use" {
                    self.tools.insert(
                        idx,
                        (
                            b["id"].as_str().unwrap_or("").to_string(),
                            b["name"].as_str().unwrap_or("").to_string(),
                            String::new(),
                        ),
                    );
                }
            }
            "content_block_delta" => {
                let d = &v["delta"];
                match d["type"].as_str() {
                    Some("text_delta") => {
                        if let Some(t) = d["text"].as_str() {
                            out.push(ModelChunk::TextDelta(t.to_string()));
                        }
                    }
                    Some("input_json_delta") => {
                        if let (Some(t), Some(entry)) =
                            (d["partial_json"].as_str(), self.tools.get_mut(&idx))
                        {
                            entry.2.push_str(t);
                        }
                    }
                    _ => {}
                }
            }
            "content_block_stop" => {
                if let Some((id, name, json)) = self.tools.remove(&idx) {
                    let input = if json.trim().is_empty() {
                        json!({})
                    } else {
                        serde_json::from_str(&json).map_err(|e| {
                            Error::model(format!("bad tool arguments from model: {e}"))
                        })?
                    };
                    out.push(ModelChunk::ToolCall { id, name, input });
                }
            }
            "message_delta" => {
                if let Some(r) = v["delta"]["stop_reason"].as_str() {
                    self.stop = Some(match r {
                        "end_turn" | "stop_sequence" => StopReason::EndTurn,
                        "tool_use" => StopReason::ToolUse,
                        "max_tokens" => StopReason::MaxTokens,
                        _ => StopReason::Other,
                    });
                }
                if let Some(n) = v["usage"]["output_tokens"].as_u64() {
                    self.usage.output_tokens = n as u32;
                }
            }
            "message_stop" => {
                self.done = true;
                out.push(ModelChunk::Done {
                    stop_reason: self.stop.unwrap_or(StopReason::EndTurn),
                    usage: self.usage,
                });
            }
            "error" => {
                return Err(Error::model(format!(
                    "anthropic stream error: {}",
                    v["error"]["message"].as_str().unwrap_or("unknown")
                )))
            }
            _ => {}
        }
        Ok(out)
    }

    fn finish(&mut self) -> Vec<ModelChunk> {
        if self.done {
            vec![]
        } else {
            vec![ModelChunk::Done {
                stop_reason: self.stop.unwrap_or(StopReason::Other),
                usage: self.usage,
            }]
        }
    }
}

#[async_trait]
impl ModelProvider for Anthropic {
    fn name(&self) -> &str {
        "anthropic"
    }
    fn model(&self) -> &str {
        &self.model
    }

    async fn stream(&self, req: ModelRequest) -> Result<ChunkStream> {
        let resp = http::send(
            self.client
                .post(format!("{}/v1/messages", self.base_url))
                .header("x-api-key", &self.api_key)
                .header("anthropic-version", "2023-06-01")
                .json(&build_body(&self.model, &req)),
            "anthropic",
        )
        .await?;
        Ok(sse::process(
            sse::events(resp.bytes_stream()),
            State::default(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ghostwright_core::frame::EncodedImage;

    #[test]
    fn body_shape() {
        let req = ModelRequest {
            system: Some("sys".into()),
            messages: vec![
                Message::user_text("hi"),
                Message::assistant(vec![ContentBlock::ToolUse {
                    id: "t1".into(),
                    name: "click".into(),
                    input: json!({"x":1,"y":2}),
                }]),
                Message {
                    role: Role::User,
                    content: vec![ContentBlock::ToolResult {
                        tool_use_id: "t1".into(),
                        content: vec![ContentBlock::Image {
                            image: EncodedImage {
                                mime: "image/jpeg".into(),
                                data: "AAAA".into(),
                                width: 1,
                                height: 1,
                            },
                        }],
                        is_error: false,
                    }],
                },
            ],
            tools: ghostwright_core::tools::action_tools(),
            max_tokens: 0,
            temperature: None,
        };
        let b = build_body("m", &req);
        assert_eq!(b["max_tokens"], 4096);
        assert_eq!(b["system"], "sys");
        assert_eq!(b["messages"][1]["content"][0]["type"], "tool_use");
        assert_eq!(
            b["messages"][2]["content"][0]["content"][0]["source"]["media_type"],
            "image/jpeg"
        );
        assert_eq!(
            b["tools"].as_array().unwrap().len(),
            ghostwright_core::tools::action_tools().len()
        );
        assert!(b["tools"][0]["input_schema"]["type"] == "object");
    }

    fn ev(data: Value) -> SseEvent {
        SseEvent {
            event: None,
            data: data.to_string(),
        }
    }

    #[test]
    fn streams_text_and_tool() {
        let mut s = State::default();
        let mut all = vec![];
        for e in [
            json!({"type":"message_start","message":{"usage":{"input_tokens":11}}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Cli"}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"cking"}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"tu_1","name":"click","input":{}}}),
            json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"x\": 10,"}}),
            json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":" \"y\": 20}"}}),
            json!({"type":"content_block_stop","index":1}),
            json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":7}}),
            json!({"type":"message_stop"}),
        ] {
            all.extend(s.event(ev(e)).unwrap());
        }
        assert_eq!(all[0], ModelChunk::TextDelta("Cli".into()));
        assert_eq!(
            all[2],
            ModelChunk::ToolCall {
                id: "tu_1".into(),
                name: "click".into(),
                input: json!({"x":10,"y":20})
            }
        );
        assert_eq!(
            all[3],
            ModelChunk::Done {
                stop_reason: StopReason::ToolUse,
                usage: Usage {
                    input_tokens: 11,
                    output_tokens: 7
                }
            }
        );
        assert!(s.finish().is_empty());
    }

    #[test]
    fn error_event_is_error() {
        let mut s = State::default();
        assert!(s
            .event(ev(json!({"type":"error","error":{"message":"overloaded"}})))
            .is_err());
    }
}

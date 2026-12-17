//! Google Gemini `generateContent` API (vision + function calling + SSE streaming).

use crate::http;
use crate::sse::{self, Processor, SseEvent};
use async_trait::async_trait;
use ghostwright_core::model::*;
use ghostwright_core::{Error, Result};
use serde_json::{json, Value};
use std::collections::HashMap;

pub struct Gemini {
    client: reqwest::Client,
    base_url: String,
    api_key: String,
    model: String,
}

impl Gemini {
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

fn inline(img: &ghostwright_core::EncodedImage) -> Value {
    json!({"inlineData": {"mimeType": img.mime, "data": img.data}})
}

pub fn convert_contents(messages: &[Message]) -> Vec<Value> {
    // Gemini identifies function responses by function name, not call id.
    let mut names: HashMap<&str, &str> = HashMap::new();
    for m in messages {
        for b in &m.content {
            if let ContentBlock::ToolUse { id, name, .. } = b {
                names.insert(id.as_str(), name.as_str());
            }
        }
    }
    messages
        .iter()
        .map(|m| {
            let mut parts: Vec<Value> = vec![];
            let mut trailing: Vec<Value> = vec![];
            for b in &m.content {
                match b {
                    ContentBlock::Text { text } => parts.push(json!({"text": text})),
                    ContentBlock::Image { image } => parts.push(inline(image)),
                    ContentBlock::ToolUse { name, input, .. } => {
                        parts.push(json!({"functionCall": {"name": name, "args": input}}))
                    }
                    ContentBlock::ToolResult { tool_use_id, content, is_error } => {
                        let text: String = content
                            .iter()
                            .filter_map(|b| if let ContentBlock::Text { text } = b { Some(text.as_str()) } else { None })
                            .collect::<Vec<_>>()
                            .join("\n");
                        let key = if *is_error { "error" } else { "output" };
                        parts.push(json!({"functionResponse": {
                            "name": names.get(tool_use_id.as_str()).copied().unwrap_or("tool"),
                            "response": {key: if text.is_empty() { "ok".to_string() } else { text }},
                        }}));
                        for c in content {
                            if let ContentBlock::Image { image } = c {
                                trailing.push(inline(image));
                            }
                        }
                    }
                }
            }
            parts.extend(trailing);
            json!({"role": match m.role { Role::User => "user", Role::Assistant => "model" }, "parts": parts})
        })
        .collect()
}

pub fn build_body(req: &ModelRequest) -> Value {
    let mut body = json!({"contents": convert_contents(&req.messages)});
    if let Some(s) = &req.system {
        body["systemInstruction"] = json!({"parts": [{"text": s}]});
    }
    let mut gen = json!({});
    if req.max_tokens > 0 {
        gen["maxOutputTokens"] = json!(req.max_tokens);
    }
    if let Some(t) = req.temperature {
        gen["temperature"] = json!(t);
    }
    body["generationConfig"] = gen;
    if !req.tools.is_empty() {
        let decls: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                let mut d = json!({"name": t.name, "description": t.description});
                // Gemini rejects OBJECT schemas with empty `properties`.
                let empty = t.input_schema["properties"]
                    .as_object()
                    .is_none_or(|p| p.is_empty());
                if !empty {
                    d["parameters"] = t.input_schema.clone();
                }
                d
            })
            .collect();
        body["tools"] = json!([{"functionDeclarations": decls}]);
    }
    body
}

#[derive(Default)]
struct State {
    n: u64,
    saw_call: bool,
    finish: Option<StopReason>,
    usage: Usage,
}

impl Processor for State {
    fn event(&mut self, ev: SseEvent) -> Result<Vec<ModelChunk>> {
        let data = ev.data.trim();
        if data.is_empty() {
            return Ok(vec![]);
        }
        let v: Value = serde_json::from_str(data)?;
        if let Some(msg) = v["error"]["message"].as_str() {
            return Err(Error::model(format!("gemini error: {msg}")));
        }
        if let Some(u) = v.get("usageMetadata") {
            self.usage = Usage {
                input_tokens: u["promptTokenCount"].as_u64().unwrap_or(0) as u32,
                output_tokens: u["candidatesTokenCount"].as_u64().unwrap_or(0) as u32,
            };
        }
        let mut out = vec![];
        if let Some(c) = v["candidates"].get(0) {
            if let Some(parts) = c["content"]["parts"].as_array() {
                for p in parts {
                    if let Some(t) = p["text"].as_str().filter(|t| !t.is_empty()) {
                        out.push(ModelChunk::TextDelta(t.to_string()));
                    }
                    if let Some(fc) = p.get("functionCall") {
                        self.n += 1;
                        self.saw_call = true;
                        out.push(ModelChunk::ToolCall {
                            id: format!("call_{}", self.n),
                            name: fc["name"].as_str().unwrap_or("").to_string(),
                            input: fc.get("args").cloned().unwrap_or_else(|| json!({})),
                        });
                    }
                }
            }
            if let Some(r) = c["finishReason"].as_str() {
                self.finish = Some(match r {
                    "STOP" => StopReason::EndTurn,
                    "MAX_TOKENS" => StopReason::MaxTokens,
                    _ => StopReason::Other,
                });
            }
        } else if let Some(r) = v["promptFeedback"]["blockReason"].as_str() {
            return Err(Error::model(format!("gemini blocked the prompt: {r}")));
        }
        Ok(out)
    }

    fn finish(&mut self) -> Vec<ModelChunk> {
        let stop = if self.saw_call {
            StopReason::ToolUse
        } else {
            self.finish.unwrap_or(StopReason::EndTurn)
        };
        vec![ModelChunk::Done {
            stop_reason: stop,
            usage: self.usage,
        }]
    }
}

#[async_trait]
impl ModelProvider for Gemini {
    fn name(&self) -> &str {
        "gemini"
    }
    fn model(&self) -> &str {
        &self.model
    }

    async fn stream(&self, req: ModelRequest) -> Result<ChunkStream> {
        let url = format!(
            "{}/v1beta/models/{}:streamGenerateContent?alt=sse",
            self.base_url, self.model
        );
        let resp = http::send(
            self.client
                .post(url)
                .header("x-goog-api-key", &self.api_key)
                .json(&build_body(&req)),
            "gemini",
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
    use ghostwright_core::EncodedImage;

    #[test]
    fn maps_function_response_names_and_images() {
        let msgs = vec![
            Message::assistant(vec![ContentBlock::ToolUse {
                id: "call_1".into(),
                name: "screenshot".into(),
                input: json!({}),
            }]),
            Message {
                role: Role::User,
                content: vec![ContentBlock::ToolResult {
                    tool_use_id: "call_1".into(),
                    content: vec![ContentBlock::Image {
                        image: EncodedImage {
                            mime: "image/png".into(),
                            data: "QQ==".into(),
                            width: 1,
                            height: 1,
                        },
                    }],
                    is_error: false,
                }],
            },
        ];
        let c = convert_contents(&msgs);
        assert_eq!(c[0]["role"], "model");
        assert_eq!(c[0]["parts"][0]["functionCall"]["name"], "screenshot");
        assert_eq!(c[1]["parts"][0]["functionResponse"]["name"], "screenshot");
        assert_eq!(c[1]["parts"][1]["inlineData"]["mimeType"], "image/png");
    }

    #[test]
    fn empty_property_tools_omit_parameters() {
        let req = ModelRequest {
            tools: ghostwright_core::tools::action_tools(),
            ..Default::default()
        };
        let b = build_body(&req);
        let decls = b["tools"][0]["functionDeclarations"].as_array().unwrap();
        let cp = decls
            .iter()
            .find(|d| d["name"] == "cursor_position")
            .unwrap();
        assert!(cp.get("parameters").is_none());
        let click = decls.iter().find(|d| d["name"] == "click").unwrap();
        assert!(click["parameters"]["properties"]["x"].is_object());
    }

    #[test]
    fn streams_calls_and_marks_tool_use() {
        let mut s = State::default();
        let e = |v: Value| SseEvent {
            event: None,
            data: v.to_string(),
        };
        let mut all = s
            .event(e(json!({"candidates":[{"content":{"parts":[{"text":"on it"},{"functionCall":{"name":"click","args":{"x":1,"y":2}}}]}}]})))
            .unwrap();
        all.extend(
            s.event(e(json!({"candidates":[{"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":5,"candidatesTokenCount":2}})))
                .unwrap(),
        );
        all.extend(s.finish());
        assert_eq!(all[0], ModelChunk::TextDelta("on it".into()));
        assert_eq!(
            all[1],
            ModelChunk::ToolCall {
                id: "call_1".into(),
                name: "click".into(),
                input: json!({"x":1,"y":2})
            }
        );
        assert_eq!(
            all[2],
            ModelChunk::Done {
                stop_reason: StopReason::ToolUse,
                usage: Usage {
                    input_tokens: 5,
                    output_tokens: 2
                }
            }
        );
    }

    #[test]
    fn blocked_prompt_errors() {
        let mut s = State::default();
        let r = s.event(SseEvent {
            event: None,
            data: json!({"promptFeedback":{"blockReason":"SAFETY"}}).to_string(),
        });
        assert!(r.is_err());
    }
}

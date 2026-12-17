//! OpenAI chat-completions API and every compatible server
//! (OpenRouter, vLLM, llama.cpp `llama-server`, Ollama, LM Studio, ...).

use crate::http;
use crate::sse::{self, Processor, SseEvent};
use async_trait::async_trait;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use veilrig_core::model::*;
use veilrig_core::{Error, Result};

pub struct OpenAi {
    client: reqwest::Client,
    base_url: String,
    api_key: Option<String>,
    model: String,
}

impl OpenAi {
    pub fn new(
        base_url: impl Into<String>,
        api_key: Option<String>,
        model: impl Into<String>,
    ) -> Self {
        Self {
            client: http::client(),
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key,
            model: model.into(),
        }
    }
}

fn image_part(img: &veilrig_core::EncodedImage) -> Value {
    json!({"type": "image_url", "image_url": {"url": format!("data:{};base64,{}", img.mime, img.data)}})
}

fn flatten_text(blocks: &[ContentBlock]) -> String {
    blocks
        .iter()
        .filter_map(|b| {
            if let ContentBlock::Text { text } = b {
                Some(text.as_str())
            } else {
                None
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn collect_images(blocks: &[ContentBlock], out: &mut Vec<Value>) {
    for b in blocks {
        if let ContentBlock::Image { image } = b {
            out.push(image_part(image));
        }
    }
}

/// Chat-completions `tool` messages are text-only, so images produced by a tool are
/// delivered in a follow-up user message right after the tool messages.
pub fn convert_messages(system: &Option<String>, messages: &[Message]) -> Vec<Value> {
    let mut out = vec![];
    if let Some(s) = system {
        out.push(json!({"role": "system", "content": s}));
    }
    for m in messages {
        match m.role {
            Role::Assistant => {
                let text = flatten_text(&m.content);
                let calls: Vec<Value> = m
                    .content
                    .iter()
                    .filter_map(|b| match b {
                        ContentBlock::ToolUse { id, name, input } => Some(json!({
                            "id": id, "type": "function",
                            "function": {"name": name, "arguments": input.to_string()},
                        })),
                        _ => None,
                    })
                    .collect();
                let mut msg = json!({"role": "assistant", "content": if text.is_empty() { Value::Null } else { json!(text) }});
                if !calls.is_empty() {
                    msg["tool_calls"] = json!(calls);
                }
                out.push(msg);
            }
            Role::User => {
                let mut parts: Vec<Value> = vec![];
                let mut image_parts: Vec<Value> = vec![];
                for b in &m.content {
                    match b {
                        ContentBlock::ToolResult {
                            tool_use_id,
                            content,
                            is_error,
                        } => {
                            let mut text = flatten_text(content);
                            if text.is_empty() {
                                text = if *is_error {
                                    "error".into()
                                } else {
                                    "ok".into()
                                };
                            } else if *is_error {
                                text = format!("error: {text}");
                            }
                            out.push(json!({"role": "tool", "tool_call_id": tool_use_id, "content": text}));
                            collect_images(content, &mut image_parts);
                        }
                        ContentBlock::Text { text } => {
                            parts.push(json!({"type": "text", "text": text}))
                        }
                        ContentBlock::Image { image } => parts.push(image_part(image)),
                        ContentBlock::ToolUse { .. } => {}
                    }
                }
                parts.extend(image_parts);
                if !parts.is_empty() {
                    out.push(json!({"role": "user", "content": parts}));
                }
            }
        }
    }
    out
}

pub fn build_body(model: &str, req: &ModelRequest) -> Value {
    let mut body = json!({
        "model": model,
        "messages": convert_messages(&req.system, &req.messages),
        "stream": true,
        "stream_options": {"include_usage": true},
    });
    if req.max_tokens > 0 {
        body["max_tokens"] = json!(req.max_tokens);
    }
    if let Some(t) = req.temperature {
        body["temperature"] = json!(t);
    }
    if !req.tools.is_empty() {
        body["tools"] = json!(
            req.tools
                .iter()
                .map(|t| json!({"type": "function", "function": {
                "name": t.name, "description": t.description, "parameters": t.input_schema}}))
                .collect::<Vec<_>>()
        );
    }
    body
}

#[derive(Default)]
struct State {
    calls: BTreeMap<u64, (String, String, String)>,
    finish: Option<StopReason>,
    usage: Usage,
    flushed: bool,
    done: bool,
}

impl State {
    fn flush_calls(&mut self) -> Result<Vec<ModelChunk>> {
        let mut out = vec![];
        for (_, (id, name, args)) in std::mem::take(&mut self.calls) {
            let input = if args.trim().is_empty() {
                json!({})
            } else {
                serde_json::from_str(&args)
                    .map_err(|e| Error::model(format!("bad tool arguments from model: {e}")))?
            };
            out.push(ModelChunk::ToolCall { id, name, input });
        }
        self.flushed = true;
        Ok(out)
    }
}

impl Processor for State {
    fn event(&mut self, ev: SseEvent) -> Result<Vec<ModelChunk>> {
        let data = ev.data.trim();
        if data.is_empty() {
            return Ok(vec![]);
        }
        if data == "[DONE]" {
            let mut out = self.flush_calls()?;
            self.done = true;
            out.push(self.done_chunk());
            return Ok(out);
        }
        let v: Value = serde_json::from_str(data)?;
        if let Some(msg) = v["error"]["message"].as_str() {
            return Err(Error::model(format!("openai stream error: {msg}")));
        }
        let mut out = vec![];
        if let Some(u) = v.get("usage").filter(|u| u.is_object()) {
            self.usage = Usage {
                input_tokens: u["prompt_tokens"].as_u64().unwrap_or(0) as u32,
                output_tokens: u["completion_tokens"].as_u64().unwrap_or(0) as u32,
            };
        }
        if let Some(choice) = v["choices"].get(0) {
            let d = &choice["delta"];
            if let Some(t) = d["content"].as_str().filter(|t| !t.is_empty()) {
                out.push(ModelChunk::TextDelta(t.to_string()));
            }
            if let Some(calls) = d["tool_calls"].as_array() {
                for c in calls {
                    let idx = c["index"].as_u64().unwrap_or(0);
                    let e = self.calls.entry(idx).or_default();
                    if let Some(id) = c["id"].as_str() {
                        e.0 = id.to_string();
                    }
                    if let Some(n) = c["function"]["name"].as_str() {
                        e.1.push_str(n);
                    }
                    if let Some(a) = c["function"]["arguments"].as_str() {
                        e.2.push_str(a);
                    }
                }
            }
            if let Some(r) = choice["finish_reason"].as_str() {
                self.finish = Some(match r {
                    "stop" => StopReason::EndTurn,
                    "tool_calls" | "function_call" => StopReason::ToolUse,
                    "length" => StopReason::MaxTokens,
                    _ => StopReason::Other,
                });
                out.extend(self.flush_calls()?);
            }
        }
        Ok(out)
    }

    fn finish(&mut self) -> Vec<ModelChunk> {
        let mut out = self.flush_calls().unwrap_or_default();
        if !self.done {
            out.push(self.done_chunk());
        }
        out
    }
}

impl State {
    fn done_chunk(&self) -> ModelChunk {
        ModelChunk::Done {
            stop_reason: self.finish.unwrap_or(StopReason::EndTurn),
            usage: self.usage,
        }
    }
}

#[async_trait]
impl ModelProvider for OpenAi {
    fn name(&self) -> &str {
        "openai"
    }
    fn model(&self) -> &str {
        &self.model
    }

    async fn stream(&self, req: ModelRequest) -> Result<ChunkStream> {
        let mut rb = self
            .client
            .post(format!("{}/chat/completions", self.base_url))
            .json(&build_body(&self.model, &req));
        if let Some(k) = &self.api_key {
            rb = rb.bearer_auth(k);
        }
        let resp = http::send(rb, "openai").await?;
        Ok(sse::process(
            sse::events(resp.bytes_stream()),
            State::default(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use veilrig_core::EncodedImage;

    fn img() -> EncodedImage {
        EncodedImage {
            mime: "image/jpeg".into(),
            data: "AAAA".into(),
            width: 1,
            height: 1,
        }
    }

    #[test]
    fn tool_result_images_follow_tool_messages() {
        let msgs = vec![
            Message::user_text("go"),
            Message::assistant(vec![
                ContentBlock::text("ok"),
                ContentBlock::ToolUse {
                    id: "a".into(),
                    name: "click".into(),
                    input: json!({"x":1}),
                },
                ContentBlock::ToolUse {
                    id: "b".into(),
                    name: "screenshot".into(),
                    input: json!({}),
                },
            ]),
            Message {
                role: Role::User,
                content: vec![
                    ContentBlock::ToolResult {
                        tool_use_id: "a".into(),
                        content: vec![],
                        is_error: false,
                    },
                    ContentBlock::ToolResult {
                        tool_use_id: "b".into(),
                        content: vec![ContentBlock::Image { image: img() }],
                        is_error: false,
                    },
                ],
            },
        ];
        let out = convert_messages(&Some("sys".into()), &msgs);
        let roles: Vec<_> = out.iter().map(|m| m["role"].as_str().unwrap()).collect();
        assert_eq!(
            roles,
            ["system", "user", "assistant", "tool", "tool", "user"]
        );
        assert_eq!(
            out[2]["tool_calls"][0]["function"]["arguments"],
            "{\"x\":1}"
        );
        assert_eq!(out[3]["content"], "ok");
        assert!(
            out[5]["content"][0]["image_url"]["url"]
                .as_str()
                .unwrap()
                .starts_with("data:image/jpeg;base64,")
        );
    }

    fn ev(v: Value) -> SseEvent {
        SseEvent {
            event: None,
            data: v.to_string(),
        }
    }

    #[test]
    fn streams_text_and_fragmented_tool_args() {
        let mut s = State::default();
        let mut all = vec![];
        for e in [
            json!({"choices":[{"delta":{"role":"assistant","content":"Hel"}}]}),
            json!({"choices":[{"delta":{"content":"lo"}}]}),
            json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"click","arguments":"{\"x\":"}}]}}]}),
            json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"4,\"y\":5}"}}]}}]}),
            json!({"choices":[{"delta":{"tool_calls":[{"index":1,"id":"c2","function":{"name":"screenshot","arguments":""}}]}}]}),
            json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]}),
            json!({"choices":[],"usage":{"prompt_tokens":9,"completion_tokens":3}}),
        ] {
            all.extend(s.event(ev(e)).unwrap());
        }
        all.extend(
            s.event(SseEvent {
                event: None,
                data: "[DONE]".into(),
            })
            .unwrap(),
        );
        assert_eq!(all[0], ModelChunk::TextDelta("Hel".into()));
        assert_eq!(
            all[2],
            ModelChunk::ToolCall {
                id: "c1".into(),
                name: "click".into(),
                input: json!({"x":4,"y":5})
            }
        );
        assert_eq!(
            all[3],
            ModelChunk::ToolCall {
                id: "c2".into(),
                name: "screenshot".into(),
                input: json!({})
            }
        );
        assert_eq!(
            all.last().unwrap(),
            &ModelChunk::Done {
                stop_reason: StopReason::ToolUse,
                usage: Usage {
                    input_tokens: 9,
                    output_tokens: 3
                }
            }
        );
        assert_eq!(
            all.iter()
                .filter(|c| matches!(c, ModelChunk::Done { .. }))
                .count(),
            1
        );
    }

    #[test]
    fn done_without_done_marker() {
        let mut s = State::default();
        s.event(ev(
            json!({"choices":[{"delta":{"content":"x"},"finish_reason":"stop"}]}),
        ))
        .unwrap();
        let tail = s.finish();
        assert_eq!(tail.len(), 1);
    }
}

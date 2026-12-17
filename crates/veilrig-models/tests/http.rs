//! End-to-end provider tests against a local fake server (wiremock).

use serde_json::json;
use veilrig_core::model::*;
use veilrig_core::tools::action_tools;
use veilrig_models::{Anthropic, Gemini, OpenAi};
use wiremock::matchers::{header, method, path, path_regex};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

fn req() -> ModelRequest {
    ModelRequest {
        system: Some("be quick".into()),
        messages: vec![Message::user_text("click the button")],
        tools: action_tools(),
        max_tokens: 256,
        temperature: None,
    }
}

fn sse(body: &str) -> ResponseTemplate {
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(body.to_string())
}

#[tokio::test]
async fn anthropic_streams_tool_call() {
    let server = MockServer::start().await;
    let body = "\
event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":3}}}\n\n\
event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tu\",\"name\":\"click\",\"input\":{}}}\n\n\
event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"x\\\":5,\\\"y\\\":6}\"}}\n\n\
event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n\
event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":4}}\n\n\
event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(header("x-api-key", "k"))
        .and(header("anthropic-version", "2023-06-01"))
        .respond_with(sse(body))
        .expect(1)
        .mount(&server)
        .await;
    let p = Anthropic::new(server.uri(), "k", "claude-test");
    let r = p.complete(req()).await.unwrap();
    let calls: Vec<_> = r.tool_calls().collect();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].1, "click");
    assert_eq!(calls[0].2, &json!({"x":5,"y":6}));
    assert_eq!(r.stop_reason, Some(StopReason::ToolUse));
    assert_eq!(
        r.usage,
        Usage {
            input_tokens: 3,
            output_tokens: 4
        }
    );
}

#[tokio::test]
async fn openai_compatible_with_and_without_key() {
    let server = MockServer::start().await;
    let body = "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n\
data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c\",\"function\":{\"name\":\"key\",\"arguments\":\"{\\\"keys\\\":\\\"Return\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n\
data: [DONE]\n\n";
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse(body))
        .mount(&server)
        .await;
    for key in [Some("sk-x".to_string()), None] {
        let p = OpenAi::new(format!("{}/v1", server.uri()), key.clone(), "local");
        let r = p.complete(req()).await.unwrap();
        assert_eq!(r.text(), "hi");
        assert_eq!(r.tool_calls().next().unwrap().2, &json!({"keys":"Return"}));
    }
    let received = server.received_requests().await.unwrap();
    assert_eq!(
        received[0]
            .headers
            .get("authorization")
            .unwrap()
            .to_str()
            .unwrap(),
        "Bearer sk-x"
    );
    assert!(received[1].headers.get("authorization").is_none());
    let sent: serde_json::Value = serde_json::from_slice(&received[0].body).unwrap();
    assert_eq!(sent["stream"], true);
    assert_eq!(sent["tools"][0]["type"], "function");
}

#[tokio::test]
async fn gemini_streams_function_call() {
    let server = MockServer::start().await;
    let body = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"functionCall\":{\"name\":\"type\",\"args\":{\"text\":\"yo\"}}}]},\"finishReason\":\"STOP\"}]}\n\n";
    Mock::given(method("POST"))
        .and(path_regex(
            r"^/v1beta/models/gemini-test:streamGenerateContent$",
        ))
        .and(header("x-goog-api-key", "g"))
        .respond_with(sse(body))
        .expect(1)
        .mount(&server)
        .await;
    let p = Gemini::new(server.uri(), "g", "gemini-test");
    let r = p.complete(req()).await.unwrap();
    assert_eq!(r.tool_calls().next().unwrap().2, &json!({"text":"yo"}));
    assert_eq!(r.stop_reason, Some(StopReason::ToolUse));
}

struct FlakyThenOk(std::sync::atomic::AtomicUsize);
impl Respond for FlakyThenOk {
    fn respond(&self, _: &Request) -> ResponseTemplate {
        if self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
            ResponseTemplate::new(503).set_body_string("busy")
        } else {
            sse(
                "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
            )
        }
    }
}

#[tokio::test]
async fn retries_transient_errors_and_surfaces_fatal_ones() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(FlakyThenOk(Default::default()))
        .mount(&server)
        .await;
    let p = OpenAi::new(server.uri(), None, "m");
    assert_eq!(p.complete(req()).await.unwrap().text(), "ok");

    let bad = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(401).set_body_string("{\"error\":\"bad key\"}"))
        .expect(1)
        .mount(&bad)
        .await;
    let err = Anthropic::new(bad.uri(), "nope", "m")
        .complete(req())
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("401") && err.contains("bad key"), "{err}");
}

#[tokio::test]
async fn factory_requires_keys_except_local_openai() {
    use veilrig_core::config::{ProviderConfig, ProviderKind};
    let no_key = |kind| ProviderConfig {
        kind,
        api_key_env: Some("GH_TEST_UNSET_KEY_VAR".into()),
        ..Default::default()
    };
    assert!(veilrig_models::build_provider(&no_key(ProviderKind::Anthropic)).is_err());
    assert!(veilrig_models::build_provider(&no_key(ProviderKind::Gemini)).is_err());
    assert!(veilrig_models::build_provider(&no_key(ProviderKind::Openai)).is_err());
    let local = ProviderConfig {
        kind: ProviderKind::Openai,
        base_url: Some("http://localhost:8080/v1".into()),
        api_key_env: Some("GH_TEST_UNSET_KEY_VAR".into()),
        ..Default::default()
    };
    assert!(veilrig_models::build_provider(&local).is_ok());
    assert!(
        veilrig_models::build_provider(&ProviderConfig {
            kind: ProviderKind::Mock,
            ..Default::default()
        })
        .is_ok()
    );
}

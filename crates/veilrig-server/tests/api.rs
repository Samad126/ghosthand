use axum::body::Body;
use axum::http::{Request, StatusCode};
use futures::{SinkExt, StreamExt};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;
use veilrig_agent::Agent;
use veilrig_core::config::{Config, SpeedProfile};
use veilrig_core::mock::{Call, MockPlatform};
use veilrig_core::overlay::NullOverlay;
use veilrig_models::MockProvider;
use veilrig_models::mock::{ScriptedCall, Turn};
use veilrig_server::{AppState, OPERATIONS, loopback_hosts, router};

const TOKEN: &str = "test-token";

fn turn(text: &str, calls: Vec<(&str, Value)>) -> Turn {
    Turn {
        text: text.into(),
        tool_calls: calls
            .into_iter()
            .map(|(n, i)| ScriptedCall {
                name: n.into(),
                input: i,
            })
            .collect(),
    }
}

struct Fixture {
    mock: Arc<MockPlatform>,
    state: Arc<AppState>,
}

fn fixture(turns: Vec<Turn>, hosts: Option<Vec<String>>) -> Fixture {
    let mock = Arc::new(MockPlatform::new(200, 100));
    let mut cfg = Config::default();
    cfg.agent.speed = SpeedProfile::Fastest;
    cfg.agent.mouse_speed = 0.0;
    cfg.provider.api_key = Some("sk-super-secret".into());
    cfg.server.token = Some("also-secret".into());
    let agent = Agent::new(mock.clone(), Arc::new(MockProvider::new(turns)), cfg);
    let state = AppState::new(
        agent,
        Arc::new(NullOverlay),
        "mock",
        "mock-1",
        TOKEN.into(),
        hosts,
    );
    Fixture { mock, state }
}

async fn call(
    app: &axum::Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
    auth: bool,
) -> (StatusCode, Vec<u8>, axum::http::HeaderMap) {
    let mut b = Request::builder().method(method).uri(uri);
    if auth {
        b = b.header("authorization", format!("Bearer {TOKEN}"));
    }
    let req = match body {
        Some(v) => b
            .header("content-type", "application/json")
            .body(Body::from(v.to_string()))
            .unwrap(),
        None => b.body(Body::empty()).unwrap(),
    };
    let resp = app.clone().oneshot(req).await.unwrap();
    let (parts, body) = resp.into_parts();
    (
        parts.status,
        body.collect().await.unwrap().to_bytes().to_vec(),
        parts.headers,
    )
}

fn json_of(b: &[u8]) -> Value {
    serde_json::from_slice(b).unwrap_or_else(|_| panic!("not json: {}", String::from_utf8_lossy(b)))
}

#[tokio::test]
async fn auth_and_host_guard() {
    let f = fixture(
        vec![],
        Some(loopback_hosts("127.0.0.1:7777".parse().unwrap())),
    );
    let app = router(f.state.clone());
    let with_host = |uri: &str, host: &str, token: Option<&str>| {
        let mut b = Request::builder().uri(uri).header("host", host);
        if let Some(t) = token {
            b = b.header("authorization", format!("Bearer {t}"));
        }
        b.body(Body::empty()).unwrap()
    };
    let st = |r: Request<Body>| {
        let app = app.clone();
        async move { app.oneshot(r).await.unwrap().status() }
    };
    assert_eq!(
        st(with_host("/healthz", "127.0.0.1:7777", None)).await,
        StatusCode::OK
    );
    assert_eq!(
        st(with_host("/v1/models", "127.0.0.1:7777", None)).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        st(with_host("/v1/models", "127.0.0.1:7777", Some("wrong"))).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        st(with_host("/v1/models", "127.0.0.1:7777", Some(TOKEN))).await,
        StatusCode::OK
    );
    // DNS-rebinding style request: right token, wrong Host.
    assert_eq!(
        st(with_host("/v1/models", "evil.example.com", Some(TOKEN))).await,
        StatusCode::FORBIDDEN
    );
    let x_api_key = Request::builder()
        .uri("/v1/models")
        .header("host", "localhost:7777")
        .header("x-api-key", TOKEN)
        .body(Body::empty())
        .unwrap();
    assert_eq!(st(x_api_key).await, StatusCode::OK);
}

#[tokio::test]
async fn config_never_leaks_secrets() {
    let f = fixture(vec![], None);
    let app = router(f.state.clone());
    let (s, b, _) = call(&app, "GET", "/v1/config", None, true).await;
    assert_eq!(s, StatusCode::OK);
    let text = String::from_utf8(b).unwrap();
    assert!(
        !text.contains("sk-super-secret") && !text.contains("also-secret"),
        "{text}"
    );
    let (_, b, _) = call(&app, "GET", "/v1/models", None, true).await;
    assert_eq!(json_of(&b), json!({"provider": "mock", "model": "mock-1"}));
}

#[tokio::test]
async fn every_openapi_operation_is_routed() {
    let f = fixture(vec![], None);
    let app = router(f.state.clone());
    let spec = json_of(&call(&app, "GET", "/openapi.json", None, false).await.1);
    // The spec's operations equal the OPERATIONS list...
    let mut from_spec: Vec<(String, String)> = vec![];
    for (path, item) in spec["paths"].as_object().unwrap() {
        for method in item.as_object().unwrap().keys() {
            from_spec.push((method.clone(), path.clone()));
        }
    }
    let mut listed: Vec<(String, String)> = OPERATIONS
        .iter()
        .map(|(m, p)| (m.to_string(), p.to_string()))
        .collect();
    from_spec.sort();
    listed.sort();
    assert_eq!(from_spec, listed);
    // ...and each one reaches a real handler (a routing miss is a bodyless 404/405).
    let id = uuid::Uuid::new_v4();
    for (m, p) in OPERATIONS {
        let uri = p.replace(
            "{id}",
            &if p.contains("overlay") {
                "7".to_string()
            } else {
                id.to_string()
            },
        );
        let (s, body, _) = call(&app, &m.to_uppercase(), &uri, Some(json!({})), true).await;
        if s == StatusCode::NOT_FOUND {
            assert_eq!(
                json_of(&body)["error"]["code"],
                "session_not_found",
                "{m} {p}"
            );
        }
        assert_ne!(s, StatusCode::METHOD_NOT_ALLOWED, "{m} {p}");
    }
}

#[tokio::test]
async fn direct_actions() {
    let f = fixture(vec![], None);
    let app = router(f.state.clone());
    let (s, b, _) = call(
        &app,
        "POST",
        "/v1/actions",
        Some(json!({"action": {"type": "click", "x": 5, "y": 6}})),
        true,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
    assert_eq!(json_of(&b)["outcome"]["ok"], true);
    assert!(
        f.mock
            .calls()
            .contains(&Call::Move(veilrig_core::Point::new(5, 6)))
    );

    // Blocked chord => 403; nothing reaches the platform.
    let before = f.mock.calls().len();
    let (s, b, _) = call(
        &app,
        "POST",
        "/v1/actions",
        Some(json!({"action": {"type": "key", "keys": "ctrl+alt+delete"}})),
        true,
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert_eq!(json_of(&b)["error"]["code"], "denied");
    assert_eq!(f.mock.calls().len(), before);

    // Risky typing needs explicit confirm.
    let risky = json!({"type": "type", "text": "sudo rm -rf /"});
    let (s, _, _) = call(
        &app,
        "POST",
        "/v1/actions",
        Some(json!({"action": risky})),
        true,
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _, _) = call(
        &app,
        "POST",
        "/v1/actions",
        Some(json!({"action": risky, "confirm": true})),
        true,
    )
    .await;
    assert_eq!(s, StatusCode::OK);

    // Malformed action => 4xx, not a crash.
    let (s, _, _) = call(
        &app,
        "POST",
        "/v1/actions",
        Some(json!({"action": {"type": "click", "x": "a"}})),
        true,
    )
    .await;
    assert!(s.is_client_error());

    // Batch stops at first failure by default.
    let batch = json!({"actions": [
        {"type": "type", "text": "a"},
        {"type": "key", "keys": "ctrl+alt+delete"},
        {"type": "type", "text": "never"},
    ]});
    let (s, b, _) = call(&app, "POST", "/v1/actions/batch", Some(batch.clone()), true).await;
    assert_eq!(s, StatusCode::OK);
    let r = json_of(&b);
    assert_eq!(r["results"].as_array().unwrap().len(), 2);
    assert_eq!(r["results"][1]["ok"], false);
    let mut keep_going = batch;
    keep_going["stop_on_error"] = json!(false);
    let (_, b, _) = call(&app, "POST", "/v1/actions/batch", Some(keep_going), true).await;
    assert_eq!(json_of(&b)["results"].as_array().unwrap().len(), 3);
}

#[tokio::test]
async fn screen_clipboard_windows_overlay() {
    let f = fixture(vec![], None);
    let app = router(f.state.clone());
    let (s, b, h) = call(&app, "GET", "/v1/screen", None, true).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(h["content-type"], "image/png");
    assert!(b.starts_with(&[0x89, b'P', b'N', b'G']));
    assert_eq!(h["x-image-width"], "200");
    let (_, b, h) = call(
        &app,
        "GET",
        "/v1/screen?format=jpeg&region=10,10,50,40",
        None,
        true,
    )
    .await;
    assert_eq!(h["content-type"], "image/jpeg");
    assert!(b.starts_with(&[0xFF, 0xD8]));
    assert_eq!(h["x-image-height"], "40");
    let (_, b, _) = call(&app, "GET", "/v1/screen?max_side=100", None, true).await;
    assert!(b.starts_with(&[0x89]));
    let (s, _, _) = call(&app, "GET", "/v1/screen?region=1,2,3", None, true).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _, _) = call(&app, "GET", "/v1/screen?format=gif", None, true).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (_, b, _) = call(&app, "GET", "/v1/screen/info", None, true).await;
    assert_eq!(json_of(&b), json!({"width": 200, "height": 100}));

    let (s, _, _) = call(
        &app,
        "PUT",
        "/v1/clipboard",
        Some(json!({"text": "hello"})),
        true,
    )
    .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, b, _) = call(&app, "GET", "/v1/clipboard", None, true).await;
    assert_eq!(json_of(&b)["text"], "hello");

    let (_, b, _) = call(&app, "GET", "/v1/windows", None, true).await;
    assert_eq!(json_of(&b), json!([]));

    let (s, b, _) = call(
        &app,
        "POST",
        "/v1/overlay",
        Some(json!({"item": {"kind": "status", "text": "hi"}})),
        true,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert!(json_of(&b)["id"].is_u64());
    assert_eq!(
        call(&app, "DELETE", "/v1/overlay", None, true).await.0,
        StatusCode::NO_CONTENT
    );
}

#[tokio::test]
async fn session_lifecycle_and_sse() {
    let f = fixture(
        vec![
            turn("clicking", vec![("click", json!({"x": 3, "y": 4}))]),
            turn("", vec![("done", json!({"summary": "all good"}))]),
        ],
        None,
    );
    let app = router(f.state.clone());
    let (s, b, _) = call(
        &app,
        "POST",
        "/v1/sessions",
        Some(json!({"task": "do it"})),
        true,
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    let id = json_of(&b)["id"].as_str().unwrap().to_string();

    // SSE replays the backlog and closes after the terminal state, so the body completes.
    let (s, b, h) = call(
        &app,
        "GET",
        &format!("/v1/sessions/{id}/events"),
        None,
        true,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert!(
        h["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/event-stream")
    );
    let text = String::from_utf8(b).unwrap();
    for needle in [
        "event: action_started",
        "event: finished",
        "all good",
        "\"state\":\"finished\"",
    ] {
        assert!(text.contains(needle), "missing {needle} in {text}");
    }

    let (_, b, _) = call(&app, "GET", &format!("/v1/sessions/{id}"), None, true).await;
    let info = json_of(&b);
    assert_eq!(info["state"], "finished");
    assert_eq!(info["summary"], "all good");
    assert!(
        f.mock
            .calls()
            .contains(&Call::Move(veilrig_core::Point::new(3, 4)))
    );

    let (_, b, _) = call(&app, "GET", "/v1/sessions", None, true).await;
    assert_eq!(json_of(&b).as_array().unwrap().len(), 1);

    let (s, _, _) = call(
        &app,
        "POST",
        &format!("/v1/sessions/{id}/messages"),
        Some(json!({"text": "late"})),
        true,
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert_eq!(
        call(&app, "DELETE", &format!("/v1/sessions/{id}"), None, true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        call(&app, "GET", &format!("/v1/sessions/{id}"), None, true)
            .await
            .0,
        StatusCode::NOT_FOUND
    );

    let (s, _, _) = call(
        &app,
        "POST",
        "/v1/sessions",
        Some(json!({"task": "  "})),
        true,
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test(flavor = "multi_thread")]
async fn websocket_streams_events_and_accepts_stop() {
    // A long wait keeps the session alive until the websocket client stops it.
    let f = fixture(vec![turn("", vec![("wait", json!({"ms": 10000}))])], None);
    let app = router(f.state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let client = reqwest::Client::new();
    let created: Value = client
        .post(format!("http://{addr}/v1/sessions"))
        .bearer_auth(TOKEN)
        .json(&json!({"task": "wait"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let id = created["id"].as_str().unwrap();

    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let mut req = format!("ws://{addr}/v1/sessions/{id}/ws")
        .into_client_request()
        .unwrap();
    req.headers_mut()
        .insert("authorization", format!("Bearer {TOKEN}").parse().unwrap());
    let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();

    let mut saw_started = false;
    let mut sent_stop = false;
    let mut final_state = None;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    while let Ok(Some(Ok(msg))) = tokio::time::timeout_at(deadline, ws.next()).await {
        let Ok(text) = msg.into_text() else { continue };
        if text.is_empty() {
            continue;
        }
        let ev: Value = serde_json::from_str(&text).unwrap();
        if ev["type"] == "action_started" {
            saw_started = true;
        }
        if saw_started && !sent_stop {
            sent_stop = true;
            ws.send(tokio_tungstenite::tungstenite::Message::Text(
                json!({"type": "stop"}).to_string().into(),
            ))
            .await
            .unwrap();
        }
        if ev["type"] == "state" && ev["state"] == "stopped" {
            final_state = Some("stopped");
            break;
        }
    }
    assert!(saw_started);
    assert_eq!(final_state, Some("stopped"));

    // Without the token the websocket upgrade is refused.
    let bare = format!("ws://{addr}/v1/sessions/{id}/ws")
        .into_client_request()
        .unwrap();
    assert!(tokio_tungstenite::connect_async(bare).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn voice_audio_endpoint() {
    use veilrig_core::audio::Pcm;
    let f = fixture(vec![turn("", vec![("wait", json!({"ms": 10000}))])], None);
    let app = router(f.state.clone());
    let (_, b, _) = call(
        &app,
        "POST",
        "/v1/sessions",
        Some(json!({"task": "long"})),
        true,
    )
    .await;
    let id = json_of(&b)["id"].as_str().unwrap().to_string();
    let uri = format!("/v1/sessions/{id}/audio");
    let pcm = Pcm::new(16_000, vec![100; 1600]);

    let send = |body: Vec<u8>, ctype: &str, uri: String| {
        let app = app.clone();
        let ctype = ctype.to_string();
        async move {
            let req = Request::builder()
                .method("POST")
                .uri(uri)
                .header("authorization", format!("Bearer {TOKEN}"))
                .header("content-type", ctype)
                .body(Body::from(body))
                .unwrap();
            let resp = app.oneshot(req).await.unwrap();
            let status = resp.status();
            (
                status,
                resp.into_body()
                    .collect()
                    .await
                    .unwrap()
                    .to_bytes()
                    .to_vec(),
            )
        }
    };

    // No STT backend configured yet.
    let (s, b) = send(pcm.to_wav(), "audio/wav", uri.clone()).await;
    assert_eq!(s, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(json_of(&b)["error"]["code"], "stt_not_configured");

    f.state
        .set_stt(Arc::new(veilrig_voice::MockStt::by_duration(vec![
            (0, "use the other tab"),
            (150, "stop"),
        ])));
    // 100ms WAV => steering message
    let (s, b) = send(pcm.to_wav(), "audio/wav", uri.clone()).await;
    assert_eq!(s, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
    assert_eq!(
        json_of(&b),
        json!({"text": "use the other tab", "action": "message"})
    );
    // raw PCM with an explicit rate, 400ms => "stop"
    let raw: Vec<u8> = vec![100i16; 6400]
        .iter()
        .flat_map(|s| s.to_le_bytes())
        .collect();
    let (s, b) = send(raw, "application/octet-stream", format!("{uri}?rate=16000")).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(json_of(&b)["action"], "stop");
    // empty / garbage input is a client error
    assert_eq!(
        send(vec![], "application/octet-stream", uri.clone())
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(b"RIFFgarbage".to_vec(), "audio/wav", uri.clone())
            .await
            .0,
        StatusCode::BAD_REQUEST
    );

    for _ in 0..100 {
        let (_, b, _) = call(&app, "GET", &format!("/v1/sessions/{id}"), None, true).await;
        if json_of(&b)["state"] == "stopped" {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("voice stop did not stop the session");
}

#[tokio::test]
async fn monitors_endpoint_and_per_monitor_screenshots() {
    use veilrig_core::geometry::Rect;
    let f = fixture(vec![], None);
    f.mock
        .set_monitors(vec![Rect::new(0, 0, 120, 100), Rect::new(120, 0, 80, 100)]); // 200x100 desktop
    let app = router(f.state.clone());
    let (s, b, _) = call(&app, "GET", "/v1/monitors", None, true).await;
    assert_eq!(s, StatusCode::OK);
    let m = json_of(&b);
    assert_eq!(m.as_array().unwrap().len(), 2);
    assert_eq!(
        (
            m[1]["name"].as_str(),
            m[1]["rect"]["x"].as_i64(),
            m[0]["primary"].as_bool()
        ),
        (Some("MOCK-2"), Some(120), Some(true))
    );

    let (_, _, h) = call(&app, "GET", "/v1/screen?monitor=2", None, true).await;
    assert_eq!(
        (
            h["x-image-width"].to_str().unwrap(),
            h["x-image-origin"].to_str().unwrap()
        ),
        ("80", "120,0")
    );
    let (_, _, h) = call(&app, "GET", "/v1/screen?monitor=1", None, true).await;
    assert_eq!(h["x-image-width"], "120");
    let (_, _, h) = call(&app, "GET", "/v1/screen?monitor=all", None, true).await;
    assert_eq!(h["x-image-width"], "200");
    let (_, _, h) = call(&app, "GET", "/v1/screen?monitor=primary", None, true).await;
    assert_eq!(h["x-image-width"], "120");
    // a region is relative to the chosen monitor
    let (_, _, h) = call(
        &app,
        "GET",
        "/v1/screen?monitor=2&region=10,5,30,20",
        None,
        true,
    )
    .await;
    assert_eq!(
        (
            h["x-image-width"].to_str().unwrap(),
            h["x-image-origin"].to_str().unwrap()
        ),
        ("30", "130,5")
    );
    let (s, b, _) = call(&app, "GET", "/v1/screen?monitor=9", None, true).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(
        json_of(&b)["error"]["message"]
            .as_str()
            .unwrap()
            .contains("no monitor 9")
    );
    assert_eq!(
        call(&app, "GET", "/v1/screen?monitor=banana", None, true)
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_can_ask_for_dry_run_or_guide_mode() {
    let f = fixture(
        vec![
            turn("", vec![("click", json!({"x": 3, "y": 4}))]),
            turn("", vec![("done", json!({"summary": "planned"}))]),
        ],
        None,
    );
    let app = router(f.state.clone());
    let (s, b, _) = call(
        &app,
        "POST",
        "/v1/sessions",
        Some(json!({"task": "plan it", "mode": "dry_run"})),
        true,
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{}", String::from_utf8_lossy(&b));
    let id = json_of(&b)["id"].as_str().unwrap().to_string();
    let (_, b, _) = call(
        &app,
        "GET",
        &format!("/v1/sessions/{id}/events"),
        None,
        true,
    )
    .await;
    let text = String::from_utf8(b).unwrap();
    assert!(text.contains("dry-run: would"), "{text}");
    assert!(
        f.mock
            .calls()
            .iter()
            .all(|c| !matches!(c, Call::Button(..))),
        "a dry run must not click: {:?}",
        f.mock.calls()
    );

    // An unknown mode is a client error, not a silent fallback to driving the machine.
    let (s, _, _) = call(
        &app,
        "POST",
        "/v1/sessions",
        Some(json!({"task": "x", "mode": "yolo"})),
        true,
    )
    .await;
    assert!(s.is_client_error(), "{s}");
}

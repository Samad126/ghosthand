use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tower::ServiceExt;
use veilrig_agent::Agent;
use veilrig_core::config::{Config, SpeedProfile};
use veilrig_core::mock::{Call, MockPlatform};
use veilrig_core::overlay::NullOverlay;
use veilrig_mcp::{McpServer, http_router, serve_io};
use veilrig_models::MockProvider;
use veilrig_models::mock::{ScriptedCall, Turn};

fn server(screen: (u32, u32), turns: Vec<Turn>) -> (Arc<McpServer>, Arc<MockPlatform>) {
    let mock = Arc::new(MockPlatform::new(screen.0, screen.1));
    let mut cfg = Config::default();
    cfg.agent.speed = SpeedProfile::Fastest;
    cfg.agent.mouse_speed = 0.0;
    let agent = Agent::new(mock.clone(), Arc::new(MockProvider::new(turns)), cfg);
    (McpServer::new(agent, Arc::new(NullOverlay)), mock)
}

async fn rpc(s: &McpServer, method: &str, params: Value) -> Value {
    s.handle(json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}))
        .await
        .unwrap()
}

async fn tool(s: &McpServer, name: &str, args: Value) -> Value {
    rpc(s, "tools/call", json!({"name": name, "arguments": args})).await["result"].clone()
}

#[tokio::test]
async fn handshake_and_tool_listing() {
    let (s, _) = server((100, 100), vec![]);
    let r = rpc(&s, "initialize", json!({"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}})).await;
    assert_eq!(r["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(r["result"]["serverInfo"]["name"], "veilrig");
    // Unknown client version => we answer with our newest.
    let r = rpc(&s, "initialize", json!({"protocolVersion": "1999-01-01"})).await;
    assert_eq!(r["result"]["protocolVersion"], "2025-06-18");
    // Notifications get no reply.
    assert!(
        s.handle(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
            .await
            .is_none()
    );
    assert_eq!(rpc(&s, "ping", json!({})).await["result"], json!({}));

    let list = rpc(&s, "tools/list", json!({})).await;
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    for n in [
        "click",
        "type",
        "key",
        "screenshot",
        "scroll",
        "drag",
        "list_windows",
        "clipboard_set",
        "annotate",
        "run_task",
        "session_status",
        "session_stop",
    ] {
        assert!(names.contains(&n), "missing {n}");
    }
    assert!(!names.contains(&"done"));
    for t in list["result"]["tools"].as_array().unwrap() {
        assert_eq!(t["inputSchema"]["type"], "object", "{}", t["name"]);
    }
    assert_eq!(rpc(&s, "nope", json!({})).await["error"]["code"], -32601);
}

#[tokio::test]
async fn screenshot_scaling_and_actions() {
    let (s, mock) = server((2560, 1440), vec![]);
    let shot = tool(&s, "screenshot", json!({})).await;
    assert_eq!(shot["isError"], false);
    assert_eq!(shot["content"][1]["type"], "image");
    assert_eq!(shot["content"][1]["mimeType"], "image/jpeg");
    assert!(
        shot["content"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("1280x720")
    );
    // Coordinates now refer to the 1280x720 screenshot.
    let r = tool(&s, "click", json!({"x": 100, "y": 50})).await;
    assert_eq!(r["isError"], false);
    assert!(
        mock.calls()
            .contains(&Call::Move(veilrig_core::Point::new(200, 100)))
    );
    // Safety policy applies to MCP callers too.
    let r = tool(&s, "key", json!({"keys": "ctrl+alt+delete"})).await;
    assert_eq!(r["isError"], true);
    assert!(
        r["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("blocked")
    );
    assert_eq!(
        tool(&s, "click", json!({"x": "bad"})).await["isError"],
        true
    );
    assert_eq!(tool(&s, "done", json!({})).await["isError"], true);
    let w = tool(&s, "list_windows", json!({})).await;
    assert_eq!(w["content"][0]["text"], "[]");
    assert_eq!(
        tool(
            &s,
            "annotate",
            json!({"item": {"kind": "status", "text": "x"}})
        )
        .await["isError"],
        false
    );
    assert_eq!(
        tool(&s, "annotate", json!({"item": {"kind": "wat"}})).await["isError"],
        true
    );
}

#[tokio::test]
async fn run_task_and_session_tools() {
    let turns = vec![
        Turn {
            text: "".into(),
            tool_calls: vec![ScriptedCall {
                name: "click".into(),
                input: json!({"x": 1, "y": 1}),
            }],
        },
        Turn {
            text: "".into(),
            tool_calls: vec![ScriptedCall {
                name: "done".into(),
                input: json!({"summary": "clicked"}),
            }],
        },
    ];
    let (s, _) = server((100, 100), turns);
    let r = tool(&s, "run_task", json!({"task": "click once"})).await;
    assert_eq!(r["isError"], false);
    let body: Value = serde_json::from_str(r["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(body["state"], "finished");
    assert_eq!(body["summary"], "clicked");
    let id = body["session"].as_str().unwrap();
    let st = tool(&s, "session_status", json!({"id": id})).await;
    assert!(
        st["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("clicked")
    );
    assert_eq!(
        tool(&s, "session_status", json!({"id": "nope"})).await["isError"],
        true
    );
    assert_eq!(
        tool(&s, "run_task", json!({"task": ""})).await["isError"],
        true
    );
    assert_eq!(
        tool(&s, "run_task", json!({"task": "x", "speed": "warp"})).await["isError"],
        true
    );
}

#[tokio::test]
async fn run_task_timeout_returns_session_to_poll_and_stop() {
    let turns = vec![Turn {
        text: "".into(),
        tool_calls: vec![ScriptedCall {
            name: "wait".into(),
            input: json!({"ms": 10000}),
        }],
    }];
    let (s, _) = server((100, 100), turns);
    let r = tool(&s, "run_task", json!({"task": "slow", "timeout_s": 1})).await;
    assert_eq!(r["isError"], false);
    let body: Value = serde_json::from_str(r["content"][0]["text"].as_str().unwrap()).unwrap();
    assert!(body["note"].as_str().unwrap().contains("still running"));
    let id = body["session"].as_str().unwrap().to_string();
    tool(&s, "session_message", json!({"id": id, "text": "hurry"})).await;
    tool(&s, "session_stop", json!({"id": id})).await;
    for _ in 0..100 {
        let st = tool(&s, "session_status", json!({"id": id})).await;
        if st["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("\"state\":\"stopped\"")
        {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("session did not stop");
}

#[tokio::test]
async fn stdio_framing() {
    let (s, _) = server((100, 100), vec![]);
    let (client, server_end) = tokio::io::duplex(1 << 16);
    let (srv_read, srv_write) = tokio::io::split(server_end);
    let task = tokio::spawn(serve_io(s, srv_read, srv_write));
    let (cr, mut cw) = tokio::io::split(client);
    cw.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"ping\"}\n")
        .await
        .unwrap();
    cw.write_all(b"not json\n").await.unwrap();
    cw.write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n")
        .await
        .unwrap();
    cw.shutdown().await.unwrap();
    let mut lines = BufReader::new(cr).lines();
    let mut got = vec![];
    while let Some(l) = lines.next_line().await.unwrap() {
        got.push(serde_json::from_str::<Value>(&l).unwrap());
    }
    task.await.unwrap().unwrap();
    assert_eq!(got.len(), 2, "{got:?}"); // ping reply + parse error; notification is silent
    assert!(got.iter().any(|v| v["id"] == 7 && v["result"] == json!({})));
    assert!(got.iter().any(|v| v["error"]["code"] == -32700));
}

#[tokio::test]
async fn http_transport_requires_token() {
    let (s, _) = server((100, 100), vec![]);
    let app = http_router(s, "secret".into());
    let post = |auth: Option<&str>, body: &str| {
        let mut b = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("content-type", "application/json");
        if let Some(a) = auth {
            b = b.header("authorization", format!("Bearer {a}"));
        }
        b.body(Body::from(body.to_string())).unwrap()
    };
    let r = app.clone().oneshot(post(None, "{}")).await.unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    let r = app
        .clone()
        .oneshot(post(Some("wrong"), "{}"))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    let r = app
        .clone()
        .oneshot(post(
            Some("secret"),
            r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v: Value =
        serde_json::from_slice(&r.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(v["result"], json!({}));
    let r = app
        .oneshot(post(
            Some("secret"),
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::ACCEPTED);
}

#[tokio::test]
async fn multi_monitor_screenshots_clicks_and_focus() {
    use veilrig_core::geometry::Rect;
    let mock = Arc::new(MockPlatform::new(2000, 600));
    mock.set_monitors(vec![
        Rect::new(0, 0, 1000, 600),
        Rect::new(1000, 0, 1000, 600),
    ]);
    let mut cfg = Config::default();
    cfg.agent.speed = SpeedProfile::Fastest;
    cfg.agent.mouse_speed = 0.0;
    cfg.agent.monitor = "2".into();
    let agent = Agent::new(mock.clone(), Arc::new(MockProvider::new(vec![])), cfg);
    let s = McpServer::new(agent, Arc::new(NullOverlay));

    let list = tool(&s, "list_monitors", json!({})).await;
    let t = list["content"][0]["text"].as_str().unwrap();
    assert!(
        t.contains("1: MOCK-1") && t.contains("2: MOCK-2") && t.contains("Currently viewing: 2"),
        "{t}"
    );

    let shot = tool(&s, "screenshot", json!({})).await;
    assert!(
        shot["content"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("1000x600 screenshot"),
        "{shot}"
    );
    // (10,20) on monitor 2 is the desktop point (1010,20)
    tool(&s, "click", json!({"x": 10, "y": 20})).await;
    assert!(
        mock.calls()
            .contains(&Call::Move(veilrig_core::Point::new(1010, 20)))
    );

    // switch to monitor 1: fresh screenshot, and clicks follow
    let f = tool(&s, "focus_monitor", json!({"index": 1})).await;
    assert_eq!(f["isError"], false);
    assert_eq!(f["content"][1]["type"], "image");
    assert!(
        f["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("now viewing monitor 1")
    );
    tool(&s, "click", json!({"x": 30, "y": 40})).await;
    assert!(
        mock.calls()
            .contains(&Call::Move(veilrig_core::Point::new(30, 40)))
    );
    assert_eq!(
        tool(&s, "focus_monitor", json!({"index": 5})).await["isError"],
        true
    );
}

//! Model Context Protocol server.
//!
//! Lets any MCP client (Claude Desktop, IDE agents, other agents) use Veilrig:
//! direct screen/mouse/keyboard tools that need no model, plus `run_task` which hands a
//! whole task to Veilrig's own agent loop.
//!
//! Transports: newline-delimited JSON-RPC over stdio ([`serve_stdio`]) and
//! Streamable-HTTP-style `POST /mcp` ([`http_router`]).

use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::Mutex as AsyncMutex;
use uuid::Uuid;
use veilrig_agent::{Agent, Scale, Session, StartOptions};
use veilrig_core::Error;
use veilrig_core::action::Action;
use veilrig_core::config::SpeedProfile;
use veilrig_core::event::SessionState;
use veilrig_core::executor::Executor;
use veilrig_core::geometry::Rect;
use veilrig_core::model::ToolSpec;
use veilrig_core::monitors::{self, MonitorChoice, MonitorInfo};
use veilrig_core::overlay::{Overlay, OverlayItem};
use veilrig_core::safety::SafetyPolicy;
use veilrig_core::tools::{action_tools, parse_tool_call};

const SUPPORTED_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

/// Which monitor the client is currently looking at.
#[derive(Default)]
struct ViewState {
    resolved: bool,
    /// `None` = the whole desktop.
    active: Option<usize>,
}

pub struct McpServer {
    agent: Agent,
    executor: Arc<Executor>,
    overlay: Arc<dyn Overlay>,
    lock: AsyncMutex<()>,
    scale: Mutex<Scale>,
    view: Mutex<ViewState>,
    choice: MonitorChoice,
    sessions: Mutex<HashMap<Uuid, Session>>,
    max_image_side: u32,
}

fn text(t: impl Into<String>) -> Value {
    json!({"type": "text", "text": t.into()})
}

fn tool_ok(content: Vec<Value>) -> Value {
    json!({"content": content, "isError": false})
}

fn tool_err(msg: impl Into<String>) -> Value {
    json!({"content": [text(msg)], "isError": true})
}

fn rpc_ok(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn rpc_err(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

impl McpServer {
    pub fn new(agent: Agent, overlay: Arc<dyn Overlay>) -> Arc<Self> {
        let cfg = agent.config();
        let executor = Executor::new(
            agent.platform().clone(),
            overlay.clone(),
            SafetyPolicy::new(cfg.safety.clone()),
        )
        .with_speed(cfg.agent.speed, cfg.agent.mouse_speed)
        .with_mode(cfg.agent.mode)
        .with_restore_pointer(cfg.agent.restore_pointer)
        .with_background_click(cfg.agent.background_click);
        Arc::new(Self {
            max_image_side: cfg.agent.max_image_side,
            executor: Arc::new(executor),
            overlay,
            lock: AsyncMutex::new(()),
            scale: Mutex::new(Scale::IDENTITY),
            view: Mutex::new(ViewState::default()),
            choice: cfg.agent.monitor.parse().unwrap_or_default(),
            sessions: Mutex::new(HashMap::new()),
            agent,
        })
    }

    pub fn tools(&self) -> Vec<ToolSpec> {
        let mut tools: Vec<ToolSpec> = action_tools()
            .into_iter()
            .filter(|t| t.name != "done")
            .collect();
        for t in tools.iter_mut() {
            if t.name == "screenshot" {
                t.description = "Take a screenshot. Coordinates in every other tool refer to the most recent full screenshot, so call this first.".into();
            }
        }
        let obj = |props: Value, req: &[&str]| json!({"type": "object", "properties": props, "required": req});
        tools.push(ToolSpec {
            name: "annotate".into(),
            description: "Draw on the screen overlay. item.kind is one of box, highlight, arrow, text, status.".into(),
            input_schema: obj(json!({"item": {"type": "object"}}), &["item"]),
        });
        tools.push(ToolSpec {
            name: "clear_overlay".into(),
            description: "Remove everything drawn on the overlay.".into(),
            input_schema: obj(json!({}), &[]),
        });
        tools.push(ToolSpec {
            name: "run_task".into(),
            description: "Hand a whole task to Veilrig's own agent (needs a configured model). Waits for completion up to timeout_s, then returns the outcome or the session id to poll.".into(),
            input_schema: obj(
                json!({
                    "task": {"type": "string"},
                    "speed": {"type": "string", "enum": ["careful", "default", "fastest"]},
                    "max_steps": {"type": "integer"},
                    "timeout_s": {"type": "integer", "description": "default 120"},
                }),
                &["task"],
            ),
        });
        tools.push(ToolSpec {
            name: "session_status".into(),
            description: "State, summary and recent events of an agent session.".into(),
            input_schema: obj(json!({"id": {"type": "string"}}), &["id"]),
        });
        tools.push(ToolSpec {
            name: "session_message".into(),
            description: "Steer a running agent session with a new instruction.".into(),
            input_schema: obj(
                json!({"id": {"type": "string"}, "text": {"type": "string"}}),
                &["id", "text"],
            ),
        });
        tools.push(ToolSpec {
            name: "session_stop".into(),
            description: "Stop an agent session immediately.".into(),
            input_schema: obj(json!({"id": {"type": "string"}}), &["id"]),
        });
        tools
    }

    /// Handle one JSON-RPC message. Returns `None` for notifications.
    pub async fn handle(&self, msg: Value) -> Option<Value> {
        if msg.is_array() {
            return Some(rpc_err(&Value::Null, -32600, "batching is not supported"));
        }
        let id = msg.get("id").cloned();
        let Some(method) = msg["method"].as_str() else {
            // A response from the client to something we never asked: ignore.
            return id.map(|id| rpc_err(&id, -32600, "invalid request"));
        };
        let Some(id) = id else {
            return None; // notification (e.g. notifications/initialized)
        };
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        Some(match method {
            "initialize" => {
                let want = params["protocolVersion"].as_str().unwrap_or("");
                let version = SUPPORTED_VERSIONS
                    .iter()
                    .find(|v| **v == want)
                    .unwrap_or(&SUPPORTED_VERSIONS[0]);
                rpc_ok(
                    &id,
                    json!({
                        "protocolVersion": version,
                        "capabilities": {"tools": {"listChanged": false}},
                        "serverInfo": {"name": "veilrig", "version": env!("CARGO_PKG_VERSION")},
                        "instructions": "Take a screenshot first; click/scroll coordinates refer to the latest screenshot. Use run_task to delegate a whole task.",
                    }),
                )
            }
            "ping" => rpc_ok(&id, json!({})),
            "tools/list" => {
                let tools: Vec<Value> = self
                    .tools()
                    .into_iter()
                    .map(|t| json!({"name": t.name, "description": t.description, "inputSchema": t.input_schema}))
                    .collect();
                rpc_ok(&id, json!({"tools": tools}))
            }
            "tools/call" => {
                let Some(name) = params["name"].as_str() else {
                    return Some(rpc_err(&id, -32602, "missing tool name"));
                };
                let args = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                rpc_ok(&id, self.call_tool(name, args).await)
            }
            _ => rpc_err(&id, -32601, &format!("method not found: {method}")),
        })
    }

    async fn call_tool(&self, name: &str, args: Value) -> Value {
        match name {
            "run_task" => self.run_task(args).await,
            "session_status" => self.session_status(&args),
            "session_message" => match (self.session_of(&args), args["text"].as_str()) {
                (Ok(s), Some(t)) => {
                    s.send_message(t);
                    tool_ok(vec![text("sent")])
                }
                (Err(e), _) => tool_err(e),
                (_, None) => tool_err("missing text"),
            },
            "session_stop" => match self.session_of(&args) {
                Ok(s) => {
                    s.stop("stopped via MCP");
                    tool_ok(vec![text("stopping")])
                }
                Err(e) => tool_err(e),
            },
            "annotate" => match serde_json::from_value::<OverlayItem>(args["item"].clone()) {
                Ok(item) => match self.overlay.draw(item) {
                    Ok(id) => tool_ok(vec![text(format!("drawn (id {id})"))]),
                    Err(e) => tool_err(e.to_string()),
                },
                Err(e) => tool_err(format!("bad overlay item: {e}")),
            },
            "clear_overlay" => match self.overlay.clear() {
                Ok(()) => tool_ok(vec![text("cleared")]),
                Err(e) => tool_err(e.to_string()),
            },
            "done" => tool_err("unknown tool: done"),
            _ => self.direct_action(name, args).await,
        }
    }

    /// Current monitors and the rectangle being viewed (resolved on first use, re-checked after).
    fn current_view(&self) -> (Vec<MonitorInfo>, Rect) {
        let platform = self.executor.platform();
        let mons = platform.monitors().unwrap_or_default();
        let mut v = self.view.lock().unwrap();
        if !v.resolved {
            v.active = monitors::resolve(self.choice, &mons, platform.cursor_position().ok());
            v.resolved = true;
        } else if let Some(i) = v.active
            && !mons.iter().any(|m| m.index == i)
        {
            v.active = monitors::primary(&mons);
        }
        let rect = match v.active {
            Some(i) => mons
                .iter()
                .find(|m| m.index == i)
                .map_or_else(|| monitors::bounding(&mons), |m| m.rect),
            None => monitors::bounding(&mons),
        };
        (mons, rect)
    }

    async fn direct_action(&self, name: &str, args: Value) -> Value {
        let action = match parse_tool_call(name, &args) {
            Ok(a) => a,
            Err(e) => return tool_err(e.to_string()),
        };
        let _g = self.lock.lock().await;
        let (mons, view) = self.current_view();

        // Monitor tools are answered here, not by the executor.
        let mut focus_shot = false;
        match &action {
            Action::ListMonitors => {
                let viewing = self
                    .view
                    .lock()
                    .unwrap()
                    .active
                    .map_or("all".to_string(), |i| (i + 1).to_string());
                return tool_ok(vec![text(format!(
                    "{}. Currently viewing: {viewing}",
                    monitors::describe(&mons)
                ))]);
            }
            Action::FocusMonitor { index } => {
                match index
                    .checked_sub(1)
                    .filter(|i| mons.iter().any(|m| m.index == *i))
                {
                    None => {
                        return tool_err(format!(
                            "there is no monitor {index}. Monitors: {}",
                            monitors::describe(&mons)
                        ));
                    }
                    Some(i) => {
                        self.view.lock().unwrap().active = Some(i);
                        focus_shot = true;
                    }
                }
            }
            _ => {}
        }
        let (mons, view) = if focus_shot {
            self.current_view()
        } else {
            (mons, view)
        };

        let scale = *self.scale.lock().unwrap();
        let real = if focus_shot {
            Action::Screenshot { region: None }
        } else {
            scale.to_real(&action)
        };
        let ex = self.executor.clone();
        let max_side = self.max_image_side;
        let whole_shot = focus_shot || matches!(action, Action::Screenshot { region: None });
        let note_monitor = mons.len() > 1;
        let focus_note = focus_shot.then(|| {
            let active = self.view.lock().unwrap().active;
            active.map_or(String::new(), |i| {
                format!(
                    "now viewing monitor {}; coordinates refer to this screenshot. ",
                    i + 1
                )
            })
        });
        let localize_with = (mons.clone(), view, scale);
        let res =
            tokio::task::spawn_blocking(move || -> Result<(Vec<Value>, Option<Scale>), Error> {
                if let Action::Screenshot { region } = &real {
                    let region = region.or(Some(view).filter(|v| v.width > 0));
                    let frame = ex.capture(region)?;
                    let shown = frame.downscale(max_side);
                    let img = shown.to_jpeg(80)?;
                    let new_scale = (region == Some(view))
                        .then(|| Scale::for_view(view, (shown.width, shown.height)));
                    let mut note = focus_note.unwrap_or_default();
                    note.push_str(&format!(
                        "{}x{} screenshot (view is {}x{})",
                        shown.width, shown.height, frame.width, frame.height
                    ));
                    if note_monitor && view.width > 0 && view.x > 0 {
                        note.push_str(&format!(", desktop offset {},{}", view.x, view.y));
                    }
                    return Ok((
                        vec![
                            text(note),
                            json!({"type": "image", "data": img.data, "mimeType": img.mime}),
                        ],
                        new_scale,
                    ));
                }
                let outcome = ex.execute(&real)?;
                let (mons, view, scale) = localize_with;
                let outcome = veilrig_agent::localize_outcome(&real, outcome, &scale, &mons, view);
                let mut content = vec![];
                match (&outcome.data, &outcome.message) {
                    (Some(d), _) => content.push(text(d.to_string())),
                    (None, Some(m)) => content.push(text(m.clone())),
                    (None, None) => content.push(text("ok")),
                }
                Ok((content, None))
            })
            .await;
        match res {
            Ok(Ok((content, new_scale))) => {
                if let (true, Some(s)) = (whole_shot, new_scale) {
                    *self.scale.lock().unwrap() = s;
                }
                tool_ok(content)
            }
            Ok(Err(e)) => tool_err(e.to_string()),
            Err(e) => tool_err(format!("worker failed: {e}")),
        }
    }

    fn session_of(&self, args: &Value) -> Result<Session, String> {
        let id: Uuid = args["id"]
            .as_str()
            .and_then(|s| s.parse().ok())
            .ok_or("missing or invalid session id")?;
        self.sessions
            .lock()
            .unwrap()
            .get(&id)
            .cloned()
            .ok_or_else(|| format!("no session {id}"))
    }

    fn session_status(&self, args: &Value) -> Value {
        match self.session_of(args) {
            Ok(s) => {
                let ev = s.events();
                let mut recent: Vec<Value> = ev
                    .iter()
                    .rev()
                    .filter(|e| !matches!(e, veilrig_core::event::Event::Frame { .. }))
                    .take(8)
                    .map(|e| serde_json::to_value(e).unwrap_or(Value::Null))
                    .collect();
                recent.reverse();
                let r = s.result();
                tool_ok(vec![text(
                    json!({
                        "id": s.id(), "state": s.state(),
                        "summary": r.as_ref().and_then(|r| r.summary.clone()),
                        "error": r.and_then(|r| r.error),
                        "recent_events": recent,
                    })
                    .to_string(),
                )])
            }
            Err(e) => tool_err(e),
        }
    }

    async fn run_task(&self, args: Value) -> Value {
        let Some(task) = args["task"].as_str().filter(|t| !t.trim().is_empty()) else {
            return tool_err("task must be a non-empty string");
        };
        let speed = match args["speed"].as_str().map(str::parse::<SpeedProfile>) {
            Some(Ok(s)) => Some(s),
            Some(Err(e)) => return tool_err(e.to_string()),
            None => None,
        };
        let session = self.agent.start(
            task,
            StartOptions {
                speed,
                max_steps: args["max_steps"].as_u64().map(|n| n as u32),
                ..Default::default()
            },
        );
        self.sessions
            .lock()
            .unwrap()
            .insert(session.id(), session.clone());
        let timeout = Duration::from_secs(args["timeout_s"].as_u64().unwrap_or(120).clamp(1, 3600));
        match tokio::time::timeout(timeout, session.wait()).await {
            Ok(r) => {
                let body = json!({"session": session.id(), "state": r.state, "summary": r.summary, "error": r.error});
                let ok = r.state == SessionState::Finished;
                json!({"content": [text(body.to_string())], "isError": !ok})
            }
            Err(_) => tool_ok(vec![text(
                json!({"session": session.id(), "state": session.state(), "note": "still running; use session_status / session_stop"}).to_string(),
            )]),
        }
    }
}

/// Serve MCP over stdio (one JSON message per line). Returns when stdin closes.
pub async fn serve_stdio(server: Arc<McpServer>) -> std::io::Result<()> {
    serve_io(server, tokio::io::stdin(), tokio::io::stdout()).await
}

/// Transport-agnostic line loop (also used by tests).
pub async fn serve_io<R, W>(server: Arc<McpServer>, input: R, output: W) -> std::io::Result<()>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let writer = tokio::spawn(async move {
        let mut out = output;
        while let Some(line) = rx.recv().await {
            if out.write_all(line.as_bytes()).await.is_err()
                || out.write_all(b"\n").await.is_err()
                || out.flush().await.is_err()
            {
                break;
            }
        }
    });
    let mut lines = BufReader::new(input).lines();
    let mut tasks = tokio::task::JoinSet::new();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let server = server.clone();
        let tx = tx.clone();
        tasks.spawn(async move {
            let reply = match serde_json::from_str::<Value>(&line) {
                Ok(msg) => server.handle(msg).await,
                Err(e) => Some(rpc_err(&Value::Null, -32700, &format!("parse error: {e}"))),
            };
            if let Some(r) = reply {
                let _ = tx.send(r.to_string());
            }
        });
    }
    while tasks.join_next().await.is_some() {}
    drop(tx);
    let _ = writer.await;
    Ok(())
}

/// `POST /mcp` JSON-RPC endpoint guarded by a bearer token.
pub fn http_router(server: Arc<McpServer>, token: String) -> axum::Router {
    use axum::extract::State;
    use axum::http::{HeaderMap, StatusCode, header};
    use axum::response::IntoResponse;
    use axum::routing::post;

    #[derive(Clone)]
    struct S {
        server: Arc<McpServer>,
        token: String,
    }

    async fn post_mcp(
        State(s): State<S>,
        headers: HeaderMap,
        body: String,
    ) -> axum::response::Response {
        let ok = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .is_some_and(|t| {
                t.len() == s.token.len()
                    && t.bytes()
                        .zip(s.token.bytes())
                        .fold(0u8, |a, (x, y)| a | (x ^ y))
                        == 0
            });
        if !ok {
            return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
        }
        let reply = match serde_json::from_str::<Value>(&body) {
            Ok(msg) => s.server.handle(msg).await,
            Err(e) => Some(rpc_err(&Value::Null, -32700, &format!("parse error: {e}"))),
        };
        match reply {
            Some(r) => {
                ([(header::CONTENT_TYPE, "application/json")], r.to_string()).into_response()
            }
            None => StatusCode::ACCEPTED.into_response(),
        }
    }

    axum::Router::new()
        .route("/mcp", post(post_mcp))
        .with_state(S { server, token })
}

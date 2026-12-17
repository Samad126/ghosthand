//! Ghostwright HTTP API: REST, Server-Sent Events and WebSocket.
//!
//! Everything the agent can do is also available directly (`/v1/actions`, `/v1/screen`, ...),
//! so Ghostwright can be used as a plain computer-control service without any model.
//!
//! Security: the API drives the real desktop, so it requires a bearer token, binds to
//! loopback by default, and rejects foreign `Host` headers (DNS-rebinding defence).

mod openapi;

pub use openapi::{spec as openapi_spec, OPERATIONS};

use axum::body::Body;
use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event as SseFrame, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use futures::stream::{self, BoxStream, Stream, StreamExt};
use ghostwright_agent::{Agent, Session, StartOptions};
use ghostwright_core::action::Action;
use ghostwright_core::api::*;
use ghostwright_core::audio::{is_noise, parse_command, Pcm, Stt, VoiceCommand};
use ghostwright_core::config::Config;
use ghostwright_core::event::Event;
use ghostwright_core::executor::{AutoConfirm, Executor};
use ghostwright_core::frame::EncodedImage;
use ghostwright_core::geometry::Rect;
use ghostwright_core::monitors::{self, MonitorChoice};
use ghostwright_core::overlay::Overlay;
use ghostwright_core::platform::Platform;
use ghostwright_core::safety::SafetyPolicy;
use ghostwright_core::Error;
use serde::Deserialize;
use std::collections::HashMap;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use tokio::sync::Mutex as AsyncMutex;
use uuid::Uuid;

pub struct AppState {
    agent: Agent,
    platform: Arc<dyn Platform>,
    overlay: Arc<dyn Overlay>,
    provider_name: String,
    model_name: String,
    token: String,
    /// Allowed `Host` header values when bound to loopback (None = don't check).
    allowed_hosts: Option<Vec<String>>,
    strict: Arc<Executor>,
    confirming: Arc<Executor>,
    /// Serialises direct input so concurrent API calls cannot interleave keystrokes.
    direct_lock: AsyncMutex<()>,
    sessions: Mutex<HashMap<Uuid, Session>>,
    stt: std::sync::OnceLock<Arc<dyn Stt>>,
}

fn random_token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

impl AppState {
    /// `token`: bearer token clients must present. Use [`random_token_string`] to mint one.
    ///
    /// `allowed_hosts`: accepted `Host` header values (use [`loopback_hosts`] for loopback binds),
    /// or `None` to skip the check.
    pub fn new(
        agent: Agent,
        overlay: Arc<dyn Overlay>,
        provider_name: &str,
        model_name: &str,
        token: String,
        allowed_hosts: Option<Vec<String>>,
    ) -> Arc<Self> {
        let cfg: &Config = agent.config();
        let platform = agent.platform().clone();
        let mk = |confirm: bool| {
            let e = Executor::new(
                platform.clone(),
                overlay.clone(),
                SafetyPolicy::new(cfg.safety.clone()),
            )
            .with_speed(cfg.agent.speed, cfg.agent.mouse_speed)
            .with_mode(cfg.agent.mode);
            Arc::new(if confirm {
                e.with_confirmer(Arc::new(AutoConfirm))
            } else {
                e
            })
        };
        Arc::new(Self {
            strict: mk(false),
            confirming: mk(true),
            platform,
            overlay,
            provider_name: provider_name.to_string(),
            model_name: model_name.to_string(),
            token,
            allowed_hosts,
            direct_lock: AsyncMutex::new(()),
            sessions: Mutex::new(HashMap::new()),
            stt: std::sync::OnceLock::new(),
            agent,
        })
    }

    /// Register a session that was started outside the API (for example by voice), so it shows
    /// up in `GET /v1/sessions` and is covered by `stop_all`.
    pub fn track_session(&self, session: Session) {
        self.sessions.lock().unwrap().insert(session.id(), session);
    }

    /// Stop every running session (wired to the keyboard kill switch and the Stop button).
    pub fn stop_all(&self, reason: &str) {
        for s in self.sessions.lock().unwrap().values() {
            if !s.state().is_terminal() {
                s.stop(reason);
            }
        }
    }

    /// Number of sessions that have not ended.
    pub fn active_sessions(&self) -> usize {
        self.sessions
            .lock()
            .unwrap()
            .values()
            .filter(|s| !s.state().is_terminal())
            .count()
    }

    /// Enable `POST /v1/sessions/{id}/audio` by providing a speech-to-text backend.
    pub fn set_stt(&self, stt: Arc<dyn Stt>) {
        let _ = self.stt.set(stt);
    }

    fn session(&self, id: Uuid) -> Result<Session, ApiError> {
        self.sessions
            .lock()
            .unwrap()
            .get(&id)
            .cloned()
            .ok_or_else(|| {
                ApiError::new(
                    StatusCode::NOT_FOUND,
                    "session_not_found",
                    format!("no session {id}"),
                )
            })
    }
}

pub fn random_token_string() -> String {
    random_token()
}

// ---------------------------------------------------------------- errors

pub struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
}

impl ApiError {
    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }
}

impl From<Error> for ApiError {
    fn from(e: Error) -> Self {
        let (status, code) = match &e {
            Error::Denied(_) => (StatusCode::FORBIDDEN, "denied"),
            Error::InvalidAction(_) | Error::Config(_) | Error::Json(_) => {
                (StatusCode::BAD_REQUEST, "invalid_request")
            }
            Error::Unsupported(_) => (StatusCode::NOT_IMPLEMENTED, "unsupported"),
            Error::Stopped => (StatusCode::CONFLICT, "stopped"),
            _ => (StatusCode::INTERNAL_SERVER_ERROR, "internal"),
        };
        Self::new(status, code, e.to_string())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = ApiErrorBody {
            error: ApiErrorDetail {
                code: self.code.into(),
                message: self.message,
            },
        };
        (self.status, Json(body)).into_response()
    }
}

type ApiResult<T> = Result<T, ApiError>;

// ---------------------------------------------------------------- auth

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn presented_token(h: &HeaderMap) -> Option<String> {
    if let Some(v) = h.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) {
        if let Some(t) = v
            .strip_prefix("Bearer ")
            .or_else(|| v.strip_prefix("bearer "))
        {
            return Some(t.trim().to_string());
        }
    }
    h.get("x-api-key")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string())
}

async fn guard(State(st): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    if let Some(hosts) = &st.allowed_hosts {
        let host = req
            .headers()
            .get(header::HOST)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if !hosts.iter().any(|h| h.eq_ignore_ascii_case(host)) {
            return ApiError::new(StatusCode::FORBIDDEN, "bad_host", "unexpected Host header")
                .into_response();
        }
    }
    let path = req.uri().path();
    if path == "/healthz" || path == "/openapi.json" {
        return next.run(req).await;
    }
    match presented_token(req.headers()) {
        Some(t) if constant_time_eq(t.as_bytes(), st.token.as_bytes()) => next.run(req).await,
        _ => ApiError::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "missing or invalid token",
        )
        .into_response(),
    }
}

// ---------------------------------------------------------------- router

pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route(
            "/healthz",
            get(|| async { Json(serde_json::json!({"status": "ok"})) }),
        )
        .route("/openapi.json", get(|| async { Json(openapi::spec()) }))
        .route("/v1/models", get(models))
        .route("/v1/config", get(config))
        .route("/v1/screen", get(screen))
        .route("/v1/screen/info", get(screen_info))
        .route("/v1/monitors", get(list_monitors))
        .route("/v1/actions", post(action))
        .route("/v1/actions/batch", post(batch))
        .route("/v1/windows", get(windows))
        .route("/v1/clipboard", get(clipboard_get).put(clipboard_put))
        .route("/v1/overlay", post(overlay_draw).delete(overlay_clear))
        .route("/v1/overlay/{id}", delete(overlay_remove))
        .route("/v1/sessions", get(list_sessions).post(create_session))
        .route("/v1/sessions/{id}", get(get_session).delete(delete_session))
        .route("/v1/sessions/{id}/messages", post(send_message))
        .route("/v1/sessions/{id}/stop", post(stop_session))
        .route("/v1/sessions/{id}/pause", post(pause_session))
        .route("/v1/sessions/{id}/resume", post(resume_session))
        .route("/v1/sessions/{id}/audio", post(session_audio))
        .route("/v1/sessions/{id}/events", get(session_events))
        .route("/v1/sessions/{id}/ws", get(session_ws))
        .layer(DefaultBodyLimit::max(8 * 1024 * 1024))
        .layer(middleware::from_fn_with_state(state.clone(), guard))
        .with_state(state)
}

/// Bind and serve until the future is dropped. Returns the bound address via `on_bound`.
pub async fn serve(
    state: Arc<AppState>,
    addr: SocketAddr,
    on_bound: impl FnOnce(SocketAddr),
) -> Result<(), Error> {
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let local = listener.local_addr()?;
    on_bound(local);
    let app = router(state);
    axum::serve(listener, app).await?;
    Ok(())
}

/// `Host` header values that are legitimate for a loopback bind on `addr`.
pub fn loopback_hosts(addr: SocketAddr) -> Vec<String> {
    let p = addr.port();
    vec![
        format!("127.0.0.1:{p}"),
        format!("localhost:{p}"),
        format!("[::1]:{p}"),
        "127.0.0.1".into(),
        "localhost".into(),
    ]
}

// ---------------------------------------------------------------- handlers: info

async fn models(State(st): State<Arc<AppState>>) -> Json<ModelInfo> {
    Json(ModelInfo {
        provider: st.provider_name.clone(),
        model: st.model_name.clone(),
    })
}

async fn config(State(st): State<Arc<AppState>>) -> ApiResult<Json<serde_json::Value>> {
    let mut c = st.agent.config().clone();
    c.provider.api_key = None;
    c.server.token = None;
    Ok(Json(serde_json::to_value(c).map_err(Error::from)?))
}

// ---------------------------------------------------------------- handlers: direct control

#[derive(Deserialize)]
struct ScreenQuery {
    region: Option<String>,
    format: Option<String>,
    max_side: Option<u32>,
    quality: Option<u8>,
    /// A monitor number (from 1), `primary`, `pointer` or `all`. With it, `region` is relative to that monitor.
    monitor: Option<String>,
}

fn parse_region(s: &str) -> Result<Rect, Error> {
    let p: Vec<i64> = s
        .split(',')
        .map(|v| v.trim().parse::<i64>())
        .collect::<Result<_, _>>()
        .map_err(|_| Error::InvalidAction("region must be x,y,width,height".into()))?;
    if p.len() != 4 || p[2] <= 0 || p[3] <= 0 {
        return Err(Error::InvalidAction(
            "region must be x,y,width,height with positive size".into(),
        ));
    }
    Ok(Rect::new(
        p[0] as i32,
        p[1] as i32,
        p[2] as u32,
        p[3] as u32,
    ))
}

async fn screen(
    State(st): State<Arc<AppState>>,
    Query(q): Query<ScreenQuery>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let region = q.region.as_deref().map(parse_region).transpose()?;
    let jpeg = matches!(q.format.as_deref(), Some("jpeg" | "jpg"));
    if let Some(f) = q.format.as_deref() {
        if !matches!(f, "png" | "jpeg" | "jpg") {
            return Err(Error::InvalidAction("format must be png or jpeg".into()).into());
        }
    }
    let ex = st.strict.clone();
    let (max_side, quality) = (q.max_side.unwrap_or(0), q.quality.unwrap_or(80));
    // Resolve `monitor` to a desktop rectangle; a `region` is then relative to that monitor.
    let monitor_rect = match q.monitor.as_deref() {
        None => None,
        Some(m) => {
            let choice: MonitorChoice = m.parse().map_err(Error::InvalidAction)?;
            let p = st.platform.clone();
            let (mons, pointer) =
                tokio::task::spawn_blocking(move || (p.monitors(), p.cursor_position().ok()))
                    .await
                    .map_err(|e| Error::Other(e.to_string()))?;
            let mons = mons?;
            if let MonitorChoice::Index(i) = choice {
                if !mons.iter().any(|x| x.index == i) {
                    return Err(Error::InvalidAction(format!(
                        "there is no monitor {}; monitors: {}",
                        i + 1,
                        monitors::describe(&mons)
                    ))
                    .into());
                }
            }
            Some(match monitors::resolve(choice, &mons, pointer) {
                Some(i) => mons
                    .iter()
                    .find(|x| x.index == i)
                    .map(|x| x.rect)
                    .unwrap_or_default(),
                None => monitors::bounding(&mons),
            })
        }
    };
    let region = match (monitor_rect, region) {
        (Some(m), Some(r)) => Some(Rect::new(m.x + r.x, m.y + r.y, r.width, r.height)),
        (Some(m), None) => Some(m),
        (None, r) => r,
    };
    let _g = st.direct_lock.lock().await;
    let img: EncodedImage = tokio::task::spawn_blocking(move || {
        let f = ex.capture(region)?.downscale(max_side);
        if jpeg {
            f.to_jpeg(quality)
        } else {
            f.to_png()
        }
    })
    .await
    .map_err(|e| Error::Other(e.to_string()))??;
    let wants_json = headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|a| a.contains("application/json"));
    if wants_json {
        return Ok(Json(img).into_response());
    }
    let bytes = img.bytes()?;
    Ok(Response::builder()
        .header(header::CONTENT_TYPE, img.mime)
        .header("x-image-width", img.width)
        .header("x-image-height", img.height)
        .header(
            "x-image-origin",
            format!(
                "{},{}",
                region.map_or(0, |r| r.x),
                region.map_or(0, |r| r.y)
            ),
        )
        .body(Body::from(bytes))
        .unwrap())
}

async fn list_monitors(
    State(st): State<Arc<AppState>>,
) -> ApiResult<Json<Vec<ghostwright_core::monitors::MonitorInfo>>> {
    let p = st.platform.clone();
    let m = tokio::task::spawn_blocking(move || p.monitors())
        .await
        .map_err(|e| Error::Other(e.to_string()))??;
    Ok(Json(m))
}

async fn screen_info(
    State(st): State<Arc<AppState>>,
) -> ApiResult<Json<ghostwright_core::ScreenInfo>> {
    let p = st.platform.clone();
    let info = tokio::task::spawn_blocking(move || p.screen_info())
        .await
        .map_err(|e| Error::Other(e.to_string()))??;
    Ok(Json(info))
}

async fn run_action(
    st: &AppState,
    action: Action,
    confirm: bool,
) -> Result<ghostwright_core::ActionOutcome, Error> {
    let ex = if confirm {
        st.confirming.clone()
    } else {
        st.strict.clone()
    };
    let _g = st.direct_lock.lock().await;
    tokio::task::spawn_blocking(move || ex.execute(&action))
        .await
        .map_err(|e| Error::Other(e.to_string()))?
}

async fn action(
    State(st): State<Arc<AppState>>,
    Json(req): Json<ActionRequest>,
) -> ApiResult<Json<ActionResult>> {
    let outcome = run_action(&st, req.action, req.confirm).await?;
    Ok(Json(ActionResult { outcome }))
}

async fn batch(
    State(st): State<Arc<AppState>>,
    Json(req): Json<BatchActionRequest>,
) -> ApiResult<Json<BatchActionResponse>> {
    let mut results = vec![];
    for a in req.actions {
        match run_action(&st, a.clone(), req.confirm).await {
            Ok(o) => results.push(BatchItem {
                action: a,
                ok: o.ok,
                outcome: Some(o),
                error: None,
            }),
            Err(e) => {
                results.push(BatchItem {
                    action: a,
                    ok: false,
                    outcome: None,
                    error: Some(e.to_string()),
                });
                if req.stop_on_error {
                    break;
                }
            }
        }
    }
    Ok(Json(BatchActionResponse { results }))
}

async fn windows(
    State(st): State<Arc<AppState>>,
) -> ApiResult<Json<Vec<ghostwright_core::platform::WindowInfo>>> {
    let p = st.platform.clone();
    Ok(Json(
        tokio::task::spawn_blocking(move || p.list_windows())
            .await
            .map_err(|e| Error::Other(e.to_string()))??,
    ))
}

async fn clipboard_get(State(st): State<Arc<AppState>>) -> ApiResult<Json<ClipboardBody>> {
    let p = st.platform.clone();
    let text = tokio::task::spawn_blocking(move || p.clipboard_get())
        .await
        .map_err(|e| Error::Other(e.to_string()))??;
    Ok(Json(ClipboardBody { text }))
}

async fn clipboard_put(
    State(st): State<Arc<AppState>>,
    Json(b): Json<ClipboardBody>,
) -> ApiResult<StatusCode> {
    run_action(&st, Action::ClipboardSet { text: b.text }, false).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn overlay_draw(
    State(st): State<Arc<AppState>>,
    Json(r): Json<OverlayRequest>,
) -> ApiResult<Json<OverlayResponse>> {
    Ok(Json(OverlayResponse {
        id: st.overlay.draw(r.item)?,
    }))
}

async fn overlay_clear(State(st): State<Arc<AppState>>) -> ApiResult<StatusCode> {
    st.overlay.clear()?;
    Ok(StatusCode::NO_CONTENT)
}

async fn overlay_remove(
    State(st): State<Arc<AppState>>,
    Path(id): Path<u64>,
) -> ApiResult<StatusCode> {
    st.overlay.remove(id)?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------- handlers: sessions

fn info(s: &Session) -> SessionInfo {
    let r = s.result();
    SessionInfo {
        id: s.id(),
        task: s.task().to_string(),
        state: s.state(),
        summary: r.as_ref().and_then(|r| r.summary.clone()),
        error: r.and_then(|r| r.error),
        events: s.events().len(),
    }
}

async fn create_session(
    State(st): State<Arc<AppState>>,
    Json(req): Json<CreateSessionRequest>,
) -> ApiResult<(StatusCode, Json<SessionInfo>)> {
    if req.task.trim().is_empty() {
        return Err(Error::InvalidAction("task must not be empty".into()).into());
    }
    let s = st.agent.start(
        req.task,
        StartOptions {
            emit_frames: req.emit_frames,
            speed: req.speed,
            mouse_speed: req.mouse_speed,
            max_steps: req.max_steps,
            mode: req.mode,
            ..Default::default()
        },
    );
    st.sessions.lock().unwrap().insert(s.id(), s.clone());
    Ok((StatusCode::CREATED, Json(info(&s))))
}

async fn list_sessions(State(st): State<Arc<AppState>>) -> Json<Vec<SessionInfo>> {
    let mut v: Vec<SessionInfo> = st.sessions.lock().unwrap().values().map(info).collect();
    v.sort_by_key(|s| s.id);
    Json(v)
}

async fn get_session(
    State(st): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<SessionInfo>> {
    Ok(Json(info(&st.session(id)?)))
}

async fn delete_session(
    State(st): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    let s = st.session(id)?;
    s.stop("deleted via API");
    st.sessions.lock().unwrap().remove(&id);
    Ok(StatusCode::NO_CONTENT)
}

async fn send_message(
    State(st): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Json(m): Json<MessageRequest>,
) -> ApiResult<StatusCode> {
    let s = st.session(id)?;
    if s.state().is_terminal() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "session_ended",
            "session has already ended",
        ));
    }
    s.send_message(m.text);
    Ok(StatusCode::ACCEPTED)
}

async fn stop_session(
    State(st): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    st.session(id)?.stop("stopped via API");
    Ok(StatusCode::ACCEPTED)
}

async fn pause_session(
    State(st): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    st.session(id)?.pause();
    Ok(StatusCode::ACCEPTED)
}

async fn resume_session(
    State(st): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    st.session(id)?.resume();
    Ok(StatusCode::ACCEPTED)
}

#[derive(Deserialize)]
struct AudioQuery {
    /// Sample rate for raw s16le bodies (default 16000).
    rate: Option<u32>,
}

/// One spoken utterance (WAV, or raw little-endian 16-bit mono PCM) for a running session:
/// it is transcribed, then applied as a steering message or a voice command ("stop", "pause", "resume").
async fn session_audio(
    State(st): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Query(q): Query<AudioQuery>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<Json<AudioResponse>> {
    let session = st.session(id)?;
    let stt = st.stt.get().cloned().ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            "stt_not_configured",
            "no speech-to-text backend is configured",
        )
    })?;
    if session.state().is_terminal() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "session_ended",
            "session has already ended",
        ));
    }
    let is_wav = body.starts_with(b"RIFF")
        || headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|c| c.contains("wav"));
    let pcm = if is_wav {
        Pcm::from_wav(&body)?
    } else {
        Pcm::from_s16le(q.rate.unwrap_or(16_000), &body)
    };
    if pcm.samples.is_empty() {
        return Err(Error::InvalidAction("empty audio".into()).into());
    }
    let text = stt.transcribe(&pcm).await?;
    let action = if is_noise(&text) {
        "ignored"
    } else if let Some(cmd) = parse_command(&text) {
        match cmd {
            VoiceCommand::Stop => session.stop("stopped by voice"),
            VoiceCommand::Pause => session.pause(),
            VoiceCommand::Resume => session.resume(),
        }
        match cmd {
            VoiceCommand::Stop => "stop",
            VoiceCommand::Pause => "pause",
            VoiceCommand::Resume => "resume",
        }
    } else {
        session.send_message(text.clone());
        "message"
    };
    Ok(Json(AudioResponse {
        text,
        action: action.into(),
    }))
}

fn is_terminal(ev: &Event) -> bool {
    matches!(ev, Event::State { state } if state.is_terminal())
}

/// Backlog followed by live events; ends right after the terminal state event.
pub fn event_stream(s: &Session) -> BoxStream<'static, Event> {
    let (backlog, rx) = s.subscribe();
    let done = backlog.iter().any(is_terminal);
    let state = (std::collections::VecDeque::from(backlog), rx, done);
    stream::unfold(state, |(mut q, mut rx, mut done)| async move {
        loop {
            if let Some(ev) = q.pop_front() {
                return Some((ev, (q, rx, done)));
            }
            if done {
                return None;
            }
            match rx.recv().await {
                Ok(ev) => {
                    if is_terminal(&ev) {
                        done = true;
                    }
                    return Some((ev, (q, rx, done)));
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => return None,
            }
        }
    })
    .boxed()
}

async fn session_events(
    State(st): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Sse<impl Stream<Item = Result<SseFrame, Infallible>>>> {
    let s = st.session(id)?;
    let events = event_stream(&s).map(|ev| {
        let name = serde_json::to_value(&ev)
            .ok()
            .and_then(|v| v["type"].as_str().map(str::to_string))
            .unwrap_or_else(|| "event".into());
        Ok(SseFrame::default()
            .event(name)
            .data(serde_json::to_string(&ev).unwrap_or_default()))
    });
    Ok(Sse::new(events).keep_alive(KeepAlive::default()))
}

async fn session_ws(
    State(st): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    ws: WebSocketUpgrade,
) -> ApiResult<Response> {
    let s = st.session(id)?;
    Ok(ws.on_upgrade(move |socket| ws_loop(socket, s)))
}

async fn ws_loop(mut socket: WebSocket, session: Session) {
    let mut events = event_stream(&session);
    loop {
        tokio::select! {
            ev = events.next() => match ev {
                Some(ev) => {
                    let Ok(text) = serde_json::to_string(&ev) else { continue };
                    if socket.send(WsMessage::Text(text.into())).await.is_err() {
                        break;
                    }
                }
                None => {
                    let _ = socket.send(WsMessage::Close(None)).await;
                    break;
                }
            },
            msg = socket.recv() => match msg {
                Some(Ok(WsMessage::Text(t))) => match serde_json::from_str::<ClientMessage>(&t) {
                    Ok(ClientMessage::Message { text }) => session.send_message(text),
                    Ok(ClientMessage::Pause) => session.pause(),
                    Ok(ClientMessage::Resume) => session.resume(),
                    Ok(ClientMessage::Stop { reason }) => session.stop(reason.unwrap_or_else(|| "stopped via websocket".into())),
                    Err(e) => {
                        let body = serde_json::json!({"type": "error", "message": format!("bad client message: {e}")});
                        if socket.send(WsMessage::Text(body.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                },
                Some(Ok(WsMessage::Close(_))) | None | Some(Err(_)) => break,
                Some(Ok(_)) => {}
            },
        }
    }
}

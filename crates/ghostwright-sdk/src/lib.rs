//! Typed client for the Ghostwright HTTP API.
//!
//! ```no_run
//! # async fn demo() -> Result<(), ghostwright_sdk::Error> {
//! use ghostwright_sdk::Client;
//! let c = Client::new("http://127.0.0.1:7777", "my-token");
//! let s = c.create_session("open the calculator").await?;
//! let mut events = c.events(s.id).await?;
//! # Ok(()) }
//! ```

use bytes::Bytes;
use futures::stream::{BoxStream, Stream, StreamExt};
use futures::SinkExt;
use ghostwright_core::action::{Action, ActionOutcome};
use ghostwright_core::api::*;
use ghostwright_core::event::Event;
use ghostwright_core::frame::EncodedImage;
use ghostwright_core::geometry::{Rect, ScreenInfo};
use ghostwright_core::overlay::OverlayItem;
use ghostwright_core::platform::WindowInfo;
use ghostwright_core::sse::SseParser;
use reqwest::{Method, RequestBuilder, Response};
use serde::de::DeserializeOwned;
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),
    /// The server answered with an error status.
    #[error("{status}: {code}: {message}")]
    Api {
        status: u16,
        code: String,
        message: String,
    },
    #[error("websocket error: {0}")]
    WebSocket(String),
    #[error("invalid response: {0}")]
    Decode(String),
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    base: String,
    token: String,
}

impl Client {
    pub fn new(base_url: impl Into<String>, token: impl Into<String>) -> Self {
        Self {
            http: reqwest::Client::new(),
            base: base_url.into().trim_end_matches('/').to_string(),
            token: token.into(),
        }
    }

    /// The server address this client talks to (without scheme).
    pub fn base_url(&self) -> &str {
        self.base
            .trim_start_matches("http://")
            .trim_start_matches("https://")
    }

    fn req(&self, m: Method, path: &str) -> RequestBuilder {
        self.http
            .request(m, format!("{}{path}", self.base))
            .bearer_auth(&self.token)
    }

    async fn check(resp: Response) -> Result<Response> {
        if resp.status().is_success() {
            return Ok(resp);
        }
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        match serde_json::from_str::<ApiErrorBody>(&text) {
            Ok(b) => Err(Error::Api {
                status,
                code: b.error.code,
                message: b.error.message,
            }),
            Err(_) => Err(Error::Api {
                status,
                code: "unknown".into(),
                message: text,
            }),
        }
    }

    async fn json<T: DeserializeOwned>(&self, rb: RequestBuilder) -> Result<T> {
        let resp = Self::check(rb.send().await?).await?;
        resp.json().await.map_err(|e| Error::Decode(e.to_string()))
    }

    async fn unit(&self, rb: RequestBuilder) -> Result<()> {
        Self::check(rb.send().await?).await.map(|_| ())
    }

    // ---- service
    pub async fn health(&self) -> Result<bool> {
        let r = self
            .http
            .get(format!("{}/healthz", self.base))
            .send()
            .await?;
        Ok(r.status().is_success())
    }

    pub async fn openapi(&self) -> Result<serde_json::Value> {
        let r = self
            .http
            .get(format!("{}/openapi.json", self.base))
            .send()
            .await?;
        Self::check(r)
            .await?
            .json()
            .await
            .map_err(|e| Error::Decode(e.to_string()))
    }

    pub async fn models(&self) -> Result<ModelInfo> {
        self.json(self.req(Method::GET, "/v1/models")).await
    }

    pub async fn config(&self) -> Result<serde_json::Value> {
        self.json(self.req(Method::GET, "/v1/config")).await
    }

    // ---- direct control
    pub async fn screen_info(&self) -> Result<ScreenInfo> {
        self.json(self.req(Method::GET, "/v1/screen/info")).await
    }

    /// Screenshot as encoded image bytes (`png` or `jpeg`).
    pub async fn screenshot(&self, region: Option<Rect>, jpeg: bool) -> Result<EncodedImage> {
        let mut q = vec![(
            "format",
            if jpeg {
                "jpeg".to_string()
            } else {
                "png".to_string()
            },
        )];
        if let Some(r) = region {
            q.push((
                "region",
                format!("{},{},{},{}", r.x, r.y, r.width, r.height),
            ));
        }
        self.json(
            self.req(Method::GET, "/v1/screen")
                .query(&q)
                .header("accept", "application/json"),
        )
        .await
    }

    /// The connected monitors, left to right.
    pub async fn monitors(&self) -> Result<Vec<ghostwright_core::monitors::MonitorInfo>> {
        self.json(self.req(Method::GET, "/v1/monitors")).await
    }

    /// Screenshot of one monitor (`"2"`, `"primary"`, `"pointer"` or `"all"`); a region is relative to it.
    pub async fn screenshot_monitor(
        &self,
        monitor: &str,
        region: Option<Rect>,
        jpeg: bool,
    ) -> Result<EncodedImage> {
        let mut q = vec![
            ("format", if jpeg { "jpeg" } else { "png" }.to_string()),
            ("monitor", monitor.to_string()),
        ];
        if let Some(r) = region {
            q.push((
                "region",
                format!("{},{},{},{}", r.x, r.y, r.width, r.height),
            ));
        }
        self.json(
            self.req(Method::GET, "/v1/screen")
                .query(&q)
                .header("accept", "application/json"),
        )
        .await
    }

    pub async fn action(&self, action: Action) -> Result<ActionOutcome> {
        self.action_confirmed(action, false).await
    }

    /// Run an action, pre-approving anything the safety policy would ask about.
    pub async fn action_confirmed(&self, action: Action, confirm: bool) -> Result<ActionOutcome> {
        let r: ActionResult = self
            .json(
                self.req(Method::POST, "/v1/actions")
                    .json(&ActionRequest { action, confirm }),
            )
            .await?;
        Ok(r.outcome)
    }

    pub async fn batch(&self, actions: Vec<Action>, stop_on_error: bool) -> Result<Vec<BatchItem>> {
        let r: BatchActionResponse = self
            .json(
                self.req(Method::POST, "/v1/actions/batch")
                    .json(&BatchActionRequest {
                        actions,
                        confirm: false,
                        stop_on_error,
                    }),
            )
            .await?;
        Ok(r.results)
    }

    pub async fn windows(&self) -> Result<Vec<WindowInfo>> {
        self.json(self.req(Method::GET, "/v1/windows")).await
    }

    pub async fn clipboard(&self) -> Result<String> {
        let b: ClipboardBody = self.json(self.req(Method::GET, "/v1/clipboard")).await?;
        Ok(b.text)
    }

    pub async fn set_clipboard(&self, text: impl Into<String>) -> Result<()> {
        self.unit(
            self.req(Method::PUT, "/v1/clipboard")
                .json(&ClipboardBody { text: text.into() }),
        )
        .await
    }

    pub async fn draw_overlay(&self, item: OverlayItem) -> Result<u64> {
        let r: OverlayResponse = self
            .json(
                self.req(Method::POST, "/v1/overlay")
                    .json(&OverlayRequest { item }),
            )
            .await?;
        Ok(r.id)
    }

    pub async fn remove_overlay(&self, id: u64) -> Result<()> {
        self.unit(self.req(Method::DELETE, &format!("/v1/overlay/{id}")))
            .await
    }

    pub async fn clear_overlay(&self) -> Result<()> {
        self.unit(self.req(Method::DELETE, "/v1/overlay")).await
    }

    // ---- sessions
    pub async fn create_session(&self, task: impl Into<String>) -> Result<SessionInfo> {
        self.create_session_with(CreateSessionRequest {
            task: task.into(),
            ..Default::default()
        })
        .await
    }

    pub async fn create_session_with(&self, req: CreateSessionRequest) -> Result<SessionInfo> {
        self.json(self.req(Method::POST, "/v1/sessions").json(&req))
            .await
    }

    pub async fn sessions(&self) -> Result<Vec<SessionInfo>> {
        self.json(self.req(Method::GET, "/v1/sessions")).await
    }

    pub async fn session(&self, id: Uuid) -> Result<SessionInfo> {
        self.json(self.req(Method::GET, &format!("/v1/sessions/{id}")))
            .await
    }

    pub async fn send_message(&self, id: Uuid, text: impl Into<String>) -> Result<()> {
        self.unit(
            self.req(Method::POST, &format!("/v1/sessions/{id}/messages"))
                .json(&MessageRequest { text: text.into() }),
        )
        .await
    }

    /// Send one utterance (16-bit mono PCM) to a session; the server transcribes it and
    /// applies it as steering or a voice command.
    pub async fn send_audio(
        &self,
        id: Uuid,
        pcm: &ghostwright_core::audio::Pcm,
    ) -> Result<AudioResponse> {
        self.json(
            self.req(Method::POST, &format!("/v1/sessions/{id}/audio"))
                .header("content-type", "audio/wav")
                .body(pcm.to_wav()),
        )
        .await
    }

    pub async fn stop(&self, id: Uuid) -> Result<()> {
        self.unit(self.req(Method::POST, &format!("/v1/sessions/{id}/stop")))
            .await
    }

    pub async fn pause(&self, id: Uuid) -> Result<()> {
        self.unit(self.req(Method::POST, &format!("/v1/sessions/{id}/pause")))
            .await
    }

    pub async fn resume(&self, id: Uuid) -> Result<()> {
        self.unit(self.req(Method::POST, &format!("/v1/sessions/{id}/resume")))
            .await
    }

    pub async fn delete_session(&self, id: Uuid) -> Result<()> {
        self.unit(self.req(Method::DELETE, &format!("/v1/sessions/{id}")))
            .await
    }

    /// Server-sent events: backlog first, then live; the stream ends with the session.
    pub async fn events(&self, id: Uuid) -> Result<BoxStream<'static, Result<Event>>> {
        let resp = Self::check(
            self.req(Method::GET, &format!("/v1/sessions/{id}/events"))
                .send()
                .await?,
        )
        .await?;
        Ok(sse_events(resp.bytes_stream()))
    }

    /// Wait for the session to end, returning its final info.
    pub async fn wait(&self, id: Uuid) -> Result<SessionInfo> {
        let mut ev = self.events(id).await?;
        while let Some(e) = ev.next().await {
            e?;
        }
        self.session(id).await
    }

    /// Bidirectional WebSocket: events arrive on the stream, control messages go to the sink.
    pub async fn socket(&self, id: Uuid) -> Result<SessionSocket> {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let url = format!(
            "{}/v1/sessions/{id}/ws",
            self.base.replacen("http", "ws", 1)
        );
        let mut req = url
            .into_client_request()
            .map_err(|e| Error::WebSocket(e.to_string()))?;
        req.headers_mut().insert(
            "authorization",
            format!("Bearer {}", self.token)
                .parse()
                .map_err(|_| Error::WebSocket("bad token".into()))?,
        );
        let (ws, _) = tokio_tungstenite::connect_async(req)
            .await
            .map_err(|e| Error::WebSocket(e.to_string()))?;
        let (tx, rx) = ws.split();
        let events = rx
            .filter_map(|m| async move {
                match m {
                    Ok(m) => m.into_text().ok().filter(|t| !t.is_empty()).map(|t| {
                        serde_json::from_str::<Event>(&t)
                            .map_err(|e| Error::Decode(format!("{e}: {t}")))
                    }),
                    Err(e) => Some(Err(Error::WebSocket(e.to_string()))),
                }
            })
            .boxed();
        Ok(SessionSocket {
            tx: Box::pin(tx),
            events,
        })
    }
}

type WsSink = std::pin::Pin<
    Box<
        dyn futures::Sink<
                tokio_tungstenite::tungstenite::Message,
                Error = tokio_tungstenite::tungstenite::Error,
            > + Send,
    >,
>;

pub struct SessionSocket {
    tx: WsSink,
    pub events: BoxStream<'static, Result<Event>>,
}

impl SessionSocket {
    pub async fn send(&mut self, msg: ClientMessage) -> Result<()> {
        let text = serde_json::to_string(&msg).map_err(|e| Error::Decode(e.to_string()))?;
        self.tx
            .send(tokio_tungstenite::tungstenite::Message::Text(text.into()))
            .await
            .map_err(|e| Error::WebSocket(e.to_string()))
    }
}

fn sse_events<S>(bytes: S) -> BoxStream<'static, Result<Event>>
where
    S: Stream<Item = std::result::Result<Bytes, reqwest::Error>> + Send + 'static,
{
    let mut parser = SseParser::default();
    bytes
        .flat_map(move |chunk| {
            let items: Vec<Result<Event>> = match chunk {
                Ok(b) => parser
                    .feed(&b)
                    .into_iter()
                    .filter(|e| !e.data.is_empty())
                    .map(|e| {
                        serde_json::from_str::<Event>(&e.data)
                            .map_err(|err| Error::Decode(err.to_string()))
                    })
                    .collect(),
                Err(e) => vec![Err(Error::Http(e))],
            };
            futures::stream::iter(items)
        })
        .boxed()
}

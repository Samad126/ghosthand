//! Speech-to-text backends.

use crate::local::{Loader, LocalStt};
use crate::models;
use async_trait::async_trait;
use base64::{engine::general_purpose::STANDARD, Engine};
use ghostwright_core::audio::{Pcm, Stt};
use ghostwright_core::config::{SttKind, VoiceConfig};
use ghostwright_core::{Error, Result};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(60))
        .build()
        .expect("reqwest client")
}

/// A client for local-only mode: never follows a redirect, ignores proxy settings (including the
/// environment's), so audio cannot be sent anywhere but the address that was checked.
pub(crate) fn local_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(60))
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()
        .expect("reqwest client")
}

/// Local-only mode accepts only an `http(s)` URL whose host is a literal loopback IP address
/// (`127.0.0.1`, `[::1]`), without credentials. Host *names* are refused, even `localhost`:
/// resolving a name is one more place for the audio to be sent astray.
pub fn require_loopback(url: &str, what: &str) -> Result<()> {
    let bad = |why: &str| {
        Error::Config(format!(
            "voice.local_only: {what} must be a server on 127.0.0.1 or [::1] ({why}): {url}"
        ))
    };
    let u = reqwest::Url::parse(url).map_err(|_| bad("not a valid URL"))?;
    if !matches!(u.scheme(), "http" | "https") {
        return Err(bad("only http and https"));
    }
    if !u.username().is_empty() || u.password().is_some() {
        return Err(bad("no credentials in the URL"));
    }
    let host = u.host_str().unwrap_or("").trim_matches(['[', ']']);
    match host.parse::<std::net::IpAddr>() {
        Ok(ip) if ip.is_loopback() => Ok(()),
        Ok(_) => Err(bad("that address is not loopback")),
        Err(_) => Err(bad("use the IP address, not a host name")),
    }
}

async fn read(resp: reqwest::Response, who: &str) -> Result<Value> {
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| Error::model(format!("{who}: {e}")))?;
    if !status.is_success() {
        let t: String = text.chars().take(400).collect();
        return Err(Error::model(format!("{who} returned {status}: {t}")));
    }
    serde_json::from_str(&text).map_err(|e| Error::model(format!("{who}: bad response: {e}")))
}

/// Ports where a local Whisper-compatible server is commonly found: whisper.cpp's `whisper-server`
/// (8178 in its examples, 8080 by default), and faster-whisper / Speaches style servers (8000).
pub const LOCAL_STT_PORTS: [u16; 4] = [8178, 8080, 8000, 9000];

/// Ask one loopback port whether it answers the OpenAI transcription API: send 0.1 s of silence
/// and expect `200` with a JSON body that has a `text` field. (A bare TCP connect would also
/// match any web server that happens to use the port.) Blocking, with short timeouts.
fn probe_local(port: u16) -> bool {
    use std::io::{Read, Write};
    use std::net::{Ipv4Addr, SocketAddr, TcpStream};
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let Ok(mut s) = TcpStream::connect_timeout(&addr, Duration::from_millis(300)) else {
        return false;
    };
    let _ = s.set_read_timeout(Some(Duration::from_secs(4)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(2)));
    let wav = Pcm::new(16_000, vec![0; 1600]).to_wav();
    let boundary = "ghostwrightprobe7f3a";
    let mut body: Vec<u8> = vec![];
    let field = |name: &str, value: &str| {
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
        )
    };
    body.extend(field("model", "whisper-1").into_bytes());
    body.extend(field("response_format", "json").into_bytes());
    body.extend(
        format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.wav\"\r\nContent-Type: audio/wav\r\n\r\n")
            .into_bytes(),
    );
    body.extend(&wav);
    body.extend(format!("\r\n--{boundary}--\r\n").into_bytes());
    let head = format!(
        "POST /v1/audio/transcriptions HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: multipart/form-data; boundary={boundary}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    if s.write_all(head.as_bytes()).is_err() || s.write_all(&body).is_err() {
        return false;
    }
    let mut reply = vec![];
    let _ = s.take(64 * 1024).read_to_end(&mut reply);
    let text = String::from_utf8_lossy(&reply);
    let ok_status = text.lines().next().is_some_and(|l| l.contains(" 200"));
    ok_status && text.contains("\"text\"")
}

/// The base URL (`http://127.0.0.1:PORT/v1`) of the first of `ports` that answers like a
/// Whisper-compatible server, if any. The ports are probed in parallel.
pub fn detect_local_stt(ports: &[u16]) -> Option<String> {
    let found: Vec<bool> = std::thread::scope(|sc| {
        let handles: Vec<_> = ports
            .iter()
            .map(|p| sc.spawn(move || probe_local(*p)))
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap_or(false))
            .collect()
    });
    ports
        .iter()
        .zip(found)
        .find_map(|(p, ok)| ok.then(|| format!("http://127.0.0.1:{p}/v1")))
}

/// OpenAI-compatible `POST {base}/audio/transcriptions`.
pub struct OpenAiStt {
    local: bool,
    client: reqwest::Client,
    base_url: String,
    api_key: Option<String>,
    model: String,
    language: Option<String>,
}

impl OpenAiStt {
    pub fn new(
        base_url: impl Into<String>,
        api_key: Option<String>,
        model: impl Into<String>,
        language: Option<String>,
    ) -> Self {
        Self {
            local: false,
            client: client(),
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key,
            model: model.into(),
            language,
        }
    }
}

impl OpenAiStt {
    /// Local-only: a transcription server on a loopback IP. No key is sent, no redirect followed,
    /// no proxy used.
    pub fn local(
        base_url: impl Into<String>,
        model: impl Into<String>,
        language: Option<String>,
    ) -> Result<Self> {
        let base_url = base_url.into();
        require_loopback(&base_url, "the speech-to-text server (voice.base_url)")?;
        Ok(Self {
            local: true,
            client: local_client(),
            base_url: base_url.trim_end_matches('/').to_string(),
            api_key: None,
            model: model.into(),
            language,
        })
    }
}

#[async_trait]
impl Stt for OpenAiStt {
    fn name(&self) -> &str {
        if self.local {
            "local-stt"
        } else {
            "openai-stt"
        }
    }
    async fn transcribe(&self, pcm: &Pcm) -> Result<String> {
        let file = reqwest::multipart::Part::bytes(pcm.to_wav())
            .file_name("audio.wav")
            .mime_str("audio/wav")
            .map_err(|e| Error::model(e.to_string()))?;
        let mut form = reqwest::multipart::Form::new()
            .part("file", file)
            .text("model", self.model.clone())
            .text("response_format", "json");
        if let Some(l) = &self.language {
            form = form.text("language", l.clone());
        }
        let mut rb = self
            .client
            .post(format!("{}/audio/transcriptions", self.base_url))
            .multipart(form);
        if let Some(k) = &self.api_key {
            rb = rb.bearer_auth(k);
        }
        let resp = rb
            .send()
            .await
            .map_err(|e| Error::model(format!("stt request failed: {e}")))?;
        let v = read(resp, "stt").await?;
        Ok(v["text"].as_str().unwrap_or("").trim().to_string())
    }
}

/// Gemini audio understanding used as a transcriber.
pub struct GeminiStt {
    client: reqwest::Client,
    base_url: String,
    api_key: String,
    model: String,
    language: Option<String>,
}

impl GeminiStt {
    pub fn new(
        base_url: impl Into<String>,
        api_key: impl Into<String>,
        model: impl Into<String>,
        language: Option<String>,
    ) -> Self {
        Self {
            client: client(),
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key: api_key.into(),
            model: model.into(),
            language,
        }
    }
}

#[async_trait]
impl Stt for GeminiStt {
    fn name(&self) -> &str {
        "gemini-stt"
    }
    async fn transcribe(&self, pcm: &Pcm) -> Result<String> {
        let lang = self
            .language
            .as_deref()
            .map(|l| format!(" The language is {l}."))
            .unwrap_or_default();
        let body = json!({"contents": [{"parts": [
            {"text": format!("Transcribe this audio verbatim. Output only the spoken words, nothing else. If there is no speech, output nothing.{lang}")},
            {"inlineData": {"mimeType": "audio/wav", "data": STANDARD.encode(pcm.to_wav())}},
        ]}]});
        let resp = self
            .client
            .post(format!(
                "{}/v1beta/models/{}:generateContent",
                self.base_url, self.model
            ))
            .header("x-goog-api-key", &self.api_key)
            .json(&body)
            .send()
            .await
            .map_err(|e| Error::model(format!("stt request failed: {e}")))?;
        let v = read(resp, "gemini stt").await?;
        Ok(v["candidates"][0]["content"]["parts"]
            .as_array()
            .map(|p| {
                p.iter()
                    .filter_map(|x| x["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("")
            })
            .unwrap_or_default()
            .trim()
            .to_string())
    }
}

/// Deterministic STT for tests: the reply depends on how long the audio is.
pub struct MockStt {
    rules: Vec<(u64, String)>,
}

impl MockStt {
    /// `rules`: `(min_duration_ms, text)`; the rule with the largest `min_duration_ms`
    /// not exceeding the audio length wins.
    pub fn by_duration(mut rules: Vec<(u64, &str)>) -> Self {
        rules.sort_by_key(|r| r.0);
        Self {
            rules: rules.into_iter().map(|(d, t)| (d, t.to_string())).collect(),
        }
    }

    pub fn always(text: &str) -> Self {
        Self::by_duration(vec![(0, text)])
    }
}

#[async_trait]
impl Stt for MockStt {
    fn name(&self) -> &str {
        "mock-stt"
    }
    async fn transcribe(&self, pcm: &Pcm) -> Result<String> {
        let d = pcm.duration_ms();
        Ok(self
            .rules
            .iter()
            .rev()
            .find(|(min, _)| *min <= d)
            .map(|(_, t)| t.clone())
            .unwrap_or_default())
    }
}

pub fn build_stt(cfg: &VoiceConfig) -> Result<Arc<dyn Stt>> {
    build_stt_with(cfg, &LOCAL_STT_PORTS)
}

/// [`build_stt`] with the ports to search for a local server (so tests do not depend on what is
/// running on the machine).
pub fn build_stt_with(cfg: &VoiceConfig, local_ports: &[u16]) -> Result<Arc<dyn Stt>> {
    build_stt_using(cfg, local_ports, crate::local::default_loader())
}

/// The built-in engine for the installed model that fits `voice.language` / `voice.local_model`.
/// `loader` is `None` in a build without the `local-stt` feature.
fn local_engine(cfg: &VoiceConfig, loader: Option<Loader>) -> Result<LocalStt> {
    let root = models::model_root(cfg.model_dir.as_deref());
    let manifest = models::builtin();
    let have = models::installed(&manifest, &root);
    let lang = models::normalize_language(cfg.language.as_deref());
    let Some(loader) = loader else {
        // Say what is wrong in the order it can be fixed.
        return Err(Error::Config(if have.is_empty() {
            "this build has no built-in speech engine and no speech model is installed. Rebuild with `--features local-stt`, then run: ghostwright speech-model install".into()
        } else {
            "this build has no built-in speech engine (rebuild with `cargo build --release --features local-stt`); the installed models are not used".into()
        }));
    };
    let spec = models::choose(&have, cfg.local_model.as_deref(), lang.as_deref())?;
    let dir = spec.dir(&root);
    Ok(LocalStt::new(spec, dir, lang, loader))
}

/// [`build_stt_with`] with the engine loader given (so tests can use a fake engine).
pub fn build_stt_using(
    cfg: &VoiceConfig,
    local_ports: &[u16],
    loader: Option<Loader>,
) -> Result<Arc<dyn Stt>> {
    if cfg.stt == SttKind::Local {
        return Ok(Arc::new(local_engine(cfg, loader)?));
    }
    if cfg.local_only {
        return match cfg.stt {
            SttKind::Openai => match cfg.base_url.clone() {
                Some(base) => Ok(Arc::new(OpenAiStt::local(base, cfg.model(), cfg.language.clone())?)),
                // No server configured: an installed model keeps the audio here just as well.
                None => match local_engine(cfg, loader) {
                    Ok(e) => Ok(Arc::new(e)),
                    Err(e) => Err(Error::Config(format!(
                        "voice.local_only needs voice.base_url (e.g. http://127.0.0.1:8178/v1, a local whisper server) or the built-in engine (voice.stt = \"local\"): {e}"
                    ))),
                },
            },
            SttKind::Gemini => Err(Error::Config(
                "voice.local_only cannot use voice.stt = \"gemini\" (a remote service); use voice.stt = \"local\" or a local whisper server with voice.stt = \"openai\"".into(),
            )),
            SttKind::Mock => Ok(Arc::new(MockStt::always(""))),
            SttKind::Local => unreachable!("handled above"),
        };
    }
    let key = cfg.resolve_api_key();
    match cfg.stt {
        SttKind::Openai => {
            if key.is_none() && cfg.base_url.is_none() {
                // Nothing configured for the cloud: use something on this machine if there is
                // one. Audio then stays here. First an installed model, then a running server.
                if cfg.local_fallback {
                    if let Ok(e) = local_engine(cfg, loader) {
                        tracing::info!(
                            "no speech-to-text key: using the built-in engine ({})",
                            e.model().id
                        );
                        return Ok(Arc::new(e));
                    }
                    if let Some(url) = detect_local_stt(local_ports) {
                        tracing::info!("no speech-to-text key: using the local server at {url}");
                        return Ok(Arc::new(OpenAiStt::local(
                            url,
                            cfg.model(),
                            cfg.language.clone(),
                        )?));
                    }
                }
                return Err(Error::Config("no speech-to-text available. Type your task instead, or: set $OPENAI_API_KEY (or voice.api_key), set voice.stt = \"gemini\" with $GEMINI_API_KEY, install a built-in model (`ghostwright speech-model install`, needs a build with `--features local-stt`), or start a local Whisper server (for example whisper.cpp's whisper-server on 127.0.0.1:8178), which is then found automatically. Note this is separate from your model's key: Anthropic has no speech-to-text.".into()));
            }
            Ok(Arc::new(OpenAiStt::new(
                cfg.base_url(),
                key,
                cfg.model(),
                cfg.language.clone(),
            )))
        }
        SttKind::Gemini => {
            let key = key.ok_or_else(|| {
                Error::Config(
                    "no API key for speech-to-text: set $GEMINI_API_KEY or voice.api_key".into(),
                )
            })?;
            Ok(Arc::new(GeminiStt::new(
                cfg.base_url(),
                key,
                cfg.model(),
                cfg.language.clone(),
            )))
        }
        SttKind::Mock => Ok(Arc::new(MockStt::always(""))),
        SttKind::Local => unreachable!("handled above"),
    }
}

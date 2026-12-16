//! Speech-to-text backends.

use async_trait::async_trait;
use base64::{engine::general_purpose::STANDARD, Engine};
use ghosthand_core::audio::{Pcm, Stt};
use ghosthand_core::config::{SttKind, VoiceConfig};
use ghosthand_core::{Error, Result};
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

/// OpenAI-compatible `POST {base}/audio/transcriptions`.
pub struct OpenAiStt {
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
        "openai-stt"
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
    if cfg.local_only {
        return match cfg.stt {
            SttKind::Openai => {
                let base = cfg.base_url.clone().ok_or_else(|| {
                    Error::Config("voice.local_only needs voice.base_url, e.g. http://127.0.0.1:8178/v1 (a local whisper server)".into())
                })?;
                Ok(Arc::new(OpenAiStt::local(base, cfg.model(), cfg.language.clone())?))
            }
            SttKind::Gemini => Err(Error::Config(
                "voice.local_only cannot use voice.stt = \"gemini\" (a remote service); use a local whisper server with voice.stt = \"openai\"".into(),
            )),
            SttKind::Mock => Ok(Arc::new(MockStt::always(""))),
        };
    }
    let key = cfg.resolve_api_key();
    match cfg.stt {
        SttKind::Openai => {
            if key.is_none() && cfg.base_url.is_none() {
                return Err(Error::Config("no API key for speech-to-text: set $OPENAI_API_KEY or voice.api_key (or point voice.base_url at a local server)".into()));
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
    }
}

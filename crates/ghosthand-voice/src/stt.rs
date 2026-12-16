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

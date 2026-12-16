//! Spoken replies: text-to-speech backends and a [`Speaker`] that can be interrupted.
//!
//! Like the microphone, audio output goes through system programs (`aplay`, `paplay`, `pw-play`,
//! `ffplay`, `spd-say`, `espeak-ng`, …) so Ghosthand keeps building without native audio libraries.

use async_trait::async_trait;
use ghosthand_core::audio::Tts;
use ghosthand_core::config::{TtsKind, VoiceConfig};
use ghosthand_core::{Error, Result};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::process::Command;
use tokio::task::JoinHandle;

fn on_path(bin: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(bin).is_file()))
}

fn split(cmd: &str) -> Vec<String> {
    cmd.split_whitespace().map(String::from).collect()
}

/// Local speech command that would be used, text not yet appended (for `doctor`).
pub fn detect_speech_command(custom: Option<&str>) -> Option<Vec<String>> {
    if let Some(c) = custom {
        let p = split(c);
        return (!p.is_empty()).then_some(p);
    }
    [
        &["spd-say", "--wait"][..],
        &["espeak-ng"],
        &["espeak"],
        &["say"],
    ]
    .iter()
    .find(|c| on_path(c[0]))
    .map(|c| c.iter().map(|s| s.to_string()).collect())
}

/// Audio player that would be used for WAV data (for `doctor`).
pub fn detect_player() -> Option<Vec<String>> {
    [
        &["aplay", "-q"][..],
        &["paplay"],
        &["pw-play"],
        &["ffplay", "-nodisp", "-autoexit", "-loglevel", "quiet"],
    ]
    .iter()
    .find(|c| on_path(c[0]))
    .map(|c| c.iter().map(|s| s.to_string()).collect())
}

/// Removes its file when dropped, including when playback is cancelled.
struct TempFile(PathBuf);
impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

async fn run(cmd: &[String], extra: Option<&str>) -> Result<()> {
    let mut c = Command::new(&cmd[0]);
    c.args(&cmd[1..]);
    if let Some(e) = extra {
        c.arg(e);
    }
    let status = c
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .status()
        .await
        .map_err(|e| Error::platform(format!("cannot run {}: {e}", cmd[0])))?;
    if status.success() {
        Ok(())
    } else {
        Err(Error::platform(format!("{} exited with {status}", cmd[0])))
    }
}

/// Speaks through a local command: the text is the last argument.
pub struct CommandTts {
    cmd: Vec<String>,
}

impl CommandTts {
    pub fn new(cmd: Vec<String>) -> Self {
        Self { cmd }
    }
}

#[async_trait]
impl Tts for CommandTts {
    fn name(&self) -> &str {
        "command-tts"
    }
    async fn speak(&self, text: &str) -> Result<()> {
        // `--` keeps text that starts with a dash from being read as an option.
        let mut cmd = self.cmd.clone();
        cmd.push("--".into());
        run(&cmd, Some(text)).await
    }
}

/// OpenAI-compatible `POST {base}/audio/speech`, played with a system audio player.
pub struct OpenAiTts {
    client: reqwest::Client,
    base_url: String,
    api_key: Option<String>,
    model: String,
    voice: String,
    player: Vec<String>,
}

impl OpenAiTts {
    pub fn new(
        base_url: impl Into<String>,
        api_key: Option<String>,
        model: impl Into<String>,
        voice: impl Into<String>,
        player: Vec<String>,
    ) -> Self {
        Self {
            client: reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(10))
                .timeout(Duration::from_secs(60))
                .build()
                .expect("reqwest client"),
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key,
            model: model.into(),
            voice: voice.into(),
            player,
        }
    }

    /// The synthesized WAV for `text`.
    pub async fn synthesize(&self, text: &str) -> Result<Vec<u8>> {
        let mut rb = self
            .client
            .post(format!("{}/audio/speech", self.base_url))
            .json(&serde_json::json!({
                "model": self.model,
                "input": text,
                "voice": self.voice,
                "response_format": "wav",
            }));
        if let Some(k) = &self.api_key {
            rb = rb.bearer_auth(k);
        }
        let resp = rb
            .send()
            .await
            .map_err(|e| Error::model(format!("tts request failed: {e}")))?;
        let status = resp.status();
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| Error::model(format!("tts: {e}")))?;
        if !status.is_success() {
            let t: String = String::from_utf8_lossy(&bytes).chars().take(400).collect();
            return Err(Error::model(format!("tts returned {status}: {t}")));
        }
        Ok(bytes.to_vec())
    }
}

#[async_trait]
impl Tts for OpenAiTts {
    fn name(&self) -> &str {
        "openai-tts"
    }
    async fn speak(&self, text: &str) -> Result<()> {
        let wav = self.synthesize(text).await?;
        let path = std::env::temp_dir().join(format!("ghosthand-tts-{}.wav", uuid::Uuid::new_v4()));
        std::fs::write(&path, &wav)?;
        let _guard = TempFile(path.clone());
        run(&self.player, Some(&path.to_string_lossy())).await
    }
}

/// Records what it was asked to say (tests).
#[derive(Default)]
pub struct MockTts {
    pub said: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl Tts for MockTts {
    fn name(&self) -> &str {
        "mock-tts"
    }
    async fn speak(&self, text: &str) -> Result<()> {
        self.said.lock().unwrap().push(text.to_string());
        Ok(())
    }
}

/// `None` when speaking is off in the config; an error when it is on but nothing can speak.
pub fn build_tts(cfg: &VoiceConfig) -> Result<Option<Arc<dyn Tts>>> {
    if !cfg.speak {
        return Ok(None);
    }
    let local = || detect_speech_command(cfg.tts_command.as_deref());
    let remote = || -> Result<Arc<dyn Tts>> {
        let player = detect_player().ok_or_else(|| {
            Error::Unsupported(
                "no audio player found: install alsa-utils (aplay) or pulseaudio-utils (paplay)"
                    .into(),
            )
        })?;
        let key = cfg.tts_api_key();
        if key.is_none() && cfg.tts_base_url.is_none() && cfg.base_url.is_none() {
            return Err(Error::Config("no API key for text-to-speech: set $OPENAI_API_KEY or voice.api_key, point voice.tts_base_url at a local server, or use voice.tts = \"command\"".into()));
        }
        Ok(Arc::new(OpenAiTts::new(
            cfg.tts_base_url(),
            key,
            cfg.tts_model(),
            cfg.tts_voice(),
            player,
        )))
    };
    let tts: Arc<dyn Tts> = match cfg.tts {
        TtsKind::Command => Arc::new(CommandTts::new(local().ok_or_else(|| {
            Error::Unsupported(
                "no speech command found: install spd-say / espeak-ng, or set voice.tts_command"
                    .into(),
            )
        })?)),
        TtsKind::Openai => remote()?,
        TtsKind::Auto => match local() {
            Some(c) => Arc::new(CommandTts::new(c)),
            None => remote()?,
        },
    };
    Ok(Some(tts))
}

/// Trim a reply for speaking: collapse whitespace, drop markdown noise, cut at a sentence.
pub fn prepare_speech(text: &str, max_chars: usize) -> String {
    let cleaned: String = text
        .chars()
        .filter(|c| !matches!(c, '*' | '`' | '#' | '_'))
        .collect();
    let t = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() <= max_chars {
        return t;
    }
    let cut: String = t.chars().take(max_chars).collect();
    match cut.rfind(['.', '!', '?']) {
        Some(i) if i > max_chars / 3 => cut[..=i].to_string(),
        _ => format!("{}…", cut.trim_end()),
    }
}

struct ActiveGuard(Arc<AtomicUsize>);
impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Speak the final answer (or failure) of `session` when it ends.
pub fn announce(speaker: &Arc<Speaker>, session: &ghosthand_agent::Session) {
    use ghosthand_core::event::Event;
    let speaker = speaker.clone();
    let (past, mut rx) = session.subscribe();
    tokio::spawn(async move {
        let say = |e: &Event| match e {
            Event::Finished { summary } => {
                speaker.say(summary);
                true
            }
            Event::Error { message } => {
                speaker.say(&format!("Something went wrong. {message}"));
                true
            }
            Event::Stopped { .. } => true,
            _ => false,
        };
        if past.iter().any(say) {
            return;
        }
        while let Ok(e) = rx.recv().await {
            if say(&e) {
                return;
            }
        }
    });
}

/// Speaks one thing at a time; a new `say` or a `stop` cuts off what is playing.
pub struct Speaker {
    tts: Arc<dyn Tts>,
    max_chars: usize,
    current: Mutex<Option<JoinHandle<()>>>,
    active: Arc<AtomicUsize>,
    on_error: Arc<dyn Fn(String) + Send + Sync>,
}

impl Speaker {
    pub fn new(tts: Arc<dyn Tts>, max_chars: usize) -> Self {
        Self {
            tts,
            max_chars,
            current: Mutex::new(None),
            active: Arc::new(AtomicUsize::new(0)),
            on_error: Arc::new(|e| tracing::warn!("speech failed: {e}")),
        }
    }

    pub fn on_error(mut self, f: impl Fn(String) + Send + Sync + 'static) -> Self {
        self.on_error = Arc::new(f);
        self
    }

    /// Must be called inside a tokio runtime.
    pub fn say(&self, text: &str) {
        let text = prepare_speech(text, self.max_chars);
        self.stop();
        if text.is_empty() {
            return;
        }
        let (tts, on_error) = (self.tts.clone(), self.on_error.clone());
        self.active.fetch_add(1, Ordering::SeqCst);
        let guard = ActiveGuard(self.active.clone());
        let h = tokio::spawn(async move {
            let _guard = guard;
            if let Err(e) = tts.speak(&text).await {
                on_error(e.to_string());
            }
        });
        *self.current.lock().unwrap() = Some(h);
    }

    /// True while something is being spoken (the microphone is ignored meanwhile, so the
    /// agent doesn't hear itself).
    pub fn is_speaking(&self) -> bool {
        self.active.load(Ordering::SeqCst) > 0
    }

    /// Cut off any speech in progress (aborting drops the player, which kills it).
    pub fn stop(&self) {
        if let Some(h) = self.current.lock().unwrap().take() {
            h.abort();
        }
    }
}

impl Drop for Speaker {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepares_text() {
        assert_eq!(
            prepare_speech("**Done**:  opened `calc`.\n", 100),
            "Done: opened calc."
        );
        let long = "First sentence. Second sentence goes on and on and on.";
        assert_eq!(prepare_speech(long, 30), "First sentence.");
        assert_eq!(prepare_speech("abcdefghij klmnop", 8), "abcdefgh…");
    }

    #[tokio::test]
    async fn speaker_speaks_and_stops() {
        let m = MockTts::default();
        let said = m.said.clone();
        let sp = Speaker::new(Arc::new(m), 100);
        sp.say("hello  there");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(*said.lock().unwrap(), vec!["hello there".to_string()]);
        sp.say("   ");
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(said.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn command_tts_runs_program() {
        assert!(CommandTts::new(vec!["true".into()])
            .speak("x")
            .await
            .is_ok());
        assert!(CommandTts::new(vec!["false".into()])
            .speak("x")
            .await
            .is_err());
    }
}

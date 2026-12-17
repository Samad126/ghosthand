//! Configuration (`~/.config/veilrig/config.toml`).

use crate::error::{Error, Result};
use crate::geometry::Rect;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    #[default]
    Anthropic,
    /// Any OpenAI chat-completions compatible endpoint (OpenAI, OpenRouter, vLLM,
    /// llama.cpp server, Ollama, ...).
    Openai,
    Gemini,
    /// Deterministic scripted backend for tests and demos.
    Mock,
}

impl std::str::FromStr for ProviderKind {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self> {
        match s.to_ascii_lowercase().as_str() {
            "anthropic" | "claude" => Ok(Self::Anthropic),
            "openai" | "openai-compatible" => Ok(Self::Openai),
            "gemini" | "google" => Ok(Self::Gemini),
            "mock" => Ok(Self::Mock),
            other => Err(Error::Config(format!("unknown provider '{other}'"))),
        }
    }
}

impl ProviderKind {
    pub fn default_model(self) -> &'static str {
        match self {
            Self::Anthropic => "claude-sonnet-5-5",
            Self::Openai => "gpt-4.1",
            Self::Gemini => "gemini-2.5-flash",
            Self::Mock => "mock",
        }
    }
    pub fn default_base_url(self) -> &'static str {
        match self {
            Self::Anthropic => "https://api.anthropic.com",
            Self::Openai => "https://api.openai.com/v1",
            Self::Gemini => "https://generativelanguage.googleapis.com",
            Self::Mock => "",
        }
    }
    pub fn default_key_env(self) -> &'static str {
        match self {
            Self::Anthropic => "ANTHROPIC_API_KEY",
            Self::Openai => "OPENAI_API_KEY",
            Self::Gemini => "GEMINI_API_KEY",
            Self::Mock => "",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ProviderConfig {
    pub kind: ProviderKind,
    pub model: Option<String>,
    pub base_url: Option<String>,
    /// Name of the environment variable holding the API key.
    pub api_key_env: Option<String>,
    /// Literal key (prefer the env var; never serialized back out).
    #[serde(skip_serializing)]
    pub api_key: Option<String>,
}

impl ProviderConfig {
    pub fn model(&self) -> String {
        self.model
            .clone()
            .unwrap_or_else(|| self.kind.default_model().to_string())
    }
    pub fn base_url(&self) -> String {
        self.base_url
            .clone()
            .unwrap_or_else(|| self.kind.default_base_url().to_string())
    }
    /// The name of the environment variable the key comes from (also the name it is saved under
    /// in `secrets.toml`).
    pub fn key_name(&self) -> String {
        self.api_key_env
            .clone()
            .filter(|e| !e.trim().is_empty())
            .unwrap_or_else(|| self.kind.default_key_env().to_string())
    }

    /// A key given directly, else the environment variable, else the one saved on this machine.
    pub fn resolve_api_key(&self) -> Option<String> {
        if let Some(k) = &self.api_key {
            return Some(k.clone());
        }
        let env = self.key_name();
        if env.is_empty() {
            return None;
        }
        std::env::var(&env)
            .ok()
            .filter(|v| !v.is_empty())
            .or_else(|| crate::secrets::load(&env))
    }
}

/// How much Veilrig is allowed to do with your machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputMode {
    /// Uses the real mouse and keyboard, like a person (the default).
    #[default]
    #[serde(alias = "drive")]
    Drive,
    /// Plans and shows where it would act (the AI cursor moves there), but sends no input.
    #[serde(alias = "dry-run", alias = "dryrun")]
    DryRun,
    /// Explains and points (circles, labels), and never acts.
    Guide,
    /// Acts only through accessibility controls (press / set text): the pointer never moves and
    /// nothing is typed into whatever has focus.
    Background,
}

impl std::str::FromStr for InputMode {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self> {
        match s.to_ascii_lowercase().replace('_', "-").as_str() {
            "drive" => Ok(Self::Drive),
            "dry-run" | "dryrun" | "dry" => Ok(Self::DryRun),
            "guide" => Ok(Self::Guide),
            "background" => Ok(Self::Background),
            other => Err(Error::Config(format!(
                "unknown mode '{other}' (drive, dry-run, guide, background)"
            ))),
        }
    }
}

impl InputMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Drive => "drive",
            Self::DryRun => "dry-run",
            Self::Guide => "guide",
            Self::Background => "background",
        }
    }
}

/// Mirrors Skydive's Default / Fastest tiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeedProfile {
    Careful,
    #[default]
    Default,
    Fastest,
}

impl std::str::FromStr for SpeedProfile {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self> {
        match s.to_ascii_lowercase().as_str() {
            "careful" => Ok(Self::Careful),
            "default" => Ok(Self::Default),
            "fastest" => Ok(Self::Fastest),
            other => Err(Error::Config(format!("unknown speed profile '{other}'"))),
        }
    }
}

impl SpeedProfile {
    /// Hard cap on clicks per minute (Fastest matches Skydive's ~300).
    pub fn max_clicks_per_minute(self) -> u32 {
        match self {
            Self::Careful => 60,
            Self::Default => 150,
            Self::Fastest => 300,
        }
    }
    /// Duration of a mouse travel animation at mouse_speed 1.0.
    pub fn mouse_travel_ms(self) -> u64 {
        match self {
            Self::Careful => 300,
            Self::Default => 120,
            Self::Fastest => 0,
        }
    }
    /// Pause after each action to let the UI settle.
    pub fn settle_ms(self) -> u64 {
        match self {
            Self::Careful => 400,
            Self::Default => 150,
            Self::Fastest => 30,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentConfig {
    pub speed: SpeedProfile,
    /// Multiplier on mouse travel speed (2.0 = twice as fast, 0 = teleport).
    pub mouse_speed: f32,
    /// After a click or scroll, put the real pointer back where the person had it, so their own
    /// mouse is not left wherever the agent last acted. The AI cursor overlay still shows the target.
    pub restore_pointer: bool,
    pub max_steps: u32,
    /// Samples per second while the screen sampler is awake (see `sampler`).
    pub fps: f32,
    /// Keep a recent frame ready while the user speaks (the screen sampler). Off by default: it
    /// captures the screen in the background (in memory only) whenever you talk.
    pub sampler: bool,
    /// Longest side of frames sent to the model.
    pub max_image_side: u32,
    pub jpeg_quality: u8,
    pub show_overlay: bool,
    /// Which monitor to work on: pointer (default), primary, all, or a number from 1.
    pub monitor: String,
    /// Begin acting on partial transcripts while the user is still talking.
    pub start_while_speaking: bool,
    pub system_prompt: Option<String>,
    /// Draw a faint labelled coordinate grid on the screenshots the model sees.
    pub grid: bool,
    /// Grid spacing in screenshot pixels.
    pub grid_step: u32,
    /// How many of the newest screenshots stay in the conversation.
    pub keep_images: usize,
    /// Longest wait for the screen to stop changing after an action (0 = fixed pause only).
    pub settle_max_ms: u64,
    /// How long a question ("Allow?") waits for an answer before it counts as no, in seconds.
    pub confirm_timeout_s: u64,
    /// Run simple requests ("scroll down", "next tab", "open firefox") without calling the model.
    pub instant_commands: bool,
    /// Give the model a numbered list of the focused app's controls (when the platform can).
    pub a11y: bool,
    /// Most controls listed per screenshot.
    pub a11y_max_controls: usize,
    /// Write per-action timings (no screenshots, text or coordinates) to a local JSONL file;
    /// see `veilrig replay`.
    pub latency_log: bool,
    /// Where latency logs go (default: `$XDG_STATE_HOME/veilrig/runs`).
    pub latency_log_dir: Option<String>,
    /// drive | dry-run | guide | background (see the README).
    pub mode: InputMode,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            speed: SpeedProfile::Default,
            mouse_speed: 1.0,
            restore_pointer: true,
            max_steps: 60,
            fps: 1.0,
            sampler: false,
            max_image_side: 1280,
            jpeg_quality: 70,
            show_overlay: true,
            monitor: "pointer".into(),
            start_while_speaking: false,
            system_prompt: None,
            grid: true,
            grid_step: 100,
            keep_images: 2,
            settle_max_ms: 1500,
            confirm_timeout_s: 60,
            instant_commands: true,
            a11y: true,
            a11y_max_controls: 120,
            latency_log: false,
            latency_log_dir: None,
            mode: InputMode::Drive,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SafetyConfig {
    /// Regions blacked out of every frame before it leaves the machine.
    pub blackout_regions: Vec<Rect>,
    /// Case-insensitive substrings; while a matching window is active, input is refused
    /// and the window's area is blacked out of captures.
    pub blocked_window_titles: Vec<String>,
    pub allowed_url_schemes: Vec<String>,
    /// Key chords that are always refused.
    pub denied_key_combos: Vec<String>,
    /// Ask for confirmation before risky actions (typing shell-looking commands, etc.).
    pub confirm_risky: bool,
    /// Extra cap on clicks per minute (the speed profile's cap always applies too).
    pub max_clicks_per_minute: Option<u32>,
    /// Abort when the human moves the mouse during a run.
    pub abort_on_user_input: bool,
    /// Pressing or clicking a control whose name contains one of these words always asks for
    /// confirmation, even if the model did not flag it (empty list = never).
    pub confirm_control_names: Vec<String>,
}

impl Default for SafetyConfig {
    fn default() -> Self {
        Self {
            blackout_regions: vec![],
            blocked_window_titles: vec![],
            allowed_url_schemes: vec!["http".into(), "https".into()],
            denied_key_combos: vec![
                "ctrl+alt+delete".into(),
                "ctrl+alt+backspace".into(),
                "ctrl+alt+f1".into(),
                "ctrl+alt+f2".into(),
                "ctrl+alt+f3".into(),
                "ctrl+alt+f4".into(),
                "ctrl+alt+f5".into(),
                "ctrl+alt+f6".into(),
                "ctrl+alt+f7".into(),
            ],
            confirm_risky: true,
            max_clicks_per_minute: None,
            abort_on_user_input: true,
            confirm_control_names: crate::a11y::default_confirm_names(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    pub bind: String,
    /// Bearer token required by the API. If unset the server generates one at start-up
    /// (and refuses non-loopback binds without one).
    pub token: Option<String>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:7777".into(),
            token: None,
        }
    }
}

/// Text-to-speech backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TtsKind {
    /// A local speech command (`spd-say`, `espeak-ng`, `espeak`, `say`, or `voice.tts_command`) when
    /// one exists, otherwise the OpenAI-compatible `/audio/speech` endpoint.
    #[default]
    Auto,
    /// OpenAI-compatible `/audio/speech` (OpenAI, local servers such as Kokoro or Piper wrappers).
    Openai,
    /// Only a local command.
    Command,
}

/// Whether speaking over the agent interrupts it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BargeIn {
    /// The microphone is ignored while the agent speaks (the original behaviour).
    #[default]
    Off,
    /// Speech must be clearly louder than the room to interrupt (a higher threshold while the
    /// agent is talking), so its own voice through speakers is less likely to trigger it.
    Auto,
    /// Any speech interrupts.
    Always,
}

/// Speech-to-text backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SttKind {
    /// OpenAI-compatible `/audio/transcriptions` (OpenAI, Groq, whisper.cpp server, ...).
    #[default]
    Openai,
    Gemini,
    Mock,
    /// A speech model run inside Veilrig itself (needs the `local-stt` build feature and a
    /// model installed with `veilrig speech-model install`). Audio never leaves the machine.
    Local,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceConfig {
    pub stt: SttKind,
    pub model: Option<String>,
    pub base_url: Option<String>,
    pub api_key_env: Option<String>,
    #[serde(skip_serializing)]
    pub api_key: Option<String>,
    /// BCP-47 / ISO-639-1 hint, e.g. "en".
    pub language: Option<String>,
    /// Recorder command for the microphone (default: auto-detect arecord / parecord / pw-record).
    pub mic_command: Option<String>,
    /// Energy threshold above the noise floor that counts as speech (RMS, 16-bit scale).
    pub vad_threshold: f32,
    /// Silence that ends an utterance.
    pub silence_ms: u32,
    /// How often to re-transcribe a growing utterance for partial results.
    pub partial_interval_ms: u32,
    /// Speak the agent's final answer (and errors) aloud.
    pub speak: bool,
    pub tts: TtsKind,
    /// Model for the OpenAI-compatible speech endpoint (default `tts-1`).
    pub tts_model: Option<String>,
    /// Voice name for the speech endpoint (default `alloy`).
    pub tts_voice: Option<String>,
    /// Speech endpoint base URL (default: `voice.base_url` for OpenAI-style STT, else OpenAI).
    pub tts_base_url: Option<String>,
    /// Local speech command; the text is appended as the last argument, e.g. `espeak-ng -s 170`.
    pub tts_command: Option<String>,
    /// Longest reply to speak, in characters (longer ones are cut at a sentence).
    pub tts_max_chars: usize,
    /// Keep all audio on this machine: speech-to-text (and a speech endpoint) must be a server on
    /// a literal loopback address (127.0.0.1 or ::1); redirects and proxies are refused and no key
    /// is sent.
    pub local_only: bool,
    /// With no speech-to-text key, use something already on this machine: an installed local
    /// speech model (when built with `local-stt`), else a Whisper-compatible server on 127.0.0.1.
    /// Audio then never leaves the computer. On by default; it only ever applies when no key and
    /// no `base_url` is configured.
    pub local_fallback: bool,
    /// With `stt = "local"`: which installed model to use (`veilrig speech-model list`), for
    /// example `moonshine-tiny-en` or `whisper-small`. Unset: chosen from `language`.
    pub local_model: Option<String>,
    /// Where speech models are stored (default `$XDG_DATA_HOME/veilrig/models`).
    pub model_dir: Option<std::path::PathBuf>,
    /// Let the user interrupt spoken replies by talking (see [`BargeIn`]).
    pub barge_in: BargeIn,
    /// With `barge_in = "auto"`: how much louder than the normal threshold speech must be while
    /// the agent is speaking.
    pub barge_in_factor: f32,
    /// A transcript that shares at least this fraction of its words with what the agent just said
    /// is treated as its own echo and dropped.
    pub echo_overlap: f32,
    /// Speak the model's commentary sentence by sentence while it streams, not only the answer.
    pub narrate: bool,
    /// Ignore speech that is not addressed to Veilrig (remarks to other people, thinking aloud),
    /// judged by the `[decider]`. On by default, so an open microphone can sit through a meeting or
    /// a phone call: Veilrig acts when it is called by name, given a clear command or request,
    /// or spoken to soon after it last did something (`follow_up_secs`). Speech the rules cannot
    /// place is ignored outside that window. Turn it off and every clear utterance is a request.
    /// `--early` still starts from the first words, but only when those words are clearly a request.
    pub ignore_unaddressed: bool,
    /// With `ignore_unaddressed`: after Veilrig has been working or speaking, how long (seconds)
    /// ordinary follow-ups ("now the second one", "make it bigger") count as meant for it without
    /// calling it by name.
    pub follow_up_secs: u32,
    /// Names that always mean "this is for you".
    pub wake_words: Vec<String>,
    /// Extra single words or phrases that stop the running task (besides "stop", "cancel", …).
    pub cancel_words: Vec<String>,
    /// A global key combination that turns voice mode on and off from anywhere, such as
    /// `"ctrl+alt+v"`. Off (unset) by default: a shortcut that opens the microphone should be
    /// something you chose. The keys still reach the focused app, so pick a free combination.
    pub hotkey: Option<String>,
    /// Extra words that mean "yes" when Veilrig asks "Allow?" (besides yes, ok, allow, bəli, …).
    pub approve_words: Vec<String>,
    /// Extra words that mean "no" to that question (besides no, deny, yox, xeyr, …).
    pub deny_words: Vec<String>,
}

impl Default for VoiceConfig {
    fn default() -> Self {
        Self {
            stt: SttKind::Openai,
            model: None,
            base_url: None,
            api_key_env: None,
            api_key: None,
            language: None,
            mic_command: None,
            vad_threshold: 350.0,
            silence_ms: 700,
            partial_interval_ms: 1200,
            speak: false,
            tts: TtsKind::Auto,
            tts_model: None,
            tts_voice: None,
            tts_base_url: None,
            tts_command: None,
            tts_max_chars: 400,
            local_only: false,
            local_fallback: true,
            local_model: None,
            model_dir: None,
            barge_in: BargeIn::Off,
            barge_in_factor: 2.5,
            echo_overlap: 0.6,
            narrate: false,
            ignore_unaddressed: true,
            follow_up_secs: 20,
            wake_words: vec!["veilrig".into()],
            hotkey: None,
            approve_words: vec![],
            deny_words: vec![],
            cancel_words: [
                "halt",
                "stopp",
                "abbrechen",
                "iptal",
                "dur",
                "durdur",
                "dayan",
                "dayandır",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect(),
        }
    }
}

impl VoiceConfig {
    pub fn model(&self) -> String {
        self.model.clone().unwrap_or_else(|| match self.stt {
            SttKind::Openai => "whisper-1".into(),
            SttKind::Gemini => "gemini-2.5-flash".into(),
            SttKind::Mock => "mock".into(),
            SttKind::Local => self.local_model.clone().unwrap_or_else(|| "auto".into()),
        })
    }
    pub fn base_url(&self) -> String {
        self.base_url.clone().unwrap_or_else(|| match self.stt {
            SttKind::Openai => "https://api.openai.com/v1".into(),
            SttKind::Gemini => "https://generativelanguage.googleapis.com".into(),
            SttKind::Mock | SttKind::Local => String::new(),
        })
    }
    pub fn tts_model(&self) -> String {
        self.tts_model.clone().unwrap_or_else(|| "tts-1".into())
    }
    pub fn tts_voice(&self) -> String {
        self.tts_voice.clone().unwrap_or_else(|| "alloy".into())
    }
    pub fn tts_base_url(&self) -> String {
        self.tts_base_url
            .clone()
            .unwrap_or_else(|| match (self.stt, &self.base_url) {
                (SttKind::Openai, Some(b)) => b.clone(),
                _ => "https://api.openai.com/v1".into(),
            })
    }
    /// Key for the OpenAI-style speech endpoint (the STT key only when STT is OpenAI-style too).
    pub fn tts_api_key(&self) -> Option<String> {
        if self.stt == SttKind::Openai {
            return self.resolve_api_key();
        }
        self.api_key.clone().or_else(|| {
            std::env::var("OPENAI_API_KEY")
                .ok()
                .filter(|v| !v.is_empty())
                .or_else(|| crate::secrets::load("OPENAI_API_KEY"))
        })
    }
    /// The environment variable the speech key comes from (also the name it is saved under in
    /// `secrets.toml`). Empty for engines that need no key.
    pub fn key_name(&self) -> String {
        self.api_key_env
            .clone()
            .filter(|e| !e.trim().is_empty())
            .unwrap_or_else(|| {
                match self.stt {
                    SttKind::Openai => "OPENAI_API_KEY",
                    SttKind::Gemini => "GEMINI_API_KEY",
                    SttKind::Mock | SttKind::Local => "",
                }
                .to_string()
            })
    }

    /// A key given directly, else the environment variable, else the one saved on this machine.
    pub fn resolve_api_key(&self) -> Option<String> {
        if let Some(k) = &self.api_key {
            return Some(k.clone());
        }
        let env = self.key_name();
        if env.is_empty() {
            return None;
        }
        std::env::var(&env)
            .ok()
            .filter(|v| !v.is_empty())
            .or_else(|| crate::secrets::load(&env))
    }
}

/// Which decider answers quick yes/no questions such as "is this speech for me?".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeciderKind {
    /// Offline rules (instant, no network).
    #[default]
    Heuristic,
    /// Ask a model (`[provider]` with `decider.model` if set), falling back to the rules on a
    /// timeout or an unreadable answer.
    Provider,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DeciderConfig {
    pub kind: DeciderKind,
    /// Model to ask, ideally a small fast one (default: the provider's own model).
    pub model: Option<String>,
    /// Give up on the model after this long and use the rules.
    pub timeout_ms: u64,
}

impl Default for DeciderConfig {
    fn default() -> Self {
        Self {
            kind: DeciderKind::Heuristic,
            model: None,
            timeout_ms: 800,
        }
    }
}

/// Updates: whether the desktop app looks for a newer release on start. It is the only thing
/// Veilrig contacts without being asked to do a task: one request to GitHub's release list.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateConfig {
    pub check: bool,
}

impl Default for UpdateConfig {
    fn default() -> Self {
        Self { check: true }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub update: UpdateConfig,
    pub decider: DeciderConfig,
    pub voice: VoiceConfig,
    pub provider: ProviderConfig,
    pub agent: AgentConfig,
    pub safety: SafetyConfig,
    pub server: ServerConfig,
}

impl Config {
    pub fn from_toml(s: &str) -> Result<Self> {
        let mut cfg: Self = toml::from_str(s).map_err(|e| Error::Config(e.to_string()))?;
        // Before 0.2 the project was called "ghosthand" and its default wake word was that name.
        // A config saved with just that default gets the new default; a custom list is kept.
        if cfg.voice.wake_words == ["ghosthand"] {
            cfg.voice.wake_words = VoiceConfig::default().wake_words;
        }
        Ok(cfg)
    }

    pub fn to_toml(&self) -> Result<String> {
        toml::to_string_pretty(self).map_err(|e| Error::Config(e.to_string()))
    }

    pub fn default_path() -> Option<PathBuf> {
        crate::paths::config_file()
    }

    pub fn load(path: &Path) -> Result<Self> {
        Self::from_toml(&std::fs::read_to_string(path)?)
    }

    /// Load from `path` (or the default location); missing file => defaults.
    pub fn load_or_default(path: Option<&Path>) -> Result<Self> {
        let p = match path {
            Some(p) => Some(p.to_path_buf()),
            None => Self::default_path(),
        };
        match p {
            Some(p) if p.exists() => Self::load(&p),
            _ => Ok(Self::default()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_old_default_wake_word_is_upgraded_but_custom_lists_are_kept() {
        let old = Config::from_toml("[voice]\nwake_words = [\"ghosthand\"]\n").unwrap();
        assert_eq!(old.voice.wake_words, vec!["veilrig".to_string()]);
        let custom =
            Config::from_toml("[voice]\nwake_words = [\"jarvis\", \"ghosthand\"]\n").unwrap();
        assert_eq!(
            custom.voice.wake_words,
            vec!["jarvis".to_string(), "ghosthand".to_string()]
        );
    }

    #[test]
    fn parses_partial_toml() {
        let c = Config::from_toml(
            r#"
            [provider]
            kind = "openai"
            base_url = "http://localhost:8080/v1"
            [agent]
            speed = "fastest"
            "#,
        )
        .unwrap();
        assert_eq!(c.provider.kind, ProviderKind::Openai);
        assert_eq!(c.agent.speed.max_clicks_per_minute(), 300);
        assert_eq!(c.server.bind, "127.0.0.1:7777");
    }

    #[test]
    fn loop_defaults() {
        let a = AgentConfig::default();
        assert!(a.grid);
        assert!(a.instant_commands);
        assert_eq!(
            (a.grid_step, a.keep_images, a.settle_max_ms),
            (100, 2, 1500)
        );
        let c = Config::from_toml("[agent]\ngrid = false\nkeep_images = 4\n").unwrap();
        assert!(!c.agent.grid);
        assert_eq!(c.agent.keep_images, 4);
        assert_eq!(c.agent.grid_step, 100);
    }

    #[test]
    fn voice_defaults_keep_the_old_behaviour() {
        let v = VoiceConfig::default();
        assert_eq!(v.barge_in, BargeIn::Off);
        assert!(!v.local_only && !v.narrate);
        assert!((v.echo_overlap - 0.6).abs() < 1e-6);
        assert!(v.cancel_words.iter().any(|w| w == "abbrechen"));
        let c = Config::from_toml("[voice]\nbarge_in = \"auto\"\nlocal_only = true\n").unwrap();
        assert_eq!(c.voice.barge_in, BargeIn::Auto);
        assert!(c.voice.local_only);
    }

    #[test]
    fn input_modes_parse_everywhere() {
        for (s, m) in [
            ("drive", InputMode::Drive),
            ("dry-run", InputMode::DryRun),
            ("dry_run", InputMode::DryRun),
            ("Guide", InputMode::Guide),
            ("background", InputMode::Background),
        ] {
            assert_eq!(s.parse::<InputMode>().unwrap(), m, "{s}");
            assert_eq!(m.as_str().parse::<InputMode>().unwrap(), m);
        }
        assert!("sneaky".parse::<InputMode>().is_err());
        assert_eq!(AgentConfig::default().mode, InputMode::Drive);
        for s in ["dry-run", "dry_run"] {
            let c = Config::from_toml(&format!("[agent]\nmode = \"{s}\"\n")).unwrap();
            assert_eq!(c.agent.mode, InputMode::DryRun);
        }
        let json: InputMode = serde_json::from_str("\"guide\"").unwrap();
        assert_eq!(json, InputMode::Guide);
    }

    #[test]
    fn roundtrips_and_hides_key() {
        let mut c = Config::default();
        c.provider.api_key = Some("sk-secret".into());
        let t = c.to_toml().unwrap();
        assert!(!t.contains("sk-secret"));
        assert!(Config::from_toml(&t).is_ok());
    }

    #[test]
    fn the_voice_hotkey_is_off_unless_set() {
        assert_eq!(VoiceConfig::default().hotkey, None);
        let c = Config::from_toml("[voice]\nhotkey = \"ctrl+alt+v\"\n").unwrap();
        assert_eq!(c.voice.hotkey.as_deref(), Some("ctrl+alt+v"));
        let back = Config::from_toml(&c.to_toml().unwrap()).unwrap();
        assert_eq!(back.voice.hotkey.as_deref(), Some("ctrl+alt+v"));
    }

    #[test]
    fn confirmation_settings_have_safe_defaults_and_parse() {
        let d = Config::default();
        assert_eq!(d.agent.confirm_timeout_s, 60);
        assert!(d.voice.approve_words.is_empty() && d.voice.deny_words.is_empty());
        let c = Config::from_toml(
            "[agent]\nconfirm_timeout_s = 5\n[voice]\napprove_words = [\"tamam\"]\ndeny_words = [\"dayan\"]\n",
        )
        .unwrap();
        assert_eq!(c.agent.confirm_timeout_s, 5);
        assert_eq!(c.voice.approve_words, ["tamam"]);
        assert_eq!(c.voice.deny_words, ["dayan"]);
    }

    #[test]
    fn azerbaijani_stop_words_stop_a_task_but_only_as_a_whole_utterance() {
        use crate::audio::{VoiceCommand, parse_command_with};
        let w = VoiceConfig::default().cancel_words;
        for said in ["Dayan", "dayan!", "Dayandır.", "dur"] {
            assert_eq!(
                parse_command_with(said, &w),
                Some(VoiceCommand::Stop),
                "{said}"
            );
        }
        // Inside a longer request it is just words.
        assert_eq!(parse_command_with("dayan və brauzeri aç", &w), None);
    }

    #[test]
    fn local_speech_settings_parse_and_roundtrip() {
        let c = Config::from_toml(
            "[voice]\nstt = \"local\"\nlocal_model = \"whisper-small\"\nmodel_dir = \"/srv/models\"\nlanguage = \"az\"\n",
        )
        .unwrap();
        assert_eq!(c.voice.stt, SttKind::Local);
        assert_eq!(c.voice.model(), "whisper-small");
        assert_eq!(
            c.voice.model_dir.as_deref(),
            Some(std::path::Path::new("/srv/models"))
        );
        assert_eq!(
            c.voice.resolve_api_key(),
            None,
            "the local engine never has a key"
        );
        let back = Config::from_toml(&c.to_toml().unwrap()).unwrap();
        assert_eq!(back.voice.stt, SttKind::Local);
        assert_eq!(back.voice.local_model.as_deref(), Some("whisper-small"));
        // Defaults keep today's behaviour: OpenAI-compatible, nothing pinned.
        let d = VoiceConfig::default();
        assert_eq!(
            (d.stt, d.local_model.clone(), d.model_dir.clone()),
            (SttKind::Openai, None, None)
        );
        assert_eq!(
            VoiceConfig {
                stt: SttKind::Local,
                ..d
            }
            .model(),
            "auto"
        );
    }

    #[test]
    fn provider_from_str() {
        assert_eq!(
            "claude".parse::<ProviderKind>().unwrap(),
            ProviderKind::Anthropic
        );
        assert!("nope".parse::<ProviderKind>().is_err());
    }
}

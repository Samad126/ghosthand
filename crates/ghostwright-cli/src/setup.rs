//! Wiring: turn config + flags into a platform, overlay, model provider and kill switches.

use anyhow::{anyhow, Context, Result};
use clap::{Args, ValueEnum};
use ghostwright_core::action::Action;
use ghostwright_core::config::{Config, ProviderKind, SpeedProfile};
use ghostwright_core::executor::Confirmer;
use ghostwright_core::model::ModelProvider;
use ghostwright_core::overlay::{NullOverlay, Overlay};
use ghostwright_core::platform::Platform;
use ghostwright_models::MockProvider;
use ghostwright_overlay::X11Overlay;
use ghostwright_platform::watch::{self, KillSwitch, Trigger};
use ghostwright_platform::MockPlatform;
use std::io::{BufRead, IsTerminal, Write};
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
pub enum PlatformChoice {
    /// The real desktop (X11 / XWayland).
    Auto,
    /// An in-memory fake screen (demos, tests, CI).
    Mock,
}

/// Options shared by every command that touches the machine.
#[derive(Args, Debug, Clone)]
pub struct CommonOpts {
    /// Config file (default: ~/.config/ghostwright/config.toml)
    #[arg(long, global = true, env = "GHOSTWRIGHT_CONFIG")]
    pub config: Option<PathBuf>,
    /// Which backend controls the machine.
    #[arg(long, global = true, value_enum, default_value = "auto")]
    pub platform: PlatformChoice,
}

/// Options for commands that talk to a model.
#[derive(Args, Debug, Clone, Default)]
pub struct ModelOpts {
    /// anthropic | openai | gemini | mock
    #[arg(long)]
    pub provider: Option<String>,
    #[arg(long)]
    pub model: Option<String>,
    /// Base URL (OpenAI-compatible servers: llama.cpp, Ollama, vLLM, OpenRouter, ...)
    #[arg(long)]
    pub base_url: Option<String>,
    /// Environment variable holding the API key
    #[arg(long)]
    pub api_key_env: Option<String>,
    /// careful | default | fastest
    #[arg(long)]
    pub speed: Option<String>,
    /// Mouse speed multiplier (0 = teleport)
    #[arg(long)]
    pub mouse_speed: Option<f32>,
    #[arg(long)]
    pub max_steps: Option<u32>,
    /// Which monitor to work on: pointer (default), primary, all, or a number from 1 (see `ghostwright monitors`)
    #[arg(long)]
    pub monitor: Option<String>,
    /// Do not draw the on-screen overlay
    #[arg(long)]
    pub no_overlay: bool,
    /// drive (default) | dry-run (show, don't act) | guide (explain and point, never act) |
    /// background (accessibility controls only)
    #[arg(long)]
    pub mode: Option<String>,
    /// Write per-action timings to a local file (see `ghostwright replay`)
    #[arg(long)]
    pub latency_log: bool,
    /// Always ask the model, even for simple requests like "scroll down" or "open firefox"
    #[arg(long)]
    pub no_instant: bool,
    /// Approve risky actions without asking
    #[arg(long, short = 'y')]
    pub yes: bool,
    /// JSON script for `--provider mock`: [{"text":"..","tool_calls":[{"name":"click","input":{..}}]}]
    #[arg(long)]
    pub mock_script: Option<PathBuf>,
}

pub fn load_config(common: &CommonOpts, m: &ModelOpts) -> Result<Config> {
    let mut cfg = Config::load_or_default(common.config.as_deref()).map_err(|e| anyhow!("{e}"))?;
    if let Some(p) = &m.provider {
        cfg.provider.kind = p.parse::<ProviderKind>().map_err(|e| anyhow!("{e}"))?;
    }
    if m.model.is_some() {
        cfg.provider.model = m.model.clone();
    }
    if m.base_url.is_some() {
        cfg.provider.base_url = m.base_url.clone();
    }
    if m.api_key_env.is_some() {
        cfg.provider.api_key_env = m.api_key_env.clone();
    }
    if let Some(s) = &m.speed {
        cfg.agent.speed = s.parse::<SpeedProfile>().map_err(|e| anyhow!("{e}"))?;
    }
    if let Some(v) = m.mouse_speed {
        cfg.agent.mouse_speed = v;
    }
    if let Some(v) = m.max_steps {
        cfg.agent.max_steps = v;
    }
    if let Some(mon) = &m.monitor {
        // Validate early so a typo is an error, not a silent fallback.
        mon.parse::<ghostwright_core::monitors::MonitorChoice>()
            .map_err(|e| anyhow!("{e}"))?;
        cfg.agent.monitor = mon.clone();
    }
    if m.no_overlay {
        cfg.agent.show_overlay = false;
    }
    if let Some(mode) = &m.mode {
        cfg.agent.mode = mode
            .parse::<ghostwright_core::config::InputMode>()
            .map_err(|e| anyhow!("{e}"))?;
    }
    if m.latency_log {
        cfg.agent.latency_log = true;
    }
    if m.no_instant {
        cfg.agent.instant_commands = false;
    }
    Ok(cfg)
}

pub fn build_platform(choice: PlatformChoice) -> Result<Arc<dyn Platform>> {
    match choice {
        PlatformChoice::Mock => Ok(Arc::new(MockPlatform::new(1280, 720))),
        PlatformChoice::Auto => {
            ghostwright_platform::default_platform().map_err(|e| anyhow!("{e}"))
        }
    }
}

pub fn build_model(cfg: &Config, m: &ModelOpts) -> Result<Arc<dyn ModelProvider>> {
    if cfg.provider.kind == ProviderKind::Mock {
        let provider = match &m.mock_script {
            Some(path) => {
                let text = std::fs::read_to_string(path)
                    .with_context(|| format!("reading {}", path.display()))?;
                MockProvider::from_json(&text).map_err(|e| anyhow!("{e}"))?
            }
            None => MockProvider::from_json(
                r#"[{"text": "Mock provider: nothing to do.", "tool_calls": []}]"#,
            )
            .map_err(|e| anyhow!("{e}"))?,
        };
        return Ok(Arc::new(provider));
    }
    ghostwright_models::build_provider(&cfg.provider).map_err(|e| anyhow!("{e}"))
}

pub struct Screen {
    pub overlay: Arc<dyn Overlay>,
    pub x11: Option<Arc<X11Overlay>>,
}

/// Start the on-screen overlay if possible; otherwise carry on without one.
pub fn build_overlay(cfg: &Config, choice: PlatformChoice) -> Screen {
    if !cfg.agent.show_overlay || choice == PlatformChoice::Mock {
        return Screen {
            overlay: Arc::new(NullOverlay),
            x11: None,
        };
    }
    match X11Overlay::start(None) {
        Ok(o) => Screen {
            overlay: o.clone(),
            x11: Some(o),
        },
        Err(e) => {
            tracing::warn!("overlay unavailable ({e}); continuing without it");
            Screen {
                overlay: Arc::new(NullOverlay),
                x11: None,
            }
        }
    }
}

/// Asks on the terminal before risky actions.
pub struct TtyConfirmer;

impl Confirmer for TtyConfirmer {
    fn confirm(&self, action: &Action, reason: &str) -> bool {
        if !std::io::stdin().is_terminal() {
            return false;
        }
        eprint!(
            "\nGhostwright wants to run `{}` — {reason}.\nAllow? [y/N] ",
            action.name()
        );
        let _ = std::io::stderr().flush();
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line).is_ok()
            && matches!(line.trim().to_lowercase().as_str(), "y" | "yes")
    }
}

pub fn confirmer(yes: bool) -> Arc<dyn Confirmer> {
    if yes {
        Arc::new(ghostwright_core::executor::AutoConfirm)
    } else {
        Arc::new(TtyConfirmer)
    }
}

/// A confirmer that asks "Allow?" where you can see it: on the top bar with Allow / Deny buttons
/// (when there is one) and in the terminal output, and that a spoken "yes" / "no" can answer
/// (give the returned broker to the voice controller). Nothing is approved without an answer;
/// silence or Stop means no. With `yes` (`--yes`) everything is approved and nothing is asked.
pub fn asking_confirmer(
    cfg: &Config,
    yes: bool,
    x11: Option<&Arc<X11Overlay>>,
) -> (
    Arc<dyn Confirmer>,
    Option<Arc<ghostwright_core::confirm::ConfirmBroker>>,
) {
    use ghostwright_core::confirm::ConfirmBroker;
    if yes {
        return (Arc::new(ghostwright_core::executor::AutoConfirm), None);
    }
    let broker = Arc::new(ConfirmBroker::new(std::time::Duration::from_secs(
        cfg.agent.confirm_timeout_s.max(1),
    )));
    let bar = x11.cloned();
    broker.on_change(move |p| {
        if let Some(o) = &bar {
            o.set_confirm(p.map(|q| q.prompt()));
        }
        if let Some(q) = p {
            eprintln!("\n? {} Say yes or no, or press Allow / Deny.", q.prompt());
        }
    });
    if let Some(o) = x11 {
        let b = broker.clone();
        o.on_confirm(move |allow| {
            b.resolve(allow);
        });
    }
    (broker.clone() as Arc<dyn Confirmer>, Some(broker))
}

pub type Stopper = Arc<dyn Fn(&'static str) + Send + Sync>;

/// Everything that can abort running sessions from outside the model loop:
/// double-Escape, Ctrl+Space, and the overlay's Stop button.
pub struct Guards {
    x11: Option<Arc<X11Overlay>>,
    _kill: Option<KillSwitch>,
}

impl Guards {
    pub fn install(x11: Option<&Arc<X11Overlay>>, real_desktop: bool, stop: Stopper) -> Self {
        let kill = if real_desktop {
            let f = stop.clone();
            match watch::spawn(move |t| match t {
                Trigger::DoubleEscape => f("stopped: Escape pressed twice"),
                Trigger::SessionHotkey => f("stopped: session hotkey"),
            }) {
                Ok(k) => Some(k),
                Err(e) => {
                    tracing::warn!("keyboard kill switch unavailable: {e}");
                    None
                }
            }
        } else {
            None
        };
        if let Some(o) = x11 {
            let f = stop.clone();
            o.on_stop(move || f("stopped: Stop button"));
        }
        Self {
            x11: x11.cloned(),
            _kill: kill,
        }
    }

    /// Show/hide the Stop button in the top bar.
    pub fn set_active(&self, active: bool) {
        if let Some(o) = &self.x11 {
            let _ = o.set_stop_button(active);
        }
    }
}

/// Stand-in provider when no model is configured: direct control still works,
/// only agent tasks fail (with a clear message).
pub struct NoModel(pub String);

#[async_trait::async_trait]
impl ModelProvider for NoModel {
    fn name(&self) -> &str {
        "none"
    }
    fn model(&self) -> &str {
        "none"
    }
    async fn stream(
        &self,
        _req: ghostwright_core::model::ModelRequest,
    ) -> ghostwright_core::Result<ghostwright_core::model::ChunkStream> {
        Err(ghostwright_core::Error::Config(self.0.clone()))
    }
}

/// Build the model; on failure return a disabled provider plus the reason.
/// The decider for `voice.ignore_unaddressed`: the offline rules, or (with `decider.kind =
/// "provider"`) a model that falls back to the rules on a timeout. `None` when the feature is off.
pub fn build_decider(
    cfg: &Config,
    m: &ModelOpts,
) -> Option<Arc<dyn ghostwright_core::decide::Decider>> {
    use ghostwright_core::config::DeciderKind;
    use ghostwright_core::decide::{HeuristicDecider, ModelDecider};
    if !cfg.voice.ignore_unaddressed {
        return None;
    }
    let rules = HeuristicDecider::new(cfg.voice.wake_words.clone());
    if cfg.decider.kind == DeciderKind::Heuristic {
        return Some(Arc::new(rules));
    }
    let mut c = cfg.clone();
    if cfg.decider.model.is_some() {
        c.provider.model = cfg.decider.model.clone();
    }
    match build_model(&c, m) {
        Ok(model) => Some(Arc::new(ModelDecider::new(
            model,
            rules,
            std::time::Duration::from_millis(cfg.decider.timeout_ms.max(50)),
        ))),
        Err(e) => {
            eprintln!("note: decision model unavailable ({e}); using the offline rules");
            Some(Arc::new(rules))
        }
    }
}

pub fn build_model_lenient(
    cfg: &Config,
    m: &ModelOpts,
) -> (Arc<dyn ModelProvider>, Option<String>) {
    match build_model(cfg, m) {
        Ok(p) => (p, None),
        Err(e) => {
            let msg = format!("no model available: {e}");
            (Arc::new(NoModel(msg.clone())), Some(msg))
        }
    }
}

#[cfg(test)]
mod confirm_tests {
    use super::*;
    use ghostwright_core::action::Action;

    fn type_action() -> Action {
        Action::Type { text: "x".into() }
    }

    #[test]
    fn yes_approves_without_asking_and_gives_voice_nothing_to_answer() {
        let (c, broker) = asking_confirmer(&Config::default(), true, None);
        assert!(c.confirm(&type_action(), "r"));
        assert!(broker.is_none());
    }

    #[test]
    fn without_yes_nothing_is_approved_until_someone_answers() {
        let mut cfg = Config::default();
        cfg.agent.confirm_timeout_s = 1;
        let (c, broker) = asking_confirmer(&cfg, false, None);
        let broker = broker.expect("a broker to answer through");
        // Nobody answers: the one-second timeout is a no.
        assert!(!c.confirm(&type_action(), "r"));
        // Someone answers: allowed.
        let b = broker.clone();
        let h = std::thread::spawn(move || {
            while b.pending().is_none() {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            b.resolve(true)
        });
        cfg.agent.confirm_timeout_s = 30;
        broker.set_timeout(std::time::Duration::from_secs(30));
        assert!(c.confirm(&type_action(), "r"));
        assert!(h.join().unwrap());
    }
}

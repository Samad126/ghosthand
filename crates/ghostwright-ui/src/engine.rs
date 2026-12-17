//! The bridge between the UI thread and the agent runtime.
//!
//! The UI never blocks: it reads a snapshot from [`Shared`] each frame and calls
//! `engine.*` methods that spawn work onto a background Tokio runtime.

use crate::timeline::Timeline;
use ghostwright_agent::{Agent, Session, StartOptions};
use ghostwright_core::config::{Config, ProviderKind, SpeedProfile};
use ghostwright_core::event::SessionState;
use ghostwright_core::executor::AutoConfirm;
use ghostwright_core::frame::EncodedImage;
use ghostwright_core::overlay::{NullOverlay, Overlay};
use ghostwright_core::platform::Platform;
use ghostwright_models::MockProvider;
use ghostwright_overlay::X11Overlay;
use ghostwright_platform::watch::{self, KillSwitch};
use ghostwright_voice::{VoiceController, VoiceEvent};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::sync::mpsc;

/// What the UI is showing about the current/last run.
#[derive(Default)]
pub struct Shared {
    pub timeline: Timeline,
    pub task: String,
    /// `None` = nothing has run yet.
    pub state: Option<SessionState>,
    pub started: Option<Instant>,
    pub finished_after_ms: Option<u64>,
    /// Newest frame the agent looked at; the UI takes it when it builds a texture.
    pub new_frame: Option<EncodedImage>,
    pub real_screen: Option<(u32, u32)>,
    /// The desktop area the newest preview frame shows (one monitor, or all).
    pub frame_view: Option<ghostwright_core::geometry::Rect>,
    /// A problem starting a run (missing key, no display…), shown as a banner.
    pub problem: Option<String>,
    pub listening: bool,
    pub heard: Vec<String>,
}

#[derive(Clone)]
pub struct RunSettings {
    pub config: Config,
    /// Used for this run only; never written to disk.
    pub session_key: Option<String>,
    pub speed: SpeedProfile,
    pub auto_approve: bool,
}

pub struct Engine {
    rt: tokio::runtime::Runtime,
    pub shared: Arc<Mutex<Shared>>,
    ctx: eframe::egui::Context,
    current: Arc<Mutex<Option<Session>>>,
    overlay: Arc<Mutex<Option<Arc<X11Overlay>>>>,
    /// Risky actions wait here for Allow / Deny (the bar, the window or a spoken yes / no).
    confirms: Arc<ghostwright_core::confirm::ConfirmBroker>,
    kill: Mutex<Option<KillSwitch>>,
    voice: Mutex<Option<VoiceRun>>,
    /// The settings the voice hotkey starts listening with (those of the last Listen / Save).
    remembered: Mutex<Option<(RunSettings, bool)>>,
    hotkey: Mutex<Option<KillSwitch>>,
}

struct VoiceRun {
    task: tokio::task::JoinHandle<()>,
    mic: ghostwright_voice::mic::Mic,
}

impl Engine {
    pub fn new(ctx: eframe::egui::Context) -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(3)
            .thread_name("ghostwright-engine")
            .enable_all()
            .build()
            .expect("tokio runtime");
        let current: Arc<Mutex<Option<Session>>> = Arc::new(Mutex::new(None));
        // Double-Escape / Ctrl+Space stop the current run even when the UI is minimised.
        let kill = {
            let c = current.clone();
            watch::spawn(move |_| {
                if let Some(s) = c.lock().unwrap().as_ref() {
                    s.stop("stopped from the keyboard");
                }
            })
            .ok()
        };
        let overlay: Arc<Mutex<Option<Arc<X11Overlay>>>> = Arc::new(Mutex::new(None));
        let confirms = Arc::new(ghostwright_core::confirm::ConfirmBroker::new(
            std::time::Duration::from_secs(60),
        ));
        {
            // Show the question on the bar and wake the window; both buttons answer the same one.
            let (ov, c) = (overlay.clone(), ctx.clone());
            confirms.on_change(move |p| {
                if let Some(o) = ov.lock().unwrap().as_ref() {
                    o.set_confirm(p.map(|q| q.prompt()));
                }
                c.request_repaint();
            });
        }
        Self {
            rt,
            shared: Arc::new(Mutex::new(Shared::default())),
            ctx,
            current,
            overlay,
            confirms,
            kill: Mutex::new(kill),
            voice: Mutex::new(None),
            remembered: Mutex::new(None),
            hotkey: Mutex::new(None),
        }
    }

    /// The question waiting for Allow / Deny, if any.
    pub fn pending_confirm(&self) -> Option<ghostwright_core::confirm::PendingConfirm> {
        self.confirms.pending()
    }

    /// Answer the waiting question (the buttons in the window).
    pub fn answer_confirm(&self, allow: bool) {
        self.confirms.resolve(allow);
    }

    pub fn has_keyboard_kill_switch(&self) -> bool {
        self.kill.lock().unwrap().is_some()
    }

    fn set_problem(&self, msg: impl Into<String>) {
        self.shared.lock().unwrap().problem = Some(msg.into());
        self.ctx.request_repaint();
    }

    pub fn clear_problem(&self) {
        self.shared.lock().unwrap().problem = None;
    }

    fn overlay(&self, cfg: &Config) -> Arc<dyn Overlay> {
        if !cfg.agent.show_overlay {
            return Arc::new(NullOverlay);
        }
        let mut g = self.overlay.lock().unwrap();
        if g.is_none() {
            match X11Overlay::start(None) {
                Ok(o) => {
                    let c = self.current.clone();
                    o.on_stop(move || {
                        if let Some(s) = c.lock().unwrap().as_ref() {
                            s.stop("stopped with the Stop button");
                        }
                    });
                    let b = self.confirms.clone();
                    o.on_confirm(move |allow| {
                        b.resolve(allow);
                    });
                    *g = Some(o);
                }
                Err(e) => tracing::warn!("overlay unavailable: {e}"),
            }
        }
        match g.as_ref() {
            Some(o) => o.clone(),
            None => Arc::new(NullOverlay),
        }
    }

    fn set_overlay_active(&self, active: bool) {
        if let Some(o) = self.overlay.lock().unwrap().as_ref() {
            let _ = o.set_stop_button(active);
        }
    }

    fn build_agent(&self, s: &RunSettings) -> Result<(Agent, Arc<dyn Platform>), String> {
        let platform = ghostwright_platform::default_platform().map_err(|e| e.to_string())?;
        let mut cfg = s.config.clone();
        cfg.agent.speed = s.speed;
        if let Some(k) = &s.session_key {
            if !k.trim().is_empty() {
                cfg.provider.api_key = Some(k.trim().to_string());
            }
        }
        let provider: Arc<dyn ghostwright_core::model::ModelProvider> = if cfg.provider.kind
            == ProviderKind::Mock
        {
            Arc::new(
                MockProvider::from_json(
                    r#"[{"text":"Dry run: I will move the pointer around but click nothing.","tool_calls":[{"name":"mouse_move","input":{"x":300,"y":300}},{"name":"wait","input":{"ms":1200}},{"name":"mouse_move","input":{"x":700,"y":420}}]},
                        {"text":"That is the whole demonstration.","tool_calls":[{"name":"wait","input":{"ms":1500}}]},
                        {"text":"","tool_calls":[{"name":"done","input":{"summary":"Dry run finished. Nothing was clicked or typed."}}]}]"#,
                )
                .map_err(|e| e.to_string())?,
            )
        } else {
            ghostwright_models::build_provider(&cfg.provider).map_err(|e| e.to_string())?
        };
        let overlay = self.overlay(&cfg);
        let mut agent = Agent::new(platform.clone(), provider, cfg).with_overlay(overlay);
        if s.auto_approve {
            agent = agent.with_confirmer(Arc::new(AutoConfirm));
        } else {
            self.confirms.set_timeout(std::time::Duration::from_secs(
                s.config.agent.confirm_timeout_s.max(1),
            ));
            agent = agent.with_confirmer(self.confirms.clone());
        }
        Ok((agent, platform))
    }

    /// Start a run from typed text.
    pub fn run(&self, task: String, s: RunSettings) {
        self.clear_problem();
        if self.is_running() {
            return;
        }
        match self.build_agent(&s) {
            Ok((agent, platform)) => {
                let real = platform.screen_info().ok().map(|i| (i.width, i.height));
                let session = {
                    let _g = self.rt.enter();
                    agent.start(
                        task,
                        StartOptions {
                            emit_frames: true,
                            ..Default::default()
                        },
                    )
                };
                self.attach(&session, real);
            }
            Err(e) => self.set_problem(e),
        }
    }

    /// Follow a session: reset the view and stream its events into [`Shared`].
    fn attach(&self, session: &Session, real: Option<(u32, u32)>) {
        *self.current.lock().unwrap() = Some(session.clone());
        {
            let mut sh = self.shared.lock().unwrap();
            sh.timeline = Timeline::default();
            sh.task = session.task().to_string();
            sh.state = Some(SessionState::Running);
            sh.started = Some(Instant::now());
            sh.finished_after_ms = None;
            sh.new_frame = None;
            if real.is_some() {
                sh.real_screen = real;
            }
        }
        self.set_overlay_active(true);
        let shared = self.shared.clone();
        let ctx = self.ctx.clone();
        let (backlog, mut rx) = session.subscribe();
        let sess = session.clone();
        let overlay_handle = self.overlay.lock().unwrap().clone();
        let current = self.current.clone();
        self.rt.spawn(async move {
            let started = Instant::now();
            let apply = |ev: ghostwright_core::event::Event| -> bool {
                let mut sh = shared.lock().unwrap();
                let at = started.elapsed().as_millis() as u64;
                let mut terminal = false;
                match &ev {
                    ghostwright_core::event::Event::Frame { image, view } => {
                        sh.new_frame = Some(image.clone());
                        if view.is_some() {
                            sh.frame_view = *view;
                        }
                    }
                    ghostwright_core::event::Event::State { state } => {
                        sh.state = Some(*state);
                        if state.is_terminal() {
                            sh.finished_after_ms = Some(at);
                            terminal = true;
                        }
                    }
                    _ => {}
                }
                sh.timeline.reduce(&ev, at);
                drop(sh);
                ctx.request_repaint();
                terminal
            };
            let mut done = false;
            for ev in backlog {
                done |= apply(ev);
            }
            while !done {
                match rx.recv().await {
                    Ok(ev) => done = apply(ev),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(_) => break,
                }
            }
            // Only the session that is still current may clear the shared handle / overlay.
            let mut cur = current.lock().unwrap();
            if cur.as_ref().is_some_and(|c| c.id() == sess.id()) {
                *cur = None;
                if let Some(o) = overlay_handle {
                    let _ = o.set_stop_button(false);
                }
            }
            ctx.request_repaint();
        });
    }

    /// Clear a finished task from the Run page so a new one can be started. Does nothing while a
    /// task is running (it would hide what the agent is doing); voice listening is untouched.
    pub fn new_task(&self) -> bool {
        if self.is_running() {
            return false;
        }
        *self.current.lock().unwrap() = None;
        let mut sh = self.shared.lock().unwrap();
        sh.timeline = Timeline::default();
        sh.task.clear();
        sh.state = None;
        sh.started = None;
        sh.finished_after_ms = None;
        sh.new_frame = None;
        sh.frame_view = None;
        sh.problem = None;
        drop(sh);
        self.ctx.request_repaint();
        true
    }

    pub fn is_running(&self) -> bool {
        self.current
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|s| !s.state().is_terminal())
    }

    pub fn state(&self) -> Option<SessionState> {
        self.shared.lock().unwrap().state
    }

    pub fn stop(&self) {
        if let Some(s) = self.current.lock().unwrap().as_ref() {
            s.stop("stopped by you");
        }
    }

    pub fn pause(&self) {
        if let Some(s) = self.current.lock().unwrap().as_ref() {
            s.pause();
        }
    }

    pub fn resume(&self) {
        if let Some(s) = self.current.lock().unwrap().as_ref() {
            s.resume();
        }
    }

    /// Steer the running task.
    pub fn say(&self, text: String) {
        if let Some(s) = self.current.lock().unwrap().as_ref() {
            s.send_message(text);
        }
    }

    /// Remember the settings the voice hotkey should listen with.
    pub fn remember(&self, s: RunSettings, early: bool) {
        *self.remembered.lock().unwrap() = Some((s, early));
    }

    /// Watch for the voice hotkey (`None` or blank turns it off). Replaces any earlier one.
    /// Returns what is wrong with the combination, if anything.
    pub fn set_hotkey(self: &Arc<Self>, text: Option<&str>) -> Result<(), String> {
        *self.hotkey.lock().unwrap() = None;
        let Some(text) = text.map(str::trim).filter(|t| !t.is_empty()) else {
            return Ok(());
        };
        let chord = ghostwright_platform::watch::Chord::parse(text)?;
        // A weak reference: the watcher lives inside the engine and must not keep it alive.
        let me = Arc::downgrade(self);
        let watch = ghostwright_platform::watch::spawn_hotkey(None, chord, move || {
            if let Some(e) = me.upgrade() {
                e.toggle_listening();
            }
        })
        .map_err(|e| e.to_string())?;
        *self.hotkey.lock().unwrap() = Some(watch);
        Ok(())
    }

    /// What the voice hotkey does: stop listening if it is on, else start it.
    pub fn toggle_listening(self: &Arc<Self>) {
        if self.is_listening() {
            self.stop_listening();
        } else {
            let remembered = self.remembered.lock().unwrap().clone();
            match remembered {
                Some((s, early)) => self.start_listening(s, early),
                None => self.set_problem(
                    "Open Ghostwright once so it knows your settings, then try the hotkey again",
                ),
            }
        }
        // The key was pressed in another application: wake the window so it shows the change.
        self.ctx.request_repaint();
    }

    pub fn is_listening(&self) -> bool {
        self.voice.lock().unwrap().is_some()
    }

    pub fn start_listening(self: &Arc<Self>, s: RunSettings, early: bool) {
        self.clear_problem();
        if self.is_listening() {
            return;
        }
        let (agent, platform) = match self.build_agent(&s) {
            Ok(a) => a,
            Err(e) => return self.set_problem(e),
        };
        let stt = match ghostwright_voice::build_stt(&s.config.voice) {
            Ok(s) => s,
            Err(e) => return self.set_problem(e.to_string()),
        };
        if stt.name() == "local-stt" {
            // Say so once: no key was needed because a local server answered.
            self.shared
                .lock()
                .unwrap()
                .heard
                .push("using the Whisper server on this computer".into());
        }
        let (mic, audio) =
            match ghostwright_voice::mic::Mic::start(s.config.voice.mic_command.as_deref()) {
                Ok(m) => m,
                Err(e) => return self.set_problem(e.to_string()),
            };
        let real = platform.screen_info().ok().map(|i| (i.width, i.height));
        let me = self.clone();
        let handle = self.rt.handle().clone();
        let speaker = match ghostwright_voice::build_tts(&s.config.voice) {
            Ok(t) => t.map(|t| {
                Arc::new(ghostwright_voice::Speaker::new(
                    t,
                    s.config.voice.tts_max_chars,
                ))
            }),
            Err(e) => return self.set_problem(e.to_string()),
        };
        let mut controller = VoiceController::new(agent, stt, s.config.voice.clone())
            .start_while_speaking(early)
            .on_session(move |sess| {
                let _g = handle.enter();
                me.attach(sess, real);
            });
        if let Some(sp) = speaker {
            controller = controller.with_speaker(sp);
        }
        controller = controller.with_confirms(self.confirms.clone());
        let (etx, mut erx) = mpsc::unbounded_channel();
        let shared = self.shared.clone();
        let ctx = self.ctx.clone();
        let bar_overlay = self.overlay.lock().unwrap().clone();
        if let Some(o) = &bar_overlay {
            // The "Stop listening" button in the bar. A weak reference: the overlay lives inside
            // the engine and must not keep it alive.
            let me = Arc::downgrade(self);
            let repaint = self.ctx.clone();
            o.on_stop_listening(move || {
                if let Some(e) = me.upgrade() {
                    e.stop_listening();
                    repaint.request_repaint();
                }
            });
            o.set_listening(true);
        }
        self.rt.spawn(async move {
            while let Some(e) = erx.recv().await {
                // Live transcript in the floating top bar.
                if let (Some(o), VoiceEvent::Partial(t) | VoiceEvent::Transcript(t)) =
                    (&bar_overlay, &e)
                {
                    let _ = o.draw(ghostwright_core::overlay::OverlayItem::Bar { text: t.clone() });
                }
                let line = match e {
                    VoiceEvent::Partial(t) => format!("… {t}"),
                    VoiceEvent::Transcript(t) => format!("“{t}”"),
                    VoiceEvent::Command(c) => format!("command: {c:?}").to_lowercase(),
                    VoiceEvent::Ignored(t) => format!("not for me, ignored: {t}"),
                    VoiceEvent::Answered(a) => {
                        format!("answered: {}", if a { "allowed" } else { "refused" })
                    }
                    VoiceEvent::Error(e) => format!("voice error: {e}"),
                    _ => continue,
                };
                let mut sh = shared.lock().unwrap();
                // A partial replaces the previous partial instead of stacking up.
                if line.starts_with('…') && sh.heard.last().is_some_and(|l| l.starts_with('…'))
                {
                    sh.heard.pop();
                }
                sh.heard.push(line);
                let n = sh.heard.len();
                if n > 6 {
                    sh.heard.drain(..n - 6);
                }
                drop(sh);
                ctx.request_repaint();
            }
        });
        let task = self.rt.spawn(async move {
            controller.run(audio, etx).await;
        });
        *self.voice.lock().unwrap() = Some(VoiceRun { task, mic });
        let mut sh = self.shared.lock().unwrap();
        sh.listening = true;
        sh.heard.clear();
    }

    pub fn stop_listening(&self) {
        if let Some(mut v) = self.voice.lock().unwrap().take() {
            v.mic.stop();
            v.task.abort();
        }
        self.shared.lock().unwrap().listening = false;
        if let Some(o) = self.overlay.lock().unwrap().as_ref() {
            o.set_listening(false);
            if !self.is_running() {
                let _ = o.draw(ghostwright_core::overlay::OverlayItem::Bar {
                    text: String::new(),
                });
            }
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop();
        self.stop_listening();
        if let Some(o) = self.overlay.lock().unwrap().take() {
            o.shutdown();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_task_clears_a_finished_task_and_keeps_listening() {
        let e = Engine::new(eframe::egui::Context::default());
        {
            let mut sh = e.shared.lock().unwrap();
            sh.task = "Find the largest file".into();
            sh.state = Some(SessionState::Finished);
            sh.started = Some(Instant::now());
            sh.finished_after_ms = Some(17_000);
            sh.problem = Some("an old problem".into());
            sh.listening = true;
            sh.heard.push("\u{201c}hello\u{201d}".into());
        }
        assert!(e.new_task());
        let sh = e.shared.lock().unwrap();
        assert!(sh.task.is_empty() && sh.state.is_none() && sh.started.is_none());
        assert!(sh.finished_after_ms.is_none() && sh.problem.is_none());
        assert!(
            sh.listening && sh.heard.len() == 1,
            "voice listening carries on"
        );
    }
}

use crate::engine::{Engine, RunSettings, Shared};
use crate::theme::*;
use crate::timeline::{ActionStatus, Row};
use crate::widgets::*;
use eframe::egui::{
    self, Align, Color32, CornerRadius, Frame, Layout, Margin, RichText, ScrollArea, Sense, Stroke,
    StrokeKind, TextEdit, Ui, Vec2,
};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use veilrig_cli::doctor::{self, Check, Level};
use veilrig_core::config::{Config, ProviderKind, SpeedProfile, SttKind};
use veilrig_core::event::SessionState;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Run,
    Settings,
    Check,
}

const EXAMPLES: &[&str] = &[
    "Open the calculator and work out 17 × 23",
    "Find the largest file in my Downloads folder and tell me its name",
    "Open a new browser window and search for the weather in Baku",
];

const SPEEDS: [(&str, SpeedProfile); 3] = [
    ("Careful", SpeedProfile::Careful),
    ("Default", SpeedProfile::Default),
    ("Fastest", SpeedProfile::Fastest),
];

pub struct App {
    engine: Arc<Engine>,
    page: Page,
    input: String,
    cfg: Config,
    cfg_text_blocked: String,
    session_key: String,
    /// A key for the current provider is saved in `secrets.toml`.
    key_saved: bool,
    /// A speech-to-text key typed in Settings (kept on Save).
    voice_key: String,
    /// `(secret name, a key is saved under it)` for the speech key, reloaded when the name changes.
    voice_key_cache: (String, bool),
    speed_idx: usize,
    minimize_on_run: bool,
    auto_approve: bool,
    early_voice: bool,
    preview: Option<egui::TextureHandle>,
    checks: Arc<Mutex<Option<Vec<Check>>>>,
    checking: bool,
    notice: Option<(String, Instant)>,
    was_running: bool,
    we_minimized: bool,
    monitors: Vec<veilrig_core::monitors::MonitorInfo>,
    speech: crate::speech::SpeechModels,
    /// Put the cursor in the message box on the next frame (after "New task").
    focus_input: bool,
    /// The voice hotkey as typed in Settings (blank = off).
    hotkey_text: String,
    /// Why the hotkey could not be set up, shown under the field.
    hotkey_problem: Option<String>,
    /// Settings > Voice hotkey > Record is waiting for the next key combination.
    recording_hotkey: bool,
    updater: crate::updater::Updater,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        apply(&cc.egui_ctx);
        let cfg = Config::load_or_default(None).unwrap_or_default();
        let speed_idx = SPEEDS
            .iter()
            .position(|(_, s)| *s == cfg.agent.speed)
            .unwrap_or(1);
        let mut app = Self {
            engine: Arc::new(Engine::new(cc.egui_ctx.clone())),
            page: Page::Run,
            input: String::new(),
            cfg_text_blocked: cfg.safety.blocked_window_titles.join("\n"),
            early_voice: cfg.agent.start_while_speaking,
            cfg,
            session_key: String::new(),
            key_saved: false,
            speed_idx,
            minimize_on_run: true,
            auto_approve: false,
            preview: None,
            checks: Arc::new(Mutex::new(None)),
            checking: false,
            notice: None,
            was_running: false,
            we_minimized: false,
            monitors: veilrig_platform::query_monitors(None).unwrap_or_default(),
            speech: Default::default(),
            voice_key: String::new(),
            voice_key_cache: (String::new(), false),
            focus_input: false,
            hotkey_text: String::new(),
            hotkey_problem: None,
            recording_hotkey: false,
            updater: Default::default(),
        };
        app.hotkey_text = app.cfg.voice.hotkey.clone().unwrap_or_default();
        app.apply_hotkey();
        app.key_saved = veilrig_core::secrets::load(&app.cfg.provider.key_name()).is_some();
        if app.cfg.update.check {
            app.updater.check(&cc.egui_ctx);
        }
        app
    }

    /// While recording: turn the next key combination into a hotkey string like `ctrl+alt+v`.
    fn capture_hotkey(&mut self, ctx: &egui::Context) {
        ctx.request_repaint();
        let events = ctx.input(|i| i.events.clone());
        for e in events {
            let egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = e
            else {
                continue;
            };
            if key == egui::Key::Escape {
                self.recording_hotkey = false;
                return;
            }
            let Some(name) = hotkey_key_name(key) else {
                continue; // a key a hotkey cannot use: keep waiting
            };
            let mut parts: Vec<&str> = vec![];
            if modifiers.ctrl {
                parts.push("ctrl");
            }
            if modifiers.alt {
                parts.push("alt");
            }
            if modifiers.shift {
                parts.push("shift");
            }
            parts.push(&name);
            let text = parts.join("+");
            // Only a usable combination ends the recording; a bad one says why and keeps waiting.
            match veilrig_platform::watch::Chord::parse(&text) {
                Ok(_) => {
                    self.hotkey_text = text;
                    self.hotkey_problem = None;
                    self.recording_hotkey = false;
                }
                Err(e) => self.hotkey_problem = Some(e),
            }
            return;
        }
    }

    /// Tell the engine what to listen with and (re)start the voice hotkey from the settings.
    fn apply_hotkey(&mut self) {
        self.engine.remember(self.settings(), self.early_voice);
        let text = self.hotkey_text.trim().to_string();
        self.cfg.voice.hotkey = (!text.is_empty()).then(|| text.clone());
        self.hotkey_problem = self.engine.set_hotkey(Some(&text)).err();
    }

    fn settings(&self) -> RunSettings {
        let mut config = self.cfg.clone();
        config.safety.blocked_window_titles = self.blocked_list();
        RunSettings {
            config,
            session_key: (!self.session_key.trim().is_empty()).then(|| self.session_key.clone()),
            speed: SPEEDS[self.speed_idx].1,
            auto_approve: self.auto_approve,
        }
    }

    fn blocked_list(&self) -> Vec<String> {
        self.cfg_text_blocked
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(String::from)
            .collect()
    }

    fn submit(&mut self) {
        let text = self.input.trim().to_string();
        if text.is_empty() {
            return;
        }
        self.input.clear();
        if self.engine.is_running() {
            self.engine.say(text);
        } else {
            self.engine.remember(self.settings(), self.early_voice);
            self.engine.run(text, self.settings());
        }
    }

    /// Per-frame housekeeping: new preview frame, minimise/restore around runs.
    fn pump(&mut self, ctx: &egui::Context) {
        let frame = self.engine.shared.lock().unwrap().new_frame.take();
        if let Some(img) = frame
            && let Ok(bytes) = img.bytes()
            && let Ok(d) = image::load_from_memory(&bytes)
        {
            let rgba = d.to_rgba8();
            let size = [rgba.width() as usize, rgba.height() as usize];
            let ci = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
            match &mut self.preview {
                Some(t) => t.set(ci, egui::TextureOptions::LINEAR),
                None => {
                    self.preview =
                        Some(ctx.load_texture("preview", ci, egui::TextureOptions::LINEAR))
                }
            }
        }
        let running = self.engine.is_running();
        if running && !self.was_running && self.minimize_on_run && self.page == Page::Run {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
            self.we_minimized = true;
        }
        if !running && self.was_running && self.we_minimized {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            self.we_minimized = false;
        }
        self.was_running = running;
        if running {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
        if let Some((_, at)) = &self.notice {
            if at.elapsed() > Duration::from_secs(4) {
                self.notice = None;
            } else {
                ctx.request_repaint_after(Duration::from_millis(500));
            }
        }
    }

    // ------------------------------------------------------------------ rail

    fn rail(&mut self, ui: &mut Ui) {
        ui.add_space(22.0);
        ui.horizontal(|ui| {
            ui.add_space(16.0);
            ui.label(
                RichText::new("veilrig")
                    .font(egui::FontId::new(16.0, mono()))
                    .color(TEXT),
            );
        });
        ui.horizontal(|ui| {
            ui.add_space(16.0);
            ui.label(
                RichText::new(format!("v{}", env!("CARGO_PKG_VERSION")))
                    .size(11.0)
                    .color(FAINT),
            );
        });
        ui.add_space(26.0);
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.spacing_mut().indent = 0.0;
            let inset = 10.0;
            for (page, name) in [
                (Page::Run, "Run"),
                (Page::Settings, "Settings"),
                (Page::Check, "Check"),
            ] {
                ui.horizontal(|ui| {
                    ui.add_space(inset);
                    ui.allocate_ui(Vec2::new(ui.available_width() - inset, 32.0), |ui| {
                        if nav_item(ui, name, self.page == page).clicked() {
                            self.page = page;
                            if page == Page::Settings {
                                // Docking/undocking changes the list; re-read it each visit.
                                self.monitors =
                                    veilrig_platform::query_monitors(None).unwrap_or_default();
                            }
                            if page == Page::Check
                                && !self.checking
                                && self.checks.lock().unwrap().is_none()
                            {
                                self.run_checks(ui.ctx());
                            }
                        }
                    });
                });
            }
        });
        ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
            ui.add_space(18.0);
            Frame::new()
                .inner_margin(Margin {
                    left: 16,
                    right: 8,
                    top: 0,
                    bottom: 0,
                })
                .show(ui, |ui| {
                    // bottom_up: the first thing added is the lowest on screen.
                    ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                        ui.spacing_mut().item_spacing.y = 3.0;
                        if self.engine.has_keyboard_kill_switch() {
                            ui.label(RichText::new("Esc Esc stops a run").size(11.0).color(FAINT));
                        }
                        ui.label(
                            RichText::new(format!(
                                "{} · {}",
                                provider_name(self.cfg.provider.kind),
                                self.cfg.provider.model()
                            ))
                            .size(11.0)
                            .color(FAINT),
                        );
                        ui.add_space(2.0);
                        let (dot, word) = self.state_badge();
                        status(ui, dot, word);
                    });
                });
        });
    }

    /// Clear the finished task and get ready for the next one.
    fn new_task(&mut self) {
        if self.engine.new_task() {
            self.preview = None;
            self.input.clear();
            self.focus_input = true;
            self.page = Page::Run;
        }
    }

    fn state_badge(&self) -> (Color32, &'static str) {
        if self.engine.is_listening() && !self.engine.is_running() {
            return (WARN, "listening");
        }
        match self.engine.state() {
            Some(SessionState::Running) => (BONE, "working"),
            Some(SessionState::Paused) => (WARN, "paused"),
            Some(SessionState::Failed) => (STOP, "failed"),
            _ => (OK, "ready"),
        }
    }

    // ------------------------------------------------------------------ run page

    fn run_page(&mut self, ui: &mut Ui) {
        let (task, state, started, finished_ms, problem, has_rows) = {
            let sh = self.engine.shared.lock().unwrap();
            (
                sh.task.clone(),
                sh.state,
                sh.started,
                sh.finished_after_ms,
                sh.problem.clone(),
                !sh.timeline.rows.is_empty(),
            )
        };
        let running = self.engine.is_running();
        let paused = state == Some(SessionState::Paused);

        // Header
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                label_caps(ui, if state.is_some() { "Task" } else { "New task" });
                let title = if task.is_empty() {
                    "Nothing running".to_string()
                } else {
                    task.clone()
                };
                ui.add(egui::Label::new(RichText::new(clip(&title, 90)).size(18.0)).truncate());
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !running && state.is_some() && secondary(ui, "New task", true).clicked() {
                    self.new_task();
                }
                if running {
                    if danger(ui, "Stop", true).clicked() {
                        self.engine.stop();
                    }
                    if secondary(ui, if paused { "Resume" } else { "Pause" }, true).clicked() {
                        if paused {
                            self.engine.resume();
                        } else {
                            self.engine.pause();
                        }
                    }
                }
                if let Some(s) = state {
                    let elapsed = match (started, finished_ms) {
                        (_, Some(ms)) => Duration::from_millis(ms),
                        (Some(t), None) => t.elapsed(),
                        _ => Duration::ZERO,
                    };
                    ui.label(
                        RichText::new(fmt_dur(elapsed))
                            .font(egui::FontId::new(12.5, mono()))
                            .color(MUTED),
                    );
                    let (c, w) = match s {
                        SessionState::Running => (BONE, "working"),
                        SessionState::Paused => (WARN, "paused"),
                        SessionState::Finished => (OK, "finished"),
                        SessionState::Stopped => (WARN, "stopped"),
                        SessionState::Failed => (STOP, "failed"),
                        SessionState::Pending => (MUTED, "starting"),
                    };
                    status(ui, c, w);
                }
            });
        });
        ui.add_space(6.0);
        rule(ui);
        ui.add_space(10.0);

        if let Some(q) = self.engine.pending_confirm() {
            // A risky action is waiting: the same Allow / Deny as on the on-screen bar.
            let mut answer = None;
            card(ui, |ui| {
                ui.label(RichText::new(q.prompt()).size(14.0).color(WARN));
                ui.label(
                    RichText::new("Say yes or no, or choose. No answer counts as no.")
                        .size(12.0)
                        .color(MUTED),
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if primary(ui, "Allow", true).clicked() {
                        answer = Some(true);
                    }
                    if secondary(ui, "Deny", true).clicked() {
                        answer = Some(false);
                    }
                });
            });
            if let Some(a) = answer {
                self.engine.answer_confirm(a);
            }
            ui.add_space(8.0);
        }

        if let Some(p) = problem {
            banner(ui, &p, || self.engine.clear_problem());
            ui.add_space(8.0);
        }

        // Composer pinned to the bottom.
        egui::Panel::bottom("composer")
            .frame(Frame::new().fill(BG))
            .show_separator_line(false)
            .show(ui, |ui| {
                ui.add_space(8.0);
                self.composer(ui, running);
            });

        // Preview on the right.
        egui::Panel::right("preview")
            .exact_size(372.0)
            .frame(Frame::new().fill(BG).inner_margin(Margin {
                left: 18,
                right: 0,
                top: 0,
                bottom: 0,
            }))
            .show_separator_line(false)
            .show(ui, |ui| self.preview_panel(ui));

        // Timeline fills the rest.
        egui::CentralPanel::default()
            .frame(Frame::new().fill(BG))
            .show(ui, |ui| {
                if has_rows {
                    let sh = self.engine.shared.lock().unwrap();
                    timeline_view(ui, &sh);
                } else {
                    self.empty_state(ui);
                }
            });
    }

    fn empty_state(&mut self, ui: &mut Ui) {
        ui.add_space(36.0);
        ui.label(RichText::new("What should Veilrig do?").size(24.0));
        ui.add_space(4.0);
        ui.label(RichText::new("Describe a task in plain words. It looks at the screen, then clicks and types for you.").color(MUTED));
        ui.add_space(26.0);
        label_caps(ui, "Try");
        ui.add_space(4.0);
        for ex in EXAMPLES {
            let (rect, resp) = ui.allocate_exact_size(
                Vec2::new(ui.available_width().min(560.0), 34.0),
                Sense::click(),
            );
            if resp.hovered() {
                ui.painter()
                    .rect_filled(rect, CornerRadius::same(R_SM), SURFACE);
            }
            ui.painter().text(
                rect.left_center() + Vec2::new(10.0, 0.0),
                egui::Align2::LEFT_CENTER,
                ex,
                egui::FontId::new(13.5, sans()),
                if resp.hovered() { TEXT } else { MUTED },
            );
            ui.painter().hline(
                rect.x_range(),
                rect.bottom(),
                Stroke::new(1.0, Color32::from_rgb(0x1f, 0x22, 0x25)),
            );
            if resp.clicked() {
                self.input = (*ex).to_string();
            }
            resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        }
        ui.add_space(26.0);
        label_caps(ui, "While it works");
        ui.add_space(6.0);
        for line in [
            "Type below to change course; it picks up your message before its next action.",
            "Press Escape twice, or use the red Stop button on screen, to halt it immediately.",
            "Moving the mouse yourself also stops it.",
        ] {
            ui.label(RichText::new(line).size(12.5).color(MUTED));
        }
    }

    fn composer(&mut self, ui: &mut Ui, running: bool) {
        let listening = self.engine.is_listening();
        Frame::new()
            .fill(SURFACE)
            .stroke(Stroke::new(1.0, LINE))
            .corner_radius(CornerRadius::same(R_MD))
            .inner_margin(Margin::same(12))
            .show(ui, |ui| {
                let hint = if running {
                    "Message the running task…"
                } else {
                    "Describe what you want done…"
                };
                let te = ui.add(
                    TextEdit::multiline(&mut self.input)
                        .hint_text(RichText::new(hint).color(FAINT))
                        .desired_rows(2)
                        .desired_width(f32::INFINITY)
                        .frame(Frame::NONE)
                        .font(egui::FontId::new(14.5, sans()))
                        .lock_focus(true),
                );
                if self.focus_input {
                    te.request_focus();
                    self.focus_input = false;
                }
                if te.has_focus()
                    && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
                {
                    self.submit();
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let mut idx = self.speed_idx;
                    if segmented(ui, &mut idx, &SPEEDS.map(|s| s.0)) {
                        self.speed_idx = idx;
                    }
                    ui.add_space(6.0);
                    ui.checkbox(
                        &mut self.minimize_on_run,
                        RichText::new("Hide this window while it works")
                            .size(12.0)
                            .color(MUTED),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let can = !self.input.trim().is_empty();
                        if primary(ui, if running { "Send" } else { "Run" }, can).clicked() {
                            self.submit();
                        }
                        if secondary(
                            ui,
                            if listening {
                                "Stop listening"
                            } else {
                                "Listen"
                            },
                            true,
                        )
                        .clicked()
                        {
                            if listening {
                                self.engine.stop_listening();
                            } else {
                                self.engine.remember(self.settings(), self.early_voice);
                                self.engine
                                    .start_listening(self.settings(), self.early_voice);
                            }
                        }
                    });
                });
                if listening {
                    let heard = self.engine.shared.lock().unwrap().heard.clone();
                    ui.add_space(4.0);
                    for l in heard.iter().rev().take(2).rev() {
                        ui.label(RichText::new(l).size(12.0).color(MUTED));
                    }
                    if heard.is_empty() {
                        ui.label(
                            RichText::new(
                                "Listening — say what you want done. Say “stop” to stop.",
                            )
                            .size(12.0)
                            .color(MUTED),
                        );
                    }
                }
            });
        ui.add_space(4.0);
        ui.label(
            RichText::new("Enter to send · Shift+Enter for a new line · Ctrl+N new task")
                .size(11.0)
                .color(FAINT),
        );
    }

    fn preview_panel(&mut self, ui: &mut Ui) {
        let (point, real, steps) = {
            let sh = self.engine.shared.lock().unwrap();
            // What the preview shows: one monitor's rectangle on the desktop, or the whole screen.
            let view = sh
                .frame_view
                .map(|v| (v.x, v.y, v.width, v.height))
                .or(sh.real_screen.map(|(w, h)| (0, 0, w, h)));
            (sh.timeline.last_point, view, sh.timeline.action_count)
        };
        label_caps(ui, "What it sees");
        ui.add_space(6.0);
        let w = ui.available_width();
        match &self.preview {
            Some(tex) => {
                let sz = tex.resolution_vec2();
                let h = w * sz.y / sz.x;
                let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
                ui.painter().image(
                    tex.id(),
                    rect,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
                ui.painter().rect_stroke(
                    rect,
                    CornerRadius::same(R_SM),
                    Stroke::new(1.0, LINE),
                    StrokeKind::Outside,
                );
                if let (Some(p), Some((vx, vy, rw, rh))) = (point, real) {
                    let c = rect.min
                        + Vec2::new(
                            (p.x - vx) as f32 / rw as f32 * rect.width(),
                            (p.y - vy) as f32 / rh as f32 * rect.height(),
                        );
                    if rect.contains(c) {
                        ui.painter().circle_stroke(c, 11.0, Stroke::new(2.0, BONE));
                        ui.painter().circle_filled(c, 2.5, BONE);
                    }
                }
            }
            None => {
                let (rect, _) =
                    ui.allocate_exact_size(Vec2::new(w, w * 9.0 / 16.0), Sense::hover());
                ui.painter().rect_filled(
                    rect,
                    CornerRadius::same(R_SM),
                    Color32::from_rgb(0x12, 0x13, 0x15),
                );
                ui.painter().rect_stroke(
                    rect,
                    CornerRadius::same(R_SM),
                    Stroke::new(1.0, LINE),
                    StrokeKind::Inside,
                );
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "No screenshot yet",
                    egui::FontId::new(12.5, sans()),
                    FAINT,
                );
            }
        }
        ui.add_space(14.0);
        label_caps(ui, "Run");
        ui.add_space(4.0);
        kv(ui, "Actions", &steps.to_string());
        kv(
            ui,
            "Model",
            &format!(
                "{} / {}",
                provider_name(self.cfg.provider.kind),
                self.cfg.provider.model()
            ),
        );
        kv(ui, "Speed", SPEEDS[self.speed_idx].0);
        if let Some((_, _, w, h)) = real {
            kv(ui, "Viewing", &format!("{w} × {h}"));
        }
    }

    // ------------------------------------------------------------------ settings

    fn settings_page(&mut self, ui: &mut Ui) {
        ui.label(RichText::new("Settings").size(20.0));
        ui.add_space(4.0);
        ui.label(
            RichText::new("Stored in your Veilrig config file. API keys are never written to it.")
                .color(MUTED),
        );
        ui.add_space(14.0);
        ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.set_max_width(720.0);
            label_caps(ui, "Model");
            ui.add_space(6.0);
            form(ui, "form-model", |ui| {
                field(ui, "Provider", None, |ui| {
                    egui::ComboBox::from_id_salt("provider")
                        .selected_text(provider_name(self.cfg.provider.kind))
                        .width(260.0)
                        .show_ui(ui, |ui| {
                            for k in [ProviderKind::Anthropic, ProviderKind::Openai, ProviderKind::Gemini, ProviderKind::Mock] {
                                ui.selectable_value(&mut self.cfg.provider.kind, k, provider_name(k));
                            }
                        });
                });
                field(ui, "Model", Some("Blank uses the default"), |ui| {
                    let mut m = self.cfg.provider.model.clone().unwrap_or_default();
                    ui.add(TextEdit::singleline(&mut m).hint_text(self.cfg.provider.kind.default_model()).desired_width(260.0));
                    self.cfg.provider.model = (!m.trim().is_empty()).then_some(m);
                });
                if self.cfg.provider.kind == ProviderKind::Openai {
                    field(ui, "Server URL", Some("llama.cpp, Ollama, vLLM…"), |ui| {
                        let mut m = self.cfg.provider.base_url.clone().unwrap_or_default();
                        ui.add(TextEdit::singleline(&mut m).hint_text("https://api.openai.com/v1").desired_width(260.0));
                        self.cfg.provider.base_url = (!m.trim().is_empty()).then_some(m);
                    });
                }
                if self.cfg.provider.kind != ProviderKind::Mock {
                    field(ui, "Key variable", Some("Environment variable"), |ui| {
                        let mut m = self.cfg.provider.api_key_env.clone().unwrap_or_default();
                        ui.add(TextEdit::singleline(&mut m).hint_text(self.cfg.provider.kind.default_key_env()).desired_width(260.0));
                        self.cfg.provider.api_key_env = (!m.trim().is_empty()).then_some(m);
                    });
                    field(ui, "API key", Some("Saved on this computer when you press Save"), |ui| {
                        ui.add(
                            TextEdit::singleline(&mut self.session_key)
                                .password(true)
                                .hint_text(if self.key_saved { "a key is saved; type to replace it" } else { "paste your key" })
                                .desired_width(260.0),
                        );
                        if self.key_saved && secondary(ui, "Forget saved key", true).clicked() {
                            self.forget_key();
                        }
                    });
                }
            });
            if self.cfg.provider.kind == ProviderKind::Mock {
                ui.add_space(6.0);
                ui.label(RichText::new("The mock provider is a harmless dry run: it moves the pointer, clicks nothing, and reports done.").size(12.0).color(MUTED));
            }

            ui.add_space(18.0);
            label_caps(ui, "Behaviour");
            ui.add_space(6.0);
            form(ui, "form-behaviour", |ui| {
                field(ui, "Monitor", Some("Which screen it works on"), |ui| {
                    let mut options: Vec<(String, String)> = vec![
                        ("pointer".into(), "Follow the mouse".into()),
                        ("primary".into(), "Primary monitor".into()),
                    ];
                    if self.monitors.len() > 1 {
                        for m in &self.monitors {
                            options.push((
                                (m.index + 1).to_string(),
                                format!("{} · {} {}×{}", m.index + 1, m.name, m.rect.width, m.rect.height),
                            ));
                        }
                        options.push(("all".into(), "All monitors together".into()));
                    }
                    let current = options
                        .iter()
                        .find(|(v, _)| *v == self.cfg.agent.monitor)
                        .map(|(_, l)| l.clone())
                        .unwrap_or_else(|| self.cfg.agent.monitor.clone());
                    egui::ComboBox::from_id_salt("monitor").selected_text(current).width(260.0).show_ui(ui, |ui| {
                        for (value, label) in &options {
                            ui.selectable_value(&mut self.cfg.agent.monitor, value.clone(), label);
                        }
                    });
                });
                field(ui, "Mouse speed", Some("0 jumps instantly"), |ui| {
                    ui.add(egui::Slider::new(&mut self.cfg.agent.mouse_speed, 0.0..=4.0).step_by(0.25));
                });
                field(ui, "Keep my pointer", Some("Put the real pointer back after a click"), |ui| {
                    ui.checkbox(&mut self.cfg.agent.restore_pointer, "");
                });
                field(ui, "Click without moving it", Some("Experimental: click through the window under the target"), |ui| {
                    ui.checkbox(&mut self.cfg.agent.background_click, "");
                });
                field(ui, "Step limit", Some("Model turns per task"), |ui| {
                    ui.add(egui::DragValue::new(&mut self.cfg.agent.max_steps).range(1..=500));
                });
                field(ui, "On-screen overlay", Some("Click rings, Stop button"), |ui| {
                    ui.checkbox(&mut self.cfg.agent.show_overlay, "");
                });
                field(ui, "Approve risky actions", Some("Skips confirmation"), |ui| {
                    ui.checkbox(&mut self.auto_approve, "");
                });
                field(ui, "Stop if I use the mouse", None, |ui| {
                    ui.checkbox(&mut self.cfg.safety.abort_on_user_input, "");
                });
            });

            ui.add_space(18.0);
            label_caps(ui, "Privacy");
            ui.add_space(6.0);
            form(ui, "form-privacy", |ui| {
                field(ui, "Never show or touch", Some("Window titles, one per line"), |ui| {
                    ui.add(
                        TextEdit::multiline(&mut self.cfg_text_blocked)
                            .hint_text("KeePass\n1Password")
                            .desired_rows(3)
                            .desired_width(260.0),
                    );
                });
            });
            ui.add_space(6.0);
            ui.label(RichText::new("Matching windows are blacked out of screenshots before they reach the model, and input is refused while one is in front.").size(12.0).color(MUTED));

            ui.add_space(18.0);
            label_caps(ui, "Voice");
            ui.add_space(6.0);
            form(ui, "form-voice", |ui| {
                field(ui, "Speech to text", None, |ui| {
                    egui::ComboBox::from_id_salt("stt")
                        .selected_text(match self.cfg.voice.stt {
                            SttKind::Openai => "OpenAI-compatible",
                            SttKind::Gemini => "Gemini",
                            SttKind::Mock => "Mock",
                            SttKind::Local => "Built-in (local model)",
                        })
                        .width(260.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.cfg.voice.stt, SttKind::Openai, "OpenAI-compatible");
                            ui.selectable_value(&mut self.cfg.voice.stt, SttKind::Gemini, "Gemini");
                            ui.selectable_value(&mut self.cfg.voice.stt, SttKind::Local, "Built-in (local model)");
                        });
                });
                if matches!(self.cfg.voice.stt, SttKind::Openai | SttKind::Gemini) {
                    let name = self.cfg.voice.key_name();
                    if self.voice_key_cache.0 != name {
                        self.voice_key_cache = (name.clone(), veilrig_core::secrets::load(&name).is_some());
                    }
                    let saved = self.voice_key_cache.1;
                    field(ui, "Speech key", Some("Saved on this computer when you press Save"), |ui| {
                        ui.add(
                            TextEdit::singleline(&mut self.voice_key)
                                .password(true)
                                .hint_text(if saved { "a key is saved; type to replace it" } else { "paste your key" })
                                .desired_width(260.0),
                        );
                        if saved && secondary(ui, "Forget saved key", true).clicked() {
                            self.forget_voice_key();
                        }
                    });
                }
                field(
                    ui,
                    "Only act when addressed",
                    Some("Ignores talk to other people. Say “veilrig …” or give a clear command"),
                    |ui| {
                        ui.checkbox(&mut self.cfg.voice.ignore_unaddressed, "");
                    },
                );
                field(ui, "Start on first words", Some("Before you finish"), |ui| {
                    ui.checkbox(&mut self.early_voice, "");
                });
                field(ui, "Voice hotkey", Some("Turns the microphone on or off"), |ui| {
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.add(
                                TextEdit::singleline(&mut self.hotkey_text)
                                    .hint_text(RichText::new("e.g. ctrl+alt+v  (blank = off)").color(FAINT))
                                    .desired_width(190.0),
                            );
                            let label = if self.recording_hotkey { "Press the keys…" } else { "Record" };
                            if secondary(ui, label, true).clicked() {
                                self.recording_hotkey = !self.recording_hotkey;
                            }
                            if secondary(ui, "Clear", !self.hotkey_text.is_empty()).clicked() {
                                self.hotkey_text.clear();
                                self.recording_hotkey = false;
                            }
                        });
                        if self.recording_hotkey {
                            ui.label(
                                RichText::new("Hold the modifiers (Ctrl, Alt, Shift) and press a key. Esc cancels.")
                                    .size(11.5)
                                    .color(WARN),
                            );
                        } else if !self.hotkey_text.trim().is_empty() && self.hotkey_text.trim() != self.cfg.voice.hotkey.clone().unwrap_or_default() {
                            ui.label(RichText::new("Press Save to use it.").size(11.5).color(MUTED));
                        }
                        if let Some(p) = &self.hotkey_problem {
                            ui.label(RichText::new(p).size(11.5).color(STOP));
                        } else if self.cfg.voice.hotkey.is_some() {
                            ui.label(RichText::new("Active. The keys also reach the app in front, so pick a free combination.").size(11.5).color(MUTED));
                        }
                    });
                });
            });
            ui.add_space(6.0);
            let (status, ready) = self.voice_status();
            ui.label(RichText::new(status).size(12.0).color(if ready { OK } else { WARN }));

            ui.add_space(18.0);
            self.updater.settings_ui(ui, &mut self.cfg.update.check);

            ui.add_space(18.0);
            let root = veilrig_voice::models::model_root(self.cfg.voice.model_dir.as_deref());
            self.speech.ui(ui, &root);

            ui.add_space(20.0);
            ui.horizontal(|ui| {
                if primary(ui, "Save", true).clicked() {
                    self.save();
                }
                if let Some((msg, _)) = &self.notice {
                    ui.label(RichText::new(msg).color(MUTED));
                } else if let Some(p) = Config::default_path() {
                    ui.label(RichText::new(p.display().to_string()).size(11.5).color(FAINT));
                }
            });
            ui.add_space(30.0);
        });
    }

    fn forget_voice_key(&mut self) {
        let name = self.cfg.voice.key_name();
        let msg = match veilrig_core::secrets::save(&name, None) {
            Ok(()) => {
                self.voice_key_cache = (name, false);
                "Saved speech key forgotten.".to_string()
            }
            Err(e) => format!("Could not forget the key: {e}"),
        };
        self.notice = Some((msg, Instant::now()));
    }

    /// One plain sentence about whether voice can work right now, and whether it can.
    fn voice_status(&self) -> (String, bool) {
        let typed = !self.voice_key.trim().is_empty();
        match self.cfg.voice.stt {
            SttKind::Openai | SttKind::Gemini => {
                let who = if self.cfg.voice.stt == SttKind::Gemini { "Gemini" } else { "OpenAI" };
                if typed || self.cfg.voice.resolve_api_key().is_some() {
                    (format!("Voice is ready: your speech is sent to {who} to be transcribed."), true)
                } else {
                    (
                        "Voice is not set up yet. Paste a key above, or choose Built-in to run on this computer (no key). You can always type a task instead.".into(),
                        false,
                    )
                }
            }
            SttKind::Local if !veilrig_voice::engine_compiled() => (
                "This build has no built-in speech engine. Choose OpenAI or Gemini and paste a key, or install a newer build.".into(),
                false,
            ),
            SttKind::Local => (
                "Built-in runs on this computer. Download a speech model below once, then voice works with no key.".into(),
                true,
            ),
            SttKind::Mock => ("Mock speech is for tests.".into(), true),
        }
    }

    fn forget_key(&mut self) {
        let msg = match veilrig_core::secrets::save(&self.cfg.provider.key_name(), None) {
            Ok(()) => {
                self.key_saved = false;
                "Saved key forgotten.".to_string()
            }
            Err(e) => format!("Could not forget the key: {e}"),
        };
        self.notice = Some((msg, Instant::now()));
    }

    fn save(&mut self) {
        // A key typed here is kept for next time, in its own private file (never in the config).
        let typed = self.session_key.trim().to_string();
        let mut key_problem = None;
        if !typed.is_empty() && self.cfg.provider.kind != ProviderKind::Mock {
            match veilrig_core::secrets::save(&self.cfg.provider.key_name(), Some(&typed)) {
                Ok(()) => {
                    self.key_saved = true;
                    self.session_key.clear();
                }
                Err(e) => key_problem = Some(e.to_string()),
            }
        }
        // The same for a speech-to-text key (OpenAI-style or Gemini).
        let typed_voice = self.voice_key.trim().to_string();
        if !typed_voice.is_empty()
            && matches!(self.cfg.voice.stt, SttKind::Openai | SttKind::Gemini)
        {
            let name = self.cfg.voice.key_name();
            match veilrig_core::secrets::save(&name, Some(&typed_voice)) {
                Ok(()) => {
                    self.voice_key_cache = (name, true);
                    self.voice_key.clear();
                    // The model key may share the name (an OpenAI key used for both).
                    self.key_saved =
                        veilrig_core::secrets::load(&self.cfg.provider.key_name()).is_some();
                }
                Err(e) => key_problem = Some(e.to_string()),
            }
        }
        self.cfg.safety.blocked_window_titles = self.blocked_list();
        self.cfg.agent.speed = SPEEDS[self.speed_idx].1;
        self.cfg.agent.start_while_speaking = self.early_voice;
        self.apply_hotkey();
        let res = (|| -> Result<std::path::PathBuf, String> {
            let path = Config::default_path().ok_or("cannot find a config location")?;
            if let Some(d) = path.parent() {
                std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
            }
            std::fs::write(&path, self.cfg.to_toml().map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
            }
            Ok(path)
        })();
        self.notice = Some((
            match (res, key_problem) {
                (Ok(_), None) => "Saved.".to_string(),
                (Ok(_), Some(k)) => format!("Settings saved, but the key could not be: {k}"),
                (Err(e), _) => format!("Could not save: {e}"),
            },
            Instant::now(),
        ));
    }

    // ------------------------------------------------------------------ check

    fn run_checks(&mut self, ctx: &egui::Context) {
        self.checking = true;
        let out = self.checks.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let rows = doctor::checks(None);
            *out.lock().unwrap() = Some(rows);
            ctx.request_repaint();
        });
    }

    fn check_page(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("Check").size(20.0));
                ui.label(
                    RichText::new("What works on this machine, and what is missing.").color(MUTED),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if secondary(
                    ui,
                    "Run again",
                    !self.checking || self.checks.lock().unwrap().is_some(),
                )
                .clicked()
                {
                    *self.checks.lock().unwrap() = None;
                    self.run_checks(ui.ctx());
                }
            });
        });
        ui.add_space(14.0);
        let rows = self.checks.lock().unwrap().clone_rows();
        match rows {
            None => {
                ui.label(RichText::new("Checking…").color(MUTED));
            }
            Some(rows) => {
                self.checking = false;
                ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_max_width(780.0);
                        card(ui, |ui| {
                            for (i, c) in rows.iter().enumerate() {
                                if i > 0 {
                                    ui.add_space(2.0);
                                    rule(ui);
                                    ui.add_space(2.0);
                                }
                                ui.horizontal(|ui| {
                                    let col = match c.level {
                                        Level::Ok => OK,
                                        Level::Warn => WARN,
                                        Level::Fail => STOP,
                                    };
                                    let (r, _) =
                                        ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                                    ui.painter().circle_filled(r.center(), 3.5, col);
                                    ui.allocate_ui(Vec2::new(150.0, 20.0), |ui| {
                                        ui.label(
                                            RichText::new(&c.name)
                                                .font(egui::FontId::new(12.5, mono())),
                                        );
                                    });
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&c.detail).size(12.5).color(MUTED),
                                        )
                                        .wrap(),
                                    );
                                });
                            }
                        });
                    });
            }
        }
    }
}

trait CloneRows {
    fn clone_rows(&self) -> Option<Vec<Check>>;
}

impl CloneRows for Option<Vec<Check>> {
    fn clone_rows(&self) -> Option<Vec<Check>> {
        self.as_ref().map(|v| {
            v.iter()
                .map(|c| Check {
                    level: c.level,
                    name: c.name.clone(),
                    detail: c.detail.clone(),
                })
                .collect()
        })
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.pump(ui.ctx());
        if self.recording_hotkey {
            self.capture_hotkey(ui.ctx());
        } else if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::N)) {
            self.new_task();
        }
        let badge = self.state_badge();
        egui::Panel::top("titlebar")
            .exact_size(crate::titlebar::HEIGHT)
            .frame(Frame::new().fill(RAIL))
            .show_separator_line(false)
            .show(ui, |ui| crate::titlebar::show(ui, badge));
        egui::Panel::left("rail")
            .exact_size(204.0)
            .frame(Frame::new().fill(RAIL))
            .show_separator_line(true)
            .show(ui, |ui| self.rail(ui));
        egui::CentralPanel::default()
            .frame(Frame::new().fill(BG).inner_margin(Margin {
                left: 28,
                right: 28,
                top: 22,
                bottom: 16,
            }))
            .show(ui, |ui| {
                if self.page != Page::Settings {
                    self.updater.notice_ui(ui);
                }
                match self.page {
                    Page::Run => self.run_page(ui),
                    Page::Settings => self.settings_page(ui),
                    Page::Check => self.check_page(ui),
                }
            });
        crate::titlebar::resize_edges(ui.ctx());
    }
}

// ---------------------------------------------------------------------- free helpers

fn provider_name(k: ProviderKind) -> &'static str {
    match k {
        ProviderKind::Anthropic => "Anthropic",
        ProviderKind::Openai => "OpenAI-compatible",
        ProviderKind::Gemini => "Gemini",
        ProviderKind::Mock => "Mock (dry run)",
    }
}

fn clip(s: &str, n: usize) -> String {
    if s.chars().count() > n {
        format!("{}…", s.chars().take(n).collect::<String>())
    } else {
        s.to_string()
    }
}

fn fmt_dur(d: Duration) -> String {
    let s = d.as_secs();
    format!("{:02}:{:02}", s / 60, s % 60)
}

fn kv(ui: &mut Ui, k: &str, v: &str) {
    ui.horizontal(|ui| {
        ui.allocate_ui(Vec2::new(70.0, 18.0), |ui| {
            ui.label(RichText::new(k).size(12.0).color(FAINT));
        });
        ui.label(RichText::new(v).size(12.5).color(MUTED));
    });
}

fn banner(ui: &mut Ui, msg: &str, mut dismiss: impl FnMut()) {
    let resp = Frame::new()
        .fill(Color32::from_rgb(0x24, 0x19, 0x18))
        .stroke(Stroke::new(1.0, Color32::from_rgb(0x4a, 0x2a, 0x26)))
        .corner_radius(CornerRadius::same(R_SM))
        .inner_margin(Margin::symmetric(12, 9))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(msg)
                            .size(12.5)
                            .color(Color32::from_rgb(0xf0, 0xc4, 0xbd)),
                    )
                    .wrap(),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(RichText::new("Dismiss").size(12.0).color(MUTED))
                                .frame(false),
                        )
                        .clicked()
                    {
                        dismiss();
                    }
                });
            });
        });
    let _ = resp;
}

fn timeline_view(ui: &mut Ui, sh: &Shared) {
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .stick_to_bottom(true)
        .show(ui, |ui| {
            ui.add_space(2.0);
            for row in &sh.timeline.rows {
                match row {
                    Row::Action {
                        name,
                        args,
                        status,
                        at_ms,
                        ..
                    } => {
                        ui.horizontal(|ui| {
                            ui.allocate_ui(Vec2::new(46.0, 20.0), |ui| {
                                ui.label(
                                    RichText::new(format!("{:.1}s", *at_ms as f64 / 1000.0))
                                        .font(egui::FontId::new(11.5, mono()))
                                        .color(FAINT),
                                );
                            });
                            let (r, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                            match status {
                                ActionStatus::Running => {
                                    ui.painter().circle_stroke(
                                        r.center(),
                                        3.5,
                                        Stroke::new(1.5, BONE),
                                    );
                                }
                                ActionStatus::Done => {
                                    ui.painter().circle_filled(r.center(), 3.0, OK);
                                }
                                ActionStatus::Failed(_) => {
                                    ui.painter().circle_filled(r.center(), 3.0, STOP);
                                }
                            }
                            ui.label(
                                RichText::new(*name)
                                    .font(egui::FontId::new(12.5, mono()))
                                    .color(TEXT),
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new(args)
                                        .font(egui::FontId::new(12.5, mono()))
                                        .color(MUTED),
                                )
                                .truncate(),
                            );
                        });
                        if let ActionStatus::Failed(m) = status {
                            ui.horizontal(|ui| {
                                ui.add_space(54.0);
                                ui.add(
                                    egui::Label::new(RichText::new(m).size(12.0).color(STOP))
                                        .wrap(),
                                );
                            });
                        }
                        ui.add_space(-2.0);
                    }
                    Row::Thought(t) => {
                        ui.add_space(4.0);
                        ui.horizontal_top(|ui| {
                            ui.add_space(54.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(t.trim())
                                        .size(13.5)
                                        .color(Color32::from_rgb(0xc9, 0xc7, 0xc0)),
                                )
                                .wrap(),
                            );
                        });
                        ui.add_space(4.0);
                    }
                    Row::User(t) => {
                        ui.add_space(8.0);
                        ui.horizontal_top(|ui| {
                            ui.allocate_ui(Vec2::new(46.0, 20.0), |ui| {
                                label_caps(ui, "you");
                            });
                            ui.add_space(24.0);
                            ui.add(egui::Label::new(RichText::new(t).size(13.5)).wrap());
                        });
                        ui.add_space(8.0);
                    }
                    Row::Finished(s) => end_card(ui, OK, "Done", s),
                    Row::Stopped(s) => end_card(ui, WARN, "Stopped", s),
                    Row::Error(s) => end_card(ui, STOP, "Error", s),
                }
            }
            ui.add_space(8.0);
        });
}

fn end_card(ui: &mut Ui, accent: Color32, title: &str, body: &str) {
    ui.add_space(10.0);
    let r = Frame::new()
        .fill(SURFACE)
        .corner_radius(CornerRadius::same(R_SM))
        .inner_margin(Margin {
            left: 16,
            right: 14,
            top: 10,
            bottom: 10,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            label_caps(ui, title);
            ui.add_space(2.0);
            ui.add(egui::Label::new(RichText::new(body).size(13.5)).wrap());
        });
    let rect = r.response.rect;
    ui.painter().rect_filled(
        egui::Rect::from_min_size(rect.min, Vec2::new(3.0, rect.height())),
        CornerRadius {
            nw: R_SM,
            sw: R_SM,
            ne: 0,
            se: 0,
        },
        accent,
    );
    ui.add_space(6.0);
}

/// The hotkey name for a key pressed while recording (`None` for keys a hotkey cannot use).
fn hotkey_key_name(key: egui::Key) -> Option<String> {
    use egui::Key::*;
    let n = match key {
        A => "a",
        B => "b",
        C => "c",
        D => "d",
        E => "e",
        F => "f",
        G => "g",
        H => "h",
        I => "i",
        J => "j",
        K => "k",
        L => "l",
        M => "m",
        N => "n",
        O => "o",
        P => "p",
        Q => "q",
        R => "r",
        S => "s",
        T => "t",
        U => "u",
        V => "v",
        W => "w",
        X => "x",
        Y => "y",
        Z => "z",
        Num0 => "0",
        Num1 => "1",
        Num2 => "2",
        Num3 => "3",
        Num4 => "4",
        Num5 => "5",
        Num6 => "6",
        Num7 => "7",
        Num8 => "8",
        Num9 => "9",
        F1 => "f1",
        F2 => "f2",
        F3 => "f3",
        F4 => "f4",
        F5 => "f5",
        F6 => "f6",
        F7 => "f7",
        F8 => "f8",
        F9 => "f9",
        F10 => "f10",
        F11 => "f11",
        F12 => "f12",
        Space => "space",
        _ => return None,
    };
    Some(n.to_string())
}

#[cfg(test)]
mod hotkey_tests {
    use super::*;

    #[test]
    fn recorded_key_names_are_ones_the_hotkey_parser_accepts() {
        use egui::Key::*;
        for k in [A, V, Z, Num0, Num9, F1, F9, F12, Space] {
            let name = hotkey_key_name(k).unwrap();
            assert!(
                veilrig_platform::watch::Chord::parse(&format!("alt+shift+{name}")).is_ok(),
                "{name}"
            );
        }
        assert!(hotkey_key_name(Escape).is_none() && hotkey_key_name(Enter).is_none());
    }
}

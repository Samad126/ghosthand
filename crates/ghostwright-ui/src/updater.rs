//! Updating the app from its GitHub releases (see `ghostwright_cli::update`). Checking runs in the
//! background on start (unless switched off), installing only when the button is pressed.

use crate::theme::*;
use crate::widgets::{label_caps, primary, secondary};
use eframe::egui::{self, RichText, Ui};
use ghostwright_cli::update::{self, Available, Installed, Product};
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub enum State {
    Idle,
    Checking,
    UpToDate,
    Available(Available),
    Working(String),
    /// Installer started; the app is about to close or the person has something to do.
    Done(String),
    Failed(String),
}

#[derive(Clone)]
pub struct Updater {
    state: Arc<Mutex<State>>,
}

impl Default for Updater {
    fn default() -> Self {
        Self {
            state: Arc::new(Mutex::new(State::Idle)),
        }
    }
}

/// Run an async job on its own thread with its own small runtime.
fn spawn(job: impl FnOnce(tokio::runtime::Runtime) + Send + 'static) {
    std::thread::spawn(move || {
        if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            job(rt);
        }
    });
}

impl Updater {
    pub fn state(&self) -> State {
        self.state.lock().unwrap().clone()
    }

    pub fn available(&self) -> Option<Available> {
        match self.state() {
            State::Available(a) => Some(a),
            _ => None,
        }
    }

    pub fn check(&self, ctx: &egui::Context) {
        if matches!(self.state(), State::Checking | State::Working(_)) {
            return;
        }
        *self.state.lock().unwrap() = State::Checking;
        let (st, ctx) = (self.state.clone(), ctx.clone());
        spawn(move |rt| {
            let next = match rt.block_on(update::check(Product::Desktop)) {
                Ok(Some(a)) => State::Available(a),
                Ok(None) => State::UpToDate,
                Err(e) => State::Failed(e.to_string()),
            };
            *st.lock().unwrap() = next;
            ctx.request_repaint();
        });
    }

    /// Download, verify and start the installer; closes the app when the installer needs that.
    pub fn install(&self, ctx: &egui::Context) {
        let Some(a) = self.available() else { return };
        *self.state.lock().unwrap() = State::Working(format!("Downloading {}…", a.version));
        let (st, ctx) = (self.state.clone(), ctx.clone());
        spawn(move |rt| {
            let result = rt.block_on(async {
                let file = update::download(&a).await?;
                *st.lock().unwrap() = State::Working("Installing…".into());
                ctx.request_repaint();
                update::install(Product::Desktop, &file)
            });
            match result {
                Ok(Installed::ExitNow) => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    *st.lock().unwrap() = State::Done("Restarting…".into());
                }
                Ok(Installed::Manual(note)) => *st.lock().unwrap() = State::Done(note),
                Err(e) => *st.lock().unwrap() = State::Failed(e.to_string()),
            }
            ctx.request_repaint();
        });
    }

    /// The Settings section.
    pub fn settings_ui(&self, ui: &mut Ui, check_on_start: &mut bool) {
        label_caps(ui, "Updates");
        ui.add_space(6.0);
        ui.label(
            RichText::new(format!("Ghostwright {}", update::current_version()))
                .size(13.0)
                .color(TEXT),
        );
        ui.add_space(4.0);
        match self.state() {
            State::Idle => {}
            State::Checking => {
                ui.label(RichText::new("Checking…").color(MUTED));
            }
            State::UpToDate => {
                ui.label(RichText::new("You have the newest version.").color(MUTED));
            }
            State::Available(a) => {
                ui.label(RichText::new(format!("Version {} is available.", a.version)).color(OK));
            }
            State::Working(m) | State::Done(m) => {
                ui.label(RichText::new(m).color(MUTED));
            }
            State::Failed(e) => {
                ui.label(RichText::new(format!("Update problem: {e}")).color(STOP));
            }
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let busy = matches!(self.state(), State::Checking | State::Working(_));
            if secondary(ui, "Check for updates", !busy).clicked() {
                self.check(ui.ctx());
            }
            if let Some(a) = self.available() {
                if primary(ui, &format!("Update to {} and restart", a.version), !busy).clicked() {
                    self.install(ui.ctx());
                }
            }
        });
        ui.add_space(6.0);
        ui.checkbox(check_on_start, "Check for updates when Ghostwright starts");
        ui.label(
            RichText::new(
                "That is one request to GitHub's release list; nothing is installed until you press the button.",
            )
            .size(11.5)
            .color(FAINT),
        );
    }

    /// A one-line notice at the top of the other pages when an update is waiting.
    pub fn notice_ui(&self, ui: &mut Ui) {
        if let Some(a) = self.available() {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("Ghostwright {} is available.", a.version)).color(OK),
                );
                if secondary(ui, "Update and restart", true).clicked() {
                    self.install(ui.ctx());
                }
            });
            ui.add_space(8.0);
        }
    }
}

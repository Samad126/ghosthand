//! Settings > Speech models: choose which speech models to install, see their size and licence,
//! confirm, and watch the download. The same rules as `veilrig speech-model install`: nothing
//! is fetched until the user has ticked models and pressed Download in the confirmation.

use crate::theme::*;
use crate::widgets::*;
use eframe::egui::{self, RichText, Ui};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use veilrig_voice::models::{self, ModelSpec, Progress, Status};

/// What a running (or finished) install shows.
#[derive(Default)]
pub struct Job {
    pub running: bool,
    pub line: String,
    pub error: Option<String>,
}

pub struct SpeechModels {
    manifest: Vec<ModelSpec>,
    states: Vec<Status>,
    refreshed: Option<Instant>,
    /// Ids ticked in the list.
    picked: BTreeSet<String>,
    /// The confirmation card is showing for these models.
    confirming: Vec<ModelSpec>,
    job: Arc<Mutex<Job>>,
    /// Set after a job ends so the list is re-read at once.
    was_running: bool,
}

impl Default for SpeechModels {
    fn default() -> Self {
        Self {
            manifest: models::builtin(),
            states: vec![],
            refreshed: None,
            picked: BTreeSet::new(),
            confirming: vec![],
            job: Arc::new(Mutex::new(Job::default())),
            was_running: false,
        }
    }
}

/// The ticked models that still need downloading, in manifest order.
pub fn to_install(
    manifest: &[ModelSpec],
    states: &[Status],
    picked: &BTreeSet<String>,
) -> Vec<ModelSpec> {
    manifest
        .iter()
        .zip(states)
        .filter(|(m, s)| picked.contains(&m.id) && **s != Status::Installed)
        .map(|(m, _)| m.clone())
        .collect()
}

fn start_install(specs: Vec<ModelSpec>, root: PathBuf, job: Arc<Mutex<Job>>, ctx: egui::Context) {
    *job.lock().unwrap() = Job {
        running: true,
        line: "starting...".into(),
        error: None,
    };
    std::thread::spawn(move || {
        let outcome = (|| -> Result<(), String> {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| e.to_string())?;
            for m in &specs {
                let (j, c, id) = (job.clone(), ctx.clone(), m.id.clone());
                let progress = move |p: Progress| {
                    j.lock().unwrap().line = format!(
                        "{id}: {} {}/{} MB",
                        p.file,
                        p.done / 1_000_000,
                        p.total / 1_000_000
                    );
                    c.request_repaint();
                };
                rt.block_on(models::install(m, &root, &progress))
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        })();
        let mut j = job.lock().unwrap();
        j.running = false;
        match outcome {
            Ok(()) => j.line = "installed".into(),
            Err(e) => j.error = Some(e),
        }
        ctx.request_repaint();
    });
}

impl SpeechModels {
    fn refresh(&mut self, root: &Path) {
        self.states = self
            .manifest
            .iter()
            .map(|m| models::status(m, root))
            .collect();
        self.refreshed = Some(Instant::now());
    }

    pub fn ui(&mut self, ui: &mut Ui, root: &Path) {
        let (running, line, error) = {
            let j = self.job.lock().unwrap();
            (j.running, j.line.clone(), j.error.clone())
        };
        let stale = self
            .refreshed
            .is_none_or(|t| t.elapsed() > Duration::from_secs(2));
        if stale || (self.was_running && !running) {
            self.refresh(root);
        }
        self.was_running = running;
        if running {
            ui.ctx().request_repaint_after(Duration::from_millis(300));
        }

        label_caps(ui, "Speech models");
        ui.add_space(6.0);
        ui.label(
            RichText::new(format!(
                "Run speech-to-text on this machine, with no key and no server. Stored in {}. Nothing is downloaded until you confirm.",
                root.display()
            ))
            .size(12.0)
            .color(MUTED),
        );
        if !veilrig_voice::engine_compiled() {
            ui.add_space(4.0);
            ui.label(
                RichText::new("This build has no built-in speech engine, so installed models are not used. Use an OpenAI or Gemini key above, or install a newer build.")
                    .size(12.0)
                    .color(WARN),
            );
        }
        ui.add_space(8.0);

        let mut remove: Option<ModelSpec> = None;
        for (i, m) in self.manifest.iter().enumerate() {
            let st = self.states.get(i).copied().unwrap_or(Status::NotInstalled);
            ui.horizontal(|ui| {
                let mut on = self.picked.contains(&m.id);
                let can_pick = st != Status::Installed && !running;
                if ui
                    .add_enabled(can_pick, egui::Checkbox::new(&mut on, ""))
                    .changed()
                {
                    if on {
                        self.picked.insert(m.id.clone());
                    } else {
                        self.picked.remove(&m.id);
                    }
                }
                // Leave the right-hand controls their own room; the text wraps in what remains.
                let text_w = (ui.available_width() - 190.0).max(220.0);
                ui.vertical(|ui| {
                    ui.set_max_width(text_w);
                    ui.label(
                        RichText::new(format!(
                            "{}  ·  {}",
                            m.title,
                            models::human_bytes(m.total_bytes())
                        ))
                        .size(13.0),
                    );
                    let langs = if m.is_multilingual() {
                        "many languages, including Azerbaijani".to_string()
                    } else {
                        m.languages.join(", ")
                    };
                    ui.label(
                        RichText::new(format!("{langs}  ·  licence {}  ·  {}", m.licence, m.note))
                            .size(11.5)
                            .color(MUTED),
                    );
                });
                ui.with_layout(
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| match st {
                        Status::Installed => {
                            if secondary(ui, "Remove", !running).clicked() {
                                remove = Some(m.clone());
                            }
                            status(ui, OK, "installed");
                        }
                        Status::Partial => {
                            status(ui, WARN, "partly downloaded");
                        }
                        Status::NotInstalled => {}
                    },
                );
            });
            ui.add_space(4.0);
        }
        if let Some(m) = remove {
            if let Err(e) = models::remove(&m, root) {
                self.job.lock().unwrap().error = Some(e.to_string());
            }
            self.refresh(root);
        }

        let todo = to_install(&self.manifest, &self.states, &self.picked);
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let label = if todo.is_empty() {
                "Install selected".to_string()
            } else {
                format!(
                    "Install selected ({})",
                    models::human_bytes(todo.iter().map(|m| m.total_bytes()).sum())
                )
            };
            if secondary(
                ui,
                &label,
                !todo.is_empty() && !running && self.confirming.is_empty(),
            )
            .clicked()
            {
                self.confirming = todo.clone();
            }
            if running {
                ui.label(RichText::new(&line).size(12.0).color(MUTED));
            } else if let Some(e) = &error {
                ui.label(RichText::new(e).size(12.0).color(STOP));
            }
        });
        if running {
            ui.label(
                RichText::new(
                    "Closing the app stops the download; it resumes where it left off next time.",
                )
                .size(11.5)
                .color(FAINT),
            );
        }

        if !self.confirming.is_empty() {
            ui.add_space(8.0);
            let specs = self.confirming.clone();
            let mut go = false;
            let mut cancel = false;
            card(ui, |ui| {
                ui.label(RichText::new("Download these models?").size(14.0));
                ui.add_space(4.0);
                ui.label(
                    RichText::new(models::consent_text(&specs))
                        .size(12.0)
                        .color(MUTED),
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    go = primary(ui, "Download", true).clicked();
                    cancel = secondary(ui, "Cancel", true).clicked();
                });
            });
            if go {
                self.picked.clear();
                self.confirming.clear();
                start_install(
                    specs,
                    root.to_path_buf(),
                    self.job.clone(),
                    ui.ctx().clone(),
                );
            } else if cancel {
                self.confirming.clear();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_ticked_models_that_are_not_installed_are_downloaded() {
        let m = models::builtin();
        let n = m.len();
        let mut picked = BTreeSet::new();
        for x in &m {
            picked.insert(x.id.clone());
        }
        // Nothing installed: everything ticked is downloaded, in manifest order.
        let none = vec![Status::NotInstalled; n];
        let ids: Vec<_> = to_install(&m, &none, &picked)
            .into_iter()
            .map(|x| x.id)
            .collect();
        assert_eq!(ids, m.iter().map(|x| x.id.clone()).collect::<Vec<_>>());
        // An installed model is never downloaded again, even if ticked.
        let mut some = none.clone();
        some[0] = Status::Installed;
        assert!(
            !to_install(&m, &some, &picked)
                .iter()
                .any(|x| x.id == m[0].id)
        );
        // A partial one is resumed.
        some[1] = Status::Partial;
        assert!(
            to_install(&m, &some, &picked)
                .iter()
                .any(|x| x.id == m[1].id)
        );
        // Nothing ticked: nothing to do, so nothing is ever fetched.
        assert!(to_install(&m, &none, &BTreeSet::new()).is_empty());
    }
}

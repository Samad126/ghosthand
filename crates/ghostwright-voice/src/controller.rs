//! Spoken control of Ghostwright: utterances become tasks, steering messages or commands.

use crate::tts::{announce_with, Speaker, ECHO_WINDOW};
use crate::vad::{Vad, VadConfig, VadEvent};
use ghostwright_agent::{Agent, Session, StartOptions};
use ghostwright_core::audio::{
    echo_overlap, is_noise, parse_command_with, parse_confirm_answer, Pcm, Stt, VoiceCommand,
};
use ghostwright_core::config::{BargeIn, VoiceConfig};
use ghostwright_core::confirm::ConfirmBroker;
use ghostwright_core::decide::{Answer, Decider, HeuristicDecider};
use std::sync::Arc;
use tokio::sync::mpsc;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq)]
pub enum VoiceEvent {
    SpeechStart,
    /// Running transcript of an utterance still being spoken.
    Partial(String),
    /// Final transcript of an utterance.
    Transcript(String),
    Command(VoiceCommand),
    /// A spoken answer to "Allow?": `true` = allowed, `false` = refused.
    Answered(bool),
    /// Heard, but judged not to be addressed to Ghostwright (`voice.ignore_unaddressed`).
    Ignored(String),
    /// The user started talking over a spoken reply, which was cut off.
    BargeIn,
    /// A transcript that was the agent's own voice coming back through the microphone (dropped).
    Echo(String),
    /// A session was started from speech (`early` = before the speaker finished).
    SessionStarted {
        id: Uuid,
        early: bool,
    },
    /// The utterance was sent to the running session as a steering message.
    Steered,
    Error(String),
}

type SessionHook = Arc<dyn Fn(&Session) + Send + Sync>;

pub struct VoiceController {
    agent: Agent,
    stt: Arc<dyn Stt>,
    cfg: VoiceConfig,
    start_while_speaking: bool,
    start_opts: StartOptions,
    on_session: Option<SessionHook>,
    speaker: Option<Arc<Speaker>>,
    decider: Option<Arc<dyn Decider>>,
    confirms: Option<Arc<ConfirmBroker>>,
}

enum Job {
    Partial(u64, String),
    Final(String),
    Failed(String),
    /// The engine skipped a partial (it was busy).
    Skipped,
}

impl VoiceController {
    pub fn new(agent: Agent, stt: Arc<dyn Stt>, cfg: VoiceConfig) -> Self {
        let start_while_speaking = agent.config().agent.start_while_speaking;
        Self {
            agent,
            stt,
            cfg,
            start_while_speaking,
            start_opts: StartOptions::default(),
            on_session: None,
            speaker: None,
            decider: None,
            confirms: None,
        }
    }

    /// Let spoken "yes" / "no" answer the question "Allow?" while one is pending (see
    /// [`ConfirmBroker`]). With none pending those words are ordinary speech.
    pub fn with_confirms(mut self, b: Arc<ConfirmBroker>) -> Self {
        self.confirms = Some(b);
        self
    }

    pub fn start_while_speaking(mut self, on: bool) -> Self {
        self.start_while_speaking = on;
        self
    }

    /// Who decides whether speech is addressed to us (only used with `voice.ignore_unaddressed`;
    /// the rule-based decider is used if none is given).
    pub fn with_decider(mut self, d: Arc<dyn Decider>) -> Self {
        self.decider = Some(d);
        self
    }

    /// Called with every session the controller starts (to attach UI, kill switches, printers).
    pub fn on_session(mut self, f: impl Fn(&Session) + Send + Sync + 'static) -> Self {
        self.on_session = Some(Arc::new(f));
        self
    }

    /// Speak each session's final answer aloud. The microphone is ignored while speaking.
    pub fn with_speaker(mut self, speaker: Arc<Speaker>) -> Self {
        self.speaker = Some(speaker);
        self
    }

    fn started(&self, s: &Session) {
        if let Some(f) = &self.on_session {
            f(s);
        }
        if let Some(sp) = &self.speaker {
            announce_with(sp, s, self.cfg.narrate);
        }
    }

    pub fn with_start_options(mut self, o: StartOptions) -> Self {
        self.start_opts = o;
        self
    }

    /// Is `text` just the agent's own voice, heard again?
    fn is_echo(&self, text: &str) -> bool {
        self.speaker.as_ref().is_some_and(|sp| {
            echo_overlap(text, &sp.recent_speech(ECHO_WINDOW)) >= self.cfg.echo_overlap
        })
    }

    fn vad_config(&self) -> VadConfig {
        VadConfig {
            threshold: self.cfg.vad_threshold,
            silence_ms: self.cfg.silence_ms,
            ..Default::default()
        }
    }

    /// Process audio until the channel closes. `on_session` is told about each session started.
    /// Returns the last session (if any) so callers can wait on it.
    pub async fn run(
        &self,
        mut audio: mpsc::UnboundedReceiver<Vec<i16>>,
        events: mpsc::UnboundedSender<VoiceEvent>,
    ) -> Option<Session> {
        let emit = |e: VoiceEvent| {
            let _ = events.send(e);
        };
        let mut vad = Vad::new(self.vad_config());
        let (jobs_tx, mut jobs) = mpsc::unbounded_channel::<Job>();
        let mut session: Option<Session> = None;
        let mut utterance_no = 0u64;
        let mut finished_no = 0u64;
        let mut samples_since_partial = 0usize;
        let mut early_text: Option<String> = None;
        let partial_every = (self.cfg.partial_interval_ms as usize * 16).max(1); // samples at 16 kHz
        let mut audio_open = true;
        let mut pending_jobs = 0usize;
        // The last moment Ghostwright was working or talking: speech soon after is a follow-up.
        let mut last_active: Option<std::time::Instant> = None;
        let follow_up = std::time::Duration::from_secs(u64::from(self.cfg.follow_up_secs));

        loop {
            if !audio_open && pending_jobs == 0 {
                break;
            }
            let playing = self.speaker.as_ref().is_some_and(|s| s.is_speaking());
            if playing || session.as_ref().is_some_and(|s| !s.state().is_terminal()) {
                last_active = Some(std::time::Instant::now());
            }
            tokio::select! {
                chunk = audio.recv(), if audio_open => match chunk {
                    None => audio_open = false,
                    // While the agent talks, either ignore the microphone (the original behaviour)
                    // or listen with a higher bar so it does not hear itself.
                    Some(_) if playing && self.cfg.barge_in == BargeIn::Off => {}
                    Some(samples) => {
                        let was_speaking = vad.is_speaking();
                        let n = samples.len();
                        vad.set_threshold(match (playing, self.cfg.barge_in) {
                            (true, BargeIn::Auto) => self.cfg.vad_threshold * self.cfg.barge_in_factor.max(1.0),
                            _ => self.cfg.vad_threshold,
                        });
                        for ev in vad.push(&samples) {
                            match ev {
                                VadEvent::SpeechStart => {
                                    utterance_no += 1;
                                    samples_since_partial = 0;
                                    early_text = None;
                                    // Wake the screen sampler (if enabled) so a recent frame is ready.
                                    self.agent.note_activity();
                                    if playing {
                                        if let Some(sp) = &self.speaker {
                                            sp.stop();
                                        }
                                        emit(VoiceEvent::BargeIn);
                                    }
                                    emit(VoiceEvent::SpeechStart);
                                }
                                VadEvent::End(pcm) => {
                                    finished_no = utterance_no;
                                    pending_jobs += 1;
                                    self.spawn_final(pcm, jobs_tx.clone());
                                }
                            }
                        }
                        if was_speaking && vad.is_speaking() {
                            samples_since_partial += n;
                            if samples_since_partial >= partial_every {
                                samples_since_partial = 0;
                                if let Some(snap) = vad.snapshot() {
                                    pending_jobs += 1;
                                    self.spawn_partial(utterance_no, snap, jobs_tx.clone());
                                }
                            }
                        }
                    }
                },
                Some(job) = jobs.recv() => {
                    pending_jobs -= 1;
                    match job {
                        Job::Failed(e) => emit(VoiceEvent::Error(e)),
                        Job::Skipped => {}
                        Job::Partial(no, text) => {
                            // Stale partials (older utterance, or after speech ended) are dropped.
                            if no != utterance_no || no <= finished_no || is_noise(&text) {
                                continue;
                            }
                            if self.is_echo(&text) {
                                continue; // never start a task from our own voice
                            }
                            emit(VoiceEvent::Partial(text.clone()));
                            let idle = session.as_ref().is_none_or(|s| s.state().is_terminal());
                            // With filtering on, only first words that are clearly a request (called
                            // by name, a command, "can you ...") may start a task early.
                            let sure = !self.cfg.ignore_unaddressed
                                || HeuristicDecider::new(self.cfg.wake_words.clone()).judge(&text)
                                    == Answer::Yes;
                            if self.start_while_speaking
                                && sure
                                && idle
                                && early_text.is_none() && text.split_whitespace().count() >= 3 {
                                // A partial transcript may be the start of a longer request: never an instant command.
                                let opts = StartOptions { no_instant: true, ..self.start_opts.clone() };
                                let s = self.agent.start(text.clone(), opts);
                                self.started(&s);
                                emit(VoiceEvent::SessionStarted { id: s.id(), early: true });
                                early_text = Some(text);
                                last_active = Some(std::time::Instant::now());
                                session = Some(s);
                            }
                        }
                        Job::Final(text) => {
                            if is_noise(&text) {
                                continue;
                            }
                            if self.is_echo(&text) {
                                emit(VoiceEvent::Echo(text));
                                continue;
                            }
                            emit(VoiceEvent::Transcript(text.clone()));
                            // While a question is waiting, a bare "yes" / "no" answers it. It is
                            // never also a task or a correction.
                            if let Some(b) = self.confirms.as_ref().filter(|b| b.pending().is_some()) {
                                let said = parse_confirm_answer(
                                    &text,
                                    &self.cfg.approve_words,
                                    &self.cfg.deny_words,
                                );
                                if let Some(allow) = said {
                                    if b.resolve(allow) {
                                        emit(VoiceEvent::Answered(allow));
                                        continue;
                                    }
                                }
                            }
                            let live = session.clone().filter(|s| !s.state().is_terminal());
                            let command = parse_command_with(&text, &self.cfg.cancel_words);
                            if let (Some(cmd), Some(s)) = (command.clone(), live.as_ref()) {
                                match cmd {
                                    VoiceCommand::Stop => s.stop("stopped by voice"),
                                    VoiceCommand::Pause => s.pause(),
                                    VoiceCommand::Resume => s.resume(),
                                }
                                emit(VoiceEvent::Command(cmd));
                                continue;
                            }
                            if command.is_some() {
                                continue; // a bare command with nothing running is not a task
                            }
                            // A task already started from these words was judged a request then.
                            if self.cfg.ignore_unaddressed && early_text.is_none() {
                                let decider: Arc<dyn Decider> = self.decider.clone().unwrap_or_else(|| {
                                    Arc::new(HeuristicDecider::new(self.cfg.wake_words.clone()))
                                });
                                let in_conversation = last_active.is_some_and(|t| t.elapsed() < follow_up);
                                let act = match decider.addressed_to_me(&text).await {
                                    Answer::Yes => true,
                                    Answer::No => false,
                                    // Cannot tell: a follow-up to what we just did, or background talk.
                                    Answer::Unsure => in_conversation,
                                };
                                if !act {
                                    emit(VoiceEvent::Ignored(text));
                                    continue;
                                }
                            }
                            last_active = Some(std::time::Instant::now());
                            match (live, early_text.take()) {
                                (Some(s), Some(early)) => {
                                    if early.trim() != text.trim() {
                                        s.send_message(format!("The complete request (supersedes the partial one): {text}"));
                                    }
                                    emit(VoiceEvent::Steered);
                                }
                                (Some(s), None) => {
                                    // A correction: keep what was asked, add what changed.
                                    if let Some(sp) = &self.speaker {
                                        sp.stop();
                                    }
                                    s.send_message(format!(
                                        "Previous request: {}; correction: {text}",
                                        s.task()
                                    ));
                                    emit(VoiceEvent::Steered);
                                }
                                (None, _) => {
                                    let s = self.agent.start(text, self.start_opts.clone());
                                    self.started(&s);
                                    emit(VoiceEvent::SessionStarted { id: s.id(), early: false });
                                    session = Some(s);
                                }
                            }
                        }
                    }
                }
            }
        }
        session
    }

    fn spawn_final(&self, pcm: Pcm, tx: mpsc::UnboundedSender<Job>) {
        let stt = self.stt.clone();
        tokio::spawn(async move {
            let job = match stt.transcribe(&pcm).await {
                Ok(t) => Job::Final(t),
                Err(e) => Job::Failed(e.to_string()),
            };
            let _ = tx.send(job);
        });
    }

    fn spawn_partial(&self, no: u64, pcm: Pcm, tx: mpsc::UnboundedSender<Job>) {
        let stt = self.stt.clone();
        tokio::spawn(async move {
            let job = match stt.transcribe_partial(&pcm).await {
                Ok(Some(t)) => Job::Partial(no, t),
                Ok(None) => Job::Skipped,
                Err(e) => Job::Failed(e.to_string()),
            };
            let _ = tx.send(job);
        });
    }
}

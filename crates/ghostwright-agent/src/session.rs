//! A running agent session and its control handle.

use ghostwright_core::event::{Event, SessionState};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{broadcast, mpsc, watch};
use uuid::Uuid;

#[derive(Debug)]
pub(crate) enum Control {
    Message(String),
    Pause,
    Resume,
    Stop(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct SessionResult {
    pub state: SessionState,
    pub summary: Option<String>,
    pub error: Option<String>,
}

pub(crate) struct Shared {
    pub log: Mutex<Vec<Event>>,
    pub tx: broadcast::Sender<Event>,
    pub state_tx: watch::Sender<SessionState>,
    pub result: Mutex<Option<SessionResult>>,
}

impl Shared {
    pub fn emit(&self, ev: Event) {
        let mut log = self.log.lock().unwrap();
        log.push(ev.clone());
        // No receivers is fine.
        let _ = self.tx.send(ev);
    }

    pub fn set_state(&self, state: SessionState) {
        // Log first, publish second: whoever wakes up on the new state (`Session::wait`) must
        // find the matching `State` event already in the log.
        self.emit(Event::State { state });
        self.state_tx.send_replace(state);
    }
}

/// Cloneable handle to a running session.
#[derive(Clone)]
pub struct Session {
    id: Uuid,
    task: Arc<String>,
    pub(crate) shared: Arc<Shared>,
    ctrl: mpsc::UnboundedSender<Control>,
    stop: Arc<AtomicBool>,
    state_rx: watch::Receiver<SessionState>,
}

impl Session {
    pub(crate) fn new(
        task: String,
        stop: Arc<AtomicBool>,
    ) -> (Self, mpsc::UnboundedReceiver<Control>) {
        let (tx, _) = broadcast::channel(1024);
        let (state_tx, state_rx) = watch::channel(SessionState::Pending);
        let (ctrl, ctrl_rx) = mpsc::unbounded_channel();
        let shared = Arc::new(Shared {
            log: Mutex::new(vec![]),
            tx,
            state_tx,
            result: Mutex::new(None),
        });
        (
            Self {
                id: Uuid::new_v4(),
                task: Arc::new(task),
                shared,
                ctrl,
                stop,
                state_rx,
            },
            ctrl_rx,
        )
    }

    pub fn id(&self) -> Uuid {
        self.id
    }

    pub fn task(&self) -> &str {
        &self.task
    }

    pub fn state(&self) -> SessionState {
        *self.state_rx.borrow()
    }

    /// Everything emitted so far plus a receiver for what follows (no gaps, no duplicates).
    pub fn subscribe(&self) -> (Vec<Event>, broadcast::Receiver<Event>) {
        let log = self.shared.log.lock().unwrap();
        (log.clone(), self.shared.tx.subscribe())
    }

    pub fn events(&self) -> Vec<Event> {
        self.shared.log.lock().unwrap().clone()
    }

    /// Steer the agent mid-run; it takes effect before the next action.
    pub fn send_message(&self, text: impl Into<String>) {
        let _ = self.ctrl.send(Control::Message(text.into()));
    }

    pub fn pause(&self) {
        let _ = self.ctrl.send(Control::Pause);
    }

    pub fn resume(&self) {
        let _ = self.ctrl.send(Control::Resume);
    }

    /// Stop immediately: interrupts any in-flight wait or mouse movement.
    pub fn stop(&self, reason: impl Into<String>) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.ctrl.send(Control::Stop(reason.into()));
    }

    /// The flag that aborts in-flight actions (wire this to hardware kill switches).
    pub fn stop_flag(&self) -> Arc<AtomicBool> {
        self.stop.clone()
    }

    /// The final result, once the session has ended.
    pub fn result(&self) -> Option<SessionResult> {
        self.shared.result.lock().unwrap().clone()
    }

    pub async fn wait(&self) -> SessionResult {
        let mut rx = self.state_rx.clone();
        loop {
            if rx.borrow().is_terminal() {
                break;
            }
            if rx.changed().await.is_err() {
                break;
            }
        }
        self.shared
            .result
            .lock()
            .unwrap()
            .clone()
            .unwrap_or(SessionResult {
                state: self.state(),
                summary: None,
                error: None,
            })
    }
}

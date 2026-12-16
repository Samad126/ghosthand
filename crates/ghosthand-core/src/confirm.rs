//! Asking the user before a risky action (sending, deleting, paying, a destructive command).
//!
//! [`ConfirmBroker`] is a [`Confirmer`] that does not decide anything itself: it publishes a
//! pending question (the on-screen bar and the desktop window show it with Allow / Deny buttons,
//! and the voice loop answers it when you say "yes" or "no") and waits. It gives up, which means
//! "no", when nobody answers in time or the session is stopped. Nothing is ever approved without
//! an explicit answer.

use crate::action::Action;
use crate::executor::Confirmer;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

/// A question waiting for an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingConfirm {
    pub id: u64,
    /// The action's name (`click`, `press_control`, `type`, ...).
    pub action: String,
    /// Why it needs a yes, e.g. `this presses the button "Send"`.
    pub reason: String,
}

impl PendingConfirm {
    /// One line for the bar and the terminal.
    pub fn prompt(&self) -> String {
        format!("Allow? {}", self.reason)
    }
}

type Listener = Box<dyn Fn(Option<&PendingConfirm>) + Send + Sync>;

#[derive(Default)]
struct State {
    queue: VecDeque<PendingConfirm>,
    answers: HashMap<u64, bool>,
}

pub struct ConfirmBroker {
    state: Mutex<State>,
    cv: Condvar,
    timeout_ms: AtomicU64,
    next: AtomicU64,
    listener: Mutex<Option<Listener>>,
    /// Serialises listener calls so the last one delivered always shows the latest state.
    notify_lock: Mutex<()>,
}

impl ConfirmBroker {
    /// `timeout`: how long to wait for an answer before treating it as "no".
    pub fn new(timeout: Duration) -> Self {
        Self {
            state: Mutex::new(State::default()),
            cv: Condvar::new(),
            timeout_ms: AtomicU64::new(timeout.as_millis() as u64),
            next: AtomicU64::new(1),
            listener: Mutex::new(None),
            notify_lock: Mutex::new(()),
        }
    }

    /// Change how long a question waits (applies to questions asked from now on).
    pub fn set_timeout(&self, timeout: Duration) {
        self.timeout_ms
            .store(timeout.as_millis() as u64, Ordering::SeqCst);
    }

    /// Called whenever the question being shown changes: `Some` when one appears, `None` when
    /// none is left. May run on any thread.
    pub fn on_change(&self, f: impl Fn(Option<&PendingConfirm>) + Send + Sync + 'static) {
        *self.listener.lock().unwrap() = Some(Box::new(f));
    }

    /// The question currently being asked (the oldest unanswered one).
    pub fn pending(&self) -> Option<PendingConfirm> {
        self.state.lock().unwrap().queue.front().cloned()
    }

    /// Answer the question being asked. Returns false when there was none.
    pub fn resolve(&self, allow: bool) -> bool {
        let answered = {
            let mut s = self.state.lock().unwrap();
            match s.queue.front().map(|p| p.id) {
                Some(id) => {
                    s.answers.insert(id, allow);
                    true
                }
                None => false,
            }
        };
        if answered {
            self.cv.notify_all();
        }
        answered
    }

    fn notify(&self) {
        let _order = self.notify_lock.lock().unwrap();
        let snapshot = self.pending();
        if let Some(f) = self.listener.lock().unwrap().as_ref() {
            f(snapshot.as_ref());
        }
    }

    fn finish(&self, id: u64) {
        {
            let mut s = self.state.lock().unwrap();
            s.queue.retain(|p| p.id != id);
            s.answers.remove(&id);
        }
        self.cv.notify_all();
        self.notify();
    }
}

impl Confirmer for ConfirmBroker {
    fn confirm(&self, action: &Action, reason: &str) -> bool {
        self.confirm_until(action, reason, &AtomicBool::new(false))
    }

    fn confirm_until(&self, action: &Action, reason: &str, stop: &AtomicBool) -> bool {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        self.state.lock().unwrap().queue.push_back(PendingConfirm {
            id,
            action: action.name().to_string(),
            reason: reason.to_string(),
        });
        self.notify();
        let deadline =
            Instant::now() + Duration::from_millis(self.timeout_ms.load(Ordering::SeqCst));
        let allowed = {
            let mut s = self.state.lock().unwrap();
            loop {
                if let Some(a) = s.answers.get(&id) {
                    break *a;
                }
                if stop.load(Ordering::SeqCst) || Instant::now() >= deadline {
                    break false;
                }
                // Short slices: the stop flag is a plain atomic, nothing signals this condvar.
                s = self
                    .cv
                    .wait_timeout(s, Duration::from_millis(50))
                    .unwrap()
                    .0;
            }
        };
        self.finish(id);
        allowed
    }
}

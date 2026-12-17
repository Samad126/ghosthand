//! The confirmation broker: nothing is approved without an answer, and a stop or a timeout is a no.

use ghostwright_core::action::Action;
use ghostwright_core::config::SafetyConfig;
use ghostwright_core::confirm::{ConfirmBroker, PendingConfirm};
use ghostwright_core::executor::{Confirmer, Executor};
use ghostwright_core::mock::MockPlatform;
use ghostwright_core::overlay::NullOverlay;
use ghostwright_core::safety::SafetyPolicy;
use ghostwright_core::Error;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn type_action(text: &str) -> Action {
    Action::Type { text: text.into() }
}

fn wait_for(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !f() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn broker(secs: u64) -> Arc<ConfirmBroker> {
    Arc::new(ConfirmBroker::new(Duration::from_secs(secs)))
}

/// Ask on another thread; the answer arrives on the channel.
fn ask(
    b: &Arc<ConfirmBroker>,
    reason: &'static str,
    stop: Arc<AtomicBool>,
) -> std::sync::mpsc::Receiver<bool> {
    let (tx, rx) = std::sync::mpsc::channel();
    let b = b.clone();
    std::thread::spawn(move || {
        let _ = tx.send(b.confirm_until(&type_action("x"), reason, &stop));
    });
    rx
}

#[test]
fn a_question_is_shown_until_it_is_answered() {
    let b = broker(30);
    let seen: Arc<Mutex<Vec<Option<PendingConfirm>>>> = Arc::default();
    let s = seen.clone();
    b.on_change(move |p| s.lock().unwrap().push(p.cloned()));
    assert!(b.pending().is_none());
    assert!(!b.resolve(true), "nothing to answer yet");

    let rx = ask(&b, "this presses the button \"Send\"", Arc::default());
    wait_for("the question to appear", || b.pending().is_some());
    let p = b.pending().unwrap();
    assert_eq!(p.action, "type");
    assert!(p.prompt().starts_with("Allow?") && p.prompt().contains("Send"));
    assert!(rx.try_recv().is_err(), "still waiting: nobody has answered");

    assert!(b.resolve(true));
    assert!(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    wait_for("the question to go away", || b.pending().is_none());
    let seen = seen.lock().unwrap();
    assert!(
        seen.first().unwrap().is_some(),
        "the listener saw it appear"
    );
    assert!(seen.last().unwrap().is_none(), "and saw it go away");
}

#[test]
fn deny_is_a_no() {
    let b = broker(30);
    let rx = ask(&b, "r", Arc::default());
    wait_for("the question", || b.pending().is_some());
    assert!(b.resolve(false));
    assert!(!rx.recv_timeout(Duration::from_secs(5)).unwrap());
}

#[test]
fn nobody_answering_is_a_no_after_the_timeout() {
    let b = Arc::new(ConfirmBroker::new(Duration::from_millis(200)));
    let t = Instant::now();
    assert!(!b.confirm(&type_action("x"), "r"));
    assert!(t.elapsed() >= Duration::from_millis(200));
    assert!(
        b.pending().is_none(),
        "a timed-out question does not linger"
    );
}

#[test]
fn stopping_the_session_is_a_no_straight_away() {
    let b = broker(30);
    let stop = Arc::new(AtomicBool::new(false));
    let rx = ask(&b, "r", stop.clone());
    wait_for("the question", || b.pending().is_some());
    stop.store(true, Ordering::SeqCst);
    assert!(!rx.recv_timeout(Duration::from_secs(5)).unwrap());
    wait_for("the question to go away", || b.pending().is_none());
}

#[test]
fn questions_are_answered_one_at_a_time_in_order() {
    let b = broker(30);
    let first = ask(&b, "first", Arc::default());
    wait_for("the first", || b.pending().is_some());
    let second = ask(&b, "second", Arc::default());
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(
        b.pending().unwrap().reason,
        "first",
        "the older one is asked first"
    );

    assert!(b.resolve(true));
    assert!(first.recv_timeout(Duration::from_secs(5)).unwrap());
    wait_for("the second to be shown", || {
        b.pending().is_some_and(|p| p.reason == "second")
    });
    assert!(
        second.try_recv().is_err(),
        "the first answer did not answer the second"
    );
    assert!(b.resolve(false));
    assert!(!second.recv_timeout(Duration::from_secs(5)).unwrap());
}

fn executor(b: &Arc<ConfirmBroker>) -> Arc<Executor> {
    Arc::new(
        Executor::new(
            Arc::new(MockPlatform::new(800, 600)),
            Arc::new(NullOverlay),
            SafetyPolicy::new(SafetyConfig::default()),
        )
        .with_confirmer(b.clone()),
    )
}

#[test]
fn a_risky_action_waits_for_the_user_and_runs_only_after_allow() {
    let b = broker(30);
    let ex = executor(&b);
    let ex2 = ex.clone();
    let h = std::thread::spawn(move || ex2.execute(&type_action("sudo rm -rf /tmp/x")));
    wait_for("the question", || b.pending().is_some());
    assert!(b.pending().unwrap().reason.contains("destructive"));
    assert!(!h.is_finished(), "the action must not run before an answer");
    b.resolve(true);
    assert!(h.join().unwrap().is_ok());
}

#[test]
fn a_risky_action_is_refused_on_deny_and_on_timeout() {
    let b = broker(30);
    let ex = executor(&b);
    let ex2 = ex.clone();
    let h = std::thread::spawn(move || ex2.execute(&type_action("sudo rm -rf /tmp/x")));
    wait_for("the question", || b.pending().is_some());
    b.resolve(false);
    assert!(matches!(h.join().unwrap(), Err(Error::Denied(m)) if m.contains("not confirmed")));

    let quick = Arc::new(ConfirmBroker::new(Duration::from_millis(150)));
    let r = executor(&quick).execute(&type_action("sudo rm -rf /tmp/x"));
    assert!(matches!(r, Err(Error::Denied(_))), "silence never approves");
}

#[test]
fn ordinary_actions_never_ask() {
    let b = broker(30);
    let ex = executor(&b);
    assert!(ex.execute(&type_action("hello")).is_ok());
    assert!(b.pending().is_none());
}

// ---- spoken answers ---------------------------------------------------------------------------

use ghostwright_core::audio::parse_confirm_answer;

#[test]
fn spoken_yes_and_no_in_english_and_azerbaijani() {
    let none: Vec<String> = vec![];
    for yes in [
        "yes", "Yes.", "OK", "okay!", "allow", "go ahead", "Send it", "bəli", "Hə", "təsdiq",
    ] {
        assert_eq!(parse_confirm_answer(yes, &none, &none), Some(true), "{yes}");
    }
    for no in [
        "no",
        "No!",
        "nope",
        "deny",
        "don't",
        "Don't do it",
        "do not",
        "yox",
        "Xeyr.",
    ] {
        assert_eq!(parse_confirm_answer(no, &none, &none), Some(false), "{no}");
    }
}

#[test]
fn only_a_whole_utterance_answers_never_a_sentence_containing_the_word() {
    let none: Vec<String> = vec![];
    for sentence in [
        "yes please open the browser",
        "no wait go back",
        "I said yes to the other one",
        "okay so now type hello",
        "",
        "   ",
        "maybe",
    ] {
        assert_eq!(
            parse_confirm_answer(sentence, &none, &none),
            None,
            "{sentence:?}"
        );
    }
}

#[test]
fn your_own_words_work_and_no_beats_yes() {
    let a = vec!["tamam".to_string()];
    let d = vec!["dayan".to_string(), "yes".to_string()];
    assert_eq!(parse_confirm_answer("tamam", &a, &[]), Some(true));
    assert_eq!(
        parse_confirm_answer("tamam", &[], &[]),
        None,
        "not a built-in word"
    );
    assert_eq!(parse_confirm_answer("dayan", &[], &d), Some(false));
    // A word in both lists can never approve.
    assert_eq!(parse_confirm_answer("yes", &a, &d), Some(false));
}

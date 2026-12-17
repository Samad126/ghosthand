//! End-to-end agent-loop tests: mock screen + scripted model.

use async_trait::async_trait;
use ghostwright_agent::{Agent, StartOptions};
use ghostwright_core::config::{Config, SpeedProfile};
use ghostwright_core::event::{Event, SessionState};
use ghostwright_core::geometry::Point;
use ghostwright_core::mock::{Call, MockPlatform};
use ghostwright_core::model::*;
use ghostwright_core::platform::Platform;
use ghostwright_core::{EncodedImage, Frame, Result};
use ghostwright_models::mock::{ScriptedCall, Turn};
use ghostwright_models::MockProvider;
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;
use tokio::time::timeout;

fn call(name: &str, input: serde_json::Value) -> ScriptedCall {
    ScriptedCall {
        name: name.into(),
        input,
    }
}

fn turn(text: &str, calls: Vec<ScriptedCall>) -> Turn {
    Turn {
        text: text.into(),
        tool_calls: calls,
    }
}

fn fast_config() -> Config {
    let mut c = Config::default();
    c.agent.speed = SpeedProfile::Fastest;
    c.agent.mouse_speed = 0.0;
    c.agent.show_overlay = false;
    c.agent.grid = false; // most tests inspect raw pixels; grid tests turn it back on
    c
}

fn agent(mock: &Arc<MockPlatform>, provider: Arc<dyn ModelProvider>) -> Agent {
    Agent::new(mock.clone(), provider, fast_config())
}

/// Provider that can block a given call until released, and runs a hook before each call.
struct Hooked {
    inner: Arc<MockProvider>,
    calls: AtomicUsize,
    gate_on: Option<usize>,
    gate: Arc<Notify>,
    reached: Arc<Notify>,
    hook: Box<dyn Fn(usize) + Send + Sync>,
}

impl Hooked {
    fn new(turns: Vec<Turn>) -> Self {
        Self {
            inner: Arc::new(MockProvider::new(turns)),
            calls: AtomicUsize::new(0),
            gate_on: None,
            gate: Arc::new(Notify::new()),
            reached: Arc::new(Notify::new()),
            hook: Box::new(|_| {}),
        }
    }
}

#[async_trait]
impl ModelProvider for Hooked {
    fn name(&self) -> &str {
        "hooked"
    }
    fn model(&self) -> &str {
        "hooked"
    }
    async fn stream(&self, req: ModelRequest) -> Result<ChunkStream> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        (self.hook)(n);
        if self.gate_on == Some(n) {
            self.reached.notify_one();
            self.gate.notified().await;
        }
        self.inner.stream(req).await
    }
}

async fn finish(s: &ghostwright_agent::Session) -> ghostwright_agent::SessionResult {
    timeout(Duration::from_secs(10), s.wait())
        .await
        .expect("session timed out")
}

#[tokio::test(flavor = "multi_thread")]
async fn runs_a_task_end_to_end() {
    let mock = Arc::new(MockPlatform::new(400, 300));
    let provider = Arc::new(MockProvider::new(vec![
        turn(
            "Clicking the button.",
            vec![
                call("click", json!({"x": 100, "y": 50})),
                call("type", json!({"text": "hi"})),
            ],
        ),
        turn("", vec![call("done", json!({"summary": "typed hi"}))]),
    ]));
    let s = agent(&mock, provider.clone()).start(
        "click then type hi",
        StartOptions {
            emit_frames: true,
            ..Default::default()
        },
    );
    let r = finish(&s).await;
    assert_eq!(r.state, SessionState::Finished);
    assert_eq!(r.summary.as_deref(), Some("typed hi"));

    let calls = mock.calls();
    assert!(calls.contains(&Call::Move(Point::new(100, 50))));
    assert!(calls.contains(&Call::Type("hi".into())));

    // Second request carries tool results for both calls, then a fresh screenshot.
    let reqs = provider.requests();
    assert_eq!(reqs.len(), 2);
    let last = reqs[1].messages.last().unwrap();
    assert_eq!(last.role, Role::User);
    let results = last
        .content
        .iter()
        .filter(|b| matches!(b, ContentBlock::ToolResult { .. }))
        .count();
    assert_eq!(results, 2);
    assert!(
        last.content
            .iter()
            .any(|b| matches!(b, ContentBlock::Image { .. }))
            || last
                .content
                .iter()
                .any(|b| matches!(b, ContentBlock::Text { text } if text.contains("not changed")))
    );

    let ev = s.events();
    assert!(ev
        .iter()
        .any(|e| matches!(e, Event::Thinking { text } if text.contains("Clicking"))));
    assert!(ev.iter().any(|e| matches!(e, Event::Frame { .. })));
    let started = ev
        .iter()
        .filter(|e| matches!(e, Event::ActionStarted { .. }))
        .count();
    let finished = ev
        .iter()
        .filter(|e| matches!(e, Event::ActionFinished { .. }))
        .count();
    assert_eq!((started, finished), (2, 2));
    assert!(matches!(
        ev.last().unwrap(),
        Event::State {
            state: SessionState::Finished
        }
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn maps_model_coordinates_to_real_screen() {
    let mock = Arc::new(MockPlatform::new(2560, 1440)); // downscaled to 1280x720 for the model
    let provider = Arc::new(MockProvider::new(vec![
        turn("", vec![call("click", json!({"x": 10, "y": 20}))]),
        turn("all done", vec![]),
    ]));
    let s = agent(&mock, provider).start("t", StartOptions::default());
    let r = finish(&s).await;
    assert_eq!(r.state, SessionState::Finished);
    assert_eq!(r.summary.as_deref(), Some("all done"));
    assert!(mock.calls().contains(&Call::Move(Point::new(20, 40))));
}

#[tokio::test(flavor = "multi_thread")]
async fn denied_actions_become_errors_the_model_can_see() {
    let mock = Arc::new(MockPlatform::new(100, 100));
    let provider = Arc::new(MockProvider::new(vec![
        turn("", vec![call("key", json!({"keys": "ctrl+alt+Delete"}))]),
        turn("ok, gave up", vec![]),
    ]));
    let s = agent(&mock, provider.clone()).start("t", StartOptions::default());
    assert_eq!(finish(&s).await.state, SessionState::Finished);
    assert!(mock.calls().is_empty());
    let reqs = provider.requests();
    let blocks = &reqs[1].messages.last().unwrap().content;
    assert!(blocks.iter().any(
        |b| matches!(b, ContentBlock::ToolResult { is_error: true, content, .. }
        if matches!(&content[0], ContentBlock::Text { text } if text.contains("blocked")))
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_tool_arguments_are_recoverable() {
    let mock = Arc::new(MockPlatform::new(100, 100));
    let provider = Arc::new(MockProvider::new(vec![
        turn("", vec![call("click", json!({"x": "nope"}))]),
        turn("fine", vec![]),
    ]));
    let s = agent(&mock, provider).start("t", StartOptions::default());
    assert_eq!(finish(&s).await.state, SessionState::Finished);
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_interrupts_a_long_wait_quickly() {
    let mock = Arc::new(MockPlatform::new(100, 100));
    let provider = Arc::new(MockProvider::new(vec![turn(
        "",
        vec![call("wait", json!({"ms": 10000}))],
    )]));
    let s = agent(&mock, provider).start("t", StartOptions::default());
    tokio::time::sleep(Duration::from_millis(200)).await;
    let t = std::time::Instant::now();
    s.stop("test");
    let r = finish(&s).await;
    assert_eq!(r.state, SessionState::Stopped);
    assert!(
        t.elapsed() < Duration::from_secs(2),
        "took {:?}",
        t.elapsed()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn kill_switch_flag_alone_stops_the_session() {
    let mock = Arc::new(MockPlatform::new(100, 100));
    let provider = Arc::new(MockProvider::new(vec![turn(
        "",
        vec![call("wait", json!({"ms": 10000}))],
    )]));
    let s = agent(&mock, provider).start("t", StartOptions::default());
    tokio::time::sleep(Duration::from_millis(200)).await;
    s.stop_flag().store(true, Ordering::SeqCst); // what a hardware hotkey watcher does
    assert_eq!(finish(&s).await.state, SessionState::Stopped);
}

#[tokio::test(flavor = "multi_thread")]
async fn user_message_steers_the_next_request() {
    let mock = Arc::new(MockPlatform::new(100, 100));
    let mut h = Hooked::new(vec![turn("ok, switching", vec![])]);
    h.gate_on = Some(0); // first model call never returns on its own
    let reached = h.reached.clone();
    let h = Arc::new(h);
    let s = agent(&mock, h.clone()).start("original task", StartOptions::default());
    timeout(Duration::from_secs(5), reached.notified())
        .await
        .unwrap();
    s.send_message("actually do something else");
    let r = finish(&s).await;
    assert_eq!(r.state, SessionState::Finished);
    let reqs = h.inner.requests();
    assert_eq!(reqs.len(), 1); // call 0 was cancelled; call 1 reached the inner provider
    let text: String = reqs[0]
        .messages
        .iter()
        .flat_map(|m| m.content.iter())
        .filter_map(|b| {
            if let ContentBlock::Text { text } = b {
                Some(text.clone())
            } else {
                None
            }
        })
        .collect();
    assert!(text.contains("User update: actually do something else"));
    assert!(s
        .events()
        .iter()
        .any(|e| matches!(e, Event::UserMessage { .. })));
}

#[tokio::test(flavor = "multi_thread")]
async fn pause_and_resume() {
    let mock = Arc::new(MockPlatform::new(100, 100));
    let mut h = Hooked::new(vec![turn("finished", vec![])]);
    h.gate_on = Some(0);
    let reached = h.reached.clone();
    let h = Arc::new(h);
    let s = agent(&mock, h.clone()).start("t", StartOptions::default());
    timeout(Duration::from_secs(5), reached.notified())
        .await
        .unwrap();
    s.pause();
    for _ in 0..100 {
        if s.state() == SessionState::Paused {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(s.state(), SessionState::Paused);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        h.calls.load(Ordering::SeqCst),
        1,
        "no model calls while paused"
    );
    s.resume();
    assert_eq!(finish(&s).await.state, SessionState::Finished);
}

#[tokio::test(flavor = "multi_thread")]
async fn aborts_when_the_human_moves_the_mouse() {
    let mock = Arc::new(MockPlatform::new(1000, 1000));
    let mut h = Hooked::new(vec![
        turn("", vec![call("click", json!({"x": 10, "y": 10}))]),
        turn("", vec![call("click", json!({"x": 20, "y": 20}))]),
    ]);
    let m = mock.clone();
    h.hook = Box::new(move |n| {
        if n == 1 {
            m.mouse_move(Point::new(800, 800)).unwrap(); // the human grabs the mouse
        }
    });
    let s = agent(&mock, Arc::new(h)).start("t", StartOptions::default());
    let r = finish(&s).await;
    assert_eq!(r.state, SessionState::Stopped);
    assert_eq!(r.summary.as_deref(), Some("user took over the mouse"));
    // The second click never happened.
    assert!(!mock.calls().contains(&Call::Move(Point::new(20, 20))));
}

#[tokio::test(flavor = "multi_thread")]
async fn step_limit_and_failure_limit() {
    let mock = Arc::new(MockPlatform::new(100, 100));
    let turns = (0..10)
        .map(|_| turn("", vec![call("wait", json!({"ms": 1}))]))
        .collect();
    let s = agent(&mock, Arc::new(MockProvider::new(turns))).start(
        "t",
        StartOptions {
            max_steps: Some(3),
            ..Default::default()
        },
    );
    let r = finish(&s).await;
    assert_eq!(r.state, SessionState::Stopped);
    assert!(r.summary.unwrap().contains("step limit"));

    let turns = (0..10)
        .map(|_| turn("", vec![call("bogus", json!({}))]))
        .collect();
    let s = agent(&mock, Arc::new(MockProvider::new(turns))).start("t", StartOptions::default());
    let r = finish(&s).await;
    assert_eq!(r.state, SessionState::Failed);
    assert!(r.error.unwrap().contains("consecutive"));
}

#[tokio::test(flavor = "multi_thread")]
async fn provider_error_fails_the_session() {
    let mock = Arc::new(MockPlatform::new(100, 100));
    let s = agent(&mock, Arc::new(MockProvider::new(vec![]))).start("t", StartOptions::default());
    let r = finish(&s).await;
    assert_eq!(r.state, SessionState::Failed);
    assert!(r.error.unwrap().contains("exhausted"));
}

#[tokio::test(flavor = "multi_thread")]
async fn blackout_regions_never_reach_the_model() {
    let mock = Arc::new(MockPlatform::new(100, 100));
    mock.set_frame(Frame::solid(100, 100, [200, 200, 200, 255]));
    let mut cfg = fast_config();
    cfg.safety.blackout_regions = vec![ghostwright_core::Rect::new(0, 0, 100, 100)];
    let provider = Arc::new(MockProvider::new(vec![turn("done", vec![])]));
    let s = Agent::new(mock, provider.clone(), cfg).start("t", StartOptions::default());
    finish(&s).await;
    let first = &provider.requests()[0];
    let img = first.messages[0]
        .content
        .iter()
        .find_map(|b| {
            if let ContentBlock::Image { image } = b {
                Some(image.clone())
            } else {
                None
            }
        })
        .unwrap();
    // A fully blacked-out frame compresses to a near-black JPEG; decode and check.
    let bytes = img.bytes().unwrap();
    let decoded = image::load_from_memory(&bytes).unwrap().to_rgb8();
    assert!(decoded.pixels().all(|p| p.0.iter().all(|c| *c < 8)));
}

#[tokio::test(flavor = "multi_thread")]
async fn steering_cuts_a_long_wait_short() {
    let mock = Arc::new(MockPlatform::new(100, 100));
    let provider = Arc::new(MockProvider::new(vec![
        turn(
            "",
            vec![
                call("wait", json!({"ms": 10000})),
                call("click", json!({"x": 5, "y": 5})),
            ],
        ),
        turn("switched", vec![]),
    ]));
    let s = agent(&mock, provider.clone()).start("t", StartOptions::default());
    tokio::time::sleep(Duration::from_millis(250)).await;
    let t = std::time::Instant::now();
    s.send_message("new plan");
    let r = finish(&s).await;
    assert_eq!(r.state, SessionState::Finished);
    assert!(
        t.elapsed() < Duration::from_secs(2),
        "took {:?}",
        t.elapsed()
    );
    // The click queued after the wait was skipped, and the next request carries the new instruction.
    assert!(!mock.calls().contains(&Call::Move(Point::new(5, 5))));
    let second = provider.requests().remove(1);
    let all: String = second
        .messages
        .iter()
        .flat_map(|m| m.content.iter())
        .filter_map(|b| {
            if let ContentBlock::Text { text } = b {
                Some(text.clone())
            } else {
                None
            }
        })
        .collect();
    assert!(all.contains("User update: new plan"), "{all}");
}

// ------------------------------------------------------------------ multi-monitor

use ghostwright_core::geometry::Rect;
use ghostwright_core::platform::WindowInfo;

/// A 2000x600 desktop made of two 1000x600 monitors side by side.
fn dual() -> Arc<MockPlatform> {
    let m = Arc::new(MockPlatform::new(2000, 600));
    m.set_monitors(vec![
        Rect::new(0, 0, 1000, 600),
        Rect::new(1000, 0, 1000, 600),
    ]);
    m
}

fn first_image_dims(p: &MockProvider) -> (u32, u32) {
    let req = &p.requests()[0];
    let img = req.messages[0]
        .content
        .iter()
        .find_map(|b| {
            if let ContentBlock::Image { image } = b {
                Some(image.clone())
            } else {
                None
            }
        })
        .unwrap();
    (img.width, img.height)
}

fn run_with(
    mock: &Arc<MockPlatform>,
    monitor: &str,
    turns: Vec<Turn>,
) -> (Arc<MockProvider>, ghostwright_agent::Session) {
    let provider = Arc::new(MockProvider::new(turns));
    let mut cfg = fast_config();
    cfg.agent.monitor = monitor.into();
    let s = Agent::new(mock.clone(), provider.clone(), cfg).start("t", StartOptions::default());
    (provider, s)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chosen_monitor_is_captured_alone_and_clicks_land_on_it() {
    let mock = dual();
    let (p, s) = run_with(
        &mock,
        "2",
        vec![
            turn("", vec![call("click", json!({"x": 10, "y": 20}))]),
            turn("done", vec![]),
        ],
    );
    assert_eq!(finish(&s).await.state, SessionState::Finished);
    assert_eq!(first_image_dims(&p), (1000, 600), "only monitor 2 is shown");
    // (10,20) on monitor 2 is (1010,20) on the desktop.
    assert!(
        mock.calls().contains(&Call::Move(Point::new(1010, 20))),
        "{:?}",
        mock.calls()
    );
    let first_text: String = p.requests()[0].messages[0]
        .content
        .iter()
        .filter_map(|b| {
            if let ContentBlock::Text { text } = b {
                Some(text.clone())
            } else {
                None
            }
        })
        .collect();
    assert!(
        first_text.contains("Monitors: 1: MOCK-1")
            && first_text.contains("You are viewing monitor 2"),
        "{first_text}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_default_follows_the_monitor_the_pointer_is_on() {
    let mock = dual();
    mock.mouse_move(Point::new(1500, 100)).unwrap();
    let (p, s) = run_with(
        &mock,
        "pointer",
        vec![
            turn("", vec![call("click", json!({"x": 5, "y": 5}))]),
            turn("done", vec![]),
        ],
    );
    finish(&s).await;
    assert!(mock.calls().contains(&Call::Move(Point::new(1005, 5))));
    assert_eq!(first_image_dims(&p), (1000, 600));

    let mock = dual(); // pointer at 0,0 => monitor 1
    let (_, s) = run_with(
        &mock,
        "pointer",
        vec![
            turn("", vec![call("click", json!({"x": 5, "y": 5}))]),
            turn("done", vec![]),
        ],
    );
    finish(&s).await;
    assert!(mock.calls().contains(&Call::Move(Point::new(5, 5))));
}

#[tokio::test(flavor = "multi_thread")]
async fn focus_monitor_switches_what_the_model_sees_and_where_it_clicks() {
    let mock = dual();
    let (p, s) = run_with(
        &mock,
        "1",
        vec![
            turn("", vec![call("focus_monitor", json!({"index": 2}))]),
            turn(
                "",
                vec![
                    call("click", json!({"x": 10, "y": 20})),
                    call("focus_monitor", json!({"index": 9})),
                ],
            ),
            turn("done", vec![]),
        ],
    );
    assert_eq!(finish(&s).await.state, SessionState::Finished);
    assert!(
        mock.calls().contains(&Call::Move(Point::new(1010, 20))),
        "click after focus must land on monitor 2"
    );
    // The focus result carries a fresh screenshot and says which monitor it is.
    let reqs = p.requests();
    let blocks = &reqs[1].messages.last().unwrap().content;
    let has_image_result = blocks.iter().any(|b| matches!(b, ContentBlock::ToolResult { content, is_error: false, .. }
        if content.iter().any(|c| matches!(c, ContentBlock::Image { .. }))
            && content.iter().any(|c| matches!(c, ContentBlock::Text { text } if text.contains("now viewing monitor 2")))));
    assert!(has_image_result, "{blocks:?}");
    // A monitor that does not exist is a recoverable error listing the real ones.
    let blocks = &reqs[2].messages.last().unwrap().content;
    assert!(blocks.iter().any(|b| matches!(b, ContentBlock::ToolResult { is_error: true, content, .. }
        if matches!(&content[0], ContentBlock::Text { text } if text.contains("no monitor 9") && text.contains("MOCK-2")))));
}

#[tokio::test(flavor = "multi_thread")]
async fn all_shows_the_whole_desktop_downscaled() {
    let mock = dual();
    let (p, s) = run_with(
        &mock,
        "all",
        vec![
            turn("", vec![call("click", json!({"x": 640, "y": 100}))]),
            turn("done", vec![]),
        ],
    );
    finish(&s).await;
    // 2000x600 shown at 1280 wide: (640,100) is the desktop point (1000,156).
    assert_eq!(first_image_dims(&p).0, 1280);
    assert!(
        mock.calls().contains(&Call::Move(Point::new(1000, 156))),
        "{:?}",
        mock.calls()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn windows_and_pointer_are_reported_in_screenshot_coordinates() {
    let mock = dual();
    mock.set_windows(vec![
        WindowInfo {
            id: 1,
            title: "left".into(),
            class: "a".into(),
            rect: Rect::new(100, 50, 200, 100),
            active: false,
        },
        WindowInfo {
            id: 2,
            title: "right".into(),
            class: "b".into(),
            rect: Rect::new(1100, 50, 200, 100),
            active: true,
        },
    ]);
    mock.mouse_move(Point::new(1250, 300)).unwrap();
    let (p, s) = run_with(
        &mock,
        "2",
        vec![
            turn(
                "",
                vec![
                    call("list_windows", json!({})),
                    call("cursor_position", json!({})),
                ],
            ),
            turn("done", vec![]),
        ],
    );
    finish(&s).await;
    let reqs = p.requests();
    let results: Vec<String> = reqs[1]
        .messages
        .last()
        .unwrap()
        .content
        .iter()
        .filter_map(|b| match b {
            ContentBlock::ToolResult { content, .. } => content.iter().find_map(|c| {
                if let ContentBlock::Text { text } = c {
                    Some(text.clone())
                } else {
                    None
                }
            }),
            _ => None,
        })
        .collect();
    let wins: serde_json::Value = serde_json::from_str(&results[0]).unwrap();
    // The right window is at 100,50 in monitor 2's screenshot; the left one is on the other monitor.
    assert_eq!(
        wins[1]["rect"],
        json!({"x": 100, "y": 50, "width": 200, "height": 100})
    );
    assert_eq!(
        (
            wins[1]["monitor"].as_i64(),
            wins[1]["on_viewed_monitor"].as_bool()
        ),
        (Some(2), Some(true))
    );
    assert_eq!(
        (
            wins[0]["monitor"].as_i64(),
            wins[0]["on_viewed_monitor"].as_bool()
        ),
        (Some(1), Some(false))
    );
    let cur: serde_json::Value = serde_json::from_str(&results[1]).unwrap();
    assert_eq!(
        (
            cur["x"].as_i64(),
            cur["y"].as_i64(),
            cur["monitor"].as_i64()
        ),
        (Some(250), Some(300), Some(2))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_monitor_falls_back_to_primary_and_single_monitor_setups_are_unchanged() {
    let mock = dual();
    let (p, s) = run_with(&mock, "7", vec![turn("done", vec![])]);
    finish(&s).await;
    assert_eq!(
        first_image_dims(&p),
        (1000, 600),
        "fell back to the primary monitor"
    );

    // One monitor: no monitor chatter in the prompt.
    let single = Arc::new(MockPlatform::new(400, 300));
    let (p, s) = run_with(&single, "pointer", vec![turn("done", vec![])]);
    finish(&s).await;
    let txt: String = p.requests()[0].messages[0]
        .content
        .iter()
        .filter_map(|b| {
            if let ContentBlock::Text { text } = b {
                Some(text.clone())
            } else {
                None
            }
        })
        .collect();
    assert!(!txt.contains("Monitors:"), "{txt}");
}

fn image_in(m: &Message) -> Option<EncodedImage> {
    m.content.iter().find_map(|b| match b {
        ContentBlock::Image { image } => Some(image.clone()),
        _ => None,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn grid_is_drawn_on_what_the_model_sees_and_announced() {
    let mock = Arc::new(MockPlatform::new(400, 300));
    mock.set_frame(Frame::solid(400, 300, [255, 255, 255, 255]));
    let provider = Arc::new(MockProvider::new(vec![turn("done", vec![])]));
    let mut cfg = fast_config();
    cfg.agent.grid = true;
    cfg.agent.grid_step = 100;
    let s = Agent::new(mock, provider.clone(), cfg).start("t", StartOptions::default());
    finish(&s).await;
    let first = &provider.requests()[0].messages[0];
    let decoded = image::load_from_memory(&image_in(first).unwrap().bytes().unwrap())
        .unwrap()
        .to_rgb8();
    // On the line x=100 (away from labels) the white screen is tinted; between lines it is white.
    assert!(decoded.get_pixel(100, 250).0[1] < 235);
    assert!(decoded.get_pixel(150, 250).0.iter().all(|c| *c > 240));
    let text: String = first
        .content
        .iter()
        .filter_map(|b| match b {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(text.contains("grid"), "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn grid_off_leaves_the_picture_alone() {
    let mock = Arc::new(MockPlatform::new(400, 300));
    mock.set_frame(Frame::solid(400, 300, [255, 255, 255, 255]));
    let provider = Arc::new(MockProvider::new(vec![turn("done", vec![])]));
    let s = Agent::new(mock, provider.clone(), fast_config()).start("t", StartOptions::default());
    finish(&s).await;
    let first = &provider.requests()[0].messages[0];
    let decoded = image::load_from_memory(&image_in(first).unwrap().bytes().unwrap())
        .unwrap()
        .to_rgb8();
    assert!(decoded.pixels().all(|p| p.0.iter().all(|c| *c > 240)));
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_configured_number_of_screenshots_stay_in_the_conversation() {
    let count_images = |req: &ModelRequest| -> usize {
        fn walk(b: &[ContentBlock]) -> usize {
            b.iter()
                .map(|b| match b {
                    ContentBlock::Image { .. } => 1,
                    ContentBlock::ToolResult { content, .. } => walk(content),
                    _ => 0,
                })
                .sum()
        }
        req.messages.iter().map(|m| walk(&m.content)).sum()
    };
    for keep in [1usize, 2, 4] {
        let mock = Arc::new(MockPlatform::new(100, 100));
        let turns = (0..6)
            .map(|i| turn("", vec![call("click", json!({"x": 10 + i, "y": 10}))]))
            .chain([turn("", vec![call("done", json!({"summary": "ok"}))])])
            .collect();
        let provider = Arc::new(MockProvider::new(turns));
        let mut cfg = fast_config();
        cfg.agent.keep_images = keep;
        cfg.agent.settle_max_ms = 0; // the screen changes every capture; don't wait for it
                                     // Make every screenshot differ so each turn attaches a new one.
        let m2 = mock.clone();
        m2.set_frame_generator(|n| {
            let v = (n * 30 % 250) as u8;
            Frame::solid(100, 100, [v, v, v, 255])
        });
        let s = Agent::new(mock, provider.clone(), cfg).start("t", StartOptions::default());
        finish(&s).await;
        let reqs = provider.requests();
        let last = reqs.last().unwrap();
        assert_eq!(count_images(last), keep, "keep_images = {keep}");
    }
}

fn no_model_calls_expected() -> Arc<MockProvider> {
    Arc::new(MockProvider::new(vec![]))
}

#[tokio::test(flavor = "multi_thread")]
async fn instant_commands_run_without_calling_the_model() {
    let mock = Arc::new(MockPlatform::new(200, 200));
    let provider = no_model_calls_expected();
    let a = agent(&mock, provider.clone());
    for (task, expect) in [
        ("scroll down", Call::Scroll(0, 5)),
        ("scroll up a bit", Call::Scroll(0, -2)),
        ("open firefox", Call::Launch("firefox".into())),
        (
            "open example.com",
            Call::OpenUrl("https://example.com".into()),
        ),
        ("type hello", Call::Type("hello".into())),
    ] {
        let s = a.start(task, StartOptions::default());
        let r = finish(&s).await;
        assert_eq!(r.state, SessionState::Finished, "{task}: {r:?}");
        assert!(mock.calls().contains(&expect), "{task}: {:?}", mock.calls());
    }
    let s = a.start("press ctrl+t", StartOptions::default());
    finish(&s).await;
    let calls = mock.calls();
    assert!(calls.contains(&Call::Key("ctrl".into(), true)));
    assert!(calls.contains(&Call::Key("t".into(), true)));
    assert!(
        provider.requests().is_empty(),
        "the model must not be asked"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn instant_commands_emit_events_like_any_other_action() {
    let mock = Arc::new(MockPlatform::new(100, 100));
    let s = agent(&mock, no_model_calls_expected()).start("scroll down", StartOptions::default());
    let (_, mut rx) = s.subscribe();
    let r = finish(&s).await;
    assert_eq!(r.state, SessionState::Finished);
    let (past, _) = s.subscribe();
    let _ = &mut rx;
    assert!(past.iter().any(|e| matches!(
        e,
        Event::ActionStarted {
            action: ghostwright_core::Action::Scroll { .. },
            ..
        }
    )));
    assert!(past
        .iter()
        .any(|e| matches!(e, Event::ActionFinished { outcome, .. } if outcome.ok)));
}

#[tokio::test(flavor = "multi_thread")]
async fn instant_commands_still_pass_the_safety_gate() {
    let mock = Arc::new(MockPlatform::new(100, 100));
    let provider = no_model_calls_expected();
    let a = agent(&mock, provider.clone());
    let s = a.start("press ctrl+alt+delete", StartOptions::default());
    let r = finish(&s).await;
    assert_eq!(r.state, SessionState::Failed);
    assert!(r.error.unwrap().contains("blocked"));
    assert!(mock.calls().iter().all(|c| !matches!(c, Call::Key(..))));
    // Risky typed text needs a confirmation; the default confirmer refuses.
    let s = a.start("type \"sudo rm -rf /\"", StartOptions::default());
    assert_eq!(finish(&s).await.state, SessionState::Failed);
    assert!(mock.calls().iter().all(|c| !matches!(c, Call::Type(..))));
    assert!(provider.requests().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn again_repeats_across_sessions_of_the_same_agent() {
    let mock = Arc::new(MockPlatform::new(100, 100));
    let a = agent(&mock, no_model_calls_expected());
    finish(&a.start("scroll down 4", StartOptions::default())).await;
    finish(&a.start("again", StartOptions::default())).await;
    finish(&a.start("a little more", StartOptions::default())).await;
    let scrolls: Vec<_> = mock
        .calls()
        .into_iter()
        .filter(|c| matches!(c, Call::Scroll(..)))
        .collect();
    assert_eq!(
        scrolls,
        vec![Call::Scroll(0, 4), Call::Scroll(0, 4), Call::Scroll(0, 2)]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_launch_falls_back_to_the_model_and_other_tasks_never_skip_it() {
    let mock = Arc::new(MockPlatform::new(100, 100));
    mock.set_launch_fails(true);
    let provider = Arc::new(MockProvider::new(vec![turn(
        "",
        vec![call("done", json!({"summary": "tried the menu instead"}))],
    )]));
    let s = agent(&mock, provider.clone()).start("open zzzapp", StartOptions::default());
    let r = finish(&s).await;
    assert_eq!(r.summary.as_deref(), Some("tried the menu instead"));
    assert_eq!(provider.requests().len(), 1);

    // A normal task is not mistaken for an instant command.
    let provider = Arc::new(MockProvider::new(vec![turn("ok", vec![])]));
    let s = agent(&mock, provider.clone()).start(
        "open the calculator and compute 2+2",
        StartOptions::default(),
    );
    finish(&s).await;
    assert_eq!(provider.requests().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn instant_commands_can_be_turned_off() {
    let mock = Arc::new(MockPlatform::new(100, 100));
    let provider = Arc::new(MockProvider::new(vec![turn("hi", vec![])]));
    let mut cfg = fast_config();
    cfg.agent.instant_commands = false;
    let s = Agent::new(mock.clone(), provider.clone(), cfg)
        .start("scroll down", StartOptions::default());
    finish(&s).await;
    assert_eq!(provider.requests().len(), 1);
    assert!(mock.calls().iter().all(|c| !matches!(c, Call::Scroll(..))));
}

fn ctl(
    handle: &str,
    role: &str,
    name: &str,
    r: ghostwright_core::Rect,
) -> ghostwright_core::a11y::A11yNode {
    ghostwright_core::a11y::A11yNode {
        handle: handle.into(),
        role: role.into(),
        name: name.into(),
        rect: r,
        editable: role == "entry",
        sensitive: role == "password text",
    }
}

fn texts(m: &Message) -> String {
    fn walk(b: &[ContentBlock], out: &mut String) {
        for b in b {
            match b {
                ContentBlock::Text { text } => {
                    out.push_str(text);
                    out.push('\n');
                }
                ContentBlock::ToolResult { content, .. } => walk(content, out),
                _ => {}
            }
        }
    }
    let mut s = String::new();
    walk(&m.content, &mut s);
    s
}

fn tool_names(r: &ModelRequest) -> Vec<String> {
    r.tools.iter().map(|t| t.name.clone()).collect()
}

fn form_platform() -> Arc<MockPlatform> {
    let mock = Arc::new(MockPlatform::new(800, 600));
    mock.set_a11y(vec![
        ctl(
            "ok",
            "button",
            "OK",
            ghostwright_core::Rect::new(100, 100, 80, 40),
        ),
        ctl(
            "send",
            "button",
            "Send",
            ghostwright_core::Rect::new(300, 100, 80, 40),
        ),
        ctl(
            "pw",
            "password text",
            "Password",
            ghostwright_core::Rect::new(100, 200, 200, 30),
        ),
    ]);
    mock
}

#[tokio::test(flavor = "multi_thread")]
async fn the_model_gets_a_numbered_controls_list_and_can_press_by_number() {
    let mock = form_platform();
    let provider = Arc::new(MockProvider::new(vec![
        turn("", vec![call("press_control", json!({"n": 1}))]),
        turn("", vec![call("done", json!({"summary": "ok"}))]),
    ]));
    let s = agent(&mock, provider.clone()).start("confirm the dialog", StartOptions::default());
    assert_eq!(finish(&s).await.state, SessionState::Finished);
    assert!(mock.calls().contains(&Call::Press("ok".into())));

    let reqs = provider.requests();
    let first = texts(&reqs[0].messages[0]);
    assert!(first.contains("#1 button \"OK\" at (140, 120)"), "{first}");
    assert!(first.contains("#2 button \"Send\""), "{first}");
    assert!(
        !first.to_lowercase().contains("password"),
        "secrets must not be listed: {first}"
    );
    assert!(tool_names(&reqs[0]).contains(&"press_control".to_string()));
    assert!(tool_names(&reqs[0]).contains(&"set_text".to_string()));
    assert!(reqs[0].system.as_deref().unwrap().contains("press_control"));
}

#[tokio::test(flavor = "multi_thread")]
async fn pressing_send_is_refused_without_confirmation_and_the_model_is_told() {
    let mock = form_platform();
    let provider = Arc::new(MockProvider::new(vec![
        turn("", vec![call("press_control", json!({"n": 2}))]),
        turn("", vec![call("click", json!({"x": 340, "y": 120}))]),
        turn("", vec![call("done", json!({"summary": "gave up"}))]),
    ]));
    let s = agent(&mock, provider.clone()).start("send it", StartOptions::default());
    finish(&s).await;
    assert!(mock
        .calls()
        .iter()
        .all(|c| !matches!(c, Call::Press(_) | Call::Button(..))));
    let reqs = provider.requests();
    let seen = reqs[1].messages.iter().map(texts).collect::<String>();
    assert!(seen.contains("not confirmed"), "{seen}");
    let seen = reqs[2].messages.iter().map(texts).collect::<String>();
    assert!(
        seen.contains("Send"),
        "a pixel click on Send is gated too: {seen}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn without_accessibility_the_tools_and_list_are_absent() {
    let mock = Arc::new(MockPlatform::new(200, 200));
    let provider = Arc::new(MockProvider::new(vec![turn("hi", vec![])]));
    finish(&agent(&mock, provider.clone()).start("look", StartOptions::default())).await;
    let r = &provider.requests()[0];
    assert!(!tool_names(r).contains(&"press_control".to_string()));
    assert!(!tool_names(r).contains(&"set_text".to_string()));
    assert!(!texts(&r.messages[0]).contains("Controls in the focused app"));

    // Same when the platform has controls but the user turned the feature off.
    let mock = form_platform();
    let provider = Arc::new(MockProvider::new(vec![turn("hi", vec![])]));
    let mut cfg = fast_config();
    cfg.agent.a11y = false;
    finish(&Agent::new(mock, provider.clone(), cfg).start("look", StartOptions::default())).await;
    let r = &provider.requests()[0];
    assert!(!tool_names(r).contains(&"press_control".to_string()));
    assert!(!texts(&r.messages[0]).contains("Controls in the focused app"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_list_is_refreshed_after_actions_and_old_numbers_stop_working() {
    let mock = form_platform();
    let m2 = mock.clone();
    let provider = Arc::new(Hooked::new(vec![
        turn("", vec![call("click", json!({"x": 10, "y": 10}))]),
        turn("", vec![call("press_control", json!({"n": 1}))]),
        turn("", vec![call("done", json!({"summary": "x"}))]),
    ]));
    // While the first click runs, a new dialog replaces the form; the list after the click shows it.
    let mut p = provider;
    Arc::get_mut(&mut p).unwrap().hook = Box::new(move |n| {
        if n == 0 {
            m2.set_frame(Frame::solid(800, 600, [10, 90, 200, 255]));
            m2.set_a11y(vec![ctl(
                "dlg",
                "button",
                "Close dialog",
                ghostwright_core::Rect::new(0, 0, 50, 20),
            )]);
        }
    });
    let inner = p.inner.clone();
    let s = agent(&mock, p).start("t", StartOptions::default());
    finish(&s).await;
    let reqs = inner.requests();
    let second = reqs[1].messages.iter().map(texts).collect::<String>();
    assert!(
        second.contains("Close dialog"),
        "fresh list after the click: {second}"
    );
    assert!(
        mock.calls().contains(&Call::Press("dlg".into())),
        "{:?}",
        mock.calls()
    );
}

fn latency_dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("gh-latency-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

#[tokio::test(flavor = "multi_thread")]
async fn latency_log_records_the_six_clocks_and_never_what_was_typed() {
    let dir = latency_dir("clocks");

    let mock = Arc::new(MockPlatform::new(120, 120));
    mock.set_frame_generator(|n| {
        let v = (n * 40 % 250) as u8;
        Frame::solid(120, 120, [v, v, v, 255])
    });
    let mut p = Hooked::new(vec![
        turn(
            "",
            vec![
                call("type", json!({"text": "hunter2-typed-secret"})),
                call("wait", json!({"ms": 120})),
            ],
        ),
        turn("", vec![call("done", json!({"summary": "ok"}))]),
    ]);
    // The first request takes a while to get going.
    p.hook = Box::new(|n| {
        if n == 0 {
            std::thread::sleep(Duration::from_millis(70));
        }
    });
    let mut cfg = fast_config();
    cfg.agent.latency_log = true;
    cfg.agent.latency_log_dir = Some(dir.to_string_lossy().into());
    cfg.agent.settle_max_ms = 200;
    let s = Agent::new(mock, Arc::new(p), cfg).start("log it", StartOptions::default());
    assert_eq!(finish(&s).await.state, SessionState::Finished);

    let path = dir.join(format!("{}.jsonl", s.id()));
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        !text.contains("hunter2"),
        "typed text leaked into the log: {text}"
    );
    let rows = ghostwright_core::timing::read_records(&path).unwrap();
    assert_eq!(rows.len(), 2, "{text}");
    assert_eq!(
        rows.iter().map(|r| r.action.as_str()).collect::<Vec<_>>(),
        ["type", "wait"]
    );
    assert!(rows
        .iter()
        .all(|r| r.session == s.id().to_string() && r.turn == 1));
    let (t, w) = (&rows[0].timings, &rows[1].timings);
    assert!(
        t.transport_ms.unwrap() >= 60,
        "transport {:?}",
        t.transport_ms
    );
    assert!(
        w.dispatch_ms.unwrap() >= 110,
        "a 120 ms wait: {:?}",
        w.dispatch_ms
    );
    assert!(t.observe_ms.is_some() && t.inference_ms.is_some());
    // The batch clocks are on every action of the batch, identically.
    assert!(t.app_response_ms.is_some() && t.feedback_ms.is_some());
    assert_eq!(
        (t.app_response_ms, t.feedback_ms),
        (w.app_response_ms, w.feedback_ms)
    );
    assert!(
        w.inference_ms >= t.inference_ms,
        "later tool calls arrive later"
    );

    // The event stream carries the per-action clocks that were known at the time.
    let ev = s.events();
    assert!(ev.iter().any(|e| matches!(
        e,
        Event::ActionFinished { timings: Some(t), .. } if t.dispatch_ms.is_some() && t.transport_ms.is_some()
    )));
}

#[tokio::test(flavor = "multi_thread")]
async fn latency_log_is_off_by_default_and_covers_instant_commands() {
    let mock = Arc::new(MockPlatform::new(50, 50));
    let none = agent(&mock, no_model_calls_expected());
    let s = none.start("scroll down", StartOptions::default());
    finish(&s).await;
    let dir = latency_dir("instant");
    assert!(!dir.exists(), "nothing is written unless asked");

    let mut cfg = fast_config();
    cfg.agent.latency_log = true;
    cfg.agent.latency_log_dir = Some(dir.to_string_lossy().into());
    let a = Agent::new(mock, no_model_calls_expected(), cfg);
    let s = a.start("scroll down", StartOptions::default());
    finish(&s).await;
    let rows =
        ghostwright_core::timing::read_records(&dir.join(format!("{}.jsonl", s.id()))).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].action.as_str(), rows[0].turn), ("scroll", 0));
    assert!(rows[0].timings.dispatch_ms.is_some() && rows[0].timings.transport_ms.is_none());
}

#[derive(Default)]
struct Drawn(std::sync::Mutex<Vec<ghostwright_core::overlay::OverlayItem>>);
impl ghostwright_core::overlay::Overlay for Drawn {
    fn draw(&self, item: ghostwright_core::overlay::OverlayItem) -> Result<u64> {
        self.0.lock().unwrap().push(item);
        Ok(1)
    }
    fn remove(&self, _: u64) -> Result<()> {
        Ok(())
    }
    fn clear(&self) -> Result<()> {
        Ok(())
    }
}

fn mode_agent(
    mock: &Arc<MockPlatform>,
    provider: Arc<dyn ModelProvider>,
    mode: ghostwright_core::config::InputMode,
) -> Agent {
    let mut cfg = fast_config();
    cfg.agent.mode = mode;
    Agent::new(mock.clone(), provider, cfg)
}

fn input_calls(m: &MockPlatform) -> Vec<Call> {
    m.calls()
        .into_iter()
        .filter(|c| !matches!(c, Call::Move(_)))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn guide_mode_points_and_never_acts() {
    use ghostwright_core::config::InputMode;
    let mock = Arc::new(MockPlatform::new(400, 300));
    let provider = Arc::new(MockProvider::new(vec![
        turn(
            "The Save button is here.",
            vec![
                call("point", json!({"x": 200, "y": 100, "label": "Save"})),
                // A model that ignores the instructions is still stopped.
                call("click", json!({"x": 200, "y": 100})),
            ],
        ),
        turn(
            "",
            vec![call("done", json!({"summary": "Click Save, top right."}))],
        ),
    ]));
    let drawn = Arc::new(Drawn::default());
    let s = mode_agent(&mock, provider.clone(), InputMode::Guide)
        .with_overlay(drawn.clone())
        .start("how do I save?", StartOptions::default());
    let r = finish(&s).await;
    assert_eq!(r.state, SessionState::Finished);
    assert_eq!(r.summary.as_deref(), Some("Click Save, top right."));
    assert!(
        mock.calls().is_empty(),
        "guide mode touched the machine: {:?}",
        mock.calls()
    );
    let items = drawn.0.lock().unwrap().clone();
    assert!(items.iter().any(|i| matches!(i, ghostwright_core::overlay::OverlayItem::Highlight { at, .. } if *at == Point::new(200, 100))));
    assert!(items.iter().any(
        |i| matches!(i, ghostwright_core::overlay::OverlayItem::Text { text, .. } if text == "Save")
    ));
    // The model was only offered tools that fit, and was told the rules.
    let first = &provider.requests()[0];
    let names = tool_names(first);
    assert!(names.contains(&"point".to_string()) && names.contains(&"screenshot".to_string()));
    for banned in ["click", "type", "key", "drag", "scroll", "press_control"] {
        assert!(
            !names.contains(&banned.to_string()),
            "{banned} offered in guide mode"
        );
    }
    assert!(first.system.as_deref().unwrap().contains("guide mode"));
    // And the refused click came back as an error the model can read.
    let seen = provider.requests()[1]
        .messages
        .iter()
        .map(texts)
        .collect::<String>();
    assert!(seen.contains("guide mode"), "{seen}");
}

#[tokio::test(flavor = "multi_thread")]
async fn dry_run_plans_without_input_and_ignores_the_user_moving_the_mouse() {
    use ghostwright_core::config::InputMode;
    let mock = Arc::new(MockPlatform::new(400, 300));
    let m2 = mock.clone();
    let mut p = Hooked::new(vec![
        turn(
            "",
            vec![
                call("click", json!({"x": 100, "y": 50})),
                call("type", json!({"text": "hello"})),
                call("key", json!({"keys": "Return"})),
            ],
        ),
        turn("", vec![call("click", json!({"x": 120, "y": 60}))]),
        turn("", vec![call("done", json!({"summary": "planned"}))]),
    ]);
    // The user wanders off with the mouse while the model thinks: irrelevant, nothing is driven.
    p.hook = Box::new(move |n| {
        if n == 1 {
            let _ = m2.mouse_move(Point::new(390, 290));
        }
    });
    let inner = p.inner.clone();
    let s = mode_agent(&mock, Arc::new(p), InputMode::DryRun)
        .start("do the thing", StartOptions::default());
    let r = finish(&s).await;
    assert_eq!(r.state, SessionState::Finished, "{r:?}");
    assert!(input_calls(&mock).is_empty(), "{:?}", mock.calls());
    let seen = inner.requests()[1]
        .messages
        .iter()
        .map(texts)
        .collect::<String>();
    assert!(
        seen.contains("dry-run: would left click at 100, 50"),
        "{seen}"
    );
    assert!(seen.contains("dry-run: would type"), "{seen}");
    assert!(inner.requests()[0]
        .system
        .as_deref()
        .unwrap()
        .contains("dry run"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_can_override_the_configured_mode() {
    use ghostwright_core::config::InputMode;
    let mock = Arc::new(MockPlatform::new(100, 100));
    let provider = Arc::new(MockProvider::new(vec![
        turn("", vec![call("type", json!({"text": "x"}))]),
        turn("", vec![call("done", json!({"summary": "ok"}))]),
    ]));
    let a = mode_agent(&mock, provider, InputMode::Drive);
    let s = a.start(
        "t",
        StartOptions {
            mode: Some(InputMode::DryRun),
            ..Default::default()
        },
    );
    finish(&s).await;
    assert!(input_calls(&mock).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn background_mode_works_through_controls_and_refuses_pixels() {
    use ghostwright_core::config::InputMode;
    let mock = form_platform();
    let provider = Arc::new(MockProvider::new(vec![
        turn(
            "",
            vec![
                call("click", json!({"x": 140, "y": 120})),
                call("press_control", json!({"n": 1})),
            ],
        ),
        turn("", vec![call("done", json!({"summary": "pressed OK"}))]),
    ]));
    let s = mode_agent(&mock, provider.clone(), InputMode::Background)
        .start("confirm the dialog", StartOptions::default());
    assert_eq!(finish(&s).await.state, SessionState::Finished);
    assert_eq!(mock.calls(), vec![Call::Press("ok".into())]);
    let names = tool_names(&provider.requests()[0]);
    assert!(
        names.contains(&"press_control".to_string()) && names.contains(&"set_text".to_string())
    );
    for banned in ["click", "type", "key", "scroll", "point"] {
        assert!(!names.contains(&banned.to_string()), "{banned}");
    }
    let seen = provider.requests()[1]
        .messages
        .iter()
        .map(texts)
        .collect::<String>();
    assert!(seen.contains("background mode"), "{seen}");
}

#[tokio::test(flavor = "multi_thread")]
async fn background_mode_without_accessibility_fails_clearly() {
    use ghostwright_core::config::InputMode;
    let mock = Arc::new(MockPlatform::new(100, 100));
    let provider = Arc::new(MockProvider::new(vec![]));
    let s = mode_agent(&mock, provider.clone(), InputMode::Background)
        .start("t", StartOptions::default());
    let r = finish(&s).await;
    assert_eq!(r.state, SessionState::Failed);
    assert!(r.error.unwrap().contains("accessibility"));
    assert!(provider.requests().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn instant_commands_respect_the_mode_too() {
    use ghostwright_core::config::InputMode;
    let mock = Arc::new(MockPlatform::new(100, 100));
    let provider = no_model_calls_expected();
    // Dry run: reported, not done.
    let s = mode_agent(&mock, provider.clone(), InputMode::DryRun)
        .start("scroll down", StartOptions::default());
    assert_eq!(finish(&s).await.state, SessionState::Finished);
    assert!(input_calls(&mock).is_empty());
    let ev = s.events();
    assert!(ev.iter().any(|e| matches!(e, Event::ActionFinished { outcome, .. } if outcome.message.as_deref().is_some_and(|m| m.starts_with("dry-run")))));
    // Guide: refused.
    let s =
        mode_agent(&mock, provider, InputMode::Guide).start("scroll down", StartOptions::default());
    assert_eq!(finish(&s).await.state, SessionState::Failed);
    assert!(input_calls(&mock).is_empty());
}

/// Poll until `f` holds, for at most 5 seconds: a loaded machine is slow, not wrong.
async fn eventually(mut f: impl FnMut() -> bool) -> bool {
    for _ in 0..250 {
        if f() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

fn sampler_agent(mock: &Arc<MockPlatform>, provider: Arc<dyn ModelProvider>) -> Agent {
    let mut cfg = fast_config();
    cfg.agent.sampler = true;
    cfg.agent.fps = 0.5; // one sample when woken, the next two seconds later
    Agent::new(mock.clone(), provider, cfg)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fresh_sample_serves_the_first_screenshot_and_later_ones_are_always_captured() {
    let mock = Arc::new(MockPlatform::new(200, 100));
    let m2 = mock.clone();
    let seen_at_first_request = Arc::new(AtomicUsize::new(usize::MAX));
    let seen = seen_at_first_request.clone();
    let mut p = Hooked::new(vec![
        turn("", vec![call("click", json!({"x": 5, "y": 5}))]),
        turn("", vec![call("done", json!({"summary": "ok"}))]),
    ]);
    p.hook = Box::new(move |n| {
        if n == 0 {
            seen.store(m2.capture_count(), Ordering::SeqCst);
        }
    });
    let inner = p.inner.clone();
    let a = sampler_agent(&mock, Arc::new(p));
    a.note_activity(); // the user starts talking: one sample is taken at once
    assert!(eventually(|| mock.capture_count() >= 1).await);
    // (At 0.5 fps the next sample is two seconds away.)
    assert_eq!(mock.capture_count(), 1);
    let s = a.start("look around", StartOptions::default());
    assert_eq!(finish(&s).await.state, SessionState::Finished);
    assert_eq!(
        seen_at_first_request.load(Ordering::SeqCst),
        1,
        "the first screenshot came from the sample: no extra capture before the model was asked"
    );
    // The screenshot after the click is captured fresh (the sample is stale by then).
    assert!(mock.capture_count() >= 2);
    let second = inner.requests()[1]
        .messages
        .iter()
        .map(texts)
        .collect::<String>();
    assert!(
        second.contains("not changed") || second.contains("Current screen"),
        "{second}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn without_the_sampler_nothing_runs_in_the_background() {
    let mock = Arc::new(MockPlatform::new(50, 50));
    let a = agent(&mock, Arc::new(MockProvider::new(vec![turn("hi", vec![])])));
    a.note_activity();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        mock.capture_count(),
        0,
        "off by default: waking it does nothing"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_model_is_told_when_the_screen_changed_while_the_user_spoke() {
    let mock = Arc::new(MockPlatform::new(120, 80));
    mock.set_frame_generator(|n| {
        let v = if n < 1 { 255 } else { 20 };
        Frame::solid(120, 80, [v, v, v, 255])
    });
    let provider = Arc::new(MockProvider::new(vec![turn("hi", vec![])]));
    let mut cfg = fast_config();
    cfg.agent.sampler = true;
    cfg.agent.fps = 20.0;
    let a = Agent::new(mock.clone(), provider.clone(), cfg);
    a.note_activity();
    // Wait until the sampler has seen the screen change (the generator flips after one capture).
    let m3 = mock.clone();
    assert!(eventually(|| m3.capture_count() >= 3).await);
    tokio::time::sleep(Duration::from_millis(120)).await;
    finish(&a.start("what is that", StartOptions::default())).await;
    let first = texts(&provider.requests()[0].messages[0]);
    assert!(
        first.contains("changing while the user was speaking"),
        "{first}"
    );
    // A quiet screen says nothing.
    let mock = Arc::new(MockPlatform::new(120, 80));
    let provider = Arc::new(MockProvider::new(vec![turn("hi", vec![])]));
    let mut cfg = fast_config();
    cfg.agent.sampler = true;
    cfg.agent.fps = 20.0;
    let a = Agent::new(mock, provider.clone(), cfg);
    a.note_activity();
    tokio::time::sleep(Duration::from_millis(250)).await;
    finish(&a.start("what is that", StartOptions::default())).await;
    assert!(!texts(&provider.requests()[0].messages[0]).contains("changing while"));
}

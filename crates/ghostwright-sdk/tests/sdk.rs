//! The SDK against a real in-process server over TCP.

use futures::StreamExt;
use ghostwright_agent::Agent;
use ghostwright_core::action::Action;
use ghostwright_core::api::ClientMessage;
use ghostwright_core::config::{Config, SpeedProfile};
use ghostwright_core::event::{Event, SessionState};
use ghostwright_core::mock::{Call, MockPlatform};
use ghostwright_core::overlay::{NullOverlay, OverlayItem};
use ghostwright_models::mock::{ScriptedCall, Turn};
use ghostwright_models::MockProvider;
use ghostwright_sdk::{Client, Error};
use ghostwright_server::AppState;
use serde_json::json;
use std::sync::Arc;

async fn start(turns: Vec<Turn>) -> (Client, Arc<MockPlatform>) {
    let mock = Arc::new(MockPlatform::new(160, 90));
    let mut cfg = Config::default();
    cfg.agent.speed = SpeedProfile::Fastest;
    cfg.agent.mouse_speed = 0.0;
    let agent = Agent::new(mock.clone(), Arc::new(MockProvider::new(turns)), cfg);
    let state = AppState::new(
        agent,
        Arc::new(NullOverlay),
        "mock",
        "m",
        "tok".into(),
        None,
    );
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        ghostwright_server::serve(state, "127.0.0.1:0".parse().unwrap(), |a| {
            let _ = tx.send(a);
        })
        .await
        .unwrap()
    });
    let addr = rx.await.unwrap();
    (Client::new(format!("http://{addr}"), "tok"), mock)
}

fn turn(text: &str, calls: Vec<(&str, serde_json::Value)>) -> Turn {
    Turn {
        text: text.into(),
        tool_calls: calls
            .into_iter()
            .map(|(n, i)| ScriptedCall {
                name: n.into(),
                input: i,
            })
            .collect(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn direct_control_surface() {
    let (c, mock) = start(vec![]).await;
    assert!(c.health().await.unwrap());
    assert_eq!(c.models().await.unwrap().model, "m");
    assert_eq!(c.screen_info().await.unwrap().width, 160);
    assert!(c.openapi().await.unwrap()["paths"]["/v1/actions"].is_object());
    assert!(c.config().await.unwrap()["agent"].is_object());

    let shot = c.screenshot(None, false).await.unwrap();
    assert_eq!((shot.mime.as_str(), shot.width), ("image/png", 160));
    let crop = c
        .screenshot(Some(ghostwright_core::Rect::new(0, 0, 20, 10)), true)
        .await
        .unwrap();
    assert_eq!((crop.mime.as_str(), crop.height), ("image/jpeg", 10));

    assert!(
        c.action(Action::Type { text: "x".into() })
            .await
            .unwrap()
            .ok
    );
    assert!(mock.calls().contains(&Call::Type("x".into())));
    match c
        .action(Action::Key {
            keys: "ctrl+alt+delete".into(),
        })
        .await
    {
        Err(Error::Api {
            status: 403, code, ..
        }) => assert_eq!(code, "denied"),
        other => panic!("{other:?}"),
    }
    let items = c
        .batch(vec![Action::Wait { ms: 1 }, Action::CursorPosition], true)
        .await
        .unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(c.monitors().await.unwrap().len(), 1);
    let mon = c.screenshot_monitor("1", None, false).await.unwrap();
    assert_eq!(mon.width, 160);
    assert!(c.windows().await.unwrap().is_empty());
    c.set_clipboard("clip").await.unwrap();
    assert_eq!(c.clipboard().await.unwrap(), "clip");
    let id = c
        .draw_overlay(OverlayItem::Status { text: "x".into() })
        .await
        .unwrap();
    c.remove_overlay(id).await.unwrap();
    c.clear_overlay().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_token_is_rejected() {
    let (c, _) = start(vec![]).await;
    let base = format!("http://{}", c.base_url());
    let bad = Client::new(base, "nope");
    assert!(bad.health().await.unwrap()); // health is public
    assert!(matches!(
        bad.models().await,
        Err(Error::Api { status: 401, .. })
    ));
    assert!(matches!(
        bad.create_session("x").await,
        Err(Error::Api { status: 401, .. })
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn session_flow_with_events_and_wait() {
    let (c, _) = start(vec![
        turn("go", vec![("click", json!({"x": 1, "y": 2}))]),
        turn("", vec![("done", json!({"summary": "fin"}))]),
    ])
    .await;
    let s = c.create_session("task").await.unwrap();
    let mut ev = c.events(s.id).await.unwrap();
    let mut kinds = vec![];
    while let Some(e) = ev.next().await {
        kinds.push(e.unwrap());
    }
    assert!(kinds
        .iter()
        .any(|e| matches!(e, Event::Finished { summary } if summary == "fin")));
    let info = c.wait(s.id).await.unwrap();
    assert_eq!(info.state, SessionState::Finished);
    assert_eq!(c.sessions().await.unwrap().len(), 1);
    c.delete_session(s.id).await.unwrap();
    assert!(matches!(
        c.session(s.id).await,
        Err(Error::Api { status: 404, .. })
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn websocket_stop() {
    let (c, _) = start(vec![turn("", vec![("wait", json!({"ms": 10000}))])]).await;
    let s = c.create_session("long").await.unwrap();
    let mut sock = c.socket(s.id).await.unwrap();
    let mut stopped = false;
    while let Some(e) = sock.events.next().await {
        match e.unwrap() {
            Event::ActionStarted { .. } => sock
                .send(ClientMessage::Stop { reason: None })
                .await
                .unwrap(),
            Event::State {
                state: SessionState::Stopped,
            } => {
                stopped = true;
                break;
            }
            _ => {}
        }
    }
    assert!(stopped);
}

#[tokio::test(flavor = "multi_thread")]
async fn pause_resume_and_steering_over_http() {
    let (c, _) = start(vec![turn("", vec![("wait", json!({"ms": 10000}))])]).await;
    let s = c.create_session("p").await.unwrap();
    c.send_message(s.id, "hello").await.unwrap();
    c.pause(s.id).await.unwrap();
    c.resume(s.id).await.unwrap();
    c.stop(s.id).await.unwrap();
    let info = tokio::time::timeout(std::time::Duration::from_secs(10), c.wait(s.id))
        .await
        .unwrap()
        .unwrap();
    assert!(info.state.is_terminal());
}

#[tokio::test(flavor = "multi_thread")]
async fn send_audio_via_sdk() {
    let (c, _) = start(vec![turn("", vec![("wait", json!({"ms": 10000}))])]).await;
    let s = c.create_session("long").await.unwrap();
    let pcm = ghostwright_core::audio::Pcm::new(16_000, vec![50; 1600]);
    // Server in this fixture has no STT configured: a typed error, not a crash.
    match c.send_audio(s.id, &pcm).await {
        Err(Error::Api {
            status: 501, code, ..
        }) => assert_eq!(code, "stt_not_configured"),
        other => panic!("{other:?}"),
    }
    c.stop(s.id).await.unwrap();
}

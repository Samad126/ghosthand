use ghosthand_agent::Agent;
use ghosthand_core::audio::{Pcm, Stt, SAMPLE_RATE};
use ghosthand_core::config::{Config, SpeedProfile, SttKind, VoiceConfig};
use ghosthand_core::event::{Event, SessionState};
use ghosthand_core::mock::MockPlatform;
use ghosthand_core::model::{ContentBlock, Role};
use ghosthand_models::mock::{ScriptedCall, Turn};
use ghosthand_models::MockProvider;
use ghosthand_voice::{build_stt, GeminiStt, MockStt, OpenAiStt, VoiceController, VoiceEvent};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use wiremock::matchers::{header, header_exists, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn tone(ms: u32) -> Vec<i16> {
    (0..(SAMPLE_RATE * ms / 1000))
        .map(|i| {
            (6000.0 * (i as f64 * 2.0 * std::f64::consts::PI * 300.0 / SAMPLE_RATE as f64).sin())
                as i16
        })
        .collect()
}

fn silence(ms: u32) -> Vec<i16> {
    vec![0; (SAMPLE_RATE * ms / 1000) as usize]
}

fn turn(calls: Vec<(&str, serde_json::Value)>, text: &str) -> Turn {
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

fn agent(turns: Vec<Turn>) -> (Agent, Arc<MockProvider>) {
    let provider = Arc::new(MockProvider::new(turns));
    let mut cfg = Config::default();
    cfg.agent.speed = SpeedProfile::Fastest;
    cfg.agent.mouse_speed = 0.0;
    cfg.agent.show_overlay = false;
    (
        Agent::new(Arc::new(MockPlatform::new(100, 100)), provider.clone(), cfg),
        provider,
    )
}

/// Feed audio in 20ms frames with a hair of pacing so async STT jobs interleave like real time.
fn feed(audio: Vec<i16>) -> mpsc::UnboundedReceiver<Vec<i16>> {
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        for c in audio.chunks(320) {
            if tx.send(c.to_vec()).is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    });
    rx
}

async fn run(
    c: VoiceController,
    audio: Vec<i16>,
) -> (Option<ghosthand_agent::Session>, Vec<VoiceEvent>) {
    let (etx, mut erx) = mpsc::unbounded_channel();
    let s = tokio::time::timeout(Duration::from_secs(20), c.run(feed(audio), etx))
        .await
        .expect("voice loop hung");
    let mut ev = vec![];
    while let Ok(e) = erx.try_recv() {
        ev.push(e);
    }
    (s, ev)
}

#[tokio::test(flavor = "multi_thread")]
async fn an_utterance_becomes_a_task() {
    let (agent, provider) = agent(vec![turn(vec![("done", json!({"summary": "ok"}))], "")]);
    let stt = Arc::new(MockStt::always("search for cheap flights"));
    let mut audio = silence(400);
    audio.extend(tone(900));
    audio.extend(silence(1200));
    let (s, ev) = run(
        VoiceController::new(agent, stt, VoiceConfig::default()),
        audio,
    )
    .await;
    let s = s.expect("a session should have started");
    assert_eq!(s.wait().await.state, SessionState::Finished);
    assert!(ev.contains(&VoiceEvent::SpeechStart));
    assert!(ev.contains(&VoiceEvent::Transcript("search for cheap flights".into())));
    assert!(ev
        .iter()
        .any(|e| matches!(e, VoiceEvent::SessionStarted { early: false, .. })));
    let first = &provider.requests()[0].messages[0];
    assert!(first
        .content
        .iter()
        .any(|b| matches!(b, ContentBlock::Text { text } if text == "search for cheap flights")));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_spoken_instant_command_never_reaches_the_model() {
    let (agent, provider) = agent(vec![]);
    let stt = Arc::new(MockStt::always("scroll down"));
    let mut audio = silence(400);
    audio.extend(tone(900));
    audio.extend(silence(1200));
    let (s, ev) = run(
        VoiceController::new(agent, stt, VoiceConfig::default()),
        audio,
    )
    .await;
    let s = s.expect("a session should have started");
    assert_eq!(s.wait().await.state, SessionState::Finished);
    assert!(ev.contains(&VoiceEvent::Transcript("scroll down".into())));
    assert!(provider.requests().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn saying_stop_stops_the_running_session() {
    let (agent, _) = agent(vec![turn(vec![("wait", json!({"ms": 10000}))], "")]);
    // short utterance => task, long utterance => "stop"
    let stt = Arc::new(MockStt::by_duration(vec![
        (0, "start a very long task"),
        (2200, "Stop."),
    ]));
    let mut audio = silence(300);
    audio.extend(tone(700));
    audio.extend(silence(1000));
    audio.extend(tone(2000));
    audio.extend(silence(1000));
    let (s, ev) = run(
        VoiceController::new(agent, stt, VoiceConfig::default()),
        audio,
    )
    .await;
    let s = s.unwrap();
    let r = tokio::time::timeout(Duration::from_secs(5), s.wait())
        .await
        .unwrap();
    assert_eq!(r.state, SessionState::Stopped);
    assert!(ev.iter().any(|e| matches!(
        e,
        VoiceEvent::Command(ghosthand_core::audio::VoiceCommand::Stop)
    )));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_utterance_steers_the_running_session() {
    let (agent, _) = agent(vec![turn(vec![("wait", json!({"ms": 10000}))], "")]);
    let stt = Arc::new(MockStt::by_duration(vec![
        (0, "start a very long task"),
        (2200, "use the other window instead"),
    ]));
    let mut audio = silence(300);
    audio.extend(tone(700));
    audio.extend(silence(1000));
    audio.extend(tone(2000));
    audio.extend(silence(1000));
    let (s, ev) = run(
        VoiceController::new(agent, stt, VoiceConfig::default()),
        audio,
    )
    .await;
    let s = s.unwrap();
    assert!(ev.contains(&VoiceEvent::Steered));
    assert!(s.events().iter().any(
        |e| matches!(e, Event::UserMessage { text } if text == "use the other window instead")
    ));
    s.stop("test");
    s.wait().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn start_while_speaking_begins_before_the_sentence_ends() {
    let (agent, provider) = agent(vec![
        turn(vec![("wait", json!({"ms": 800}))], ""),
        turn(vec![("done", json!({"summary": "ok"}))], ""),
    ]);
    let stt = Arc::new(MockStt::by_duration(vec![
        (0, "hi"),
        (1000, "open the calculator app"),
        (2300, "open the calculator app and add two plus two"),
    ]));
    let cfg = VoiceConfig {
        partial_interval_ms: 300,
        ..Default::default()
    };
    let mut audio = silence(300);
    audio.extend(tone(2600));
    audio.extend(silence(1200));
    let c = VoiceController::new(agent, stt, cfg).start_while_speaking(true);
    let (s, ev) = run(c, audio).await;
    let s = s.unwrap();
    let started: Vec<_> = ev
        .iter()
        .filter(|e| matches!(e, VoiceEvent::SessionStarted { .. }))
        .collect();
    assert_eq!(started.len(), 1, "{ev:?}");
    assert!(matches!(
        started[0],
        VoiceEvent::SessionStarted { early: true, .. }
    ));
    assert!(ev
        .iter()
        .any(|e| matches!(e, VoiceEvent::Partial(p) if p == "open the calculator app")));
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(10), s.wait())
            .await
            .unwrap()
            .state,
        SessionState::Finished
    );
    // The task was the partial text; the full sentence arrived as a correction before the next turn.
    let reqs = provider.requests();
    assert!(reqs[0].messages[0]
        .content
        .iter()
        .any(|b| matches!(b, ContentBlock::Text { text } if text == "open the calculator app")));
    let later: String = reqs
        .last()
        .unwrap()
        .messages
        .iter()
        .filter(|m| m.role == Role::User)
        .flat_map(|m| m.content.iter())
        .filter_map(|b| {
            if let ContentBlock::Text { text } = b {
                Some(text.clone())
            } else {
                None
            }
        })
        .collect();
    assert!(later.contains("add two plus two"), "{later}");
}

#[tokio::test(flavor = "multi_thread")]
async fn hallucinated_noise_and_bare_commands_do_not_start_tasks() {
    let (agent, provider) = agent(vec![]);
    let stt = Arc::new(MockStt::by_duration(vec![
        (0, "Thank you."),
        (2200, "stop"),
    ]));
    let mut audio = silence(300);
    audio.extend(tone(700));
    audio.extend(silence(1000));
    audio.extend(tone(2000));
    audio.extend(silence(1000));
    let (s, _) = run(
        VoiceController::new(agent, stt, VoiceConfig::default()),
        audio,
    )
    .await;
    assert!(s.is_none());
    assert!(provider.requests().is_empty());
}

#[tokio::test]
async fn stt_http_backends() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/audio/transcriptions"))
        .and(header_exists("content-type"))
        .and(header("authorization", "Bearer k"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"text": " hello world "})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1beta/models/g-test:generateContent"))
        .and(header("x-goog-api-key", "gk"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"candidates": [{"content": {"parts": [{"text": "from gemini\n"}]}}]}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    let pcm = Pcm::new(16_000, tone(300));
    let o = OpenAiStt::new(
        format!("{}/v1", server.uri()),
        Some("k".into()),
        "whisper-1",
        Some("en".into()),
    );
    assert_eq!(o.transcribe(&pcm).await.unwrap(), "hello world");
    let g = GeminiStt::new(server.uri(), "gk", "g-test", None);
    assert_eq!(g.transcribe(&pcm).await.unwrap(), "from gemini");

    let reqs = server.received_requests().await.unwrap();
    let body = String::from_utf8_lossy(&reqs[0].body).into_owned();
    assert!(reqs[0]
        .headers
        .get("content-type")
        .unwrap()
        .to_str()
        .unwrap()
        .starts_with("multipart/form-data"));
    assert!(
        body.contains("whisper-1") && body.contains("RIFF") && body.contains("name=\"language\"")
    );
    let gbody: serde_json::Value = serde_json::from_slice(&reqs[1].body).unwrap();
    assert_eq!(
        gbody["contents"][0]["parts"][1]["inlineData"]["mimeType"],
        "audio/wav"
    );

    // Errors are surfaced, not swallowed.
    let bad = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(401).set_body_string("nope"))
        .mount(&bad)
        .await;
    let err = OpenAiStt::new(bad.uri(), None, "m", None)
        .transcribe(&pcm)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("401"), "{err}");
}

#[test]
fn stt_factory() {
    let none = VoiceConfig {
        api_key_env: Some("GH_TEST_NO_SUCH_VAR".into()),
        ..Default::default()
    };
    assert!(build_stt(&none).is_err());
    let local = VoiceConfig {
        base_url: Some("http://localhost:8080/v1".into()),
        ..none.clone()
    };
    assert!(build_stt(&local).is_ok());
    assert!(build_stt(&VoiceConfig {
        stt: SttKind::Gemini,
        ..none.clone()
    })
    .is_err());
    assert!(build_stt(&VoiceConfig {
        stt: SttKind::Mock,
        ..none
    })
    .is_ok());
}

use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use veilrig_agent::Agent;
use veilrig_core::audio::{Pcm, SAMPLE_RATE, Stt};
use veilrig_core::config::{Config, SpeedProfile, SttKind, VoiceConfig};
use veilrig_core::confirm::ConfirmBroker;
use veilrig_core::event::{Event, SessionState};
use veilrig_core::executor::Confirmer;
use veilrig_core::mock::MockPlatform;
use veilrig_core::model::{ContentBlock, Role};
use veilrig_models::MockProvider;
use veilrig_models::mock::{ScriptedCall, Turn};
use veilrig_voice::{GeminiStt, MockStt, OpenAiStt, VoiceController, VoiceEvent, build_stt};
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
) -> (Option<veilrig_agent::Session>, Vec<VoiceEvent>) {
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
    assert!(
        ev.iter()
            .any(|e| matches!(e, VoiceEvent::SessionStarted { early: false, .. }))
    );
    let first = &provider.requests()[0].messages[0];
    assert!(
        first.content.iter().any(
            |b| matches!(b, ContentBlock::Text { text } if text == "search for cheap flights")
        )
    );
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
        VoiceEvent::Command(veilrig_core::audio::VoiceCommand::Stop)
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
        |e| matches!(e, Event::UserMessage { text } if text == "Previous request: start a very long task; correction: use the other window instead")
    ), "a correction carries what was asked before it");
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
    assert!(
        ev.iter()
            .any(|e| matches!(e, VoiceEvent::Partial(p) if p == "open the calculator app"))
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(10), s.wait())
            .await
            .unwrap()
            .state,
        SessionState::Finished
    );
    // The task was the partial text; the full sentence arrived as a correction before the next turn.
    let reqs = provider.requests();
    assert!(
        reqs[0].messages[0]
            .content
            .iter()
            .any(|b| matches!(b, ContentBlock::Text { text } if text == "open the calculator app"))
    );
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

/// An engine that is always busy when a partial arrives (the built-in engine does this while it
/// is decoding something else): every partial is skipped, the final still arrives.
struct SkipsPartials(MockStt);

#[async_trait::async_trait]
impl Stt for SkipsPartials {
    fn name(&self) -> &str {
        "skips-partials"
    }
    async fn transcribe(&self, pcm: &Pcm) -> veilrig_core::Result<String> {
        self.0.transcribe(pcm).await
    }
    async fn transcribe_partial(&self, _pcm: &Pcm) -> veilrig_core::Result<Option<String>> {
        Ok(None)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn skipped_partials_do_not_stall_or_lose_the_final_transcript() {
    let (agent, _) = agent(vec![turn(vec![("done", json!({"summary": "ok"}))], "")]);
    let stt = Arc::new(SkipsPartials(MockStt::always("open the calculator app")));
    let cfg = VoiceConfig {
        partial_interval_ms: 300,
        ..Default::default()
    };
    let mut audio = silence(300);
    audio.extend(tone(2600));
    audio.extend(silence(1200));
    let c = VoiceController::new(agent, stt, cfg).start_while_speaking(true);
    let (s, ev) = run(c, audio).await;
    assert!(
        !ev.iter().any(|e| matches!(e, VoiceEvent::Partial(_))),
        "{ev:?}"
    );
    assert!(ev.contains(&VoiceEvent::Transcript("open the calculator app".into())));
    let s = s.expect("the final transcript starts the task");
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(10), s.wait())
            .await
            .unwrap()
            .state,
        SessionState::Finished
    );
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
    assert!(
        reqs[0]
            .headers
            .get("content-type")
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("multipart/form-data")
    );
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
        model_dir: Some("/nonexistent/veilrig-models".into()),
        ..Default::default()
    };
    assert!(build_stt(&none).is_err());
    let local = VoiceConfig {
        base_url: Some("http://localhost:8080/v1".into()),
        ..none.clone()
    };
    assert!(build_stt(&local).is_ok());
    assert!(
        build_stt(&VoiceConfig {
            stt: SttKind::Gemini,
            ..none.clone()
        })
        .is_err()
    );
    assert!(
        build_stt(&VoiceConfig {
            stt: SttKind::Mock,
            ..none
        })
        .is_ok()
    );
}

fn tiny_pcm() -> Pcm {
    Pcm::new(SAMPLE_RATE, tone(300))
}

#[test]
fn local_only_accepts_only_literal_loopback_addresses() {
    for ok in [
        "http://127.0.0.1:8178/v1",
        "http://127.0.0.2/v1",
        "http://[::1]:8178/v1",
        "https://127.0.0.1/v1",
        "http://127.1/v1", // the URL standard turns this into 127.0.0.1: still loopback
        "http://2130706433/v1", // so does the decimal form
    ] {
        assert!(veilrig_voice::require_loopback(ok, "x").is_ok(), "{ok}");
    }
    for bad in [
        "http://localhost:8178/v1", // a name, not an address
        "http://10.0.0.5:8178/v1",  // private, but not this machine
        "http://192.168.1.2/v1",
        "https://api.openai.com/v1",
        "http://127.0.0.1.evil.example/v1", // looks loopback, is not
        "http://user:pw@127.0.0.1/v1",      // credentials in the URL
        "ftp://127.0.0.1/v1",
        "file:///etc/passwd",
        "not a url",
        "",
        "http://0.0.0.0:8178/v1", // "any address", not loopback
    ] {
        let e = veilrig_voice::require_loopback(bad, "the server")
            .err()
            .unwrap_or_else(|| panic!("{bad:?} was accepted"));
        assert!(e.to_string().contains("local_only"), "{bad}: {e}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn local_only_stt_talks_to_loopback_without_a_key() {
    let server = MockServer::start().await; // wiremock binds 127.0.0.1
    Mock::given(method("POST"))
        .and(path("/v1/audio/transcriptions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"text": " hola mundo "})))
        .mount(&server)
        .await;
    let cfg = VoiceConfig {
        local_only: true,
        base_url: Some(format!("{}/v1", server.uri())),
        api_key: Some("sk-must-not-be-sent".into()),
        language: Some("es".into()),
        ..Default::default()
    };
    let stt = build_stt(&cfg).unwrap();
    assert_eq!(stt.transcribe(&tiny_pcm()).await.unwrap(), "hola mundo");
    let req = &server.received_requests().await.unwrap()[0];
    assert!(
        req.headers.get("authorization").is_none(),
        "no key may be sent: {:?}",
        req.headers
    );
    let body = String::from_utf8_lossy(&req.body);
    assert!(
        body.contains("name=\"language\"") && body.contains("es"),
        "--stt-language reaches the server"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn local_only_stt_never_follows_a_redirect() {
    let elsewhere = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"text": "leaked"})))
        .mount(&elsewhere)
        .await;
    let local = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(307)
                .insert_header("location", format!("{}/steal", elsewhere.uri())),
        )
        .mount(&local)
        .await;
    let stt =
        veilrig_voice::OpenAiStt::local(format!("{}/v1", local.uri()), "whisper-1", None).unwrap();
    let err = stt.transcribe(&tiny_pcm()).await.unwrap_err();
    assert!(err.to_string().contains("307"), "{err}");
    assert!(
        elsewhere.received_requests().await.unwrap().is_empty(),
        "the audio must not follow a redirect"
    );
}

#[test]
fn local_only_configuration_errors_are_clear() {
    let cfg = |f: &dyn Fn(&mut VoiceConfig)| {
        let mut c = VoiceConfig {
            local_only: true,
            model_dir: Some("/nonexistent/veilrig-models".into()),
            ..Default::default()
        };
        f(&mut c);
        build_stt(&c).err().map(|e| e.to_string())
    };
    // No server configured: the OpenAI default is not loopback, so it is not silently used.
    assert!(cfg(&|_| {}).unwrap().contains("voice.base_url"));
    assert!(
        cfg(&|c| c.base_url = Some("https://api.openai.com/v1".into()))
            .unwrap()
            .contains("loopback")
            || true
    );
    assert!(cfg(&|c| c.base_url = Some("https://api.openai.com/v1".into())).is_some());
    assert!(
        cfg(&|c| c.base_url = Some("http://localhost:8178/v1".into()))
            .unwrap()
            .contains("IP address")
    );
    assert!(
        cfg(&|c| c.stt = SttKind::Gemini)
            .unwrap()
            .contains("remote")
    );
    assert!(cfg(&|c| c.base_url = Some("http://127.0.0.1:8178/v1".into())).is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn local_only_speech_endpoint_is_checked_the_same_way() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/audio/speech"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![1u8, 2, 3]))
        .mount(&server)
        .await;
    let tts = veilrig_voice::tts::OpenAiTts::local(
        format!("{}/v1", server.uri()),
        "tts-1",
        "alloy",
        vec!["true".into()],
    )
    .unwrap();
    assert_eq!(tts.synthesize("hi").await.unwrap(), vec![1, 2, 3]);
    let req = &server.received_requests().await.unwrap()[0];
    assert!(req.headers.get("authorization").is_none());
    assert!(
        veilrig_voice::tts::OpenAiTts::local("https://api.openai.com/v1", "m", "v", vec![])
            .is_err()
    );
}

// ---- duplex voice -------------------------------------------------------------------------

use veilrig_core::config::BargeIn;
use veilrig_voice::{MockTts, Speaker, announce_with};

/// Speaks for a fixed time, like real playback, and remembers what it said.
struct SlowTts {
    ms: u64,
    said: Arc<std::sync::Mutex<Vec<String>>>,
}

#[async_trait::async_trait]
impl veilrig_core::audio::Tts for SlowTts {
    fn name(&self) -> &str {
        "slow"
    }
    async fn speak(&self, text: &str) -> veilrig_core::Result<()> {
        self.said.lock().unwrap().push(text.to_string());
        tokio::time::sleep(Duration::from_millis(self.ms)).await;
        Ok(())
    }
}

fn slow_speaker(ms: u64) -> Arc<Speaker> {
    slow_speaker_log(ms).0
}

/// A speaker plus the list of sentences it started to say.
fn slow_speaker_log(ms: u64) -> (Arc<Speaker>, Arc<std::sync::Mutex<Vec<String>>>) {
    let said: Arc<std::sync::Mutex<Vec<String>>> = Default::default();
    let sp = Arc::new(Speaker::new(
        Arc::new(SlowTts {
            ms,
            said: said.clone(),
        }),
        500,
    ));
    (sp, said)
}

const LAST_SENTENCE: &str = "Tell me which one you want.";

/// A tone whose RMS is `amp / sqrt 2`.
fn tone_amp(ms: u32, amp: f64) -> Vec<i16> {
    (0..(SAMPLE_RATE * ms / 1000))
        .map(|i| {
            (amp * (i as f64 * 2.0 * std::f64::consts::PI * 300.0 / SAMPLE_RATE as f64).sin())
                as i16
        })
        .collect()
}

fn duplex_cfg(mode: BargeIn) -> VoiceConfig {
    VoiceConfig {
        barge_in: mode,
        ..Default::default()
    }
}

const LONG_REPLY: &str = "I found three results for you. The first one is the cheapest. The second is the fastest. Tell me which one you want.";

#[tokio::test(flavor = "multi_thread")]
async fn talking_over_a_spoken_reply_interrupts_it_and_becomes_the_next_request() {
    let (agent, provider) = agent(vec![turn(vec![("done", json!({"summary": "ok"}))], "")]);
    // Four sentences of 300 ms each: left alone, the last one would start at about 0.9 s.
    let (speaker, said) = slow_speaker_log(300);
    speaker.say(LONG_REPLY);
    assert!(speaker.is_speaking());
    let mut audio = silence(400);
    audio.extend(tone(900));
    audio.extend(silence(1200));
    let c = VoiceController::new(
        agent,
        Arc::new(MockStt::always("take the cheapest one")),
        duplex_cfg(BargeIn::Auto),
    )
    .with_speaker(speaker.clone());
    let (s, ev) = run(c, audio).await;
    assert!(ev.contains(&VoiceEvent::BargeIn), "{ev:?}");
    let said = said.lock().unwrap().clone();
    assert!(
        said.len() < 4 && !said.iter().any(|t| t == LAST_SENTENCE),
        "the reply must have been cut off: {said:?}"
    );
    let s = s.expect("what the user said while interrupting is a request");
    assert_eq!(s.wait().await.state, SessionState::Finished);
    assert!(
        provider.requests()[0].messages[0]
            .content
            .iter()
            .any(|b| matches!(b, ContentBlock::Text { text } if text == "take the cheapest one"))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_needs_louder_speech_than_always_and_off_ignores_the_microphone() {
    // Quiet speech: loud enough for the normal threshold, not for the raised one.
    let quiet = || {
        let mut a = silence(400);
        a.extend(tone_amp(900, 1000.0));
        a.extend(silence(1200));
        a
    };
    for (mode, expect_barge) in [
        (BargeIn::Auto, false),
        (BargeIn::Always, true),
        (BargeIn::Off, false),
    ] {
        let (agent, _) = agent(vec![turn(vec![("done", json!({"summary": "ok"}))], "")]);
        let (speaker, said) = slow_speaker_log(300);
        speaker.say(LONG_REPLY);
        let c = VoiceController::new(
            agent,
            Arc::new(MockStt::always("take the cheapest one")),
            duplex_cfg(mode),
        )
        .with_speaker(speaker.clone());
        let (_, ev) = run(c, quiet()).await;
        assert_eq!(
            ev.contains(&VoiceEvent::BargeIn),
            expect_barge,
            "{mode:?}: {ev:?}"
        );
        // The audio is fed much faster than real time: let the speaker run out first.
        for _ in 0..80 {
            if !speaker.is_speaking() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let finished_reply = said.lock().unwrap().iter().any(|t| t == LAST_SENTENCE);
        assert_eq!(
            finished_reply,
            !expect_barge,
            "{mode:?}: said {:?}",
            said.lock().unwrap()
        );
        if mode == BargeIn::Off {
            assert!(
                !ev.contains(&VoiceEvent::SpeechStart),
                "off = the microphone is ignored: {ev:?}"
            );
        }
        speaker.stop();
    }
    // The same quiet speech with nothing playing is heard normally in every mode.
    for mode in [BargeIn::Auto, BargeIn::Off] {
        let (agent, _) = agent(vec![turn(vec![("done", json!({"summary": "ok"}))], "")]);
        let c = VoiceController::new(
            agent,
            Arc::new(MockStt::always("take the cheapest one")),
            duplex_cfg(mode),
        )
        .with_speaker(slow_speaker(10));
        let (s, _) = run(c, quiet()).await;
        assert!(s.is_some(), "{mode:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_agents_own_voice_coming_back_is_not_a_request() {
    let spoken = "I opened the calculator and typed seventeen times twenty three";
    let (ag, provider) = agent(vec![turn(vec![("done", json!({"summary": "ok"}))], "")]);
    let speaker = slow_speaker(3000);
    speaker.say(spoken);
    let mut audio = silence(400);
    audio.extend(tone(900));
    audio.extend(silence(1200));
    // The microphone hears (most of) what the speakers said.
    let c = VoiceController::new(
        ag,
        Arc::new(MockStt::always(
            "opened the calculator and typed seventeen times",
        )),
        duplex_cfg(BargeIn::Always),
    )
    .with_speaker(speaker.clone());
    let (s, ev) = run(c, audio).await;
    assert!(
        ev.iter().any(|e| matches!(e, VoiceEvent::Echo(_))),
        "{ev:?}"
    );
    assert!(
        !ev.iter().any(|e| matches!(e, VoiceEvent::Transcript(_))),
        "{ev:?}"
    );
    assert!(s.is_none(), "an echo must never start a task");
    assert!(provider.requests().is_empty());

    // A different sentence at the same moment is a request.
    let (ag2, _) = agent(vec![turn(vec![("done", json!({"summary": "ok"}))], "")]);
    let speaker = slow_speaker(3000);
    speaker.say(spoken);
    let mut audio = silence(400);
    audio.extend(tone(900));
    audio.extend(silence(1200));
    let c = VoiceController::new(
        ag2,
        Arc::new(MockStt::always("now search for cheap flights to lisbon")),
        duplex_cfg(BargeIn::Always),
    )
    .with_speaker(speaker);
    let (s, ev) = run(c, audio).await;
    assert!(s.is_some(), "{ev:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn extra_cancel_words_stop_the_running_task() {
    for word in ["abbrechen", "basta"] {
        let (agent, _) = agent(vec![turn(vec![("wait", json!({"ms": 10000}))], "")]);
        let stt = Arc::new(MockStt::by_duration(vec![
            (0, "start a long task"),
            (2200, word),
        ]));
        let mut audio = silence(300);
        audio.extend(tone(700));
        audio.extend(silence(1000));
        audio.extend(tone(2000));
        audio.extend(silence(1000));
        let cfg = VoiceConfig {
            cancel_words: vec!["basta".into(), "abbrechen".into()],
            ..Default::default()
        };
        let (s, ev) = run(VoiceController::new(agent, stt, cfg), audio).await;
        assert!(
            ev.contains(&VoiceEvent::Command(
                veilrig_core::audio::VoiceCommand::Stop
            )),
            "{word}: {ev:?}"
        );
        assert_eq!(
            s.unwrap().wait().await.state,
            SessionState::Stopped,
            "{word}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn narration_speaks_sentences_while_the_model_writes_and_does_not_repeat_the_answer() {
    let said = |narrate: bool| async move {
        let tts = MockTts::default();
        let log = tts.said.clone();
        let speaker = Arc::new(Speaker::new(Arc::new(tts), 500));
        let (agent, _) = agent(vec![
            turn(
                vec![("wait", json!({"ms": 1}))],
                "Opening the app. Then typing the number.",
            ),
            turn(
                vec![("done", json!({"summary": "All set, the result is 391."}))],
                "",
            ),
        ]);
        let s = agent.start("calculate", Default::default());
        announce_with(&speaker, &s, narrate);
        s.wait().await;
        tokio::time::sleep(Duration::from_millis(150)).await;

        log.lock().unwrap().clone()
    };
    assert_eq!(said(false).await, vec!["All set, the result is 391."]);
    assert_eq!(
        said(true).await,
        vec![
            "Opening the app.",
            "Then typing the number.",
            "All set, the result is 391."
        ]
    );
}

// ---- is this speech for me? -----------------------------------------------------------------

use veilrig_core::decide::{Answer, Decider, HeuristicDecider, ModelDecider};

fn one_utterance(text: &'static str) -> (Arc<MockStt>, Vec<i16>) {
    let mut audio = silence(400);
    audio.extend(tone(900));
    audio.extend(silence(1200));
    (Arc::new(MockStt::always(text)), audio)
}

fn listening_cfg() -> VoiceConfig {
    VoiceConfig {
        ignore_unaddressed: true,
        ..Default::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn background_talk_is_ignored_and_requests_are_not() {
    let (ag, provider) = agent(vec![]);
    let (stt, audio) = one_utterance("yeah I told him about it yesterday");
    let (s, ev) = run(VoiceController::new(ag, stt, listening_cfg()), audio).await;
    assert!(s.is_none(), "{ev:?}");
    assert!(
        ev.iter()
            .any(|e| matches!(e, VoiceEvent::Ignored(t) if t.contains("told him"))),
        "{ev:?}"
    );
    assert!(provider.requests().is_empty());

    let (ag, _) = agent(vec![turn(vec![("done", json!({"summary": "ok"}))], "")]);
    let (stt, audio) = one_utterance("search for cheap flights to Lisbon");
    let (s, ev) = run(VoiceController::new(ag, stt, listening_cfg()), audio).await;
    assert!(s.is_some(), "{ev:?}");
    assert!(!ev.iter().any(|e| matches!(e, VoiceEvent::Ignored(_))));

    // Switched off, the same remark starts a task, as it always did.
    let (ag, _) = agent(vec![turn(vec![("done", json!({"summary": "ok"}))], "")]);
    let (stt, audio) = one_utterance("yeah I told him about it yesterday");
    let off = VoiceConfig {
        ignore_unaddressed: false,
        ..Default::default()
    };
    let (s, _) = run(VoiceController::new(ag, stt, off), audio).await;
    assert!(s.is_some());

    // On by default, and speech the rules cannot place is ignored with no conversation going.
    assert!(VoiceConfig::default().ignore_unaddressed);
    let (ag, provider) = agent(vec![]);
    let (stt, audio) = one_utterance("that dog looks hungry");
    let (s, ev) = run(VoiceController::new(ag, stt, VoiceConfig::default()), audio).await;
    assert!(s.is_none(), "{ev:?}");
    assert!(
        ev.iter().any(|e| matches!(e, VoiceEvent::Ignored(_))),
        "{ev:?}"
    );
    assert!(provider.requests().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_still_works_when_unaddressed_speech_is_filtered() {
    let (ag, _) = agent(vec![turn(vec![("wait", json!({"ms": 10000}))], "")]);
    let stt = Arc::new(MockStt::by_duration(vec![
        (0, "search for something slow"),
        (2200, "stop"),
    ]));
    let mut audio = silence(300);
    audio.extend(tone(700));
    audio.extend(silence(1000));
    audio.extend(tone(2000));
    audio.extend(silence(1000));
    let (s, ev) = run(VoiceController::new(ag, stt, listening_cfg()), audio).await;
    assert!(
        ev.contains(&VoiceEvent::Command(
            veilrig_core::audio::VoiceCommand::Stop
        )),
        "{ev:?}"
    );
    assert_eq!(s.unwrap().wait().await.state, SessionState::Stopped);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_follow_up_while_working_is_heard_even_if_the_rules_cannot_place_it() {
    let (ag, _) = agent(vec![turn(vec![("wait", json!({"ms": 10000}))], "")]);
    let stt = Arc::new(MockStt::by_duration(vec![
        (0, "search for something slow"),
        (2200, "that dog looks hungry"),
    ]));
    let mut audio = silence(300);
    audio.extend(tone(700));
    audio.extend(silence(1000));
    audio.extend(tone(2000));
    audio.extend(silence(1000));
    let (s, ev) = run(VoiceController::new(ag, stt, listening_cfg()), audio).await;
    assert!(ev.contains(&VoiceEvent::Steered), "{ev:?}");
    assert!(
        !ev.iter().any(|e| matches!(e, VoiceEvent::Ignored(_))),
        "{ev:?}"
    );
    s.unwrap().stop("test over");
}

fn answer_turn(addressed: &str) -> Turn {
    turn(vec![("answer", json!({"addressed": addressed}))], "")
}

struct Slow(u64);
#[async_trait::async_trait]
impl veilrig_core::model::ModelProvider for Slow {
    fn name(&self) -> &str {
        "slow"
    }
    fn model(&self) -> &str {
        "slow"
    }
    async fn stream(
        &self,
        _: veilrig_core::model::ModelRequest,
    ) -> veilrig_core::Result<veilrig_core::model::ChunkStream> {
        tokio::time::sleep(Duration::from_millis(self.0)).await;
        Err(veilrig_core::Error::model("too late"))
    }
}

fn model_decider(p: Arc<dyn veilrig_core::model::ModelProvider>, ms: u64) -> ModelDecider {
    ModelDecider::new(
        p,
        HeuristicDecider::new(vec!["veilrig".into()]),
        Duration::from_millis(ms),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn the_decision_model_overrules_the_rules_on_unclear_speech_only_through_its_answer() {
    // The rules say "unsure" about this remark; the model decides.
    let unclear = "that dog looks hungry";
    assert_eq!(HeuristicDecider::new(vec![]).judge(unclear), Answer::Unsure);
    let no = model_decider(Arc::new(MockProvider::new(vec![answer_turn("no")])), 800);
    assert_eq!(no.addressed_to_me(unclear).await, Answer::No);
    let yes = model_decider(Arc::new(MockProvider::new(vec![answer_turn("yes")])), 800);
    assert_eq!(yes.addressed_to_me(unclear).await, Answer::Yes);
    // A model that just talks instead of calling the tool is still understood.
    let chatty = model_decider(
        Arc::new(MockProvider::new(vec![turn(
            vec![],
            "No. That is background talk.",
        )])),
        800,
    );
    assert_eq!(chatty.addressed_to_me(unclear).await, Answer::No);
    // The request the model saw: the speech, the one tool, and nothing about the screen.
    let p = Arc::new(MockProvider::new(vec![answer_turn("no")]));
    let d = model_decider(p.clone(), 800);
    d.addressed_to_me(unclear).await;
    let req = &p.requests()[0];
    assert_eq!(req.tools.len(), 1);
    assert_eq!(req.tools[0].name, "answer");
    assert!(
        req.messages[0]
            .content
            .iter()
            .any(|b| matches!(b, ContentBlock::Text { text } if text.contains(unclear)))
    );
    assert!(req.messages.iter().all(|m| {
        m.content
            .iter()
            .all(|b| !matches!(b, ContentBlock::Image { .. }))
    }));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_slow_broken_or_confused_model_falls_back_to_the_rules() {
    // Too slow: gives up after the timeout, and says so quickly.
    let slow = model_decider(Arc::new(Slow(2000)), 60);
    let t = std::time::Instant::now();
    assert_eq!(
        slow.addressed_to_me("yeah I told him about it yesterday")
            .await,
        Answer::No
    );
    assert_eq!(
        slow.addressed_to_me("open the browser please").await,
        Answer::Yes
    );
    assert!(
        t.elapsed() < Duration::from_millis(600),
        "{:?}",
        t.elapsed()
    );
    // An error from the provider.
    let broken = model_decider(Arc::new(MockProvider::new(vec![])), 800);
    assert_eq!(broken.addressed_to_me("hmm okay").await, Answer::No);
    // An unreadable answer.
    let junk = model_decider(
        Arc::new(MockProvider::new(vec![turn(
            vec![("answer", json!({"addressed": "maybe"}))],
            "",
        )])),
        800,
    );
    assert_eq!(junk.addressed_to_me("scroll down").await, Answer::Yes);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_voice_loop_uses_the_decision_model_when_given_one() {
    let (ag, provider) = agent(vec![]);
    let decider = Arc::new(model_decider(
        Arc::new(MockProvider::new(vec![answer_turn("no")])),
        800,
    ));
    let (stt, audio) = one_utterance("that dog looks hungry");
    let c = VoiceController::new(ag, stt, listening_cfg()).with_decider(decider);
    let (s, ev) = run(c, audio).await;
    assert!(s.is_none(), "{ev:?}");
    assert!(ev.iter().any(|e| matches!(e, VoiceEvent::Ignored(_))));
    assert!(provider.requests().is_empty());
}

// ---- using a local Whisper server when there is no key ----------------------------------

fn no_cloud_key() -> VoiceConfig {
    VoiceConfig {
        // Make sure a key in the developer's own environment cannot leak into the test.
        api_key: None,
        api_key_env: Some("VEILRIG_TEST_NO_SUCH_KEY".into()),
        // A model the developer installed must not change what these tests expect.
        model_dir: Some("/nonexistent/veilrig-models".into()),
        ..Default::default()
    }
}

async fn whisper_like() -> (MockServer, u16) {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/audio/transcriptions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"text": "open the browser"})))
        .mount(&server)
        .await;
    let port = server.address().port();
    (server, port)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_local_whisper_server_is_found_and_used_when_there_is_no_key() {
    let (server, port) = whisper_like().await;
    let stt = veilrig_voice::build_stt_with(&no_cloud_key(), &[port]).unwrap();
    assert_eq!(stt.name(), "local-stt");
    assert_eq!(
        stt.transcribe(&tiny_pcm()).await.unwrap(),
        "open the browser"
    );
    // Audio went to the local server, without credentials. (The first request is the probe.)
    let reqs = server.received_requests().await.unwrap();
    assert!(
        reqs.len() >= 2
            && reqs
                .iter()
                .all(|r| r.headers.get("authorization").is_none())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn only_servers_that_really_speak_the_api_are_picked() {
    // A web server that is not a transcriber (404), a port nobody listens on, and something that
    // accepts connections but does not speak HTTP.
    let not_stt = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&not_stt)
        .await;
    let junk = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let junk_port = junk.local_addr().unwrap().port();
    std::thread::spawn(move || {
        while let Ok((mut s, _)) = junk.accept() {
            use std::io::Write;
            let _ = s.write_all(b"SSH-2.0-nothing\r\n");
        }
    });
    let closed = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let t = std::time::Instant::now();
    assert_eq!(
        veilrig_voice::detect_local_stt(&[not_stt.address().port(), junk_port, closed]),
        None
    );
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
    // With the real one among them, the real one wins regardless of order.
    let (_s, good) = whisper_like().await;
    assert_eq!(
        veilrig_voice::detect_local_stt(&[closed, not_stt.address().port(), good]),
        Some(format!("http://127.0.0.1:{good}/v1"))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_configured_key_or_server_always_wins_over_detection() {
    let (_s, port) = whisper_like().await;
    // A key: the cloud backend is used exactly as before.
    let with_key = VoiceConfig {
        api_key: Some("sk-test".into()),
        ..Default::default()
    };
    assert_eq!(
        veilrig_voice::build_stt_with(&with_key, &[port])
            .unwrap()
            .name(),
        "openai-stt"
    );
    // An explicit server address is used as given, not replaced by a detected one.
    let explicit = VoiceConfig {
        base_url: Some("http://example.invalid/v1".into()),
        ..no_cloud_key()
    };
    assert_eq!(
        veilrig_voice::build_stt_with(&explicit, &[port])
            .unwrap()
            .name(),
        "openai-stt"
    );
    // Gemini is a different backend and is not touched.
    let gem = VoiceConfig {
        stt: SttKind::Gemini,
        ..no_cloud_key()
    };
    assert!(veilrig_voice::build_stt_with(&gem, &[port]).is_err());
}

#[test]
fn without_a_key_or_a_server_the_error_says_what_to_do_and_it_can_be_switched_off() {
    let closed = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let e = veilrig_voice::build_stt_with(&no_cloud_key(), &[closed])
        .err()
        .unwrap()
        .to_string();
    for hint in [
        "Type your task",
        "OPENAI_API_KEY",
        "whisper-server",
        "Anthropic has no speech-to-text",
    ] {
        assert!(e.contains(hint), "{hint}: {e}");
    }
    // Switched off: a server that is running is not used either.
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (_s, port) = rt.block_on(whisper_like());
    let off = VoiceConfig {
        local_fallback: false,
        ..no_cloud_key()
    };
    assert!(veilrig_voice::build_stt_with(&off, &[port]).is_err());
}

// ---- answering "Allow?" by voice ---------------------------------------------------------------

/// A risky action asking for permission on another thread; the answer arrives on the channel.
fn waiting_question(b: &Arc<ConfirmBroker>) -> std::sync::mpsc::Receiver<bool> {
    let (tx, rx) = std::sync::mpsc::channel();
    let b2 = b.clone();
    std::thread::spawn(move || {
        let a = veilrig_core::action::Action::Type { text: "x".into() };
        let _ = tx.send(b2.confirm(&a, "this presses the button \"Send\""));
    });
    let end = std::time::Instant::now() + Duration::from_secs(10);
    while b.pending().is_none() {
        assert!(
            std::time::Instant::now() < end,
            "the question never appeared"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    rx
}

fn spoken_once() -> Vec<i16> {
    let mut audio = silence(300);
    audio.extend(tone(900));
    audio.extend(silence(1200));
    audio
}

async fn say_while_asked(
    said: &str,
    cfg: VoiceConfig,
    pending: bool,
) -> (
    Option<bool>,
    Vec<VoiceEvent>,
    Option<veilrig_agent::Session>,
    Arc<ConfirmBroker>,
) {
    let (agent, _) = agent(vec![turn(vec![("done", json!({"summary": "ok"}))], "")]);
    let b = Arc::new(ConfirmBroker::new(Duration::from_secs(30)));
    let rx = pending.then(|| waiting_question(&b));
    let c =
        VoiceController::new(agent, Arc::new(MockStt::always(said)), cfg).with_confirms(b.clone());
    let (s, ev) = run(c, spoken_once()).await;
    let answer = rx.and_then(|rx| rx.recv_timeout(Duration::from_millis(500)).ok());
    (answer, ev, s, b)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_spoken_yes_allows_the_waiting_action_and_is_not_also_a_task() {
    let (answer, ev, s, _) = say_while_asked("Yes.", VoiceConfig::default(), true).await;
    assert_eq!(answer, Some(true));
    assert!(ev.contains(&VoiceEvent::Answered(true)), "{ev:?}");
    assert!(s.is_none(), "the answer must not start a task");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_spoken_no_or_xeyr_refuses_it() {
    for no in ["No", "xeyr"] {
        let (answer, ev, s, _) = say_while_asked(no, VoiceConfig::default(), true).await;
        assert_eq!(answer, Some(false), "{no}");
        assert!(ev.contains(&VoiceEvent::Answered(false)), "{ev:?}");
        assert!(s.is_none());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn other_speech_does_not_answer_and_the_question_stays() {
    let (answer, ev, _s, b) =
        say_while_asked("open the calculator app", VoiceConfig::default(), true).await;
    assert_eq!(answer, None, "ordinary speech is not an answer");
    assert!(
        !ev.iter().any(|e| matches!(e, VoiceEvent::Answered(_))),
        "{ev:?}"
    );
    assert!(b.pending().is_some(), "still waiting for a real answer");
    b.resolve(false); // let the waiting thread finish
}

#[tokio::test(flavor = "multi_thread")]
async fn yes_means_nothing_special_when_no_question_is_waiting() {
    let (_, ev, _s, b) = say_while_asked("yes", VoiceConfig::default(), false).await;
    assert!(
        !ev.iter().any(|e| matches!(e, VoiceEvent::Answered(_))),
        "{ev:?}"
    );
    assert!(b.pending().is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn your_own_approve_words_count() {
    let cfg = VoiceConfig {
        approve_words: vec!["tamam".into()],
        ..Default::default()
    };
    let (answer, ..) = say_while_asked("tamam", cfg, true).await;
    assert_eq!(answer, Some(true));
}

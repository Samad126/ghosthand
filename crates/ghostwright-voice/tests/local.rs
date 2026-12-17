//! The built-in engine and how it is selected: everything here runs against a fake recogniser, so
//! it needs no model and no native engine. (The test at the end uses a real model if you have
//! installed one, and skips itself otherwise.)

use ghostwright_core::audio::{Pcm, Stt};
use ghostwright_core::config::{SttKind, VoiceConfig};
use ghostwright_core::{Error, Result};
use ghostwright_voice::local::{Loader, MAX_SECONDS};
use ghostwright_voice::models::{builtin, ModelSpec};
use ghostwright_voice::{build_stt_using, LocalStt, Recognizer};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn spec(id: &str) -> ModelSpec {
    builtin().into_iter().find(|m| m.id == id).unwrap()
}

#[derive(Default)]
struct Probe {
    loads: AtomicUsize,
    last_len: AtomicUsize,
    last_lang: Mutex<Option<Option<String>>>,
}

struct Echo {
    probe: Arc<Probe>,
}

impl Recognizer for Echo {
    fn recognize(&mut self, samples: &[i16]) -> Result<String> {
        self.probe.last_len.store(samples.len(), Ordering::SeqCst);
        Ok(format!("  heard {} samples \n", samples.len()))
    }
}

fn echo_loader(probe: Arc<Probe>) -> Loader {
    Arc::new(move |_s: &ModelSpec, _d: &Path, lang: Option<&str>| {
        probe.loads.fetch_add(1, Ordering::SeqCst);
        *probe.last_lang.lock().unwrap() = Some(lang.map(String::from));
        Ok(Box::new(Echo {
            probe: probe.clone(),
        }) as Box<dyn Recognizer>)
    })
}

fn pcm(samples: usize) -> Pcm {
    Pcm::new(16_000, vec![100; samples])
}

fn local(loader: Loader, language: Option<&str>) -> LocalStt {
    LocalStt::new(
        spec("moonshine-tiny-en"),
        PathBuf::from("/model"),
        language.map(String::from),
        loader,
    )
}

async fn wait_until(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !f() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn it_loads_lazily_once_and_trims_the_text() {
    let probe = Arc::new(Probe::default());
    let stt = local(echo_loader(probe.clone()), Some("en"));
    assert_eq!(stt.name(), "local-engine");
    assert_eq!(
        probe.loads.load(Ordering::SeqCst),
        0,
        "building one must not load a model"
    );
    assert_eq!(
        stt.transcribe(&pcm(1600)).await.unwrap(),
        "heard 1600 samples"
    );
    assert_eq!(
        stt.transcribe(&pcm(800)).await.unwrap(),
        "heard 800 samples"
    );
    assert_eq!(
        stt.transcribe_partial(&pcm(400)).await.unwrap().as_deref(),
        Some("heard 400 samples")
    );
    assert_eq!(probe.loads.load(Ordering::SeqCst), 1);
    assert_eq!(
        *probe.last_lang.lock().unwrap(),
        Some(Some("en".to_string()))
    );
}

#[tokio::test]
async fn a_load_failure_is_an_error_and_is_retried() {
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let loader: Loader = Arc::new(move |_s: &ModelSpec, _d: &Path, _l: Option<&str>| {
        if c.fetch_add(1, Ordering::SeqCst) == 0 {
            Err(Error::Config("model files are missing".into()))
        } else {
            Ok(Box::new(Echo {
                probe: Arc::new(Probe::default()),
            }) as Box<dyn Recognizer>)
        }
    });
    let stt = local(loader, None);
    let e = stt.transcribe(&pcm(160)).await.unwrap_err().to_string();
    assert!(e.contains("missing"), "{e}");
    assert!(
        stt.transcribe(&pcm(160)).await.is_ok(),
        "the next utterance tries again"
    );
}

#[tokio::test]
async fn long_audio_is_cut_at_the_limit_and_other_rates_are_resampled() {
    let probe = Arc::new(Probe::default());
    let stt = local(echo_loader(probe.clone()), None);
    stt.transcribe(&pcm(16_000 * (MAX_SECONDS + 10)))
        .await
        .unwrap();
    assert_eq!(probe.last_len.load(Ordering::SeqCst), 16_000 * MAX_SECONDS);
    stt.transcribe(&Pcm::new(8_000, vec![50; 8_000]))
        .await
        .unwrap();
    assert_eq!(
        probe.last_len.load(Ordering::SeqCst),
        16_000,
        "1 s at 8 kHz is 1 s at 16 kHz"
    );
}

/// A recogniser that stops inside `recognize` until told to go on.
struct Gate {
    entered: Arc<AtomicBool>,
    go: Arc<Mutex<mpsc::Receiver<()>>>,
}

impl Recognizer for Gate {
    fn recognize(&mut self, samples: &[i16]) -> Result<String> {
        self.entered.store(true, Ordering::SeqCst);
        if samples.len() > 1 {
            self.go.lock().unwrap().recv().unwrap();
        }
        Ok("done".into())
    }
}

#[tokio::test]
async fn a_partial_is_skipped_while_the_engine_is_busy_and_the_final_is_not() {
    let entered = Arc::new(AtomicBool::new(false));
    let (release, go) = mpsc::channel::<()>();
    let (e2, go2) = (entered.clone(), Arc::new(Mutex::new(go)));
    let loader: Loader = Arc::new(move |_s: &ModelSpec, _d: &Path, _l: Option<&str>| {
        Ok(Box::new(Gate {
            entered: e2.clone(),
            go: go2.clone(),
        }) as Box<dyn Recognizer>)
    });
    let stt = Arc::new(local(loader, None));

    // The final transcription starts and is stuck inside the engine.
    let busy = {
        let stt = stt.clone();
        tokio::spawn(async move { stt.transcribe(&pcm(1600)).await })
    };
    wait_until("the engine to be busy", || entered.load(Ordering::SeqCst)).await;

    // A partial that arrives now does not queue behind it: it is skipped.
    assert_eq!(stt.transcribe_partial(&pcm(1600)).await.unwrap(), None);

    // A second *final* does wait its turn rather than being dropped.
    let second = {
        let stt = stt.clone();
        tokio::spawn(async move { stt.transcribe(&pcm(1600)).await })
    };
    release.send(()).unwrap();
    release.send(()).unwrap();
    assert_eq!(busy.await.unwrap().unwrap(), "done");
    assert_eq!(second.await.unwrap().unwrap(), "done");
    // Idle again: partials run.
    assert_eq!(
        stt.transcribe_partial(&pcm(1)).await.unwrap().as_deref(),
        Some("done")
    );
}

#[tokio::test]
async fn a_panicking_engine_is_reloaded_not_stuck() {
    struct Boom;
    impl Recognizer for Boom {
        fn recognize(&mut self, _s: &[i16]) -> Result<String> {
            panic!("engine crashed");
        }
    }
    let loads = Arc::new(AtomicUsize::new(0));
    let l = loads.clone();
    let loader: Loader = Arc::new(move |_s: &ModelSpec, _d: &Path, _l: Option<&str>| {
        Ok(if l.fetch_add(1, Ordering::SeqCst) == 0 {
            Box::new(Boom) as Box<dyn Recognizer>
        } else {
            Box::new(Echo {
                probe: Arc::new(Probe::default()),
            })
        })
    });
    let stt = local(loader, None);
    assert!(stt.transcribe(&pcm(160)).await.is_err());
    assert!(
        stt.transcribe(&pcm(160)).await.is_ok(),
        "a fresh engine is loaded after a crash"
    );
    assert_eq!(loads.load(Ordering::SeqCst), 2);
}

// ---- choosing the engine in build_stt --------------------------------------------------------

/// A models directory in which the given built-in models count as installed (sparse files of the
/// right size and the install marker: no real model data).
fn models_dir(ids: &[&str]) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    for id in ids {
        let s = spec(id);
        let dir = root.path().join(id);
        std::fs::create_dir_all(&dir).unwrap();
        for f in &s.files {
            std::fs::File::create(dir.join(&f.name))
                .unwrap()
                .set_len(f.size)
                .unwrap();
        }
        let marker = serde_json::json!({"id": s.id, "revision": s.revision, "files": s.files});
        std::fs::write(dir.join("installed.json"), marker.to_string()).unwrap();
    }
    root
}

fn cfg(root: &Path) -> VoiceConfig {
    VoiceConfig {
        api_key: None,
        api_key_env: Some("GHOSTWRIGHT_TEST_NO_SUCH_KEY".into()),
        model_dir: Some(root.to_path_buf()),
        ..Default::default()
    }
}

fn loader() -> Option<Loader> {
    Some(echo_loader(Arc::new(Probe::default())))
}

fn name(r: Result<Arc<dyn Stt>>) -> String {
    r.map(|s| s.name().to_string())
        .unwrap_or_else(|e| format!("ERR {e}"))
}

/// A port nobody listens on.
fn closed_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

async fn whisper_like() -> (MockServer, u16) {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/audio/transcriptions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"text": ""})))
        .mount(&server)
        .await;
    let port = server.address().port();
    (server, port)
}

#[tokio::test]
async fn explicit_local_uses_the_installed_model() {
    let root = models_dir(&["moonshine-tiny-en"]);
    let c = VoiceConfig {
        stt: SttKind::Local,
        ..cfg(root.path())
    };
    assert_eq!(name(build_stt_using(&c, &[], loader())), "local-engine");
    // It also satisfies local_only.
    let c = VoiceConfig {
        local_only: true,
        ..c
    };
    assert_eq!(name(build_stt_using(&c, &[], loader())), "local-engine");
}

#[tokio::test]
async fn explicit_local_errors_say_how_to_fix_it() {
    let empty = models_dir(&[]);
    let c = VoiceConfig {
        stt: SttKind::Local,
        ..cfg(empty.path())
    };
    let e = name(build_stt_using(&c, &[], loader()));
    assert!(e.contains("speech-model install"), "{e}");

    // No engine compiled in, with and without a model installed.
    let e = name(build_stt_using(&c, &[], None));
    assert!(
        e.contains("--features local-stt") && e.contains("speech-model install"),
        "{e}"
    );
    let have = models_dir(&["moonshine-tiny-en"]);
    let c = VoiceConfig {
        stt: SttKind::Local,
        ..cfg(have.path())
    };
    let e = name(build_stt_using(&c, &[], None));
    assert!(
        e.contains("--features local-stt") && e.contains("not used"),
        "{e}"
    );

    // English-only model installed, Azerbaijani requested.
    let c = VoiceConfig {
        stt: SttKind::Local,
        language: Some("az".into()),
        ..cfg(have.path())
    };
    let e = name(build_stt_using(&c, &[], loader()));
    assert!(e.contains("\"az\"") && e.contains("whisper-small"), "{e}");
    // ...and with a multilingual one it works, and the language reaches the engine.
    let both = models_dir(&["moonshine-tiny-en", "whisper-small"]);
    let probe = Arc::new(Probe::default());
    let c = VoiceConfig {
        stt: SttKind::Local,
        language: Some("az-AZ".into()),
        ..cfg(both.path())
    };
    let stt = build_stt_using(&c, &[], Some(echo_loader(probe.clone()))).unwrap();
    stt.transcribe(&pcm(1600)).await.unwrap();
    assert_eq!(
        *probe.last_lang.lock().unwrap(),
        Some(Some("az".to_string()))
    );
}

#[tokio::test]
async fn nothing_configured_prefers_an_installed_model_then_a_server() {
    let have = models_dir(&["moonshine-tiny-en"]);
    let none = models_dir(&[]);
    let (_server, port) = whisper_like().await;
    let dead = closed_port();

    // Model installed: used, even though a server is also running.
    assert_eq!(
        name(build_stt_using(&cfg(have.path()), &[port], loader())),
        "local-engine"
    );
    // No model: the server found on the machine (the behaviour from before).
    assert_eq!(
        name(build_stt_using(&cfg(none.path()), &[port], loader())),
        "local-stt"
    );
    // Model installed but this build has no engine: the server again.
    assert_eq!(
        name(build_stt_using(&cfg(have.path()), &[port], None)),
        "local-stt"
    );
    // Neither: the error now mentions the built-in models as well.
    let e = name(build_stt_using(&cfg(none.path()), &[dead], loader()));
    assert!(
        e.starts_with("ERR") && e.contains("speech-model install") && e.contains("whisper-server"),
        "{e}"
    );
    // A model that cannot do the language is not used; the server still is.
    let c = VoiceConfig {
        language: Some("az".into()),
        ..cfg(have.path())
    };
    assert_eq!(name(build_stt_using(&c, &[port], loader())), "local-stt");
}

#[tokio::test]
async fn anything_configured_beats_the_installed_model() {
    let have = models_dir(&["moonshine-tiny-en"]);
    let dead = closed_port();
    let keyed = VoiceConfig {
        api_key: Some("sk-test".into()),
        ..cfg(have.path())
    };
    assert_eq!(
        name(build_stt_using(&keyed, &[dead], loader())),
        "openai-stt"
    );
    let url = VoiceConfig {
        base_url: Some("http://example.invalid/v1".into()),
        ..cfg(have.path())
    };
    assert_eq!(name(build_stt_using(&url, &[dead], loader())), "openai-stt");
    let gemini = VoiceConfig {
        stt: SttKind::Gemini,
        api_key: Some("k".into()),
        ..cfg(have.path())
    };
    assert_eq!(
        name(build_stt_using(&gemini, &[dead], loader())),
        "gemini-stt"
    );
    let mock = VoiceConfig {
        stt: SttKind::Mock,
        ..cfg(have.path())
    };
    assert_eq!(name(build_stt_using(&mock, &[dead], loader())), "mock-stt");
}

#[tokio::test]
async fn local_fallback_off_turns_the_implicit_engine_off_too() {
    let have = models_dir(&["moonshine-tiny-en"]);
    let c = VoiceConfig {
        local_fallback: false,
        ..cfg(have.path())
    };
    let e = name(build_stt_using(&c, &[closed_port()], loader()));
    assert!(e.starts_with("ERR"), "{e}");
    // An explicit choice is still honoured.
    let c = VoiceConfig {
        stt: SttKind::Local,
        local_fallback: false,
        ..cfg(have.path())
    };
    assert_eq!(name(build_stt_using(&c, &[], loader())), "local-engine");
}

#[tokio::test]
async fn local_only_accepts_the_engine_but_never_a_remote_one() {
    let have = models_dir(&["moonshine-tiny-en"]);
    let none = models_dir(&[]);
    let c = VoiceConfig {
        local_only: true,
        ..cfg(have.path())
    };
    assert_eq!(name(build_stt_using(&c, &[], loader())), "local-engine");
    // A server URL that is not loopback is still refused.
    let c = VoiceConfig {
        local_only: true,
        base_url: Some("https://api.openai.com/v1".into()),
        ..cfg(have.path())
    };
    assert!(name(build_stt_using(&c, &[], loader())).contains("127.0.0.1"));
    // No server and no model: one error naming both ways out.
    let c = VoiceConfig {
        local_only: true,
        ..cfg(none.path())
    };
    let e = name(build_stt_using(&c, &[], loader()));
    assert!(
        e.contains("voice.base_url") && e.contains("speech-model install"),
        "{e}"
    );
    // Gemini is still remote.
    let c = VoiceConfig {
        local_only: true,
        stt: SttKind::Gemini,
        ..cfg(have.path())
    };
    assert!(name(build_stt_using(&c, &[], loader())).contains("remote"));
}

#[cfg(not(feature = "local-stt"))]
#[test]
fn without_the_feature_this_build_says_so() {
    assert!(!ghostwright_voice::engine_compiled());
    let have = models_dir(&["moonshine-tiny-en"]);
    let c = VoiceConfig {
        stt: SttKind::Local,
        ..cfg(have.path())
    };
    let e = name(ghostwright_voice::build_stt_with(&c, &[]));
    assert!(e.contains("--features local-stt"), "{e}");
}

#[cfg(feature = "local-stt")]
#[test]
fn with_the_feature_the_real_engine_is_available() {
    assert!(ghostwright_voice::engine_compiled());
    assert!(ghostwright_voice::local::default_loader().is_some());
}

/// Needs a real model: set GHOSTWRIGHT_TEST_MODEL_DIR (or have one installed under the default
/// models directory) and build with `--features local-stt`. Skips itself otherwise.
#[cfg(feature = "local-stt")]
#[tokio::test]
async fn a_real_model_loads_and_decodes() {
    use ghostwright_voice::models;
    let root = models::model_root(
        std::env::var_os("GHOSTWRIGHT_TEST_MODEL_DIR")
            .map(PathBuf::from)
            .as_deref(),
    );
    let have = models::installed(&builtin(), &root);
    let Some(spec) = have.first().cloned() else {
        eprintln!(
            "skipped: no speech model installed under {}",
            root.display()
        );
        return;
    };
    let dir = spec.dir(&root);
    let stt = LocalStt::new(
        spec.clone(),
        dir,
        None,
        ghostwright_voice::local::default_loader().unwrap(),
    );
    // Silence decodes to (almost) nothing and must not fail.
    let t = stt
        .transcribe(&Pcm::new(16_000, vec![0; 16_000]))
        .await
        .unwrap();
    assert!(
        t.split_whitespace().count() <= 3,
        "{} heard {t:?} in silence",
        spec.id
    );
    // Optionally check a real recording: GHOSTWRIGHT_TEST_WAV=/path/clip.wav GHOSTWRIGHT_TEST_EXPECT="words".
    if let (Some(wav), Ok(expect)) = (
        std::env::var_os("GHOSTWRIGHT_TEST_WAV"),
        std::env::var("GHOSTWRIGHT_TEST_EXPECT"),
    ) {
        let p = Pcm::from_wav(&std::fs::read(wav).unwrap())
            .unwrap()
            .resample(16_000);
        let got = stt.transcribe(&p).await.unwrap().to_lowercase();
        assert!(
            got.contains(&expect.to_lowercase()),
            "heard {got:?}, expected {expect:?}"
        );
    }
}

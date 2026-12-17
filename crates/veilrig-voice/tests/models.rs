//! The model manager: manifest, routing, the picker, and the installer against a mocked server
//! (hash verification, resume, atomic rename, offline use afterwards).

use sha2::{Digest, Sha256};
use std::path::Path;
use std::sync::{Arc, Mutex};
use veilrig_voice::models::{
    self, Family, ModelFile, ModelSpec, Progress, Status, builtin, choose, consent_text, installed,
    normalize_language, parse_picker, select, status,
};
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn sha(b: &[u8]) -> String {
    Sha256::digest(b)
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}

fn file(name: &str, role: &str, bytes: &[u8]) -> ModelFile {
    ModelFile {
        name: name.into(),
        role: role.into(),
        size: bytes.len() as u64,
        sha256: sha(bytes),
    }
}

const TOKENS: &[u8] = b"a b c\nd e f\n";
const WEIGHTS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";

fn spec(id: &str, base: &str) -> ModelSpec {
    ModelSpec {
        id: id.into(),
        title: id.into(),
        family: Family::Moonshine,
        languages: vec!["en".into()],
        repo: "org/repo".into(),
        revision: "abc123".into(),
        licence: "MIT".into(),
        licence_url: "https://example.com/licence".into(),
        note: "test".into(),
        files: vec![
            file("tokens.txt", "tokens", TOKENS),
            file("w.onnx", "encoder", WEIGHTS),
        ],
        base_url: base.into(),
    }
}

fn nop(_: Progress) {}

async fn serve(server: &MockServer, p: &str, body: &[u8]) {
    Mock::given(method("GET"))
        .and(path(format!("/org/repo/resolve/abc123/{p}")))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(body.to_vec()))
        .mount(server)
        .await;
}

#[test]
fn the_builtin_manifest_is_well_formed() {
    let m = builtin();
    let ids: Vec<_> = m.iter().map(|x| x.id.as_str()).collect();
    for want in [
        "moonshine-tiny-en",
        "moonshine-base-en",
        "whisper-small",
        "whisper-turbo",
    ] {
        assert!(ids.contains(&want), "{want} missing from {ids:?}");
    }
    let mut dedup = ids.clone();
    dedup.sort();
    dedup.dedup();
    assert_eq!(dedup.len(), ids.len(), "duplicate ids");
    for s in &m {
        assert_eq!(s.revision.len(), 40, "{}: pin a full commit", s.id);
        assert!(s.revision.chars().all(|c| c.is_ascii_hexdigit()));
        assert!(!s.licence.is_empty() && s.licence_url.starts_with("https://"));
        assert!(s.total_bytes() > 1_000_000, "{}", s.id);
        assert!(s.file_path(Path::new("/x"), "tokens").is_some(), "{}", s.id);
        for f in &s.files {
            assert_eq!(f.sha256.len(), 64, "{}/{}", s.id, f.name);
            assert!(f.sha256.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')));
            assert!(f.size > 0 && !f.name.contains('/'));
            assert!(s.url(f).starts_with("https://huggingface.co/"));
            assert!(
                s.url(f).contains(&s.revision),
                "URLs must use the pinned commit"
            );
        }
        match s.family {
            Family::Moonshine => {
                for r in [
                    "preprocessor",
                    "encoder",
                    "uncached_decoder",
                    "cached_decoder",
                ] {
                    assert!(s.file_path(Path::new("/x"), r).is_some(), "{} {r}", s.id);
                }
                assert_eq!(s.languages, ["en"]);
            }
            Family::Whisper => {
                for r in ["encoder", "decoder"] {
                    assert!(s.file_path(Path::new("/x"), r).is_some(), "{} {r}", s.id);
                }
                assert!(s.is_multilingual());
            }
        }
    }
}

#[test]
fn language_names_are_normalised() {
    assert_eq!(normalize_language(Some("az")).as_deref(), Some("az"));
    assert_eq!(normalize_language(Some(" AZ-az ")).as_deref(), Some("az"));
    assert_eq!(normalize_language(Some("en_US")).as_deref(), Some("en"));
    assert_eq!(normalize_language(Some("auto")), None);
    assert_eq!(normalize_language(Some("")), None);
    assert_eq!(normalize_language(None), None);
}

#[test]
fn the_model_is_chosen_from_the_language() {
    let all = builtin();
    let pick = |ids: &[&str]| -> Vec<ModelSpec> {
        all.iter()
            .filter(|m| ids.contains(&m.id.as_str()))
            .cloned()
            .collect()
    };
    let both = pick(&["moonshine-tiny-en", "whisper-small"]);
    let id = |r: veilrig_core::Result<ModelSpec>| r.map(|m| m.id).map_err(|e| e.to_string());

    // English (or nothing said) prefers the small English model; Azerbaijani needs Whisper.
    assert_eq!(
        id(choose(&both, None, Some("en"))).unwrap(),
        "moonshine-tiny-en"
    );
    assert_eq!(id(choose(&both, None, None)).unwrap(), "moonshine-tiny-en");
    assert_eq!(
        id(choose(&both, None, Some("az-AZ"))).unwrap(),
        "whisper-small"
    );
    // The larger multilingual model is preferred when both are installed.
    let multi = pick(&["whisper-small", "whisper-turbo"]);
    assert_eq!(
        id(choose(&multi, None, Some("az"))).unwrap(),
        "whisper-turbo"
    );

    // Only English installed, Azerbaijani asked for: say what to install.
    let en = pick(&["moonshine-tiny-en"]);
    let e = id(choose(&en, None, Some("az"))).unwrap_err();
    assert!(e.contains("\"az\"") && e.contains("whisper-small"), "{e}");
    // Nothing installed.
    assert!(
        id(choose(&[], None, None))
            .unwrap_err()
            .contains("speech-model install")
    );

    // Pinned: must be installed and must fit the language.
    assert_eq!(
        id(choose(&both, Some("whisper-small"), Some("en"))).unwrap(),
        "whisper-small"
    );
    let e = id(choose(&both, Some("moonshine-tiny-en"), Some("az"))).unwrap_err();
    assert!(e.contains("cannot transcribe"), "{e}");
    let e = id(choose(&en, Some("whisper-turbo"), None)).unwrap_err();
    assert!(
        e.contains("not installed") && e.contains("install whisper-turbo"),
        "{e}"
    );
    assert_eq!(
        id(choose(&both, Some("auto"), Some("az"))).unwrap(),
        "whisper-small"
    );
}

#[test]
fn the_picker_reads_numbers_all_and_cancel() {
    assert_eq!(parse_picker("2 3", 4).unwrap(), vec![1, 2]);
    assert_eq!(parse_picker("3,1, 3", 4).unwrap(), vec![0, 2]);
    assert_eq!(parse_picker("ALL", 3).unwrap(), vec![0, 1, 2]);
    for cancel in ["", "  ", "q", "none"] {
        assert!(parse_picker(cancel, 3).unwrap().is_empty(), "{cancel:?}");
    }
    for bad in ["0", "5", "x", "1 two"] {
        assert!(parse_picker(bad, 4).is_err(), "{bad:?}");
    }
}

#[test]
fn select_reports_unknown_ids_and_dedupes() {
    let m = builtin();
    let got = select(&m, &["whisper-small".into(), "whisper-small".into()]).unwrap();
    assert_eq!(got.len(), 1);
    let e = select(&m, &["nope".into()]).unwrap_err().to_string();
    assert!(e.contains("nope") && e.contains("moonshine-tiny-en"), "{e}");
}

#[test]
fn the_consent_text_shows_size_licence_and_source() {
    let m = builtin();
    let t =
        consent_text(&select(&m, &["moonshine-tiny-en".into(), "whisper-turbo".into()]).unwrap());
    for want in [
        "moonshine-tiny-en",
        "whisper-turbo",
        "MIT",
        "huggingface.co",
        "total download",
        "GB",
    ] {
        assert!(t.contains(want), "missing {want}: {t}");
    }
}

#[tokio::test]
async fn install_downloads_verifies_and_marks_installed() {
    let server = MockServer::start().await;
    serve(&server, "tokens.txt", TOKENS).await;
    serve(&server, "w.onnx", WEIGHTS).await;
    let root = tempfile::tempdir().unwrap();
    let s = spec("m1", &server.uri());
    assert_eq!(status(&s, root.path()), Status::NotInstalled);

    let seen = Arc::new(Mutex::new(Vec::<Progress>::new()));
    let sink = seen.clone();
    models::install(&s, root.path(), &move |p| sink.lock().unwrap().push(p))
        .await
        .unwrap();
    assert_eq!(status(&s, root.path()), Status::Installed);
    models::verify(&s, root.path()).await.unwrap();
    assert_eq!(
        std::fs::read(root.path().join("m1/w.onnx")).unwrap(),
        WEIGHTS
    );
    // No temporary files are left behind.
    let names: Vec<String> = std::fs::read_dir(root.path().join("m1"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        names
            .iter()
            .all(|n| !n.ends_with(".part") && !n.ends_with(".tmp")),
        "{names:?}"
    );
    assert!(
        seen.lock()
            .unwrap()
            .iter()
            .any(|p| p.file == "w.onnx" && p.done == p.total)
    );

    // Offline from here on: the server is gone, the model is still found and routed.
    drop(server);
    assert_eq!(installed(std::slice::from_ref(&s), root.path()).len(), 1);
    assert_eq!(
        choose(
            &installed(std::slice::from_ref(&s), root.path()),
            None,
            Some("en")
        )
        .unwrap()
        .id,
        "m1"
    );
    models::verify(&s, root.path()).await.unwrap();
}

#[tokio::test]
async fn a_wrong_hash_is_rejected_and_nothing_is_kept() {
    let server = MockServer::start().await;
    serve(&server, "tokens.txt", TOKENS).await;
    // Right length, wrong content.
    serve(&server, "w.onnx", &vec![b'X'; WEIGHTS.len()]).await;
    let root = tempfile::tempdir().unwrap();
    let s = spec("bad", &server.uri());
    let e = models::install(&s, root.path(), &nop)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("SHA-256 mismatch") && e.contains("w.onnx"),
        "{e}"
    );
    let dir = root.path().join("bad");
    assert!(
        !dir.join("w.onnx").exists(),
        "a corrupt file must never be put in place"
    );
    assert!(
        !dir.join("w.onnx.part").exists(),
        "and the bad download is discarded"
    );
    assert_ne!(status(&s, root.path()), Status::Installed);
    assert!(installed(&[s], root.path()).is_empty());
}

#[tokio::test]
async fn an_interrupted_download_resumes_with_a_range_request() {
    let server = MockServer::start().await;
    serve(&server, "tokens.txt", TOKENS).await;
    // Only a request that asks for the rest of the file is answered; anything else is a 500.
    let have = 10usize;
    Mock::given(method("GET"))
        .and(path("/org/repo/resolve/abc123/w.onnx"))
        .and(header("range", format!("bytes={have}-").as_str()))
        .respond_with(ResponseTemplate::new(206).set_body_bytes(WEIGHTS[have..].to_vec()))
        .expect(1)
        .mount(&server)
        .await;
    let root = tempfile::tempdir().unwrap();
    let s = spec("resume", &server.uri());
    std::fs::create_dir_all(root.path().join("resume")).unwrap();
    std::fs::write(root.path().join("resume/w.onnx.part"), &WEIGHTS[..have]).unwrap();
    assert_eq!(status(&s, root.path()), Status::Partial);

    models::install(&s, root.path(), &nop).await.unwrap();
    assert_eq!(status(&s, root.path()), Status::Installed);
    assert_eq!(
        std::fs::read(root.path().join("resume/w.onnx")).unwrap(),
        WEIGHTS
    );
    server.verify().await;
}

#[tokio::test]
async fn a_server_that_ignores_range_restarts_the_file() {
    let server = MockServer::start().await;
    serve(&server, "tokens.txt", TOKENS).await;
    serve(&server, "w.onnx", WEIGHTS).await; // always 200 with the whole body
    let root = tempfile::tempdir().unwrap();
    let s = spec("norange", &server.uri());
    std::fs::create_dir_all(root.path().join("norange")).unwrap();
    std::fs::write(root.path().join("norange/w.onnx.part"), b"0123456789").unwrap();
    models::install(&s, root.path(), &nop).await.unwrap();
    assert_eq!(
        std::fs::read(root.path().join("norange/w.onnx")).unwrap(),
        WEIGHTS
    );
}

#[tokio::test]
async fn a_short_download_keeps_its_progress_and_finishes_on_the_next_run() {
    let root = tempfile::tempdir().unwrap();
    let first = MockServer::start().await;
    serve(&first, "tokens.txt", TOKENS).await;
    serve(&first, "w.onnx", &WEIGHTS[..12]).await; // the connection "dropped" early
    let s = spec("cut", &first.uri());
    let e = models::install(&s, root.path(), &nop)
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("incomplete") && e.contains("resume"), "{e}");
    assert_eq!(
        std::fs::metadata(root.path().join("cut/w.onnx.part"))
            .unwrap()
            .len(),
        12
    );
    assert!(!root.path().join("cut/w.onnx").exists());
    assert_ne!(status(&s, root.path()), Status::Installed);

    let second = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/org/repo/resolve/abc123/w.onnx"))
        .and(header("range", "bytes=12-"))
        .respond_with(ResponseTemplate::new(206).set_body_bytes(WEIGHTS[12..].to_vec()))
        .mount(&second)
        .await;
    let s = ModelSpec {
        base_url: second.uri(),
        ..s
    };
    models::install(&s, root.path(), &nop).await.unwrap();
    assert_eq!(status(&s, root.path()), Status::Installed);
    // tokens.txt was complete after the first run and was not fetched again.
    assert!(
        second
            .received_requests()
            .await
            .unwrap()
            .iter()
            .all(|r| r.url.path().ends_with("w.onnx"))
    );
}

#[tokio::test]
async fn http_errors_fail_cleanly() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    let root = tempfile::tempdir().unwrap();
    let s = spec("gone", &server.uri());
    let e = models::install(&s, root.path(), &nop)
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("404"), "{e}");
    assert_ne!(status(&s, root.path()), Status::Installed);
}

#[tokio::test]
async fn unsafe_names_in_a_manifest_are_refused() {
    let root = tempfile::tempdir().unwrap();
    let mut s = spec("evil", "http://127.0.0.1:9");
    s.files[0].name = "../../escape.txt".into();
    let e = models::install(&s, root.path(), &nop)
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("unsafe"), "{e}");
    let mut s = spec("../evil", "http://127.0.0.1:9");
    s.id = "../evil".into();
    assert!(models::install(&s, root.path(), &nop).await.is_err());
    assert!(models::remove(&s, root.path()).is_err());
}

#[tokio::test]
async fn a_changed_pin_or_a_damaged_file_is_not_installed() {
    let server = MockServer::start().await;
    serve(&server, "tokens.txt", TOKENS).await;
    serve(&server, "w.onnx", WEIGHTS).await;
    let root = tempfile::tempdir().unwrap();
    let s = spec("pin", &server.uri());
    models::install(&s, root.path(), &nop).await.unwrap();

    // A newer manifest pins another revision: the old files do not count.
    let newer = ModelSpec {
        revision: "def456".into(),
        ..s.clone()
    };
    assert_ne!(status(&newer, root.path()), Status::Installed);

    // Same size, different bytes: the cheap check passes, `verify` catches it.
    std::fs::write(root.path().join("pin/w.onnx"), vec![b'Z'; WEIGHTS.len()]).unwrap();
    assert_eq!(status(&s, root.path()), Status::Installed);
    let e = models::verify(&s, root.path())
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("does not match"), "{e}");
    // A truncated file is not installed at all.
    std::fs::write(root.path().join("pin/w.onnx"), b"short").unwrap();
    assert_ne!(status(&s, root.path()), Status::Installed);
}

#[tokio::test]
async fn removing_one_model_leaves_the_other() {
    let server = MockServer::start().await;
    serve(&server, "tokens.txt", TOKENS).await;
    serve(&server, "w.onnx", WEIGHTS).await;
    let root = tempfile::tempdir().unwrap();
    let (a, b) = (spec("a", &server.uri()), spec("b", &server.uri()));
    models::install(&a, root.path(), &nop).await.unwrap();
    models::install(&b, root.path(), &nop).await.unwrap();
    assert!(models::remove(&a, root.path()).unwrap());
    assert!(
        !models::remove(&a, root.path()).unwrap(),
        "second removal finds nothing"
    );
    assert_eq!(status(&a, root.path()), Status::NotInstalled);
    assert_eq!(status(&b, root.path()), Status::Installed);
    models::verify(&b, root.path()).await.unwrap();
}

#[test]
fn the_models_directory_follows_the_config_then_xdg() {
    assert_eq!(
        models::model_root(Some(Path::new("/srv/m"))),
        Path::new("/srv/m")
    );
    // Without an override it ends in veilrig/models (under XDG_DATA_HOME or ~/.local/share).
    assert!(models::model_root(None).ends_with("veilrig/models"));
}

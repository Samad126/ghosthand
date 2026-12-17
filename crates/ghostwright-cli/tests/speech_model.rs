//! `ghostwright speech-model`: the user chooses, sees size and licence, and agrees before anything
//! is downloaded. Everything runs against a mocked server and a temporary models directory.

use ghostwright_cli::speech_model as sm;
use ghostwright_voice::models::{status, Family, ModelFile, ModelSpec, Status};
use sha2::{Digest, Sha256};
use std::io::Cursor;
use std::path::Path;
use wiremock::matchers::{method, path_regex};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn sha(b: &[u8]) -> String {
    Sha256::digest(b)
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}

const A: &[u8] = b"model a weights";
const B: &[u8] = b"model b weights, a bit longer";

fn spec(id: &str, langs: &[&str], bytes: &[u8], base: &str) -> ModelSpec {
    ModelSpec {
        id: id.into(),
        title: format!("Test {id}"),
        family: Family::Whisper,
        languages: langs.iter().map(|s| s.to_string()).collect(),
        repo: format!("org/{id}"),
        revision: "rev1".into(),
        licence: "MIT".into(),
        licence_url: "https://example.com/l".into(),
        note: "for tests".into(),
        files: vec![ModelFile {
            name: "w.bin".into(),
            role: "encoder".into(),
            size: bytes.len() as u64,
            sha256: sha(bytes),
        }],
        base_url: base.into(),
    }
}

/// Two models served by one mock server; `hits` says how many downloads were made.
async fn setup() -> (MockServer, Vec<ModelSpec>) {
    let server = MockServer::start().await;
    for (id, bytes) in [("alpha", A), ("beta", B)] {
        Mock::given(method("GET"))
            .and(path_regex(format!("^/org/{id}/resolve/rev1/w.bin$")))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(bytes.to_vec()))
            .mount(&server)
            .await;
    }
    let m = vec![
        spec("alpha", &["en"], A, &server.uri()),
        spec("beta", &["*"], B, &server.uri()),
    ];
    (server, m)
}

async fn downloads(s: &MockServer) -> usize {
    s.received_requests().await.unwrap().len()
}

struct Run {
    result: anyhow::Result<()>,
    out: String,
}

async fn install(
    m: &[ModelSpec],
    root: &Path,
    ids: &[&str],
    yes: bool,
    tty: bool,
    typed: &str,
) -> Run {
    let ids: Vec<String> = ids.iter().map(|s| s.to_string()).collect();
    let mut out = Vec::new();
    let result = sm::install(
        m,
        root,
        &ids,
        yes,
        tty,
        &mut Cursor::new(typed.as_bytes().to_vec()),
        &mut out,
    )
    .await;
    Run {
        result,
        out: String::from_utf8(out).unwrap(),
    }
}

#[tokio::test]
async fn a_script_without_ids_gets_the_list_and_an_error_and_downloads_nothing() {
    let (server, m) = setup().await;
    let root = tempfile::tempdir().unwrap();
    let r = install(&m, root.path(), &[], true, false, "").await;
    let e = r.result.unwrap_err().to_string();
    assert!(e.contains("name the model"), "{e}");
    assert!(
        r.out.contains("alpha") && r.out.contains("beta"),
        "{}",
        r.out
    );
    assert_eq!(downloads(&server).await, 0);
    assert!(std::fs::read_dir(root.path()).unwrap().next().is_none());
}

#[tokio::test]
async fn ids_without_yes_need_a_person_to_confirm() {
    let (server, m) = setup().await;
    let root = tempfile::tempdir().unwrap();
    // Not a terminal and no --yes: refuse, show what would be downloaded.
    let r = install(&m, root.path(), &["alpha"], false, false, "").await;
    assert!(r.result.unwrap_err().to_string().contains("--yes"));
    assert!(
        r.out.contains("licence MIT") && r.out.contains("total download"),
        "{}",
        r.out
    );
    assert_eq!(downloads(&server).await, 0);
    // A terminal and the answer "n": cancelled, nothing downloaded.
    let r = install(&m, root.path(), &["alpha"], false, true, "n\n").await;
    r.result.unwrap();
    assert!(r.out.contains("cancelled"), "{}", r.out);
    assert_eq!(downloads(&server).await, 0);
    assert_ne!(status(&m[0], root.path()), Status::Installed);
}

#[tokio::test]
async fn naming_models_with_yes_installs_exactly_those() {
    let (server, m) = setup().await;
    let root = tempfile::tempdir().unwrap();
    install(&m, root.path(), &["beta"], true, false, "")
        .await
        .result
        .unwrap();
    assert_eq!(status(&m[1], root.path()), Status::Installed);
    assert_eq!(
        status(&m[0], root.path()),
        Status::NotInstalled,
        "only what was named"
    );
    assert_eq!(downloads(&server).await, 1);
    // Asking again does not download again.
    let r = install(&m, root.path(), &["beta"], true, false, "").await;
    r.result.unwrap();
    assert!(r.out.contains("already installed"), "{}", r.out);
    assert_eq!(downloads(&server).await, 1);
}

#[tokio::test]
async fn the_interactive_picker_installs_the_chosen_models() {
    let (server, m) = setup().await;
    let root = tempfile::tempdir().unwrap();
    // Pick number 2, then confirm.
    let r = install(&m, root.path(), &[], false, true, "2\ny\n").await;
    r.result.unwrap();
    assert!(
        r.out.contains(" 1) alpha") && r.out.contains(" 2) beta"),
        "{}",
        r.out
    );
    assert_eq!(status(&m[1], root.path()), Status::Installed);
    assert_eq!(status(&m[0], root.path()), Status::NotInstalled);
    assert_eq!(downloads(&server).await, 1);
    // `all` with confirmation takes the rest (beta is already there).
    install(&m, root.path(), &[], false, true, "all\nyes\n")
        .await
        .result
        .unwrap();
    assert_eq!(status(&m[0], root.path()), Status::Installed);
    assert_eq!(downloads(&server).await, 2);
}

#[tokio::test]
async fn the_picker_never_skips_the_question_even_with_yes() {
    let (server, m) = setup().await;
    let root = tempfile::tempdir().unwrap();
    // --yes only answers the question for models named on the command line.
    let r = install(&m, root.path(), &[], true, true, "1\nn\n").await;
    r.result.unwrap();
    assert!(r.out.contains("cancelled"), "{}", r.out);
    assert_eq!(downloads(&server).await, 0);
}

#[tokio::test]
async fn cancelling_or_mistyping_the_picker_downloads_nothing() {
    let (server, m) = setup().await;
    let root = tempfile::tempdir().unwrap();
    for typed in ["\n", "q\n", ""] {
        let r = install(&m, root.path(), &[], false, true, typed).await;
        r.result.unwrap();
        assert!(r.out.contains("nothing selected"), "{typed:?}: {}", r.out);
    }
    for typed in ["9\n", "alpha\n", "0\n"] {
        assert!(
            install(&m, root.path(), &[], false, true, typed)
                .await
                .result
                .is_err(),
            "{typed:?}"
        );
    }
    let e = install(&m, root.path(), &["nope"], true, false, "")
        .await
        .result
        .unwrap_err();
    assert!(e.to_string().contains("unknown speech model"), "{e}");
    assert_eq!(downloads(&server).await, 0);
}

#[tokio::test]
async fn a_failed_download_is_reported_and_leaves_nothing_installed() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    let m = vec![spec("alpha", &["en"], A, &server.uri())];
    let root = tempfile::tempdir().unwrap();
    let r = install(&m, root.path(), &["alpha"], true, false, "").await;
    assert!(r.result.unwrap_err().to_string().contains("500"));
    assert_ne!(status(&m[0], root.path()), Status::Installed);
}

#[tokio::test]
async fn list_and_remove_work_offline() {
    let (server, m) = setup().await;
    let root = tempfile::tempdir().unwrap();
    install(&m, root.path(), &["alpha", "beta"], true, false, "")
        .await
        .result
        .unwrap();
    drop(server); // no network from here on

    let mut out = Vec::new();
    sm::list(&m, root.path(), true, &mut out).await.unwrap();
    let out = String::from_utf8(out).unwrap();
    assert_eq!(out.matches("[installed]").count(), 2, "{out}");
    assert!(
        out.contains("verified alpha") && out.contains("verified beta"),
        "{out}"
    );
    assert!(
        out.contains("Azerbaijani"),
        "the multilingual model says so: {out}"
    );

    let mut out = Vec::new();
    sm::remove(&m, root.path(), &["alpha".into()], &mut out).unwrap();
    assert!(String::from_utf8(out).unwrap().contains("removed alpha"));
    assert_eq!(status(&m[0], root.path()), Status::NotInstalled);
    assert_eq!(
        status(&m[1], root.path()),
        Status::Installed,
        "the other one is untouched"
    );
    assert!(sm::remove(&m, root.path(), &[], &mut Vec::new()).is_err());
}

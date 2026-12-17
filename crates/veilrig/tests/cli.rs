//! End-to-end tests of the real `veilrig` binary (mock platform + scripted model, plus nested Xephyr).

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

fn bin() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_veilrig"));
    // Never read the developer's real config or keys.
    c.env("HOME", "/nonexistent")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("VEILRIG_CONFIG");
    for k in [
        "ANTHROPIC_API_KEY",
        "OPENAI_API_KEY",
        "GEMINI_API_KEY",
        "VEILRIG_TOKEN",
    ] {
        c.env_remove(k);
    }
    c
}

fn script(dir: &Path) -> std::path::PathBuf {
    let p = dir.join("script.json");
    std::fs::write(
        &p,
        r#"[
          {"text": "Clicking.", "tool_calls": [{"name": "click", "input": {"x": 10, "y": 20}}, {"name": "type", "input": {"text": "hi"}}]},
          {"text": "", "tool_calls": [{"name": "done", "input": {"summary": "all done"}}]}
        ]"#,
    )
    .unwrap();
    p
}

#[test]
fn run_with_mock_everything() {
    let dir = tempfile::tempdir().unwrap();
    let out = bin()
        .args([
            "--platform",
            "mock",
            "run",
            "--provider",
            "mock",
            "--no-overlay",
            "--speed",
            "fastest",
            "--mouse-speed",
            "0",
            "--mock-script",
        ])
        .arg(script(dir.path()))
        .arg("click and type")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("Clicking."), "{stdout}");
    assert!(stdout.contains("→ click"), "{stdout}");
    assert!(stdout.contains("→ type"), "{stdout}");
    assert!(stdout.contains("✓ all done"), "{stdout}");
}

#[test]
fn instant_commands_need_no_model_or_script() {
    // `--provider mock` without a script would have nothing to say: the grammar answers alone.
    let out = bin()
        .args([
            "--platform",
            "mock",
            "run",
            "--provider",
            "mock",
            "--no-overlay",
            "--speed",
            "fastest",
            "--mouse-speed",
            "0",
            "scroll down a bit",
        ])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("→ scroll"), "{stdout}");
    assert!(stdout.contains("✓"), "{stdout}");
}

#[test]
fn instant_commands_still_refuse_blocked_keys() {
    let out = bin()
        .args([
            "--platform",
            "mock",
            "run",
            "--provider",
            "mock",
            "--no-overlay",
            "press ctrl+alt+delete",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("blocked")
            || String::from_utf8_lossy(&out.stdout).contains("blocked")
    );
}

#[test]
fn run_failure_and_stop_exit_codes() {
    let dir = tempfile::tempdir().unwrap();
    // Exhausted script => model error => exit 1.
    let p = dir.path().join("empty.json");
    std::fs::write(&p, "[]").unwrap();
    let out = bin()
        .args([
            "--platform",
            "mock",
            "run",
            "--provider",
            "mock",
            "--no-overlay",
            "--mock-script",
        ])
        .arg(&p)
        .arg("x")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stdout).contains("error"));
    // A missing API key is a clear startup error, not a hang.
    let out = bin()
        .args([
            "--platform",
            "mock",
            "run",
            "--provider",
            "anthropic",
            "do it",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("API key"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn act_screenshot_windows_on_mock() {
    let dir = tempfile::tempdir().unwrap();
    let out = bin()
        .args(["--platform", "mock", "act", "click", "5", "6"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let out = bin()
        .args(["--platform", "mock", "act", r#"{"type":"cursor_position"}"#])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("\"x\""));
    // Blocked chord is refused with a non-zero exit.
    let out = bin()
        .args(["--platform", "mock", "act", "key", "ctrl+alt+Delete"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("blocked"));
    let shot = dir.path().join("s.png");
    let out = bin()
        .args(["--platform", "mock", "screenshot", "-o"])
        .arg(&shot)
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(
        std::fs::read(&shot)
            .unwrap()
            .starts_with(&[0x89, b'P', b'N', b'G'])
    );
    let jpg = dir.path().join("s.jpg");
    assert!(
        bin()
            .args([
                "--platform",
                "mock",
                "screenshot",
                "--region",
                "0,0,50,40",
                "-o"
            ])
            .arg(&jpg)
            .status()
            .unwrap()
            .success()
    );
    assert!(std::fs::read(&jpg).unwrap().starts_with(&[0xFF, 0xD8]));
    assert!(
        !bin()
            .args(["--platform", "mock", "screenshot", "--region", "1,2"])
            .status()
            .unwrap()
            .success()
    );
    assert!(
        bin()
            .args(["--platform", "mock", "windows"])
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn config_commands() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("sub/config.toml");
    let run = |args: &[&str]| bin().arg("--config").arg(&cfg).args(args).output().unwrap();
    assert!(
        run(&["config", "path"])
            .stdout
            .starts_with(cfg.to_str().unwrap().as_bytes())
    );
    let init = run(&["config", "init"]);
    assert!(init.status.success());
    assert!(cfg.exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&cfg).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    assert!(
        !run(&["config", "init"]).status.success(),
        "must not overwrite"
    );
    assert!(run(&["config", "init", "--force"]).status.success());
    // Secrets in the file never come back out.
    std::fs::write(
        &cfg,
        "[provider]\nkind = \"openai\"\napi_key = \"sk-leak-me\"\n",
    )
    .unwrap();
    let shown = run(&["config", "show"]);
    let text = String::from_utf8_lossy(&shown.stdout);
    assert!(
        text.contains("openai") && !text.contains("sk-leak-me"),
        "{text}"
    );
    // Broken config is reported, not ignored.
    std::fs::write(&cfg, "provider = [").unwrap();
    assert!(!run(&["config", "show"]).status.success());
}

#[test]
fn completions_and_help() {
    let out = bin().args(["completions", "bash"]).output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("veilrig"));
    let help = bin().arg("--help").output().unwrap();
    let t = String::from_utf8_lossy(&help.stdout);
    for c in [
        "run",
        "listen",
        "serve",
        "mcp",
        "screenshot",
        "act",
        "doctor",
        "stop",
        "config",
    ] {
        assert!(t.contains(c), "help is missing `{c}`");
    }
}

struct Kill(Child);
impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn read_line_with_prefix(child: &mut Child, prefix: &str) -> String {
    let out = child.stdout.as_mut().unwrap();
    let mut r = BufReader::new(out);
    for _ in 0..10 {
        let mut l = String::new();
        r.read_line(&mut l).unwrap();
        if let Some(rest) = l.trim().strip_prefix(prefix) {
            return rest.trim().to_string();
        }
    }
    panic!("no line starting with {prefix}");
}

#[tokio::test(flavor = "multi_thread")]
async fn serve_end_to_end_with_sdk() {
    let dir = tempfile::tempdir().unwrap();
    let mut child = bin()
        .args([
            "--platform",
            "mock",
            "serve",
            "--provider",
            "mock",
            "--no-overlay",
            "--bind",
            "127.0.0.1:0",
            "--token",
            "tok123",
            "--mock-script",
        ])
        .arg(script(dir.path()))
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let url = read_line_with_prefix(&mut child, "listening on");
    let _guard = Kill(child);
    let c = veilrig_sdk::Client::new(url.clone(), "tok123");
    assert!(c.health().await.unwrap());
    assert_eq!(c.models().await.unwrap().provider, "mock");
    let s = c.create_session("go").await.unwrap();
    let done = tokio::time::timeout(Duration::from_secs(15), c.wait(s.id))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(done.summary.as_deref(), Some("all done"));
    // MCP over HTTP is mounted on the same server and uses the same token.
    let http = reqwest_post(
        &format!("{url}/mcp"),
        "tok123",
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
    )
    .await;
    assert!(http.contains("run_task"), "{http}");
    assert!(
        reqwest_post(&format!("{url}/mcp"), "bad", "{}")
            .await
            .contains("unauthorized")
    );
    // `veilrig stop` works against it.
    let out = bin()
        .args(["stop", "--url", &url, "--token", "tok123"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

async fn reqwest_post(url: &str, token: &str, body: &str) -> String {
    // The SDK re-exports nothing for raw calls; a plain TCP HTTP/1.1 request keeps this test dependency-free.
    let u = url.trim_start_matches("http://");
    let (host, path) = u.split_once('/').unwrap();
    let mut s = tokio::net::TcpStream::connect(host).await.unwrap();
    let req = format!(
        "POST /{path} HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    tokio::io::AsyncWriteExt::write_all(&mut s, req.as_bytes())
        .await
        .unwrap();
    let mut out = String::new();
    tokio::io::AsyncReadExt::read_to_string(&mut s, &mut out)
        .await
        .unwrap();
    out
}

#[test]
fn serve_refuses_open_binds_without_token() {
    let out = bin()
        .args([
            "--platform",
            "mock",
            "serve",
            "--provider",
            "mock",
            "--bind",
            "0.0.0.0:0",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("token"));
}

#[test]
fn mcp_over_stdio() {
    let mut child = bin()
        .args([
            "--platform",
            "mock",
            "mcp",
            "--provider",
            "mock",
            "--no-overlay",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    writeln!(stdin, r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2025-06-18"}}}}"#).unwrap();
    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
    )
    .unwrap();
    writeln!(stdin, r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"screenshot","arguments":{{}}}}}}"#).unwrap();
    drop(stdin); // EOF ends the server
    let mut lines = BufReader::new(child.stdout.take().unwrap())
        .lines()
        .map(|l| l.unwrap());
    let init = lines.next().unwrap();
    assert!(
        init.contains("\"serverInfo\"") && init.contains("veilrig"),
        "{init}"
    );
    let shot = lines.next().unwrap();
    assert!(shot.contains("\"type\":\"image\""), "{shot}");
    assert!(child.wait().unwrap().success());
}

// ------------------------------------------------------------------ real binary on a real X server

struct Xephyr(Child);
impl Drop for Xephyr {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn xephyr(num: u32) -> Option<Xephyr> {
    let child = Command::new("Xephyr")
        .args([
            &format!(":{num}"),
            "-screen",
            "640x480",
            "-ac",
            "-br",
            "-noreset",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    for _ in 0..100 {
        if Path::new(&format!("/tmp/.X11-unix/X{num}")).exists() {
            std::thread::sleep(Duration::from_millis(300));
            return Some(Xephyr(child));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

/// Parse `act cursor` output. Xephyr is a window on the developer's real desktop, whose window
/// manager can nudge the pointer by a few pixels, so positions are compared with a tolerance.
fn cursor(out: &std::process::Output) -> (i64, i64) {
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).expect("cursor json");
    (v["x"].as_i64().unwrap(), v["y"].as_i64().unwrap())
}

fn near(a: i64, b: i64) -> bool {
    (a - b).abs() <= 10
}

#[test]
fn real_binary_against_nested_x_server() {
    let Some(_x) = xephyr(95) else {
        eprintln!("Xephyr not available; skipping");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let on = |args: &[&str]| {
        let mut c = bin();
        c.env("DISPLAY", ":95").args(args);
        c.output().unwrap()
    };
    let shot = dir.path().join("x.png");
    let out = on(&["screenshot", "-o", shot.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("640x480"));
    let out = on(&["act", "move", "123", "234"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let (x, y) = cursor(&on(&["act", "cursor"]));
    assert!(near(x, 123) && near(y, 234), "pointer at {x},{y}");
    let out = on(&["doctor"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{text}");
    assert!(
        text.contains("✓ x11 + XTEST") && text.contains("640x480") && text.contains("✓ overlay"),
        "{text}"
    );
    // A full agent run, with the overlay + kill switch + Stop button active on a real display.
    let s = script(dir.path());
    let out = on(&[
        "run",
        "--provider",
        "mock",
        "--speed",
        "fastest",
        "--mouse-speed",
        "0",
        "--mock-script",
        s.to_str().unwrap(),
        "click and type",
    ]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{text}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(text.contains("✓ all done"), "{text}");
    // The click went to x=10, but the person's pointer is put back where they had it.
    let (x, y) = cursor(&on(&["act", "cursor"]));
    assert!(
        near(x, 123) && near(y, 234),
        "pointer should be restored after the click, found {x},{y}"
    );

    // Dry-run mode on a real display: the plan is reported and the real pointer stays put.
    let dry = dir.path().join("dry.toml");
    std::fs::write(&dry, "[agent]\nmode = \"dry_run\"\n").unwrap();
    let (bx, by) = cursor(&on(&["act", "cursor"]));
    let out = on(&[
        "--config",
        dry.to_str().unwrap(),
        "act",
        "click",
        "400",
        "300",
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("dry-run"));
    let (ax, ay) = cursor(&on(&["act", "cursor"]));
    assert_eq!((ax, ay), (bx, by), "a dry run must not move the pointer");
    // Guide mode refuses outright.
    let guide = dir.path().join("guide.toml");
    std::fs::write(&guide, "[agent]\nmode = \"guide\"\n").unwrap();
    let out = on(&["--config", guide.to_str().unwrap(), "act", "type", "nope"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("guide mode"));
}

#[test]
fn bench_times_the_observe_pipeline_without_touching_input() {
    let out = bin()
        .args([
            "--platform",
            "mock",
            "bench",
            "-n",
            "3",
            "--provider",
            "mock",
        ])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    for step in [
        "capture + redact",
        "downscale",
        "jpeg encode",
        "observe (all three)",
        "median",
        "p95",
    ] {
        assert!(stdout.contains(step), "missing '{step}': {stdout}");
    }
    assert!(
        stdout.contains("--roundtrip"),
        "the opt-in is explained: {stdout}"
    );
    // The mock provider has no network: even with --roundtrip nothing is sent.
    let out = bin()
        .args([
            "--platform",
            "mock",
            "bench",
            "-n",
            "1",
            "--provider",
            "mock",
            "--roundtrip",
        ])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("skipped"));
}

#[test]
fn replay_prints_a_table_from_a_log_file_and_complains_when_there_is_none() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("run.jsonl");
    std::fs::write(
        &log,
        concat!(
            r#"{"session":"s","ts_ms":1,"turn":1,"index":1,"action":"click","observe_ms":40,"transport_ms":300,"inference_ms":500,"dispatch_ms":120,"app_response_ms":200,"feedback_ms":50}"#,
            "\n",
            r#"{"session":"s","ts_ms":2,"turn":1,"index":2,"action":"type","dispatch_ms":8}"#,
            "\n",
            "garbage line\n"
        ),
    )
    .unwrap();
    for target in [log.clone(), dir.path().to_path_buf()] {
        let out = bin().arg("replay").arg(&target).output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "{stdout}");
        assert!(
            stdout.contains("click") && stdout.contains("type"),
            "{stdout}"
        );
        assert!(
            stdout.contains("median") && stdout.contains("inference"),
            "{stdout}"
        );
    }
    let empty = tempfile::tempdir().unwrap();
    let out = bin()
        .arg("replay")
        .env("XDG_STATE_HOME", empty.path())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("latency_log"));
}

#[test]
fn a_run_with_the_latency_log_can_be_replayed() {
    let state = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let out = bin()
        .env("XDG_STATE_HOME", state.path())
        .args([
            "--platform",
            "mock",
            "run",
            "--provider",
            "mock",
            "--no-overlay",
            "--latency-log",
            "--speed",
            "fastest",
            "--mouse-speed",
            "0",
            "--mock-script",
        ])
        .arg(script(dir.path()))
        .arg("click and type")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("veilrig replay"));
    let out = bin()
        .env("XDG_STATE_HOME", state.path())
        .arg("replay")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{stdout}");
    assert!(
        stdout.contains("click") && stdout.contains("type") && stdout.contains("dispatch"),
        "{stdout}"
    );
    // Typed text is never in the log.
    let log = std::fs::read_dir(state.path().join("veilrig/runs"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let text = std::fs::read_to_string(log).unwrap();
    assert!(
        !text.contains("\"hi\"") && !text.contains("text"),
        "arguments must not be logged: {text}"
    );
}

#[test]
fn modes_on_the_command_line() {
    let dir = tempfile::tempdir().unwrap();
    let base = |mode: &str| {
        let mut c = bin();
        c.args([
            "--platform",
            "mock",
            "run",
            "--provider",
            "mock",
            "--no-overlay",
            "--speed",
            "fastest",
            "--mouse-speed",
            "0",
            "--mode",
            mode,
            "--mock-script",
        ])
        .arg(script(dir.path()))
        .arg("click and type");
        c.output().unwrap()
    };
    let out = base("dry-run");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{stdout}");
    assert!(stdout.contains("dry-run: would"), "{stdout}");
    // Guide mode refuses the scripted click and type, and says why.
    let out = base("guide");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("guide mode"), "{stdout}");
    // A typo is an error, never "drive".
    let out = base("dryrun-ish");
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("unknown mode"));
    // `act` honours the configured mode as well.
    let cfg = dir.path().join("c.toml");
    std::fs::write(&cfg, "[agent]\nmode = \"dry_run\"\n").unwrap();
    let out = bin()
        .args(["--platform", "mock", "--config"])
        .arg(&cfg)
        .args(["act", "click", "5", "6"])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("dry-run"),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
}

#[test]
fn doctor_checks_the_local_only_speech_setup() {
    let dir = tempfile::tempdir().unwrap();
    let check = |toml: &str| {
        let cfg = dir.path().join("c.toml");
        std::fs::write(&cfg, toml).unwrap();
        let out = bin()
            .arg("--config")
            .arg(&cfg)
            .arg("doctor")
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).to_string()
    };
    // A name instead of an address is refused, loudly.
    let t = check("[voice]\nlocal_only = true\nbase_url = \"http://localhost:8178/v1\"\n");
    assert!(
        t.contains("local-only speech") && t.contains("IP address"),
        "{t}"
    );
    // A loopback address with nothing listening is a warning with a hint.
    let t = check("[voice]\nlocal_only = true\nbase_url = \"http://127.0.0.1:9/v1\"\n");
    assert!(t.contains("nothing is listening"), "{t}");
    // With a listener, it is fine.
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let t = check(&format!(
        "[voice]\nlocal_only = true\nbase_url = \"http://127.0.0.1:{port}/v1\"\n"
    ));
    assert!(t.contains("audio never leaves this machine"), "{t}");
    // Listening on the wrong thing: no base_url at all.
    let t = check("[voice]\nlocal_only = true\n");
    assert!(t.contains("needs voice.base_url"), "{t}");
}

#[test]
fn listen_flags_are_validated_before_the_microphone_is_touched() {
    let run = |extra: &[&str]| {
        let mut c = bin();
        c.args([
            "--platform",
            "mock",
            "listen",
            "--provider",
            "mock",
            "--no-overlay",
        ])
        .args(extra);
        c.output().unwrap()
    };
    let out = run(&["--barge-in", "sideways"]);
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("--barge-in must be off, auto or always")
    );
    // --stt-local without a local server configured is an error, not a silent fallback to the cloud.
    let out = run(&["--stt-local"]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("voice.base_url"), "{err}");
    let help = bin().args(["listen", "--help"]).output().unwrap();
    let help = String::from_utf8_lossy(&help.stdout);
    for flag in ["--stt-local", "--stt-language", "--barge-in", "--speak"] {
        assert!(help.contains(flag), "{flag} missing from listen --help");
    }
}

fn with_runtime<'a>(c: &'a mut Command, dir: &Path) -> &'a mut Command {
    c.env("XDG_RUNTIME_DIR", dir)
}

#[tokio::test(flavor = "multi_thread")]
async fn up_is_one_findable_instance_that_down_stops() {
    let rt = tempfile::tempdir().unwrap();
    let cli = |args: &[&str]| {
        let mut c = bin();
        with_runtime(&mut c, rt.path()).args(args);
        c.output().unwrap()
    };
    let out = cli(&["status"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stdout).contains("not running"));
    // Nothing to stop yet, and the error says what to do.
    let out = cli(&["stop"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("veilrig up"));

    let mut c = bin();
    with_runtime(&mut c, rt.path()).args([
        "--platform",
        "mock",
        "up",
        "--provider",
        "mock",
        "--no-overlay",
    ]);
    let mut child = c
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let url = read_line_with_prefix(&mut child, "listening on");
    let mut guard = Kill(child);

    // Found by `status`, which hides the token unless asked.
    let out = cli(&["status"]);
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(out.status.success(), "{text}");
    assert!(text.contains(&url) && text.contains("pid"), "{text}");
    assert!(!text.contains("token"), "{text}");
    let out = cli(&["status", "--show-token"]);
    let token = String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|l| l.trim().strip_prefix("token").map(|t| t.trim().to_string()))
        .expect("a token line");
    assert!(token.len() >= 32);

    // The state is private to the user.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let state = rt.path().join("veilrig/state.json");
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&state), 0o600);
        assert_eq!(mode(&rt.path().join("veilrig")), 0o700);
    }

    // A second `up` does not start another one: it finds the first and exits successfully.
    let started = std::time::Instant::now();
    let out = cli(&[
        "--platform",
        "mock",
        "up",
        "--provider",
        "mock",
        "--no-overlay",
    ]);
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(out.status.success(), "{text}");
    assert!(
        text.contains("already running") && text.contains(&url),
        "{text}"
    );
    assert!(started.elapsed() < Duration::from_secs(10));

    // The advertised address and token really work, and `stop` finds the instance by itself.
    let c = veilrig_sdk::Client::new(url.clone(), token);
    assert!(c.health().await.unwrap());
    let out = cli(&["stop"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("no running sessions"));

    // `down` ends it gracefully and cleans up.
    let out = cli(&["down"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("stopped"));
    assert!(!rt.path().join("veilrig/state.json").exists());
    assert_eq!(cli(&["status"]).status.code(), Some(1));
    let status = (0..100)
        .find_map(|_| {
            std::thread::sleep(Duration::from_millis(50));
            guard.0.try_wait().unwrap()
        })
        .expect("the instance exited");
    assert!(
        status.success(),
        "a graceful stop exits cleanly: {status:?}"
    );
    // And a new one can start in its place.
    assert_eq!(cli(&["down"]).status.code(), Some(0));
}

#[test]
fn a_failed_start_does_not_leave_a_phantom_instance() {
    let rt = tempfile::tempdir().unwrap();
    let cfg = rt.path().join("c.toml");
    std::fs::write(
        &cfg,
        "[voice]\nstt = \"mock\"\nmic_command = \"definitely-not-a-recorder\"\n",
    )
    .unwrap();
    let mut c = bin();
    let out = with_runtime(&mut c, rt.path())
        .args(["--platform", "mock", "--config"])
        .arg(&cfg)
        .args(["up", "--provider", "mock", "--no-overlay", "--listen"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let mut s = bin();
    let out = with_runtime(&mut s, rt.path())
        .arg("status")
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(1),
        "nothing is running after the failed start"
    );
}

#[test]
fn start_at_login_is_a_removable_xdg_entry() {
    let cfg = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        let mut c = bin();
        c.env("XDG_CONFIG_HOME", cfg.path()).args(args);
        c.output().unwrap()
    };
    let entry = cfg.path().join("autostart/veilrig.desktop");
    assert_eq!(run(&["autostart", "status"]).status.code(), Some(1));
    let out = run(&["autostart", "enable", "--bind", "127.0.0.1:0"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = std::fs::read_to_string(&entry).unwrap();
    assert!(
        text.contains("[Desktop Entry]") && text.contains(" up --bind 127.0.0.1:0"),
        "{text}"
    );
    assert!(text.contains(env!("CARGO_BIN_EXE_veilrig")), "{text}");
    assert_eq!(run(&["autostart", "status"]).status.code(), Some(0));
    assert!(run(&["autostart", "disable"]).status.success());
    assert!(!entry.exists());
    assert!(
        String::from_utf8_lossy(&run(&["autostart", "disable"]).stdout).contains("not enabled")
    );
}

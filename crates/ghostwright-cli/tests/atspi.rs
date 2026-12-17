//! The accessibility path against a real GTK dialog, fully isolated: a nested Xephyr display, a
//! private D-Bus session with its own AT-SPI bus, and a `zenity` question whose buttons are
//! labelled "Send" and "Cancel". Skipped unless Xephyr, dbus-run-session, at-spi-bus-launcher and
//! zenity are installed and the binary was built with the `atspi` feature.
#![cfg(target_os = "linux")]

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

fn on_path(bin: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(bin).is_file()))
}

struct Xephyr(Child);
impl Drop for Xephyr {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

const SCRIPT: &str = r#"
/usr/libexec/at-spi-bus-launcher --launch-immediately >/dev/null 2>&1 &
sleep 1
run_case() {  # $1 = mock script, $2 = extra flag
  GTK_A11Y=atspi zenity --question --title Rig --text "Really do it?" --ok-label Send --cancel-label Cancel >/dev/null 2>&1 &
  ZPID=$!
  for i in $(seq 1 30); do "$BIN" controls 2>/dev/null | grep -q Send && break; sleep 0.5; done
  echo "-- controls"; "$BIN" controls 2>&1
  "$BIN" run --provider mock --mock-script "$1" --no-overlay --no-instant --speed fastest --mouse-speed 0 $2 "work the dialog" 2>&1 | grep -E "denied|not confirmed|✓"
  sleep 0.5
  if kill -0 $ZPID 2>/dev/null; then echo "dialog: open"; kill $ZPID; else wait $ZPID; echo "dialog: closed $?"; fi
}
echo "== refused"; run_case "$SEND_THEN_CANCEL" ""
echo "== confirmed"; run_case "$SEND" "--yes"
"#;

#[test]
fn numbered_controls_press_and_always_confirm_on_a_real_gtk_dialog() {
    let tools = ["Xephyr", "dbus-run-session", "zenity", "bash"];
    if !cfg!(feature = "atspi")
        || tools.iter().any(|t| !on_path(t))
        || !Path::new("/usr/libexec/at-spi-bus-launcher").exists()
    {
        eprintln!("AT-SPI rig tools not available; skipping");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let write = |name: &str, body: &str| {
        let p = dir.path().join(name);
        std::fs::write(&p, body).unwrap();
        p
    };
    let send_then_cancel = write(
        "a.json",
        r#"[{"text":"","tool_calls":[{"name":"press_control","input":{"n":2}}]},
            {"text":"","tool_calls":[{"name":"press_control","input":{"n":1}}]},
            {"text":"","tool_calls":[{"name":"done","input":{"summary":"cancelled"}}]}]"#,
    );
    let send = write(
        "b.json",
        r#"[{"text":"","tool_calls":[{"name":"press_control","input":{"n":2}}]},
            {"text":"","tool_calls":[{"name":"done","input":{"summary":"sent"}}]}]"#,
    );

    let num = 61;
    let display = format!(":{num}");
    let sock = format!("/tmp/.X11-unix/X{num}");
    let _ = std::fs::remove_file(&sock);
    let _x = Xephyr(
        Command::new("Xephyr")
            .args([&display, "-screen", "900x600", "-ac", "-noreset"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    for _ in 0..100 {
        if Path::new(&sock).exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(300));

    let out = Command::new("dbus-run-session")
        .args(["--", "bash", "-c", SCRIPT])
        .env("DISPLAY", &display)
        .env("BIN", env!("CARGO_BIN_EXE_ghostwright"))
        .env("SEND_THEN_CANCEL", &send_then_cancel)
        .env("SEND", &send)
        .env_remove("WAYLAND_DISPLAY")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();

    // The list: only this dialog's controls, in order, numbered from 1.
    let list = text
        .split("== refused")
        .nth(1)
        .unwrap()
        .split("== confirmed")
        .next()
        .unwrap();
    assert!(list.contains("#1") && list.contains("Cancel"), "{text}");
    assert!(list.contains("#2") && list.contains("Send"), "{text}");
    assert!(
        !list.contains("#3"),
        "only the dialog's own controls: {text}"
    );
    // Send is refused without confirmation, then Cancel (by number) closes the dialog: exit 1.
    let refused = text
        .split("== refused")
        .nth(1)
        .unwrap()
        .split("== confirmed")
        .next()
        .unwrap();
    assert!(refused.contains("not confirmed"), "{text}");
    assert!(refused.contains("dialog: closed 1"), "{text}");
    // With confirmation, Send is pressed: zenity's OK exits 0.
    let confirmed = text.split("== confirmed").nth(1).unwrap();
    assert!(confirmed.contains("dialog: closed 0"), "{text}");
}

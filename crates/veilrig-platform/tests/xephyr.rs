//! Integration tests against a nested Xephyr server, so the real desktop is never touched.
//! Skipped automatically when Xephyr is not installed.
#![cfg(target_os = "linux")]

use std::process::{Child, Command, Stdio};
use std::time::Duration;
use veilrig_core::action::MouseButton;
use veilrig_core::geometry::{Point, Rect};
use veilrig_core::platform::Platform;
use veilrig_platform::x11::X11Platform;
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::*;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

struct Server {
    child: Child,
    display: String,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start(num: u32) -> Option<Server> {
    let display = format!(":{num}");
    let child = Command::new("Xephyr")
        .args([&display, "-screen", "640x480", "-ac", "-br", "-noreset"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let sock = format!("/tmp/.X11-unix/X{num}");
    for _ in 0..100 {
        if std::path::Path::new(&sock).exists() {
            std::thread::sleep(Duration::from_millis(300));
            return Some(Server { child, display });
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

/// Full-screen focused window that records key/button events.
fn sink(display: &str) -> (RustConnection, u32) {
    let (c, n) = RustConnection::connect(Some(display)).unwrap();
    let root = c.setup().roots[n].root;
    let win = c.generate_id().unwrap();
    c.create_window(
        0,
        win,
        root,
        0,
        0,
        640,
        480,
        0,
        WindowClass::INPUT_OUTPUT,
        0,
        &CreateWindowAux::new()
            .event_mask(EventMask::KEY_PRESS | EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE),
    )
    .unwrap();
    c.map_window(win).unwrap();
    c.set_input_focus(InputFocus::POINTER_ROOT, win, x11rb::CURRENT_TIME)
        .unwrap();
    c.flush().unwrap();
    c.get_input_focus().unwrap().reply().unwrap();
    (c, win)
}

fn drain(c: &RustConnection) -> Vec<Event> {
    std::thread::sleep(Duration::from_millis(150));
    let mut v = vec![];
    while let Ok(Some(e)) = c.poll_for_event() {
        v.push(e);
    }
    v
}

#[test]
fn x11_end_to_end() {
    let Some(server) = start(97) else {
        eprintln!("Xephyr not available; skipping");
        return;
    };
    let p = X11Platform::connect_display(Some(&server.display)).unwrap();
    let (sink_conn, _win) = sink(&server.display);

    // screen + capture
    let info = p.screen_info().unwrap();
    assert_eq!((info.width, info.height), (640, 480));
    let f = p.capture(None).unwrap();
    assert_eq!((f.width, f.height), (640, 480));
    let part = p.capture(Some(Rect::new(10, 10, 50, 40))).unwrap();
    assert_eq!((part.width, part.height), (50, 40));

    // The sink window paints nothing, but capture must work and be encodable.
    assert!(f.to_png().is_ok());

    // pointer
    p.mouse_move(Point::new(123, 234)).unwrap();
    assert_eq!(p.cursor_position().unwrap(), Point::new(123, 234));
    p.mouse_move(Point::new(5000, 5000)).unwrap();
    assert_eq!(p.cursor_position().unwrap(), Point::new(639, 479));

    // buttons + scroll
    p.mouse_move(Point::new(100, 100)).unwrap();
    drain(&sink_conn);
    p.mouse_button(MouseButton::Left, true).unwrap();
    p.mouse_button(MouseButton::Left, false).unwrap();
    p.scroll(0, 2).unwrap();
    p.scroll(0, -1).unwrap();
    let presses: Vec<u8> = drain(&sink_conn)
        .into_iter()
        .filter_map(|e| {
            if let Event::ButtonPress(b) = e {
                Some(b.detail)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(presses, vec![1, 5, 5, 4]);

    // typing: ASCII round-trips through the keymap
    p.type_text("Hi 1!").unwrap();
    let km = sink_conn
        .get_keyboard_mapping(8, 248)
        .unwrap()
        .reply()
        .unwrap();
    let per = km.keysyms_per_keycode as usize;
    let mut typed = String::new();
    for e in drain(&sink_conn) {
        if let Event::KeyPress(k) = e {
            let idx = (k.detail as usize - 8) * per;
            let shifted = u16::from(k.state) & 1 != 0;
            let sym = km.keysyms[idx + usize::from(shifted)];
            if (0x20..0x7f).contains(&sym) {
                typed.push(char::from_u32(sym).unwrap());
            }
        }
    }
    assert_eq!(typed, "Hi 1!");

    // a character that is not on the layout goes through the remap path (one KeyPress, layout restored)
    p.type_text("€").unwrap();
    let n = drain(&sink_conn)
        .into_iter()
        .filter(|e| matches!(e, Event::KeyPress(_)))
        .count();
    assert_eq!(n, 1);
    p.type_text("a").unwrap();
    assert_eq!(
        drain(&sink_conn)
            .into_iter()
            .filter(|e| matches!(e, Event::KeyPress(_)))
            .count(),
        1
    );

    // named keys and chords via key()
    p.key("Return", true).unwrap();
    p.key("Return", false).unwrap();
    assert_eq!(
        drain(&sink_conn)
            .into_iter()
            .filter(|e| matches!(e, Event::KeyPress(_)))
            .count(),
        1
    );
    assert!(p.key("definitely-not-a-key", true).is_err());

    // windows (no WM: falls back to viewable top-levels)
    let wins = p.list_windows().unwrap();
    assert!(
        wins.iter()
            .any(|w| w.rect.width == 640 && w.rect.height == 480)
    );

    // clipboard
    p.clipboard_set("veilrig ✓").unwrap();
    assert_eq!(p.clipboard_get().unwrap(), "veilrig ✓");

    // refuses non-http URLs
    assert!(p.open_url("file:///etc/passwd").is_err());
}

/// Press `keys` in order (down), then release them in reverse, like a person pressing a chord.
fn chord(p: &X11Platform, keys: &[&str]) {
    for k in keys {
        p.key(k, true).unwrap();
        std::thread::sleep(Duration::from_millis(40));
    }
    // Held long enough for the 15 ms poll to see it.
    std::thread::sleep(Duration::from_millis(120));
    for k in keys.iter().rev() {
        p.key(k, false).unwrap();
    }
    std::thread::sleep(Duration::from_millis(80));
}

fn wait_until(what: &str, mut f: impl FnMut() -> bool) {
    let end = std::time::Instant::now() + Duration::from_secs(5);
    while !f() {
        assert!(
            std::time::Instant::now() < end,
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn the_hotkey_fires_once_per_exact_press_on_real_x11() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use veilrig_platform::watch::{Chord, spawn_hotkey};
    let Some(server) = start(91) else {
        eprintln!("Xephyr not available; skipping");
        return;
    };
    let p = X11Platform::connect_display(Some(&server.display)).unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    let _watch = spawn_hotkey(
        Some(&server.display),
        Chord::parse("ctrl+alt+v").unwrap(),
        move || {
            h.fetch_add(1, Ordering::SeqCst);
        },
    )
    .unwrap();

    // The right chord: once.
    chord(&p, &["Control_L", "Alt_L", "v"]);
    wait_until("the first press", || hits.load(Ordering::SeqCst) >= 1);
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    // Holding it longer is still one press; a second press is a second hit.
    std::thread::sleep(Duration::from_millis(350)); // past the bounce guard
    chord(&p, &["Control_L", "Alt_L", "v"]);
    wait_until("the second press", || hits.load(Ordering::SeqCst) >= 2);
    assert_eq!(hits.load(Ordering::SeqCst), 2);

    // Not the chord: a missing modifier, an extra one, the key alone.
    std::thread::sleep(Duration::from_millis(350));
    chord(&p, &["Control_L", "v"]);
    chord(&p, &["Control_L", "Alt_L", "Shift_L", "v"]);
    chord(&p, &["v"]);
    chord(&p, &["Alt_L", "v"]);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(
        hits.load(Ordering::SeqCst),
        2,
        "only the exact chord counts"
    );
}

#[test]
fn a_hotkey_on_a_key_the_layout_lacks_is_an_error_not_a_silent_failure() {
    use veilrig_platform::watch::{Chord, spawn_hotkey};
    let Some(server) = start(90) else {
        eprintln!("Xephyr not available; skipping");
        return;
    };
    // F24 is a valid name but is normally not on the keyboard.
    let r = spawn_hotkey(
        Some(&server.display),
        Chord::parse("ctrl+f24").unwrap(),
        || {},
    );
    if let Err(e) = r {
        assert!(e.to_string().contains("layout"), "{e}");
    } // (a layout that does have F24 is also fine)
}

// ---- workspaces and window operations ----------------------------------------------------------

/// A stand-in window manager: it publishes the EWMH properties a real one does and receives the
/// requests sent to the root window.
struct FakeWm {
    c: RustConnection,
    root: u32,
    app: u32,
}

impl FakeWm {
    fn atom(&self, name: &str) -> u32 {
        self.c
            .intern_atom(false, name.as_bytes())
            .unwrap()
            .reply()
            .unwrap()
            .atom
    }

    fn set(&self, name: &str, ty: AtomEnum, value: u32) {
        let a = self.atom(name);
        self.c
            .change_property32(PropMode::REPLACE, self.root, a, ty, &[value])
            .unwrap();
        self.c.flush().unwrap();
        self.c.get_input_focus().unwrap().reply().unwrap();
    }

    /// The next request addressed to the window manager: (window, message name, data).
    fn next(&self) -> (u32, String, [u32; 5]) {
        let end = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(Some(Event::ClientMessage(m))) = self.c.poll_for_event() {
                let name =
                    String::from_utf8(self.c.get_atom_name(m.type_).unwrap().reply().unwrap().name)
                        .unwrap();
                return (m.window, name, m.data.as_data32());
            }
            assert!(
                std::time::Instant::now() < end,
                "no request reached the window manager"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn nothing_pending(&self) -> bool {
        std::thread::sleep(Duration::from_millis(150));
        matches!(self.c.poll_for_event(), Ok(None))
    }
}

fn fake_wm(display: &str) -> FakeWm {
    let (c, n) = RustConnection::connect(Some(display)).unwrap();
    let root = c.setup().roots[n].root;
    // Only a window manager may select this on the root window.
    c.change_window_attributes(
        root,
        &ChangeWindowAttributesAux::new().event_mask(EventMask::SUBSTRUCTURE_REDIRECT),
    )
    .unwrap();
    let app = c.generate_id().unwrap();
    c.create_window(
        0,
        app,
        root,
        0,
        0,
        100,
        100,
        0,
        WindowClass::INPUT_OUTPUT,
        0,
        &CreateWindowAux::new(),
    )
    .unwrap();
    c.flush().unwrap();
    c.get_input_focus().unwrap().reply().unwrap();
    FakeWm { c, root, app }
}

#[test]
fn workspace_and_window_requests_reach_the_window_manager() {
    use veilrig_core::action::WindowOp;
    let Some(server) = start(89) else {
        eprintln!("Xephyr not available; skipping");
        return;
    };
    let wm = fake_wm(&server.display);
    let p = X11Platform::connect_display(Some(&server.display)).unwrap();

    // No window manager has published its workspaces yet: a clear, specific error.
    let e = p.desktops().unwrap_err().to_string();
    assert!(e.contains("does not report its workspaces"), "{e}");

    wm.set("_NET_NUMBER_OF_DESKTOPS", AtomEnum::CARDINAL, 4);
    wm.set("_NET_CURRENT_DESKTOP", AtomEnum::CARDINAL, 1);
    wm.set("_NET_SHOWING_DESKTOP", AtomEnum::CARDINAL, 0);
    wm.set("_NET_ACTIVE_WINDOW", AtomEnum::WINDOW, wm.app);
    let d = p.desktops().unwrap();
    assert_eq!((d.current, d.count), (1, 4));

    // Switching: a _NET_CURRENT_DESKTOP request for the right (0-based) workspace.
    p.switch_desktop(3).unwrap();
    let (win, name, data) = wm.next();
    assert_eq!(
        (win, name.as_str(), data[0]),
        (wm.root, "_NET_CURRENT_DESKTOP", 3)
    );
    // The window manager obeys; Veilrig sees the new workspace.
    wm.set("_NET_CURRENT_DESKTOP", AtomEnum::CARDINAL, 3);
    assert_eq!(p.desktops().unwrap().current, 3);
    // A workspace that does not exist is refused without bothering the window manager.
    assert!(p.switch_desktop(4).is_err());
    assert!(wm.nothing_pending());

    // Window operations act on the *active* window.
    let max_v = wm.atom("_NET_WM_STATE_MAXIMIZED_VERT");
    let max_h = wm.atom("_NET_WM_STATE_MAXIMIZED_HORZ");
    let full = wm.atom("_NET_WM_STATE_FULLSCREEN");

    p.window_op(WindowOp::Minimize).unwrap();
    let (win, name, data) = wm.next();
    assert_eq!(
        (win, name.as_str(), data[0]),
        (wm.app, "WM_CHANGE_STATE", 3)
    );

    p.window_op(WindowOp::Maximize).unwrap();
    let (win, name, data) = wm.next();
    assert_eq!((win, name.as_str()), (wm.app, "_NET_WM_STATE"));
    assert_eq!(&data[..3], &[1, max_v, max_h], "add maximized");

    p.window_op(WindowOp::Fullscreen).unwrap();
    let (_, _, data) = wm.next();
    assert_eq!(&data[..3], &[1, full, 0], "add fullscreen");
    p.window_op(WindowOp::ExitFullscreen).unwrap();
    let (_, _, data) = wm.next();
    assert_eq!(&data[..3], &[0, full, 0], "remove fullscreen");

    p.window_op(WindowOp::Restore).unwrap();
    let (_, _, a) = wm.next();
    let (_, _, b) = wm.next();
    assert_eq!(&a[..3], &[0, max_v, max_h], "remove maximized");
    assert_eq!(&b[..3], &[0, full, 0], "and fullscreen");

    p.window_op(WindowOp::Close).unwrap();
    let (win, name, _) = wm.next();
    assert_eq!((win, name.as_str()), (wm.app, "_NET_CLOSE_WINDOW"));

    // Show desktop toggles: on, and once the window manager reports it, off again.
    p.window_op(WindowOp::ShowDesktop).unwrap();
    let (win, name, data) = wm.next();
    assert_eq!(
        (win, name.as_str(), data[0]),
        (wm.root, "_NET_SHOWING_DESKTOP", 1)
    );
    wm.set("_NET_SHOWING_DESKTOP", AtomEnum::CARDINAL, 1);
    p.window_op(WindowOp::ShowDesktop).unwrap();
    let (_, _, data) = wm.next();
    assert_eq!(data[0], 0, "second time brings the windows back");

    // Focus by name is the executor's job; asking the platform directly is an error.
    assert!(p.window_op(WindowOp::Focus).is_err());
}

#[test]
fn window_operations_without_an_active_window_say_so() {
    use veilrig_core::action::WindowOp;
    let Some(server) = start(88) else {
        eprintln!("Xephyr not available; skipping");
        return;
    };
    let wm = fake_wm(&server.display);
    let p = X11Platform::connect_display(Some(&server.display)).unwrap();
    let e = p.window_op(WindowOp::Maximize).unwrap_err().to_string();
    assert!(e.contains("no active window"), "{e}");
    assert!(wm.nothing_pending(), "nothing was sent");
}

#[test]
fn a_background_click_reaches_the_window_under_the_point_and_leaves_the_pointer_alone() {
    let Some(server) = start(73) else {
        eprintln!("Xephyr not available; skipping");
        return;
    };
    let p = X11Platform::connect_display(Some(&server.display)).unwrap();
    let (c, win) = sink(&server.display);

    // The person's pointer is somewhere else entirely.
    p.mouse_move(Point::new(500, 400)).unwrap();
    drain(&c);

    assert!(
        p.background_click(Point::new(120, 90), MouseButton::Left, 2)
            .unwrap()
    );
    let events = drain(&c);
    let presses: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            Event::ButtonPress(b) if b.event == win => Some((b.detail, b.event_x, b.event_y)),
            _ => None,
        })
        .collect();
    assert_eq!(presses, vec![(1, 120, 90), (1, 120, 90)], "{events:?}");
    let releases = events
        .iter()
        .filter(|e| matches!(e, Event::ButtonRelease(b) if b.event == win))
        .count();
    assert_eq!(releases, 2);
    assert_eq!(
        p.cursor_position().unwrap(),
        Point::new(500, 400),
        "the real pointer must not move"
    );
}

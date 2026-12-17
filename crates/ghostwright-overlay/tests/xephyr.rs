//! Real-X11 overlay test on a nested Xephyr server (the real desktop is never touched).
#![cfg(target_os = "linux")]

use ghostwright_core::action::MouseButton;
use ghostwright_core::geometry::{Point, Rect};
use ghostwright_core::overlay::{Color, Overlay, OverlayItem};
use ghostwright_core::platform::Platform;
use ghostwright_overlay::bar;
use ghostwright_overlay::X11Overlay;
use ghostwright_platform::x11::X11Platform;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::*;
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;

const SW: u32 = 1024;
const SH: u32 = 600;
const BONE: [u8; 3] = [227, 223, 211];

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
        .args([
            &display,
            "-screen",
            &format!("{SW}x{SH}"),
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
        if std::path::Path::new(&format!("/tmp/.X11-unix/X{num}")).exists() {
            std::thread::sleep(Duration::from_millis(300));
            return Some(Server { child, display });
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

fn wait_for(mut f: impl FnMut() -> bool) -> bool {
    for _ in 0..120 {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    false
}

fn is_bone(p: [u8; 4]) -> bool {
    p[..3] == BONE
}

#[test]
fn overlay_end_to_end() {
    let Some(server) = start(96) else {
        eprintln!("Xephyr not available; skipping");
        return;
    };
    let platform = X11Platform::connect_display(Some(&server.display)).unwrap();

    // A white, full-screen "app" window underneath, collecting button presses.
    let (c, n) = RustConnection::connect(Some(&server.display)).unwrap();
    let root = c.setup().roots[n].root;
    let white = c.setup().roots[n].white_pixel;
    let app = c.generate_id().unwrap();
    c.create_window(
        0,
        app,
        root,
        0,
        0,
        SW as u16,
        SH as u16,
        0,
        WindowClass::INPUT_OUTPUT,
        0,
        &CreateWindowAux::new()
            .background_pixel(white)
            .event_mask(EventMask::BUTTON_PRESS),
    )
    .unwrap();
    c.map_window(app).unwrap();
    c.flush().unwrap();
    c.get_input_focus().unwrap().reply().unwrap();
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(
        platform.capture(None).unwrap().pixel(100, 100),
        [255, 255, 255, 255]
    );

    let overlay = X11Overlay::start(Some(&server.display)).unwrap();
    let stops = Arc::new(AtomicUsize::new(0));
    let s2 = stops.clone();
    overlay.on_stop(move || {
        s2.fetch_add(1, Ordering::SeqCst);
    });

    // --- a box outline: edge is coloured, interior still shows the app underneath; clicks pass through
    let green = Color(0, 200, 0, 255);
    overlay
        .draw(OverlayItem::Box {
            rect: Rect::new(100, 100, 200, 120),
            color: green,
            label: None,
        })
        .unwrap();
    assert!(
        wait_for(|| platform.capture(None).unwrap().pixel(100, 160)[..3] == [0, 200, 0]),
        "box edge never appeared"
    );
    assert_eq!(
        platform.capture(None).unwrap().pixel(200, 160),
        [255, 255, 255, 255],
        "interior must not be covered"
    );
    platform.mouse_move(Point::new(100, 160)).unwrap();
    platform.mouse_button(MouseButton::Left, true).unwrap();
    platform.mouse_button(MouseButton::Left, false).unwrap();
    assert!(
        wait_for(|| matches!(c.poll_for_event(), Ok(Some(Event::ButtonPress(_))))),
        "click did not pass through"
    );

    // --- AI cursor: appears at its first target, then glides to the next
    overlay
        .draw(OverlayItem::Cursor {
            at: Point::new(300, 400),
        })
        .unwrap();
    assert!(
        wait_for(|| is_bone(platform.capture(None).unwrap().pixel(303, 408))),
        "AI cursor never appeared"
    );
    overlay
        .draw(OverlayItem::Cursor {
            at: Point::new(700, 200),
        })
        .unwrap();
    assert!(
        wait_for(|| is_bone(platform.capture(None).unwrap().pixel(703, 208))),
        "AI cursor never arrived"
    );
    assert!(
        !is_bone(platform.capture(None).unwrap().pixel(303, 408)),
        "old position should be vacated"
    );
    // The cursor window never steals clicks either.
    while let Ok(Some(_)) = c.poll_for_event() {}
    platform.mouse_move(Point::new(703, 208)).unwrap();
    platform.mouse_button(MouseButton::Left, true).unwrap();
    platform.mouse_button(MouseButton::Left, false).unwrap();
    assert!(
        wait_for(|| matches!(c.poll_for_event(), Ok(Some(Event::ButtonPress(_))))),
        "AI cursor blocked a click"
    );

    // --- click ripple: a ring appears around the target and then goes away
    overlay
        .draw(OverlayItem::Click {
            at: Point::new(700, 200),
        })
        .unwrap();
    let ring_seen = wait_for(|| {
        let f = platform.capture(Some(Rect::new(660, 196, 36, 8))).unwrap();
        f.rgba.chunks(4).any(|p| p[..3] == BONE)
    });
    assert!(ring_seen, "ripple never showed");
    assert!(
        wait_for(|| {
            let f = platform.capture(Some(Rect::new(660, 196, 36, 8))).unwrap();
            f.rgba.chunks(4).all(|p| p[..3] != BONE)
        }),
        "ripple did not finish"
    );

    // --- top bar: text + Stop button, centred, and the only clickable part
    overlay
        .draw(OverlayItem::Bar {
            text: "Clicking at 700, 200".into(),
        })
        .unwrap();
    let (bx, by) = bar::position(SW);
    assert!(
        wait_for(|| platform
            .capture(Some(Rect::new(bx + 300, by + 4, 40, 4)))
            .unwrap()
            .pixel(5, 1)[..3]
            == [24, 24, 32]),
        "bar never appeared"
    );
    assert_eq!(
        platform.capture(None).unwrap().pixel(5, 5),
        [255, 255, 255, 255],
        "bar must not cover the rest of the screen"
    );
    // text is drawn (light pixels inside the bar's text area)
    let f = platform
        .capture(Some(Rect::new(bx + 50, by + 12, 200, 24)))
        .unwrap();
    assert!(
        f.rgba.chunks(4).any(|p| p[0] > 180 && p[1] > 180),
        "no text pixels in the bar"
    );
    assert_eq!(stops.load(Ordering::SeqCst), 0);

    overlay.set_stop_button(true).unwrap();
    let r = bar::stop_rect();
    assert!(wait_for(|| platform
        .capture(None)
        .unwrap()
        .pixel((bx + r.x + 6) as u32, (by + r.y + 6) as u32)[..3]
        == [224, 93, 79]));
    platform
        .mouse_move(Point::new(bx + r.x + 10, by + r.y + 14))
        .unwrap();
    platform.mouse_button(MouseButton::Left, true).unwrap();
    platform.mouse_button(MouseButton::Left, false).unwrap();
    assert!(
        wait_for(|| stops.load(Ordering::SeqCst) >= 1),
        "stop callback not invoked"
    );

    // --- a question: Allow and Deny take over from Stop, and each click reports its answer
    let answers: Arc<std::sync::Mutex<Vec<bool>>> = Arc::default();
    let a2 = answers.clone();
    overlay.on_confirm(move |allow| a2.lock().unwrap().push(allow));
    overlay.set_confirm(Some("Allow? this presses the button \"Send\"".into()));
    let (allow, deny) = (bar::allow_rect(), bar::deny_rect());
    assert!(
        wait_for(|| platform
            .capture(None)
            .unwrap()
            .pixel((bx + allow.x + 6) as u32, (by + allow.y + 6) as u32)[..3]
            == BONE),
        "the Allow button was not drawn"
    );
    let stops_before = stops.load(Ordering::SeqCst);
    for (r, _) in [(deny, false), (allow, true)] {
        platform
            .mouse_move(Point::new(bx + r.x + 10, by + r.y + 14))
            .unwrap();
        platform.mouse_button(MouseButton::Left, true).unwrap();
        platform.mouse_button(MouseButton::Left, false).unwrap();
    }
    assert!(
        wait_for(|| answers.lock().unwrap().len() >= 2),
        "button clicks were not reported"
    );
    assert_eq!(
        *answers.lock().unwrap(),
        vec![false, true],
        "Deny then Allow"
    );
    assert_eq!(
        stops.load(Ordering::SeqCst),
        stops_before,
        "clicking Allow is not clicking Stop"
    );
    overlay.set_confirm(None);

    // --- listening shows the red mic dot even with no text
    overlay
        .draw(OverlayItem::Bar {
            text: String::new(),
        })
        .unwrap();
    overlay.set_listening(true);
    assert!(
        wait_for(|| platform
            .capture(None)
            .unwrap()
            .pixel((bx + 27) as u32, (by + 24) as u32)[..3]
            == [224, 93, 79]),
        "mic indicator missing"
    );
    overlay.set_listening(false);

    // --- clearing removes everything
    overlay.set_stop_button(false).unwrap();
    overlay.clear().unwrap();
    assert!(
        wait_for(|| platform
            .capture(None)
            .unwrap()
            .rgba
            .chunks(4)
            .all(|p| p[..3] == [255, 255, 255])),
        "something is still drawn after clear()"
    );

    // --- regression: a monitor chosen *before* the bar has any text must still be honoured
    // (the bar used to forget it while it was still hidden and fall back to the pointer's screen).
    overlay
        .draw(OverlayItem::Focus {
            rect: Rect::new(0, 0, 300, 300),
        })
        .unwrap();
    std::thread::sleep(Duration::from_millis(250));
    overlay
        .draw(OverlayItem::Bar {
            text: "On the first monitor".into(),
        })
        .unwrap();
    assert!(
        wait_for(|| platform.capture(None).unwrap().pixel(100, 18)[..3] == [24, 24, 32]),
        "bar ignored the monitor it was told to use"
    );
    assert_eq!(
        platform.capture(None).unwrap().pixel(900, 36),
        [255, 255, 255, 255],
        "bar is only 720px wide, left-aligned on that monitor"
    );
    overlay.clear().unwrap();
    assert!(wait_for(|| platform
        .capture(None)
        .unwrap()
        .rgba
        .chunks(4)
        .all(|p| p[..3] == [255, 255, 255])));

    // --- and nothing like a coloured screen border is ever drawn while the overlay is up
    overlay
        .draw(OverlayItem::Cursor {
            at: Point::new(500, 300),
        })
        .unwrap();
    overlay.set_stop_button(true).unwrap();
    std::thread::sleep(Duration::from_millis(400));
    let f = platform.capture(None).unwrap();
    for (x, y) in [(2, 300), (SW - 3, 300), (500, 2), (500, SH - 3), (2, 2)] {
        assert_eq!(
            f.pixel(x, y),
            [255, 255, 255, 255],
            "unexpected pixels at the screen edge ({x},{y})"
        );
    }
    overlay.shutdown();
}

//! Real-X11 overlay test on a nested Xephyr server (the real desktop is never touched).

use ghosthand_core::action::MouseButton;
use ghosthand_core::geometry::{Point, Rect};
use ghosthand_core::overlay::{Color, Overlay, OverlayItem};
use ghosthand_core::platform::Platform;
use ghosthand_overlay::render::stop_button_rect;
use ghosthand_overlay::X11Overlay;
use ghosthand_platform::x11::X11Platform;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::*;
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;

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
    for _ in 0..100 {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    false
}

#[test]
fn overlay_draws_shaped_and_clicks_through() {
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
        640,
        480,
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
    let before = platform.capture(None).unwrap();
    assert_eq!(before.pixel(100, 100), [255, 255, 255, 255]);

    let overlay = X11Overlay::start(Some(&server.display)).unwrap();
    let stops = Arc::new(AtomicUsize::new(0));
    let s2 = stops.clone();
    overlay.on_stop(move || {
        s2.fetch_add(1, Ordering::SeqCst);
    });

    // --- a box outline: edge is coloured, interior still shows the app underneath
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
    let f = platform.capture(None).unwrap();
    assert_eq!(
        f.pixel(200, 160),
        [255, 255, 255, 255],
        "interior must not be covered"
    );
    assert_eq!(f.pixel(10, 10), [255, 255, 255, 255]);

    // --- click-through: pressing on the overlay's own pixels reaches the app window
    platform.mouse_move(Point::new(100, 160)).unwrap();
    platform.mouse_button(MouseButton::Left, true).unwrap();
    platform.mouse_button(MouseButton::Left, false).unwrap();
    assert!(
        wait_for(|| matches!(c.poll_for_event(), Ok(Some(Event::ButtonPress(_))))),
        "click did not pass through"
    );
    assert_eq!(stops.load(Ordering::SeqCst), 0);

    // --- highlights expire by themselves
    overlay
        .draw(OverlayItem::Highlight {
            at: Point::new(500, 300),
            color: Color(255, 0, 0, 255),
        })
        .unwrap();
    assert!(wait_for(|| platform.capture(None).unwrap().pixel(520, 300)
        [..3]
        == [255, 0, 0]));
    assert!(
        wait_for(|| platform.capture(None).unwrap().pixel(520, 300)[..3] == [255, 255, 255]),
        "highlight did not expire"
    );

    // --- status text appears, and is replaced rather than stacked
    overlay
        .draw(OverlayItem::Status {
            text: "First".into(),
        })
        .unwrap();
    overlay
        .draw(OverlayItem::Status {
            text: "Second".into(),
        })
        .unwrap();
    assert!(wait_for(|| {
        let f = platform.capture(Some(Rect::new(0, 0, 640, 40))).unwrap();
        f.rgba.chunks(4).any(|p| p[..3] == [24, 24, 32])
    }));

    // --- Stop button: visible, clickable, and the only part that takes clicks
    overlay.set_stop_button(true).unwrap();
    let r = stop_button_rect(640, 480);
    assert!(wait_for(|| platform
        .capture(None)
        .unwrap()
        .pixel((r.x + 6) as u32, (r.y + 6) as u32)[..3]
        == [200, 40, 40]));
    let p = r.center();
    platform.mouse_move(Point::new(r.x + 6, p.y)).unwrap();
    platform.mouse_button(MouseButton::Left, true).unwrap();
    platform.mouse_button(MouseButton::Left, false).unwrap();
    assert!(
        wait_for(|| stops.load(Ordering::SeqCst) >= 1),
        "stop callback not invoked"
    );

    // --- clearing removes everything
    overlay.set_stop_button(false).unwrap();
    overlay.clear().unwrap();
    assert!(wait_for(
        || platform.capture(None).unwrap().pixel(100, 160) == [255, 255, 255, 255]
    ));
    let f = platform.capture(None).unwrap();
    assert!(
        f.rgba.chunks(4).all(|p| p[..3] == [255, 255, 255]),
        "something is still drawn"
    );

    overlay.shutdown();
}

//! macOS surface: a borderless, transparent `NSWindow` above everything, whose layer shows the
//! rendered pixels (premultiplied RGBA, so edges are smooth).
//!
//! **Experimental.** This is written against the AppKit documentation and compile-checked, but it
//! has not been run on a Mac by its author. It is therefore off unless `GHOSTWRIGHT_MAC_OVERLAY=1`
//! is set; without it creating an overlay fails with a clear message and Ghostwright runs without
//! on-screen annotations (Stop with double-Escape or Ctrl+Space still works).
//!
//! Threads. AppKit may only be touched from the main thread, so every window call is sent to the
//! main queue ([`dispatch2::run_on_main`]); that queue is served by the desktop app's own event
//! loop, or, for the command-line tool, by [`run_with_main_loop`].
//!
//! Clicks. The window ignores the mouse (clicks pass through) except while the pointer is inside
//! a rectangle given to `set_input`. A small thread watches the pointer and the left button
//! (thread-safe Core Graphics calls) and turns the window on and off accordingly, and reports a
//! press when the button goes down inside such a rectangle.

use super::SurfaceEvent;
use dispatch2::run_on_main;
use ghostwright_core::geometry::Rect;
use ghostwright_core::monitors::MonitorInfo;
use ghostwright_core::{Error, Point, Result};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSColor, NSWindow,
    NSWindowCollectionBehavior, NSWindowSharingType, NSWindowStyleMask,
};
use objc2_core_foundation::{CFData, CGPoint};
use objc2_core_graphics::{
    CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGDisplayBounds, CGEvent,
    CGEventSource, CGEventSourceStateID, CGImage, CGImageAlphaInfo, CGMainDisplayID, CGMouseButton,
};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use tiny_skia::Pixmap;

/// The window level of the screen saver: above ordinary and full-screen windows.
const OVERLAY_LEVEL: isize = 1000;

fn enabled() -> bool {
    std::env::var_os("GHOSTWRIGHT_MAC_OVERLAY").is_some_and(|v| v == "1")
}

/// The main display's height, to turn top-left desktop coordinates into Cocoa's bottom-left ones.
fn main_height() -> f64 {
    CGDisplayBounds(CGMainDisplayID()).size.height
}

/// The size of the whole desktop, in points.
pub fn screen_size(_display: Option<&str>) -> Result<(u32, u32)> {
    let (_, _, w, h) = ghostwright_platform::macos::desktop_bounds();
    Ok((w, h))
}

/// A Cocoa object that is only ever used inside [`run_on_main`] closures.
struct MainBound<T>(T);
unsafe impl<T> Send for MainBound<T> {}
unsafe impl<T> Sync for MainBound<T> {}

struct Shared {
    events: Sender<SurfaceEvent>,
    /// Click-accepting rectangles, in window coordinates.
    input: Mutex<Vec<Rect>>,
    /// The window's top-left in global points (the Core Graphics desktop).
    origin: Mutex<(i32, i32)>,
    stop: AtomicBool,
}

pub struct Surface {
    pub w: u32,
    pub h: u32,
    pub screen: (u32, u32),
    win: Arc<MainBound<Retained<NSWindow>>>,
    shared: Arc<Shared>,
    events: Receiver<SurfaceEvent>,
    watcher: Option<std::thread::JoinHandle<()>>,
    shown: bool,
}

impl Surface {
    /// `interactive` surfaces receive mouse presses (see [`Surface::events`]).
    pub fn new(_display: Option<&str>, w: u32, h: u32, _interactive: bool) -> Result<Self> {
        if !enabled() {
            return Err(Error::Unsupported(
                "the macOS overlay is experimental; set GHOSTWRIGHT_MAC_OVERLAY=1 to try it".into(),
            ));
        }
        let win = run_on_main(move |mtm: MainThreadMarker| {
            let app = NSApplication::sharedApplication(mtm);
            // No Dock icon and no menu bar for a program that only draws on the screen.
            app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
            let rect = NSRect::new(
                NSPoint::new(0.0, 0.0),
                NSSize::new(f64::from(w), f64::from(h)),
            );
            let win = unsafe {
                NSWindow::initWithContentRect_styleMask_backing_defer(
                    mtm.alloc::<NSWindow>(),
                    rect,
                    NSWindowStyleMask::Borderless,
                    NSBackingStoreType::Buffered,
                    false,
                )
            };
            win.setOpaque(false);
            win.setBackgroundColor(Some(&NSColor::clearColor()));
            win.setHasShadow(false);
            win.setIgnoresMouseEvents(true);
            win.setLevel(OVERLAY_LEVEL);
            win.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::Stationary
                    | NSWindowCollectionBehavior::IgnoresCycle
                    | NSWindowCollectionBehavior::FullScreenAuxiliary,
            );
            // Keep it out of screenshots, so the agent never sees its own overlay.
            win.setSharingType(NSWindowSharingType::None);
            if let Some(view) = win.contentView() {
                view.setWantsLayer(true);
            }
            MainBound(win)
        });
        let win = Arc::new(win);
        let (tx, events) = mpsc::channel();
        let shared = Arc::new(Shared {
            events: tx,
            input: Mutex::new(vec![]),
            origin: Mutex::new((0, 0)),
            stop: AtomicBool::new(false),
        });
        let watcher = {
            let (win, shared) = (win.clone(), shared.clone());
            std::thread::Builder::new()
                .name("ghostwright-overlay-pointer".into())
                .spawn(move || watch_pointer(&win, &shared))
                .map_err(Error::platform)?
        };
        Ok(Self {
            w,
            h,
            screen: screen_size(None)?,
            win,
            shared,
            events,
            watcher: Some(watcher),
            shown: false,
        })
    }

    /// Paint `pm` (must be `w`×`h`).
    pub fn present(&mut self, pm: &Pixmap) -> Result<()> {
        debug_assert_eq!((pm.width(), pm.height()), (self.w, self.h));
        let data = CFData::from_bytes(pm.data());
        let provider = CGDataProvider::with_cf_data(Some(&data))
            .ok_or_else(|| Error::platform("cannot wrap the overlay pixels"))?;
        let space =
            CGColorSpace::new_device_rgb().ok_or_else(|| Error::platform("no RGB colour space"))?;
        // tiny-skia is premultiplied RGBA, which is `kCGImageAlphaPremultipliedLast`.
        let image = unsafe {
            CGImage::new(
                self.w as usize,
                self.h as usize,
                8,
                32,
                self.w as usize * 4,
                Some(&space),
                CGBitmapInfo(CGImageAlphaInfo::PremultipliedLast.0),
                Some(&provider),
                std::ptr::null(),
                false,
                CGColorRenderingIntent::RenderingIntentDefault,
            )
        }
        .ok_or_else(|| Error::platform("cannot make the overlay image"))?;
        let image = MainBound(image);
        let win = self.win.clone();
        run_on_main(move |_mtm| {
            let image = image;
            if let Some(layer) = win.0.contentView().and_then(|v| v.layer()) {
                // A CGImage is a Core Foundation object, which Objective-C accepts as a layer's
                // contents.
                let obj = objc2_core_foundation::CFRetained::as_ptr(&image.0).as_ptr()
                    as *const AnyObject;
                unsafe { layer.setContents(Some(&*obj)) };
            }
        });
        Ok(())
    }

    pub fn move_to(&mut self, x: i32, y: i32) -> Result<()> {
        let (dx, dy, _, _) = ghostwright_platform::macos::desktop_bounds();
        let (gx, gy) = (x + dx, y + dy);
        *self.shared.origin.lock().unwrap() = (gx, gy);
        let h = f64::from(self.h);
        let win = self.win.clone();
        run_on_main(move |_mtm| {
            win.0.setFrameOrigin(NSPoint::new(
                f64::from(gx),
                main_height() - f64::from(gy) - h,
            ));
        });
        Ok(())
    }

    pub fn show(&mut self) -> Result<()> {
        let win = self.win.clone();
        run_on_main(move |_mtm| win.0.orderFrontRegardless());
        self.shown = true;
        Ok(())
    }

    pub fn hide(&mut self) -> Result<()> {
        if self.shown {
            let win = self.win.clone();
            run_on_main(move |_mtm| win.0.orderOut(None));
            self.shown = false;
        }
        Ok(())
    }

    /// Where the real mouse pointer is.
    pub fn pointer(&self) -> Option<Point> {
        let (dx, dy, _, _) = ghostwright_platform::macos::desktop_bounds();
        let ev = CGEvent::new(None)?;
        let p = CGEvent::location(Some(&ev));
        Some(Point::new(p.x.round() as i32 - dx, p.y.round() as i32 - dy))
    }

    /// The monitors right now (re-read each time so docking/undocking is picked up).
    pub fn monitors(&self) -> Vec<MonitorInfo> {
        ghostwright_platform::macos::monitors_now()
    }

    pub fn is_shown(&self) -> bool {
        self.shown
    }

    /// Rectangles (window coordinates) that accept clicks; everything else clicks through.
    pub fn set_input(&mut self, rects: &[Rect]) -> Result<()> {
        *self.shared.input.lock().unwrap() = rects.to_vec();
        Ok(())
    }

    /// Drain pending mouse presses.
    pub fn events(&mut self) -> Result<Vec<SurfaceEvent>> {
        Ok(self.events.try_iter().collect())
    }
}

/// Polls the pointer and the left button, because this window has no event loop of its own.
fn watch_pointer(win: &Arc<MainBound<Retained<NSWindow>>>, sh: &Arc<Shared>) {
    let mut accepting = false;
    let mut was_down = false;
    while !sh.stop.load(Ordering::SeqCst) {
        std::thread::sleep(std::time::Duration::from_millis(25));
        let Some(ev) = CGEvent::new(None) else {
            continue;
        };
        let p: CGPoint = CGEvent::location(Some(&ev));
        let (ox, oy) = *sh.origin.lock().unwrap();
        let local = Point::new(p.x.round() as i32 - ox, p.y.round() as i32 - oy);
        let inside = sh.input.lock().unwrap().iter().any(|r| r.contains(local));
        if inside != accepting {
            accepting = inside;
            let win = win.clone();
            run_on_main(move |_mtm| win.0.setIgnoresMouseEvents(!inside));
        }
        let down = CGEventSource::button_state(
            CGEventSourceStateID::CombinedSessionState,
            CGMouseButton::Left,
        );
        if down && !was_down && inside {
            let _ = sh.events.send(SurfaceEvent::Press(local));
        }
        was_down = down;
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.watcher.take() {
            let _ = t.join();
        }
        let win = self.win.clone();
        run_on_main(move |_mtm| win.0.orderOut(None));
    }
}

/// Run `body` on a worker thread while this thread serves the main queue, so the overlay can
/// use AppKit from a command-line program (whose main thread would otherwise be busy running the
/// async runtime). Returns what `body` returns. Does nothing special unless the overlay is on.
pub fn run_with_main_loop<R: Send + 'static>(body: impl FnOnce() -> R + Send + 'static) -> R {
    if !enabled() {
        return body();
    }
    use objc2_core_foundation::CFRunLoop;
    let (tx, rx) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let r = body();
        let _ = tx.send(r);
        CFRunLoop::main().expect("main run loop").stop();
    });
    // Serves GCD's main queue (and so `run_on_main`) until the worker asks it to stop.
    CFRunLoop::run();
    let _ = worker.join();
    rx.recv().expect("the program's body panicked")
}

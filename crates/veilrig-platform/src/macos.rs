//! macOS backend: input with Core Graphics events, windows with the window server's list and the
//! Accessibility API, screenshots with the system `screencapture` tool.
//!
//! Coordinates. Veilrig's desktop uses the unit macOS itself uses for the pointer, windows and
//! `CGEvent`: **points**, with the origin at the top-left of the bounding box of all displays.
//! On a Retina screen that is half the physical pixel count in each direction, so screenshots are
//! scaled down to points; the model gets a picture whose coordinates are exactly the ones it
//! should click.
//!
//! Permissions. macOS asks the user for *Screen Recording* (to see other apps' windows) and
//! *Accessibility* (to send clicks and keys and to manage windows). Both are checked up front and
//! a missing one is reported with where to grant it, instead of failing silently.
//!
//! Nothing here goes through a shell: the programs that are started (`screencapture`, `open`)
//! get their arguments as separate strings.

use crate::keys::{keysym_for_name, mac_keycodes_for_keysym};
use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication, NSWorkspace};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType, CGPoint,
};
use objc2_core_graphics::{
    CGDisplayBounds, CGEvent, CGEventField, CGEventFlags, CGEventTapLocation, CGEventType,
    CGGetActiveDisplayList, CGMainDisplayID, CGMouseButton, CGScrollEventUnit,
    CGWindowListCopyWindowInfo, CGWindowListOption,
};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use veilrig_core::action::{MouseButton, WindowOp};
use veilrig_core::frame::Frame;
use veilrig_core::geometry::{Point, Rect, ScreenInfo};
use veilrig_core::monitors::{self, MonitorInfo};
use veilrig_core::platform::{Platform, WindowInfo};
use veilrig_core::{Error, Result};

// Permission and Accessibility entry points that the generated bindings do not cover.
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXUIElementCreateApplication(pid: i32) -> *mut core::ffi::c_void;
    fn AXUIElementCopyAttributeValue(
        element: *mut core::ffi::c_void,
        attribute: *const CFString,
        value: *mut *mut core::ffi::c_void,
    ) -> i32;
    fn AXUIElementSetAttributeValue(
        element: *mut core::ffi::c_void,
        attribute: *const CFString,
        value: *const core::ffi::c_void,
    ) -> i32;
    fn AXUIElementPerformAction(element: *mut core::ffi::c_void, action: *const CFString) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: *const core::ffi::c_void);
}

/// Is Screen Recording allowed for this program?
pub fn screen_recording_allowed() -> bool {
    unsafe { CGPreflightScreenCaptureAccess() }
}

/// Is Accessibility (sending input, managing windows) allowed for this program?
pub fn accessibility_allowed() -> bool {
    unsafe { AXIsProcessTrusted() }
}

fn cg_err(e: impl std::fmt::Display) -> Error {
    Error::platform(e)
}

const SCREEN_RECORDING_HELP: &str = "Veilrig needs Screen Recording permission: open System Settings > Privacy & Security > Screen & System Audio Recording, switch Veilrig (or your terminal) on, then restart it";
const ACCESSIBILITY_HELP: &str = "Veilrig needs Accessibility permission to click and type: open System Settings > Privacy & Security > Accessibility, switch Veilrig (or your terminal) on, then restart it";

/// Modifier flag bits of `CGEventFlags`.
const FLAG_SHIFT: u64 = 0x0002_0000;
const FLAG_CONTROL: u64 = 0x0004_0000;
const FLAG_OPTION: u64 = 0x0008_0000;
const FLAG_COMMAND: u64 = 0x0010_0000;

fn modifier_flag(keycode: u16) -> Option<u64> {
    match keycode {
        56 | 60 => Some(FLAG_SHIFT),
        59 | 62 => Some(FLAG_CONTROL),
        58 | 61 => Some(FLAG_OPTION),
        55 | 54 => Some(FLAG_COMMAND),
        _ => None,
    }
}

#[derive(Default)]
struct Input {
    /// Modifier flags held through `key`.
    flags: u64,
    /// Which mouse buttons are down, so moves become drags.
    down: [bool; 3],
    /// The previous press, for the click count that makes a double click.
    last_click: Option<(Instant, MouseButton, i64)>,
}

pub struct MacPlatform {
    input: Mutex<Input>,
    clipboard: Mutex<Option<arboard::Clipboard>>,
}

impl MacPlatform {
    pub fn connect() -> Result<Self> {
        if !accessibility_allowed() {
            // Ask once: this shows the system dialog that leads to the right settings pane.
            tracing::warn!("{ACCESSIBILITY_HELP}");
        }
        if !screen_recording_allowed() {
            unsafe {
                let _ = CGRequestScreenCaptureAccess();
            }
            tracing::warn!("{SCREEN_RECORDING_HELP}");
        }
        Ok(Self {
            input: Mutex::new(Input::default()),
            clipboard: Mutex::new(None),
        })
    }

    fn require_accessibility() -> Result<()> {
        if accessibility_allowed() {
            Ok(())
        } else {
            Err(Error::Unsupported(ACCESSIBILITY_HELP.into()))
        }
    }

    /// The bounding box of all displays, in points: where the desktop's (0,0) sits.
    fn desktop() -> Rect {
        let m = display_rects();
        if m.is_empty() {
            return Rect::new(0, 0, 1, 1);
        }
        monitors::bounding(
            &m.iter()
                .enumerate()
                .map(|(i, r)| MonitorInfo {
                    index: i,
                    name: String::new(),
                    rect: *r,
                    primary: i == 0,
                })
                .collect::<Vec<_>>(),
        )
    }

    fn to_global(p: Point) -> CGPoint {
        let d = Self::desktop();
        CGPoint {
            x: f64::from(p.x + d.x),
            y: f64::from(p.y + d.y),
        }
    }

    fn post(event: Option<CFRetained<CGEvent>>) -> Result<()> {
        let ev = event.ok_or_else(|| Error::platform("could not create an input event"))?;
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&ev));
        Ok(())
    }

    fn key_event(&self, keycode: u16, down: bool) -> Result<()> {
        Self::require_accessibility()?;
        let mut st = self.input.lock().unwrap();
        if let Some(flag) = modifier_flag(keycode) {
            if down {
                st.flags |= flag;
            } else {
                st.flags &= !flag;
            }
        }
        let ev = CGEvent::new_keyboard_event(None, keycode, down)
            .ok_or_else(|| Error::platform("could not create a key event"))?;
        CGEvent::set_flags(Some(&ev), CGEventFlags(st.flags));
        Self::post(Some(ev))
    }

    /// Type one character through its Unicode value, whatever the keyboard layout is.
    fn type_unicode(&self, c: char) -> Result<()> {
        let mut units = [0u16; 2];
        let units = c.encode_utf16(&mut units);
        for down in [true, false] {
            let ev = CGEvent::new_keyboard_event(None, 0, down)
                .ok_or_else(|| Error::platform("could not create a key event"))?;
            unsafe {
                CGEvent::keyboard_set_unicode_string(Some(&ev), units.len() as u64, units.as_ptr());
            }
            // The text must not pick up Shift/Command that happen to be held.
            CGEvent::set_flags(Some(&ev), CGEventFlags(0));
            Self::post(Some(ev))?;
        }
        Ok(())
    }

    fn run_screencapture(rect: Rect) -> Result<Vec<u8>> {
        let out = std::env::temp_dir().join(format!("veilrig-cap-{}.png", uuid_like()));
        let region = format!("{},{},{},{}", rect.x, rect.y, rect.width, rect.height);
        let status = Command::new("/usr/sbin/screencapture")
            .args(["-x", "-t", "png", "-R", &region])
            .arg(&out)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|e| Error::platform(format!("cannot run screencapture: {e}")))?;
        let bytes = std::fs::read(&out);
        let _ = std::fs::remove_file(&out);
        if !status.success() {
            return Err(Error::platform("screencapture failed"));
        }
        bytes.map_err(cg_err)
    }
}

fn uuid_like() -> String {
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("{}-{n}", std::process::id())
}

/// Every active display's rectangle in points, main display first.
fn display_rects() -> Vec<Rect> {
    let mut ids = [0u32; 32];
    let mut n = 0u32;
    let err = unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut n) };
    if err.0 != 0 || n == 0 {
        let b = CGDisplayBounds(CGMainDisplayID());
        return vec![Rect::new(
            b.origin.x as i32,
            b.origin.y as i32,
            b.size.width as u32,
            b.size.height as u32,
        )];
    }
    ids[..n as usize]
        .iter()
        .map(|&id| {
            let b = CGDisplayBounds(id);
            Rect::new(
                b.origin.x.round() as i32,
                b.origin.y.round() as i32,
                b.size.width.round() as u32,
                b.size.height.round() as u32,
            )
        })
        .collect()
}

fn dict_str(d: &CFDictionary<CFString, CFType>, key: &CFString) -> Option<String> {
    d.get(key)?
        .downcast::<CFString>()
        .ok()
        .map(|s| s.to_string())
}

fn dict_i64(d: &CFDictionary<CFString, CFType>, key: &CFString) -> Option<i64> {
    d.get(key)?.downcast::<CFNumber>().ok()?.as_i64()
}

fn dict_f64(d: &CFDictionary<CFString, CFType>, key: &str) -> Option<f64> {
    d.get(&*CFString::from_str(key))?
        .downcast::<CFNumber>()
        .ok()?
        .as_f64()
}

/// The windows the window server reports, front to back, as `(id, pid, owner, title, rect)`
/// in desktop points. Only ordinary windows (layer 0) are kept.
fn window_list() -> Vec<(u64, i32, String, String, Rect)> {
    use objc2_core_graphics::{
        kCGWindowBounds, kCGWindowLayer, kCGWindowName, kCGWindowNumber, kCGWindowOwnerName,
        kCGWindowOwnerPID,
    };
    // These keys are constants of the system library.
    let (k_layer, k_number, k_pid, k_owner, k_name, k_bounds) = unsafe {
        (
            kCGWindowLayer,
            kCGWindowNumber,
            kCGWindowOwnerPID,
            kCGWindowOwnerName,
            kCGWindowName,
            kCGWindowBounds,
        )
    };
    let desk = MacPlatform::desktop();
    let Some(list) = CGWindowListCopyWindowInfo(
        CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements,
        0,
    ) else {
        return vec![];
    };
    let list: CFRetained<CFArray<CFType>> = unsafe { CFRetained::cast_unchecked(list) };
    let mut out = vec![];
    for item in list.to_vec() {
        let Ok(d) = item.downcast::<CFDictionary>() else {
            continue;
        };
        let d: &CFDictionary<CFString, CFType> = unsafe { d.cast_unchecked() };
        if dict_i64(d, k_layer) != Some(0) {
            continue;
        }
        let (Some(id), Some(pid)) = (dict_i64(d, k_number), dict_i64(d, k_pid)) else {
            continue;
        };
        let owner = dict_str(d, k_owner).unwrap_or_default();
        let title = dict_str(d, k_name).unwrap_or_default();
        let Some(bounds) = d
            .get(k_bounds)
            .and_then(|b| b.downcast::<CFDictionary>().ok())
        else {
            continue;
        };
        let bounds: &CFDictionary<CFString, CFType> = unsafe { bounds.cast_unchecked() };
        let (Some(x), Some(y), Some(w), Some(h)) = (
            dict_f64(bounds, "X"),
            dict_f64(bounds, "Y"),
            dict_f64(bounds, "Width"),
            dict_f64(bounds, "Height"),
        ) else {
            continue;
        };
        if w < 40.0 || h < 24.0 {
            continue; // menu extras, shadows and other slivers
        }
        out.push((
            id as u64,
            pid as i32,
            owner,
            title,
            Rect::new(
                x.round() as i32 - desk.x,
                y.round() as i32 - desk.y,
                w.round() as u32,
                h.round() as u32,
            ),
        ));
    }
    out
}

/// Run `f` with the Accessibility element of the frontmost application, released afterwards.
fn with_front_app<T>(f: impl FnOnce(*mut core::ffi::c_void) -> Result<T>) -> Result<T> {
    MacPlatform::require_accessibility()?;
    let app = NSWorkspace::sharedWorkspace()
        .frontmostApplication()
        .ok_or_else(|| Error::InvalidAction("there is no active window".into()))?;
    let el = unsafe { AXUIElementCreateApplication(app.processIdentifier()) };
    if el.is_null() {
        return Err(Error::platform("cannot reach the application's windows"));
    }
    let r = f(el);
    unsafe { CFRelease(el) };
    r
}

/// The focused window's Accessibility element of `app`, or an error. The caller releases it.
fn focused_window(app: *mut core::ffi::c_void) -> Result<*mut core::ffi::c_void> {
    let attr = CFString::from_static_str("AXFocusedWindow");
    let mut win: *mut core::ffi::c_void = std::ptr::null_mut();
    let err = unsafe { AXUIElementCopyAttributeValue(app, &*attr, &mut win) };
    if err != 0 || win.is_null() {
        return Err(Error::InvalidAction("there is no active window".into()));
    }
    Ok(win)
}

/// Press the window's close / zoom button by its attribute name.
fn press_window_button(win: *mut core::ffi::c_void, button_attr: &'static str) -> Result<()> {
    let attr = CFString::from_static_str(button_attr);
    let mut button: *mut core::ffi::c_void = std::ptr::null_mut();
    let err = unsafe { AXUIElementCopyAttributeValue(win, &*attr, &mut button) };
    if err != 0 || button.is_null() {
        return Err(Error::Unsupported("this window has no such button".into()));
    }
    let press = CFString::from_static_str("AXPress");
    let r = unsafe { AXUIElementPerformAction(button, &*press) };
    unsafe { CFRelease(button) };
    if r == 0 {
        Ok(())
    } else {
        Err(Error::platform("the application refused the window action"))
    }
}

impl Platform for MacPlatform {
    fn name(&self) -> &str {
        "macos"
    }

    fn screen_info(&self) -> Result<ScreenInfo> {
        let d = Self::desktop();
        Ok(ScreenInfo {
            width: d.width,
            height: d.height,
        })
    }

    fn monitors(&self) -> Result<Vec<MonitorInfo>> {
        let d = Self::desktop();
        let list: Vec<MonitorInfo> = display_rects()
            .into_iter()
            .enumerate()
            .map(|(i, r)| MonitorInfo {
                index: 0,
                name: format!("display {}", i + 1),
                rect: Rect::new(r.x - d.x, r.y - d.y, r.width, r.height),
                primary: i == 0,
            })
            .collect();
        Ok(monitors::normalize(list))
    }

    fn capture(&self, region: Option<Rect>) -> Result<Frame> {
        if !screen_recording_allowed() {
            return Err(Error::Unsupported(SCREEN_RECORDING_HELP.into()));
        }
        let desk = Self::desktop();
        let full = Rect::new(0, 0, desk.width, desk.height);
        let r = match region {
            Some(r) => full
                .intersect(&r)
                .ok_or_else(|| Error::InvalidAction("region outside screen".into()))?,
            None => full,
        };
        let png =
            Self::run_screencapture(Rect::new(r.x + desk.x, r.y + desk.y, r.width, r.height))?;
        let img =
            image::load_from_memory_with_format(&png, image::ImageFormat::Png).map_err(cg_err)?;
        // A Retina screen delivers twice as many pixels as points; bring it back to points.
        let img = if img.width() != r.width || img.height() != r.height {
            img.resize_exact(r.width, r.height, image::imageops::FilterType::Triangle)
        } else {
            img
        };
        Frame::new(r.width, r.height, img.to_rgba8().into_raw())
    }

    fn cursor_position(&self) -> Result<Point> {
        let ev = CGEvent::new(None).ok_or_else(|| Error::platform("cannot read the pointer"))?;
        let p = CGEvent::location(Some(&ev));
        let d = Self::desktop();
        Ok(Point::new(
            p.x.round() as i32 - d.x,
            p.y.round() as i32 - d.y,
        ))
    }

    fn mouse_move(&self, to: Point) -> Result<()> {
        Self::require_accessibility()?;
        let st = self.input.lock().unwrap();
        let (kind, button) = if st.down[0] {
            (CGEventType::LeftMouseDragged, CGMouseButton::Left)
        } else if st.down[1] {
            (CGEventType::RightMouseDragged, CGMouseButton::Right)
        } else if st.down[2] {
            (CGEventType::OtherMouseDragged, CGMouseButton::Center)
        } else {
            (CGEventType::MouseMoved, CGMouseButton::Left)
        };
        Self::post(CGEvent::new_mouse_event(
            None,
            kind,
            Self::to_global(to),
            button,
        ))
    }

    fn mouse_button(&self, button: MouseButton, down: bool) -> Result<()> {
        Self::require_accessibility()?;
        let at = Self::to_global(self.cursor_position()?);
        let mut st = self.input.lock().unwrap();
        let idx = match button {
            MouseButton::Left => 0,
            MouseButton::Right => 1,
            MouseButton::Middle => 2,
        };
        let (kind, cg) = match (button, down) {
            (MouseButton::Left, true) => (CGEventType::LeftMouseDown, CGMouseButton::Left),
            (MouseButton::Left, false) => (CGEventType::LeftMouseUp, CGMouseButton::Left),
            (MouseButton::Right, true) => (CGEventType::RightMouseDown, CGMouseButton::Right),
            (MouseButton::Right, false) => (CGEventType::RightMouseUp, CGMouseButton::Right),
            (MouseButton::Middle, true) => (CGEventType::OtherMouseDown, CGMouseButton::Center),
            (MouseButton::Middle, false) => (CGEventType::OtherMouseUp, CGMouseButton::Center),
        };
        // macOS only recognises a double click when the second press says it is the second.
        let count = if down {
            let n = match st.last_click {
                Some((t, b, n)) if b == button && t.elapsed() < Duration::from_millis(450) => n + 1,
                _ => 1,
            };
            st.last_click = Some((Instant::now(), button, n));
            n
        } else {
            st.last_click.map_or(1, |(_, _, n)| n)
        };
        st.down[idx] = down;
        let ev = CGEvent::new_mouse_event(None, kind, at, cg)
            .ok_or_else(|| Error::platform("could not create a mouse event"))?;
        CGEvent::set_integer_value_field(Some(&ev), CGEventField::MouseEventClickState, count);
        Self::post(Some(ev))
    }

    /// Post the click's mouse events to the application that owns the window under the point
    /// (`CGEventPostToPid`). The system pointer does not move and the front application does not
    /// change. Needs the same Accessibility permission as normal input. Applications that only
    /// react to clicks while frontmost will ignore it; that shows up as "nothing changed" on the
    /// next screenshot.
    fn background_click(&self, at: Point, button: MouseButton, count: u32) -> Result<bool> {
        Self::require_accessibility()?;
        let windows: Vec<(i32, Rect)> = window_list()
            .into_iter()
            .map(|(_, pid, _, _, rect)| (pid, rect))
            .collect();
        let Some(pid) = crate::bgclick::owner_at(&windows, at, std::process::id() as i32) else {
            return Ok(false);
        };
        let global = Self::to_global(at);
        let (down, up, cg) = match button {
            MouseButton::Left => (
                CGEventType::LeftMouseDown,
                CGEventType::LeftMouseUp,
                CGMouseButton::Left,
            ),
            MouseButton::Right => (
                CGEventType::RightMouseDown,
                CGEventType::RightMouseUp,
                CGMouseButton::Right,
            ),
            MouseButton::Middle => (
                CGEventType::OtherMouseDown,
                CGEventType::OtherMouseUp,
                CGMouseButton::Center,
            ),
        };
        for i in 0..count.clamp(1, 3) {
            if i > 0 {
                std::thread::sleep(Duration::from_millis(40));
            }
            for kind in [down, up] {
                let ev = CGEvent::new_mouse_event(None, kind, global, cg)
                    .ok_or_else(|| Error::platform("could not create a mouse event"))?;
                // The click count is how macOS tells a double click from two single ones.
                CGEvent::set_integer_value_field(
                    Some(&ev),
                    CGEventField::MouseEventClickState,
                    i64::from(i + 1),
                );
                CGEvent::post_to_pid(pid, Some(&ev));
            }
        }
        Ok(true)
    }

    fn scroll(&self, dx: i32, dy: i32) -> Result<()> {
        Self::require_accessibility()?;
        // Positive dy scrolls down; Core Graphics counts positive as up (and positive horizontal
        // as left), so both are negated.
        for _ in 0..dy.unsigned_abs().max(dx.unsigned_abs()).min(100) {
            let (sy, sx) = (-dy.signum(), -dx.signum());
            Self::post(CGEvent::new_scroll_wheel_event2(
                None,
                CGScrollEventUnit::Line,
                2,
                sy,
                sx,
                0,
            ))?;
            std::thread::sleep(Duration::from_millis(4));
        }
        Ok(())
    }

    fn key(&self, key: &str, down: bool) -> Result<()> {
        let mut chars = key.chars();
        if let (Some(c), None) = (chars.next(), chars.next()) {
            let held = self.input.lock().unwrap().flags;
            let chord_modifier = held & (FLAG_CONTROL | FLAG_OPTION | FLAG_COMMAND) != 0;
            // Plain characters are typed by value so every layout works; with Ctrl/Option/Command
            // held it is a shortcut, which is addressed by key position.
            if !chord_modifier && !c.is_ascii_control() {
                return if down { self.type_unicode(c) } else { Ok(()) };
            }
        }
        let sym = keysym_for_name(key)
            .ok_or_else(|| Error::InvalidAction(format!("unknown key '{key}'")))?;
        let code = mac_keycodes_for_keysym(sym)
            .first()
            .copied()
            .ok_or_else(|| {
                Error::InvalidAction(format!("key '{key}' is not available on macOS"))
            })?;
        self.key_event(code, down)
    }

    fn type_text(&self, text: &str) -> Result<()> {
        for c in text.chars() {
            match c {
                '\r' => {}
                '\n' => {
                    self.key_event(36, true)?;
                    self.key_event(36, false)?;
                }
                '\t' => {
                    self.key_event(48, true)?;
                    self.key_event(48, false)?;
                }
                c => self.type_unicode(c)?,
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(())
    }

    fn list_windows(&self) -> Result<Vec<WindowInfo>> {
        let front = NSWorkspace::sharedWorkspace()
            .frontmostApplication()
            .map(|a| a.processIdentifier());
        let mut first_of_front = true;
        Ok(window_list()
            .into_iter()
            .map(|(id, pid, owner, title, rect)| {
                let active = Some(pid) == front && std::mem::take(&mut first_of_front);
                WindowInfo {
                    id,
                    title: if title.is_empty() {
                        owner.clone()
                    } else {
                        title
                    },
                    class: owner.to_lowercase(),
                    rect,
                    active,
                }
            })
            .collect())
    }

    fn active_window(&self) -> Result<Option<WindowInfo>> {
        Ok(self.list_windows()?.into_iter().find(|w| w.active))
    }

    fn focus_window(&self, id: u64) -> Result<()> {
        let pid = window_list()
            .into_iter()
            .find(|w| w.0 == id)
            .map(|w| w.1)
            .ok_or_else(|| Error::InvalidAction("that window no longer exists".into()))?;
        let app = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
            .ok_or_else(|| Error::InvalidAction("that application is no longer running".into()))?;
        if app.activateWithOptions(NSApplicationActivationOptions::ActivateAllWindows) {
            Ok(())
        } else {
            Err(Error::platform(
                "macOS would not bring that application forward",
            ))
        }
    }

    fn clipboard_get(&self) -> Result<String> {
        let mut g = self.clipboard.lock().unwrap();
        if g.is_none() {
            *g = Some(arboard::Clipboard::new().map_err(cg_err)?);
        }
        match g.as_mut().unwrap().get_text() {
            Ok(t) => Ok(t),
            Err(arboard::Error::ContentNotAvailable) => Ok(String::new()),
            Err(e) => Err(cg_err(e)),
        }
    }

    fn clipboard_set(&self, text: &str) -> Result<()> {
        let mut g = self.clipboard.lock().unwrap();
        if g.is_none() {
            *g = Some(arboard::Clipboard::new().map_err(cg_err)?);
        }
        g.as_mut()
            .unwrap()
            .set_text(text.to_string())
            .map_err(cg_err)
    }

    fn open_url(&self, url: &str) -> Result<()> {
        let lower = url.to_ascii_lowercase();
        if !(lower.starts_with("http://") || lower.starts_with("https://")) {
            return Err(Error::Denied("only http(s) URLs can be opened".into()));
        }
        Command::new("/usr/bin/open")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|_| ())
            .map_err(|e| Error::platform(format!("open failed: {e}")))
    }

    fn window_op(&self, op: WindowOp) -> Result<()> {
        match op {
            WindowOp::Fullscreen | WindowOp::ExitFullscreen => {
                // Control+Command+F toggles full screen in macOS apps.
                for (code, down) in [
                    (59, true),
                    (55, true),
                    (3, true),
                    (3, false),
                    (55, false),
                    (59, false),
                ] {
                    self.key_event(code, down)?;
                }
                Ok(())
            }
            WindowOp::ShowDesktop => Err(Error::Unsupported(
                "showing the desktop is not supported on macOS".into(),
            )),
            WindowOp::Focus => Ok(()),
            WindowOp::Minimize | WindowOp::Maximize | WindowOp::Restore | WindowOp::Close => {
                with_front_app(|app| {
                    let win = focused_window(app)?;
                    let r = match op {
                        WindowOp::Close => press_window_button(win, "AXCloseButton"),
                        WindowOp::Maximize | WindowOp::Restore => {
                            press_window_button(win, "AXZoomButton")
                        }
                        _ => {
                            let attr = CFString::from_static_str("AXMinimized");
                            let yes = CFBoolean::new(true);
                            let err = unsafe {
                                AXUIElementSetAttributeValue(
                                    win,
                                    &*attr,
                                    yes as *const CFBoolean as *const core::ffi::c_void,
                                )
                            };
                            if err == 0 {
                                Ok(())
                            } else {
                                Err(Error::platform("the application refused to minimize"))
                            }
                        }
                    };
                    unsafe { CFRelease(win) };
                    r
                })
            }
        }
    }

    fn launch_app(&self, name: &str) -> Result<()> {
        // `open -a` finds applications by name; the name is its own argument, never a shell word.
        let status = Command::new("/usr/bin/open")
            .args(["-a", name])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|e| Error::platform(format!("open failed: {e}")))?;
        if status.success() {
            Ok(())
        } else {
            Err(Error::platform(format!("no application named '{name}'")))
        }
    }
}

/// Used by `doctor`: how many applications `open -a` can find by name.
pub fn count_apps() -> usize {
    let mut n = 0;
    let mut dirs = vec![
        std::path::PathBuf::from("/Applications"),
        std::path::PathBuf::from("/System/Applications"),
    ];
    if let Some(h) = std::env::var_os("HOME") {
        dirs.push(std::path::PathBuf::from(h).join("Applications"));
    }
    for d in dirs {
        if let Ok(rd) = std::fs::read_dir(d) {
            n += rd
                .flatten()
                .filter(|e| e.path().extension().is_some_and(|x| x == "app"))
                .count();
        }
    }
    n
}

/// The desktop's bounding box in points, as `(x, y, width, height)` in Core Graphics' global
/// coordinates (origin at the top-left of the main display): where Veilrig's `(0, 0)` sits.
pub fn desktop_bounds() -> (i32, i32, u32, u32) {
    let d = MacPlatform::desktop();
    (d.x, d.y, d.width, d.height)
}

/// The monitors right now, for the overlay.
pub fn monitors_now() -> Vec<MonitorInfo> {
    MacPlatform::connect()
        .and_then(|p| p.monitors())
        .unwrap_or_default()
}

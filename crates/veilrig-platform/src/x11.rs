//! X11 backend: capture via `GetImage`, input via the XTEST extension, windows via EWMH.
//! Pure Rust (x11rb) — no libX11/xdotool required.

use crate::keys::{keysym_for_char, keysym_for_name};
use std::sync::Mutex;
use std::time::Duration;
use veilrig_core::action::{MouseButton, WindowOp};
use veilrig_core::frame::Frame;
use veilrig_core::geometry::{Point, Rect, ScreenInfo};
use veilrig_core::monitors::{self, MonitorInfo};
use veilrig_core::platform::{DesktopInfo, Platform, WindowInfo};
use veilrig_core::{Error, Result};
use x11rb::connection::Connection;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xproto::{
    self, AtomEnum, BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, ClientMessageEvent,
    ConnectionExt as _, EventMask, ImageFormat, KEY_PRESS_EVENT, KEY_RELEASE_EVENT, KeyButMask,
    MOTION_NOTIFY_EVENT, MapState,
};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

fn xerr(e: impl std::fmt::Display) -> Error {
    Error::platform(e)
}

struct Atoms {
    net_client_list: u32,
    net_active_window: u32,
    net_wm_name: u32,
    utf8_string: u32,
    wm_class: u32,
    net_number_of_desktops: u32,
    net_current_desktop: u32,
    net_showing_desktop: u32,
    net_close_window: u32,
    net_wm_state: u32,
    net_wm_state_max_vert: u32,
    net_wm_state_max_horz: u32,
    net_wm_state_fullscreen: u32,
    wm_change_state: u32,
}

struct Keymap {
    min: u8,
    per: usize,
    syms: Vec<u32>,
}

/// Ask the X server which monitors exist (RandR 1.5). Falls back to one monitor covering the
/// whole screen when RandR is unavailable or reports nothing.
pub fn detect_monitors(conn: &RustConnection, root: u32, screen: (u32, u32)) -> Vec<MonitorInfo> {
    let whole = || {
        vec![MonitorInfo {
            index: 0,
            name: "screen".into(),
            rect: Rect::new(0, 0, screen.0, screen.1),
            primary: true,
        }]
    };
    let Ok(cookie) = conn.randr_get_monitors(root, true) else {
        return whole();
    };
    let Ok(reply) = cookie.reply() else {
        return whole();
    };
    let list: Vec<MonitorInfo> = reply
        .monitors
        .iter()
        .map(|m| {
            let name = conn
                .get_atom_name(m.name)
                .ok()
                .and_then(|c| c.reply().ok())
                .map(|r| String::from_utf8_lossy(&r.name).into_owned())
                .unwrap_or_else(|| "monitor".into());
            MonitorInfo {
                index: 0,
                name,
                rect: Rect::new(m.x as i32, m.y as i32, m.width as u32, m.height as u32),
                primary: m.primary,
            }
        })
        .collect();
    let list = monitors::normalize(list);
    if list.is_empty() { whole() } else { list }
}

/// Monitors of the display `display` (or `$DISPLAY`), using a short-lived connection.
pub fn query_monitors(display: Option<&str>) -> Result<Vec<MonitorInfo>> {
    let (conn, n) = RustConnection::connect(display).map_err(xerr)?;
    let screen = conn.setup().roots[n].clone();
    Ok(detect_monitors(
        &conn,
        screen.root,
        (
            screen.width_in_pixels as u32,
            screen.height_in_pixels as u32,
        ),
    ))
}

pub struct X11Platform {
    conn: RustConnection,
    root: u32,
    width: u16,
    height: u16,
    masks: (u32, u32, u32),
    atoms: Atoms,
    keymap: Mutex<Keymap>,
    clipboard: Mutex<Option<arboard::Clipboard>>,
    /// Accessibility comes from the session's AT-SPI bus, which knows nothing about which X server
    /// we are on. It is therefore only used for `connect()` (the display named by `$DISPLAY`),
    /// never when a caller picks another display explicitly. (If `$DISPLAY` itself points at an
    /// X server other than your session's, switch it off with `agent.a11y = false`.)
    #[cfg(feature = "atspi")]
    a11y: Option<crate::a11y::Atspi>,
}

impl X11Platform {
    pub fn connect() -> Result<Self> {
        Self::connect_display(None)
    }

    /// Connect to a specific display (e.g. `":99"`), or `$DISPLAY` when `None`.
    pub fn connect_display(display: Option<&str>) -> Result<Self> {
        let (conn, screen_num) = RustConnection::connect(display).map_err(xerr)?;
        let setup = conn.setup();
        let screen = setup.roots[screen_num].clone();
        let masks = screen
            .allowed_depths
            .iter()
            .flat_map(|d| d.visuals.iter())
            .find(|v| v.visual_id == screen.root_visual)
            .map(|v| (v.red_mask, v.green_mask, v.blue_mask))
            .unwrap_or((0xff0000, 0x00ff00, 0x0000ff));

        // XTEST is required for input.
        conn.xtest_get_version(2, 2)
            .map_err(xerr)?
            .reply()
            .map_err(|e| Error::platform(format!("XTEST extension unavailable: {e}")))?;

        let intern = |name: &[u8]| -> Result<u32> {
            Ok(conn
                .intern_atom(false, name)
                .map_err(xerr)?
                .reply()
                .map_err(xerr)?
                .atom)
        };
        let atoms = Atoms {
            net_client_list: intern(b"_NET_CLIENT_LIST")?,
            net_active_window: intern(b"_NET_ACTIVE_WINDOW")?,
            net_wm_name: intern(b"_NET_WM_NAME")?,
            utf8_string: intern(b"UTF8_STRING")?,
            wm_class: intern(b"WM_CLASS")?,
            net_number_of_desktops: intern(b"_NET_NUMBER_OF_DESKTOPS")?,
            net_current_desktop: intern(b"_NET_CURRENT_DESKTOP")?,
            net_showing_desktop: intern(b"_NET_SHOWING_DESKTOP")?,
            net_close_window: intern(b"_NET_CLOSE_WINDOW")?,
            net_wm_state: intern(b"_NET_WM_STATE")?,
            net_wm_state_max_vert: intern(b"_NET_WM_STATE_MAXIMIZED_VERT")?,
            net_wm_state_max_horz: intern(b"_NET_WM_STATE_MAXIMIZED_HORZ")?,
            net_wm_state_fullscreen: intern(b"_NET_WM_STATE_FULLSCREEN")?,
            wm_change_state: intern(b"WM_CHANGE_STATE")?,
        };
        let keymap = Self::load_keymap(&conn)?;
        Ok(Self {
            root: screen.root,
            width: screen.width_in_pixels,
            height: screen.height_in_pixels,
            masks,
            atoms,
            keymap: Mutex::new(keymap),
            clipboard: Mutex::new(None),
            #[cfg(feature = "atspi")]
            a11y: display.is_none().then(crate::a11y::Atspi::new),
            conn,
        })
    }

    fn load_keymap(conn: &RustConnection) -> Result<Keymap> {
        let setup = conn.setup();
        let (min, max) = (setup.min_keycode, setup.max_keycode);
        let reply = conn
            .get_keyboard_mapping(min, max - min + 1)
            .map_err(xerr)?
            .reply()
            .map_err(xerr)?;
        Ok(Keymap {
            min,
            per: reply.keysyms_per_keycode as usize,
            syms: reply.keysyms,
        })
    }

    /// (keycode, needs_shift) for a keysym, if the current layout has it.
    fn lookup(&self, keysym: u32) -> Option<(u8, bool)> {
        let km = self.keymap.lock().unwrap();
        let mut shifted = None;
        for (i, chunk) in km.syms.chunks(km.per.max(1)).enumerate() {
            let code = km.min as usize + i;
            if chunk.first() == Some(&keysym) {
                return Some((code as u8, false));
            }
            if shifted.is_none() && chunk.get(1) == Some(&keysym) {
                shifted = Some((code as u8, true));
            }
        }
        shifted
    }

    fn fake(&self, type_: u8, detail: u8, x: i16, y: i16) -> Result<()> {
        self.conn
            .xtest_fake_input(
                type_,
                detail,
                0,
                if type_ == MOTION_NOTIFY_EVENT {
                    self.root
                } else {
                    0
                },
                x,
                y,
                0,
            )
            .map_err(xerr)?;
        self.conn.flush().map_err(xerr)
    }

    fn sync(&self) -> Result<()> {
        self.conn
            .get_input_focus()
            .map_err(xerr)?
            .reply()
            .map_err(xerr)?;
        Ok(())
    }

    fn key_code(&self, code: u8, down: bool) -> Result<()> {
        self.fake(
            if down {
                KEY_PRESS_EVENT
            } else {
                KEY_RELEASE_EVENT
            },
            code,
            0,
            0,
        )
    }

    /// Type a keysym that is not on the keyboard layout by temporarily binding it to a spare keycode.
    fn type_via_remap(&self, keysym: u32) -> Result<()> {
        let (spare, per, original) = {
            let km = self.keymap.lock().unwrap();
            let per = km.per.max(1);
            let spare = km
                .syms
                .chunks(per)
                .enumerate()
                .rev()
                .find(|(_, c)| c.iter().all(|s| *s == 0))
                .map(|(i, _)| km.min as usize + i)
                .unwrap_or(km.min as usize + km.syms.len() / per - 1) as u8;
            let idx = (spare - km.min) as usize * per;
            (spare, per, km.syms[idx..idx + per].to_vec())
        };
        let bind = |syms: &[u32]| -> Result<()> {
            self.conn
                .change_keyboard_mapping(1, spare, per as u8, syms)
                .map_err(xerr)?;
            self.sync()
        };
        bind(&vec![keysym; per])?;
        std::thread::sleep(Duration::from_millis(15));
        let res = self
            .key_code(spare, true)
            .and_then(|_| self.key_code(spare, false));
        let _ = self.sync();
        std::thread::sleep(Duration::from_millis(15));
        let restore = bind(&original);
        res?;
        restore
    }

    fn type_char(&self, c: char) -> Result<()> {
        let keysym = keysym_for_char(c);
        match self.lookup(keysym) {
            Some((code, shift)) => {
                let shift_code = self.lookup(0xffe1).map(|(c, _)| c);
                if shift && let Some(s) = shift_code {
                    self.key_code(s, true)?;
                }
                let r = self
                    .key_code(code, true)
                    .and_then(|_| self.key_code(code, false));
                if shift && let Some(s) = shift_code {
                    self.key_code(s, false)?;
                }
                r
            }
            None => self.type_via_remap(keysym),
        }
    }

    fn string_prop(&self, win: u32, prop: u32, ty: u32) -> Option<Vec<u8>> {
        let r = self
            .conn
            .get_property(false, win, prop, ty, 0, 4096)
            .ok()?
            .reply()
            .ok()?;
        if r.value.is_empty() {
            None
        } else {
            Some(r.value)
        }
    }

    fn window_info(&self, win: u32, active: u32) -> Option<WindowInfo> {
        let title = self
            .string_prop(win, self.atoms.net_wm_name, self.atoms.utf8_string)
            .or_else(|| self.string_prop(win, AtomEnum::WM_NAME.into(), AtomEnum::ANY.into()))
            .map(|v| String::from_utf8_lossy(&v).into_owned())
            .unwrap_or_default();
        let class = self
            .string_prop(win, self.atoms.wm_class, AtomEnum::STRING.into())
            .map(|v| {
                String::from_utf8_lossy(&v)
                    .split('\0')
                    .rfind(|s| !s.is_empty())
                    .unwrap_or("")
                    .to_string()
            })
            .unwrap_or_default();
        let geo = self.conn.get_geometry(win).ok()?.reply().ok()?;
        let tr = self
            .conn
            .translate_coordinates(win, self.root, 0, 0)
            .ok()?
            .reply()
            .ok()?;
        Some(WindowInfo {
            id: win as u64,
            title,
            class,
            rect: Rect::new(
                tr.dst_x as i32,
                tr.dst_y as i32,
                geo.width as u32,
                geo.height as u32,
            ),
            active: win == active,
        })
    }

    /// A single CARDINAL property of the root window (workspace count, current workspace, ...).
    fn root_cardinal(&self, atom: u32) -> Option<u32> {
        self.conn
            .get_property(false, self.root, atom, AtomEnum::CARDINAL, 0, 1)
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|r| r.value32().and_then(|mut i| i.next()))
    }

    /// Ask the window manager to do something, the standard EWMH way: a client message to the
    /// root window that names `window` (a window manager listens for these).
    fn ask_wm(&self, window: u32, message: u32, data: [u32; 5]) -> Result<()> {
        let ev = ClientMessageEvent::new(32, window, message, data);
        self.conn
            .send_event(
                false,
                self.root,
                EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
                ev,
            )
            .map_err(xerr)?;
        self.conn.flush().map_err(xerr)
    }

    fn active_id(&self) -> u32 {
        self.conn
            .get_property(
                false,
                self.root,
                self.atoms.net_active_window,
                AtomEnum::WINDOW,
                0,
                1,
            )
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|r| r.value32().and_then(|mut i| i.next()))
            .unwrap_or(0)
    }
}

fn button_detail(b: MouseButton) -> u8 {
    match b {
        MouseButton::Left => 1,
        MouseButton::Middle => 2,
        MouseButton::Right => 3,
    }
}

fn extract(px: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let bits = (mask >> shift).count_ones();
    let v = (px & mask) >> shift;
    if bits >= 8 {
        (v >> (bits - 8)) as u8
    } else {
        ((v * 255) / ((1 << bits) - 1)) as u8
    }
}

impl Platform for X11Platform {
    fn name(&self) -> &str {
        "x11"
    }

    fn screen_info(&self) -> Result<ScreenInfo> {
        Ok(ScreenInfo {
            width: self.width as u32,
            height: self.height as u32,
        })
    }

    fn monitors(&self) -> Result<Vec<MonitorInfo>> {
        Ok(detect_monitors(
            &self.conn,
            self.root,
            (self.width as u32, self.height as u32),
        ))
    }

    fn capture(&self, region: Option<Rect>) -> Result<Frame> {
        let full = Rect::new(0, 0, self.width as u32, self.height as u32);
        let r = match region {
            Some(r) => full
                .intersect(&r)
                .ok_or_else(|| Error::InvalidAction("region outside screen".into()))?,
            None => full,
        };
        let reply = self
            .conn
            .get_image(
                ImageFormat::Z_PIXMAP,
                self.root,
                r.x as i16,
                r.y as i16,
                r.width as u16,
                r.height as u16,
                !0,
            )
            .map_err(xerr)?
            .reply()
            .map_err(xerr)?;
        let setup = self.conn.setup();
        let fmt = setup
            .pixmap_formats
            .iter()
            .find(|f| f.depth == reply.depth)
            .ok_or_else(|| Error::platform("no pixmap format for capture depth"))?;
        let bpp = fmt.bits_per_pixel as usize;
        if bpp != 32 && bpp != 24 {
            return Err(Error::Unsupported(format!("{bpp}-bit framebuffers")));
        }
        let pad = fmt.scanline_pad as usize;
        let stride = (r.width as usize * bpp).div_ceil(pad) * pad / 8;
        let bytes = bpp / 8;
        let big = setup.image_byte_order == x11rb::protocol::xproto::ImageOrder::MSB_FIRST;
        let (rm, gm, bm) = self.masks;
        let mut rgba = Vec::with_capacity((r.width * r.height * 4) as usize);
        for y in 0..r.height as usize {
            let row = &reply.data[y * stride..];
            for x in 0..r.width as usize {
                let p = &row[x * bytes..x * bytes + bytes];
                let mut px = 0u32;
                if big {
                    for b in p {
                        px = (px << 8) | *b as u32;
                    }
                } else {
                    for b in p.iter().rev() {
                        px = (px << 8) | *b as u32;
                    }
                }
                rgba.extend_from_slice(&[extract(px, rm), extract(px, gm), extract(px, bm), 255]);
            }
        }
        Frame::new(r.width, r.height, rgba)
    }

    fn cursor_position(&self) -> Result<Point> {
        let p = self
            .conn
            .query_pointer(self.root)
            .map_err(xerr)?
            .reply()
            .map_err(xerr)?;
        Ok(Point::new(p.root_x as i32, p.root_y as i32))
    }

    fn mouse_move(&self, to: Point) -> Result<()> {
        let x = to.x.clamp(0, self.width as i32 - 1) as i16;
        let y = to.y.clamp(0, self.height as i32 - 1) as i16;
        self.fake(MOTION_NOTIFY_EVENT, 0, x, y)
    }

    fn mouse_button(&self, button: MouseButton, down: bool) -> Result<()> {
        self.fake(
            if down {
                BUTTON_PRESS_EVENT
            } else {
                BUTTON_RELEASE_EVENT
            },
            button_detail(button),
            0,
            0,
        )
    }

    fn background_click(&self, at: Point, button: MouseButton, count: u32) -> Result<bool> {
        let (rx, ry) = (
            at.x.clamp(0, self.width as i32 - 1) as i16,
            at.y.clamp(0, self.height as i32 - 1) as i16,
        );
        // The deepest window under the point.
        let mut target = self.root;
        loop {
            let r = self
                .conn
                .translate_coordinates(self.root, target, rx, ry)
                .map_err(xerr)?
                .reply()
                .map_err(xerr)?;
            if r.child == x11rb::NONE {
                break;
            }
            target = r.child;
        }
        if target == self.root {
            return Ok(false); // the bare desktop: nothing to click
        }
        let local = self
            .conn
            .translate_coordinates(self.root, target, rx, ry)
            .map_err(xerr)?
            .reply()
            .map_err(xerr)?;
        let (detail, held) = (
            button_detail(button),
            match button {
                MouseButton::Left => KeyButMask::BUTTON1,
                MouseButton::Middle => KeyButMask::BUTTON2,
                MouseButton::Right => KeyButMask::BUTTON3,
            },
        );
        let event = |down: bool| xproto::ButtonPressEvent {
            response_type: if down {
                BUTTON_PRESS_EVENT
            } else {
                BUTTON_RELEASE_EVENT
            },
            detail,
            sequence: 0,
            time: x11rb::CURRENT_TIME,
            root: self.root,
            event: target,
            child: x11rb::NONE,
            root_x: rx,
            root_y: ry,
            event_x: local.dst_x,
            event_y: local.dst_y,
            // A release reports the button as still held, as the server does.
            state: if down { KeyButMask::default() } else { held },
            same_screen: true,
        };
        for i in 0..count.clamp(1, 3) {
            if i > 0 {
                std::thread::sleep(Duration::from_millis(40));
            }
            for (down, mask) in [
                (true, EventMask::BUTTON_PRESS),
                (false, EventMask::BUTTON_RELEASE),
            ] {
                self.conn
                    .send_event(true, target, mask, event(down))
                    .map_err(xerr)?;
            }
        }
        self.conn.flush().map_err(xerr)?;
        Ok(true)
    }

    fn scroll(&self, dx: i32, dy: i32) -> Result<()> {
        let notch = |btn: u8, n: i32| -> Result<()> {
            for _ in 0..n.unsigned_abs().min(100) {
                self.fake(BUTTON_PRESS_EVENT, btn, 0, 0)?;
                self.fake(BUTTON_RELEASE_EVENT, btn, 0, 0)?;
            }
            Ok(())
        };
        if dy != 0 {
            notch(if dy > 0 { 5 } else { 4 }, dy)?;
        }
        if dx != 0 {
            notch(if dx > 0 { 7 } else { 6 }, dx)?;
        }
        Ok(())
    }

    fn key(&self, key: &str, down: bool) -> Result<()> {
        let sym = keysym_for_name(key)
            .ok_or_else(|| Error::InvalidAction(format!("unknown key '{key}'")))?;
        let (code, shift) = self.lookup(sym).ok_or_else(|| {
            Error::InvalidAction(format!("key '{key}' is not on the current keyboard layout"))
        })?;
        let shift_code = if shift {
            self.lookup(0xffe1).map(|(c, _)| c)
        } else {
            None
        };
        if down {
            if let Some(s) = shift_code {
                self.key_code(s, true)?;
            }
            self.key_code(code, true)
        } else {
            let r = self.key_code(code, false);
            if let Some(s) = shift_code {
                self.key_code(s, false)?;
            }
            r
        }
    }

    fn type_text(&self, text: &str) -> Result<()> {
        for c in text.chars() {
            self.type_char(c)?;
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(())
    }

    fn list_windows(&self) -> Result<Vec<WindowInfo>> {
        let active = self.active_id();
        let ids: Vec<u32> = self
            .conn
            .get_property(
                false,
                self.root,
                self.atoms.net_client_list,
                AtomEnum::WINDOW,
                0,
                4096,
            )
            .map_err(xerr)?
            .reply()
            .map_err(xerr)?
            .value32()
            .map(|i| i.collect())
            .unwrap_or_default();
        let ids = if ids.is_empty() {
            // No EWMH window manager: fall back to viewable top-level windows.
            let tree = self
                .conn
                .query_tree(self.root)
                .map_err(xerr)?
                .reply()
                .map_err(xerr)?;
            tree.children
                .into_iter()
                .filter(|w| {
                    self.conn
                        .get_window_attributes(*w)
                        .ok()
                        .and_then(|c| c.reply().ok())
                        .is_some_and(|a| a.map_state == MapState::VIEWABLE && !a.override_redirect)
                })
                .collect()
        } else {
            ids
        };
        Ok(ids
            .into_iter()
            .filter_map(|w| self.window_info(w, active))
            .collect())
    }

    fn active_window(&self) -> Result<Option<WindowInfo>> {
        let a = self.active_id();
        if a == 0 {
            return Ok(None);
        }
        Ok(self.window_info(a, a))
    }

    fn focus_window(&self, id: u64) -> Result<()> {
        let id = u32::try_from(id).map_err(|_| Error::InvalidAction("bad window id".into()))?;
        let ev = ClientMessageEvent::new(32, id, self.atoms.net_active_window, [2, 0, 0, 0, 0]);
        self.conn
            .send_event(
                false,
                self.root,
                EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
                ev,
            )
            .map_err(xerr)?;
        // Also raise + set focus directly for window managers that ignore the message.
        let _ = self.conn.configure_window(
            id,
            &xproto::ConfigureWindowAux::new().stack_mode(xproto::StackMode::ABOVE),
        );
        let _ =
            self.conn
                .set_input_focus(xproto::InputFocus::POINTER_ROOT, id, x11rb::CURRENT_TIME);
        self.conn.flush().map_err(xerr)
    }

    fn clipboard_get(&self) -> Result<String> {
        let mut g = self.clipboard.lock().unwrap();
        if g.is_none() {
            *g = Some(arboard::Clipboard::new().map_err(xerr)?);
        }
        match g.as_mut().unwrap().get_text() {
            Ok(t) => Ok(t),
            Err(arboard::Error::ContentNotAvailable) => Ok(String::new()),
            Err(e) => Err(xerr(e)),
        }
    }

    fn clipboard_set(&self, text: &str) -> Result<()> {
        let mut g = self.clipboard.lock().unwrap();
        if g.is_none() {
            *g = Some(arboard::Clipboard::new().map_err(xerr)?);
        }
        g.as_mut().unwrap().set_text(text.to_string()).map_err(xerr)
    }

    fn open_url(&self, url: &str) -> Result<()> {
        let lower = url.to_ascii_lowercase();
        if !(lower.starts_with("http://") || lower.starts_with("https://")) {
            return Err(Error::Denied("only http(s) URLs can be opened".into()));
        }
        std::process::Command::new("xdg-open")
            .arg(url)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map(|_| ())
            .map_err(|e| Error::platform(format!("xdg-open failed: {e}")))
    }

    fn desktops(&self) -> Result<DesktopInfo> {
        match (
            self.root_cardinal(self.atoms.net_number_of_desktops),
            self.root_cardinal(self.atoms.net_current_desktop),
        ) {
            (Some(count), Some(current)) if count > 0 => Ok(DesktopInfo { current, count }),
            _ => Err(Error::Unsupported(
                "this window manager does not report its workspaces (no EWMH _NET_CURRENT_DESKTOP)"
                    .into(),
            )),
        }
    }

    fn switch_desktop(&self, index: u32) -> Result<()> {
        let d = self.desktops()?;
        if index >= d.count {
            return Err(Error::InvalidAction(format!(
                "there is no workspace {} (there are {})",
                index + 1,
                d.count
            )));
        }
        self.ask_wm(
            self.root,
            self.atoms.net_current_desktop,
            [index, 0, 0, 0, 0], // 0 = current time
        )
    }

    fn window_op(&self, op: WindowOp) -> Result<()> {
        // _NET_WM_STATE: [action (0 remove, 1 add), property, property, source (2 = a pager / the
        // user), 0].
        let state = |win: u32, add: bool, a: u32, b: u32| {
            self.ask_wm(
                win,
                self.atoms.net_wm_state,
                [if add { 1 } else { 0 }, a, b, 2, 0],
            )
        };
        let a = &self.atoms;
        if op == WindowOp::ShowDesktop {
            // Toggle: if the desktop is already showing, bring the windows back.
            let showing = self.root_cardinal(a.net_showing_desktop).unwrap_or(0) != 0;
            return self.ask_wm(
                self.root,
                a.net_showing_desktop,
                [if showing { 0 } else { 1 }, 0, 0, 0, 0],
            );
        }
        if op == WindowOp::Focus {
            return Err(Error::InvalidAction(
                "focus needs a window name; it is handled before reaching the platform".into(),
            ));
        }
        let win = self.active_id();
        if win == 0 {
            return Err(Error::InvalidAction("there is no active window".into()));
        }
        match op {
            WindowOp::Minimize => self.ask_wm(win, a.wm_change_state, [3, 0, 0, 0, 0]), // IconicState
            WindowOp::Maximize => {
                state(win, true, a.net_wm_state_max_vert, a.net_wm_state_max_horz)
            }
            WindowOp::Fullscreen => state(win, true, a.net_wm_state_fullscreen, 0),
            WindowOp::ExitFullscreen => state(win, false, a.net_wm_state_fullscreen, 0),
            WindowOp::Restore => {
                state(win, false, a.net_wm_state_max_vert, a.net_wm_state_max_horz)?;
                state(win, false, a.net_wm_state_fullscreen, 0)
            }
            WindowOp::Close => self.ask_wm(win, a.net_close_window, [0, 2, 0, 0, 0]),
            WindowOp::ShowDesktop | WindowOp::Focus => unreachable!("handled above"),
        }
    }

    fn launch_app(&self, name: &str) -> Result<()> {
        crate::apps::launch(name)
    }

    #[cfg(feature = "atspi")]
    fn a11y_available(&self) -> bool {
        self.a11y.as_ref().is_some_and(|a| a.available())
    }
    #[cfg(feature = "atspi")]
    fn a11y_snapshot(&self, limit: usize) -> Result<Vec<veilrig_core::a11y::A11yNode>> {
        match &self.a11y {
            Some(a) => a.snapshot(limit),
            None => Err(Error::Unsupported(
                "accessibility is only used on the default display".into(),
            )),
        }
    }
    #[cfg(feature = "atspi")]
    fn a11y_press(&self, node: &veilrig_core::a11y::A11yNode) -> Result<()> {
        match &self.a11y {
            Some(a) => a.press(node),
            None => Err(Error::Unsupported(
                "accessibility is only used on the default display".into(),
            )),
        }
    }
    #[cfg(feature = "atspi")]
    fn a11y_set_text(&self, node: &veilrig_core::a11y::A11yNode, text: &str) -> Result<()> {
        match &self.a11y {
            Some(a) => a.set_text(node, text),
            None => Err(Error::Unsupported(
                "accessibility is only used on the default display".into(),
            )),
        }
    }
}

//! Windows backend: capture with GDI, input with `SendInput`, windows with the Win32 window
//! functions.
//!
//! Coordinates. Veilrig's desktop has its origin at the top-left of the whole virtual screen
//! and uses physical pixels. Windows' virtual screen can start at negative coordinates (a monitor
//! to the left of or above the primary one), so every point is shifted by the virtual-screen
//! origin on the way in and out. The process is made per-monitor DPI aware first, so Win32 reports
//! physical pixels as well.

use crate::keys::{keysym_for_name, vk_for_keysym, vk_is_extended};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use veilrig_core::action::{MouseButton, WindowOp};
use veilrig_core::frame::Frame;
use veilrig_core::geometry::{Point, Rect, ScreenInfo};
use veilrig_core::monitors::{self, MonitorInfo};
use veilrig_core::platform::{Platform, WindowInfo};
use veilrig_core::{Error, Result};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleBitmap,
    CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, EnumDisplayMonitors, GetDC,
    GetDIBits, GetMonitorInfoW, HDC, HGDIOBJ, HMONITOR, MONITORINFO, MONITORINFOEXW, ReleaseDC,
    SRCCOPY, SelectObject,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MOUSE_EVENT_FLAGS,
    MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
    MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEINPUT, SendInput,
    VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_SHIFT, VkKeyScanW,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWL_EXSTYLE, GetClassNameW, GetCursorPos, GetForegroundWindow, GetSystemMetrics,
    GetWindowLongW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId,
    IsIconic, IsWindow, IsWindowVisible, PostMessageW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SW_SHOWNORMAL,
    SetForegroundWindow, ShowWindow, WM_CLOSE, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MBUTTONDBLCLK, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE, WM_RBUTTONDBLCLK, WM_RBUTTONDOWN,
    WM_RBUTTONUP, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW, WindowFromPoint,
};
use windows::core::{BOOL, PCWSTR, PWSTR};

fn werr(e: impl std::fmt::Display) -> Error {
    Error::platform(e)
}

/// The virtual screen: origin (may be negative) and size, in physical pixels.
pub fn virtual_screen() -> (i32, i32, u32, u32) {
    ensure_dpi_aware();
    unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1) as u32,
            GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1) as u32,
        )
    }
}

/// Make this process per-monitor DPI aware, once, so Win32 reports physical pixels everywhere.
/// (It fails harmlessly when the process is already aware, for example through its manifest.)
pub fn ensure_dpi_aware() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    });
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn hwnd_of(id: u64) -> HWND {
    HWND(id as usize as *mut core::ffi::c_void)
}

fn id_of(h: HWND) -> u64 {
    h.0 as usize as u64
}

pub struct WindowsPlatform {
    clipboard: Mutex<Option<arboard::Clipboard>>,
}

impl WindowsPlatform {
    pub fn connect() -> Result<Self> {
        ensure_dpi_aware();
        let (_, _, w, h) = virtual_screen();
        if w == 0 || h == 0 {
            return Err(Error::Unsupported(
                "no desktop is available (is this a service or a locked session?)".into(),
            ));
        }
        Ok(Self {
            clipboard: Mutex::new(None),
        })
    }

    fn send(inputs: &[INPUT]) -> Result<()> {
        if inputs.is_empty() {
            return Ok(());
        }
        let sent = unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) };
        if sent as usize != inputs.len() {
            // Most often: the foreground window belongs to a more privileged process (UIPI).
            return Err(Error::platform(
                "Windows refused the input (a window running as administrator blocks it unless Veilrig does too)",
            ));
        }
        Ok(())
    }

    fn mouse_input(flags: MOUSE_EVENT_FLAGS, dx: i32, dy: i32, data: i32) -> INPUT {
        INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy,
                    mouseData: data as u32,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }
    }

    fn key_input(vk: u16, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(vk),
                    wScan: scan,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }
    }

    fn vk_event(vk: u16, down: bool) -> INPUT {
        let mut flags = KEYBD_EVENT_FLAGS(0);
        if !down {
            flags |= KEYEVENTF_KEYUP;
        }
        if vk_is_extended(vk) {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        Self::key_input(vk, 0, flags)
    }

    /// Press and release a key chord such as Win+D.
    fn tap(vks: &[u16]) -> Result<()> {
        let mut seq: Vec<INPUT> = vks.iter().map(|&v| Self::vk_event(v, true)).collect();
        seq.extend(vks.iter().rev().map(|&v| Self::vk_event(v, false)));
        Self::send(&seq)
    }

    fn window_text(h: HWND) -> String {
        unsafe {
            let n = GetWindowTextLengthW(h);
            if n <= 0 {
                return String::new();
            }
            let mut buf = vec![0u16; n as usize + 1];
            let got = GetWindowTextW(h, &mut buf);
            String::from_utf16_lossy(&buf[..got.max(0) as usize])
        }
    }

    /// The program's file name without `.exe`, lower-cased: `chrome`, `notepad`.
    fn process_name(h: HWND) -> String {
        unsafe {
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, Some(&mut pid));
            let Ok(proc) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
                return String::new();
            };
            let mut buf = [0u16; 1024];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(
                proc,
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &mut len,
            )
            .is_ok();
            let _ = CloseHandle(proc);
            if !ok {
                return String::new();
            }
            let path = String::from_utf16_lossy(&buf[..len as usize]);
            Path::new(&path)
                .file_stem()
                .map(|s| s.to_string_lossy().to_lowercase())
                .unwrap_or_default()
        }
    }

    /// Is this a window a person would call "a window" (not a tool tip, hidden helper or a
    /// suspended Store app's ghost)?
    fn is_app_window(h: HWND) -> bool {
        unsafe {
            if !IsWindowVisible(h).as_bool() {
                return false;
            }
            let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
            if ex & WS_EX_TOOLWINDOW.0 != 0 && ex & WS_EX_APPWINDOW.0 == 0 {
                return false;
            }
            let mut cloaked = 0u32;
            if DwmGetWindowAttribute(
                h,
                DWMWA_CLOAKED,
                &mut cloaked as *mut u32 as *mut _,
                std::mem::size_of::<u32>() as u32,
            )
            .is_ok()
                && cloaked != 0
            {
                return false;
            }
            GetWindowTextLengthW(h) > 0
        }
    }

    fn window_rect(h: HWND) -> Rect {
        let (vx, vy, _, _) = virtual_screen();
        let mut r = RECT::default();
        unsafe {
            // The frame without the invisible resize borders, when the compositor knows it.
            let ok = DwmGetWindowAttribute(
                h,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                &mut r as *mut RECT as *mut _,
                std::mem::size_of::<RECT>() as u32,
            )
            .is_ok();
            if !ok {
                let _ = GetWindowRect(h, &mut r);
            }
        }
        Rect::new(
            r.left - vx,
            r.top - vy,
            (r.right - r.left).max(0) as u32,
            (r.bottom - r.top).max(0) as u32,
        )
    }

    fn info(h: HWND, active: HWND) -> WindowInfo {
        WindowInfo {
            id: id_of(h),
            title: Self::window_text(h),
            class: Self::process_name(h),
            rect: Self::window_rect(h),
            active: h == active,
        }
    }

    fn foreground() -> Option<HWND> {
        let h = unsafe { GetForegroundWindow() };
        (!h.0.is_null()).then_some(h)
    }
}

unsafe extern "system" fn collect_window(h: HWND, lparam: LPARAM) -> BOOL {
    unsafe {
        let list = &mut *(lparam.0 as *mut Vec<HWND>);
        list.push(h);
        BOOL(1)
    }
}

unsafe extern "system" fn collect_monitor(
    m: HMONITOR,
    _hdc: HDC,
    _r: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    unsafe {
        let list = &mut *(lparam.0 as *mut Vec<HMONITOR>);
        list.push(m);
        BOOL(1)
    }
}

/// Where each Start-menu shortcut lives, for `launch_app`.
fn start_menu_dirs() -> Vec<PathBuf> {
    let mut v = vec![];
    for (var, tail) in [
        ("APPDATA", r"Microsoft\Windows\Start Menu\Programs"),
        ("ProgramData", r"Microsoft\Windows\Start Menu\Programs"),
    ] {
        if let Some(base) = std::env::var_os(var) {
            v.push(PathBuf::from(base).join(tail));
        }
    }
    v
}

fn collect_shortcuts(dir: &Path, depth: u32, out: &mut Vec<(String, PathBuf)>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            if depth < 4 {
                collect_shortcuts(&p, depth + 1, out);
            }
        } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk"))
            && let Some(stem) = p.file_stem().and_then(|s| s.to_str())
        {
            out.push((stem.to_string(), p.clone()));
        }
    }
}

/// How well a shortcut called `name` matches the wanted name (0 = no match).
pub(crate) fn shortcut_score(name: &str, want: &str) -> u32 {
    let (n, w) = (name.to_lowercase(), want.to_lowercase());
    if n == w {
        100
    } else if n.starts_with(&format!("{w} ")) {
        70
    } else if n.split_whitespace().any(|x| x == w) {
        50
    } else if !w.is_empty() && n.contains(&w) {
        30
    } else {
        0
    }
}

/// Programs that ship with Windows and have no Start-menu shortcut file.
fn builtin_program(want: &str) -> Option<&'static str> {
    Some(match want.to_lowercase().as_str() {
        "calculator" | "calc" => "calc.exe",
        "notepad" => "notepad.exe",
        "paint" => "mspaint.exe",
        "command prompt" | "cmd" => "cmd.exe",
        "file explorer" | "explorer" | "files" => "explorer.exe",
        "task manager" => "taskmgr.exe",
        _ => return None,
    })
}

fn shell_open(target: &str) -> Result<()> {
    let verb = wide("open");
    let file = wide(target);
    let r = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(file.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    // ShellExecute reports success with a value greater than 32.
    if (r.0 as isize) > 32 {
        Ok(())
    } else {
        Err(Error::platform(format!(
            "Windows could not open '{target}' (code {})",
            r.0 as isize
        )))
    }
}

impl Platform for WindowsPlatform {
    fn name(&self) -> &str {
        "windows"
    }

    fn screen_info(&self) -> Result<ScreenInfo> {
        let (_, _, w, h) = virtual_screen();
        Ok(ScreenInfo {
            width: w,
            height: h,
        })
    }

    fn monitors(&self) -> Result<Vec<MonitorInfo>> {
        let (vx, vy, w, h) = virtual_screen();
        let mut handles: Vec<HMONITOR> = vec![];
        unsafe {
            let _ = EnumDisplayMonitors(
                None,
                None,
                Some(collect_monitor),
                LPARAM(&mut handles as *mut Vec<HMONITOR> as isize),
            );
        }
        let list: Vec<MonitorInfo> = handles
            .into_iter()
            .filter_map(|m| {
                let mut mi = MONITORINFOEXW::default();
                mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
                unsafe { GetMonitorInfoW(m, &mut mi as *mut MONITORINFOEXW as *mut MONITORINFO) }
                    .as_bool()
                    .then(|| {
                        let r = mi.monitorInfo.rcMonitor;
                        let len = mi.szDevice.iter().position(|&c| c == 0).unwrap_or(0);
                        let device = String::from_utf16_lossy(&mi.szDevice[..len]);
                        MonitorInfo {
                            index: 0,
                            name: device.trim_start_matches(r"\\.\").to_string(),
                            rect: Rect::new(
                                r.left - vx,
                                r.top - vy,
                                (r.right - r.left).max(0) as u32,
                                (r.bottom - r.top).max(0) as u32,
                            ),
                            primary: mi.monitorInfo.dwFlags & 1 != 0, // MONITORINFOF_PRIMARY
                        }
                    })
            })
            .collect();
        let list = monitors::normalize(list);
        Ok(if list.is_empty() {
            vec![MonitorInfo {
                index: 0,
                name: "screen".into(),
                rect: Rect::new(0, 0, w, h),
                primary: true,
            }]
        } else {
            list
        })
    }

    fn capture(&self, region: Option<Rect>) -> Result<Frame> {
        let (vx, vy, vw, vh) = virtual_screen();
        let full = Rect::new(0, 0, vw, vh);
        let r = match region {
            Some(r) => full
                .intersect(&r)
                .ok_or_else(|| Error::InvalidAction("region outside screen".into()))?,
            None => full,
        };
        let (w, h) = (r.width as i32, r.height as i32);
        unsafe {
            let screen = GetDC(None);
            if screen.is_invalid() {
                return Err(Error::platform("cannot get the screen"));
            }
            let mem = CreateCompatibleDC(Some(screen));
            let bmp = CreateCompatibleBitmap(screen, w, h);
            let old = SelectObject(mem, HGDIOBJ(bmp.0));
            // CAPTUREBLT includes layered windows, which overlays and many modern apps are.
            let blt = BitBlt(
                mem,
                0,
                0,
                w,
                h,
                Some(screen),
                vx + r.x,
                vy + r.y,
                SRCCOPY | CAPTUREBLT,
            );
            let mut bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // negative: top-down rows
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut px = vec![0u8; (w as usize) * (h as usize) * 4];
            let lines = GetDIBits(
                mem,
                bmp,
                0,
                h as u32,
                Some(px.as_mut_ptr() as *mut _),
                &mut bi,
                DIB_RGB_COLORS,
            );
            SelectObject(mem, old);
            let _ = DeleteObject(HGDIOBJ(bmp.0));
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
            blt.map_err(werr)?;
            if lines == 0 {
                return Err(Error::platform("could not read the screen bitmap"));
            }
            // BGRA (alpha unused) to RGBA, opaque.
            for p in px.as_chunks_mut::<4>().0 {
                p.swap(0, 2);
                p[3] = 255;
            }
            Frame::new(r.width, r.height, px)
        }
    }

    fn cursor_position(&self) -> Result<Point> {
        let (vx, vy, _, _) = virtual_screen();
        let mut p = windows::Win32::Foundation::POINT::default();
        unsafe { GetCursorPos(&mut p) }.map_err(werr)?;
        Ok(Point::new(p.x - vx, p.y - vy))
    }

    fn mouse_move(&self, to: Point) -> Result<()> {
        let (_, _, vw, vh) = virtual_screen();
        // Absolute coordinates are 0..=65535 across the virtual desktop.
        let norm = |v: i32, size: u32| -> i32 {
            let max = size.saturating_sub(1).max(1) as i64;
            ((v.clamp(0, max as i32) as i64 * 65535 + max / 2) / max) as i32
        };
        Self::send(&[Self::mouse_input(
            MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            norm(to.x, vw),
            norm(to.y, vh),
            0,
        )])
    }

    fn mouse_button(&self, button: MouseButton, down: bool) -> Result<()> {
        let flags = match (button, down) {
            (MouseButton::Left, true) => MOUSEEVENTF_LEFTDOWN,
            (MouseButton::Left, false) => MOUSEEVENTF_LEFTUP,
            (MouseButton::Right, true) => MOUSEEVENTF_RIGHTDOWN,
            (MouseButton::Right, false) => MOUSEEVENTF_RIGHTUP,
            (MouseButton::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
            (MouseButton::Middle, false) => MOUSEEVENTF_MIDDLEUP,
        };
        Self::send(&[Self::mouse_input(flags, 0, 0, 0)])
    }

    /// Post the click's mouse messages straight to the window under the point. Nothing moves the
    /// pointer or changes the foreground window. Classic controls and most toolkits act on these;
    /// windows that do not (UWP shells) are declined up front, and a window that ignores them
    /// anyway shows up as "nothing changed" on the next screenshot.
    fn background_click(&self, at: Point, button: MouseButton, count: u32) -> Result<bool> {
        let (vx, vy, _, _) = virtual_screen();
        let mut pt = windows::Win32::Foundation::POINT {
            x: at.x + vx,
            y: at.y + vy,
        };
        let hwnd = unsafe { WindowFromPoint(pt) };
        if hwnd.0.is_null() {
            return Ok(false);
        }
        // Never click our own overlay or app windows.
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid == std::process::id() {
            return Ok(false);
        }
        let mut class = [0u16; 128];
        let n = unsafe { GetClassNameW(hwnd, &mut class) }.max(0) as usize;
        if !crate::bgclick::class_takes_posted_clicks(&String::from_utf16_lossy(&class[..n])) {
            return Ok(false);
        }
        if !unsafe { ScreenToClient(hwnd, &mut pt) }.as_bool() {
            return Ok(false);
        }
        let lparam = LPARAM(crate::bgclick::mouse_lparam(pt.x, pt.y));
        // (down, double-click, up, held-button flag in wParam: MK_LBUTTON / MK_RBUTTON / MK_MBUTTON)
        let (down, dbl, up, held) = match button {
            MouseButton::Left => (WM_LBUTTONDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONUP, 0x0001),
            MouseButton::Right => (WM_RBUTTONDOWN, WM_RBUTTONDBLCLK, WM_RBUTTONUP, 0x0002),
            MouseButton::Middle => (WM_MBUTTONDOWN, WM_MBUTTONDBLCLK, WM_MBUTTONUP, 0x0010),
        };
        let post = |msg: u32, w: usize| unsafe { PostMessageW(Some(hwnd), msg, WPARAM(w), lparam) };
        // A refusal here is almost always UIPI (the window runs as administrator): decline, so
        // the caller can fall back to a normal click, which reports that properly.
        if post(WM_MOUSEMOVE, 0).is_err() {
            return Ok(false);
        }
        for i in 0..count.clamp(1, 3) {
            if i > 0 {
                std::thread::sleep(std::time::Duration::from_millis(40));
            }
            let first = if i == 0 { down } else { dbl };
            post(first, held).map_err(werr)?;
            post(up, 0).map_err(werr)?;
        }
        Ok(true)
    }

    fn scroll(&self, dx: i32, dy: i32) -> Result<()> {
        const NOTCH: i32 = 120; // WHEEL_DELTA
        let mut v = vec![];
        for _ in 0..dy.unsigned_abs().min(100) {
            // Positive dy scrolls down, which is a negative wheel delta.
            v.push(Self::mouse_input(
                MOUSEEVENTF_WHEEL,
                0,
                0,
                if dy > 0 { -NOTCH } else { NOTCH },
            ));
        }
        for _ in 0..dx.unsigned_abs().min(100) {
            v.push(Self::mouse_input(
                MOUSEEVENTF_HWHEEL,
                0,
                0,
                if dx > 0 { NOTCH } else { -NOTCH },
            ));
        }
        Self::send(&v)
    }

    fn key(&self, key: &str, down: bool) -> Result<()> {
        let mut chars = key.chars();
        if let (Some(c), None) = (chars.next(), chars.next()) {
            // A single character: ask the keyboard layout which key (and shift state) makes it.
            let mut units = [0u16; 2];
            let u = c.encode_utf16(&mut units);
            let scan = unsafe { VkKeyScanW(u[0]) };
            if scan != -1 && u.len() == 1 {
                let vk = (scan & 0xff) as u16;
                let state = ((scan >> 8) & 0xff) as u8;
                let mods: Vec<u16> = [(1u8, VK_SHIFT.0), (2u8, VK_CONTROL.0), (4u8, VK_MENU.0)]
                    .iter()
                    .filter(|(bit, _)| state & bit != 0)
                    .map(|(_, v)| *v)
                    .collect();
                let mut seq: Vec<INPUT> = vec![];
                if down {
                    seq.extend(mods.iter().map(|&m| Self::vk_event(m, true)));
                    seq.push(Self::vk_event(vk, true));
                } else {
                    seq.push(Self::vk_event(vk, false));
                    seq.extend(mods.iter().rev().map(|&m| Self::vk_event(m, false)));
                }
                return Self::send(&seq);
            }
        }
        let sym = keysym_for_name(key)
            .ok_or_else(|| Error::InvalidAction(format!("unknown key '{key}'")))?;
        let vk = vk_for_keysym(sym).first().copied().ok_or_else(|| {
            Error::InvalidAction(format!("key '{key}' is not available on Windows"))
        })?;
        Self::send(&[Self::vk_event(vk, down)])
    }

    fn type_text(&self, text: &str) -> Result<()> {
        // Unicode events type the character itself whatever the keyboard layout is. Enter and
        // Tab are real keys, because many controls act on them rather than on the characters.
        let mut seq: Vec<INPUT> = vec![];
        for c in text.chars() {
            match c {
                '\r' => {}
                '\n' => {
                    seq.push(Self::vk_event(0x0D, true));
                    seq.push(Self::vk_event(0x0D, false));
                }
                '\t' => {
                    seq.push(Self::vk_event(0x09, true));
                    seq.push(Self::vk_event(0x09, false));
                }
                c => {
                    let mut units = [0u16; 2];
                    for u in c.encode_utf16(&mut units) {
                        seq.push(Self::key_input(0, *u, KEYEVENTF_UNICODE));
                        seq.push(Self::key_input(0, *u, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
                    }
                }
            }
            // Keep each call modest so a long text does not overflow the system input queue.
            if seq.len() >= 200 {
                Self::send(&seq)?;
                seq.clear();
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }
        Self::send(&seq)
    }

    fn list_windows(&self) -> Result<Vec<WindowInfo>> {
        let active = unsafe { GetForegroundWindow() };
        let mut all: Vec<HWND> = vec![];
        unsafe {
            EnumWindows(
                Some(collect_window),
                LPARAM(&mut all as *mut Vec<HWND> as isize),
            )
            .map_err(werr)?;
        }
        // EnumWindows walks top to bottom in z-order, which is the order a person sees them in.
        Ok(all
            .into_iter()
            .filter(|h| Self::is_app_window(*h))
            .map(|h| Self::info(h, active))
            .collect())
    }

    fn active_window(&self) -> Result<Option<WindowInfo>> {
        Ok(Self::foreground()
            .filter(|h| Self::is_app_window(*h))
            .map(|h| Self::info(h, h)))
    }

    fn focus_window(&self, id: u64) -> Result<()> {
        let h = hwnd_of(id);
        unsafe {
            if !IsWindow(Some(h)).as_bool() {
                return Err(Error::InvalidAction("that window no longer exists".into()));
            }
            if IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            }
            if SetForegroundWindow(h).as_bool() {
                return Ok(());
            }
            // Windows only lets the foreground process hand focus on; a tap on Alt (which does
            // nothing on its own) makes this process eligible, then try again.
            let _ = Self::tap(&[VK_MENU.0]);
            if SetForegroundWindow(h).as_bool() {
                Ok(())
            } else {
                Err(Error::platform(
                    "Windows would not bring that window to the front",
                ))
            }
        }
    }

    fn clipboard_get(&self) -> Result<String> {
        let mut g = self.clipboard.lock().unwrap();
        if g.is_none() {
            *g = Some(arboard::Clipboard::new().map_err(werr)?);
        }
        match g.as_mut().unwrap().get_text() {
            Ok(t) => Ok(t),
            Err(arboard::Error::ContentNotAvailable) => Ok(String::new()),
            Err(e) => Err(werr(e)),
        }
    }

    fn clipboard_set(&self, text: &str) -> Result<()> {
        let mut g = self.clipboard.lock().unwrap();
        if g.is_none() {
            *g = Some(arboard::Clipboard::new().map_err(werr)?);
        }
        g.as_mut().unwrap().set_text(text.to_string()).map_err(werr)
    }

    fn open_url(&self, url: &str) -> Result<()> {
        let lower = url.to_ascii_lowercase();
        if !(lower.starts_with("http://") || lower.starts_with("https://")) {
            return Err(Error::Denied("only http(s) URLs can be opened".into()));
        }
        shell_open(url)
    }

    fn window_op(&self, op: WindowOp) -> Result<()> {
        if op == WindowOp::ShowDesktop {
            // Win+D toggles "show desktop", which is what the operation means.
            return Self::tap(&[VK_LWIN.0, 0x44]);
        }
        let Some(h) = Self::foreground().filter(|h| Self::is_app_window(*h)) else {
            return Err(Error::InvalidAction("there is no active window".into()));
        };
        unsafe {
            match op {
                WindowOp::Minimize => {
                    let _ = ShowWindow(h, SW_MINIMIZE);
                }
                WindowOp::Maximize => {
                    let _ = ShowWindow(h, SW_MAXIMIZE);
                }
                WindowOp::Restore => {
                    let _ = ShowWindow(h, SW_RESTORE);
                }
                // There is no system-wide fullscreen on Windows; F11 is what browsers, file
                // managers and most players use, and it toggles.
                WindowOp::Fullscreen | WindowOp::ExitFullscreen => return Self::tap(&[0x7A]),
                WindowOp::Close => {
                    PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0)).map_err(werr)?;
                }
                WindowOp::Focus | WindowOp::ShowDesktop => {}
            }
        }
        Ok(())
    }

    fn launch_app(&self, name: &str) -> Result<()> {
        let mut shortcuts = vec![];
        for d in start_menu_dirs() {
            collect_shortcuts(&d, 0, &mut shortcuts);
        }
        let best = shortcuts
            .iter()
            .map(|(n, p)| (shortcut_score(n, name), p))
            .filter(|(s, _)| *s > 0)
            .max_by_key(|(s, _)| *s);
        if let Some((_, path)) = best {
            return shell_open(&path.to_string_lossy());
        }
        if let Some(exe) = builtin_program(name) {
            return shell_open(exe);
        }
        Err(Error::platform(format!("no application named '{name}'")))
    }
}

/// Used by `doctor`: how many Start-menu shortcuts were found.
pub fn count_shortcuts() -> usize {
    let mut v = vec![];
    for d in start_menu_dirs() {
        collect_shortcuts(&d, 0, &mut v);
    }
    v.len()
}

/// The monitors right now, for the overlay (re-read each time so docking is picked up).
pub fn monitors_now() -> Vec<MonitorInfo> {
    WindowsPlatform::connect()
        .and_then(|p| p.monitors())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcut_names_are_ranked() {
        assert_eq!(shortcut_score("Firefox", "firefox"), 100);
        assert!(shortcut_score("Visual Studio Code", "code") > 0);
        assert!(
            shortcut_score("Firefox Private Browsing", "firefox")
                > shortcut_score("Mozilla Firefox", "fire")
        );
        assert_eq!(shortcut_score("Notepad", "word"), 0);
    }

    #[test]
    fn built_in_programs_are_known_by_friendly_names() {
        assert_eq!(builtin_program("Calculator"), Some("calc.exe"));
        assert_eq!(builtin_program("nothing like it"), None);
    }
}

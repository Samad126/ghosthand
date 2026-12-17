//! Windows surface: a layered, topmost, no-activate window painted with per-pixel alpha
//! (`UpdateLayeredWindow`), so the overlay is translucent and its edges are smooth.
//!
//! Click-through. A layered window lets clicks through its fully transparent pixels, but the
//! pixels we draw would catch them. So the window is `WS_EX_TRANSPARENT` (the whole window is
//! click-through, even to other processes) and a small timer drops that style only while the
//! pointer is inside one of the rectangles given to `set_input`, which is how the Stop, Allow,
//! Deny and mic buttons stay clickable.
//!
//! Threading. A window belongs to the thread that creates it, and that thread must pump its
//! messages. Each surface therefore owns a small thread that creates the window and runs the
//! message loop; the methods here only call thread-safe Win32 functions on the window handle.
//!
//! The window is excluded from screen capture (`WDA_EXCLUDEFROMCAPTURE`), so the agent never
//! sees its own overlay in a screenshot.

use super::SurfaceEvent;
use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use tiny_skia::Pixmap;
use veilrig_core::geometry::Rect;
use veilrig_core::monitors::MonitorInfo;
use veilrig_core::{Error, Point, Result};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, HBITMAP,
    HDC, HGDIOBJ, ReleaseDC, SelectObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWL_EXSTYLE, GetCursorPos,
    GetMessageW, GetWindowLongW, HWND_TOPMOST, MA_NOACTIVATE, MSG, PostMessageW, PostQuitMessage,
    RegisterClassExW, SW_HIDE, SW_SHOWNA, SWP_NOACTIVATE, SWP_NOSIZE, SetTimer,
    SetWindowDisplayAffinity, SetWindowLongW, SetWindowPos, ShowWindow, TranslateMessage,
    ULW_ALPHA, UpdateLayeredWindow, WDA_EXCLUDEFROMCAPTURE, WM_CLOSE, WM_DESTROY, WM_LBUTTONDOWN,
    WM_MOUSEACTIVATE, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{PCWSTR, w};

fn we(e: impl std::fmt::Display) -> Error {
    Error::platform(e)
}

/// The size of the whole virtual desktop, in physical pixels.
pub fn screen_size(_display: Option<&str>) -> Result<(u32, u32)> {
    let (_, _, w, h) = veilrig_platform::win32::virtual_screen();
    Ok((w, h))
}

/// State shared between a surface and its window procedure (which runs on the surface's thread).
struct Shared {
    events: Sender<SurfaceEvent>,
    /// Click-accepting rectangles, in window coordinates.
    input: Mutex<Vec<Rect>>,
    /// The window's top-left on the virtual screen (physical pixels, raw Win32 coordinates).
    origin: Mutex<(i32, i32)>,
}

thread_local! {
    /// Set on the window's own thread before the window is created.
    static SHARED: RefCell<Option<Arc<Shared>>> = const { RefCell::new(None) };
}

/// A window handle that may be used from any thread (the Win32 functions used on it are all
/// thread-safe).
#[derive(Clone, Copy)]
struct Handle(HWND);
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

const TIMER_ID: usize = 1;

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
            WM_LBUTTONDOWN => {
                let x = (lp.0 & 0xffff) as i16 as i32;
                let y = ((lp.0 >> 16) & 0xffff) as i16 as i32;
                SHARED.with(|s| {
                    if let Some(sh) = s.borrow().as_ref() {
                        let _ = sh.events.send(SurfaceEvent::Press(Point::new(x, y)));
                    }
                });
                return LRESULT(0);
            }
            WM_TIMER if wp.0 == TIMER_ID => {
                SHARED.with(|s| {
                    if let Some(sh) = s.borrow().as_ref() {
                        let mut p = POINT::default();
                        if GetCursorPos(&mut p).is_err() {
                            return;
                        }
                        let (ox, oy) = *sh.origin.lock().unwrap();
                        let inside = sh
                            .input
                            .lock()
                            .unwrap()
                            .iter()
                            .any(|r| r.contains(Point::new(p.x - ox, p.y - oy)));
                        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
                        let want = if inside {
                            ex & !WS_EX_TRANSPARENT.0
                        } else {
                            ex | WS_EX_TRANSPARENT.0
                        };
                        if want != ex {
                            SetWindowLongW(hwnd, GWL_EXSTYLE, want as i32);
                        }
                    }
                });
                return LRESULT(0);
            }
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                return LRESULT(0);
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

fn register_class() -> Result<PCWSTR> {
    static ONCE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let name = w!("VeilrigOverlay");
    let ok = *ONCE.get_or_init(|| unsafe {
        let Ok(hinst) = GetModuleHandleW(PCWSTR::null()) else {
            return false;
        };
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: name,
            ..Default::default()
        };
        RegisterClassExW(&wc) != 0
    });
    if ok {
        Ok(name)
    } else {
        Err(Error::platform("cannot register the overlay window class"))
    }
}

pub struct Surface {
    pub w: u32,
    pub h: u32,
    pub screen: (u32, u32),
    hwnd: Handle,
    shared: Arc<Shared>,
    events: Receiver<SurfaceEvent>,
    thread: Option<std::thread::JoinHandle<()>>,
    /// The off-screen bitmap the pixels are copied into before they are handed to Windows.
    mem: HDC,
    dib: HBITMAP,
    bits: *mut u8,
    old: HGDIOBJ,
    shown: bool,
}

// The raw pointer and GDI handles are only used from the thread that owns the surface.
unsafe impl Send for Surface {}

impl Surface {
    /// `interactive` surfaces receive mouse presses (see [`Surface::events`]).
    pub fn new(_display: Option<&str>, w: u32, h: u32, interactive: bool) -> Result<Self> {
        veilrig_platform::win32::ensure_dpi_aware();
        register_class()?;
        let (tx, events) = mpsc::channel();
        let shared = Arc::new(Shared {
            events: tx,
            input: Mutex::new(vec![]),
            origin: Mutex::new((0, 0)),
        });
        let (ready_tx, ready_rx) = mpsc::channel::<std::result::Result<Handle, String>>();
        let sh = shared.clone();
        let thread = std::thread::Builder::new()
            .name("veilrig-overlay-window".into())
            .spawn(move || unsafe {
                SHARED.with(|s| *s.borrow_mut() = Some(sh));
                let created = CreateWindowExW(
                    WS_EX_LAYERED
                        | WS_EX_TOPMOST
                        | WS_EX_TOOLWINDOW
                        | WS_EX_NOACTIVATE
                        | WS_EX_TRANSPARENT,
                    w!("VeilrigOverlay"),
                    PCWSTR::null(),
                    WS_POPUP,
                    0,
                    0,
                    w as i32,
                    h as i32,
                    None,
                    None,
                    GetModuleHandleW(PCWSTR::null()).ok().map(Into::into),
                    None,
                );
                let hwnd = match created {
                    Ok(h) => h,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e.to_string()));
                        return;
                    }
                };
                // Keep the overlay out of screenshots. (Windows 10 2004 and later; older
                // versions simply show it, which is harmless.)
                let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
                let _ = SetTimer(Some(hwnd), TIMER_ID, 30, None);
                let _ = ready_tx.send(Ok(Handle(hwnd)));
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            })
            .map_err(we)?;
        let hwnd = ready_rx
            .recv()
            .map_err(|_| Error::platform("the overlay window thread ended early"))?
            .map_err(|e| Error::platform(format!("cannot create the overlay window: {e}")))?;

        // The bitmap Windows composites from: 32-bit, top-down, premultiplied BGRA.
        let (mem, dib, bits, old) = unsafe {
            let screen_dc = GetDC(None);
            let mem = CreateCompatibleDC(Some(screen_dc));
            let bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w as i32,
                    biHeight: -(h as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let dib = CreateDIBSection(Some(screen_dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0)
                .map_err(we);
            ReleaseDC(None, screen_dc);
            let dib = dib?;
            let old = SelectObject(mem, HGDIOBJ(dib.0));
            (mem, dib, bits as *mut u8, old)
        };
        let _ = interactive; // every surface can receive presses; only `set_input` areas do
        Ok(Self {
            w,
            h,
            screen: screen_size(None)?,
            hwnd,
            shared,
            events,
            thread: Some(thread),
            mem,
            dib,
            bits,
            old,
            shown: false,
        })
    }

    /// Paint `pm` (must be `w`×`h`).
    pub fn present(&mut self, pm: &Pixmap) -> Result<()> {
        debug_assert_eq!((pm.width(), pm.height()), (self.w, self.h));
        if self.bits.is_null() {
            return Err(Error::platform("no overlay bitmap"));
        }
        let n = (self.w as usize) * (self.h as usize) * 4;
        // tiny-skia is premultiplied RGBA; Windows wants premultiplied BGRA.
        let dst = unsafe { std::slice::from_raw_parts_mut(self.bits, n) };
        for (d, s) in dst
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(pm.data().as_chunks::<4>().0)
        {
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = s[3];
        }
        unsafe {
            let screen_dc = GetDC(None);
            let size = SIZE {
                cx: self.w as i32,
                cy: self.h as i32,
            };
            let src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let r = UpdateLayeredWindow(
                self.hwnd.0,
                Some(screen_dc),
                None,
                Some(&size),
                Some(self.mem),
                Some(&src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            ReleaseDC(None, screen_dc);
            r.map_err(we)
        }
    }

    pub fn move_to(&mut self, x: i32, y: i32) -> Result<()> {
        let (vx, vy, _, _) = veilrig_platform::win32::virtual_screen();
        let (rx, ry) = (x + vx, y + vy);
        *self.shared.origin.lock().unwrap() = (rx, ry);
        unsafe {
            SetWindowPos(
                self.hwnd.0,
                Some(HWND_TOPMOST),
                rx,
                ry,
                0,
                0,
                SWP_NOSIZE | SWP_NOACTIVATE,
            )
        }
        .map_err(we)
    }

    pub fn show(&mut self) -> Result<()> {
        unsafe {
            let _ = ShowWindow(self.hwnd.0, SW_SHOWNA);
            // Stay above windows that became topmost after us.
            let _ = SetWindowPos(
                self.hwnd.0,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                windows::Win32::UI::WindowsAndMessaging::SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
        self.shown = true;
        Ok(())
    }

    pub fn hide(&mut self) -> Result<()> {
        if self.shown {
            unsafe {
                let _ = ShowWindow(self.hwnd.0, SW_HIDE);
            }
            self.shown = false;
        }
        Ok(())
    }

    /// Where the real mouse pointer is.
    pub fn pointer(&self) -> Option<Point> {
        let (vx, vy, _, _) = veilrig_platform::win32::virtual_screen();
        let mut p = POINT::default();
        unsafe { GetCursorPos(&mut p) }.ok()?;
        Some(Point::new(p.x - vx, p.y - vy))
    }

    /// The monitors right now (re-read each time so docking/undocking is picked up).
    pub fn monitors(&self) -> Vec<MonitorInfo> {
        veilrig_platform::win32::monitors_now()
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

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            let _ = PostMessageW(Some(self.hwnd.0), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        unsafe {
            SelectObject(self.mem, self.old);
            let _ = DeleteObject(HGDIOBJ(self.dib.0));
            let _ = DeleteDC(self.mem);
        }
    }
}

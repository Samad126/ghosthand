//! A native, click-through screen overlay for X11.
//!
//! The AI cursor ([`cursor`]) and the top bar ([`bar`]) are separate small windows so they can
//! animate cheaply; this window carries boxes, arrows, captions.
//!
//! One override-redirect window covers the screen. Its **bounding shape** is cut to exactly the
//! pixels we draw (so it works without a compositing manager and never hides your desktop),
//! and its **input shape** is empty except for the Stop button, so everything else clicks through.

pub mod bar;
pub mod cursor;
pub mod font;
pub mod md;
pub mod render;
pub mod surface;

use ghosthand_core::geometry::Rect;
use ghosthand_core::overlay::{Overlay, OverlayId, OverlayItem};
use ghosthand_core::{Error, Result};
use render::{pack_mask, render as render_scene, stop_button_rect, to_zpixmap, Scene};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::shape::{self, ConnectionExt as _, SK, SO};
use x11rb::protocol::xproto::{
    self, ConnectionExt as _, CreateGCAux, CreateWindowAux, EventMask, ImageFormat, WindowClass,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;

/// How long a click highlight stays on screen.
const HIGHLIGHT_TTL: Duration = Duration::from_millis(700);

enum Cmd {
    Draw(OverlayId, OverlayItem),
    Remove(OverlayId),
    Clear,
    Stop,
}

type StopCallback = Box<dyn Fn() + Send + Sync>;
type ConfirmCallback = Box<dyn Fn(bool) + Send + Sync>;
type MuteCallback = Box<dyn Fn() + Send + Sync>;

pub struct X11Overlay {
    cursor: cursor::AiCursor,
    bar: bar::TopBar,
    tx: Mutex<mpsc::Sender<Cmd>>,
    next_id: AtomicU64,
    on_stop: Arc<Mutex<Option<StopCallback>>>,
    on_confirm: Arc<Mutex<Option<ConfirmCallback>>>,
    on_mute: Arc<Mutex<Option<MuteCallback>>>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl X11Overlay {
    /// Connect to `display` (or `$DISPLAY`) and start the overlay thread.
    pub fn start(display: Option<&str>) -> Result<Arc<Self>> {
        let (conn, screen_num) = RustConnection::connect(display).map_err(Error::platform)?;
        conn.extension_information(shape::X11_EXTENSION_NAME)
            .map_err(Error::platform)?
            .ok_or_else(|| {
                Error::Unsupported("X SHAPE extension is required for the overlay".into())
            })?;
        let (tx, rx) = mpsc::channel();
        let on_stop: Arc<Mutex<Option<StopCallback>>> = Arc::new(Mutex::new(None));
        let cursor = cursor::AiCursor::start(display)?;
        let on_confirm: Arc<Mutex<Option<ConfirmCallback>>> = Arc::new(Mutex::new(None));
        let on_mute: Arc<Mutex<Option<MuteCallback>>> = Arc::new(Mutex::new(None));
        let bar = bar::TopBar::start(
            display,
            on_stop.clone(),
            on_confirm.clone(),
            on_mute.clone(),
        )?;
        let cb = on_stop.clone();
        let handle = std::thread::Builder::new()
            .name("ghosthand-overlay".into())
            .spawn(move || {
                if let Err(e) = run(conn, screen_num, rx, cb) {
                    tracing::error!("overlay stopped: {e}");
                }
            })
            .map_err(Error::platform)?;
        Ok(Arc::new(Self {
            cursor,
            bar,
            tx: Mutex::new(tx),
            next_id: AtomicU64::new(1),
            on_stop,
            on_confirm,
            on_mute,
            thread: Mutex::new(Some(handle)),
        }))
    }

    fn send(&self, c: Cmd) -> Result<()> {
        self.tx
            .lock()
            .unwrap()
            .send(c)
            .map_err(|_| Error::platform("overlay thread is not running"))
    }

    /// Called (on the overlay thread) when the user clicks the on-screen Stop button.
    pub fn on_stop(&self, f: impl Fn() + Send + Sync + 'static) {
        *self.on_stop.lock().unwrap() = Some(Box::new(f));
    }

    /// Called (on the overlay thread) when the user clicks Allow (`true`) or Deny (`false`) on a
    /// question shown with [`set_confirm`](Self::set_confirm).
    pub fn on_confirm(&self, f: impl Fn(bool) + Send + Sync + 'static) {
        *self.on_confirm.lock().unwrap() = Some(Box::new(f));
    }

    /// Called (on the overlay thread) when the user clicks "Stop listening" in the top bar.
    pub fn on_stop_listening(&self, f: impl Fn() + Send + Sync + 'static) {
        *self.on_mute.lock().unwrap() = Some(Box::new(f));
    }

    /// Ask a question in the top bar with Allow / Deny buttons; `None` takes it away.
    pub fn set_confirm(&self, question: Option<String>) {
        self.bar.set_prompt(question);
    }

    /// Show or hide the Stop button in the top bar (the only part of the overlay that takes clicks).
    pub fn set_stop_button(&self, visible: bool) -> Result<()> {
        self.bar.set_stop_visible(visible);
        Ok(())
    }

    /// Show the pulsing mic indicator in the top bar (voice mode).
    pub fn set_listening(&self, on: bool) {
        self.bar.set_listening(on);
    }

    /// Stop the overlay thread and remove the window.
    pub fn shutdown(&self) {
        let _ = self.send(Cmd::Stop);
        if let Some(h) = self.thread.lock().unwrap().take() {
            let _ = h.join();
        }
    }
}

impl Drop for X11Overlay {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl Overlay for X11Overlay {
    fn draw(&self, item: OverlayItem) -> Result<OverlayId> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        match item {
            OverlayItem::Cursor { at } => self.cursor.move_to(at),
            OverlayItem::Click { at } => self.cursor.click(at),
            OverlayItem::Focus { rect } => self.bar.place_on(Some(rect)),
            OverlayItem::Bar { text } | OverlayItem::Status { text } => self.bar.set_text(text),
            OverlayItem::Reply { text } => self.bar.set_reply(Some(text)),
            other => self.send(Cmd::Draw(id, other))?,
        }
        Ok(id)
    }
    fn remove(&self, id: OverlayId) -> Result<()> {
        self.send(Cmd::Remove(id))
    }
    fn clear(&self) -> Result<()> {
        self.cursor.hide();
        self.bar.set_text("");
        self.bar.set_reply(None);
        self.send(Cmd::Clear)
    }
}

struct Live {
    id: OverlayId,
    item: OverlayItem,
    expires: Option<Instant>,
}

fn xe(e: impl std::fmt::Display) -> Error {
    Error::platform(e)
}

fn run(
    conn: RustConnection,
    screen_num: usize,
    rx: mpsc::Receiver<Cmd>,
    on_stop: Arc<Mutex<Option<StopCallback>>>,
) -> Result<()> {
    let setup = conn.setup();
    let screen = setup.roots[screen_num].clone();
    let (w, h) = (
        screen.width_in_pixels as u32,
        screen.height_in_pixels as u32,
    );
    let masks = screen
        .allowed_depths
        .iter()
        .flat_map(|d| d.visuals.iter())
        .find(|v| v.visual_id == screen.root_visual)
        .map(|v| (v.red_mask, v.green_mask, v.blue_mask))
        .unwrap_or((0xff0000, 0x00ff00, 0x0000ff));
    let fmt = setup
        .pixmap_formats
        .iter()
        .find(|f| f.depth == screen.root_depth)
        .ok_or_else(|| xe("no pixmap format for root depth"))?;
    let bpp = fmt.bits_per_pixel as usize;
    if bpp != 24 && bpp != 32 {
        return Err(Error::Unsupported(format!("{bpp}-bit displays")));
    }
    let z_stride =
        (w as usize * bpp).div_ceil(fmt.scanline_pad as usize) * fmt.scanline_pad as usize / 8;
    let msb_img = setup.image_byte_order == xproto::ImageOrder::MSB_FIRST;
    let bit_pad = setup.bitmap_format_scanline_pad as usize;
    let bit_lsb = setup.bitmap_format_bit_order == xproto::ImageOrder::LSB_FIRST;

    let win = conn.generate_id().map_err(xe)?;
    conn.create_window(
        screen.root_depth,
        win,
        screen.root,
        0,
        0,
        w as u16,
        h as u16,
        0,
        WindowClass::INPUT_OUTPUT,
        0,
        &CreateWindowAux::new()
            .override_redirect(1)
            .event_mask(EventMask::BUTTON_PRESS | EventMask::EXPOSURE),
    )
    .map_err(xe)?;
    let gc = conn.generate_id().map_err(xe)?;
    conn.create_gc(gc, win, &CreateGCAux::new()).map_err(xe)?;
    let mask_pm = conn.generate_id().map_err(xe)?;
    conn.create_pixmap(1, mask_pm, win, w as u16, h as u16)
        .map_err(xe)?;
    let mask_gc = conn.generate_id().map_err(xe)?;
    conn.create_gc(
        mask_gc,
        mask_pm,
        &CreateGCAux::new().foreground(1).background(0),
    )
    .map_err(xe)?;
    // Click-through until we know better.
    conn.shape_rectangles(
        SO::SET,
        SK::INPUT,
        xproto::ClipOrdering::UNSORTED,
        win,
        0,
        0,
        &[],
    )
    .map_err(xe)?;
    conn.flush().map_err(xe)?;

    let mut items: Vec<Live> = vec![];
    let stop_button = false; // the Stop button lives in the top bar now
    let mut dirty = true;
    let mut mapped = false;
    let mut last_image: Option<Vec<u8>> = None;

    let put_strips = |drawable: u32,
                      gc: u32,
                      depth: u8,
                      format: ImageFormat,
                      data: &[u8],
                      stride: usize|
     -> Result<()> {
        let rows_per = (512 * 1024 / stride.max(1)).clamp(1, h as usize);
        let mut y = 0usize;
        while y < h as usize {
            let n = rows_per.min(h as usize - y);
            conn.put_image(
                format,
                drawable,
                gc,
                w as u16,
                n as u16,
                0,
                y as i16,
                0,
                depth,
                &data[y * stride..(y + n) * stride],
            )
            .map_err(xe)?;
            y += n;
        }
        Ok(())
    };

    loop {
        let timeout = if dirty {
            Duration::ZERO
        } else {
            Duration::from_millis(15)
        };
        match rx.recv_timeout(timeout) {
            Ok(first) => {
                let mut cmds = vec![first];
                // Coalesce bursts of commands before repainting.
                while let Ok(more) = rx.try_recv() {
                    cmds.push(more);
                }
                for cmd in cmds {
                    match cmd {
                        Cmd::Draw(id, item) => {
                            if matches!(item, OverlayItem::Status { .. }) {
                                items.retain(|l| !matches!(l.item, OverlayItem::Status { .. }));
                            }
                            let expires = matches!(item, OverlayItem::Highlight { .. })
                                .then(|| Instant::now() + HIGHLIGHT_TTL);
                            items.push(Live { id, item, expires });
                        }
                        Cmd::Remove(id) => items.retain(|l| l.id != id),
                        Cmd::Clear => items.clear(),
                        Cmd::Stop => {
                            let _ = conn.destroy_window(win);
                            let _ = conn.flush();
                            return Ok(());
                        }
                    }
                }
                dirty = true;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }

        let now = Instant::now();
        let before = items.len();
        items.retain(|l| l.expires.is_none_or(|t| t > now));
        if items.len() != before {
            dirty = true;
        }

        if dirty {
            dirty = false;
            let visible: Vec<OverlayItem> = items.iter().map(|l| l.item.clone()).collect();
            let scene = Scene {
                items: &visible,
                stop_button,
            };
            let pm =
                render_scene(&scene, w, h).ok_or_else(|| xe("cannot allocate overlay buffer"))?;
            if render::is_empty(&pm) {
                if mapped {
                    conn.unmap_window(win).map_err(xe)?;
                    mapped = false;
                }
                last_image = None;
            } else {
                let (bits, bstride) = pack_mask(&pm, bit_pad, bit_lsb);
                put_strips(mask_pm, mask_gc, 1, ImageFormat::XY_BITMAP, &bits, bstride)?;
                conn.shape_mask(SO::SET, SK::BOUNDING, win, 0, 0, mask_pm)
                    .map_err(xe)?;
                let input: Vec<xproto::Rectangle> = if stop_button {
                    let r = stop_button_rect(w, h);
                    vec![xproto::Rectangle {
                        x: r.x as i16,
                        y: r.y as i16,
                        width: r.width as u16,
                        height: r.height as u16,
                    }]
                } else {
                    vec![]
                };
                conn.shape_rectangles(
                    SO::SET,
                    SK::INPUT,
                    xproto::ClipOrdering::UNSORTED,
                    win,
                    0,
                    0,
                    &input,
                )
                .map_err(xe)?;
                let img = to_zpixmap(&pm, masks, bpp, msb_img, z_stride);
                if !mapped {
                    conn.map_window(win).map_err(xe)?;
                    mapped = true;
                }
                conn.configure_window(
                    win,
                    &xproto::ConfigureWindowAux::new().stack_mode(xproto::StackMode::ABOVE),
                )
                .map_err(xe)?;
                put_strips(
                    win,
                    gc,
                    screen.root_depth,
                    ImageFormat::Z_PIXMAP,
                    &img,
                    z_stride,
                )?;
                last_image = Some(img);
            }
            conn.flush().map_err(xe)?;
        }

        // X events: Stop-button clicks and expose repaints.
        while let Some(ev) = conn.poll_for_event().map_err(xe)? {
            match ev {
                Event::ButtonPress(b) => {
                    if stop_button {
                        let r: Rect = stop_button_rect(w, h);
                        if r.contains(ghosthand_core::Point::new(
                            b.event_x as i32,
                            b.event_y as i32,
                        )) {
                            if let Some(cb) = on_stop.lock().unwrap().as_ref() {
                                cb();
                            }
                        }
                    }
                }
                Event::Expose(_) => {
                    if let (true, Some(img)) = (mapped, &last_image) {
                        put_strips(
                            win,
                            gc,
                            screen.root_depth,
                            ImageFormat::Z_PIXMAP,
                            img,
                            z_stride,
                        )?;
                        conn.flush().map_err(xe)?;
                    }
                }
                _ => {}
            }
        }
    }
    let _ = conn.destroy_window(win);
    let _ = conn.flush();
    Ok(())
}

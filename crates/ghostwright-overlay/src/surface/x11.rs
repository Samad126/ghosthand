//! A small, shaped, always-on-top X11 window that can be moved and repainted cheaply.
//! Both the AI cursor and the top bar are built on it.

use crate::render::{pack_mask, to_zpixmap};
use ghostwright_core::geometry::Rect;
use ghostwright_core::{Error, Result};
use tiny_skia::Pixmap;
use x11rb::connection::Connection;
use x11rb::protocol::shape::{self, ConnectionExt as _, SK, SO};
use x11rb::protocol::xproto::{
    self, ConnectionExt as _, CreateGCAux, CreateWindowAux, EventMask, ImageFormat, WindowClass,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;

use super::SurfaceEvent;

fn xe(e: impl std::fmt::Display) -> Error {
    Error::platform(e)
}

pub struct Surface {
    conn: RustConnection,
    win: u32,
    gc: u32,
    mask_pm: u32,
    mask_gc: u32,
    depth: u8,
    masks: (u32, u32, u32),
    bpp: usize,
    z_pad: usize,
    msb_img: bool,
    bit_pad: usize,
    bit_lsb: bool,
    pub w: u32,
    pub h: u32,
    pub screen: (u32, u32),
    root: u32,
    mapped: bool,
    last: Option<Vec<u8>>,
}

impl Surface {
    /// `interactive` surfaces receive mouse presses (see [`Surface::events`]).
    pub fn new(display: Option<&str>, w: u32, h: u32, interactive: bool) -> Result<Self> {
        let events = if interactive {
            EventMask::BUTTON_PRESS | EventMask::EXPOSURE
        } else {
            EventMask::EXPOSURE
        };
        let (conn, n) = RustConnection::connect(display).map_err(xe)?;
        use x11rb::connection::RequestConnection;
        conn.extension_information(shape::X11_EXTENSION_NAME)
            .map_err(xe)?
            .ok_or_else(|| {
                Error::Unsupported("X SHAPE extension is required for the overlay".into())
            })?;
        let setup = conn.setup();
        let screen = setup.roots[n].clone();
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
            .ok_or_else(|| xe("no pixmap format"))?;
        let bpp = fmt.bits_per_pixel as usize;
        if bpp != 24 && bpp != 32 {
            return Err(Error::Unsupported(format!("{bpp}-bit displays")));
        }
        let z_pad = fmt.scanline_pad as usize;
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
                .event_mask(events),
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
        Ok(Self {
            conn,
            win,
            gc,
            mask_pm,
            mask_gc,
            depth: screen.root_depth,
            masks,
            bpp,
            z_pad,
            msb_img,
            bit_pad,
            bit_lsb,
            w,
            h,
            screen: (
                screen.width_in_pixels as u32,
                screen.height_in_pixels as u32,
            ),
            root: screen.root,
            mapped: false,
            last: None,
        })
    }

    fn put(
        &self,
        drawable: u32,
        gc: u32,
        depth: u8,
        fmt: ImageFormat,
        data: &[u8],
        stride: usize,
    ) -> Result<()> {
        let rows_per = (512 * 1024 / stride.max(1)).clamp(1, self.h as usize);
        let mut y = 0usize;
        while y < self.h as usize {
            let n = rows_per.min(self.h as usize - y);
            self.conn
                .put_image(
                    fmt,
                    drawable,
                    gc,
                    self.w as u16,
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
    }

    /// Paint `pm` (must be `w`×`h`): alpha ≥ 50 % becomes part of the window shape.
    pub fn present(&mut self, pm: &Pixmap) -> Result<()> {
        debug_assert_eq!((pm.width(), pm.height()), (self.w, self.h));
        let (bits, bstride) = pack_mask(pm, self.bit_pad, self.bit_lsb);
        self.put(
            self.mask_pm,
            self.mask_gc,
            1,
            ImageFormat::XY_BITMAP,
            &bits,
            bstride,
        )?;
        self.conn
            .shape_mask(SO::SET, SK::BOUNDING, self.win, 0, 0, self.mask_pm)
            .map_err(xe)?;
        let stride = (self.w as usize * self.bpp).div_ceil(self.z_pad) * self.z_pad / 8;
        let img = to_zpixmap(pm, self.masks, self.bpp, self.msb_img, stride);
        self.put(
            self.win,
            self.gc,
            self.depth,
            ImageFormat::Z_PIXMAP,
            &img,
            stride,
        )?;
        self.last = Some(img);
        self.conn.flush().map_err(xe)
    }

    pub fn move_to(&mut self, x: i32, y: i32) -> Result<()> {
        self.conn
            .configure_window(self.win, &xproto::ConfigureWindowAux::new().x(x).y(y))
            .map_err(xe)?;
        self.conn.flush().map_err(xe)
    }

    pub fn show(&mut self) -> Result<()> {
        if !self.mapped {
            self.conn.map_window(self.win).map_err(xe)?;
            self.mapped = true;
            // Drawing to an unmapped window is discarded by X, so repaint what we last rendered.
            if let Some(img) = self.last.clone() {
                let stride = (self.w as usize * self.bpp).div_ceil(self.z_pad) * self.z_pad / 8;
                self.put(
                    self.win,
                    self.gc,
                    self.depth,
                    ImageFormat::Z_PIXMAP,
                    &img,
                    stride,
                )?;
            }
        }
        self.conn
            .configure_window(
                self.win,
                &xproto::ConfigureWindowAux::new().stack_mode(xproto::StackMode::ABOVE),
            )
            .map_err(xe)?;
        self.conn.flush().map_err(xe)
    }

    pub fn hide(&mut self) -> Result<()> {
        if self.mapped {
            self.conn.unmap_window(self.win).map_err(xe)?;
            self.mapped = false;
            self.conn.flush().map_err(xe)?;
        }
        Ok(())
    }

    /// Where the real mouse pointer is.
    pub fn pointer(&self) -> Option<ghostwright_core::Point> {
        let r = self.conn.query_pointer(self.root).ok()?.reply().ok()?;
        Some(ghostwright_core::Point::new(
            r.root_x as i32,
            r.root_y as i32,
        ))
    }

    /// The monitors right now (re-read each time so docking/undocking is picked up).
    pub fn monitors(&self) -> Vec<ghostwright_core::monitors::MonitorInfo> {
        ghostwright_platform::x11::detect_monitors(&self.conn, self.root, self.screen)
    }

    pub fn is_shown(&self) -> bool {
        self.mapped
    }

    /// Rectangles (window coordinates) that accept clicks; everything else clicks through.
    pub fn set_input(&mut self, rects: &[Rect]) -> Result<()> {
        let rs: Vec<xproto::Rectangle> = rects
            .iter()
            .map(|r| xproto::Rectangle {
                x: r.x as i16,
                y: r.y as i16,
                width: r.width as u16,
                height: r.height as u16,
            })
            .collect();
        self.conn
            .shape_rectangles(
                SO::SET,
                SK::INPUT,
                xproto::ClipOrdering::UNSORTED,
                self.win,
                0,
                0,
                &rs,
            )
            .map_err(xe)?;
        self.conn.flush().map_err(xe)
    }

    /// Drain pending events; repaints the last image on `Expose`. Only mouse presses are
    /// reported.
    pub fn events(&mut self) -> Result<Vec<SurfaceEvent>> {
        let mut out = vec![];
        while let Some(ev) = self.conn.poll_for_event().map_err(xe)? {
            match ev {
                Event::Expose(_) => {
                    if let (true, Some(img)) = (self.mapped, self.last.clone()) {
                        let stride =
                            (self.w as usize * self.bpp).div_ceil(self.z_pad) * self.z_pad / 8;
                        self.put(
                            self.win,
                            self.gc,
                            self.depth,
                            ImageFormat::Z_PIXMAP,
                            &img,
                            stride,
                        )?;
                        self.conn.flush().map_err(xe)?;
                    }
                }
                Event::ButtonPress(b) => out.push(SurfaceEvent::Press(
                    ghostwright_core::Point::new(b.event_x as i32, b.event_y as i32),
                )),
                _ => {}
            }
        }
        Ok(out)
    }
}

/// The size of the whole desktop, in pixels.
pub fn screen_size(display: Option<&str>) -> Result<(u32, u32)> {
    let (conn, n) = RustConnection::connect(display).map_err(xe)?;
    let s = &conn.setup().roots[n];
    Ok((s.width_in_pixels as u32, s.height_in_pixels as u32))
}

impl Drop for Surface {
    fn drop(&mut self) {
        let _ = self.conn.destroy_window(self.win);
        let _ = self.conn.flush();
    }
}

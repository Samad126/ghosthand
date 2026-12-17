//! Placeholder surface for operating systems whose overlay is not written yet: creating one
//! fails with a clear error, so the agent runs without an overlay.

use super::SurfaceEvent;
use ghostwright_core::geometry::Rect;
use ghostwright_core::monitors::MonitorInfo;
use ghostwright_core::{Error, Point, Result};
use tiny_skia::Pixmap;

fn nope<T>() -> Result<T> {
    Err(Error::Unsupported(
        "the on-screen overlay is not available on this operating system yet".into(),
    ))
}

pub struct Surface {
    pub w: u32,
    pub h: u32,
    pub screen: (u32, u32),
}

impl Surface {
    pub fn new(_display: Option<&str>, _w: u32, _h: u32, _interactive: bool) -> Result<Self> {
        nope()
    }
    pub fn present(&mut self, _pm: &Pixmap) -> Result<()> {
        nope()
    }
    pub fn move_to(&mut self, _x: i32, _y: i32) -> Result<()> {
        nope()
    }
    pub fn show(&mut self) -> Result<()> {
        nope()
    }
    pub fn hide(&mut self) -> Result<()> {
        nope()
    }
    pub fn pointer(&self) -> Option<Point> {
        None
    }
    pub fn monitors(&self) -> Vec<MonitorInfo> {
        vec![]
    }
    pub fn is_shown(&self) -> bool {
        false
    }
    pub fn set_input(&mut self, _rects: &[Rect]) -> Result<()> {
        nope()
    }
    pub fn events(&mut self) -> Result<Vec<SurfaceEvent>> {
        nope()
    }
}

pub fn screen_size(_display: Option<&str>) -> Result<(u32, u32)> {
    nope()
}

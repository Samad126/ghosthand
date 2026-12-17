//! A small, shaped, always-on-top window that can be moved and repainted cheaply, one
//! implementation per operating system. The AI cursor, the top bar and the full-screen scene
//! window are all built on it; everything they draw is rendered with `tiny-skia`, which is
//! portable. Only the window itself is native.
//!
//! A surface is *shaped*: pixels with at least half opacity belong to it, the rest of the screen
//! stays visible and clickable. It accepts clicks only inside the rectangles given to
//! `set_input`.

use ghostwright_core::Point;

/// What a surface reports back to the thread that owns it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceEvent {
    /// The mouse was pressed at this point, in the surface's own coordinates.
    Press(Point),
}

#[cfg(target_os = "linux")]
mod x11;
#[cfg(target_os = "linux")]
pub use x11::{screen_size, Surface};

#[cfg(windows)]
mod win32;
#[cfg(windows)]
pub use win32::{screen_size, Surface};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{run_with_main_loop, screen_size, Surface};

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
mod unsupported;
#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
pub use unsupported::{screen_size, Surface};

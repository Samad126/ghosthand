//! OS backends. [`default_platform`] picks the right one for the running system.

#[cfg(all(target_os = "linux", feature = "atspi"))]
pub mod a11y;
#[cfg(target_os = "linux")]
pub mod apps;
pub mod keys;
pub mod keysource;
pub mod watch;
#[cfg(target_os = "linux")]
pub mod x11;

pub use ghosthand_core::mock::MockPlatform;

use ghosthand_core::monitors::MonitorInfo;
use ghosthand_core::platform::Platform;
use ghosthand_core::{Error, Result};
use std::sync::Arc;

/// Connect to the native desktop.
pub fn default_platform() -> Result<Arc<dyn Platform>> {
    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("DISPLAY").is_none() {
            let hint = if std::env::var_os("WAYLAND_DISPLAY").is_some() {
                "Wayland-only session detected; Ghosthand currently needs X11/XWayland (DISPLAY is not set)"
            } else {
                "DISPLAY is not set; no X11 server to control"
            };
            return Err(Error::Unsupported(hint.into()));
        }
        Ok(Arc::new(x11::X11Platform::connect()?))
    }
    #[cfg(not(target_os = "linux"))]
    {
        Err(Error::Unsupported(
            "this operating system has no Ghosthand backend yet".into(),
        ))
    }
}

/// The monitors of the running desktop, left to right, without opening a full backend.
/// `display` is the X display on Linux and is ignored elsewhere.
pub fn query_monitors(display: Option<&str>) -> Result<Vec<MonitorInfo>> {
    #[cfg(target_os = "linux")]
    {
        x11::query_monitors(display)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = display;
        Err(Error::Unsupported(
            "this operating system has no Ghosthand backend yet".into(),
        ))
    }
}

/// How many launchable applications the OS offers by name (for `doctor`); `None` if unknown.
pub fn count_launchable_apps() -> Option<usize> {
    #[cfg(target_os = "linux")]
    {
        Some(apps::count_entries(&apps::data_dirs()))
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

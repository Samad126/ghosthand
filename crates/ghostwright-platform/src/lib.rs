//! OS backends. [`default_platform`] picks the right one for the running system.

#[cfg(all(target_os = "linux", feature = "atspi"))]
pub mod a11y;
#[cfg(target_os = "linux")]
pub mod apps;
pub mod keys;
pub mod keysource;
#[cfg(target_os = "macos")]
pub mod macos;
pub mod watch;
#[cfg(windows)]
pub mod win32;
#[cfg(target_os = "linux")]
pub mod x11;

pub use ghostwright_core::mock::MockPlatform;

use ghostwright_core::monitors::MonitorInfo;
use ghostwright_core::platform::Platform;
use ghostwright_core::Result;
use std::sync::Arc;

/// Connect to the native desktop.
pub fn default_platform() -> Result<Arc<dyn Platform>> {
    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("DISPLAY").is_none() {
            let hint = if std::env::var_os("WAYLAND_DISPLAY").is_some() {
                "Wayland-only session detected; Ghostwright currently needs X11/XWayland (DISPLAY is not set)"
            } else {
                "DISPLAY is not set; no X11 server to control"
            };
            return Err(ghostwright_core::Error::Unsupported(hint.into()));
        }
        Ok(Arc::new(x11::X11Platform::connect()?))
    }
    #[cfg(windows)]
    {
        Ok(Arc::new(win32::WindowsPlatform::connect()?))
    }
    #[cfg(target_os = "macos")]
    {
        Ok(Arc::new(macos::MacPlatform::connect()?))
    }
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        Err(ghostwright_core::Error::Unsupported(
            "this operating system has no Ghostwright backend yet".into(),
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
    #[cfg(windows)]
    {
        let _ = display;
        win32::WindowsPlatform::connect()?.monitors()
    }
    #[cfg(target_os = "macos")]
    {
        let _ = display;
        macos::MacPlatform::connect()?.monitors()
    }
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = display;
        Err(ghostwright_core::Error::Unsupported(
            "this operating system has no Ghostwright backend yet".into(),
        ))
    }
}

/// How many launchable applications the OS offers by name (for `doctor`); `None` if unknown.
pub fn count_launchable_apps() -> Option<usize> {
    #[cfg(target_os = "linux")]
    {
        Some(apps::count_entries(&apps::data_dirs()))
    }
    #[cfg(windows)]
    {
        Some(win32::count_shortcuts())
    }
    #[cfg(target_os = "macos")]
    {
        Some(macos::count_apps())
    }
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        None
    }
}

//! OS backends. [`default_platform`] picks the right one for the running system.

#[cfg(all(unix, feature = "atspi"))]
pub mod a11y;
#[cfg(unix)]
pub mod apps;
pub mod keys;
#[cfg(unix)]
pub mod watch;
#[cfg(unix)]
pub mod x11;

pub use ghosthand_core::mock::MockPlatform;

use ghosthand_core::platform::Platform;
use ghosthand_core::{Error, Result};
use std::sync::Arc;

/// Connect to the native desktop.
pub fn default_platform() -> Result<Arc<dyn Platform>> {
    #[cfg(unix)]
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
    #[cfg(not(unix))]
    {
        Err(Error::Unsupported("only X11 is implemented so far".into()))
    }
}

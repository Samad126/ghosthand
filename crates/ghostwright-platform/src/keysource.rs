//! Reading which keys are held, per operating system. The kill switch and the voice hotkey poll
//! this; they never grab keys, so every key still reaches the focused application.
//!
//! Keys are identified by X keysym numbers on every OS (see [`crate::keys`]); each backend
//! translates them to its own codes.

use ghostwright_core::Result;

pub trait KeySource: Send {
    /// Take a fresh snapshot of the keyboard. `false` means the source is gone (stop polling).
    fn refresh(&mut self) -> bool;
    /// Was a key producing this keysym held at the last [`refresh`](Self::refresh)?
    fn held(&self, sym: u32) -> bool;
    /// Does this keyboard have a key for the keysym?
    fn knows(&self, sym: u32) -> bool;
}

/// Open the key source for the running OS. `syms` are the keys that will be asked about
/// (backends that must look codes up in advance use it). `display` is the X display on Linux.
pub fn open(display: Option<&str>, syms: &[u32]) -> Result<Box<dyn KeySource>> {
    imp::open(display, syms)
}

#[cfg(target_os = "linux")]
mod imp {
    use super::*;
    use ghostwright_core::Error;
    use std::collections::HashMap;
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::ConnectionExt as _;
    use x11rb::rust_connection::RustConnection;

    struct X11Keys {
        conn: RustConnection,
        codes: HashMap<u32, Vec<u8>>,
        keys: [u8; 32],
    }

    fn pressed(map: &[u8], code: u8) -> bool {
        map.get((code / 8) as usize)
            .is_some_and(|b| b & (1 << (code % 8)) != 0)
    }

    impl KeySource for X11Keys {
        fn refresh(&mut self) -> bool {
            let Ok(cookie) = self.conn.query_keymap() else {
                return false;
            };
            let Ok(reply) = cookie.reply() else {
                return false;
            };
            self.keys = reply.keys;
            true
        }
        fn held(&self, sym: u32) -> bool {
            self.codes
                .get(&sym)
                .is_some_and(|cs| cs.iter().any(|c| pressed(&self.keys, *c)))
        }
        fn knows(&self, sym: u32) -> bool {
            self.codes.get(&sym).is_some_and(|c| !c.is_empty())
        }
    }

    pub fn open(display: Option<&str>, syms: &[u32]) -> Result<Box<dyn KeySource>> {
        let (conn, _) = RustConnection::connect(display).map_err(Error::platform)?;
        let setup = conn.setup();
        let (min, max) = (setup.min_keycode, setup.max_keycode);
        let map = conn
            .get_keyboard_mapping(min, max - min + 1)
            .map_err(Error::platform)?
            .reply()
            .map_err(Error::platform)?;
        let per = map.keysyms_per_keycode as usize;
        let codes = syms
            .iter()
            .map(|&sym| {
                let c = map
                    .keysyms
                    .chunks(per.max(1))
                    .enumerate()
                    .filter(|(_, c)| c.contains(&sym))
                    .map(|(i, _)| min + i as u8)
                    .collect();
                (sym, c)
            })
            .collect();
        Ok(Box::new(X11Keys {
            conn,
            codes,
            keys: [0; 32],
        }))
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use crate::keys::vk_for_keysym;
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;

    struct WinKeys;

    impl KeySource for WinKeys {
        fn refresh(&mut self) -> bool {
            true
        }
        fn held(&self, sym: u32) -> bool {
            vk_for_keysym(sym).iter().any(|&vk| {
                // The high bit is set while the key is down.
                (unsafe { GetAsyncKeyState(vk as i32) } as u16) & 0x8000 != 0
            })
        }
        fn knows(&self, sym: u32) -> bool {
            !vk_for_keysym(sym).is_empty()
        }
    }

    pub fn open(_display: Option<&str>, _syms: &[u32]) -> Result<Box<dyn KeySource>> {
        Ok(Box::new(WinKeys))
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use crate::keys::mac_keycodes_for_keysym;
    use objc2_core_graphics::{CGEventSource, CGEventSourceStateID};

    struct MacKeys;

    impl KeySource for MacKeys {
        fn refresh(&mut self) -> bool {
            true
        }
        fn held(&self, sym: u32) -> bool {
            mac_keycodes_for_keysym(sym).iter().any(|&code| {
                CGEventSource::key_state(CGEventSourceStateID::CombinedSessionState, code)
            })
        }
        fn knows(&self, sym: u32) -> bool {
            !mac_keycodes_for_keysym(sym).is_empty()
        }
    }

    pub fn open(_display: Option<&str>, _syms: &[u32]) -> Result<Box<dyn KeySource>> {
        Ok(Box::new(MacKeys))
    }
}

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
mod imp {
    use super::*;
    pub fn open(_display: Option<&str>, _syms: &[u32]) -> Result<Box<dyn KeySource>> {
        Err(ghostwright_core::Error::Unsupported(
            "global keys are not supported on this OS".into(),
        ))
    }
}

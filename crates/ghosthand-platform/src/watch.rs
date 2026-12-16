//! Global kill switches that work without grabbing keys: a polling watcher that
//! detects double-Escape and the session hotkey (Ctrl+Space).

use ghosthand_core::{Error, Result};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    /// Escape pressed twice in quick succession.
    DoubleEscape,
    /// Ctrl+Space (Skydive's default session shortcut).
    SessionHotkey,
}

/// Detects `n` rising edges within `window`.
#[derive(Debug)]
pub struct DoubleTap {
    window: Duration,
    last: Option<Instant>,
    was_down: bool,
}

impl DoubleTap {
    pub fn new(window: Duration) -> Self {
        Self {
            window,
            last: None,
            was_down: false,
        }
    }

    /// Feed the current key state; returns true when a second press lands inside the window.
    pub fn update(&mut self, down: bool, now: Instant) -> bool {
        let rising = down && !self.was_down;
        self.was_down = down;
        if !rising {
            return false;
        }
        match self.last {
            Some(prev) if now.duration_since(prev) <= self.window => {
                self.last = None;
                true
            }
            _ => {
                self.last = Some(now);
                false
            }
        }
    }
}

/// Handle to the watcher thread; dropping it stops the thread.
pub struct KillSwitch {
    alive: Arc<AtomicBool>,
}

impl Drop for KillSwitch {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::SeqCst);
    }
}

fn pressed(map: &[u8], code: u8) -> bool {
    map.get((code / 8) as usize)
        .is_some_and(|b| b & (1 << (code % 8)) != 0)
}

/// Start watching. `on_trigger` runs on the watcher thread.
pub fn spawn(on_trigger: impl Fn(Trigger) + Send + 'static) -> Result<KillSwitch> {
    let (conn, _) = RustConnection::connect(None).map_err(Error::platform)?;
    let setup = conn.setup();
    let (min, max) = (setup.min_keycode, setup.max_keycode);
    let map = conn
        .get_keyboard_mapping(min, max - min + 1)
        .map_err(Error::platform)?
        .reply()
        .map_err(Error::platform)?;
    let per = map.keysyms_per_keycode as usize;
    let find = |sym: u32| -> Vec<u8> {
        map.keysyms
            .chunks(per.max(1))
            .enumerate()
            .filter(|(_, c)| c.contains(&sym))
            .map(|(i, _)| min + i as u8)
            .collect()
    };
    let esc = find(0xff1b);
    let ctrl = [find(0xffe3), find(0xffe4)].concat();
    let space = find(0x20);

    let alive = Arc::new(AtomicBool::new(true));
    let flag = alive.clone();
    std::thread::Builder::new()
        .name("ghosthand-killswitch".into())
        .spawn(move || {
            let mut esc_tap = DoubleTap::new(Duration::from_millis(600));
            let mut combo_was_down = false;
            while flag.load(Ordering::SeqCst) {
                let Ok(cookie) = conn.query_keymap() else {
                    break;
                };
                let Ok(reply) = cookie.reply() else { break };
                let keys = &reply.keys;
                let now = Instant::now();
                let esc_down = esc.iter().any(|c| pressed(keys, *c));
                if esc_tap.update(esc_down, now) {
                    on_trigger(Trigger::DoubleEscape);
                }
                let combo = ctrl.iter().any(|c| pressed(keys, *c))
                    && space.iter().any(|c| pressed(keys, *c));
                if combo && !combo_was_down {
                    on_trigger(Trigger::SessionHotkey);
                }
                combo_was_down = combo;
                std::thread::sleep(Duration::from_millis(15));
            }
        })
        .map_err(Error::platform)?;
    Ok(KillSwitch { alive })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn double_tap_inside_window() {
        let mut d = DoubleTap::new(Duration::from_millis(500));
        let t = Instant::now();
        assert!(!d.update(true, t));
        assert!(!d.update(false, t + Duration::from_millis(50)));
        assert!(d.update(true, t + Duration::from_millis(200)));
    }

    #[test]
    fn held_key_is_one_press_and_slow_taps_dont_fire() {
        let mut d = DoubleTap::new(Duration::from_millis(500));
        let t = Instant::now();
        assert!(!d.update(true, t));
        assert!(!d.update(true, t + Duration::from_millis(100))); // still held
        assert!(!d.update(false, t + Duration::from_millis(150)));
        assert!(!d.update(true, t + Duration::from_millis(900))); // too slow
        assert!(!d.update(false, t + Duration::from_millis(950)));
        assert!(d.update(true, t + Duration::from_millis(1100)));
    }
}

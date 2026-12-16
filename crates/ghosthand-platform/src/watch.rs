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

/// A global key combination such as `ctrl+alt+v`: one or more modifiers plus one key. (A function
/// key alone, such as `f9`, is also accepted.) Matching is exact: `ctrl+alt+v` does not fire when
/// Shift is also held.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chord {
    /// Each modifier as `(left, right)` keysyms.
    mods: Vec<(u32, u32)>,
    key: u32,
}

/// Every modifier group the exact-match rule looks at: Ctrl, Shift, Alt, Super.
const MODIFIER_GROUPS: [(u32, u32); 4] = [
    (0xffe3, 0xffe4),
    (0xffe1, 0xffe2),
    (0xffe9, 0xffea),
    (0xffeb, 0xffec),
];

fn modifier_group(sym: u32) -> Option<(u32, u32)> {
    // AltGr (0xfe03) counts as Alt here.
    let sym = if sym == 0xfe03 { 0xffea } else { sym };
    MODIFIER_GROUPS
        .iter()
        .copied()
        .find(|(l, r)| *l == sym || *r == sym)
}

impl Chord {
    /// `"ctrl+alt+v"`, `"Ctrl + Shift + F9"`, `"super+space"`, `"f9"`.
    pub fn parse(text: &str) -> std::result::Result<Chord, String> {
        let parts: Vec<&str> = text
            .split('+')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .collect();
        let Some((key_name, mod_names)) = parts.split_last() else {
            return Err("the hotkey is empty; write it like ctrl+alt+v".into());
        };
        // The unshifted key: `V` and `v` are the same key.
        let key = crate::keys::keysym_for_name(&key_name.to_ascii_lowercase())
            .ok_or_else(|| format!("unknown key \"{key_name}\" in the hotkey \"{text}\""))?;
        if modifier_group(key).is_some() {
            return Err(format!(
                "\"{text}\" ends with a modifier; end it with a letter, a digit, space or a function key"
            ));
        }
        let mut mods: Vec<(u32, u32)> = vec![];
        for m in mod_names {
            let sym = crate::keys::keysym_for_name(m)
                .ok_or_else(|| format!("unknown modifier \"{m}\" in the hotkey \"{text}\""))?;
            let g = modifier_group(sym).ok_or_else(|| {
                format!("\"{m}\" is not a modifier (use ctrl, alt, shift or super) in \"{text}\"")
            })?;
            if !mods.contains(&g) {
                mods.push(g);
            }
        }
        let function_key = (0xffbe..=0xffd5).contains(&key);
        if mods.is_empty() && !function_key {
            return Err(format!(
                "\"{text}\" has no modifier, so it would fire while you type; add ctrl, alt or super (a function key such as f9 may stand alone)"
            ));
        }
        mods.sort_unstable();
        let chord = Chord { mods, key };
        if let Some(why) = chord.clash() {
            return Err(format!("\"{text}\" {why}"));
        }
        Ok(chord)
    }

    /// Why this chord cannot be used: it would also fire a built-in Stop shortcut.
    fn clash(&self) -> Option<&'static str> {
        if self.key == 0xff1b {
            return Some("uses Escape, which is the Stop shortcut (press it twice)");
        }
        if self.key == 0x20 && self.mods.contains(&MODIFIER_GROUPS[0]) {
            return Some("contains Ctrl+Space, which is the Stop shortcut");
        }
        None
    }

    /// Is exactly this chord held? `down` says whether a keysym is currently pressed.
    pub fn is_down(&self, down: &dyn Fn(u32) -> bool) -> bool {
        let group_down = |g: &(u32, u32)| down(g.0) || down(g.1);
        down(self.key)
            && self.mods.iter().all(group_down)
            && MODIFIER_GROUPS
                .iter()
                .filter(|g| !self.mods.contains(g))
                .all(|g| !group_down(g))
    }

    fn keysyms(&self) -> Vec<u32> {
        let mut v = vec![self.key];
        for (l, r) in MODIFIER_GROUPS {
            v.push(l);
            v.push(r);
        }
        v
    }
}

/// Watch for `chord` and call `on_press` once each time it is pressed (not while held). Like the
/// kill switch this only reads the key state: the keys still reach the focused application too,
/// so pick a combination nothing else uses. `display` is the X display (`None` = `$DISPLAY`).
/// Dropping the returned handle stops the watcher.
pub fn spawn_hotkey(
    display: Option<&str>,
    chord: Chord,
    on_press: impl Fn() + Send + 'static,
) -> Result<KillSwitch> {
    let (conn, _) = RustConnection::connect(display).map_err(Error::platform)?;
    let setup = conn.setup();
    let (min, max) = (setup.min_keycode, setup.max_keycode);
    let map = conn
        .get_keyboard_mapping(min, max - min + 1)
        .map_err(Error::platform)?
        .reply()
        .map_err(Error::platform)?;
    let per = map.keysyms_per_keycode as usize;
    let codes: std::collections::HashMap<u32, Vec<u8>> = chord
        .keysyms()
        .into_iter()
        .map(|sym| {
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
    if codes.get(&chord.key).is_none_or(|c| c.is_empty()) {
        return Err(Error::Unsupported(
            "that key is not on the current keyboard layout".into(),
        ));
    }
    let alive = Arc::new(AtomicBool::new(true));
    let flag = alive.clone();
    std::thread::Builder::new()
        .name("ghosthand-hotkey".into())
        .spawn(move || {
            let mut was_down = false;
            let mut last_fire: Option<Instant> = None;
            while flag.load(Ordering::SeqCst) {
                let Ok(cookie) = conn.query_keymap() else {
                    break;
                };
                let Ok(reply) = cookie.reply() else { break };
                let keys = reply.keys;
                let down = |sym: u32| {
                    codes
                        .get(&sym)
                        .is_some_and(|cs| cs.iter().any(|c| pressed(&keys, *c)))
                };
                let now = chord.is_down(&down);
                // One call per press, and never twice within 300 ms (key bounce).
                if now
                    && !was_down
                    && last_fire.is_none_or(|t| t.elapsed() > Duration::from_millis(300))
                {
                    last_fire = Some(Instant::now());
                    on_press();
                }
                was_down = now;
                std::thread::sleep(Duration::from_millis(15));
            }
        })
        .map_err(Error::platform)?;
    Ok(KillSwitch { alive })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held(syms: &[u32]) -> impl Fn(u32) -> bool + '_ {
        move |s| syms.contains(&s)
    }

    #[test]
    fn chords_parse_in_any_case_and_spacing() {
        let c = Chord::parse("Ctrl + Alt + V").unwrap();
        assert_eq!(c, Chord::parse("alt+control+v").unwrap());
        assert!(Chord::parse("super+space").is_ok());
        assert!(Chord::parse("ctrl+shift+f9").is_ok());
        assert!(Chord::parse("f9").is_ok(), "a function key may stand alone");
    }

    #[test]
    fn bad_chords_say_what_is_wrong() {
        for (text, want) in [
            ("", "empty"),
            ("v", "no modifier"),
            ("space", "no modifier"),
            ("ctrl+alt", "ends with a modifier"),
            ("ctrl+banana", "unknown key"),
            ("banana+v", "unknown modifier"),
            ("v+v", "not a modifier"),
        ] {
            let e = Chord::parse(text).unwrap_err();
            assert!(e.contains(want), "{text:?}: {e}");
        }
    }

    #[test]
    fn chords_that_would_also_stop_a_task_are_refused() {
        for text in [
            "ctrl+space",
            "ctrl+alt+space",
            "ctrl+shift+space",
            "alt+escape",
            "escape",
        ] {
            assert!(Chord::parse(text).is_err(), "{text}");
        }
        // Without Ctrl, Space is free.
        assert!(Chord::parse("alt+space").is_ok());
        assert!(Chord::parse("super+space").is_ok());
    }

    #[test]
    fn a_chord_needs_its_key_and_exactly_its_modifiers() {
        let c = Chord::parse("ctrl+alt+v").unwrap();
        let (ctrl, ctrl_r, alt, shift, sup, v) = (0xffe3, 0xffe4, 0xffe9, 0xffe1, 0xffeb, 0x76);
        assert!(c.is_down(&held(&[ctrl, alt, v])));
        assert!(
            c.is_down(&held(&[ctrl_r, alt, v])),
            "the right Ctrl counts too"
        );
        assert!(!c.is_down(&held(&[ctrl, v])), "a modifier is missing");
        assert!(!c.is_down(&held(&[ctrl, alt])), "the key is missing");
        assert!(
            !c.is_down(&held(&[ctrl, alt, shift, v])),
            "an extra Shift means another shortcut"
        );
        assert!(!c.is_down(&held(&[ctrl, alt, sup, v])));
        assert!(!c.is_down(&held(&[])));
        // A function key alone: fires, but not with a modifier held.
        let f9 = Chord::parse("f9").unwrap();
        assert!(f9.is_down(&held(&[0xffc6])));
        assert!(!f9.is_down(&held(&[0xffc6, ctrl])));
    }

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

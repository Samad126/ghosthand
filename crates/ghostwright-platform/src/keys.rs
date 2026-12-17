//! Key-name → X keysym resolution (no libxkbcommon needed), and from a keysym to the key codes
//! of Windows and macOS. Keysyms are Ghostwright's one portable vocabulary for keys; every backend
//! translates them to its own codes.

/// Resolve a human key name (`Return`, `ctrl`, `F5`, `a`, `é`) to an X11 keysym.
pub fn keysym_for_name(name: &str) -> Option<u32> {
    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return Some(keysym_for_char(c));
    }
    let lower = name.to_ascii_lowercase();
    let sym = match lower.as_str() {
        "return" | "enter" | "kp_enter" => 0xff0d,
        "tab" => 0xff09,
        "escape" | "esc" => 0xff1b,
        "backspace" => 0xff08,
        "delete" | "del" => 0xffff,
        "insert" | "ins" => 0xff63,
        "home" => 0xff50,
        "end" => 0xff57,
        "left" => 0xff51,
        "up" => 0xff52,
        "right" => 0xff53,
        "down" => 0xff54,
        "page_up" | "pageup" | "pgup" | "prior" => 0xff55,
        "page_down" | "pagedown" | "pgdn" | "next" => 0xff56,
        "space" => 0x20,
        "plus" => 0x2b,
        "minus" => 0x2d,
        "caps_lock" | "capslock" => 0xffe5,
        "menu" => 0xff67,
        "print" | "printscreen" => 0xff61,
        "shift" | "shift_l" => 0xffe1,
        "ctrl" | "control" | "ctl" | "control_l" => 0xffe3,
        "alt" | "option" | "opt" | "alt_l" => 0xffe9,
        "altgr" | "alt_r" | "iso_level3_shift" => 0xfe03,
        "super" | "meta" | "cmd" | "command" | "win" | "windows" | "super_l" => 0xffeb,
        // Media keys (XF86 keysyms), by their X names and by plain names.
        "xf86audioraisevolume" | "volume_up" | "volumeup" => 0x1008_ff13,
        "xf86audiolowervolume" | "volume_down" | "volumedown" => 0x1008_ff11,
        "xf86audiomute" | "mute" | "volume_mute" => 0x1008_ff12,
        "xf86audioplay" | "play_pause" | "playpause" | "media_play" => 0x1008_ff14,
        "xf86audionext" | "next_track" | "media_next" => 0x1008_ff17,
        "xf86audioprev" | "previous_track" | "prev_track" | "media_prev" => 0x1008_ff16,
        "xf86audiostop" | "media_stop" => 0x1008_ff15,
        s if s.starts_with('f') && s.len() <= 3 => {
            let n: u32 = s[1..].parse().ok()?;
            if (1..=24).contains(&n) {
                0xffbe + n - 1
            } else {
                return None;
            }
        }
        _ => return None,
    };
    Some(sym)
}

/// X keysym for a Unicode character.
pub fn keysym_for_char(c: char) -> u32 {
    let cp = c as u32;
    match c {
        '\n' | '\r' => 0xff0d,
        '\t' => 0xff09,
        _ if (0x20..0x7f).contains(&cp) || (0xa0..0x100).contains(&cp) => cp,
        _ => 0x0100_0000 + cp,
    }
}

/// Windows virtual-key codes whose key produces `sym` (several for the left/right modifiers a
/// caller might want to test, one otherwise). Empty when the key is unknown. Letters resolve
/// the same in either case, since a virtual key is the key, not the character it types.
pub fn vk_for_keysym(sym: u32) -> Vec<u16> {
    let one = |v: u16| vec![v];
    match sym {
        0xff0d => one(0x0D),
        0xff09 => one(0x09),
        0xff1b => one(0x1B),
        0xff08 => one(0x08),
        0xffff => one(0x2E),
        0xff63 => one(0x2D),
        0xff50 => one(0x24),
        0xff57 => one(0x23),
        0xff51 => one(0x25),
        0xff52 => one(0x26),
        0xff53 => one(0x27),
        0xff54 => one(0x28),
        0xff55 => one(0x21),
        0xff56 => one(0x22),
        0x20 => one(0x20),
        0xffe5 => one(0x14),
        0xff67 => one(0x5D),
        0xff61 => one(0x2C),
        0xffe1 => one(0xA0),
        0xffe2 => one(0xA1),
        0xffe3 => one(0xA2),
        0xffe4 => one(0xA3),
        0xffe9 => one(0xA4),
        0xffea | 0xfe03 => one(0xA5),
        0xffeb => one(0x5B),
        0xffec => one(0x5C),
        0xffbe..=0xffd5 => one(0x70 + (sym - 0xffbe) as u16),
        0x61..=0x7a => one((sym - 0x20) as u16),
        0x41..=0x5a | 0x30..=0x39 => one(sym as u16),
        0x1008_ff13 => one(0xAF),
        0x1008_ff11 => one(0xAE),
        0x1008_ff12 => one(0xAD),
        0x1008_ff14 => one(0xB3),
        0x1008_ff17 => one(0xB0),
        0x1008_ff16 => one(0xB1),
        0x1008_ff15 => one(0xB2),
        0x2d => one(0xBD),
        0x3d | 0x2b => one(0xBB),
        0x2c => one(0xBC),
        0x2e => one(0xBE),
        0x3b => one(0xBA),
        0x2f => one(0xBF),
        0x60 => one(0xC0),
        0x5b => one(0xDB),
        0x5c => one(0xDC),
        0x5d => one(0xDD),
        0x27 => one(0xDE),
        _ => vec![],
    }
}

/// Whether the Windows key is an "extended" one (needs `KEYEVENTF_EXTENDEDKEY` when sent).
pub fn vk_is_extended(vk: u16) -> bool {
    matches!(
        vk,
        0x21..=0x28 | 0x2C | 0x2D | 0x2E | 0xA3 | 0xA5 | 0x5B | 0x5C | 0x5D
    )
}

/// macOS virtual key codes (ANSI layout) whose key produces `sym`. Empty when unknown.
pub fn mac_keycodes_for_keysym(sym: u32) -> Vec<u16> {
    let one = |v: u16| vec![v];
    match sym {
        0xff0d => one(36),
        0xff09 => one(48),
        0xff1b => one(53),
        0xff08 => one(51),
        0xffff => one(117),
        0xff50 => one(115),
        0xff57 => one(119),
        0xff51 => one(123),
        0xff53 => one(124),
        0xff54 => one(125),
        0xff52 => one(126),
        0xff55 => one(116),
        0xff56 => one(121),
        0x20 => one(49),
        0xffe5 => one(57),
        0xffe1 => one(56),
        0xffe2 => one(60),
        0xffe3 => one(59),
        0xffe4 => one(62),
        0xffe9 => one(58),
        0xffea | 0xfe03 => one(61),
        0xffeb => one(55),
        0xffec => one(54),
        0xffbe => one(122),
        0xffbf => one(120),
        0xffc0 => one(99),
        0xffc1 => one(118),
        0xffc2 => one(96),
        0xffc3 => one(97),
        0xffc4 => one(98),
        0xffc5 => one(100),
        0xffc6 => one(101),
        0xffc7 => one(109),
        0xffc8 => one(103),
        0xffc9 => one(111),
        0xffca => one(105),
        0xffcb => one(107),
        0xffcc => one(113),
        0xffcd => one(106),
        0xffce => one(64),
        0xffcf => one(79),
        0xffd0 => one(80),
        0xffd1 => one(90),
        // Letters (either case) and digits.
        0x61..=0x7a | 0x41..=0x5a | 0x30..=0x39 => {
            let c = (sym as u8 as char).to_ascii_lowercase();
            const LETTERS: &str = "asdfhgzxcv_bqweryt123465=97-80]ou[ip_lj'k;\\,/nm.";
            // The ANSI key code of a character is its index in the layout string above, with `_`
            // marking codes that hold no character we use (10 = ISO, 36 = Return).
            LETTERS
                .chars()
                .position(|l| l == c)
                .map(|i| vec![i as u16])
                .unwrap_or_default()
        }
        0x2d => one(27),
        0x3d | 0x2b => one(24),
        0x2c => one(43),
        0x2e => one(47),
        0x3b => one(41),
        0x2f => one(44),
        0x60 => one(50),
        0x5b => one(33),
        0x5c => one(42),
        0x5d => one(30),
        0x27 => one(39),
        _ => vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(keysym_for_name("Return"), Some(0xff0d));
        assert_eq!(keysym_for_name("CTRL"), Some(0xffe3));
        assert_eq!(keysym_for_name("F5"), Some(0xffc2));
        assert_eq!(keysym_for_name("f12"), Some(0xffc9));
        assert_eq!(keysym_for_name("a"), Some(0x61));
        assert_eq!(keysym_for_name("A"), Some(0x41));
        assert_eq!(keysym_for_name("f99"), None);
        assert_eq!(keysym_for_name("bogus"), None);
    }

    #[test]
    fn unicode() {
        assert_eq!(keysym_for_char('é'), 0xe9);
        assert_eq!(keysym_for_char('€'), 0x0100_20ac);
        assert_eq!(keysym_for_char('\n'), 0xff0d);
    }

    #[test]
    fn windows_codes() {
        assert_eq!(vk_for_keysym(0xff1b), vec![0x1B]);
        assert_eq!(vk_for_keysym(u32::from('v')), vec![0x56]);
        assert_eq!(vk_for_keysym(u32::from('V')), vec![0x56]);
        assert_eq!(vk_for_keysym(u32::from('7')), vec![0x37]);
        assert_eq!(vk_for_keysym(0xffc6), vec![0x78]); // F9
        assert_eq!(vk_for_keysym(0xffe3), vec![0xA2]);
        assert!(vk_for_keysym(0x0100_20ac).is_empty());
        assert!(vk_is_extended(0x25) && !vk_is_extended(0x41));
    }

    #[test]
    fn mac_codes_match_the_ansi_layout() {
        // Spot checks against the published Carbon `kVK_ANSI_*` values.
        for (c, code) in [
            ('a', 0u16),
            ('s', 1),
            ('v', 9),
            ('b', 11),
            ('q', 12),
            ('y', 16),
            ('1', 18),
            ('2', 19),
            ('3', 20),
            ('4', 21),
            ('6', 22),
            ('5', 23),
            ('9', 25),
            ('7', 26),
            ('8', 28),
            ('0', 29),
            ('o', 31),
            ('u', 32),
            ('i', 34),
            ('p', 35),
            ('l', 37),
            ('j', 38),
            ('k', 40),
            ('n', 45),
            ('m', 46),
        ] {
            assert_eq!(mac_keycodes_for_keysym(u32::from(c)), vec![code], "{c}");
        }
        assert_eq!(mac_keycodes_for_keysym(0xff1b), vec![53]);
        assert_eq!(mac_keycodes_for_keysym(0xffc6), vec![101]); // F9
        assert_eq!(mac_keycodes_for_keysym(0x20), vec![49]);
    }
}

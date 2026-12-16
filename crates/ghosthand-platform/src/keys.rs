//! Key-name → X keysym resolution (no libxkbcommon needed).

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
}

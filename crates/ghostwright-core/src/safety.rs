//! Safety policy: what Ghostwright refuses or asks about before touching the machine.

use crate::a11y::{matching_phrase, A11yNode};
use crate::action::Action;
use crate::config::SafetyConfig;
use crate::platform::WindowInfo;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    /// Allowed only if a human confirms (the agent surfaces this as an event).
    Confirm(String),
    Deny(String),
}

#[derive(Debug, Clone)]
pub struct SafetyPolicy {
    cfg: SafetyConfig,
}

/// Normalise a chord like `Ctrl + Alt+Delete` to `ctrl+alt+delete` with sorted modifiers.
pub fn normalize_chord(chord: &str) -> String {
    let mut mods = vec![];
    let mut key = String::new();
    for part in chord.split('+').map(|p| p.trim().to_ascii_lowercase()) {
        if part.is_empty() {
            continue;
        }
        match part.as_str() {
            "ctrl" | "control" | "ctl" => mods.push("ctrl"),
            "alt" | "option" | "opt" => mods.push("alt"),
            "shift" => mods.push("shift"),
            "super" | "meta" | "cmd" | "command" | "win" | "windows" => mods.push("super"),
            other => key = other.to_string(),
        }
    }
    mods.sort_unstable();
    mods.dedup();
    let mut out = mods.join("+");
    if !key.is_empty() {
        if !out.is_empty() {
            out.push('+');
        }
        out.push_str(&key);
    }
    out
}

const RISKY_SNIPPETS: &[&str] = &[
    "rm -rf",
    "sudo ",
    "mkfs",
    "dd if=",
    ":(){",
    "chmod -r 777 /",
    "curl | sh",
    "curl|sh",
    "wget | sh",
    "| bash",
    "|bash",
    "format c:",
    "del /f /s",
];

impl SafetyPolicy {
    pub fn new(cfg: SafetyConfig) -> Self {
        Self { cfg }
    }

    pub fn config(&self) -> &SafetyConfig {
        &self.cfg
    }

    /// Pure check of an action (independent of screen state).
    pub fn check(&self, action: &Action) -> Verdict {
        match action {
            Action::Key { keys } => {
                let n = normalize_chord(keys);
                if self
                    .cfg
                    .denied_key_combos
                    .iter()
                    .any(|d| normalize_chord(d) == n)
                {
                    return Verdict::Deny(format!("key combo '{keys}' is blocked"));
                }
                Verdict::Allow
            }
            Action::OpenUrl { url } => {
                let scheme = url.split(':').next().unwrap_or("").to_ascii_lowercase();
                if url.contains("://")
                    && self
                        .cfg
                        .allowed_url_schemes
                        .iter()
                        .any(|s| s.eq_ignore_ascii_case(&scheme))
                {
                    Verdict::Allow
                } else {
                    Verdict::Deny(format!("URL scheme not allowed: {url}"))
                }
            }
            Action::Launch { name } => {
                let ok = !name.trim().is_empty()
                    && name.chars().count() <= 64
                    && name
                        .chars()
                        .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '.' | '_' | '+' | '-'));
                if ok {
                    Verdict::Allow
                } else {
                    Verdict::Deny(format!("not a plain application name: {name}"))
                }
            }
            Action::Window {
                op: crate::action::WindowOp::Close,
                ..
            } => Verdict::Confirm(
                "this closes the active window; anything unsaved in it can be lost".into(),
            ),
            Action::Window {
                op: crate::action::WindowOp::Focus,
                title,
            } if title.as_deref().is_none_or(|t| t.trim().is_empty()) => {
                Verdict::Deny("say which window to bring to the front".into())
            }
            Action::Type { text } => {
                let lower = text.to_ascii_lowercase();
                if self.cfg.confirm_risky && RISKY_SNIPPETS.iter().any(|s| lower.contains(s)) {
                    Verdict::Confirm("typed text looks like a destructive shell command".into())
                } else {
                    Verdict::Allow
                }
            }
            _ => Verdict::Allow,
        }
    }

    /// Pressing or clicking this control: always asks if its name says it sends, deletes, pays,
    /// submits, … (see `confirm_control_names`), whether or not the model flagged it.
    pub fn check_control(&self, node: &A11yNode) -> Verdict {
        match matching_phrase(&node.name, &self.cfg.confirm_control_names) {
            Some(word) => Verdict::Confirm(format!("this presses the {} (“{word}”)", node.label())),
            None => Verdict::Allow,
        }
    }

    /// Whether `win` is covered by `blocked_window_titles`.
    pub fn is_blocked_window(&self, win: &WindowInfo) -> bool {
        let t = win.title.to_ascii_lowercase();
        self.cfg
            .blocked_window_titles
            .iter()
            .any(|b| !b.is_empty() && t.contains(&b.to_ascii_lowercase()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Rect;

    fn policy() -> SafetyPolicy {
        SafetyPolicy::new(SafetyConfig::default())
    }

    #[test]
    fn chord_normalisation() {
        assert_eq!(normalize_chord("Ctrl + Alt+DELETE"), "alt+ctrl+delete");
        assert_eq!(normalize_chord("alt+control+Delete"), "alt+ctrl+delete");
    }

    #[test]
    fn denies_ctrl_alt_delete_any_order() {
        let p = policy();
        assert!(matches!(
            p.check(&Action::Key {
                keys: "alt+ctrl+Delete".into()
            }),
            Verdict::Deny(_)
        ));
        assert_eq!(
            p.check(&Action::Key {
                keys: "ctrl+c".into()
            }),
            Verdict::Allow
        );
    }

    #[test]
    fn url_schemes() {
        let p = policy();
        assert_eq!(
            p.check(&Action::OpenUrl {
                url: "https://example.com".into()
            }),
            Verdict::Allow
        );
        assert!(matches!(
            p.check(&Action::OpenUrl {
                url: "file:///etc/passwd".into()
            }),
            Verdict::Deny(_)
        ));
        assert!(matches!(
            p.check(&Action::OpenUrl {
                url: "javascript:alert(1)".into()
            }),
            Verdict::Deny(_)
        ));
    }

    #[test]
    fn named_controls_always_ask() {
        use crate::geometry::Rect;
        let p = policy();
        let n = |name: &str| A11yNode {
            handle: "h".into(),
            role: "button".into(),
            name: name.into(),
            rect: Rect::new(0, 0, 10, 10),
            editable: false,
            sensitive: false,
        };
        assert!(matches!(p.check_control(&n("Send")), Verdict::Confirm(m) if m.contains("Send")));
        assert!(matches!(
            p.check_control(&n("Delete all")),
            Verdict::Confirm(_)
        ));
        assert_eq!(p.check_control(&n("Save")), Verdict::Allow);
        let off = SafetyPolicy::new(SafetyConfig {
            confirm_control_names: vec![],
            ..Default::default()
        });
        assert_eq!(off.check_control(&n("Send")), Verdict::Allow);
    }

    #[test]
    fn launch_names_must_be_plain() {
        let p = policy();
        let l = |n: &str| Action::Launch { name: n.into() };
        assert_eq!(p.check(&l("firefox")), Verdict::Allow);
        assert_eq!(p.check(&l("Visual Studio Code")), Verdict::Allow);
        assert_eq!(p.check(&l("gnome-calculator")), Verdict::Allow);
        for bad in [
            "",
            "  ",
            "a; rm -rf ~",
            "$(reboot)",
            "x | sh",
            "../../bin/sh",
            "a`b`",
            &"x".repeat(65),
        ] {
            assert!(matches!(p.check(&l(bad)), Verdict::Deny(_)), "{bad:?}");
        }
    }

    #[test]
    fn risky_typing_needs_confirmation() {
        let p = policy();
        assert!(matches!(
            p.check(&Action::Type {
                text: "sudo rm -rf /".into()
            }),
            Verdict::Confirm(_)
        ));
        assert_eq!(
            p.check(&Action::Type {
                text: "hello".into()
            }),
            Verdict::Allow
        );
    }

    #[test]
    fn blocked_windows() {
        let cfg = SafetyConfig {
            blocked_window_titles: vec!["KeePass".into()],
            ..Default::default()
        };
        let p = SafetyPolicy::new(cfg);
        let w = WindowInfo {
            id: 1,
            title: "my keepass vault".into(),
            class: "x".into(),
            rect: Rect::new(0, 0, 1, 1),
            active: true,
        };
        assert!(p.is_blocked_window(&w));
    }
}

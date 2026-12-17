//! Accessibility targets: the controls of the focused application as a numbered list.
//!
//! A backend (AT-SPI on Linux) reports the controls it can see; this module decides which of them
//! may be shown to a model, formats the list, and answers "is this control one that always needs
//! confirmation?". The same list lets the executor press a control by number instead of guessing
//! pixels.
//!
//! Privacy rules, enforced here and in the backend: only the focused application is read; password
//! fields are never listed, so they can never be addressed; only names and roles are read, never
//! field contents.

use crate::geometry::{Point, Rect};
use serde::{Deserialize, Serialize};

/// One control in the focused application.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct A11yNode {
    /// Opaque backend handle (for AT-SPI: bus name and object path). Not shown to the model.
    pub handle: String,
    /// Lower-case role, e.g. `button`, `entry`, `menu item`, `link`.
    pub role: String,
    /// The accessible name (label). Never the contents of a field.
    pub name: String,
    /// Position on the desktop in real pixels.
    pub rect: Rect,
    /// Text can be typed into it.
    #[serde(default)]
    pub editable: bool,
    /// Holds a secret (password field). Such nodes are dropped before anything else happens.
    #[serde(default)]
    pub sensitive: bool,
}

impl A11yNode {
    pub fn center(&self) -> Point {
        self.rect.center()
    }

    /// Short label for messages: `button “Send”`.
    pub fn label(&self) -> String {
        if self.name.is_empty() {
            self.role.clone()
        } else {
            format!("{} “{}”", self.role, self.name)
        }
    }
}

/// Keep what may be shown: not sensitive, not empty-sized, not under a hidden (blacked-out or
/// blocked-window) area, and with a name unless it is an editable field. At most `limit` nodes,
/// in the order given.
pub fn usable_nodes(raw: Vec<A11yNode>, hidden: &[Rect], limit: usize) -> Vec<A11yNode> {
    raw.into_iter()
        .filter(|n| !n.sensitive)
        .filter(|n| n.rect.width > 0 && n.rect.height > 0)
        .filter(|n| n.editable || !n.name.trim().is_empty())
        .filter(|n| !hidden.iter().any(|h| h.intersect(&n.rect).is_some()))
        .take(limit)
        .collect()
}

/// The smallest control containing `p`, if any.
pub fn node_at(nodes: &[A11yNode], p: Point) -> Option<&A11yNode> {
    nodes
        .iter()
        .filter(|n| {
            p.x >= n.rect.x
                && p.y >= n.rect.y
                && p.x < n.rect.x + n.rect.width as i32
                && p.y < n.rect.y + n.rect.height as i32
        })
        .min_by_key(|n| n.rect.width as u64 * n.rect.height as u64)
}

/// Lower-case words of `s` (letters and digits only).
fn words(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_lowercase())
        .collect()
}

/// The first of `phrases` that appears in `name` as whole words ("Send" and "Send now" match
/// "send"; "Sender settings" and "Resend" do not).
pub fn matching_phrase<'a>(name: &str, phrases: &'a [String]) -> Option<&'a str> {
    let have = words(name);
    phrases.iter().map(String::as_str).find(|p| {
        let want = words(p);
        !want.is_empty() && have.windows(want.len()).any(|w| w == want.as_slice())
    })
}

/// The numbered list shown to the model. `to_shown` converts a desktop rectangle into the
/// coordinates of the screenshot the model is looking at.
pub fn describe_nodes(nodes: &[A11yNode], to_shown: impl Fn(Rect) -> Rect) -> String {
    let mut out = String::from(
        "Controls in the focused app (use press_control or set_text with the number; numbers are only valid for this list):",
    );
    for (i, n) in nodes.iter().enumerate() {
        let c = to_shown(n.rect).center();
        let name: String = n.name.chars().take(60).collect();
        out.push_str(&format!(
            "\n#{} {}{}{} at ({}, {})",
            i + 1,
            n.role,
            if name.is_empty() {
                String::new()
            } else {
                format!(" \"{}\"", name.replace('"', "'"))
            },
            if n.editable { " [editable]" } else { "" },
            c.x,
            c.y
        ));
    }
    out
}

/// Controls whose name contains one of these (as whole words) always need a human's OK.
pub fn default_confirm_names() -> Vec<String> {
    [
        "send",
        "delete",
        "remove",
        "pay",
        "purchase",
        "buy now",
        "buy",
        "submit",
        "post",
        "publish",
        "transfer",
        "place order",
        "confirm order",
        "checkout",
        "sign",
        "erase",
        "format",
        "uninstall",
        "empty trash",
        "discard",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(role: &str, name: &str, r: Rect) -> A11yNode {
        A11yNode {
            handle: format!("h-{name}"),
            role: role.into(),
            name: name.into(),
            rect: r,
            editable: false,
            sensitive: false,
        }
    }

    #[test]
    fn passwords_hidden_areas_and_unnamed_controls_are_dropped() {
        let mut pw = node("password text", "Password", Rect::new(0, 0, 50, 10));
        pw.sensitive = true;
        let mut entry = node("entry", "", Rect::new(0, 20, 50, 10));
        entry.editable = true;
        let raw = vec![
            node("button", "OK", Rect::new(0, 40, 20, 10)),
            pw,
            node("button", "", Rect::new(0, 60, 20, 10)),
            node("button", "Zero", Rect::new(0, 80, 0, 10)),
            node("button", "Secret place", Rect::new(500, 500, 20, 10)),
            entry,
            node("link", "Docs", Rect::new(0, 100, 30, 10)),
        ];
        let out = usable_nodes(raw, &[Rect::new(490, 490, 100, 100)], 10);
        let names: Vec<_> = out.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, ["OK", "", "Docs"]);
        assert!(out.iter().all(|n| !n.sensitive));
        assert_eq!(
            usable_nodes(vec![node("button", "A", Rect::new(0, 0, 1, 1)); 5], &[], 2).len(),
            2
        );
    }

    #[test]
    fn smallest_containing_control_wins() {
        let nodes = vec![
            node("panel", "Toolbar", Rect::new(0, 0, 400, 40)),
            node("button", "Send", Rect::new(300, 5, 60, 30)),
        ];
        assert_eq!(node_at(&nodes, Point::new(310, 10)).unwrap().name, "Send");
        assert_eq!(node_at(&nodes, Point::new(10, 10)).unwrap().name, "Toolbar");
        assert!(node_at(&nodes, Point::new(500, 10)).is_none());
        assert!(
            node_at(&nodes, Point::new(360, 10)).unwrap().name == "Toolbar",
            "edges are exclusive"
        );
    }

    #[test]
    fn names_match_on_whole_words_only() {
        let p = default_confirm_names();
        for yes in [
            "Send",
            "send",
            "Send now",
            "Delete forever",
            "Pay $20.00",
            "Sign in",
            "Place order",
            "_Submit",
            "Buy now",
        ] {
            assert!(matching_phrase(yes, &p).is_some(), "{yes}");
        }
        for no in [
            "Sender settings",
            "Resend code",
            "Cancel",
            "Save",
            "Compose",
            "Postal code",
            "Signal",
            "Formatting help",
            "",
        ] {
            assert!(matching_phrase(no, &p).is_none(), "{no}");
        }
        assert_eq!(
            matching_phrase("Confirm order today", &p),
            Some("confirm order")
        );
        assert!(matching_phrase("Send", &[]).is_none());
    }

    #[test]
    fn list_uses_screenshot_coordinates_and_escapes_quotes() {
        let mut e = node("entry", "Search \"all\"", Rect::new(100, 100, 200, 40));
        e.editable = true;
        let nodes = vec![node("button", "OK", Rect::new(0, 0, 40, 20)), e];
        let text = describe_nodes(&nodes, |r| {
            Rect::new(r.x / 2, r.y / 2, r.width / 2, r.height / 2)
        });
        assert!(text.contains("#1 button \"OK\" at (10, 5)"), "{text}");
        assert!(
            text.contains("#2 entry \"Search 'all'\" [editable] at (100, 60)"),
            "{text}"
        );
    }
}

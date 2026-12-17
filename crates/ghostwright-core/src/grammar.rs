//! Instant commands: a tiny grammar for requests that need no model ("scroll down", "next tab",
//! "press ctrl+t", "type hello", "open firefox", "again").
//!
//! [`parse_instant`] returns the actions to run, or `None` when the request should go to the
//! model. It is conservative on purpose: anything that reads like a task ("type a summary of this
//! page and send it") is left to the model. The actions it returns go through the normal
//! [`crate::executor::Executor`], so the safety policy, rate cap and pacing apply unchanged.

use crate::action::{Action, MouseButton, WindowOp};
use crate::geometry::Point;
use std::time::{Duration, Instant};

/// How long "again" / "a little more" remember the last repeatable command.
pub const REPEAT_WINDOW: Duration = Duration::from_secs(15);

/// Wheel notches for a plain "scroll down".
const SCROLL_DEFAULT: i32 = 5;
const SCROLL_LITTLE: i32 = 2;
const SCROLL_LOT: i32 = 15;
const SCROLL_MAX: i32 = 50;
/// Longest unquoted text accepted after `type`, in words.
const TYPE_MAX_WORDS: usize = 6;

/// What "again" can repeat: the last instant scroll or key press.
#[derive(Debug, Default)]
pub struct InstantMemory {
    last: Option<(Action, Instant)>,
}

impl InstantMemory {
    pub fn new() -> Self {
        Self::default()
    }

    fn remember(&mut self, a: &Action, now: Instant) {
        if matches!(a, Action::Scroll { .. } | Action::Key { .. }) {
            self.last = Some((a.clone(), now));
        }
    }

    fn recall(&self, now: Instant) -> Option<&Action> {
        self.last
            .as_ref()
            .filter(|(_, t)| now.saturating_duration_since(*t) <= REPEAT_WINDOW)
            .map(|(a, _)| a)
    }
}

/// One word of the request: the original spelling and a lower-case form without punctuation.
struct Word {
    orig: String,
    low: String,
}

fn words(text: &str) -> Vec<Word> {
    text.split_whitespace()
        .map(|w| Word {
            orig: w.to_string(),
            low: w
                .to_lowercase()
                .trim_matches(|c: char| matches!(c, '.' | ',' | '!' | '?' | ';' | ':'))
                .replace('-', " "),
        })
        .filter(|w| !w.low.is_empty())
        .collect()
}

fn number(w: &str) -> Option<i32> {
    if let Ok(n) = w.parse::<i32>() {
        return Some(n);
    }
    [
        "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
    ]
    .iter()
    .position(|n| *n == w)
    .map(|i| i as i32)
}

fn key(keys: &str) -> Vec<Action> {
    vec![Action::Key { keys: keys.into() }]
}

fn is_modifier(w: &str) -> bool {
    matches!(
        w,
        "ctrl"
            | "control"
            | "alt"
            | "option"
            | "shift"
            | "super"
            | "cmd"
            | "command"
            | "win"
            | "windows"
    )
}

/// Spoken key names and chords → the names the executor understands.
fn key_word(w: &str) -> String {
    match w {
        "enter" | "return" => "Return".into(),
        "escape" | "esc" => "Escape".into(),
        "space" | "spacebar" => "space".into(),
        "page up" | "pageup" => "Page_Up".into(),
        "page down" | "pagedown" => "Page_Down".into(),
        "delete" | "del" => "Delete".into(),
        "backspace" => "BackSpace".into(),
        "tab" => "Tab".into(),
        "plus" => "plus".into(),
        "control" | "ctl" => "ctrl".into(),
        "option" => "alt".into(),
        "cmd" | "command" | "win" | "windows" => "super".into(),
        other => other.replace(' ', "_"),
    }
}

/// `press ctrl+t`, `press control t`, `press enter`, `press page down`.
fn parse_press(rest: &[Word]) -> Option<Vec<Action>> {
    let toks: Vec<&str> = rest
        .iter()
        .map(|w| w.low.as_str())
        .filter(|w| *w != "plus" || rest.len() == 1)
        .collect();
    if toks.is_empty() || toks.len() > 5 {
        return None;
    }
    // One token may already be a chord ("ctrl+t").
    if toks.len() == 1 {
        let chord = toks[0];
        if chord.chars().any(|c| c.is_whitespace()) {
            return None;
        }
        let parts: Vec<String> = chord.split('+').map(key_word).collect();
        return Some(key(&parts.join("+")));
    }
    // "page down" / "page up" are two words but one key.
    if toks.len() == 2 && toks[0] == "page" && matches!(toks[1], "up" | "down") {
        return Some(key(&key_word(&format!("page {}", toks[1]))));
    }
    let (mods, last) = toks.split_at(toks.len() - 1);
    if !mods.iter().all(|m| is_modifier(m)) {
        return None;
    }
    let mut parts: Vec<String> = mods.iter().map(|m| key_word(m)).collect();
    parts.push(key_word(last[0]));
    Some(key(&parts.join("+")))
}

fn looks_like_domain(s: &str) -> bool {
    let host = s.split(['/', '?', '#']).next().unwrap_or("");
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    let ok_label = |l: &&str| {
        !l.is_empty()
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    };
    let tld = labels[labels.len() - 1];
    labels.iter().all(ok_label) && tld.len() >= 2 && tld.chars().all(|c| c.is_ascii_alphabetic())
}

/// `open example.com`, `open https://…`, `open firefox`, `open the calculator app`.
fn parse_open(rest: &[Word]) -> Option<Vec<Action>> {
    if rest.is_empty() {
        return None;
    }
    // Spoken addresses: "example dot com".
    if rest.len() == 3 && rest[1].low == "dot" {
        let host = format!("{}.{}", rest[0].low, rest[2].low);
        return looks_like_domain(&host).then(|| {
            vec![Action::OpenUrl {
                url: format!("https://{host}"),
            }]
        });
    }
    if rest.len() == 1 {
        let w = rest[0].orig.trim_end_matches(['.', ',', '!', '?']);
        let lower = w.to_ascii_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") {
            return Some(vec![Action::OpenUrl { url: w.to_string() }]);
        }
        if looks_like_domain(w) {
            return Some(vec![Action::OpenUrl {
                url: format!("https://{w}"),
            }]);
        }
    }
    let mut name: Vec<&str> = rest.iter().map(|w| w.low.as_str()).collect();
    if name.first() == Some(&"the") {
        name.remove(0);
    }
    if matches!(name.last(), Some(&"app" | &"application" | &"program")) {
        name.pop();
    }
    if name.is_empty() || name.len() > 3 {
        return None;
    }
    let name = name.join(" ");
    let valid = name
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '.' | '_' | '+' | '-'));
    valid.then_some(vec![Action::Launch { name }])
}

/// `type hello`, `type "see you at 5, ok"`.
fn parse_type(rest: &[Word]) -> Option<Vec<Action>> {
    if rest.is_empty() {
        return None;
    }
    let joined = rest
        .iter()
        .map(|w| w.orig.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let quotes = [('"', '"'), ('\'', '\''), ('“', '”'), ('‘', '’')];
    for (open, close) in quotes {
        if let Some(inner) = joined
            .strip_prefix(open)
            .and_then(|s| s.trim_end_matches(['.', ',', '!', '?']).strip_suffix(close))
        {
            return (!inner.is_empty()).then(|| {
                vec![Action::Type {
                    text: inner.to_string(),
                }]
            });
        }
    }
    // Unquoted: only short, plain text. Anything that reads like a task goes to the model.
    if rest.len() > TYPE_MAX_WORDS {
        return None;
    }
    let low = format!(
        " {} ",
        rest.iter()
            .map(|w| w.low.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    );
    const TASKY: &[&str] = &[
        " and ",
        " then ",
        " into ",
        " in the ",
        " on the ",
        " to the ",
        " about ",
        " summary ",
        " for me ",
        " that says ",
        " a ",
        " an ",
    ];
    if TASKY.iter().any(|t| low.contains(t)) {
        return None;
    }
    let text = joined.trim_end_matches(['.', '!', '?', ',']);
    (!text.is_empty()).then(|| {
        vec![Action::Type {
            text: text.to_string(),
        }]
    })
}

fn parse_scroll(rest: &[Word], pointer: Point) -> Option<Action> {
    let dir = rest.first()?.low.as_str();
    let tail: Vec<&str> = rest[1..].iter().map(|w| w.low.as_str()).collect();
    let amount = match tail.as_slice() {
        [] => SCROLL_DEFAULT,
        ["a", "bit"]
        | ["a", "little"]
        | ["bit"]
        | ["little"]
        | ["slightly"]
        | ["a", "little", "bit"] => SCROLL_LITTLE,
        ["a", "lot"] | ["a", "lot", "more"] | ["way"] | ["much"] => SCROLL_LOT,
        [n] | [n, "times" | "notches" | "clicks" | "lines"] => number(n)?.clamp(1, SCROLL_MAX),
        _ => return None,
    };
    let (dx, dy) = match dir {
        "down" => (0, amount),
        "up" => (0, -amount),
        "right" => (amount, 0),
        "left" => (-amount, 0),
        _ => return None,
    };
    Some(Action::Scroll {
        x: pointer.x,
        y: pointer.y,
        dx,
        dy,
    })
}

/// Fixed phrases (the whole request) that map to one key chord.
fn phrase_key(p: &str) -> Option<&'static str> {
    Some(match p {
        "next tab" | "switch tab" | "next tab over" => "ctrl+Tab",
        "previous tab" | "last tab" | "previous tab over" | "prior tab" => "ctrl+shift+Tab",
        "new tab" | "open a new tab" | "open new tab" => "ctrl+t",
        "close tab" | "close the tab" | "close this tab" => "ctrl+w",
        "go back" | "back" | "navigate back" => "alt+Left",
        "go forward" | "forward" | "navigate forward" => "alt+Right",
        "refresh" | "reload" | "refresh the page" | "reload the page" | "refresh page"
        | "reload page" => "F5",
        "zoom in" => "ctrl+=",
        "zoom out" => "ctrl+minus",
        "reset zoom" | "actual size" => "ctrl+0",
        "select all" => "ctrl+a",
        "copy" | "copy that" => "ctrl+c",
        "paste" | "paste that" => "ctrl+v",
        "cut" | "cut that" => "ctrl+x",
        "undo" | "undo that" => "ctrl+z",
        "redo" | "redo that" => "ctrl+shift+z",
        "scroll to the top" | "scroll to top" | "go to the top" | "top of the page" => "Home",
        "scroll to the bottom" | "scroll to bottom" | "go to the bottom" | "bottom of the page" => {
            "End"
        }
        "page down" => "Page_Down",
        "page up" => "Page_Up",
        _ => return None,
    })
}

/// A count after "volume up": nothing = `plain`, "a bit" = 1, "a lot" = 5, "3" / "three times".
fn amount(rest: &[&str], plain: usize) -> Option<usize> {
    match rest {
        [] => Some(plain),
        ["a", "bit" | "little"] | ["bit" | "little"] | ["slightly"] => Some(1),
        ["a", "lot"] | ["a", "lot", "more"] | ["lot"] | ["much"] | ["way"] => Some(5),
        [n] | [n, "times" | "time"] => number(n).map(|n| n.clamp(1, 20) as usize),
        _ => None,
    }
}

/// One press of a media key, `n` times.
fn media(keysym: &str, n: usize) -> Vec<Action> {
    (0..n)
        .map(|_| Action::Key {
            keys: keysym.into(),
        })
        .collect()
}

fn ordinal(w: &str) -> Option<i32> {
    ["first", "second", "third", "fourth", "fifth", "sixth"]
        .iter()
        .position(|o| *o == w)
        .map(|i| i as i32 + 1)
}

/// Words that mean this is not "switch to a window by name" even though it starts that way.
const NOT_A_WINDOW: &[&str] = &[
    "next",
    "previous",
    "prior",
    "last",
    "tab",
    "tabs",
    "page",
    "top",
    "bottom",
    "workspace",
    "workspaces",
    "desktop",
    "monitor",
    "screen",
    "left",
    "right",
    "back",
    "forward",
    "it",
    "that",
    "this",
    "there",
    "here",
    "the",
    "a",
    "an",
    "my",
    "up",
    "down",
    "sleep",
    "off",
];

/// Desktop, window and media commands that need no model: workspaces, windows, volume, tracks.
/// Everything here is reversible; closing a window is the one that asks first (in the executor).
fn parse_desktop(ws: &[Word], phrase: &str) -> Option<Vec<Action>> {
    let workspace = |to: &str| Some(vec![Action::Workspace { to: to.into() }]);
    let window = |op: WindowOp| Some(vec![Action::Window { op, title: None }]);
    // Whole-phrase commands.
    match phrase {
        "next workspace"
        | "switch workspace"
        | "switch workspaces"
        | "change workspace"
        | "next desktop"
        | "switch desktop"
        | "change desktop"
        | "workspace right"
        | "desktop right"
        | "next virtual desktop"
        | "go to the next workspace"
        | "go to next workspace"
        | "move to the next workspace"
        | "switch to the next workspace"
        | "switch to next workspace"
        | "go to the next desktop" => return workspace("next"),
        "previous workspace"
        | "prior workspace"
        | "previous desktop"
        | "workspace left"
        | "desktop left"
        | "previous virtual desktop"
        | "go to the previous workspace"
        | "go to previous workspace"
        | "move to the previous workspace"
        | "switch to the previous workspace"
        | "switch to previous workspace"
        | "go to the previous desktop" => return workspace("previous"),
        "show desktop"
        | "show the desktop"
        | "show my desktop"
        | "minimize all"
        | "minimize all windows"
        | "minimize everything"
        | "minimise all"
        | "minimise everything" => return window(WindowOp::ShowDesktop),
        "minimize"
        | "minimize window"
        | "minimize this window"
        | "minimize the window"
        | "minimize the current window"
        | "minimise"
        | "minimise window"
        | "minimise this window"
        | "minimise the window" => return window(WindowOp::Minimize),
        "maximize"
        | "maximize window"
        | "maximize this window"
        | "maximize the window"
        | "maximize the current window"
        | "maximise"
        | "maximise window"
        | "maximise this window"
        | "maximise the window" => return window(WindowOp::Maximize),
        "restore window"
        | "restore the window"
        | "restore this window"
        | "unmaximize"
        | "unmaximize window"
        | "unmaximize the window"
        | "unmaximise"
        | "unmaximise window" => return window(WindowOp::Restore),
        "fullscreen"
        | "full screen"
        | "go fullscreen"
        | "go full screen"
        | "make it fullscreen"
        | "make it full screen"
        | "enter fullscreen"
        | "enter full screen"
        | "make this fullscreen"
        | "make this window fullscreen" => return window(WindowOp::Fullscreen),
        "exit fullscreen" | "exit full screen" | "leave fullscreen" | "leave full screen"
        | "stop fullscreen" | "stop full screen" | "un fullscreen" | "unfullscreen" => {
            return window(WindowOp::ExitFullscreen)
        }
        "close window"
        | "close the window"
        | "close this window"
        | "close the current window"
        | "close current window" => return window(WindowOp::Close),
        "next window" | "switch window" | "switch windows" | "change window" | "alt tab" => {
            return Some(key("alt+Tab"))
        }
        "previous window" | "prior window" => return Some(key("alt+shift+Tab")),
        "reopen tab"
        | "reopen the tab"
        | "reopen closed tab"
        | "reopen the closed tab"
        | "restore tab"
        | "restore the tab"
        | "undo close tab" => return Some(key("ctrl+shift+t")),
        // Media
        "mute" | "unmute" | "mute sound" | "mute the sound" | "mute volume" | "mute the volume"
        | "toggle mute" | "sound off" | "sound on" => return Some(key("XF86AudioMute")),
        "play music" | "pause music" | "play the music" | "pause the music" | "resume music"
        | "resume the music" | "play pause" | "play or pause" | "play song" | "pause song"
        | "pause the song" | "play the song" | "pause the video" | "play the video"
        | "resume the video" | "pause video" | "play video" => return Some(key("XF86AudioPlay")),
        "next song" | "next track" | "skip song" | "skip track" | "skip this song"
        | "skip this track" | "play next song" | "play the next song" | "next music" => {
            return Some(key("XF86AudioNext"))
        }
        "previous song"
        | "previous track"
        | "last song"
        | "last track"
        | "play previous song"
        | "play the previous song"
        | "prior song"
        | "prior track" => return Some(key("XF86AudioPrev")),
        _ => {}
    }
    let toks: Vec<&str> = ws.iter().map(|w| w.low.as_str()).collect();
    // Volume: "volume up", "turn it down a bit", "louder 3 times".
    for (head, sym) in [
        (&["volume", "up"][..], "XF86AudioRaiseVolume"),
        (&["volume", "higher"][..], "XF86AudioRaiseVolume"),
        (&["increase", "volume"][..], "XF86AudioRaiseVolume"),
        (&["increase", "the", "volume"][..], "XF86AudioRaiseVolume"),
        (&["raise", "volume"][..], "XF86AudioRaiseVolume"),
        (&["raise", "the", "volume"][..], "XF86AudioRaiseVolume"),
        (&["turn", "it", "up"][..], "XF86AudioRaiseVolume"),
        (&["turn", "the", "volume", "up"][..], "XF86AudioRaiseVolume"),
        (&["turn", "up", "the", "volume"][..], "XF86AudioRaiseVolume"),
        (&["louder"][..], "XF86AudioRaiseVolume"),
        (&["volume", "down"][..], "XF86AudioLowerVolume"),
        (&["volume", "lower"][..], "XF86AudioLowerVolume"),
        (&["decrease", "volume"][..], "XF86AudioLowerVolume"),
        (&["decrease", "the", "volume"][..], "XF86AudioLowerVolume"),
        (&["lower", "volume"][..], "XF86AudioLowerVolume"),
        (&["lower", "the", "volume"][..], "XF86AudioLowerVolume"),
        (&["turn", "it", "down"][..], "XF86AudioLowerVolume"),
        (
            &["turn", "the", "volume", "down"][..],
            "XF86AudioLowerVolume",
        ),
        (
            &["turn", "down", "the", "volume"][..],
            "XF86AudioLowerVolume",
        ),
        (&["quieter"][..], "XF86AudioLowerVolume"),
        (&["softer"][..], "XF86AudioLowerVolume"),
    ] {
        if toks.starts_with(head) {
            return amount(&toks[head.len()..], 2).map(|n| media(sym, n));
        }
    }
    // "workspace 2", "go to desktop three", "switch to the second workspace".
    let mut t = &toks[..];
    while matches!(
        t.first(),
        Some(&("go" | "switch" | "move" | "change" | "to" | "the" | "show"))
    ) {
        t = &t[1..];
    }
    match t {
        [kind @ ("workspace" | "desktop"), n] => {
            let _ = kind;
            if let Some(n) = number(n).filter(|n| (1..=9).contains(n)) {
                return workspace(&n.to_string());
            }
        }
        [o, "workspace" | "desktop"] => {
            if let Some(n) = ordinal(o) {
                return workspace(&n.to_string());
            }
        }
        _ => {}
    }
    // "switch to firefox", "focus the terminal", "bring up files".
    let two_word_lead = [
        ["switch", "to"],
        ["go", "to"],
        ["focus", "on"],
        ["bring", "up"],
    ]
    .iter()
    .any(|lead| toks.starts_with(lead));
    let rest: Option<&[&str]> = if two_word_lead {
        Some(&toks[2..])
    } else if toks.first() == Some(&"focus") {
        Some(&toks[1..])
    } else {
        None
    };
    if let Some(rest) = rest {
        let mut name: Vec<&str> = rest.to_vec();
        if name.first() == Some(&"the") {
            name.remove(0);
        }
        if matches!(
            name.last(),
            Some(&("window" | "app" | "application" | "program"))
        ) {
            name.pop();
        }
        let plain = !name.is_empty()
            && name.len() <= 3
            && name.iter().all(|w| {
                w.chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
            })
            && !name
                .iter()
                .any(|w| NOT_A_WINDOW.contains(w) || number(w).is_some());
        if plain {
            return Some(vec![Action::Window {
                op: WindowOp::Focus,
                title: Some(name.join(" ")),
            }]);
        }
    }
    None
}

fn click(button: MouseButton, count: u32, p: Point) -> Vec<Action> {
    vec![Action::Click {
        x: p.x,
        y: p.y,
        button,
        count,
    }]
}

/// Half of a scroll, but never zero in a direction that was non-zero.
fn half(n: i32) -> i32 {
    if n == 0 {
        0
    } else {
        n.signum() * (n.abs() / 2).max(1)
    }
}

/// Parse a request into model-free actions, or `None` if it needs the model.
///
/// `pointer` is where the mouse is now (scrolls and clicks happen there). `now` is passed in so
/// the 15-second "again" window is testable.
pub fn parse_instant(
    text: &str,
    pointer: Point,
    mem: &mut InstantMemory,
    now: Instant,
) -> Option<Vec<Action>> {
    let mut ws = words(text);
    // Politeness and the assistant's name.
    while matches!(
        ws.first().map(|w| w.low.as_str()),
        Some("please" | "ghostwright" | "hey" | "ok" | "okay")
    ) {
        ws.remove(0);
    }
    while matches!(
        ws.last().map(|w| w.low.as_str()),
        Some("please" | "ghostwright")
    ) {
        ws.pop();
    }
    let first = ws.first()?.low.clone();
    let phrase = ws
        .iter()
        .map(|w| w.low.as_str())
        .collect::<Vec<_>>()
        .join(" ");

    let out = match first.as_str() {
        "press" | "hit" => parse_press(&ws[1..]),
        "type" => parse_type(&ws[1..]),
        "open" => parse_open(&ws[1..]),
        "scroll" if phrase_key(&phrase).is_none() => {
            parse_scroll(&ws[1..], pointer).map(|a| vec![a])
        }
        _ => None,
    }
    .or_else(|| phrase_key(&phrase).map(key))
    .or_else(|| parse_desktop(&ws, &phrase))
    .or_else(|| match phrase.as_str() {
        "click" | "left click" => Some(click(MouseButton::Left, 1, pointer)),
        "double click" | "double click here" => Some(click(MouseButton::Left, 2, pointer)),
        "triple click" => Some(click(MouseButton::Left, 3, pointer)),
        "right click" => Some(click(MouseButton::Right, 1, pointer)),
        "middle click" => Some(click(MouseButton::Middle, 1, pointer)),
        "again" | "do it again" | "once more" | "repeat" | "repeat that" => {
            mem.recall(now).cloned().map(|a| vec![a])
        }
        "a little more" | "a bit more" | "little more" | "bit more" | "more"
        | "a little further" => match mem.recall(now)? {
            Action::Scroll { x, y, dx, dy } => Some(vec![Action::Scroll {
                x: *x,
                y: *y,
                dx: half(*dx),
                dy: half(*dy),
            }]),
            _ => None,
        },
        _ => None,
    })?;
    for a in &out {
        mem.remember(a, now);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(text: &str) -> Option<Vec<Action>> {
        parse_instant(
            text,
            Point::new(100, 200),
            &mut InstantMemory::new(),
            Instant::now(),
        )
    }

    fn one(text: &str) -> Action {
        let v = p(text).unwrap_or_else(|| panic!("'{text}' should be instant"));
        assert_eq!(v.len(), 1, "{text}");
        v.into_iter().next().unwrap()
    }

    fn scroll(dx: i32, dy: i32) -> Action {
        Action::Scroll {
            x: 100,
            y: 200,
            dx,
            dy,
        }
    }

    fn keys(k: &str) -> Action {
        Action::Key { keys: k.into() }
    }

    fn ws(to: &str) -> Action {
        Action::Workspace { to: to.into() }
    }

    fn win(op: WindowOp) -> Action {
        Action::Window { op, title: None }
    }

    fn focus(t: &str) -> Action {
        Action::Window {
            op: WindowOp::Focus,
            title: Some(t.into()),
        }
    }

    #[test]
    fn workspaces() {
        // The phrase that used to go to the model and get stuck.
        assert_eq!(one("switch workspace"), ws("next"));
        assert_eq!(one("Switch workspace."), ws("next"));
        assert_eq!(one("please switch workspace please"), ws("next"));
        assert_eq!(one("next workspace"), ws("next"));
        assert_eq!(one("change desktop"), ws("next"));
        assert_eq!(one("go to the next workspace"), ws("next"));
        assert_eq!(one("previous workspace"), ws("previous"));
        assert_eq!(one("workspace left"), ws("previous"));
        assert_eq!(one("workspace 2"), ws("2"));
        assert_eq!(one("go to desktop three"), ws("3"));
        assert_eq!(one("switch to workspace 4"), ws("4"));
        assert_eq!(one("switch to the second workspace"), ws("2"));
        assert_eq!(one("first desktop"), ws("1"));
        // Not ours.
        assert!(p("workspace 0").is_none());
        assert!(p("workspace 12").is_none());
        assert!(p("switch workspace and open firefox").is_none());
        assert!(p("move this window to workspace 2").is_none());
    }

    #[test]
    fn windows() {
        assert_eq!(one("show desktop"), win(WindowOp::ShowDesktop));
        assert_eq!(one("show the desktop"), win(WindowOp::ShowDesktop));
        assert_eq!(one("minimize"), win(WindowOp::Minimize));
        assert_eq!(one("minimise this window"), win(WindowOp::Minimize));
        assert_eq!(one("maximize the window"), win(WindowOp::Maximize));
        assert_eq!(one("restore window"), win(WindowOp::Restore));
        assert_eq!(one("fullscreen"), win(WindowOp::Fullscreen));
        assert_eq!(one("make it full screen"), win(WindowOp::Fullscreen));
        assert_eq!(one("exit fullscreen"), win(WindowOp::ExitFullscreen));
        assert_eq!(one("close this window"), win(WindowOp::Close));
        assert_eq!(one("next window"), keys("alt+Tab"));
        assert_eq!(one("previous window"), keys("alt+shift+Tab"));
        assert_eq!(one("reopen closed tab"), keys("ctrl+shift+t"));
        // Closing a *tab* is still the old shortcut, not the window.
        assert_eq!(one("close tab"), keys("ctrl+w"));
        assert!(p("close all my windows and open a new one").is_none());
        assert!(p("minimize the browser and open the calculator").is_none());
    }

    #[test]
    fn switching_to_a_window_by_name() {
        assert_eq!(one("switch to firefox"), focus("firefox"));
        assert_eq!(one("Go to the terminal"), focus("terminal"));
        assert_eq!(one("focus files window"), focus("files"));
        assert_eq!(one("bring up the file manager"), focus("file manager"));
        assert_eq!(
            one("focus on visual studio code"),
            focus("visual studio code")
        );
        // These are other commands or tasks, not a window name.
        assert!(p("switch to the next tab").is_none());
        assert!(p("go to the top").is_some()); // the existing Home shortcut, not a window
        assert_eq!(one("go to the top"), keys("Home"));
        assert!(p("go to the next page").is_none());
        assert!(p("switch to").is_none());
        assert!(p("focus").is_none());
        assert!(p("go to 3").is_none());
        assert!(p("go to the settings page of my account and change the password").is_none());
    }

    #[test]
    fn volume_and_media() {
        let up = || Action::Key {
            keys: "XF86AudioRaiseVolume".into(),
        };
        let down = || Action::Key {
            keys: "XF86AudioLowerVolume".into(),
        };
        assert_eq!(p("volume up").unwrap(), vec![up(), up()]);
        assert_eq!(p("louder").unwrap(), vec![up(), up()]);
        assert_eq!(p("turn the volume down").unwrap(), vec![down(), down()]);
        assert_eq!(p("volume up a bit").unwrap(), vec![up()]);
        assert_eq!(p("volume up a lot").unwrap(), vec![up(); 5]);
        assert_eq!(p("quieter 3 times").unwrap(), vec![down(); 3]);
        assert_eq!(p("volume down 99").unwrap().len(), 20, "capped");
        assert_eq!(one("mute"), keys("XF86AudioMute"));
        assert_eq!(one("unmute"), keys("XF86AudioMute"));
        assert_eq!(one("play music"), keys("XF86AudioPlay"));
        assert_eq!(one("pause the music"), keys("XF86AudioPlay"));
        assert_eq!(one("next song"), keys("XF86AudioNext"));
        assert_eq!(one("skip this track"), keys("XF86AudioNext"));
        assert_eq!(one("previous song"), keys("XF86AudioPrev"));
        // Not ours.
        assert!(p("volume up until it is loud enough for the neighbours").is_none());
        assert!(p("play the new album by the band I told you about").is_none());
    }

    #[test]
    fn scrolling() {
        assert_eq!(one("scroll down"), scroll(0, 5));
        assert_eq!(one("Scroll up."), scroll(0, -5));
        assert_eq!(one("scroll down a bit"), scroll(0, 2));
        assert_eq!(one("scroll down a little"), scroll(0, 2));
        assert_eq!(one("scroll down a lot"), scroll(0, 15));
        assert_eq!(one("scroll down 3"), scroll(0, 3));
        assert_eq!(one("scroll up three"), scroll(0, -3));
        assert_eq!(one("scroll left 2 times"), scroll(-2, 0));
        assert_eq!(one("scroll right"), scroll(5, 0));
        assert_eq!(one("scroll down 9999"), scroll(0, 50));
        assert_eq!(one("please scroll down"), scroll(0, 5));
        assert_eq!(one("hey ghostwright, scroll down please"), scroll(0, 5));
        assert_eq!(one("scroll to the top"), keys("Home"));
        assert_eq!(one("scroll to the bottom"), keys("End"));
        // Not ours: let the model handle it.
        assert!(p("scroll down until you see the pricing table").is_none());
        assert!(p("scroll sideways").is_none());
    }

    #[test]
    fn phrases_and_chords() {
        assert_eq!(one("next tab"), keys("ctrl+Tab"));
        assert_eq!(one("previous tab"), keys("ctrl+shift+Tab"));
        assert_eq!(one("zoom in"), keys("ctrl+="));
        assert_eq!(one("zoom out"), keys("ctrl+minus"));
        assert_eq!(one("go back"), keys("alt+Left"));
        assert_eq!(one("reload"), keys("F5"));
        assert_eq!(one("press ctrl+t"), keys("ctrl+t"));
        assert_eq!(one("press Ctrl+Shift+T"), keys("ctrl+shift+t"));
        assert_eq!(one("press control t"), keys("ctrl+t"));
        assert_eq!(one("press enter"), keys("Return"));
        assert_eq!(one("press escape"), keys("Escape"));
        assert_eq!(one("press page down"), keys("Page_Down"));
        assert_eq!(one("hit return"), keys("Return"));
        assert!(p("press the big green button").is_none());
        assert!(p("press").is_none());
    }

    #[test]
    fn clicks_happen_at_the_pointer() {
        let c = |button, count| Action::Click {
            x: 100,
            y: 200,
            button,
            count,
        };
        assert_eq!(one("click"), c(MouseButton::Left, 1));
        assert_eq!(one("double click"), c(MouseButton::Left, 2));
        assert_eq!(one("double-click"), c(MouseButton::Left, 2));
        assert_eq!(one("right click"), c(MouseButton::Right, 1));
        // "click the save button" is a task.
        assert!(p("click the save button").is_none());
    }

    #[test]
    fn typing() {
        assert_eq!(
            one("type hello"),
            Action::Type {
                text: "hello".into()
            }
        );
        assert_eq!(
            one("type Hello World"),
            Action::Type {
                text: "Hello World".into()
            }
        );
        assert_eq!(
            one("type \"see you at 5, ok\""),
            Action::Type {
                text: "see you at 5, ok".into()
            }
        );
        assert_eq!(
            one("type “a summary of this and send it”"),
            Action::Type {
                text: "a summary of this and send it".into()
            }
        );
        // Task-shaped or long unquoted text is the model's job.
        assert!(p("type a summary of this page and send it").is_none());
        assert!(p("type my address into the form").is_none());
        assert!(p("type one two three four five six seven").is_none());
        assert!(p("type").is_none());
    }

    #[test]
    fn opening_things() {
        assert_eq!(
            one("open example.com"),
            Action::OpenUrl {
                url: "https://example.com".into()
            }
        );
        assert_eq!(
            one("open github.com/trending"),
            Action::OpenUrl {
                url: "https://github.com/trending".into()
            }
        );
        assert_eq!(
            one("open http://localhost:8080"),
            Action::OpenUrl {
                url: "http://localhost:8080".into()
            }
        );
        assert_eq!(
            one("open example dot com"),
            Action::OpenUrl {
                url: "https://example.com".into()
            }
        );
        assert_eq!(
            one("open firefox"),
            Action::Launch {
                name: "firefox".into()
            }
        );
        assert_eq!(
            one("Open the calculator app."),
            Action::Launch {
                name: "calculator".into()
            }
        );
        assert_eq!(
            one("open visual studio code"),
            Action::Launch {
                name: "visual studio code".into()
            }
        );
        // Too long / odd names go to the model; so do file names that are not domains.
        assert!(p("open the file called report from last quarter").is_none());
        assert!(p("open; rm -rf /").is_none());
        assert!(p("open").is_none());
    }

    #[test]
    fn again_and_a_little_more_repeat_a_recent_scroll() {
        let t0 = Instant::now();
        let mut mem = InstantMemory::new();
        let ptr = Point::new(10, 20);
        assert!(
            parse_instant("again", ptr, &mut mem, t0).is_none(),
            "nothing to repeat yet"
        );
        let first = parse_instant("scroll down 6", ptr, &mut mem, t0).unwrap();
        assert_eq!(
            first,
            vec![Action::Scroll {
                x: 10,
                y: 20,
                dx: 0,
                dy: 6
            }]
        );
        let t1 = t0 + Duration::from_secs(5);
        assert_eq!(
            parse_instant("again", ptr, &mut mem, t1).unwrap(),
            vec![Action::Scroll {
                x: 10,
                y: 20,
                dx: 0,
                dy: 6
            }]
        );
        assert_eq!(
            parse_instant("a little more", ptr, &mut mem, t1).unwrap(),
            vec![Action::Scroll {
                x: 10,
                y: 20,
                dx: 0,
                dy: 3
            }]
        );
        // Repeating refreshes the window; staying silent for 15 s+ does not.
        let t2 = t1 + Duration::from_secs(20);
        assert!(parse_instant("again", ptr, &mut mem, t2).is_none());
        assert!(parse_instant("a bit more", ptr, &mut mem, t2).is_none());
    }

    #[test]
    fn again_repeats_a_key_but_never_a_click_or_text() {
        let t = Instant::now();
        let mut mem = InstantMemory::new();
        let ptr = Point::new(0, 0);
        parse_instant("press down", ptr, &mut mem, t).unwrap();
        assert_eq!(
            parse_instant("again", ptr, &mut mem, t).unwrap(),
            vec![keys("down")]
        );
        assert!(parse_instant("a little more", ptr, &mut mem, t).is_none());
        let mut mem = InstantMemory::new();
        parse_instant("click", ptr, &mut mem, t).unwrap();
        assert!(parse_instant("again", ptr, &mut mem, t).is_none());
        parse_instant("type hi", ptr, &mut mem, t).unwrap();
        assert!(parse_instant("again", ptr, &mut mem, t).is_none());
    }

    #[test]
    fn half_never_rounds_a_move_to_nothing() {
        assert_eq!(half(5), 2);
        assert_eq!(half(-5), -2);
        assert_eq!(half(1), 1);
        assert_eq!(half(-1), -1);
        assert_eq!(half(0), 0);
    }

    #[test]
    fn ordinary_tasks_are_left_alone() {
        for t in [
            "open the calculator and compute 17 * 23",
            "search for flights to Lisbon",
            "what is on my screen",
            "",
            "   ",
            "stop",
            "again please do the whole report",
        ] {
            assert!(p(t).is_none(), "'{t}' must go to the model");
        }
    }

    #[test]
    fn parsing_is_fast() {
        let mut mem = InstantMemory::new();
        let t = Instant::now();
        let start = Instant::now();
        for i in 0..1000 {
            let _ = parse_instant(
                if i % 2 == 0 {
                    "scroll down a bit"
                } else {
                    "search for flights to Lisbon"
                },
                Point::new(1, 1),
                &mut mem,
                t,
            );
        }
        assert!(
            start.elapsed() < Duration::from_millis(50),
            "{:?}",
            start.elapsed()
        );
    }
}

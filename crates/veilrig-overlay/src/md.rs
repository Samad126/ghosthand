//! A tiny Markdown subset for the top bar's reply: **bold**, *italic*, `code`, `# headings`,
//! bullet and numbered lists. Anything else is shown as plain text.

use crate::font;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Span {
    pub text: String,
    pub style: Style,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Para,
    Bullet,
    /// The label, e.g. `1.`
    Number(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub kind: Kind,
    /// Nesting depth of a list item (0..=2).
    pub level: usize,
    pub spans: Vec<Span>,
}

/// Inline markers: a marker only opens when its closing twin follows, so "5 * 3" stays literal.
fn inline(src: &str, base: Style) -> Vec<Span> {
    let chars: Vec<char> = src.chars().collect();
    let mut out: Vec<Span> = vec![];
    let mut cur = String::new();
    let mut st = base;
    let mut i = 0;
    let closes = |from: usize, pat: &[char]| -> bool {
        (from..chars.len().saturating_sub(pat.len() - 1)).any(|j| chars[j..j + pat.len()] == *pat)
    };
    let flush = |cur: &mut String, st: Style, out: &mut Vec<Span>| {
        if !cur.is_empty() {
            out.push(Span {
                text: std::mem::take(cur),
                style: st,
            });
        }
    };
    while i < chars.len() {
        let c = chars[i];
        if c == '`' && (st.code || closes(i + 1, &['`'])) {
            flush(&mut cur, st, &mut out);
            st.code = !st.code;
            i += 1;
        } else if !st.code && c == '*' && chars.get(i + 1) == Some(&'*') {
            if st.bold != base.bold || closes(i + 2, &['*', '*']) {
                flush(&mut cur, st, &mut out);
                st.bold = !st.bold;
                i += 2;
            } else {
                cur.push_str("**");
                i += 2;
            }
        } else if !st.code
            && c == '*'
            && (st.italic != base.italic
                || (chars.get(i + 1).is_some_and(|n| !n.is_whitespace()) && closes(i + 1, &['*'])))
        {
            flush(&mut cur, st, &mut out);
            st.italic = !st.italic;
            i += 1;
        } else {
            cur.push(c);
            i += 1;
        }
    }
    flush(&mut cur, st, &mut out);
    out
}

pub fn parse(src: &str) -> Vec<Block> {
    let mut blocks = vec![];
    let mut fenced = false;
    for raw in src.lines() {
        let t = raw.trim_start();
        if t.starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if t.trim().is_empty() {
            continue;
        }
        let level = ((raw.len() - t.len()) / 2).min(2);
        let code = Style {
            code: true,
            ..Style::default()
        };
        if fenced {
            blocks.push(Block {
                kind: Kind::Para,
                level: 0,
                spans: vec![Span {
                    text: t.trim_end().to_string(),
                    style: code,
                }],
            });
            continue;
        }
        let t = t.trim_end();
        let hashes = t.chars().take_while(|c| *c == '#').count();
        if (1..=6).contains(&hashes) && t[hashes..].starts_with(' ') {
            let bold = Style {
                bold: true,
                ..Style::default()
            };
            blocks.push(Block {
                kind: Kind::Para,
                level: 0,
                spans: inline(t[hashes..].trim(), bold),
            });
            continue;
        }
        let t = t.strip_prefix("> ").unwrap_or(t);
        if let Some(rest) = ["- ", "* ", "+ ", "• "]
            .iter()
            .find_map(|m| t.strip_prefix(m))
        {
            blocks.push(Block {
                kind: Kind::Bullet,
                level,
                spans: inline(rest.trim(), Style::default()),
            });
            continue;
        }
        let digits = t.chars().take_while(char::is_ascii_digit).count();
        if (1..=3).contains(&digits)
            && matches!(t[digits..].chars().next(), Some('.' | ')'))
            && t[digits + 1..].starts_with(' ')
        {
            blocks.push(Block {
                kind: Kind::Number(format!("{}.", &t[..digits])),
                level,
                spans: inline(t[digits + 1..].trim(), Style::default()),
            });
            continue;
        }
        blocks.push(Block {
            kind: Kind::Para,
            level: 0,
            spans: inline(t, Style::default()),
        });
    }
    blocks
}

/// One laid-out line: where it starts, an optional list marker, and the words with their styles.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub x: f32,
    pub marker: Option<(f32, String)>,
    pub words: Vec<(String, Style)>,
}

const MARKER_W: f32 = 20.0;
const LEVEL_W: f32 = 16.0;

/// Wrap `src` into lines no wider than `width` at text size `size`, keeping at most `max_lines`
/// (the last one ends in an ellipsis when something was cut).
pub fn layout(src: &str, size: f32, width: f32, max_lines: usize) -> Vec<Line> {
    let space = font::measure(" ", size);
    let mut lines: Vec<Line> = vec![];
    for b in parse(src) {
        let base = b.level as f32 * LEVEL_W;
        let listed = !matches!(b.kind, Kind::Para);
        let x = base + if listed { MARKER_W } else { 0.0 };
        let marker = match &b.kind {
            Kind::Para => None,
            Kind::Bullet => Some((base, "•".to_string())),
            Kind::Number(n) => Some((base, n.clone())),
        };
        let mut line = Line {
            x,
            marker,
            words: vec![],
        };
        let mut used = 0.0;
        for sp in &b.spans {
            for w in sp.text.split_whitespace() {
                let ww = font::measure_styled(w, size, sp.style.bold);
                let add = if line.words.is_empty() { 0.0 } else { space };
                if !line.words.is_empty() && x + used + add + ww > width {
                    lines.push(std::mem::replace(
                        &mut line,
                        Line {
                            x,
                            marker: None,
                            words: vec![],
                        },
                    ));
                    used = 0.0;
                }
                used += if line.words.is_empty() { 0.0 } else { space } + ww;
                line.words.push((w.to_string(), sp.style));
            }
        }
        if !line.words.is_empty() || line.marker.is_some() {
            lines.push(line);
        }
    }
    if lines.len() > max_lines {
        lines.truncate(max_lines);
        if let Some(last) = lines.last_mut() {
            if let Some((w, st)) = last.words.last_mut() {
                w.push('…');
                let _ = st;
            }
        }
    }
    lines
}

/// Width of a laid-out line's words (single spaces between).
pub fn line_width(l: &Line, size: f32) -> f32 {
    let space = font::measure(" ", size);
    l.words
        .iter()
        .enumerate()
        .map(|(i, (w, st))| {
            font::measure_styled(w, size, st.bold) + if i > 0 { space } else { 0.0 }
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(b: &Block) -> String {
        b.spans.iter().map(|s| s.text.as_str()).collect()
    }

    #[test]
    fn inline_bold_italic_code() {
        let b = &parse("a **bold** and *it* and `x`")[0];
        let styles: Vec<(String, Style)> =
            b.spans.iter().map(|s| (s.text.clone(), s.style)).collect();
        assert!(styles.iter().any(|(t, s)| t == "bold" && s.bold));
        assert!(styles.iter().any(|(t, s)| t == "it" && s.italic));
        assert!(styles.iter().any(|(t, s)| t == "x" && s.code));
        assert_eq!(text(b), "a bold and it and x");
    }

    #[test]
    fn stray_markers_stay_literal() {
        assert_eq!(text(&parse("5 * 3 = 15")[0]), "5 * 3 = 15");
        assert_eq!(text(&parse("a ** b")[0]), "a ** b");
    }

    #[test]
    fn lists_and_headings() {
        let bs = parse("# Title\n- one\n  - nested\n2. two\nplain");
        assert!(bs[0].spans[0].style.bold);
        assert_eq!(bs[1].kind, Kind::Bullet);
        assert_eq!((bs[2].kind.clone(), bs[2].level), (Kind::Bullet, 1));
        assert_eq!(bs[3].kind, Kind::Number("2.".into()));
        assert_eq!(bs[4].kind, Kind::Para);
    }

    #[test]
    fn layout_wraps_and_truncates() {
        let long = "word ".repeat(200);
        let ls = layout(&long, 15.0, 300.0, 4);
        assert_eq!(ls.len(), 4);
        assert!(ls.last().unwrap().words.last().unwrap().0.ends_with('…'));
        assert!(ls.iter().all(|l| line_width(l, 15.0) <= 300.0 + 20.0));
        let l = layout("- a\n- b", 15.0, 300.0, 4);
        assert_eq!(l.len(), 2);
        assert!(l[0].marker.is_some() && l[0].x > 0.0);
    }
}

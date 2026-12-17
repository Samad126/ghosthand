//! `veilrig act ...`: build an [`Action`] from JSON or a compact shorthand.

use anyhow::{Context, Result, anyhow, bail};
use veilrig_core::action::{Action, MouseButton, WindowOp};

fn int(s: &str, what: &str) -> Result<i32> {
    s.parse()
        .with_context(|| format!("{what} must be an integer, got '{s}'"))
}

/// Accepts either one JSON argument (`{"type":"click","x":1,"y":2}`) or shorthand:
/// `click X Y [left|right|middle] [count]`, `move X Y`, `drag X1 Y1 X2 Y2`, `scroll X Y DY [DX]`,
/// `type TEXT...`, `key CHORD`, `wait MS`, `url URL`, `focus ID`, `clipboard [TEXT...]`, `windows`, `cursor`.
pub fn parse(args: &[String]) -> Result<Action> {
    let first = args.first().ok_or_else(|| anyhow!("no action given"))?;
    if first.trim_start().starts_with('{') {
        if args.len() != 1 {
            bail!("pass the JSON action as a single quoted argument");
        }
        return serde_json::from_str(first).context("invalid action JSON");
    }
    let rest = &args[1..];
    let need = |n: usize, usage: &str| -> Result<()> {
        if rest.len() < n {
            bail!("usage: act {usage}");
        }
        Ok(())
    };
    Ok(match first.as_str() {
        "click" => {
            need(2, "click X Y [left|right|middle] [count]")?;
            let button = match rest.get(2).map(String::as_str) {
                None | Some("left") => MouseButton::Left,
                Some("right") => MouseButton::Right,
                Some("middle") => MouseButton::Middle,
                Some(other) => bail!("unknown button '{other}'"),
            };
            let count = rest
                .get(3)
                .map(|c| int(c, "count"))
                .transpose()?
                .unwrap_or(1)
                .clamp(1, 3) as u32;
            Action::Click {
                x: int(&rest[0], "x")?,
                y: int(&rest[1], "y")?,
                button,
                count,
            }
        }
        "double-click" | "doubleclick" => {
            need(2, "double-click X Y")?;
            Action::Click {
                x: int(&rest[0], "x")?,
                y: int(&rest[1], "y")?,
                button: MouseButton::Left,
                count: 2,
            }
        }
        "move" => {
            need(2, "move X Y")?;
            Action::MouseMove {
                x: int(&rest[0], "x")?,
                y: int(&rest[1], "y")?,
            }
        }
        "drag" => {
            need(4, "drag X1 Y1 X2 Y2")?;
            Action::Drag {
                from_x: int(&rest[0], "x1")?,
                from_y: int(&rest[1], "y1")?,
                to_x: int(&rest[2], "x2")?,
                to_y: int(&rest[3], "y2")?,
            }
        }
        "scroll" => {
            need(3, "scroll X Y DY [DX]")?;
            Action::Scroll {
                x: int(&rest[0], "x")?,
                y: int(&rest[1], "y")?,
                dy: int(&rest[2], "dy")?,
                dx: rest.get(3).map(|d| int(d, "dx")).transpose()?.unwrap_or(0),
            }
        }
        "type" => {
            need(1, "type TEXT...")?;
            Action::Type {
                text: rest.join(" "),
            }
        }
        "key" => {
            need(1, "key CHORD")?;
            Action::Key {
                keys: rest[0].clone(),
            }
        }
        "wait" => {
            need(1, "wait MS")?;
            Action::Wait {
                ms: rest[0]
                    .parse()
                    .context("ms must be a non-negative integer")?,
            }
        }
        "url" | "open-url" => {
            need(1, "url URL")?;
            Action::OpenUrl {
                url: rest[0].clone(),
            }
        }
        "focus" => {
            need(1, "focus WINDOW_ID")?;
            Action::FocusWindow {
                id: rest[0].parse().context("window id must be an integer")?,
            }
        }
        "clipboard" => {
            if rest.is_empty() {
                Action::ClipboardGet
            } else {
                Action::ClipboardSet {
                    text: rest.join(" "),
                }
            }
        }
        "workspace" | "desktop" => {
            need(1, "workspace next|previous|N")?;
            Action::Workspace {
                to: rest[0].clone(),
            }
        }
        "window" => {
            need(
                1,
                "window focus TITLE | minimize | maximize | restore | fullscreen | exit-fullscreen | show-desktop | close",
            )?;
            let op = match rest[0].to_lowercase().replace('-', "_").as_str() {
                "focus" => WindowOp::Focus,
                "minimize" | "minimise" => WindowOp::Minimize,
                "maximize" | "maximise" => WindowOp::Maximize,
                "restore" => WindowOp::Restore,
                "fullscreen" => WindowOp::Fullscreen,
                "exit_fullscreen" => WindowOp::ExitFullscreen,
                "show_desktop" => WindowOp::ShowDesktop,
                "close" => WindowOp::Close,
                other => bail!("unknown window operation '{other}'"),
            };
            let title = (rest.len() > 1).then(|| rest[1..].join(" "));
            Action::Window { op, title }
        }
        "windows" => Action::ListWindows,
        "cursor" => Action::CursorPosition,
        other => bail!(
            "unknown action '{other}' (try: click, move, drag, scroll, type, key, wait, url, focus, clipboard, windows, workspace, window, cursor, or a JSON object)"
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Result<Action> {
        parse(&s.split_whitespace().map(String::from).collect::<Vec<_>>())
    }

    #[test]
    fn workspace_and_window_shorthand() {
        assert_eq!(
            p("workspace next").unwrap(),
            Action::Workspace { to: "next".into() }
        );
        assert_eq!(
            p("desktop 2").unwrap(),
            Action::Workspace { to: "2".into() }
        );
        assert_eq!(
            p("window focus visual studio code").unwrap(),
            Action::Window {
                op: WindowOp::Focus,
                title: Some("visual studio code".into())
            }
        );
        assert_eq!(
            p("window exit-fullscreen").unwrap(),
            Action::Window {
                op: WindowOp::ExitFullscreen,
                title: None
            }
        );
        assert!(p("window explode").is_err());
        assert!(p("workspace").is_err());
    }

    #[test]
    fn shorthand() {
        assert_eq!(
            p("click 10 20").unwrap(),
            Action::Click {
                x: 10,
                y: 20,
                button: MouseButton::Left,
                count: 1
            }
        );
        assert_eq!(
            p("click 1 2 right 2").unwrap(),
            Action::Click {
                x: 1,
                y: 2,
                button: MouseButton::Right,
                count: 2
            }
        );
        assert_eq!(
            p("double-click 3 4").unwrap(),
            Action::Click {
                x: 3,
                y: 4,
                button: MouseButton::Left,
                count: 2
            }
        );
        assert_eq!(
            p("scroll 5 6 -3").unwrap(),
            Action::Scroll {
                x: 5,
                y: 6,
                dx: 0,
                dy: -3
            }
        );
        assert_eq!(
            p("type hello big world").unwrap(),
            Action::Type {
                text: "hello big world".into()
            }
        );
        assert_eq!(
            p("key ctrl+shift+t").unwrap(),
            Action::Key {
                keys: "ctrl+shift+t".into()
            }
        );
        assert_eq!(p("clipboard").unwrap(), Action::ClipboardGet);
        assert_eq!(
            p("clipboard hi there").unwrap(),
            Action::ClipboardSet {
                text: "hi there".into()
            }
        );
        assert_eq!(
            p("drag 1 2 3 4").unwrap(),
            Action::Drag {
                from_x: 1,
                from_y: 2,
                to_x: 3,
                to_y: 4
            }
        );
    }

    #[test]
    fn json_and_errors() {
        let a = parse(&[r#"{"type":"key","keys":"Return"}"#.to_string()]).unwrap();
        assert_eq!(
            a,
            Action::Key {
                keys: "Return".into()
            }
        );
        assert!(p("click 1").is_err());
        assert!(p("click a b").is_err());
        assert!(p("click 1 2 sideways").is_err());
        assert!(p("frobnicate").is_err());
        assert!(parse(&[]).is_err());
        assert!(parse(&["{bad".into()]).is_err());
    }
}

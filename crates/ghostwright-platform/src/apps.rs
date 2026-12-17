//! Starting installed applications by name, from freedesktop `.desktop` entries.
//!
//! The name is matched against entry file names and `Name=` fields; the `Exec=` line is split
//! into an argument vector and run directly. No shell is ever involved.

use ghostwright_core::{Error, Result};
use std::path::PathBuf;
use std::process::Stdio;

/// The parts of a desktop entry that matter for launching.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub exec: String,
}

/// Directories that hold `applications/*.desktop`, most specific first.
pub fn data_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![];
    if let Some(h) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        dirs.push(PathBuf::from(h));
    } else if let Some(h) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(h).join(".local/share"));
    }
    let sys = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    dirs.extend(sys.split(':').filter(|d| !d.is_empty()).map(PathBuf::from));
    dirs.into_iter().map(|d| d.join("applications")).collect()
}

fn parse_entry(id: &str, text: &str) -> Option<Entry> {
    let mut in_main = false;
    let (mut name, mut exec, mut kind) = (None, None, None);
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_main = line == "[Desktop Entry]";
            continue;
        }
        if !in_main {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        match k.trim() {
            "Name" => name = Some(v.trim().to_string()),
            "Exec" => exec = Some(v.trim().to_string()),
            "Type" => kind = Some(v.trim().to_string()),
            "NoDisplay" | "Hidden" if v.trim().eq_ignore_ascii_case("true") => return None,
            _ => {}
        }
    }
    if kind.as_deref().is_some_and(|k| k != "Application") {
        return None;
    }
    Some(Entry {
        id: id.to_string(),
        name: name?,
        exec: exec?,
    })
}

/// How well `entry` matches the wanted name (higher is better, 0 = no match).
fn score(entry: &Entry, want: &str) -> u32 {
    let want = want.to_lowercase();
    let id = entry.id.to_lowercase();
    let name = entry.name.to_lowercase();
    let last_segment = id.rsplit('.').next().unwrap_or(&id);
    if id == want || name == want {
        100
    } else if last_segment == want || last_segment == want.replace(' ', "-") {
        90
    } else if name.starts_with(&format!("{want} ")) || id.starts_with(&format!("{want}-")) {
        70
    } else if name.split_whitespace().any(|w| w == want) {
        50
    } else {
        0
    }
}

/// The best desktop entry for `want` among `dirs` (first directory wins ties).
pub fn find_entry(dirs: &[PathBuf], want: &str) -> Option<Entry> {
    let mut best: Option<(u32, Entry)> = None;
    for dir in dirs {
        let Ok(rd) = std::fs::read_dir(dir) else {
            continue;
        };
        let mut files: Vec<PathBuf> = rd
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|e| e == "desktop"))
            .collect();
        files.sort();
        for f in files {
            let id = f.file_stem().and_then(|s| s.to_str()).unwrap_or("");
            let Some(entry) = std::fs::read_to_string(&f)
                .ok()
                .and_then(|t| parse_entry(id, &t))
            else {
                continue;
            };
            let s = score(&entry, want);
            if s > 0 && best.as_ref().is_none_or(|(b, _)| s > *b) {
                best = Some((s, entry));
            }
        }
    }
    best.map(|(_, e)| e)
}

/// Split an `Exec=` value into arguments: quotes and backslashes are honoured, field codes
/// (`%f`, `%U`, …) are dropped and `%%` becomes `%`.
pub fn exec_argv(exec: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut has = false;
    let mut quote: Option<char> = None;
    let mut it = exec.chars().peekable();
    while let Some(c) = it.next() {
        match (c, quote) {
            ('\\', _) => {
                if let Some(n) = it.next() {
                    cur.push(n);
                    has = true;
                }
            }
            ('"' | '\'', None) => {
                quote = Some(c);
                has = true;
            }
            (q, Some(open)) if q == open => quote = None,
            (c, None) if c.is_whitespace() => {
                if has {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            (c, _) => {
                cur.push(c);
                has = true;
            }
        }
    }
    if has {
        out.push(cur);
    }
    out.into_iter()
        .filter_map(|a| {
            if a.len() == 2 && a.starts_with('%') && a != "%%" {
                None
            } else {
                Some(a.replace("%%", "%"))
            }
        })
        .collect()
}

fn on_path(bin: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|p| {
        std::env::split_paths(&p)
            .map(|d| d.join(bin))
            .find(|f| f.is_file())
    })
}

fn spawn(argv: &[String]) -> Result<()> {
    let (prog, args) = argv
        .split_first()
        .ok_or_else(|| Error::platform("empty command"))?;
    std::process::Command::new(prog)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| Error::platform(format!("cannot start {prog}: {e}")))
}

/// Start the application called `name`: a desktop entry if one matches, else a program of that
/// name on `PATH`.
pub fn launch(name: &str) -> Result<()> {
    launch_in(&data_dirs(), name)
}

pub fn launch_in(dirs: &[PathBuf], name: &str) -> Result<()> {
    if let Some(entry) = find_entry(dirs, name) {
        let argv = exec_argv(&entry.exec);
        if !argv.is_empty() {
            return spawn(&argv);
        }
    }
    let bin = name.to_lowercase().replace(' ', "-");
    if !bin.contains('/') && on_path(&bin).is_some() {
        return spawn(&[bin]);
    }
    Err(Error::platform(format!("no application named '{name}'")))
}

/// Used by `doctor`: how many launchable entries were found.
pub fn count_entries(dirs: &[PathBuf]) -> usize {
    dirs.iter()
        .filter_map(|d| std::fs::read_dir(d).ok())
        .flatten()
        .filter(|e| {
            e.as_ref()
                .ok()
                .is_some_and(|e| e.path().extension().is_some_and(|x| x == "desktop"))
        })
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("gh-apps-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn write(dir: &Path, file: &str, body: &str) {
        std::fs::write(dir.join(file), body).unwrap();
    }

    #[test]
    fn argv_handles_quotes_and_field_codes() {
        assert_eq!(exec_argv("firefox %u"), ["firefox"]);
        assert_eq!(
            exec_argv(r#"env FOO="a b" /usr/bin/app --new-window %U"#),
            ["env", "FOO=a b", "/usr/bin/app", "--new-window"]
        );
        assert_eq!(
            exec_argv(r#""/opt/My App/run" --flag 100%%"#),
            ["/opt/My App/run", "--flag", "100%"]
        );
        assert_eq!(exec_argv("  "), Vec::<String>::new());
        assert_eq!(
            exec_argv(r#"sh -c "echo \"hi\"""#),
            ["sh", "-c", r#"echo "hi""#]
        );
    }

    #[test]
    fn finds_entries_by_file_name_display_name_and_last_segment() {
        let d = tmp("find");
        write(
            &d,
            "firefox.desktop",
            "[Desktop Entry]\nType=Application\nName=Firefox Web Browser\nExec=firefox %u\n",
        );
        write(
            &d,
            "org.gnome.Calculator.desktop",
            "[Desktop Entry]\nType=Application\nName=Calculator\nExec=gnome-calculator\n",
        );
        write(
            &d,
            "hidden.desktop",
            "[Desktop Entry]\nType=Application\nName=Hidden Thing\nExec=x\nNoDisplay=true\n",
        );
        write(
            &d,
            "link.desktop",
            "[Desktop Entry]\nType=Link\nName=Link\nURL=http://x\n",
        );
        let dirs = [d.clone()];
        assert_eq!(find_entry(&dirs, "firefox").unwrap().id, "firefox");
        assert_eq!(find_entry(&dirs, "Firefox").unwrap().exec, "firefox %u");
        assert_eq!(
            find_entry(&dirs, "calculator").unwrap().exec,
            "gnome-calculator"
        );
        assert_eq!(find_entry(&dirs, "web").unwrap().id, "firefox"); // a word of the display name
        assert!(find_entry(&dirs, "hidden thing").is_none());
        assert!(find_entry(&dirs, "link").is_none());
        assert!(find_entry(&dirs, "nonexistent").is_none());
        assert_eq!(count_entries(&dirs), 4);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn earlier_directories_win_ties_and_better_matches_win_over_order() {
        let user = tmp("user");
        let sys = tmp("sys");
        write(
            &user,
            "editor.desktop",
            "[Desktop Entry]\nType=Application\nName=Editor\nExec=user-editor\n",
        );
        write(
            &sys,
            "editor.desktop",
            "[Desktop Entry]\nType=Application\nName=Editor\nExec=sys-editor\n",
        );
        write(
            &sys,
            "text-editor.desktop",
            "[Desktop Entry]\nType=Application\nName=Text Editor\nExec=te\n",
        );
        let e = find_entry(&[user.clone(), sys.clone()], "editor").unwrap();
        assert_eq!(e.exec, "user-editor");
        let _ = std::fs::remove_dir_all(user);
        let _ = std::fs::remove_dir_all(sys);
    }

    #[test]
    fn launches_the_exec_line_without_a_shell() {
        let d = tmp("launch");
        let marker = d.join("ran");
        // `touch` receives the path as one argument even though it contains a ';'.
        let target = d.join("a;b");
        write(
            &d,
            "marker.desktop",
            &format!(
                "[Desktop Entry]\nType=Application\nName=Marker\nExec=touch \"{}\" %F\n",
                target.display()
            ),
        );
        launch_in(std::slice::from_ref(&d), "marker").unwrap();
        for _ in 0..50 {
            if target.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(40));
        }
        assert!(target.exists(), "program was not started");
        assert!(!marker.exists());
        assert!(launch_in(std::slice::from_ref(&d), "definitely-not-installed-xyz").is_err());
        let _ = std::fs::remove_dir_all(d);
    }
}

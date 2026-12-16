//! Start at login, the freedesktop way: an entry in `~/.config/autostart`.
//!
//! Desktop environments that follow the XDG autostart specification (GNOME, KDE, Xfce, Cinnamon,
//! most window-manager setups with a session manager) run it when the user logs in. Nothing here
//! needs a service manager or elevated rights, and removing the file undoes it.

use std::io;
use std::path::{Path, PathBuf};

pub fn entry_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("autostart").join("ghosthand.desktop"))
}

/// Quote one `Exec=` argument as the desktop entry specification asks: double quotes, with
/// `"`, `` ` ``, `$` and `\` escaped, and `%` doubled.
fn exec_quote(arg: &str) -> String {
    if !arg.is_empty()
        && arg.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | '+' | ':' | '=')
        })
    {
        return arg.to_string();
    }
    let mut out = String::from("\"");
    for c in arg.chars() {
        match c {
            '"' | '`' | '$' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            '%' => out.push_str("%%"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The contents of the entry: run `exe up <args>` at login.
pub fn desktop_entry(exe: &Path, args: &[String]) -> String {
    // `up` is a subcommand: its own flags go after it.
    let mut exec = format!("{} up", exec_quote(&exe.to_string_lossy()));
    for a in args {
        exec.push(' ');
        exec.push_str(&exec_quote(a));
    }
    format!(
        "[Desktop Entry]\nType=Application\nName=Ghosthand\nComment=Computer-use agent (stays ready in the background)\nExec={exec}\nTerminal=false\nX-GNOME-Autostart-enabled=true\nNoDisplay=true\n"
    )
}

pub fn enable(path: &Path, exe: &Path, args: &[String]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, desktop_entry(exe, args))
}

/// Returns whether there was anything to remove.
pub fn disable(path: &Path) -> io::Result<bool> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_paths_stay_plain_and_odd_ones_are_quoted() {
        let e = desktop_entry(Path::new("/usr/local/bin/ghosthand"), &[]);
        assert!(e.contains("\nExec=/usr/local/bin/ghosthand up\n"), "{e}");
        let e = desktop_entry(
            Path::new("/opt/My Apps/ghost hand"),
            &["--bind".into(), "a\"b$c%".into()],
        );
        assert!(
            e.contains(r#"Exec="/opt/My Apps/ghost hand" up --bind "a\"b\$c%%""#),
            "{e}"
        );
        assert!(e.starts_with("[Desktop Entry]\nType=Application\n"));
        assert!(e.contains("NoDisplay=true"));
    }

    #[test]
    fn enable_and_disable_are_reversible_and_idempotent() {
        let dir = std::env::temp_dir().join(format!("gh-auto-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let p = dir.join("autostart").join("ghosthand.desktop");
        assert!(!disable(&p).unwrap(), "nothing to remove yet");
        enable(&p, Path::new("/bin/ghosthand"), &[]).unwrap();
        enable(&p, Path::new("/bin/ghosthand"), &[]).unwrap();
        assert!(p.exists());
        assert!(disable(&p).unwrap());
        assert!(!p.exists());
        assert!(!disable(&p).unwrap());
        let _ = std::fs::remove_dir_all(dir);
    }
}

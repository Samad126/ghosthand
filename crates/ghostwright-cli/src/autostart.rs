//! Start at login, the way each system does it, none of which needs elevated rights:
//!
//! * **Linux**: an entry in `~/.config/autostart` (the freedesktop specification, run by GNOME,
//!   KDE, Xfce, Cinnamon and most window-manager setups with a session manager).
//! * **macOS**: a LaunchAgent, `~/Library/LaunchAgents/com.ghostwright.up.plist`.
//! * **Windows**: a value in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
//!
//! Removing what was added undoes it.

use std::io;
use std::path::Path;

#[cfg(not(any(windows, target_os = "macos")))]
pub fn entry_path() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config"))
        })?;
    Some(base.join("autostart").join("ghostwright.desktop"))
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
        "[Desktop Entry]\nType=Application\nName=Ghostwright\nComment=Computer-use agent (stays ready in the background)\nExec={exec}\nTerminal=false\nX-GNOME-Autostart-enabled=true\nNoDisplay=true\n"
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

// ---- the same thing, for every system -------------------------------------------------------

/// What the user is told about where the entry lives.
pub fn location() -> Option<String> {
    imp::location()
}

/// Turn start-at-login on; returns where the entry was written.
pub fn enable_here(exe: &Path, args: &[String]) -> io::Result<String> {
    imp::enable(exe, args)
}

/// Turn it off; returns whether there was anything to remove.
pub fn disable_here() -> io::Result<bool> {
    imp::disable()
}

pub fn is_enabled() -> bool {
    imp::is_enabled()
}

/// The Windows `Run` value: the quoted program, then `up` and its arguments.
pub fn windows_run_command(exe: &Path, args: &[String]) -> String {
    let quote = |a: &str| {
        if !a.is_empty() && !a.contains([' ', '\t', '"']) {
            a.to_string()
        } else {
            format!("\"{}\"", a.replace('"', "\\\""))
        }
    };
    let mut out = format!("{} up --no-console", quote(&exe.to_string_lossy()));
    for a in args {
        out.push(' ');
        out.push_str(&quote(a));
    }
    out
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// The macOS LaunchAgent: run `exe up <args>` when the user logs in.
pub fn launch_agent_plist(exe: &Path, args: &[String]) -> String {
    let mut argv = format!(
        "    <string>{}</string>\n    <string>up</string>\n",
        xml_escape(&exe.to_string_lossy())
    );
    for a in args {
        argv.push_str(&format!("    <string>{}</string>\n", xml_escape(a)));
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict>\n  <key>Label</key>\n  <string>com.ghostwright.up</string>\n  <key>ProgramArguments</key>\n  <array>\n{argv}  </array>\n  <key>RunAtLoad</key>\n  <true/>\n  <key>KeepAlive</key>\n  <false/>\n  <key>ProcessType</key>\n  <string>Interactive</string>\n</dict>\n</plist>\n"
    )
}

#[cfg(not(any(windows, target_os = "macos")))]
mod imp {
    use super::*;

    pub fn location() -> Option<String> {
        entry_path().map(|p| p.display().to_string())
    }
    pub fn enable(exe: &Path, args: &[String]) -> io::Result<String> {
        let path = entry_path().ok_or_else(|| io::Error::other("HOME is not set"))?;
        super::enable(&path, exe, args)?;
        Ok(path.display().to_string())
    }
    pub fn disable() -> io::Result<bool> {
        let path = entry_path().ok_or_else(|| io::Error::other("HOME is not set"))?;
        super::disable(&path)
    }
    pub fn is_enabled() -> bool {
        entry_path().is_some_and(|p| p.exists())
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use std::process::Command;

    const LABEL: &str = "com.ghostwright.up";

    fn plist_path() -> Option<std::path::PathBuf> {
        let home = std::env::var_os("HOME")?;
        Some(
            std::path::PathBuf::from(home)
                .join("Library/LaunchAgents")
                .join(format!("{LABEL}.plist")),
        )
    }

    fn domain() -> String {
        let uid = Command::new("id")
            .arg("-u")
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|| "501".into());
        format!("gui/{uid}")
    }

    pub fn location() -> Option<String> {
        plist_path().map(|p| p.display().to_string())
    }
    pub fn enable(exe: &Path, args: &[String]) -> io::Result<String> {
        let path = plist_path().ok_or_else(|| io::Error::other("HOME is not set"))?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&path, launch_agent_plist(exe, args))?;
        // Load it now as well, so it does not wait for the next login. A failure (it may already
        // be loaded) is not an error: the file is what makes it start at login.
        let _ = Command::new("launchctl")
            .args(["bootout", &format!("{}/{LABEL}", domain())])
            .output();
        let _ = Command::new("launchctl")
            .args(["bootstrap", &domain(), &path.to_string_lossy()])
            .output();
        Ok(path.display().to_string())
    }
    pub fn disable() -> io::Result<bool> {
        let path = plist_path().ok_or_else(|| io::Error::other("HOME is not set"))?;
        let _ = Command::new("launchctl")
            .args(["bootout", &format!("{}/{LABEL}", domain())])
            .output();
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }
    pub fn is_enabled() -> bool {
        plist_path().is_some_and(|p| p.exists())
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::process::{Command, Stdio};

    const KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    const NAME: &str = "Ghostwright";

    pub fn location() -> Option<String> {
        Some(format!(r"{KEY}\{NAME}"))
    }
    pub fn enable(exe: &Path, args: &[String]) -> io::Result<String> {
        let status = Command::new("reg")
            .args(["add", KEY, "/v", NAME, "/t", "REG_SZ", "/f", "/d"])
            .arg(windows_run_command(exe, args))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        if status.success() {
            Ok(format!(r"{KEY}\{NAME}"))
        } else {
            Err(io::Error::other("`reg add` failed"))
        }
    }
    pub fn disable() -> io::Result<bool> {
        if !is_enabled() {
            return Ok(false);
        }
        let status = Command::new("reg")
            .args(["delete", KEY, "/v", NAME, "/f"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        if status.success() {
            Ok(true)
        } else {
            Err(io::Error::other("`reg delete` failed"))
        }
    }
    pub fn is_enabled() -> bool {
        Command::new("reg")
            .args(["query", KEY, "/v", NAME])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_paths_stay_plain_and_odd_ones_are_quoted() {
        let e = desktop_entry(Path::new("/usr/local/bin/ghostwright"), &[]);
        assert!(e.contains("\nExec=/usr/local/bin/ghostwright up\n"), "{e}");
        let e = desktop_entry(
            Path::new("/opt/My Apps/ghost wright"),
            &["--bind".into(), "a\"b$c%".into()],
        );
        assert!(
            e.contains(r#"Exec="/opt/My Apps/ghost wright" up --bind "a\"b\$c%%""#),
            "{e}"
        );
        assert!(e.starts_with("[Desktop Entry]\nType=Application\n"));
        assert!(e.contains("NoDisplay=true"));
    }

    #[test]
    fn enable_and_disable_are_reversible_and_idempotent() {
        let dir = std::env::temp_dir().join(format!("gh-auto-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let p = dir.join("autostart").join("ghostwright.desktop");
        assert!(!disable(&p).unwrap(), "nothing to remove yet");
        enable(&p, Path::new("/bin/ghostwright"), &[]).unwrap();
        enable(&p, Path::new("/bin/ghostwright"), &[]).unwrap();
        assert!(p.exists());
        assert!(disable(&p).unwrap());
        assert!(!p.exists());
        assert!(!disable(&p).unwrap());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn windows_run_value_quotes_only_what_needs_it() {
        let v = windows_run_command(
            Path::new(r"C:\Program Files\Ghostwright\ghostwright.exe"),
            &[],
        );
        assert_eq!(
            v,
            r#""C:\Program Files\Ghostwright\ghostwright.exe" up --no-console"#
        );
        let v = windows_run_command(
            Path::new(r"C:\g\ghostwright.exe"),
            &["--listen".into(), "a b".into()],
        );
        assert_eq!(v, r#"C:\g\ghostwright.exe up --no-console --listen "a b""#);
    }

    #[test]
    fn launch_agent_lists_the_arguments_and_escapes_xml() {
        let p = launch_agent_plist(
            Path::new("/usr/local/bin/ghostwright"),
            &["--bind".into(), "a&b".into()],
        );
        assert!(p.contains("<string>/usr/local/bin/ghostwright</string>\n    <string>up</string>"));
        assert!(p.contains("<string>a&amp;b</string>"));
        assert!(p.contains("<key>RunAtLoad</key>\n  <true/>"));
        assert!(p.contains("com.ghostwright.up"));
    }
}

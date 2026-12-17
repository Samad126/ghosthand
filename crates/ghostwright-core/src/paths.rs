//! Where Ghostwright keeps its files, per operating system.
//!
//! The XDG variables are honoured on every OS when they are set (so a test or a power user can
//! always redirect a directory). When they are not set:
//!
//! | | config | data | state | runtime |
//! |---|---|---|---|---|
//! | Linux / other unix | `~/.config` | `~/.local/share` | `~/.local/state` | `$XDG_RUNTIME_DIR`, else temp |
//! | macOS | `~/Library/Application Support` | same | same | temp |
//! | Windows | `%APPDATA%` | `%LOCALAPPDATA%` | `%LOCALAPPDATA%` | `%LOCALAPPDATA%\ghostwright\run` |
//!
//! Every function returns the directory *without* the `ghostwright` component, except
//! [`runtime_dir`], which is the instance directory itself.

use std::path::PathBuf;

const APP: &str = "ghostwright";

fn env_dir(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn home() -> Option<PathBuf> {
    env_dir("HOME").or_else(|| env_dir("USERPROFILE"))
}

#[derive(Clone, Copy)]
enum Kind {
    Config,
    Data,
    State,
}

fn base(kind: Kind) -> Option<PathBuf> {
    let (xdg, unix_rel) = match kind {
        Kind::Config => ("XDG_CONFIG_HOME", ".config"),
        Kind::Data => ("XDG_DATA_HOME", ".local/share"),
        Kind::State => ("XDG_STATE_HOME", ".local/state"),
    };
    if let Some(d) = env_dir(xdg) {
        return Some(d);
    }
    if cfg!(windows) {
        let var = match kind {
            Kind::Config => "APPDATA",
            Kind::Data | Kind::State => "LOCALAPPDATA",
        };
        return env_dir(var).or_else(|| home().map(|h| h.join("AppData").join("Roaming")));
    }
    if cfg!(target_os = "macos") {
        return home().map(|h| h.join("Library").join("Application Support"));
    }
    home().map(|h| h.join(unix_rel))
}

/// The directory that holds `ghostwright/config.toml`.
pub fn config_base() -> Option<PathBuf> {
    base(Kind::Config)
}

/// The directory that holds `ghostwright/models`.
pub fn data_base() -> Option<PathBuf> {
    base(Kind::Data)
}

/// The directory that holds `ghostwright/runs`.
pub fn state_base() -> Option<PathBuf> {
    base(Kind::State)
}

/// `<config_base>/ghostwright/config.toml`.
pub fn config_file() -> Option<PathBuf> {
    config_base().map(|b| b.join(APP).join("config.toml"))
}

/// The per-user directory of the single running instance (lock file, state file).
///
/// `$XDG_RUNTIME_DIR/ghostwright` when set; on Windows `%LOCALAPPDATA%\ghostwright\run` (per-user
/// already); otherwise a directory named after the user under the system temp dir.
pub fn runtime_dir() -> PathBuf {
    if let Some(d) = env_dir("XDG_RUNTIME_DIR") {
        return d.join(APP);
    }
    if cfg!(windows) {
        if let Some(d) = env_dir("LOCALAPPDATA") {
            return d.join(APP).join("run");
        }
    }
    let user = std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_else(|_| "user".into());
    std::env::temp_dir().join(format!("{APP}-{user}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_file_ends_with_the_app_dir() {
        if let Some(p) = config_file() {
            assert!(p.ends_with("ghostwright/config.toml"));
        }
    }

    #[test]
    fn runtime_dir_is_never_empty() {
        assert!(!runtime_dir().as_os_str().is_empty());
    }
}

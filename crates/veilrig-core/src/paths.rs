//! Where Veilrig keeps its files, per operating system.
//!
//! The XDG variables are honoured on every OS when they are set (so a test or a power user can
//! always redirect a directory). When they are not set:
//!
//! | | config | data | state | runtime |
//! |---|---|---|---|---|
//! | Linux / other unix | `~/.config` | `~/.local/share` | `~/.local/state` | `$XDG_RUNTIME_DIR`, else temp |
//! | macOS | `~/Library/Application Support` | same | same | temp |
//! | Windows | `%APPDATA%` | `%LOCALAPPDATA%` | `%LOCALAPPDATA%` | `%LOCALAPPDATA%\veilrig\run` |
//!
//! Every function returns the directory *without* the `veilrig` component, except
//! [`runtime_dir`], which is the instance directory itself.

use std::path::PathBuf;

const APP: &str = "veilrig";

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

/// The directory that holds `veilrig/config.toml`.
pub fn config_base() -> Option<PathBuf> {
    base(Kind::Config)
}

/// The directory that holds `veilrig/models`.
pub fn data_base() -> Option<PathBuf> {
    base(Kind::Data)
}

/// The directory that holds `veilrig/runs`.
pub fn state_base() -> Option<PathBuf> {
    base(Kind::State)
}

/// `<config_base>/veilrig/config.toml`.
pub fn config_file() -> Option<PathBuf> {
    config_base().map(|b| b.join(APP).join("config.toml"))
}

/// The per-user directory of the single running instance (lock file, state file).
///
/// `$XDG_RUNTIME_DIR/veilrig` when set; on Windows `%LOCALAPPDATA%\veilrig\run` (per-user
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

/// The project was called "ghosthand" before 0.2; its folders are moved to the new name once.
const LEGACY_APPS: [&str; 2] = ["ghosthand", "ghostwright"];

/// Rename `<base>/<old>` to `<base>/<new>` unless `<new>` already exists. Returns whether it moved.
fn migrate_in(base: &std::path::Path, old: &str, new: &str) -> bool {
    let (from, to) = (base.join(old), base.join(new));
    from.is_dir() && !to.exists() && std::fs::rename(&from, &to).is_ok()
}

/// Move settings, models and run history from the old `ghosthand` folders to `veilrig`,
/// so an update from 0.1.x keeps them. Safe to call on every start; does nothing when there is
/// nothing to move or the new folder already exists.
pub fn migrate_legacy_dirs() {
    for kind in [Kind::Config, Kind::Data, Kind::State] {
        if let Some(b) = base(kind) {
            for old in LEGACY_APPS {
                if migrate_in(&b, old, APP) {
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_folder_moves_once_and_never_overwrites() {
        let t = std::env::temp_dir().join(format!("gw-migrate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        std::fs::create_dir_all(t.join("ghosthand")).unwrap();
        std::fs::write(t.join("ghosthand/config.toml"), "x").unwrap();
        assert!(migrate_in(&t, "ghosthand", "veilrig"));
        assert!(t.join("veilrig/config.toml").is_file());
        assert!(!t.join("ghosthand").exists());
        // the new folder exists now, so a recreated old one is left alone
        std::fs::create_dir_all(t.join("ghosthand")).unwrap();
        assert!(!migrate_in(&t, "ghosthand", "veilrig"));
        assert!(t.join("ghosthand").exists());
        let _ = std::fs::remove_dir_all(&t);
    }

    #[test]
    fn config_file_ends_with_the_app_dir() {
        if let Some(p) = config_file() {
            assert!(p.ends_with("veilrig/config.toml"));
        }
    }

    #[test]
    fn runtime_dir_is_never_empty() {
        assert!(!runtime_dir().as_os_str().is_empty());
    }
}

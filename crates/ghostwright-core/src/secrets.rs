//! API keys saved on this machine, so they need not be typed on every start.
//!
//! They live in `secrets.toml` beside the config file, never in the config file itself, so the
//! config can be shared or committed. The file is readable only by its owner (mode 0600 on Linux
//! and macOS; on Windows it sits in your own profile folder, which other users cannot read).
//! It is plain text, like the credential files of most command-line tools: anyone who can run
//! programs as you can read it. An environment variable always wins over it.
//!
//! Keys are stored by the name of the environment variable they stand for
//! (`ANTHROPIC_API_KEY`), so each provider has its own.

use crate::{Error, Result};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub fn secrets_file() -> Option<PathBuf> {
    crate::paths::config_base().map(|b| b.join("ghostwright").join("secrets.toml"))
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Store {
    #[serde(default)]
    keys: BTreeMap<String, String>,
}

fn read(path: &std::path::Path) -> Store {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| toml::from_str(&t).ok())
        .unwrap_or_default()
}

/// The saved key for `name`, if any.
pub fn load(name: &str) -> Option<String> {
    let k = read(&secrets_file()?).keys.remove(name)?;
    (!k.trim().is_empty()).then_some(k)
}

/// Save (`Some`) or forget (`None`) the key for `name`.
pub fn save(name: &str, key: Option<&str>) -> Result<()> {
    let path =
        secrets_file().ok_or_else(|| Error::Config("cannot find a config location".into()))?;
    save_at(&path, name, key)
}

pub fn save_at(path: &std::path::Path, name: &str, key: Option<&str>) -> Result<()> {
    let mut store = read(path);
    match key.map(str::trim).filter(|k| !k.is_empty()) {
        Some(k) => {
            store.keys.insert(name.to_string(), k.to_string());
        }
        None => {
            store.keys.remove(name);
        }
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text = toml::to_string_pretty(&store).map_err(|e| Error::Config(e.to_string()))?;
    // Create it private from the start, so the key is never readable by others, even briefly.
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).write(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    use std::io::Write;
    let mut f = opts.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    f.write_all(text.as_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_round_trip_per_name_and_can_be_forgotten() {
        let dir = std::env::temp_dir().join(format!("gh-secrets-{}", std::process::id()));
        let p = dir.join("secrets.toml");
        save_at(&p, "A_KEY", Some(" sk-a ")).unwrap();
        save_at(&p, "B_KEY", Some("sk-b")).unwrap();
        let s = read(&p);
        assert_eq!(s.keys["A_KEY"], "sk-a");
        assert_eq!(s.keys["B_KEY"], "sk-b");
        save_at(&p, "A_KEY", None).unwrap();
        let s = read(&p);
        assert!(!s.keys.contains_key("A_KEY") && s.keys.contains_key("B_KEY"));
        save_at(&p, "B_KEY", Some("   ")).unwrap();
        assert!(read(&p).keys.is_empty());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}

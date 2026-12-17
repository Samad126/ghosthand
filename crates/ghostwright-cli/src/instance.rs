//! One long-lived Ghostwright per user: the lock, and the state other commands use to find it.
//!
//! `ghostwright up` takes an exclusive lock on `instance.lock` and keeps it for as long as it runs.
//! The operating system drops the lock when the process ends, however it ends, so a crash can
//! never leave a stale "already running". While it runs, `state.json` (mode 0600, in a directory
//! that only the user can enter) holds the address and bearer token of its loopback API, which is
//! how `ghostwright status`, `stop` and `down` talk to it without a copied-and-pasted token.

use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstanceState {
    pub pid: u32,
    /// Base URL of the loopback API, e.g. `http://127.0.0.1:41873`.
    pub url: String,
    pub token: String,
    pub started_ms: u64,
}

/// The per-user instance directory (see [`ghostwright_core::paths::runtime_dir`]).
pub fn default_dir() -> PathBuf {
    ghostwright_core::paths::runtime_dir()
}

#[cfg(unix)]
fn private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    match std::fs::DirBuilder::new().mode(0o700).create(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let meta = std::fs::metadata(dir)?;
    // Whoever else can enter this directory could read the token.
    let me = std::fs::metadata("/proc/self").map(|m| m.uid()).ok();
    if me.is_some_and(|me| meta.uid() != me) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is owned by another user", dir.display()),
        ));
    }
    if meta.permissions().mode() & 0o077 != 0 {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn private_dir(dir: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dir)
}

fn open_private(path: &Path, truncate: bool) -> io::Result<File> {
    let mut o = OpenOptions::new();
    o.create(true).write(true).truncate(truncate).read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(path)
}

/// Holds the instance lock; dropping it publishes "not running".
pub struct Lock {
    _file: File,
    dir: PathBuf,
}

pub enum Acquired {
    /// We are the instance now.
    Ours(Lock),
    /// Another instance holds the lock.
    Running(InstanceState),
}

fn state_path(dir: &Path) -> PathBuf {
    dir.join("state.json")
}

fn lock_path(dir: &Path) -> PathBuf {
    dir.join("instance.lock")
}

/// Try to become the one instance. If another one is running, wait briefly for it to publish
/// its address (it may have only just started) and return that.
pub fn acquire(dir: &Path) -> io::Result<Acquired> {
    private_dir(dir)?;
    let file = open_private(&lock_path(dir), false)?;
    match file.try_lock() {
        Ok(()) => {
            // Whatever state is lying around belongs to a process that no longer exists, and a
            // stop request left over from one must not stop this new instance.
            let _ = std::fs::remove_file(state_path(dir));
            let _ = std::fs::remove_file(shutdown_path(dir));
            Ok(Acquired::Ours(Lock {
                _file: file,
                dir: dir.to_path_buf(),
            }))
        }
        Err(TryLockError::WouldBlock) => {
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                if let Some(s) = read_state(dir) {
                    return Ok(Acquired::Running(s));
                }
                if Instant::now() > deadline {
                    return Err(io::Error::other(
                        "another ghostwright holds the instance lock but has not published its address",
                    ));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        Err(TryLockError::Error(e)) => Err(e),
    }
}

fn shutdown_path(dir: &Path) -> PathBuf {
    dir.join("shutdown")
}

/// Ask the running instance to stop, where there is no signal to send (Windows). The instance
/// polls for this file (see [`take_shutdown_request`]); the directory is private to the user.
pub fn request_shutdown(dir: &Path) -> io::Result<()> {
    std::fs::write(shutdown_path(dir), b"stop")
}

/// Was a stop requested? Removes the request, so it is seen once.
pub fn take_shutdown_request(dir: &Path) -> bool {
    std::fs::remove_file(shutdown_path(dir)).is_ok()
}

fn read_state(dir: &Path) -> Option<InstanceState> {
    serde_json::from_str(&std::fs::read_to_string(state_path(dir)).ok()?).ok()
}

/// The running instance, if there is one. The lock is the truth: a state file whose lock is free
/// is a leftover and is ignored.
pub fn discover(dir: &Path) -> Option<InstanceState> {
    let file = File::open(lock_path(dir)).ok()?;
    match file.try_lock_shared() {
        Ok(()) => None, // nobody holds it exclusively
        Err(TryLockError::WouldBlock) => read_state(dir),
        Err(TryLockError::Error(_)) => None,
    }
}

impl Lock {
    /// Make the address and token findable. Written to a temporary file and renamed, so a reader
    /// never sees half of it.
    pub fn publish(&self, state: &InstanceState) -> io::Result<()> {
        let tmp = self.dir.join("state.json.tmp");
        let mut f = open_private(&tmp, true)?;
        f.write_all(serde_json::to_string_pretty(state)?.as_bytes())?;
        f.sync_all()?;
        std::fs::rename(&tmp, state_path(&self.dir))
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(state_path(&self.dir));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("gh-inst-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn state(port: u16) -> InstanceState {
        InstanceState {
            pid: std::process::id(),
            url: format!("http://127.0.0.1:{port}"),
            token: "secret-token".into(),
            started_ms: 1,
        }
    }

    #[test]
    fn only_one_instance_and_the_second_finds_the_first() {
        let dir = tmp("one");
        let Acquired::Ours(first) = acquire(&dir).unwrap() else {
            panic!("the first caller must get the lock");
        };
        first.publish(&state(4242)).unwrap();
        match acquire(&dir).unwrap() {
            Acquired::Running(s) => assert_eq!(s, state(4242)),
            Acquired::Ours(_) => panic!("a second instance must not start"),
        }
        assert_eq!(discover(&dir), Some(state(4242)));
        drop(first);
        // Gone: no state, and the lock can be taken again.
        assert_eq!(discover(&dir), None);
        assert!(!state_path(&dir).exists());
        assert!(matches!(acquire(&dir).unwrap(), Acquired::Ours(_)));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_leftover_state_file_is_not_an_instance() {
        let dir = tmp("stale");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(state_path(&dir), serde_json::to_string(&state(1)).unwrap()).unwrap();
        std::fs::write(lock_path(&dir), "").unwrap();
        assert_eq!(
            discover(&dir),
            None,
            "nothing holds the lock, so nothing is running"
        );
        // Taking the lock clears it, so nobody is sent to a dead address.
        let Acquired::Ours(_l) = acquire(&dir).unwrap() else {
            panic!()
        };
        assert!(!state_path(&dir).exists());
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(discover(&tmp("nothing-here")), None);
    }

    #[cfg(unix)]
    #[test]
    fn the_token_is_only_readable_by_the_user() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tmp("perms");
        // A directory that exists with loose permissions is tightened, not trusted.
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let Acquired::Ours(l) = acquire(&dir).unwrap() else {
            panic!()
        };
        l.publish(&state(7)).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&state_path(&dir)), 0o600);
        assert_eq!(mode(&lock_path(&dir)), 0o600);
        drop(l);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn publishing_replaces_the_previous_state_whole() {
        let dir = tmp("replace");
        let Acquired::Ours(l) = acquire(&dir).unwrap() else {
            panic!()
        };
        l.publish(&state(1)).unwrap();
        l.publish(&state(2)).unwrap();
        assert_eq!(read_state(&dir), Some(state(2)));
        assert!(!dir.join("state.json.tmp").exists());
        drop(l);
        let _ = std::fs::remove_dir_all(dir);
    }
}

//! Single-instance guard for on-disk engine state (#685).
//!
//! signal-cli enforces one process per account; the native engine's sqlite
//! store had no equivalent, so two siggy processes could open it at once and
//! fight over the websocket session. This module provides the guard: an
//! exclusive OS-level advisory lock (`flock` on Unix, `LockFileEx` on
//! Windows, via std's `File::try_lock`) on a lockfile beside the store.
//!
//! Stale-lock safety comes from the OS: the lock belongs to the open file
//! description, so it is released when the process exits for any reason
//! (including a crash or SIGKILL). The lockfile itself may linger, but an
//! unlocked lockfile never blocks the next start, unlike a PID file.
//!
//! Engine-agnostic and compiled in every build so it unit-tests without the
//! `native-backend` feature (whose presage tree needs `protoc`).
//!
//! Both builds also take a siggy-level per-account lock (#814,
//! [`hold_account_lock_in`]) before starting the engine. signal-cli's own
//! account lock makes a second process *wait* rather than fail, so without
//! it a second TUI on the same account started fine and then every send
//! timed out. The holder writes its PID beside the lock so the refusal can
//! say which process to close.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Actionable copy shown when another process holds the account lock. Same
/// shape as the signal-cli path's "is in use by another instance" hint
/// (`cli_stderr_hint` in main.rs).
pub const IN_USE_HINT: &str =
    "another siggy instance is using this account - close it and try again";

/// Why [`InstanceLock::try_acquire`] failed.
#[derive(Debug)]
pub enum LockError {
    /// Another process (or another open handle) holds the lock.
    Held,
    /// The lockfile could not be opened or locked for another reason.
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

impl std::fmt::Display for LockError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LockError::Held => f.write_str(IN_USE_HINT),
            LockError::Io { path, source } => {
                write!(f, "failed to lock {}: {source}", path.display())
            }
        }
    }
}

impl std::error::Error for LockError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            LockError::Held => None,
            LockError::Io { source, .. } => Some(source),
        }
    }
}

/// An exclusive lock on a lockfile, released when dropped (or when the
/// process exits).
#[derive(Debug)]
pub struct InstanceLock {
    path: PathBuf,
    // Held only for its lock; closing the handle releases it.
    _file: File,
}

impl InstanceLock {
    /// Take the exclusive lock on `path`, creating the file (0600 on Unix)
    /// if needed. Non-blocking: fails with [`LockError::Held`] immediately
    /// when someone else holds it. The parent directory must exist.
    pub fn try_acquire(path: &Path) -> Result<Self, LockError> {
        let io_err = |source| LockError::Io {
            path: path.to_path_buf(),
            source,
        };
        let mut opts = OpenOptions::new();
        opts.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let file = opts.open(path).map_err(io_err)?;
        match file.try_lock() {
            Ok(()) => Ok(Self {
                path: path.to_path_buf(),
                _file: file,
            }),
            Err(TryLockError::WouldBlock) => Err(LockError::Held),
            Err(TryLockError::Error(e)) => Err(io_err(e)),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Locks held for the remainder of the process, keyed by lockfile path.
static PROCESS_LOCKS: Mutex<Vec<InstanceLock>> = Mutex::new(Vec::new());

/// Take the lock on `path` and keep it until the process exits. Idempotent
/// within one process: the engine opens its store from several places (link
/// probe, receive supervisor, send loop), and a second `flock` on a fresh
/// handle would otherwise conflict with our own first one.
pub fn hold_for_process(path: &Path) -> Result<(), LockError> {
    let mut held = PROCESS_LOCKS.lock().unwrap_or_else(|p| p.into_inner());
    if held.iter().any(|l| l.path() == path) {
        return Ok(());
    }
    held.push(InstanceLock::try_acquire(path)?);
    Ok(())
}

/// `<base>/siggy/locks/<account>.lock`: the per-account lock every engine
/// mode takes (#814). `base` is the platform data dir in production and a
/// tempdir in tests. Characters outside `[A-Za-z0-9+._-]` become `_`, so an
/// account string can never escape the locks directory.
pub fn account_lock_path_in(base: &Path, account: &str) -> PathBuf {
    let name: String = account
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    base.join("siggy")
        .join("locks")
        .join(format!("{name}.lock"))
}

/// Sidecar holding the PID of the process that owns `lock`. A separate file
/// because Windows' `LockFileEx` makes the locked file itself unreadable to
/// other processes. It may outlive its process; it is only read while the
/// lock is held, and the holder rewrites it on acquire.
fn pid_file_for(lock: &Path) -> PathBuf {
    let mut name = lock.as_os_str().to_os_string();
    name.push(".pid");
    PathBuf::from(name)
}

/// Take the per-account lock under `base` for the rest of the process and
/// record our PID next to it (#814). Idempotent within one process.
pub fn hold_account_lock_in(base: &Path, account: &str) -> Result<(), LockError> {
    let path = account_lock_path_in(base, account);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|source| LockError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    hold_for_process(&path)?;
    // Best effort: the PID only improves the message a second instance shows.
    let _ = std::fs::write(pid_file_for(&path), std::process::id().to_string());
    Ok(())
}

/// PID recorded by the current holder of the account lock under `base`, if
/// any could be read.
pub fn account_lock_holder_in(base: &Path, account: &str) -> Option<u32> {
    let pid_file = pid_file_for(&account_lock_path_in(base, account));
    std::fs::read_to_string(pid_file).ok()?.trim().parse().ok()
}

/// The refusal shown when another process holds the account lock, naming
/// its PID when known.
pub fn in_use_message(holder_pid: Option<u32>) -> String {
    match holder_pid {
        Some(pid) => format!(
            "another siggy instance (pid {pid}) is using this account - close it and try again"
        ),
        None => IN_USE_HINT.to_string(),
    }
}

/// Test builds only: drop this process's [`hold_for_process`] lock on
/// `path`, closing the lockfile handle. Tests that hold a lock inside a
/// `tempfile::tempdir()` call this before the tempdir drops, so the open
/// handle cannot block (or silently leak) the directory's removal on
/// Windows (#759). No-op if `path` is not held.
#[cfg(test)]
pub fn release_for_process(path: &Path) {
    let mut held = PROCESS_LOCKS.lock().unwrap_or_else(|p| p.into_inner());
    held.retain(|l| l.path() != path);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_lock_path_stays_inside_locks_dir() {
        let base = Path::new("/base");
        assert_eq!(
            account_lock_path_in(base, "+4915112345678"),
            base.join("siggy").join("locks").join("+4915112345678.lock")
        );
        // Separators and other odd characters can't climb out of locks/.
        let odd = account_lock_path_in(base, "../x/y\\z");
        assert_eq!(
            odd.parent(),
            Some(base.join("siggy").join("locks").as_path())
        );
        assert_eq!(odd.file_name().unwrap(), ".._x_y_z.lock");
    }

    #[test]
    fn account_lock_records_holder_pid() {
        let dir = tempfile::tempdir().unwrap();
        hold_account_lock_in(dir.path(), "+1555").unwrap();
        assert_eq!(
            account_lock_holder_in(dir.path(), "+1555"),
            Some(std::process::id())
        );
        // Idempotent within the process.
        assert!(hold_account_lock_in(dir.path(), "+1555").is_ok());
        release_for_process(&account_lock_path_in(dir.path(), "+1555"));
    }

    #[test]
    fn account_lock_is_per_account_and_excludes_a_second_holder() {
        let dir = tempfile::tempdir().unwrap();
        hold_account_lock_in(dir.path(), "+1555").unwrap();
        // A second open handle (what another process gets) is refused.
        let other = InstanceLock::try_acquire(&account_lock_path_in(dir.path(), "+1555"));
        assert!(matches!(other, Err(LockError::Held)), "got {other:?}");
        // A different account is independent.
        let different = InstanceLock::try_acquire(&account_lock_path_in(dir.path(), "+1666"));
        assert!(different.is_ok(), "got {different:?}");
        drop(different);
        release_for_process(&account_lock_path_in(dir.path(), "+1555"));
    }

    #[test]
    fn in_use_message_names_the_pid_when_known() {
        assert_eq!(
            in_use_message(Some(4242)),
            "another siggy instance (pid 4242) is using this account - close it and try again"
        );
        assert_eq!(in_use_message(None), IN_USE_HINT);
    }

    #[test]
    fn second_acquire_fails_while_first_is_held() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.lock");
        let first = InstanceLock::try_acquire(&path).unwrap();
        let second = InstanceLock::try_acquire(&path);
        assert!(matches!(second, Err(LockError::Held)), "got {second:?}");
        drop(first);
    }

    #[test]
    fn acquire_succeeds_again_after_drop() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.lock");
        let first = InstanceLock::try_acquire(&path).unwrap();
        drop(first);
        // The lockfile lingers on disk, but an unlocked file never blocks
        // (the crashed-process case).
        assert!(path.exists());
        let again = InstanceLock::try_acquire(&path);
        assert!(again.is_ok(), "got {again:?}");
    }

    #[test]
    fn held_error_carries_actionable_copy() {
        assert_eq!(LockError::Held.to_string(), IN_USE_HINT);
        assert!(IN_USE_HINT.contains("close it and try again"));
    }

    #[test]
    fn missing_parent_dir_is_io_error_not_held() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("no-such-dir").join("store.lock");
        assert!(matches!(
            InstanceLock::try_acquire(&path),
            Err(LockError::Io { .. })
        ));
    }

    #[test]
    fn hold_for_process_is_idempotent_and_excludes_others() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.lock");
        hold_for_process(&path).unwrap();
        // Same process, same path: a no-op, not a self-conflict.
        hold_for_process(&path).unwrap();
        // Any other handle (standing in for a second process) is refused.
        assert!(matches!(
            InstanceLock::try_acquire(&path),
            Err(LockError::Held)
        ));
        // Releasing frees it for everyone (and closes the handle before the
        // tempdir drops, #759).
        release_for_process(&path);
        assert!(InstanceLock::try_acquire(&path).is_ok());
    }
}

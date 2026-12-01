//! Session lock state: passphrase hashing, hash-file persistence, and the
//! state machine for the lock screen.
//!
//! The argon2 hash is stored in a separate file (`<config_dir>/lock_hash`)
//! outside `config.toml` so it never round-trips through serde and never
//! appears in TOML the user might share. The file is created on first
//! `/lock` (or `/lock-reset`) and is the only persistent state for the
//! lock feature.

use anyhow::{Context, Result};
use argon2::{
    Argon2,
    password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash},
};
use std::path::{Path, PathBuf};

/// State machine for the lock screen.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockPhase {
    #[default]
    Unlocked,
    SetPassphrase,
    LockEntry,
    ChangePassphraseOld,
    ChangePassphraseNew,
}

/// Session-lock state owned by `App`.
#[derive(Default)]
pub struct LockState {
    pub phase: LockPhase,
    /// Whether the rendered frame is currently privacy-scrambled.
    pub privacy_scrambled: bool,
    /// Whether privacy scrambling uses half-width katakana instead of ASCII.
    pub privacy_use_katakana: bool,
    /// In-progress passphrase being typed on the lock screen. Cleared on
    /// phase transition.
    pub input_buffer: String,
    /// Transient error/status text shown on the lock screen ("Incorrect
    /// passphrase", "Passphrase too short", etc.). Cleared on next keypress.
    pub error: Option<String>,
    /// Set to true when `ChangePassphraseOld` accepted the user's current
    /// passphrase, so the subsequent `ChangePassphraseNew` step knows the
    /// flow is authorised without re-prompting or re-reading the hash file.
    /// Cleared when phase returns to Unlocked.
    pub old_passphrase_verified: bool,
    /// Filesystem path to the on-disk lock hash file. Set once at App::new.
    pub hash_path: std::path::PathBuf,
}

impl LockState {
    pub fn is_locked(&self) -> bool {
        self.phase != LockPhase::Unlocked
    }

    pub fn hides_activity(&self) -> bool {
        self.is_locked() || self.privacy_scrambled
    }
}

/// Path to the passphrase hash file, alongside the TOML config.
pub fn lock_hash_path(config_path: &Path) -> PathBuf {
    let dir = config_path
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));
    dir.join("lock_hash")
}

/// Hash a passphrase with argon2 defaults. Returns the PHC string format
/// (`$argon2id$...`) suitable for `verify_passphrase`.
pub fn hash_passphrase(passphrase: &str) -> Result<String> {
    // argon2 0.6 generates a random 16-byte salt via getrandom (OS RNG).
    let argon2 = Argon2::default();
    let hash = argon2
        .hash_password(passphrase.as_bytes())
        .map_err(|e| anyhow::anyhow!("argon2 hash failed: {e}"))?;
    Ok(hash.to_string())
}

/// Verify a passphrase against a stored PHC-format hash.
pub fn verify_passphrase(passphrase: &str, stored_hash: &str) -> bool {
    let parsed = match PasswordHash::new(stored_hash) {
        Ok(p) => p,
        Err(_) => return false,
    };
    Argon2::default()
        .verify_password(passphrase.as_bytes(), &parsed)
        .is_ok()
}

/// Read the stored hash from disk, if any.
pub fn load_hash(path: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(s) => Ok(Some(s.trim().to_string())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).context("reading lock hash file"),
    }
}

/// Write a hash to disk, overwriting any existing value. Creates parent
/// directories if needed. Sets 0600 perms on Unix.
///
/// The write is atomic: contents go to `<path>.tmp` first, then rename onto
/// `<path>`. On Unix `rename` is atomic, so a crash mid-write leaves either
/// the old hash or the new one intact -- never a truncated/empty file that
/// would lock the user out forever.
pub fn save_hash(path: &Path, hash: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).context("creating lock hash dir")?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, hash).context("writing lock hash tmp")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, path).context("renaming lock hash file")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_then_verify_succeeds() {
        let h = hash_passphrase("correct horse battery staple").expect("hash");
        assert!(verify_passphrase("correct horse battery staple", &h));
    }

    #[test]
    fn hash_then_verify_rejects_wrong_passphrase() {
        let h = hash_passphrase("correct horse battery staple").expect("hash");
        assert!(!verify_passphrase("Tr0ub4dor&3", &h));
    }

    /// Hashes written by argon2 0.5.x (siggy <= 1.15) must keep verifying after
    /// the 0.6 upgrade, or existing users get locked out (#707). Generated
    /// with argon2 0.5.3 `Argon2::default()` + `SaltString::generate`.
    #[test]
    fn verifies_hash_from_argon2_0_5() {
        const LEGACY: &str = "$argon2id$v=19$m=19456,t=2,p=1$NSL7dIW8KX3zeZS77+kELQ$3SNKVzYoVaR5WzpfKCLYReXoSj7DetatHhPOXrwllVA";
        assert!(verify_passphrase("correct horse battery staple", LEGACY));
        assert!(!verify_passphrase("Tr0ub4dor&3", LEGACY));
    }

    /// New hashes keep the same PHC shape and default params as 0.5 wrote.
    #[test]
    fn new_hash_uses_argon2id_defaults() {
        let h = hash_passphrase("x").expect("hash");
        assert!(h.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"), "{h}");
        assert_ne!(
            h,
            hash_passphrase("x").expect("hash"),
            "salt must be random"
        );
    }

    #[test]
    fn verify_rejects_malformed_hash() {
        assert!(!verify_passphrase("anything", "not-a-phc-string"));
    }

    #[test]
    fn save_then_load_round_trips() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("lock_hash");
        let h = hash_passphrase("hello").expect("hash");
        save_hash(&path, &h).expect("save");
        let loaded = load_hash(&path).expect("load");
        assert_eq!(loaded.as_deref(), Some(h.as_str()));
    }

    #[test]
    fn load_missing_file_returns_none() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("does_not_exist");
        let loaded = load_hash(&path).expect("load");
        assert!(loaded.is_none());
    }

    #[test]
    fn verify_rejects_empty_stored_hash() {
        // Defensive: a zero-byte hash file (e.g., from a crashed save) must
        // never accept any passphrase as valid.
        assert!(!verify_passphrase("anything", ""));
    }
}

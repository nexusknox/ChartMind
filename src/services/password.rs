//! Password hashing with Argon2id.
//!
//! Hashes are stored as PHC strings (`$argon2id$v=19$m=...$salt$hash`), which
//! carry their own salt and parameters, so the parameters can be raised later
//! without breaking existing accounts.

use std::sync::OnceLock;

use argon2::Argon2;
use argon2::password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash};
use tokio::sync::Semaphore;

/// A pre-computed hash checked when a login names an unknown email, so that
/// response time does not reveal whether an account exists.
const DUMMY_HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHRzb21lc2FsdA$PbmR2T2ugWMr4lQbkZK3SnKRP2YJLSzOq6wMkOD1Q0w";

#[derive(Debug, thiserror::Error)]
#[error("password hashing failed: {0}")]
pub struct HashError(String);

/// Hashes `password` with a fresh random salt.
pub fn hash(password: &str) -> Result<String, HashError> {
    Argon2::default()
        .hash_password(password.as_bytes())
        .map(|hash| hash.to_string())
        .map_err(|err| HashError(err.to_string()))
}

/// Returns true if `password` matches the stored PHC string. A malformed
/// stored hash counts as a mismatch.
pub fn verify(password: &str, stored_hash: &str) -> bool {
    match PasswordHash::new(stored_hash) {
        Ok(parsed) => Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok(),
        Err(_) => false,
    }
}

/// Spends the same effort as a real check, then reports a mismatch.
pub fn verify_dummy(password: &str) -> bool {
    let _ = verify(password, DUMMY_HASH);
    false
}

/// Each Argon2 hash uses about 19 MiB of memory and tens of milliseconds
/// of CPU time by design. At most this many run at once (one per CPU
/// core, at least two); further logins wait their turn, so a burst of
/// requests cannot exhaust memory.
fn hashing_slots() -> &'static Semaphore {
    static SLOTS: OnceLock<Semaphore> = OnceLock::new();
    SLOTS.get_or_init(|| {
        let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
        Semaphore::new(cores.max(2))
    })
}

/// Runs a hashing job on Tokio's blocking thread pool (so it does not stall
/// other requests) once a hashing slot is free.
async fn run_hashing<T: Send + 'static>(
    job: impl FnOnce() -> T + Send + 'static,
) -> Result<T, HashError> {
    let _slot = hashing_slots()
        .acquire()
        .await
        .map_err(|err| HashError(err.to_string()))?;
    tokio::task::spawn_blocking(job)
        .await
        .map_err(|err| HashError(err.to_string()))
}

/// [`hash`] off the async threads, limited as described in
/// [`hashing_slots`].
pub async fn hash_blocking(password: String) -> Result<String, HashError> {
    run_hashing(move || hash(&password)).await?
}

/// [`verify`] off the async threads; `None` checks against a dummy hash.
pub async fn verify_blocking(password: String, stored_hash: Option<String>) -> bool {
    run_hashing(move || match stored_hash {
        Some(hash) => verify(&password, &hash),
        None => verify_dummy(&password),
    })
    .await
    .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_then_verify() {
        let hash = hash("correct horse battery").unwrap();
        assert!(hash.starts_with("$argon2id$"));
        assert!(verify("correct horse battery", &hash));
        assert!(!verify("wrong password", &hash));
    }

    #[test]
    fn same_password_gets_different_salts() {
        assert_ne!(
            hash("same password").unwrap(),
            hash("same password").unwrap()
        );
    }

    #[test]
    fn malformed_hash_does_not_verify() {
        assert!(!verify("anything", "not-a-hash"));
    }

    #[test]
    fn dummy_hash_is_well_formed() {
        assert!(PasswordHash::new(DUMMY_HASH).is_ok());
        assert!(!verify_dummy("anything"));
    }
}

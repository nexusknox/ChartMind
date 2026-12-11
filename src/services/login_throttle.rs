//! Slows down password guessing: after [`MAX_FAILURES`] failed logins for
//! one email address within [`WINDOW`], further attempts for that address
//! are refused until the window has passed.
//!
//! Counting per address (not per client IP) works behind any proxy and
//! stops guessing against one account from many machines. The same rule
//! applies whether or not the account exists, so the throttle does not
//! reveal which addresses are registered. State is kept in memory: a
//! restart clears it, which is acceptable for a brake on guessing.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const MAX_FAILURES: u32 = 10;
pub const WINDOW: Duration = Duration::from_secs(15 * 60);
/// Above this many tracked addresses, expired entries are dropped.
const PRUNE_ABOVE: usize = 10_000;

#[derive(Default)]
pub struct LoginThrottle {
    failures: Mutex<HashMap<String, (u32, Instant)>>,
}

impl LoginThrottle {
    /// Whether another attempt for `email` (already normalized) is allowed.
    pub fn allows(&self, email: &str) -> bool {
        self.allows_at(email, Instant::now())
    }

    /// Records a failed attempt.
    pub fn record_failure(&self, email: &str) {
        self.record_failure_at(email, Instant::now());
    }

    /// Forgets failures after a successful login.
    pub fn record_success(&self, email: &str) {
        self.lock().remove(email);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, (u32, Instant)>> {
        // A panic while holding the lock cannot leave the map inconsistent
        // (every update is a single insert or remove), so keep using it.
        self.failures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn allows_at(&self, email: &str, now: Instant) -> bool {
        match self.lock().get(email) {
            Some((count, since)) => *count < MAX_FAILURES || now.duration_since(*since) >= WINDOW,
            None => true,
        }
    }

    fn record_failure_at(&self, email: &str, now: Instant) {
        let mut failures = self.lock();
        if failures.len() > PRUNE_ABOVE {
            failures.retain(|_, (_, since)| now.duration_since(*since) < WINDOW);
        }
        let entry = failures.entry(email.to_owned()).or_insert((0, now));
        if now.duration_since(entry.1) >= WINDOW {
            *entry = (0, now);
        }
        entry.0 += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_after_too_many_failures_until_the_window_passes() {
        let throttle = LoginThrottle::default();
        let start = Instant::now();
        for _ in 0..MAX_FAILURES {
            assert!(throttle.allows_at("a@example.com", start));
            throttle.record_failure_at("a@example.com", start);
        }
        assert!(!throttle.allows_at("a@example.com", start));
        assert!(
            throttle.allows_at("b@example.com", start),
            "other addresses are unaffected"
        );
        let later = start + WINDOW;
        assert!(throttle.allows_at("a@example.com", later));
        throttle.record_failure_at("a@example.com", later);
        assert!(
            throttle.allows_at("a@example.com", later),
            "a new window starts counting from one"
        );
    }

    #[test]
    fn success_clears_failures() {
        let throttle = LoginThrottle::default();
        for _ in 0..MAX_FAILURES {
            throttle.record_failure("a@example.com");
        }
        assert!(!throttle.allows("a@example.com"));
        throttle.record_success("a@example.com");
        assert!(throttle.allows("a@example.com"));
    }
}

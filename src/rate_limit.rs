use crate::{AppError, AppResult};
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

#[derive(Debug)]
struct Attempts {
    started: Instant,
    failures: u32,
    locked_until: Option<Instant>,
}

/// Small in-memory limiter for authentication and linking endpoints. Deployments with
/// multiple replicas should move this state to PostgreSQL or a shared rate-limit service.
#[derive(Debug, Default)]
pub struct RateLimiter {
    entries: Mutex<HashMap<String, Attempts>>,
}

impl RateLimiter {
    pub fn check(&self, key: &str) -> AppResult<()> {
        let entries = self
            .entries
            .lock()
            .map_err(|_| AppError::Internal("rate limiter lock poisoned".into()))?;
        if let Some(locked_until) = entries.get(key).and_then(|entry| entry.locked_until) {
            let now = Instant::now();
            if locked_until > now {
                return Err(AppError::RateLimited {
                    retry_after_seconds: locked_until.duration_since(now).as_secs().max(1),
                });
            }
        }
        Ok(())
    }

    pub fn failure(&self, key: &str, maximum_failures: u32, window: Duration, maximum_cooldown: Duration) {
        let Ok(mut entries) = self.entries.lock() else {
            return;
        };
        let now = Instant::now();
        let entry = entries.entry(key.to_owned()).or_insert_with(|| Attempts {
            started: now,
            failures: 0,
            locked_until: None,
        });
        if now.duration_since(entry.started) > window {
            entry.started = now;
            entry.failures = 0;
            entry.locked_until = None;
        }
        entry.failures = entry.failures.saturating_add(1);
        if entry.failures >= maximum_failures {
            let exponent = (entry.failures - maximum_failures).min(5);
            let cooldown = Duration::from_secs(60)
                .saturating_mul(2_u32.pow(exponent))
                .min(maximum_cooldown);
            entry.locked_until = Some(now + cooldown);
        }
    }

    pub fn consume(&self, key: &str, maximum_requests: u32, window: Duration, cooldown: Duration) {
        self.failure(key, maximum_requests, window, cooldown);
    }

    pub fn success(&self, key: &str) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.remove(key);
        }
    }

    pub fn retain_recent(&self, maximum_age: Duration) {
        if let Ok(mut entries) = self.entries.lock() {
            let now = Instant::now();
            entries.retain(|_, entry| now.duration_since(entry.started) < maximum_age);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cooldown_is_applied_and_success_clears_it() {
        let limiter = RateLimiter::default();
        for _ in 0..5 {
            limiter.failure("user", 5, Duration::from_secs(900), Duration::from_secs(3600));
        }
        assert!(limiter.check("user").is_err());
        limiter.success("user");
        assert!(limiter.check("user").is_ok());
    }
}

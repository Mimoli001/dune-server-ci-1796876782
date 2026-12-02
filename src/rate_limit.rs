use crate::{AppError, AppResult};
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

const MAXIMUM_ENTRIES: usize = 10_000;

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
        let mut entries = self
            .entries
            .lock()
            .map_err(|_| AppError::Internal("rate limiter lock poisoned".into()))?;
        let now = Instant::now();
        if let Some(locked_until) = entries.get(key).and_then(|entry| entry.locked_until) {
            if locked_until > now {
                return Err(AppError::RateLimited {
                    retry_after_seconds: locked_until.duration_since(now).as_secs().max(1),
                });
            }
        }
        if !entries.contains_key(key) && entries.len() >= MAXIMUM_ENTRIES && !make_room(&mut entries, key, now) {
            // Saturation with live locks must fail closed. Evicting an active
            // account/IP lock would let attackers reset its cooldown on demand.
            let retry_after_seconds = entries
                .values()
                .filter_map(|entry| entry.locked_until)
                .filter(|locked_until| *locked_until > now)
                .map(|locked_until| locked_until.duration_since(now).as_secs().max(1))
                .min()
                .unwrap_or(60);
            return Err(AppError::RateLimited { retry_after_seconds });
        }
        Ok(())
    }

    pub fn failure(&self, key: &str, maximum_failures: u32, window: Duration, maximum_cooldown: Duration) {
        let Ok(mut entries) = self.entries.lock() else {
            return;
        };
        let now = Instant::now();
        if !entries.contains_key(key) && entries.len() >= MAXIMUM_ENTRIES && !make_room(&mut entries, key, now) {
            return;
        }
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
            entries.retain(|_, entry| {
                entry.locked_until.is_some_and(|locked_until| locked_until > now)
                    || now.duration_since(entry.started) < maximum_age
            });
        }
    }
}

/// Make room only by evicting an entry without a currently active lock. The
/// existing key never needs eviction. Returns false when every entry is locked.
fn make_room(entries: &mut HashMap<String, Attempts>, key: &str, now: Instant) -> bool {
    if entries.contains_key(key) || entries.len() < MAXIMUM_ENTRIES {
        return true;
    }
    let oldest_inactive = entries
        .iter()
        .filter(|(_, entry)| entry.locked_until.is_none_or(|locked_until| locked_until <= now))
        .min_by_key(|(_, entry)| entry.started)
        .map(|(key, _)| key.clone());
    if let Some(oldest) = oldest_inactive {
        entries.remove(&oldest);
        true
    } else {
        false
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

    #[test]
    fn saturation_never_evicts_an_active_cooldown() {
        let limiter = RateLimiter::default();
        for _ in 0..5 {
            limiter.failure("locked-user", 5, Duration::from_secs(900), Duration::from_secs(3600));
        }
        for index in 0..MAXIMUM_ENTRIES + 10 {
            let key = format!("other-{index}");
            for _ in 0..5 {
                limiter.failure(&key, 5, Duration::from_secs(900), Duration::from_secs(3600));
            }
        }
        assert!(
            limiter.check("locked-user").is_err(),
            "the original active lock must survive saturation"
        );
        assert!(
            limiter.check("a-new-key").is_err(),
            "a fully locked table must reject new keys fail-closed"
        );
        assert!(limiter.entries.lock().unwrap().len() <= MAXIMUM_ENTRIES);
    }
}

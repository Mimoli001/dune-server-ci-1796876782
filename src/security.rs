use crate::{AppError, AppResult};
use argon2::{
    password_hash::{rand_core::OsRng, SaltString},
    Argon2, PasswordHash, PasswordHasher, PasswordVerifier,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use rand::RngCore;
use sha2::{Digest, Sha256};
use std::sync::Arc;
use tokio::sync::Semaphore;

pub fn hash_password(password: &str) -> AppResult<String> {
    validate_password(password)?;
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|error| AppError::Internal(format!("password hashing failed: {error}")))
}

pub fn verify_password(password: &str, encoded: &str) -> bool {
    let Ok(hash) = PasswordHash::new(encoded) else {
        return false;
    };
    Argon2::default().verify_password(password.as_bytes(), &hash).is_ok()
}

/// Run Argon2id on the blocking pool with a process-wide concurrency bound.
/// The semaphore permit is held for the entire blocking operation, not merely
/// while scheduling it.
pub async fn hash_password_bounded(password: String, semaphore: Arc<Semaphore>) -> AppResult<String> {
    run_password_task(semaphore, move || hash_password(&password)).await?
}

/// Verify a password without blocking an async worker thread. Malformed hashes
/// are authentication failures, not internal server errors.
pub async fn verify_password_bounded(password: String, encoded: String, semaphore: Arc<Semaphore>) -> AppResult<bool> {
    run_password_task(semaphore, move || verify_password(&password, &encoded)).await
}

async fn run_password_task<T, F>(semaphore: Arc<Semaphore>, operation: F) -> AppResult<T>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let permit = semaphore
        .acquire_owned()
        .await
        .map_err(|_| AppError::Internal("password operation limiter closed".into()))?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        operation()
    })
    .await
    .map_err(|_| AppError::Internal("password operation task failed".into()))
}

pub fn validate_password(password: &str) -> AppResult<()> {
    if !(12..=128).contains(&password.chars().count()) {
        return Err(AppError::BadRequest(
            "password must contain between 12 and 128 characters".into(),
        ));
    }
    if password.chars().any(char::is_control) {
        return Err(AppError::BadRequest(
            "password contains unsupported control characters".into(),
        ));
    }
    Ok(())
}

pub fn validate_username(username: &str) -> AppResult<()> {
    let valid = (3..=32).contains(&username.len())
        && username
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
        && username.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric);
    if valid {
        Ok(())
    } else {
        Err(AppError::BadRequest(
            "username must be 3-32 ASCII letters, numbers, dots, dashes or underscores".into(),
        ))
    }
}

pub fn random_token(bytes: usize) -> String {
    let mut value = vec![0_u8; bytes.max(32)];
    OsRng.fill_bytes(&mut value);
    URL_SAFE_NO_PAD.encode(value)
}

/// MasterDnsVPN's pinned AES-256-GCM loader accepts exactly 32 text bytes.
/// Twenty-four random bytes produce that length with unpadded base64url.
pub fn random_masterdnsvpn_key() -> String {
    let mut value = [0_u8; 24];
    OsRng.fill_bytes(&mut value);
    URL_SAFE_NO_PAD.encode(value)
}

pub fn token_hash(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

pub fn constant_time_eq(left: &str, right: &str) -> bool {
    let left = Sha256::digest(left.as_bytes());
    let right = Sha256::digest(right.as_bytes());
    left.iter()
        .zip(right.iter())
        .fold(0_u8, |difference, (a, b)| difference | (a ^ b))
        == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn password_round_trip() {
        let hash = hash_password("a-secure-password").unwrap();
        assert!(verify_password("a-secure-password", &hash));
        assert!(!verify_password("wrong-password", &hash));
    }
    #[tokio::test]
    async fn bounded_argon_tasks_hash_and_verify_off_async_workers() {
        let semaphore = Arc::new(Semaphore::new(1));
        let hash = hash_password_bounded("a-secure-password".into(), semaphore.clone())
            .await
            .unwrap();
        assert!(
            verify_password_bounded("a-secure-password".into(), hash.clone(), semaphore.clone(),)
                .await
                .unwrap()
        );
        assert!(
            !verify_password_bounded("wrong-password".into(), hash, semaphore.clone())
                .await
                .unwrap()
        );
        assert!(
            !verify_password_bounded("a-secure-password".into(), "malformed".into(), semaphore)
                .await
                .unwrap()
        );
    }

    #[test]
    fn tokens_are_unique_and_url_safe() {
        let one = random_token(32);
        let two = random_token(32);
        assert_ne!(one, two);
        assert!(one
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')));
        assert_eq!(random_masterdnsvpn_key().len(), 32);
    }
}

use crate::{AppError, AppResult};
use argon2::{
    password_hash::{rand_core::OsRng, SaltString},
    Argon2, PasswordHash, PasswordHasher, PasswordVerifier,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use rand::RngCore;
use sha2::{Digest, Sha256};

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
    #[test]
    fn tokens_are_unique_and_url_safe() {
        let one = random_token(32);
        let two = random_token(32);
        assert_ne!(one, two);
        assert!(one
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')));
    }
}

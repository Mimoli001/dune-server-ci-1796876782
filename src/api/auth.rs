use super::ApiJson;
use crate::{
    api::user::me_response,
    auth::{self, logout_cookie, session_cookie},
    rate_limit::RateLimiter,
    security::{hash_password, verify_password},
    AppError, AppResult, AppState,
};
use axum::{
    extract::{ConnectInfo, State},
    http::{header, HeaderMap, HeaderValue},
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::json;
use std::{net::SocketAddr, sync::Arc, time::Duration};

#[derive(Deserialize)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
}
#[derive(Deserialize)]
pub struct PasswordRequest {
    pub current_password: String,
    pub new_password: String,
}

pub async fn login(
    State(state): State<Arc<AppState>>,
    connect: ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    ApiJson(request): ApiJson<LoginRequest>,
) -> AppResult<Response> {
    let ip = client_ip(&state, &headers, connect);
    let ip_key = format!("ip:{ip}");
    state.login_limiter.check(&ip_key)?;
    let username = request.username.trim();
    let credentials_well_formed = crate::security::validate_username(username).is_ok()
        && (12..=128).contains(&request.password.chars().count())
        && !request.password.chars().any(char::is_control);
    if !credentials_well_formed {
        record_failure(&state.login_limiter, &ip_key);
        return Err(AppError::Unauthorized);
    }
    let account_key = format!("account:{}", username.to_ascii_lowercase());
    state.login_limiter.check(&account_key)?;
    let user = auth::find_user_by_username(&state.pool, username).await?;
    let encoded = user.as_ref().map(|user| user.password_hash.clone());
    let password = request.password;
    let permit = state
        .password_semaphore
        .clone()
        .acquire_owned()
        .await
        .map_err(|_| AppError::Internal("password verification limiter closed".into()))?;
    let valid = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        match encoded {
            Some(encoded) => verify_password(&password, &encoded),
            None => {
                let _ = hash_password("dummy-password-for-timing");
                false
            }
        }
    })
    .await
    .map_err(|_| AppError::Internal("password verification task failed".into()))?;
    let Some(user) = user.filter(|user| valid && user.enabled) else {
        record_failure(&state.login_limiter, &account_key);
        record_failure(&state.login_limiter, &ip_key);
        return Err(AppError::Unauthorized);
    };
    state.login_limiter.success(&account_key);
    let (token, _) = auth::create_session(&state.pool, user.id).await?;
    let body = me_response(&state, user, token.clone()).await?;
    let mut response = Json(body).into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&session_cookie(&token, state.config.secure_cookies))
            .map_err(|_| AppError::Internal("could not create session cookie".into()))?,
    );
    Ok(response)
}

pub async fn me(State(state): State<Arc<AppState>>, headers: HeaderMap) -> AppResult<Json<serde_json::Value>> {
    let auth = auth::authenticate(&state, &headers).await?;
    Ok(Json(json!({"user":auth.public_user()?,"csrf_token":auth.csrf_token})))
}

pub async fn logout(State(state): State<Arc<AppState>>, headers: HeaderMap) -> AppResult<Response> {
    let auth = auth::authenticate(&state, &headers).await?;
    auth::require_csrf(&state, &headers, &auth)?;
    auth::revoke_session(&state.pool, auth.session_id).await?;
    let mut response = Json(json!({"ok":true})).into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&logout_cookie(state.config.secure_cookies))
            .map_err(|_| AppError::Internal("could not clear session cookie".into()))?,
    );
    Ok(response)
}

pub async fn change_password(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    ApiJson(request): ApiJson<PasswordRequest>,
) -> AppResult<Json<serde_json::Value>> {
    let auth = auth::authenticate(&state, &headers).await?;
    auth::require_csrf(&state, &headers, &auth)?;
    if !verify_password(&request.current_password, &auth.user.password_hash) {
        return Err(AppError::BadRequest("current password is incorrect".into()));
    }
    let hash = hash_password(&request.new_password)?;
    auth::update_password_and_revoke_sessions(&state.pool, auth.user.id, hash).await?;
    Ok(Json(
        json!({"ok":true,"message":"Password changed. Sign in again on all devices."}),
    ))
}

fn client_ip(state: &AppState, headers: &HeaderMap, connect: ConnectInfo<SocketAddr>) -> std::net::IpAddr {
    let peer = connect.0.ip();
    let trusted = state.config.trust_proxy && state.config.trusted_proxies.contains(&peer);
    if trusted {
        if let Some(ip) = headers
            .get("x-forwarded-for")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| forwarded_client_ip(value, &state.config.trusted_proxies))
        {
            return ip;
        }
        if let Some(ip) = headers
            .get("x-real-ip")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.trim().parse().ok())
        {
            return ip;
        }
    }
    peer
}

/// The trusted proxy appends the immediate client to the right side of XFF.
/// Walk right-to-left so a client-supplied leftmost value cannot spoof the
/// login rate-limit identity, while supporting a chain of trusted proxies.
fn forwarded_client_ip(value: &str, trusted_proxies: &[std::net::IpAddr]) -> Option<std::net::IpAddr> {
    value
        .split(',')
        .filter_map(|part| part.trim().parse::<std::net::IpAddr>().ok())
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .find(|ip| !trusted_proxies.contains(ip))
}

fn record_failure(limiter: &RateLimiter, key: &str) {
    limiter.failure(key, 5, Duration::from_secs(900), Duration::from_secs(3600));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwarded_identity_cannot_use_a_spoofed_leftmost_address() {
        let trusted = [std::net::IpAddr::from([127, 0, 0, 1])];
        let actual = "198.51.100.20".parse().unwrap();
        assert_eq!(
            forwarded_client_ip("203.0.113.10, 198.51.100.20", &trusted),
            Some(actual)
        );
        assert_eq!(forwarded_client_ip("198.51.100.20, 127.0.0.1", &trusted), Some(actual));
        assert_eq!(forwarded_client_ip("not-an-ip", &trusted), None);
    }
}

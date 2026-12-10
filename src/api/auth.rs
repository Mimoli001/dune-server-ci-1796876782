use super::ApiJson;
use crate::{
    api::user::me_response,
    auth::{self, logout_cookie, session_cookie, SessionTransport},
    domain::{Role, UserRecord},
    rate_limit::RateLimiter,
    security::{hash_password_bounded, verify_password_bounded},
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
#[derive(Deserialize)]
pub struct AppLoginRequest {
    pub username: String,
    pub password: String,
    pub device_name: Option<String>,
}

pub async fn login(
    State(state): State<Arc<AppState>>,
    connect: ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    ApiJson(request): ApiJson<LoginRequest>,
) -> AppResult<Response> {
    let user = verify_login(&state, connect, &headers, request.username, request.password).await?;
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

pub async fn app_login(
    State(state): State<Arc<AppState>>,
    connect: ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    ApiJson(request): ApiJson<AppLoginRequest>,
) -> AppResult<Json<serde_json::Value>> {
    let user = verify_login(&state, connect, &headers, request.username, request.password).await?;
    if user.role()? != Role::User {
        // Native authentication deliberately does not reveal whether valid
        // administrator credentials were supplied.
        return Err(AppError::Unauthorized);
    }
    let device_name = request.device_name.as_deref().unwrap_or("Dune").trim();
    if device_name.is_empty() || device_name.chars().count() > 80 || device_name.chars().any(char::is_control) {
        return Err(AppError::BadRequest(
            "device_name must contain 1 to 80 printable characters".into(),
        ));
    }
    let (token, _, expires_at, session_id) =
        auth::create_session_with_transport(&state.pool, user.id, SessionTransport::Bearer, Some(device_name)).await?;
    Ok(Json(json!({
        "access_token":token,
        "token_type":"Bearer",
        "expires_at":expires_at,
        "session_id":session_id,
        "user":user.into_public(),
    })))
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
    if auth.transport == SessionTransport::Cookie {
        response.headers_mut().insert(
            header::SET_COOKIE,
            HeaderValue::from_str(&logout_cookie(state.config.secure_cookies))
                .map_err(|_| AppError::Internal("could not clear session cookie".into()))?,
        );
    }
    Ok(response)
}

pub async fn change_password(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    ApiJson(request): ApiJson<PasswordRequest>,
) -> AppResult<Json<serde_json::Value>> {
    let auth = auth::authenticate(&state, &headers).await?;
    auth::require_csrf(&state, &headers, &auth)?;
    let rate_key = format!("password-change:{}", auth.user.id);
    let failure_key = format!("password-change-failures:{}", auth.user.id);
    state.login_limiter.check(&failure_key)?;
    state
        .login_limiter
        .consume_checked(&rate_key, 10, Duration::from_secs(3600), Duration::from_secs(3600))?;
    if !verify_password_bounded(
        request.current_password,
        auth.user.password_hash.clone(),
        state.password_semaphore.clone(),
    )
    .await?
    {
        record_failure(&state.login_limiter, &failure_key);
        return Err(AppError::BadRequest("current password is incorrect".into()));
    }
    let hash = hash_password_bounded(request.new_password, state.password_semaphore.clone()).await?;
    auth::update_password_and_revoke_sessions(&state.pool, auth.user.id, hash).await?;
    Ok(Json(
        json!({"ok":true,"message":"Password changed. Sign in again on all devices."}),
    ))
}

async fn verify_login(
    state: &Arc<AppState>,
    connect: ConnectInfo<SocketAddr>,
    headers: &HeaderMap,
    username: String,
    password: String,
) -> AppResult<UserRecord> {
    let ip = client_ip(state, headers, connect);
    let ip_key = format!("ip:{ip}");
    state.login_limiter.check(&ip_key)?;
    let username = username.trim();
    let credentials_well_formed = crate::security::validate_username(username).is_ok()
        && (12..=128).contains(&password.chars().count())
        && !password.chars().any(char::is_control);
    if !credentials_well_formed {
        record_failure(&state.login_limiter, &ip_key);
        return Err(AppError::Unauthorized);
    }
    let account_key = format!("account:{}", username.to_ascii_lowercase());
    state.login_limiter.check(&account_key)?;
    let user = auth::find_user_by_username(&state.pool, username).await?;
    let encoded = user.as_ref().map(|user| user.password_hash.clone());
    let valid = match encoded {
        Some(encoded) => verify_password_bounded(password, encoded, state.password_semaphore.clone()).await?,
        None => {
            // Perform comparable bounded Argon2 work for unknown usernames.
            let _ = hash_password_bounded(password, state.password_semaphore.clone()).await;
            false
        }
    };
    let Some(user) = user.filter(|user| valid && user.enabled) else {
        record_failure(&state.login_limiter, &account_key);
        record_failure(&state.login_limiter, &ip_key);
        return Err(AppError::Unauthorized);
    };
    state.login_limiter.success(&account_key);
    Ok(user)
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

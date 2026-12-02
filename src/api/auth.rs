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
    Json(request): Json<LoginRequest>,
) -> AppResult<Response> {
    let ip = client_ip(&state, &headers, connect);
    let account_key = request.username.trim().to_ascii_lowercase();
    let source_key = format!("{account_key}|{ip}");
    state.login_limiter.check(&account_key)?;
    state.login_limiter.check(&source_key)?;
    let user = auth::find_user_by_username(&state.pool, request.username.trim()).await?;
    let valid = match &user {
        Some(user) => verify_password(&request.password, &user.password_hash),
        None => {
            let _ = hash_password("dummy-password-for-timing");
            false
        }
    };
    let Some(user) = user.filter(|user| valid && user.enabled) else {
        record_failure(&state.login_limiter, &account_key);
        record_failure(&state.login_limiter, &source_key);
        return Err(AppError::Unauthorized);
    };
    state.login_limiter.success(&account_key);
    state.login_limiter.success(&source_key);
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
    Json(request): Json<PasswordRequest>,
) -> AppResult<Json<serde_json::Value>> {
    let auth = auth::authenticate(&state, &headers).await?;
    auth::require_csrf(&state, &headers, &auth)?;
    if !verify_password(&request.current_password, &auth.user.password_hash) {
        return Err(AppError::BadRequest("current password is incorrect".into()));
    }
    let hash = hash_password(&request.new_password)?;
    sqlx::query("UPDATE users SET password_hash=$2 WHERE id=$1")
        .bind(auth.user.id)
        .bind(hash)
        .execute(&state.pool)
        .await?;
    auth::revoke_user_sessions(&state.pool, auth.user.id).await?;
    Ok(Json(
        json!({"ok":true,"message":"Password changed. Sign in again on all devices."}),
    ))
}

fn client_ip(state: &AppState, headers: &HeaderMap, connect: ConnectInfo<SocketAddr>) -> String {
    let peer = connect.0.ip().to_string();
    let trusted = state.config.trust_proxy && state.config.trusted_proxies.iter().any(|ip| ip.to_string() == peer);
    if trusted {
        if let Some(ip) = headers
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(',').next())
        {
            return ip.trim().to_owned();
        }
        if let Some(ip) = headers.get("x-real-ip").and_then(|v| v.to_str().ok()) {
            return ip.to_owned();
        }
    }
    peer
}
fn record_failure(limiter: &RateLimiter, key: &str) {
    limiter.failure(key, 5, Duration::from_secs(900), Duration::from_secs(3600));
}

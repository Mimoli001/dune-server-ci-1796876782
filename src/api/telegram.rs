use crate::{
    auth,
    telegram::{self, Update},
    AppError, AppResult, AppState,
};
use axum::{extract::State, http::HeaderMap, Json};
use secrecy::ExposeSecret;
use serde::Deserialize;
use serde_json::json;
use std::{sync::Arc, time::Duration};

#[derive(Deserialize)]
pub struct LinkRequest {
    pub telegram_id: i64,
}

pub async fn link(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(request): Json<LinkRequest>,
) -> AppResult<Json<serde_json::Value>> {
    let auth = auth::authenticate(&state, &headers).await?;
    auth::require_csrf(&state, &headers, &auth)?;
    let key = format!("link:{}:{}", auth.user.id, request.telegram_id);
    state.link_limiter.check(&key)?;
    if let Err(error) = telegram::create_link_request(&state, &auth.user, request.telegram_id).await {
        state
            .link_limiter
            .failure(&key, 5, Duration::from_secs(600), Duration::from_secs(3600));
        return Err(error);
    }
    state.link_limiter.success(&key);
    Ok(Json(
        json!({"ok":true,"message":"Confirm the request in Telegram within 10 minutes"}),
    ))
}

pub async fn unlink(State(state): State<Arc<AppState>>, headers: HeaderMap) -> AppResult<Json<serde_json::Value>> {
    let auth = auth::authenticate(&state, &headers).await?;
    auth::require_csrf(&state, &headers, &auth)?;
    sqlx::query("UPDATE users SET telegram_id=NULL WHERE id=$1")
        .bind(auth.user.id)
        .execute(&state.pool)
        .await?;
    Ok(Json(json!({"ok":true})))
}

pub async fn info(State(state): State<Arc<AppState>>, headers: HeaderMap) -> AppResult<Json<serde_json::Value>> {
    auth::authenticate(&state, &headers).await?;
    let username = state.telegram.username.as_deref().unwrap_or("");
    Ok(Json(
        json!({"bot_username":username,"deep_link":if username.is_empty(){None}else{Some(format!("https://t.me/{username}?start=link"))}}),
    ))
}

pub async fn webhook(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(update): Json<Update>,
) -> AppResult<Json<serde_json::Value>> {
    let supplied = headers
        .get("x-telegram-bot-api-secret-token")
        .and_then(|v| v.to_str().ok())
        .ok_or(AppError::Unauthorized)?;
    if !crate::security::constant_time_eq(supplied, state.config.telegram_webhook_secret.expose_secret()) {
        return Err(AppError::Unauthorized);
    }
    telegram::handle_update(&state, update).await?;
    Ok(Json(json!({"ok":true})))
}

#[allow(dead_code)]
fn _link_cooldown() -> Duration {
    Duration::from_secs(30)
}

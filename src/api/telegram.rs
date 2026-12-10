use super::ApiJson;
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
    ApiJson(request): ApiJson<LinkRequest>,
) -> AppResult<Json<serde_json::Value>> {
    let auth = auth::authenticate(&state, &headers).await?;
    auth::require_csrf(&state, &headers, &auth)?;
    let user_key = format!("link:user:{}", auth.user.id);
    let target_key = format!("link:target:{}", request.telegram_id);
    state.link_limiter.check(&user_key)?;
    state.link_limiter.check(&target_key)?;
    // Successful sends count too: clearing the limiter after each successful
    // request would permit unlimited Telegram spam and database writes.
    state
        .link_limiter
        .consume_checked(&user_key, 5, Duration::from_secs(600), Duration::from_secs(3600))?;
    state
        .link_limiter
        .consume_checked(&target_key, 10, Duration::from_secs(3600), Duration::from_secs(3600))?;
    telegram::create_link_request(&state, &auth.user, request.telegram_id).await?;
    Ok(Json(
        json!({"ok":true,"message":"Confirm the request in Telegram within 10 minutes"}),
    ))
}

pub async fn unlink(State(state): State<Arc<AppState>>, headers: HeaderMap) -> AppResult<Json<serde_json::Value>> {
    let auth = auth::authenticate(&state, &headers).await?;
    auth::require_csrf(&state, &headers, &auth)?;
    let mut transaction = state.pool.begin().await?;
    sqlx::query("UPDATE users SET telegram_id=NULL WHERE id=$1")
        .bind(auth.user.id)
        .execute(&mut *transaction)
        .await?;
    sqlx::query("UPDATE telegram_link_requests SET consumed_at=now() WHERE user_id=$1 AND consumed_at IS NULL")
        .bind(auth.user.id)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(Json(json!({"ok":true})))
}

pub async fn info(State(state): State<Arc<AppState>>, headers: HeaderMap) -> AppResult<Json<serde_json::Value>> {
    auth::authenticate(&state, &headers).await?;
    let username = state.telegram.username.as_deref().unwrap_or("");
    Ok(Json(json!({
        "available":state.telegram.is_available(),
        "bot_username":username,
        "deep_link":if username.is_empty(){None}else{Some(format!("https://t.me/{username}?start=link"))}
    })))
}

pub async fn webhook(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    ApiJson(update): ApiJson<Update>,
) -> AppResult<Json<serde_json::Value>> {
    let supplied = headers
        .get("x-telegram-bot-api-secret-token")
        .and_then(|v| v.to_str().ok())
        .ok_or(AppError::Unauthorized)?;
    if !crate::security::constant_time_eq(supplied, state.config.telegram_webhook_secret.expose_secret()) {
        return Err(AppError::Unauthorized);
    }
    let claimed = sqlx::query_scalar::<_, i64>(
        "INSERT INTO telegram_updates(update_id) VALUES($1) ON CONFLICT(update_id) DO UPDATE SET received_at=now(),completed_at=NULL WHERE telegram_updates.completed_at IS NULL AND telegram_updates.received_at<now()-interval '15 minutes' RETURNING update_id",
    )
    .bind(update.update_id)
    .fetch_optional(&state.pool)
    .await?;
    let Some(update_id) = claimed else {
        let completed = sqlx::query_scalar::<_, Option<chrono::DateTime<chrono::Utc>>>(
            "SELECT completed_at FROM telegram_updates WHERE update_id=$1",
        )
        .bind(update.update_id)
        .fetch_one(&state.pool)
        .await?;
        if completed.is_some() {
            return Ok(Json(json!({"ok":true,"duplicate":true})));
        }
        return Err(AppError::Conflict("update is already being processed".into()));
    };
    match telegram::handle_update(&state, update).await {
        Ok(()) => {
            sqlx::query("UPDATE telegram_updates SET completed_at=now() WHERE update_id=$1")
                .bind(update_id)
                .execute(&state.pool)
                .await?;
            Ok(Json(json!({"ok":true})))
        }
        Err(error) => {
            sqlx::query("DELETE FROM telegram_updates WHERE update_id=$1 AND completed_at IS NULL")
                .bind(update_id)
                .execute(&state.pool)
                .await?;
            Err(error)
        }
    }
}

use super::ApiJson;
use crate::{auth, domain::UserRecord, subscription, traffic, AppResult, AppState};
use axum::{
    extract::{Path, State},
    http::{header, HeaderMap},
    response::Response,
    Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::FromRow;
use std::sync::Arc;
use uuid::Uuid;

pub async fn me_response(state: &AppState, user: UserRecord, session_token: String) -> AppResult<serde_json::Value> {
    let csrf_token = sqlx::query_scalar::<_, String>("SELECT csrf_token FROM sessions WHERE token_hash=$1")
        .bind(crate::security::token_hash(&session_token))
        .fetch_one(&state.pool)
        .await?;
    Ok(json!({"user":user.into_public(),"csrf_token":csrf_token}))
}

pub async fn usage(State(state): State<Arc<AppState>>, headers: HeaderMap) -> AppResult<Json<serde_json::Value>> {
    let auth = auth::authenticate(&state, &headers).await?;
    let samples = traffic::samples(&state.pool, auth.user.id, 30).await?;
    Ok(Json(json!({"summary":auth.public_user()?,"samples":samples})))
}

pub async fn domains(State(state): State<Arc<AppState>>, headers: HeaderMap) -> AppResult<Json<serde_json::Value>> {
    let auth = auth::authenticate(&state, &headers).await?;
    let domains = traffic::domain_usage(&state.pool, auth.user.id, 30, 20).await?;
    Ok(Json(
        json!({"domains":domains,"metric":"connections","note":"Connection events only; exact per-domain bytes are not available from standard 3x-ui."}),
    ))
}

pub async fn configs(State(state): State<Arc<AppState>>, headers: HeaderMap) -> AppResult<Json<serde_json::Value>> {
    let auth = auth::authenticate(&state, &headers).await?;
    let identity = subscription::identity_for_user(&state.pool, auth.user.id).await?;
    Ok(Json(json!(subscription::configs(&state, &auth.user, &identity).await?)))
}

#[derive(Deserialize)]
pub struct LanguageRequest {
    pub language: String,
}
pub async fn language(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    ApiJson(request): ApiJson<LanguageRequest>,
) -> AppResult<Json<serde_json::Value>> {
    let auth = auth::authenticate(&state, &headers).await?;
    auth::require_csrf(&state, &headers, &auth)?;
    crate::domain::validate_language(&request.language)?;
    sqlx::query("UPDATE users SET language=$2 WHERE id=$1")
        .bind(auth.user.id)
        .bind(&request.language)
        .execute(&state.pool)
        .await?;
    Ok(Json(json!({"ok":true,"language":request.language})))
}

#[derive(Debug, FromRow, Serialize)]
pub struct SessionInfo {
    pub id: Uuid,
    pub device_name: Option<String>,
    pub auth_method: String,
    pub current: bool,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub last_active: Option<chrono::DateTime<chrono::Utc>>,
    pub expires_at: chrono::DateTime<chrono::Utc>,
}

pub async fn sessions(State(state): State<Arc<AppState>>, headers: HeaderMap) -> AppResult<Json<serde_json::Value>> {
    let auth = auth::authenticate(&state, &headers).await?;
    let sessions = sqlx::query_as::<_, SessionInfo>(
        "SELECT id,device_name,auth_method,(id=$2) AS current,created_at,last_seen_at AS last_active,expires_at FROM sessions WHERE user_id=$1 AND revoked_at IS NULL AND expires_at>now() ORDER BY created_at DESC LIMIT 100",
    )
    .bind(auth.user.id)
    .bind(auth.session_id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({"sessions":sessions})))
}

pub async fn revoke_session(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> AppResult<Json<serde_json::Value>> {
    let auth = auth::authenticate(&state, &headers).await?;
    auth::require_csrf(&state, &headers, &auth)?;
    let result = sqlx::query("UPDATE sessions SET revoked_at=now() WHERE id=$1 AND user_id=$2 AND revoked_at IS NULL")
        .bind(id)
        .bind(auth.user.id)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(crate::AppError::NotFound);
    }
    Ok(Json(json!({"ok":true,"current_revoked":id==auth.session_id})))
}

pub async fn revoke_other_sessions(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> AppResult<Json<serde_json::Value>> {
    let auth = auth::authenticate(&state, &headers).await?;
    auth::require_csrf(&state, &headers, &auth)?;
    let result = sqlx::query("UPDATE sessions SET revoked_at=now() WHERE user_id=$1 AND id<>$2 AND revoked_at IS NULL")
        .bind(auth.user.id)
        .bind(auth.session_id)
        .execute(&state.pool)
        .await?;
    Ok(Json(json!({"ok":true,"revoked":result.rows_affected()})))
}

pub async fn subscription(State(state): State<Arc<AppState>>, Path(token): Path<String>) -> AppResult<Response> {
    if token.len() < 32 || token.len() > 128 {
        return Err(crate::AppError::NotFound);
    }
    let (body, user) = subscription::render_subscription(&state, &token).await?;
    let totals = sqlx::query_as::<_, (Option<i64>, Option<i64>)>(
        "SELECT accounted_up,accounted_down FROM traffic_state WHERE user_id=$1",
    )
    .bind(user.id)
    .fetch_one(&state.pool)
    .await?;
    let update_hours = (state.config.subscription_ttl_seconds.saturating_add(3599) / 3600).max(1);
    let response = Response::builder()
        .status(200)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(header::CACHE_CONTROL, "private, no-store")
        .header("profile-update-interval", update_hours.to_string())
        .header(
            "subscription-ttl-seconds",
            state.config.subscription_ttl_seconds.to_string(),
        )
        .header(
            "subscription-userinfo",
            format!(
                "upload={}; download={}; total={}; expire={}",
                totals.0.unwrap_or(0),
                totals.1.unwrap_or(0),
                user.quota_bytes,
                user.expires_at.timestamp()
            ),
        )
        .body(axum::body::Body::from(body))
        .map_err(|error| crate::AppError::Internal(error.to_string()))?;
    Ok(response)
}

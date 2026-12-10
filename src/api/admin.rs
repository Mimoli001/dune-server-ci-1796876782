use super::ApiJson;
use crate::{
    auth::{self, find_user},
    domain::{
        validate_language, validate_quota, CreateUserRequest, Role, ServiceIdentity, UpdateUserRequest, UserRecord,
    },
    security::{hash_password_bounded, random_masterdnsvpn_key, random_token, validate_password, validate_username},
    subscription,
    tunnel::{self, TunnelIngestRequest},
    AppError, AppResult, AppState,
};
use axum::{
    extract::{Path, State},
    http::HeaderMap,
    Json,
};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{FromRow, PgPool};
use std::sync::Arc;
use uuid::Uuid;

pub async fn list_users(State(state): State<Arc<AppState>>, headers: HeaderMap) -> AppResult<Json<Value>> {
    let actor = admin(&state, &headers).await?;
    let users =
        sqlx::query_as::<_, UserRecord>("SELECT * FROM users WHERE role='user' ORDER BY created_at DESC LIMIT 1000")
            .fetch_all(&state.pool)
            .await?;
    let users = users.into_iter().map(UserRecord::into_public).collect::<Vec<_>>();
    Ok(Json(json!({"users":users,"actor":actor.user.id})))
}

pub async fn create_user(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    ApiJson(request): ApiJson<CreateUserRequest>,
) -> AppResult<Json<Value>> {
    let actor = admin(&state, &headers).await?;
    auth::require_csrf(&state, &headers, &actor)?;
    let username = request.username.trim();
    validate_username(username)?;
    validate_password(&request.password)?;
    validate_quota(request.quota_bytes)?;
    validate_language(&request.language)?;
    if request.expires_at <= Utc::now() {
        return Err(AppError::BadRequest("expires_at must be in the future".into()));
    }
    let password_hash = hash_password_bounded(request.password, state.password_semaphore.clone()).await?;
    let id = Uuid::new_v4();
    let masterdnsvpn_port =
        crate::masterdnsvpn::port_for_new_identity(&state.pool, state.config.masterdnsvpn_enabled).await?;
    let mut transaction = state.pool.begin().await?;
    let identity = ServiceIdentity {
        user_id: id,
        vless_uuid: Uuid::new_v4(),
        subscription_token: random_token(32),
        ws_path: state.config.default_ws_path.clone(),
        masterdnsvpn_key: random_masterdnsvpn_key(),
        masterdnsvpn_port,
        created_at: Utc::now(),
        revoked_at: None,
    };
    let user = sqlx::query_as::<_, UserRecord>(
        "INSERT INTO users (id,username,password_hash,role,quota_bytes,expires_at,language) VALUES ($1,$2,$3,'user',$4,$5,$6) RETURNING *"
    ).bind(id).bind(username).bind(password_hash).bind(request.quota_bytes).bind(request.expires_at).bind(&request.language).fetch_one(&mut *transaction).await.map_err(map_unique)?;
    sqlx::query("INSERT INTO service_identities (user_id,vless_uuid,subscription_token,ws_path,masterdnsvpn_key,masterdnsvpn_port) VALUES ($1,$2,$3,$4,$5,$6)")
        .bind(id)
        .bind(identity.vless_uuid)
        .bind(&identity.subscription_token)
        .bind(&identity.ws_path)
        .bind(&identity.masterdnsvpn_key)
        .bind(identity.masterdnsvpn_port)
        .execute(&mut *transaction)
        .await?;
    sqlx::query("INSERT INTO traffic_state (user_id) VALUES ($1)")
        .bind(id)
        .execute(&mut *transaction)
        .await?;
    if let Err(error) = state.xray.sync_user(&user, &identity).await {
        // The upstream may have applied the mutation before a timeout or malformed
        // response. Best-effort deletion/disabled tombstoning prevents an orphan
        // enabled UUID even though the local transaction is rolled back.
        let compensation = state.xray.delete_user(&user, &identity).await;
        if let Err(compensation_error) = &compensation {
            tracing::error!(error=%compensation_error.admin_diagnostic(),user_id=%id,"upstream client compensation failed");
        }
        if let Err(incident_error) =
            crate::traffic::record_upstream_drift(&state.pool, id, user.enabled, compensation.is_ok()).await
        {
            tracing::error!(%incident_error,user_id=%id,"could not record upstream state drift");
        }
        return Err(error);
    }
    if let Err(error) = transaction.commit().await {
        let compensation = state.xray.delete_user(&user, &identity).await;
        if let Err(compensation_error) = &compensation {
            tracing::error!(error=%compensation_error.admin_diagnostic(),user_id=%id,"upstream client compensation failed");
        }
        if let Err(incident_error) =
            crate::traffic::record_upstream_drift(&state.pool, id, user.enabled, compensation.is_ok()).await
        {
            tracing::error!(%incident_error,user_id=%id,"could not record upstream state drift");
        }
        return Err(AppError::Database(error));
    }
    if let Err(error) = write_audit(
        &state.pool,
        actor.user.id,
        "user.create",
        Some(id),
        json!({"username":username}),
    )
    .await
    {
        tracing::warn!(%error,"user created but audit insertion failed");
    }
    Ok(Json(json!({"user":user.into_public()})))
}

pub async fn update_user(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    ApiJson(request): ApiJson<UpdateUserRequest>,
) -> AppResult<Json<Value>> {
    let actor = admin(&state, &headers).await?;
    auth::require_csrf(&state, &headers, &actor)?;
    if let Some(quota) = request.quota_bytes {
        validate_quota(quota)?;
    }
    if let Some(language) = &request.language {
        validate_language(language)?;
    }
    let mut transaction = state.pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(id.to_string())
        .execute(&mut *transaction)
        .await?;
    let existing = sqlx::query_as::<_, UserRecord>("SELECT * FROM users WHERE id=$1 AND role='user' FOR UPDATE")
        .bind(id)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(AppError::NotFound)?;
    let requested_expiry = request.expires_at.unwrap_or(existing.expires_at);
    let requested_enabled = request.enabled.unwrap_or(existing.enabled);
    if requested_enabled && requested_expiry <= Utc::now() {
        return Err(AppError::BadRequest("an expired user cannot be enabled".into()));
    }
    let requested_quota = request.quota_bytes.unwrap_or(existing.quota_bytes);
    if requested_enabled && requested_quota > 0 && existing.used_bytes >= requested_quota {
        return Err(AppError::Conflict("a quota-exhausted user cannot be enabled".into()));
    }
    let user = sqlx::query_as::<_, UserRecord>(
        "UPDATE users SET quota_bytes=COALESCE($2,quota_bytes),expires_at=COALESCE($3,expires_at),enabled=COALESCE($4,enabled),language=COALESCE($5,language) WHERE id=$1 AND role='user' RETURNING *"
    ).bind(id).bind(request.quota_bytes).bind(request.expires_at).bind(request.enabled).bind(request.language).fetch_one(&mut *transaction).await?;
    let identity = subscription::identity_for_user(&state.pool, id).await?;
    let mut compensation_user = existing.clone();
    compensation_user.enabled = existing.enabled && user.enabled;
    if let Err(error) = state.xray.sync_user(&user, &identity).await {
        let compensation = state.xray.sync_user(&compensation_user, &identity).await;
        if let Err(compensation_error) = &compensation {
            tracing::error!(error=%compensation_error.admin_diagnostic(),user_id=%id,"upstream update compensation failed");
        }
        if let Err(incident_error) =
            crate::traffic::record_upstream_drift(&state.pool, id, existing.enabled, compensation.is_ok()).await
        {
            tracing::error!(%incident_error,user_id=%id,"could not record upstream state drift");
        }
        return Err(error);
    }
    if let Err(error) = transaction.commit().await {
        let compensation = state.xray.sync_user(&compensation_user, &identity).await;
        if let Err(compensation_error) = &compensation {
            tracing::error!(error=%compensation_error.admin_diagnostic(),user_id=%id,"upstream commit compensation failed");
        }
        if let Err(incident_error) =
            crate::traffic::record_upstream_drift(&state.pool, id, existing.enabled, compensation.is_ok()).await
        {
            tracing::error!(%incident_error,user_id=%id,"could not record upstream state drift");
        }
        return Err(AppError::Database(error));
    }
    if !user.enabled {
        auth::revoke_user_sessions(&state.pool, id).await?;
    }
    write_audit(&state.pool, actor.user.id, "user.update", Some(id), json!({})).await?;
    Ok(Json(json!({"user":user.into_public()})))
}

pub async fn delete_user(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> AppResult<Json<Value>> {
    let actor = admin(&state, &headers).await?;
    auth::require_csrf(&state, &headers, &actor)?;
    let mut transaction = state.pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(id.to_string())
        .execute(&mut *transaction)
        .await?;
    let user = sqlx::query_as::<_, UserRecord>("SELECT * FROM users WHERE id=$1 AND role='user' FOR UPDATE")
        .bind(id)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(AppError::NotFound)?;
    let identity = subscription::identity_for_user(&state.pool, id).await?;
    if let Err(error) = state.xray.delete_user(&user, &identity).await {
        let _ = state.xray.sync_user(&user, &identity).await;
        return Err(error);
    }
    if let Err(error) = sqlx::query("DELETE FROM users WHERE id=$1 AND role='user'")
        .bind(id)
        .execute(&mut *transaction)
        .await
    {
        let _ = state.xray.sync_user(&user, &identity).await;
        return Err(AppError::Database(error));
    }
    if let Err(error) = transaction.commit().await {
        let compensation = state.xray.delete_user(&user, &identity).await;
        if let Err(incident_error) =
            crate::traffic::record_upstream_drift(&state.pool, id, user.enabled, compensation.is_ok()).await
        {
            tracing::error!(%incident_error,user_id=%id,"could not record upstream state drift");
        }
        return Err(AppError::Database(error));
    }
    write_audit(&state.pool, actor.user.id, "user.delete", Some(id), json!({})).await?;
    Ok(Json(json!({"ok":true})))
}

#[derive(Deserialize)]
pub struct ResetPasswordRequest {
    pub new_password: String,
}
pub async fn reset_password(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    ApiJson(request): ApiJson<ResetPasswordRequest>,
) -> AppResult<Json<Value>> {
    let actor = admin(&state, &headers).await?;
    auth::require_csrf(&state, &headers, &actor)?;
    ensure_regular_user(&state.pool, id).await?;
    let hash = hash_password_bounded(request.new_password, state.password_semaphore.clone()).await?;
    auth::update_password_and_revoke_sessions(&state.pool, id, hash).await?;
    write_audit(&state.pool, actor.user.id, "user.password_reset", Some(id), json!({})).await?;
    Ok(Json(json!({"ok":true})))
}

pub async fn disable_user(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> AppResult<Json<Value>> {
    set_enabled(state, id, headers, false).await
}
pub async fn enable_user(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> AppResult<Json<Value>> {
    set_enabled(state, id, headers, true).await
}
async fn set_enabled(state: Arc<AppState>, id: Uuid, headers: HeaderMap, enabled: bool) -> AppResult<Json<Value>> {
    let actor = admin(&state, &headers).await?;
    auth::require_csrf(&state, &headers, &actor)?;
    let mut transaction = state.pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(id.to_string())
        .execute(&mut *transaction)
        .await?;
    let user = sqlx::query_as::<_, UserRecord>("SELECT * FROM users WHERE id=$1 AND role='user' FOR UPDATE")
        .bind(id)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(AppError::NotFound)?;
    if enabled && (user.is_expired() || user.remaining_bytes() == 0) {
        return Err(AppError::Conflict("user has expired or exhausted its quota".into()));
    }
    let identity = subscription::identity_for_user(&state.pool, id).await?;
    if let Err(error) = state.xray.set_enabled(&user, &identity, enabled).await {
        let compensation = state.xray.set_enabled(&user, &identity, user.enabled && enabled).await;
        if let Err(compensation_error) = &compensation {
            tracing::error!(error=%compensation_error.admin_diagnostic(),user_id=%id,"upstream enable-state compensation failed");
        }
        if let Err(incident_error) =
            crate::traffic::record_upstream_drift(&state.pool, id, user.enabled, compensation.is_ok()).await
        {
            tracing::error!(%incident_error,user_id=%id,"could not record upstream state drift");
        }
        return Err(error);
    }
    if let Err(error) = sqlx::query("UPDATE users SET enabled=$2 WHERE id=$1")
        .bind(id)
        .bind(enabled)
        .execute(&mut *transaction)
        .await
    {
        let compensation = state.xray.set_enabled(&user, &identity, user.enabled && enabled).await;
        if let Err(incident_error) =
            crate::traffic::record_upstream_drift(&state.pool, id, user.enabled, compensation.is_ok()).await
        {
            tracing::error!(%incident_error,user_id=%id,"could not record upstream state drift");
        }
        return Err(AppError::Database(error));
    }
    if let Err(error) = transaction.commit().await {
        let compensation = state.xray.set_enabled(&user, &identity, user.enabled && enabled).await;
        if let Err(incident_error) =
            crate::traffic::record_upstream_drift(&state.pool, id, user.enabled, compensation.is_ok()).await
        {
            tracing::error!(%incident_error,user_id=%id,"could not record upstream state drift");
        }
        return Err(AppError::Database(error));
    }
    if !enabled {
        auth::revoke_user_sessions(&state.pool, id).await?;
    }
    write_audit(
        &state.pool,
        actor.user.id,
        if enabled { "user.enable" } else { "user.disable" },
        Some(id),
        json!({}),
    )
    .await?;
    Ok(Json(json!({"ok":true,"enabled":enabled})))
}

pub async fn reset_traffic(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> AppResult<Json<Value>> {
    let actor = admin(&state, &headers).await?;
    auth::require_csrf(&state, &headers, &actor)?;
    ensure_regular_user(&state.pool, id).await?;
    let identity = subscription::identity_for_user(&state.pool, id).await?;
    let mut transaction = state.pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(id.to_string())
        .execute(&mut *transaction)
        .await?;
    let current = state.xray.traffic_by_protocol(&identity).await?;
    if current.is_empty() {
        return Err(AppError::Upstream(
            "no configured protocol counters were available for reset".into(),
        ));
    }
    let mut first_error = None;
    for counters in current {
        match state.xray.reset_protocol_traffic(&identity, counters.protocol).await {
            Ok(()) => {
                // A zero initialized baseline accounts only for traffic after
                // this successful reset. It is committed even if another
                // protocol fails, preventing its old usage from being counted
                // a second time on the next poll.
                sqlx::query(
                    "INSERT INTO protocol_traffic_state(user_id,protocol,xray_up,xray_down,initialized) VALUES($1,$2,0,0,true) ON CONFLICT(user_id,protocol) DO UPDATE SET xray_up=0,xray_down=0,initialized=true",
                )
                .bind(id)
                .bind(counters.protocol.as_str())
                .execute(&mut *transaction)
                .await?;
            }
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }
    if let Some(error) = first_error {
        transaction.commit().await?;
        write_audit(
            &state.pool,
            actor.user.id,
            "user.traffic_reset_partial",
            Some(id),
            json!({"usage_reset":false}),
        )
        .await?;
        return Err(error);
    }
    sqlx::query("UPDATE users SET used_bytes=0 WHERE id=$1")
        .bind(id)
        .execute(&mut *transaction)
        .await?;
    sqlx::query("UPDATE traffic_state SET xray_up=0,xray_down=0,accounted_up=0,accounted_down=0,initialized=false,last_sync_at=now() WHERE user_id=$1")
        .bind(id)
        .execute(&mut *transaction)
        .await?;
    sqlx::query("UPDATE protocol_traffic_state SET xray_up=0,xray_down=0,initialized=false WHERE user_id=$1")
        .bind(id)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    write_audit(&state.pool, actor.user.id, "user.traffic_reset", Some(id), json!({})).await?;
    Ok(Json(json!({"ok":true})))
}

pub async fn overview(State(state): State<Arc<AppState>>, headers: HeaderMap) -> AppResult<Json<Value>> {
    admin(&state, &headers).await?;
    let counts = sqlx::query_as::<_, (i64,i64,i64,i64,i64,Option<i64>)>(
        "SELECT count(*),count(*) FILTER(WHERE enabled AND expires_at>now() AND (quota_bytes=0 OR used_bytes<quota_bytes)),count(*) FILTER(WHERE expires_at<=now()),count(*) FILTER(WHERE expires_at>now() AND quota_bytes>0 AND used_bytes>=quota_bytes),count(*) FILTER(WHERE NOT enabled AND expires_at>now() AND (quota_bytes=0 OR used_bytes<quota_bytes)),sum(used_bytes)::bigint FROM users WHERE role='user'"
    ).fetch_one(&state.pool).await?;
    let active_tunnel = tunnel::active(&state.pool).await?;
    let checkpoint = sqlx::query_as::<_, (chrono::DateTime<Utc>, String)>(
        "SELECT created_at,status FROM checkpoints WHERE status='success' ORDER BY created_at DESC LIMIT 1",
    )
    .fetch_optional(&state.pool)
    .await?;
    Ok(Json(json!({
        "users_total":counts.0,"users_active":counts.1,"users_expired":counts.2,"users_exhausted":counts.3,
        "users_disabled":counts.4,
        "bytes_total":counts.5.unwrap_or(0),"tunnel":active_tunnel,
        "checkpoint":checkpoint.map(|c|json!({"last_success_at":c.0,"status":c.1})),
        "system":system_status(),
        "database_pool":{"size":state.pool.size(),"idle":state.pool.num_idle()},
        "ai_enabled":state.config.ai_enabled
    })))
}

pub async fn user_domains(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> AppResult<Json<Value>> {
    admin(&state, &headers).await?;
    ensure_regular_user(&state.pool, id).await?;
    let domains = crate::traffic::domain_usage(&state.pool, id, 30, 100).await?;
    Ok(Json(json!({"domains":domains,"metric":"connections"})))
}

pub async fn tunnels(State(state): State<Arc<AppState>>, headers: HeaderMap) -> AppResult<Json<Value>> {
    admin(&state, &headers).await?;
    Ok(Json(json!({"tunnels":tunnel::list(&state.pool).await?})))
}

pub async fn incidents(State(state): State<Arc<AppState>>, headers: HeaderMap) -> AppResult<Json<Value>> {
    admin(&state, &headers).await?;
    #[derive(FromRow, serde::Serialize)]
    struct Incident {
        id: Uuid,
        kind: String,
        severity: String,
        status: String,
        created_at: chrono::DateTime<Utc>,
        updated_at: chrono::DateTime<Utc>,
        resolved_at: Option<chrono::DateTime<Utc>>,
        sanitized_context: Value,
    }
    let rows=sqlx::query_as::<_,Incident>("SELECT id,kind,severity,status,created_at,updated_at,resolved_at,sanitized_context FROM incidents ORDER BY created_at DESC LIMIT 100").fetch_all(&state.pool).await?;
    Ok(Json(json!({"incidents":rows})))
}

pub async fn audit(State(state): State<Arc<AppState>>, headers: HeaderMap) -> AppResult<Json<Value>> {
    admin(&state, &headers).await?;
    #[derive(FromRow, serde::Serialize)]
    struct Audit {
        id: i64,
        actor_user_id: Option<Uuid>,
        action: String,
        target_id: Option<String>,
        details: Value,
        created_at: chrono::DateTime<Utc>,
    }
    let rows = sqlx::query_as::<_, Audit>(
        "SELECT id,actor_user_id,action,target_id,details,created_at FROM audit_log ORDER BY created_at DESC LIMIT 200",
    )
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({"audit":rows})))
}

pub async fn ingest_tunnel(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    ApiJson(request): ApiJson<TunnelIngestRequest>,
) -> AppResult<Json<Value>> {
    tunnel::authorize_ingest(
        &state,
        headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok()),
    )?;
    let endpoint = tunnel::ingest(&state, request).await?;
    Ok(Json(json!({"tunnel":endpoint})))
}

fn system_status() -> Value {
    let load_average = std::fs::read_to_string("/proc/loadavg").ok().and_then(|value| {
        value
            .split_whitespace()
            .next()
            .and_then(|part| part.parse::<f64>().ok())
    });
    let mut total = None;
    let mut available = None;
    if let Ok(meminfo) = std::fs::read_to_string("/proc/meminfo") {
        for line in meminfo.lines() {
            if let Some(value) = line.strip_prefix("MemTotal:") {
                total = value
                    .split_whitespace()
                    .next()
                    .and_then(|part| part.parse::<i64>().ok())
                    .map(|kb| kb.saturating_mul(1024));
            } else if let Some(value) = line.strip_prefix("MemAvailable:") {
                available = value
                    .split_whitespace()
                    .next()
                    .and_then(|part| part.parse::<i64>().ok())
                    .map(|kb| kb.saturating_mul(1024));
            }
        }
    }
    let remaining_seconds = std::env::var("JOB_DEADLINE_UNIX")
        .ok()
        .and_then(|value| value.parse::<i64>().ok())
        .map(|deadline| (deadline - Utc::now().timestamp()).max(0));
    json!({
        "load_average":load_average,
        "memory_total_bytes":total,
        "memory_used_bytes":match (total,available){(Some(total),Some(available))=>Some(total.saturating_sub(available)),_=>None},
        "run_remaining_seconds":remaining_seconds,
        "time":Utc::now()
    })
}

async fn admin(state: &AppState, headers: &HeaderMap) -> AppResult<crate::auth::Authenticated> {
    let actor = auth::authenticate(state, headers).await?;
    auth::require_admin(&actor)?;
    Ok(actor)
}
async fn ensure_regular_user(pool: &PgPool, id: Uuid) -> AppResult<UserRecord> {
    let user = find_user(pool, id).await?.ok_or(AppError::NotFound)?;
    if user.role()? != Role::User {
        return Err(AppError::BadRequest(
            "this operation is only available for regular users".into(),
        ));
    }
    Ok(user)
}
fn map_unique(error: sqlx::Error) -> AppError {
    if error.as_database_error().is_some_and(|e| e.is_unique_violation()) {
        AppError::Conflict("username already exists".into())
    } else {
        AppError::Database(error)
    }
}
async fn write_audit(pool: &PgPool, actor: Uuid, action: &str, target: Option<Uuid>, details: Value) -> AppResult<()> {
    sqlx::query("INSERT INTO audit_log(actor_user_id,action,target_type,target_id,details) VALUES($1,$2,'user',$3,$4)")
        .bind(actor)
        .bind(action)
        .bind(target.map(|id| id.to_string()))
        .bind(details)
        .execute(pool)
        .await?;
    Ok(())
}

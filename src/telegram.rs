use crate::{
    config::AppConfig,
    domain::{Role, ServiceIdentity, UserRecord},
    security::{hash_password_bounded, random_masterdnsvpn_key, random_token, token_hash, validate_username},
    subscription, AppError, AppResult, AppState,
};
use chrono::{Duration, Utc};
use reqwest::StatusCode;
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

#[derive(Clone)]
pub struct TelegramClient {
    token: Option<SecretString>,
    pub username: Option<String>,
    http: reqwest::Client,
}

#[derive(Debug, Serialize, Clone)]
pub struct CopyTextButton {
    pub text: String,
}
#[derive(Debug, Serialize, Clone)]
pub struct InlineButton {
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub callback_data: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copy_text: Option<CopyTextButton>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
}
impl InlineButton {
    pub fn callback(text: impl Into<String>, data: impl Into<String>, style: Option<&str>) -> Self {
        Self {
            text: text.into(),
            callback_data: Some(data.into()),
            url: None,
            copy_text: None,
            style: style.map(str::to_owned),
        }
    }
    pub fn copy(text: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            callback_data: None,
            url: None,
            copy_text: Some(CopyTextButton { text: value.into() }),
            style: None,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct Update {
    pub update_id: i64,
    pub message: Option<TgMessage>,
    pub callback_query: Option<CallbackQuery>,
}
#[derive(Debug, Deserialize)]
pub struct TgMessage {
    pub from: Option<TgUser>,
    pub chat: TgChat,
    pub text: Option<String>,
}
#[derive(Debug, Deserialize)]
pub struct TgChat {
    pub id: i64,
    #[serde(rename = "type")]
    pub kind: String,
}
#[derive(Debug, Deserialize)]
pub struct TgUser {
    pub id: i64,
    pub first_name: Option<String>,
    pub language_code: Option<String>,
}
#[derive(Debug, Deserialize)]
pub struct CallbackQuery {
    pub id: String,
    pub from: TgUser,
    pub message: Option<TgMessage>,
    pub data: Option<String>,
}

fn api_failure(status: StatusCode, value: &Value) -> AppError {
    if status == StatusCode::TOO_MANY_REQUESTS {
        return AppError::RateLimited {
            retry_after_seconds: value
                .pointer("/parameters/retry_after")
                .and_then(Value::as_u64)
                .unwrap_or(5)
                .max(1),
        };
    }
    let description = value
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("Telegram API request failed");
    AppError::UpstreamPrivate(description.to_owned())
}

impl TelegramClient {
    pub fn new(config: &AppConfig, http: reqwest::Client) -> Self {
        Self {
            token: config.telegram_bot_token.clone(),
            username: config.telegram_bot_username.clone(),
            http,
        }
    }

    pub fn is_available(&self) -> bool {
        self.token.is_some()
    }

    async fn api(&self, method: &str, body: Value) -> AppResult<Value> {
        let token = self.token.as_ref().ok_or(AppError::Disabled)?;
        let response = self
            .http
            .post(format!(
                "https://api.telegram.org/bot{}/{}",
                token.expose_secret(),
                method
            ))
            .json(&body)
            .send()
            .await
            .map_err(|_| AppError::Upstream("Telegram transport failed".into()))?;
        let status = response.status();
        let value: Value = response
            .json()
            .await
            .unwrap_or_else(|_| json!({"ok":false,"description":"invalid Telegram response"}));
        if !status.is_success() || value.get("ok").and_then(Value::as_bool) != Some(true) {
            return Err(api_failure(status, &value));
        }
        Ok(value.get("result").cloned().unwrap_or(Value::Null))
    }

    pub async fn send_message(
        &self,
        chat_id: i64,
        html: &str,
        keyboard: Option<Vec<Vec<InlineButton>>>,
    ) -> AppResult<()> {
        let mut body =
            json!({"chat_id":chat_id,"text":html,"parse_mode":"HTML","link_preview_options":{"is_disabled":true}});
        if let Some(keyboard) = &keyboard {
            body["reply_markup"] = json!({"inline_keyboard":keyboard});
        }
        match self.api("sendMessage", body.clone()).await {
            Ok(_) => Ok(()),
            Err(AppError::Upstream(_) | AppError::UpstreamPrivate(_))
                if keyboard.as_ref().is_some_and(|rows| {
                    rows.iter()
                        .flatten()
                        .any(|button| button.style.is_some() || button.copy_text.is_some())
                }) =>
            {
                let fallback = keyboard.map(|rows| {
                    rows.into_iter()
                        .map(|row| {
                            row.into_iter()
                                .filter_map(|mut button| {
                                    if button.copy_text.is_some()
                                        && button.callback_data.is_none()
                                        && button.url.is_none()
                                    {
                                        return None;
                                    }
                                    button.style = None;
                                    button.copy_text = None;
                                    Some(button)
                                })
                                .collect::<Vec<_>>()
                        })
                        .collect::<Vec<_>>()
                });
                body["reply_markup"] = json!({"inline_keyboard":fallback});
                self.api("sendMessage", body).await?;
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    pub async fn send_draft(&self, chat_id: i64, draft_id: i32) {
        // Drafts are ephemeral. Failure is intentionally ignored because final sendMessage is authoritative.
        let _ = self
            .api(
                "sendMessageDraft",
                json!({"chat_id":chat_id,"draft_id":draft_id,"text":"Thinking…","can_stop":true}),
            )
            .await;
    }

    pub async fn register_commands(&self) -> AppResult<()> {
        for (language, commands) in [
            (
                "en",
                json!([{"command":"start","description":"Open Mezd Panel"},{"command":"usage","description":"View usage and remaining quota"},{"command":"configs","description":"Get your configurations"},{"command":"language","description":"Change language"},{"command":"help","description":"Show help"}]),
            ),
            (
                "fa",
                json!([{"command":"start","description":"باز کردن پنل مزد"},{"command":"usage","description":"مشاهده مصرف و حجم باقی‌مانده"},{"command":"configs","description":"دریافت کانفیگ‌ها"},{"command":"language","description":"تغییر زبان"},{"command":"help","description":"نمایش راهنما"}]),
            ),
        ] {
            self.api(
                "setMyCommands",
                json!({"commands":commands,"language_code":language,"scope":{"type":"all_private_chats"}}),
            )
            .await?;
        }
        Ok(())
    }

    async fn answer_callback(&self, id: &str, text: &str) {
        let _ = self
            .api(
                "answerCallbackQuery",
                json!({"callback_query_id":id,"text":text,"show_alert":false}),
            )
            .await;
    }

    pub async fn send_link_confirmation(&self, user: &UserRecord, nonce: &str, telegram_id: i64) -> AppResult<()> {
        let language = user.language.as_str();
        let text = format!(
            "<b>{}</b>\n\n{} <code>{}</code>\n{}",
            escape(tr(language, "link_title")),
            escape(tr(language, "link_body")),
            escape(&user.username),
            escape(tr(language, "link_expiry"))
        );
        self.send_message(
            telegram_id,
            &text,
            Some(vec![vec![
                InlineButton::callback(tr(language, "confirm"), format!("link:{nonce}"), Some("success")),
                InlineButton::callback(tr(language, "cancel"), format!("link_cancel:{nonce}"), Some("danger")),
            ]]),
        )
        .await
    }
}

pub async fn create_link_request(state: &AppState, user: &UserRecord, telegram_id: i64) -> AppResult<()> {
    if telegram_id <= 0 {
        return Err(AppError::BadRequest("telegram_id must be a positive numeric ID".into()));
    }
    let nonce = random_token(32);
    let mut transaction = state.pool.begin().await?;
    let current = sqlx::query_scalar::<_, Option<i64>>("SELECT telegram_id FROM users WHERE id=$1 FOR UPDATE")
        .bind(user.id)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(AppError::NotFound)?;
    if current.is_some() {
        return Err(AppError::Conflict(
            "unlink the current Telegram account before starting a new link".into(),
        ));
    }
    let telegram_in_use =
        sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM users WHERE telegram_id=$1 AND id<>$2)")
            .bind(telegram_id)
            .bind(user.id)
            .fetch_one(&mut *transaction)
            .await?;
    if telegram_in_use {
        return Err(AppError::Conflict(
            "this Telegram account is already linked to another panel account".into(),
        ));
    }
    sqlx::query("UPDATE telegram_link_requests SET consumed_at=now() WHERE user_id=$1 AND consumed_at IS NULL")
        .bind(user.id)
        .execute(&mut *transaction)
        .await?;
    sqlx::query("INSERT INTO telegram_link_requests (id,user_id,telegram_id,action,nonce_hash,expires_at) VALUES ($1,$2,$3,'link',$4,$5)")
        .bind(Uuid::new_v4()).bind(user.id).bind(telegram_id).bind(token_hash(&nonce)).bind(Utc::now()+Duration::minutes(10)).execute(&mut *transaction).await?;
    transaction.commit().await?;
    if let Err(error) = state.telegram.send_link_confirmation(user, &nonce, telegram_id).await {
        sqlx::query("UPDATE telegram_link_requests SET consumed_at=now() WHERE nonce_hash=$1")
            .bind(token_hash(&nonce))
            .execute(&state.pool)
            .await?;
        tracing::warn!(error=%error.admin_diagnostic(),user_id=%user.id,"could not send Telegram link confirmation");
        if matches!(&error, AppError::RateLimited { .. }) {
            return Err(error);
        }
        return Err(AppError::Upstream(
            "Could not send a Telegram confirmation. Start the bot first and check the numeric ID.".into(),
        ));
    }
    Ok(())
}

pub async fn create_unlink_request(state: &AppState, user: &UserRecord) -> AppResult<()> {
    let telegram_id = user
        .telegram_id
        .ok_or_else(|| AppError::BadRequest("Telegram is not linked".into()))?;
    let nonce = random_token(32);
    sqlx::query("INSERT INTO telegram_link_requests (id,user_id,telegram_id,action,nonce_hash,expires_at) VALUES ($1,$2,$3,'unlink',$4,$5)")
        .bind(Uuid::new_v4()).bind(user.id).bind(telegram_id).bind(token_hash(&nonce)).bind(Utc::now()+Duration::minutes(10)).execute(&state.pool).await?;
    let language = user.language.as_str();
    state
        .telegram
        .send_message(
            telegram_id,
            &format!(
                "<b>{}</b>\n{}",
                escape(tr(language, "unlink_title")),
                escape(tr(language, "unlink_body"))
            ),
            Some(vec![vec![
                InlineButton::callback(tr(language, "confirm"), format!("unlink:{nonce}"), Some("danger")),
                InlineButton::callback(tr(language, "cancel"), format!("unlink_cancel:{nonce}"), None),
            ]]),
        )
        .await
}

async fn handle_admin_command(state: &AppState, admin: &UserRecord, text: &str) -> AppResult<()> {
    if admin.role()? != Role::Admin {
        return Err(AppError::Forbidden);
    }
    let chat_id = admin.telegram_id.ok_or(AppError::Unauthorized)?;
    let language = admin.language.as_str();
    let parts = text.split_whitespace().collect::<Vec<_>>();
    match parts.first().copied().unwrap_or("") {
        "/users" => {
            let users = sqlx::query_as::<_, UserRecord>(
                "SELECT * FROM users WHERE role='user' ORDER BY created_at DESC LIMIT 20",
            )
            .fetch_all(&state.pool)
            .await?;
            let mut message = format!("<b>{}</b>\n\n", tr(language, "latest_users"));
            for user in users {
                message.push_str(&format!(
                    "• <code>{}</code> — {} — {} / {}\n",
                    escape(&user.username),
                    if user.enabled { "active" } else { "disabled" },
                    escape(&format_bytes(user.used_bytes)),
                    if user.quota_bytes == 0 {
                        "∞".into()
                    } else {
                        format_bytes(user.quota_bytes)
                    }
                ));
            }
            message.push_str("\n/adduser username quota_gb days\n/resetpass username\n/disable username\n/enable username\n/delete username");
            state.telegram.send_message(chat_id, &message, None).await
        }
        "/adduser" => {
            if parts.len() != 4 {
                return state
                    .telegram
                    .send_message(chat_id, "Usage: /adduser username quota_gb days", None)
                    .await;
            }
            let username = parts[1];
            validate_username(username)?;
            let quota_gb = parts[2]
                .parse::<f64>()
                .map_err(|_| AppError::BadRequest("quota_gb must be numeric".into()))?;
            let days = parts[3]
                .parse::<i64>()
                .map_err(|_| AppError::BadRequest("days must be a positive integer".into()))?;
            if !(0.0..=1_000_000.0).contains(&quota_gb) || !(1..=3650).contains(&days) {
                return Err(AppError::BadRequest("quota or days is outside allowed limits".into()));
            }
            let password = random_token(18);
            let password_hash = hash_password_bounded(password.clone(), state.password_semaphore.clone()).await?;
            let user_id = Uuid::new_v4();
            let masterdnsvpn_port =
                crate::masterdnsvpn::port_for_new_identity(&state.pool, state.config.masterdnsvpn_enabled).await?;
            let mut transaction = state.pool.begin().await?;
            let identity = ServiceIdentity {
                user_id,
                vless_uuid: Uuid::new_v4(),
                subscription_token: random_token(32),
                ws_path: state.config.default_ws_path.clone(),
                masterdnsvpn_key: random_masterdnsvpn_key(),
                masterdnsvpn_port,
                created_at: Utc::now(),
                revoked_at: None,
            };
            let quota = (quota_gb * 1024.0 * 1024.0 * 1024.0) as i64;
            let user=sqlx::query_as::<_,UserRecord>("INSERT INTO users(id,username,password_hash,role,quota_bytes,expires_at,language) VALUES($1,$2,$3,'user',$4,$5,'en') RETURNING *")
                .bind(user_id).bind(username).bind(password_hash).bind(quota).bind(Utc::now()+Duration::days(days)).fetch_one(&mut *transaction).await?;
            sqlx::query(
                "INSERT INTO service_identities(user_id,vless_uuid,subscription_token,ws_path,masterdnsvpn_key,masterdnsvpn_port) VALUES($1,$2,$3,$4,$5,$6)",
            )
            .bind(user_id)
            .bind(identity.vless_uuid)
            .bind(&identity.subscription_token)
            .bind(&identity.ws_path)
            .bind(&identity.masterdnsvpn_key)
            .bind(identity.masterdnsvpn_port)
            .execute(&mut *transaction)
            .await?;
            sqlx::query("INSERT INTO traffic_state(user_id) VALUES($1)")
                .bind(user_id)
                .execute(&mut *transaction)
                .await?;
            if let Err(error) = state.xray.sync_user(&user, &identity).await {
                let compensation = state.xray.delete_user(&user, &identity).await;
                if let Err(compensation_error) = &compensation {
                    tracing::error!(error=%compensation_error.admin_diagnostic(),user_id=%user_id,"upstream client compensation failed");
                }
                if let Err(incident_error) =
                    crate::traffic::record_upstream_drift(&state.pool, user_id, user.enabled, compensation.is_ok())
                        .await
                {
                    tracing::error!(%incident_error,user_id=%user_id,"could not record upstream state drift");
                }
                return Err(error);
            }
            if let Err(error) = transaction.commit().await {
                let compensation = state.xray.delete_user(&user, &identity).await;
                if let Err(compensation_error) = &compensation {
                    tracing::error!(error=%compensation_error.admin_diagnostic(),user_id=%user_id,"upstream client compensation failed");
                }
                if let Err(incident_error) =
                    crate::traffic::record_upstream_drift(&state.pool, user_id, user.enabled, compensation.is_ok())
                        .await
                {
                    tracing::error!(%incident_error,user_id=%user_id,"could not record upstream state drift");
                }
                return Err(AppError::Database(error));
            }
            if let Err(error) = bot_audit(
                state,
                admin.id,
                "user.create.telegram",
                user.id,
                json!({"username":username}),
            )
            .await
            {
                tracing::warn!(%error,"Telegram user created but audit insertion failed");
            }
            state
                .telegram
                .send_message(
                    chat_id,
                    &format!(
                        "<b>{}</b>\n\n{}: <code>{}</code>\n{}: <code>{}</code>\n\n{}",
                        tr(language, "user_created"),
                        tr(language, "username"),
                        escape(username),
                        tr(language, "temporary_password"),
                        escape(&password),
                        tr(language, "share_credentials")
                    ),
                    None,
                )
                .await
        }
        "/resetpass" => {
            let user = find_regular_by_name(state, parts.get(1).copied()).await?;
            let password = random_token(18);
            let hash = hash_password_bounded(password.clone(), state.password_semaphore.clone()).await?;
            crate::auth::update_password_and_revoke_sessions(&state.pool, user.id, hash).await?;
            bot_audit(state, admin.id, "user.password_reset.telegram", user.id, json!({})).await?;
            state
                .telegram
                .send_message(
                    chat_id,
                    &format!(
                        "<b>{}</b>\n\n{}: <code>{}</code>\n{}: <code>{}</code>",
                        tr(language, "password_reset"),
                        tr(language, "username"),
                        escape(&user.username),
                        tr(language, "new_temporary_password"),
                        escape(&password)
                    ),
                    None,
                )
                .await
        }
        "/disable" | "/enable" => {
            let user = find_regular_by_name(state, parts.get(1).copied()).await?;
            let mut transaction = state.pool.begin().await?;
            sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
                .bind(user.id.to_string())
                .execute(&mut *transaction)
                .await?;
            let user = sqlx::query_as::<_, UserRecord>("SELECT * FROM users WHERE id=$1 AND role='user' FOR UPDATE")
                .bind(user.id)
                .fetch_one(&mut *transaction)
                .await?;
            let enabled = parts[0] == "/enable";
            if enabled && (user.is_expired() || user.remaining_bytes() == 0) {
                return Err(AppError::Conflict("user is expired or quota exhausted".into()));
            }
            let identity = subscription::identity_for_user(&state.pool, user.id).await?;
            if let Err(error) = state.xray.set_enabled(&user, &identity, enabled).await {
                let compensation = state.xray.set_enabled(&user, &identity, user.enabled && enabled).await;
                if let Err(compensation_error) = &compensation {
                    tracing::error!(error=%compensation_error.admin_diagnostic(),user_id=%user.id,"upstream enable-state compensation failed");
                }
                if let Err(incident_error) =
                    crate::traffic::record_upstream_drift(&state.pool, user.id, user.enabled, compensation.is_ok())
                        .await
                {
                    tracing::error!(%incident_error,user_id=%user.id,"could not record upstream state drift");
                }
                return Err(error);
            }
            if let Err(error) = sqlx::query("UPDATE users SET enabled=$2 WHERE id=$1")
                .bind(user.id)
                .bind(enabled)
                .execute(&mut *transaction)
                .await
            {
                let compensation = state.xray.set_enabled(&user, &identity, user.enabled && enabled).await;
                if let Err(incident_error) =
                    crate::traffic::record_upstream_drift(&state.pool, user.id, user.enabled, compensation.is_ok())
                        .await
                {
                    tracing::error!(%incident_error,user_id=%user.id,"could not record upstream state drift");
                }
                return Err(AppError::Database(error));
            }
            if let Err(error) = transaction.commit().await {
                let compensation = state.xray.set_enabled(&user, &identity, user.enabled && enabled).await;
                if let Err(incident_error) =
                    crate::traffic::record_upstream_drift(&state.pool, user.id, user.enabled, compensation.is_ok())
                        .await
                {
                    tracing::error!(%incident_error,user_id=%user.id,"could not record upstream state drift");
                }
                return Err(AppError::Database(error));
            }
            if !enabled {
                crate::auth::revoke_user_sessions(&state.pool, user.id).await?;
            }
            bot_audit(
                state,
                admin.id,
                if enabled {
                    "user.enable.telegram"
                } else {
                    "user.disable.telegram"
                },
                user.id,
                json!({}),
            )
            .await?;
            state
                .telegram
                .send_message(
                    chat_id,
                    tr(language, if enabled { "user_enabled" } else { "user_disabled" }),
                    None,
                )
                .await
        }
        "/delete" => {
            let user = find_regular_by_name(state, parts.get(1).copied()).await?;
            let id = Uuid::new_v4();
            sqlx::query("INSERT INTO action_requests(id,action_type,payload,status,requested_by,expires_at) VALUES($1,'delete_user',$2,'proposed',$3,$4)")
                .bind(id).bind(json!({"user_id":user.id})).bind(admin.id).bind(Utc::now()+Duration::minutes(10)).execute(&state.pool).await?;
            state
                .telegram
                .send_message(
                    chat_id,
                    &format!(
                        "<b>{}</b>\n{} <code>{}</code>",
                        tr(language, "delete_user_confirm"),
                        tr(language, "delete_user_warning"),
                        escape(&user.username)
                    ),
                    Some(vec![vec![
                        InlineButton::callback(tr(language, "confirm"), format!("user_delete:{id}"), Some("danger")),
                        InlineButton::callback(tr(language, "cancel"), format!("user_delete_cancel:{id}"), None),
                    ]]),
                )
                .await
        }
        "/health" => {
            let tunnel = crate::tunnel::active(&state.pool).await?;
            state
                .telegram
                .send_message(
                    chat_id,
                    &format!(
                        "<b>{}</b>\n{}: healthy\n{}: <code>{}</code>\n{}: <code>{}</code>\n{}: <code>{}</code>",
                        tr(language, "system_health"),
                        tr(language, "database"),
                        tr(language, "direct"),
                        escape(&state.config.direct_host),
                        tr(language, "upstream"),
                        escape(&state.config.tunnel_upstream_host),
                        tr(language, "quick"),
                        escape(&tunnel.map_or_else(|| "none".into(), |v| v.quick_hostname))
                    ),
                    None,
                )
                .await
        }
        "/checkpoint" => {
            if !state.config.checkpoint_trigger_enabled {
                return Err(AppError::Disabled);
            }
            tokio::fs::write(
                &state.config.checkpoint_trigger_path,
                b"requested-by-admin-in-telegram\n",
            )
            .await
            .map_err(|e| AppError::Internal(format!("checkpoint trigger failed: {e}")))?;
            state
                .telegram
                .send_message(chat_id, tr(language, "checkpoint_requested"), None)
                .await
        }
        _ => Ok(()),
    }
}

async fn bot_audit(state: &AppState, admin: Uuid, action: &str, target: Uuid, details: Value) -> AppResult<()> {
    sqlx::query("INSERT INTO audit_log(actor_user_id,action,target_type,target_id,details) VALUES($1,$2,'user',$3,$4)")
        .bind(admin)
        .bind(action)
        .bind(target.to_string())
        .bind(details)
        .execute(&state.pool)
        .await?;
    Ok(())
}

async fn find_regular_by_name(state: &AppState, username: Option<&str>) -> AppResult<UserRecord> {
    let username = username
        .filter(|v| !v.is_empty())
        .ok_or_else(|| AppError::BadRequest("username is required".into()))?;
    let user = crate::auth::find_user_by_username(&state.pool, username)
        .await?
        .ok_or(AppError::NotFound)?;
    if user.role()? != Role::User {
        return Err(AppError::BadRequest(
            "operation is available only for regular users".into(),
        ));
    }
    Ok(user)
}

async fn handle_user_delete(state: &Arc<AppState>, callback: CallbackQuery) -> AppResult<()> {
    let admin = linked_user(state, callback.from.id)
        .await?
        .ok_or(AppError::Unauthorized)?;
    if admin.role()? != Role::Admin {
        state
            .telegram
            .answer_callback(&callback.id, "Administrator role required")
            .await;
        return Ok(());
    }
    if callback
        .data
        .as_deref()
        .is_some_and(|data| data.starts_with("user_delete_cancel:"))
    {
        let id = callback
            .data
            .as_deref()
            .and_then(|data| data.split_once(':').and_then(|(_, id)| id.parse::<Uuid>().ok()))
            .ok_or_else(|| AppError::BadRequest("invalid deletion id".into()))?;
        let result=sqlx::query("UPDATE action_requests SET status='rejected',approved_by=$2 WHERE id=$1 AND requested_by=$2 AND action_type='delete_user' AND status='proposed' AND expires_at>now()")
            .bind(id).bind(admin.id).execute(&state.pool).await?;
        state
            .telegram
            .answer_callback(
                &callback.id,
                if result.rows_affected() == 1 {
                    "Deletion cancelled"
                } else {
                    "Deletion already processed"
                },
            )
            .await;
        return Ok(());
    }
    let id = callback
        .data
        .clone()
        .and_then(|v| v.split_once(':').and_then(|(_, id)| id.parse::<Uuid>().ok()))
        .ok_or_else(|| AppError::BadRequest("invalid deletion id".into()))?;
    let row=sqlx::query_as::<_,(Value,)>("UPDATE action_requests SET status='executing',approved_by=$2 WHERE id=$1 AND requested_by=$2 AND action_type='delete_user' AND status='proposed' AND expires_at>now() RETURNING payload")
        .bind(id).bind(admin.id).fetch_optional(&state.pool).await?;
    let Some(row) = row else {
        state
            .telegram
            .answer_callback(&callback.id, "Deletion expired or already processed")
            .await;
        return Ok(());
    };
    let outcome: AppResult<(Uuid, String)> = async {
        let user_id = row
            .0
            .get("user_id")
            .and_then(Value::as_str)
            .and_then(|v| v.parse::<Uuid>().ok())
            .ok_or_else(|| AppError::Internal("invalid stored deletion payload".into()))?;
        let mut transaction = state.pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
            .bind(user_id.to_string())
            .execute(&mut *transaction)
            .await?;
        let user = sqlx::query_as::<_, UserRecord>("SELECT * FROM users WHERE id=$1 AND role='user' FOR UPDATE")
            .bind(user_id)
            .fetch_optional(&mut *transaction)
            .await?
            .ok_or(AppError::NotFound)?;
        let identity = subscription::identity_for_user(&state.pool, user_id).await?;
        if let Err(error) = state.xray.delete_user(&user, &identity).await {
            let _ = state.xray.sync_user(&user, &identity).await;
            return Err(error);
        }
        if let Err(error) = sqlx::query("DELETE FROM users WHERE id=$1 AND role='user'")
            .bind(user_id)
            .execute(&mut *transaction)
            .await
        {
            let _ = state.xray.sync_user(&user, &identity).await;
            return Err(AppError::Database(error));
        }
        if let Err(error) = transaction.commit().await {
            let compensation = state.xray.delete_user(&user, &identity).await;
            if let Err(incident_error) =
                crate::traffic::record_upstream_drift(&state.pool, user_id, user.enabled, compensation.is_ok()).await
            {
                tracing::error!(%incident_error,user_id=%user_id,"could not record upstream state drift");
            }
            return Err(AppError::Database(error));
        }
        Ok((user_id, user.username))
    }
    .await;
    match outcome {
        Ok((user_id, username)) => {
            sqlx::query("UPDATE action_requests SET status='done' WHERE id=$1")
                .bind(id)
                .execute(&state.pool)
                .await?;
            bot_audit(
                state,
                admin.id,
                "user.delete.telegram",
                user_id,
                json!({"username":&username}),
            )
            .await?;
            state
                .telegram
                .answer_callback(&callback.id, &format!("{username} deleted"))
                .await;
        }
        Err(error) => {
            sqlx::query("UPDATE action_requests SET status='failed',result=$2 WHERE id=$1")
                .bind(id)
                .bind(json!({"error":error.to_string()}))
                .execute(&state.pool)
                .await?;
            state
                .telegram
                .answer_callback(&callback.id, "Deletion failed; you can review or recreate the request")
                .await;
        }
    }
    Ok(())
}

pub async fn handle_update(state: &Arc<AppState>, update: Update) -> AppResult<()> {
    if let Some(callback) = update.callback_query {
        return handle_callback(state, callback).await;
    }
    let Some(message) = update.message else {
        return Ok(());
    };
    if message.chat.kind != "private" {
        return Ok(());
    }
    let Some(from) = message.from else {
        return Ok(());
    };
    let text = message.text.unwrap_or_default();
    let user = linked_user(state, from.id).await?;
    if text.starts_with("/start") {
        return send_start(state, from.id, user.as_ref()).await;
    }
    let Some(user) = user else {
        return send_unlinked(state, from.id).await;
    };
    let language = user.language.clone();
    if text == "/unlink" {
        return create_unlink_request(state, &user).await;
    }
    if text.starts_with("/language") {
        let requested = text.split_whitespace().nth(1).unwrap_or("en");
        crate::domain::validate_language(requested)?;
        sqlx::query("UPDATE users SET language=$2 WHERE id=$1")
            .bind(user.id)
            .bind(requested)
            .execute(&state.pool)
            .await?;
        return state
            .telegram
            .send_message(
                from.id,
                tr(requested, "language_changed"),
                main_keyboard(requested, user.role()? == Role::Admin),
            )
            .await;
    }
    if text == "/usage" || text == "/status" {
        return send_usage(state, &user).await;
    }
    if text == "/configs" {
        return send_configs(state, &user).await;
    }
    if text == "/help" {
        return send_start(state, from.id, Some(&user)).await;
    }
    if [
        "/users",
        "/adduser",
        "/disable",
        "/enable",
        "/delete",
        "/resetpass",
        "/health",
        "/checkpoint",
    ]
    .iter()
    .any(|command| text == *command || text.starts_with(&format!("{command} ")))
    {
        return handle_admin_command(state, &user, &text).await;
    }
    if text.starts_with("/assistant") || (!text.starts_with('/') && user.role()? == Role::Admin) {
        if user.role()? != Role::Admin {
            return Err(AppError::Forbidden);
        }
        let question = text.strip_prefix("/assistant").unwrap_or(&text).trim();
        if question.is_empty() {
            return state
                .telegram
                .send_message(from.id, tr(&language, "assistant_hint"), None)
                .await;
        }
        let rate_key = format!("ai:{}", user.id);
        state.link_limiter.consume_checked(
            &rate_key,
            20,
            std::time::Duration::from_secs(60),
            std::time::Duration::from_secs(300),
        )?;
        state
            .telegram
            .send_draft(from.id, (rand::random::<u32>() & 0x7fff_ffff).max(1) as i32)
            .await;
        let context = json!({"source":"telegram","direct_host":state.config.direct_host,"tunnel_upstream":state.config.tunnel_upstream_host,"capabilities":"read_only_answer_only"});
        match state.ai.complete(question, &language, context).await {
            Ok(answer) => send_ai_response(&state.telegram, from.id, &answer, None).await?,
            Err(error) => {
                state
                    .telegram
                    .send_message(
                        from.id,
                        &format!("<b>AI Assistant</b>\n{}", escape(&error.public_for_admin())),
                        None,
                    )
                    .await?
            }
        }
        return Ok(());
    }
    state
        .telegram
        .send_message(
            from.id,
            tr(&language, "unknown_command"),
            main_keyboard(&language, user.role()? == Role::Admin),
        )
        .await
}

async fn handle_callback(state: &Arc<AppState>, callback: CallbackQuery) -> AppResult<()> {
    let data = callback.data.clone().unwrap_or_default();
    if matches!(
        data.as_str(),
        "/usage" | "/status" | "/configs" | "/assistant" | "/users"
    ) {
        state.telegram.answer_callback(&callback.id, "Loading").await;
        let user = linked_user(state, callback.from.id)
            .await?
            .ok_or(AppError::Unauthorized)?;
        return match data.as_str() {
            "/usage" | "/status" => send_usage(state, &user).await,
            "/configs" => send_configs(state, &user).await,
            "/users" => handle_admin_command(state, &user, "/users").await,
            _ => {
                state
                    .telegram
                    .send_message(callback.from.id, tr(&user.language, "assistant_hint"), None)
                    .await
            }
        };
    }
    if data.starts_with("user_delete:") || data.starts_with("user_delete_cancel:") {
        return handle_user_delete(state, callback).await;
    }
    if data.starts_with("link_cancel:") || data.starts_with("unlink_cancel:") {
        if let Some((_, nonce)) = data.split_once(':') {
            sqlx::query("UPDATE telegram_link_requests SET consumed_at=now() WHERE nonce_hash=$1 AND telegram_id=$2 AND consumed_at IS NULL")
                .bind(token_hash(nonce)).bind(callback.from.id).execute(&state.pool).await?;
        }
        state.telegram.answer_callback(&callback.id, "Cancelled").await;
        return Ok(());
    }
    let Some((action, nonce)) = data.split_once(':') else {
        state.telegram.answer_callback(&callback.id, "Invalid request").await;
        return Ok(());
    };
    if !matches!(action, "link" | "unlink") || nonce.len() < 32 {
        state.telegram.answer_callback(&callback.id, "Invalid request").await;
        return Ok(());
    }
    let mut transaction = state.pool.begin().await?;
    let request = sqlx::query_as::<_, (Uuid,Uuid,i64,String)>("SELECT id,user_id,telegram_id,action FROM telegram_link_requests WHERE nonce_hash=$1 AND action=$2 AND consumed_at IS NULL AND expires_at>now() FOR UPDATE")
        .bind(token_hash(nonce)).bind(action).fetch_optional(&mut *transaction).await?;
    let Some(request) = request else {
        drop(transaction);
        state
            .telegram
            .answer_callback(&callback.id, "This request has expired")
            .await;
        return Ok(());
    };
    if request.2 != callback.from.id {
        drop(transaction);
        state
            .telegram
            .answer_callback(
                &callback.id,
                "This confirmation belongs to a different Telegram account",
            )
            .await;
        return Ok(());
    }
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(request.2.to_string())
        .execute(&mut *transaction)
        .await?;
    let current = sqlx::query_scalar::<_, Option<i64>>("SELECT telegram_id FROM users WHERE id=$1 FOR UPDATE")
        .bind(request.1)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(AppError::NotFound)?;
    let target_in_use = action == "link"
        && sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM users WHERE telegram_id=$1 AND id<>$2)")
            .bind(request.2)
            .bind(request.1)
            .fetch_one(&mut *transaction)
            .await?;
    let state_changed = if action == "link" {
        current.is_some() || target_in_use
    } else {
        current != Some(request.2)
    };
    if state_changed {
        sqlx::query("UPDATE telegram_link_requests SET consumed_at=now() WHERE user_id=$1 AND consumed_at IS NULL")
            .bind(request.1)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        state
            .telegram
            .answer_callback(&callback.id, "The account linking state changed; create a new request")
            .await;
        return Ok(());
    }
    let changed = if action == "link" {
        sqlx::query("UPDATE users SET telegram_id=$2 WHERE id=$1 AND telegram_id IS NULL")
            .bind(request.1)
            .bind(request.2)
            .execute(&mut *transaction)
            .await?
    } else {
        sqlx::query("UPDATE users SET telegram_id=NULL WHERE id=$1 AND telegram_id=$2")
            .bind(request.1)
            .bind(request.2)
            .execute(&mut *transaction)
            .await?
    };
    if changed.rows_affected() != 1 {
        return Err(AppError::Internal(
            "Telegram linking update was unexpectedly rejected".into(),
        ));
    }
    // Both linking and unlinking revoke every other outstanding request. In
    // particular, an old link nonce must never restore trust after an unlink.
    sqlx::query("UPDATE telegram_link_requests SET consumed_at=now() WHERE user_id=$1 AND consumed_at IS NULL")
        .bind(request.1)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    state
        .telegram
        .answer_callback(
            &callback.id,
            if action == "link" {
                "Telegram linked successfully"
            } else {
                "Telegram unlinked successfully"
            },
        )
        .await;
    Ok(())
}

async fn send_ai_response(
    client: &TelegramClient,
    chat_id: i64,
    text: &str,
    keyboard: Option<Vec<Vec<InlineButton>>>,
) -> AppResult<()> {
    let mut keyboard = keyboard;
    let mut chunks = Vec::new();
    let mut current = String::new();
    for character in text.chars() {
        let encoded = escape(&character.to_string());
        if current.len().saturating_add(encoded.len()) > 3500 && !current.is_empty() {
            chunks.push(std::mem::take(&mut current));
        }
        current.push_str(&encoded);
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    if chunks.is_empty() {
        chunks.push(String::new());
    }
    let last = chunks.len().saturating_sub(1);
    for (index, chunk) in chunks.into_iter().enumerate() {
        let body = if index == 0 {
            format!("<b>AI Assistant</b>\n{chunk}")
        } else {
            chunk
        };
        client
            .send_message(chat_id, &body, if index == last { keyboard.take() } else { None })
            .await?;
    }
    Ok(())
}

async fn linked_user(state: &AppState, telegram_id: i64) -> AppResult<Option<UserRecord>> {
    Ok(
        sqlx::query_as::<_, UserRecord>("SELECT * FROM users WHERE telegram_id=$1 AND enabled=true")
            .bind(telegram_id)
            .fetch_optional(&state.pool)
            .await?,
    )
}

async fn send_start(state: &AppState, telegram_id: i64, user: Option<&UserRecord>) -> AppResult<()> {
    if let Some(user) = user {
        let language = user.language.as_str();
        return state
            .telegram
            .send_message(
                telegram_id,
                &format!(
                    "<b>Mezd Panel</b>\n{} <b>{}</b>",
                    escape(tr(language, "welcome")),
                    escape(&user.username)
                ),
                main_keyboard(language, user.role()? == Role::Admin),
            )
            .await;
    }
    send_unlinked(state, telegram_id).await
}

async fn send_unlinked(state: &AppState, telegram_id: i64) -> AppResult<()> {
    let text = format!("<b>Welcome to Mezd Panel</b>\n\nYour Telegram account is not linked yet.\n\n1. Sign in to the web panel.\n2. Open <b>Telegram Linking</b>.\n3. Enter this numeric ID:\n<code>{telegram_id}</code>\n4. Confirm the request sent here.\n\nYou can also use the copy button below.");
    state
        .telegram
        .send_message(
            telegram_id,
            &text,
            Some(vec![vec![InlineButton::copy(
                "Copy numeric ID",
                telegram_id.to_string(),
            )]]),
        )
        .await
}

async fn send_usage(state: &AppState, user: &UserRecord) -> AppResult<()> {
    let language = user.language.as_str();
    let remaining = if user.quota_bytes == 0 {
        tr(language, "unlimited").to_owned()
    } else {
        format_bytes(user.remaining_bytes())
    };
    let text = format!(
        "<b>{}</b>\n\n{}: <b>{}</b>\n{}: <code>{}</code>\n{}: <code>{}</code>\n{}: <code>{}</code>",
        tr(language, "service_overview"),
        tr(language, "status"),
        tr(language, if user.enabled { "active" } else { "disabled" }),
        tr(language, "used"),
        format_bytes(user.used_bytes),
        tr(language, "remaining"),
        remaining,
        tr(language, "expires"),
        escape(&user.expires_at.to_rfc3339())
    );
    state
        .telegram
        .send_message(
            user.telegram_id.unwrap_or_default(),
            &text,
            main_keyboard(&user.language, user.role()? == Role::Admin),
        )
        .await
}

async fn send_configs(state: &AppState, user: &UserRecord) -> AppResult<()> {
    if user.role()? == Role::Admin {
        return state
            .telegram
            .send_message(
                user.telegram_id.unwrap_or_default(),
                tr(&user.language, "admin_no_config"),
                None,
            )
            .await;
    }
    let identity = subscription::identity_for_user(&state.pool, user.id).await?;
    let configs = subscription::configs(state, user, &identity).await?;
    let language = user.language.as_str();
    let mut text = format!(
        "<b>{}</b>\n\n<b>{}</b>\n<code>{}</code>\n\n<b>{}</b>\n<code>{}</code>",
        tr(language, "your_configs"),
        tr(language, "subscription"),
        escape(&configs.subscription_url),
        tr(language, "direct"),
        escape(&configs.direct.uri)
    );
    if let Some(tunnel) = configs.tunnel {
        text.push_str(&format!(
            "\n\n<b>{}</b>\n<code>{}</code>",
            tr(language, "tunnel"),
            escape(&tunnel.uri)
        ));
    }
    state
        .telegram
        .send_message(user.telegram_id.unwrap_or_default(), &text, None)
        .await
}

fn main_keyboard(language: &str, admin: bool) -> Option<Vec<Vec<InlineButton>>> {
    let rows = if admin {
        vec![vec![
            InlineButton::callback("Users", "/users", Some("primary")),
            InlineButton::callback("AI Assistant", "/assistant", None),
        ]]
    } else {
        vec![vec![
            InlineButton::callback(tr(language, "usage"), "/usage", Some("primary")),
            InlineButton::callback(tr(language, "configs"), "/configs", None),
        ]]
    };
    Some(rows)
}

fn format_bytes(bytes: i64) -> String {
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    if bytes == i64::MAX {
        "Unlimited".into()
    } else {
        format!("{:.2} GiB", bytes as f64 / GIB)
    }
}
pub fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

trait AdminError {
    fn public_for_admin(&self) -> String;
}
impl AdminError for AppError {
    fn public_for_admin(&self) -> String {
        self.admin_diagnostic()
    }
}

fn tr(language: &str, key: &str) -> &'static str {
    match (language, key) {
        ("fa", "link_title") => "تأیید اتصال تلگرام",
        ("fa", "link_body") => "درخواست اتصال برای حساب",
        ("fa", "link_expiry") => "این درخواست ۱۰ دقیقه اعتبار دارد.",
        ("fa", "confirm") => "تأیید",
        ("fa", "cancel") => "انصراف",
        ("fa", "unlink_title") => "تأیید لغو اتصال",
        ("fa", "unlink_body") => "آیا اتصال تلگرام لغو شود؟",
        ("fa", "language_changed") => "زبان به فارسی تغییر کرد.",
        ("fa", "assistant_hint") => "پرسش خود را بعد از /assistant بنویسید.",
        ("fa", "welcome") => "خوش آمدید،",
        ("fa", "usage") => "مصرف من",
        ("fa", "configs") => "کانفیگ‌ها",
        ("fa", "service_overview") => "وضعیت سرویس",
        ("fa", "status") => "وضعیت",
        ("fa", "used") => "مصرف‌شده",
        ("fa", "remaining") => "باقی‌مانده",
        ("fa", "expires") => "انقضا",
        ("fa", "active") => "فعال",
        ("fa", "disabled") => "غیرفعال",
        ("fa", "unlimited") => "نامحدود",
        ("fa", "your_configs") => "کانفیگ‌های شما",
        ("fa", "subscription") => "اشتراک",
        ("fa", "direct") => "مستقیم",
        ("fa", "tunnel") => "تانل",
        ("fa", "admin_no_config") => "حساب ادمین هویت VLESS شخصی ندارد. از بخش Users استفاده کنید.",
        ("fa", "latest_users") => "آخرین کاربران",
        ("fa", "user_created") => "کاربر ساخته شد",
        ("fa", "username") => "نام کاربری",
        ("fa", "temporary_password") => "رمز موقت",
        ("fa", "new_temporary_password") => "رمز موقت جدید",
        ("fa", "share_credentials") => {
            "این اطلاعات را از یک کانال امن به کاربر بدهید. کاربر می‌تواند رمز را تغییر دهد اما نام کاربری را نه."
        }
        ("fa", "password_reset") => "رمز بازنشانی شد",
        ("fa", "user_enabled") => "کاربر فعال شد",
        ("fa", "user_disabled") => "کاربر غیرفعال شد",
        ("fa", "delete_user_confirm") => "کاربر حذف شود؟",
        ("fa", "delete_user_warning") => "این کاربر از 3x-ui و پنل حذف می‌شود و تاریخچه UUID از بین می‌رود:",
        ("fa", "system_health") => "سلامت سیستم",
        ("fa", "database") => "دیتابیس",
        ("fa", "upstream") => "Upstream",
        ("fa", "quick") => "Quick",
        ("fa", "checkpoint_requested") => "چک‌پوینت درخواست شد. تا تکمیل آن از عملیات پرخطر خودداری کنید.",
        ("fa", "unknown_command") => "دستور ناشناخته است. /help را ارسال کنید.",
        (_, "link_title") => "Confirm Telegram linking",
        (_, "link_body") => "A linking request was created for account",
        (_, "link_expiry") => "This request expires in 10 minutes.",
        (_, "confirm") => "Confirm",
        (_, "cancel") => "Cancel",
        (_, "unlink_title") => "Confirm unlinking",
        (_, "unlink_body") => "Do you want to unlink this Telegram account?",
        (_, "language_changed") => "Language changed to English.",
        (_, "assistant_hint") => "Send your question after /assistant.",
        (_, "welcome") => "Welcome,",
        (_, "usage") => "My usage",
        (_, "configs") => "Configurations",
        (_, "service_overview") => "Service overview",
        (_, "status") => "Status",
        (_, "used") => "Used",
        (_, "remaining") => "Remaining",
        (_, "expires") => "Expires",
        (_, "active") => "Active",
        (_, "disabled") => "Disabled",
        (_, "unlimited") => "Unlimited",
        (_, "your_configs") => "Your configurations",
        (_, "subscription") => "Subscription",
        (_, "direct") => "Direct",
        (_, "tunnel") => "Tunnel",
        (_, "admin_no_config") => "The administrator account has no personal VLESS identity. Use Users instead.",
        (_, "latest_users") => "Latest users",
        (_, "user_created") => "User created",
        (_, "username") => "Username",
        (_, "temporary_password") => "Temporary password",
        (_, "new_temporary_password") => "New temporary password",
        (_, "share_credentials") => {
            "Share these manually through a secure channel. The user can change the password but not the username."
        }
        (_, "password_reset") => "Password reset",
        (_, "user_enabled") => "User enabled",
        (_, "user_disabled") => "User disabled",
        (_, "delete_user_confirm") => "Delete user?",
        (_, "delete_user_warning") => {
            "This user will be removed from 3x-ui and the panel, and UUID history will be lost:"
        }
        (_, "system_health") => "System health",
        (_, "database") => "Database",
        (_, "upstream") => "Upstream",
        (_, "quick") => "Quick",
        (_, "checkpoint_requested") => "Checkpoint requested. Avoid risky actions until completion.",
        (_, "unknown_command") => "Unknown command. Send /help.",
        _ => "Mezd Panel",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn html_is_escaped() {
        assert_eq!(escape("<b>&\""), "&lt;b&gt;&amp;&quot;");
    }
    #[test]
    fn telegram_retry_after_is_preserved_for_http_headers() {
        let error = api_failure(
            StatusCode::TOO_MANY_REQUESTS,
            &json!({"ok":false,"parameters":{"retry_after":17}}),
        );
        assert!(matches!(
            error,
            AppError::RateLimited {
                retry_after_seconds: 17
            }
        ));
        let fallback = api_failure(StatusCode::TOO_MANY_REQUESTS, &json!({"ok":false}));
        assert!(matches!(fallback, AppError::RateLimited { retry_after_seconds: 5 }));
    }

    #[test]
    fn callback_fits_telegram_limit() {
        let data = format!("link:{}", random_token(32));
        assert!(data.len() <= 64);
    }
}

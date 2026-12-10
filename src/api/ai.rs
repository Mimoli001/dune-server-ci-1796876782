use super::ApiJson;
use crate::{auth, AppError, AppResult, AppState};
use axum::{extract::State, http::HeaderMap, Json};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

#[derive(Deserialize)]
pub struct ChatRequest {
    pub message: String,
    #[serde(default = "default_language")]
    pub language: String,
    pub conversation_id: Option<Uuid>,
}
fn default_language() -> String {
    "en".into()
}

pub async fn chat(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    ApiJson(request): ApiJson<ChatRequest>,
) -> AppResult<Json<Value>> {
    let actor = auth::authenticate(&state, &headers).await?;
    auth::require_admin(&actor)?;
    auth::require_csrf(&state, &headers, &actor)?;
    crate::domain::validate_language(&request.language)?;
    let message = request.message.trim();
    crate::ai::validate_assistant_message(message)?;
    if message.is_empty() || message.chars().count() > 8000 {
        return Err(AppError::BadRequest("message must contain 1-8000 characters".into()));
    }
    let rate_key = format!("ai:{}", actor.user.id);
    state.link_limiter.consume_checked(
        &rate_key,
        20,
        std::time::Duration::from_secs(60),
        std::time::Duration::from_secs(300),
    )?;

    // A new conversation and its first message are one unit of work. The
    // provider call remains outside the transaction, while no empty conversation
    // or partially written history can be left by a database failure.
    let mut transaction = state.pool.begin().await?;
    let conversation_id = match request.conversation_id {
        Some(id) => {
            let existing = sqlx::query_scalar::<_, Uuid>(
                "SELECT id FROM ai_conversations WHERE id=$1 AND admin_user_id=$2 FOR UPDATE",
            )
            .bind(id)
            .bind(actor.user.id)
            .fetch_optional(&mut *transaction)
            .await?;
            existing.ok_or(AppError::NotFound)?
        }
        None => {
            let id = Uuid::new_v4();
            sqlx::query("INSERT INTO ai_conversations(id,admin_user_id,language) VALUES($1,$2,$3)")
                .bind(id)
                .bind(actor.user.id)
                .bind(&request.language)
                .execute(&mut *transaction)
                .await?;
            id
        }
    };
    let history = sqlx::query_as::<_, (String, String)>(
        "SELECT role,content FROM ai_messages WHERE conversation_id=$1 AND role='admin' ORDER BY created_at DESC LIMIT 6",
    )
    .bind(conversation_id)
    .fetch_all(&mut *transaction)
    .await?;
    let history = history
        .into_iter()
        .rev()
        .filter_map(|(role, content)| {
            crate::ai::validate_assistant_message(&content)
                .ok()
                .map(|_| json!({"role":role,"content":content.chars().take(1500).collect::<String>()}))
        })
        .collect::<Vec<_>>();
    sqlx::query("INSERT INTO ai_messages(id,conversation_id,role,content) VALUES($1,$2,'admin',$3)")
        .bind(Uuid::new_v4())
        .bind(conversation_id)
        .bind(message)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    let active_tunnel = crate::tunnel::active(&state.pool).await?;
    let context = json!({
        "direct_host":state.config.direct_host,
        "tunnel_upstream":state.config.tunnel_upstream_host,
        "active_tunnel":active_tunnel,
        "history":history,
        "capabilities":"read_only_answer_only"
    });
    let answer = state.ai.complete(message, &request.language, context).await?;
    sqlx::query("INSERT INTO ai_messages(id,conversation_id,role,content) VALUES($1,$2,'assistant',$3)")
        .bind(Uuid::new_v4())
        .bind(conversation_id)
        .bind(&answer)
        .execute(&state.pool)
        .await?;
    Ok(Json(json!({"conversation_id":conversation_id,"message":answer})))
}

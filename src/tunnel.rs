use crate::{domain::TunnelEndpoint, security::constant_time_eq, AppError, AppResult, AppState};
use chrono::Utc;
use secrecy::ExposeSecret;
use serde::Deserialize;
use sqlx::PgPool;
use std::time::Duration;
use uuid::Uuid;

#[derive(Debug, Deserialize)]
pub struct TunnelIngestRequest {
    pub quick_hostname: String,
    pub action_run_id: Option<String>,
}

pub fn authorize_ingest(state: &AppState, authorization: Option<&str>) -> AppResult<()> {
    let supplied = authorization
        .and_then(|value| value.strip_prefix("Bearer "))
        .ok_or(AppError::Unauthorized)?;
    if constant_time_eq(supplied, state.config.tunnel_ingest_secret.expose_secret()) {
        Ok(())
    } else {
        Err(AppError::Unauthorized)
    }
}

pub fn validate_quick_hostname(hostname: &str) -> AppResult<String> {
    let normalized = hostname.trim().trim_end_matches('.').to_ascii_lowercase();
    let valid = normalized.len() <= 253
        && normalized.ends_with(".trycloudflare.com")
        && normalized.split('.').count() == 3
        && normalized.split('.').next().is_some_and(|label| {
            !label.is_empty() && label.len() <= 63 && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        });
    if valid {
        Ok(normalized)
    } else {
        Err(AppError::BadRequest(
            "quick_hostname must be a valid trycloudflare.com hostname".into(),
        ))
    }
}

pub async fn probe(hostname: &str, http: &reqwest::Client) -> AppResult<()> {
    let response = http
        .get(format!("https://{hostname}/.well-known/mezd-tunnel-health"))
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|error| AppError::Upstream(format!("quick tunnel health check failed: {error}")))?;
    if response.status() != reqwest::StatusCode::OK {
        return Err(AppError::Upstream(format!(
            "quick tunnel health endpoint returned HTTP {}",
            response.status()
        )));
    }
    let body = response
        .text()
        .await
        .map_err(|_| AppError::Upstream("quick tunnel health response could not be read".into()))?;
    if body.trim() != "mezd-tunnel-upstream-ok" {
        return Err(AppError::Upstream(
            "quick tunnel returned an unexpected health body".into(),
        ));
    }
    Ok(())
}

pub async fn ingest(state: &AppState, request: TunnelIngestRequest) -> AppResult<TunnelEndpoint> {
    let hostname = validate_quick_hostname(&request.quick_hostname)?;
    if let Some(existing) = sqlx::query_as::<_, TunnelEndpoint>(
        "SELECT * FROM tunnel_endpoints WHERE quick_hostname=$1 AND status='active'",
    )
    .bind(&hostname)
    .fetch_optional(&state.pool)
    .await?
    {
        probe(&hostname, &state.http).await?;
        let existing = sqlx::query_as::<_, TunnelEndpoint>(
            "UPDATE tunnel_endpoints SET last_healthcheck_at=now() WHERE id=$1 RETURNING *",
        )
        .bind(existing.id)
        .fetch_one(&state.pool)
        .await?;
        return Ok(existing);
    }
    // Probe before changing any existing active endpoint. A failed replacement never
    // removes the currently advertised working endpoint.
    probe(&hostname, &state.http).await?;
    let id = Uuid::new_v4();
    let endpoint = sqlx::query_as::<_, TunnelEndpoint>(
        "INSERT INTO tunnel_endpoints (id,quick_hostname,upstream_hostname,action_run_id,status) VALUES ($1,$2,$3,$4,'probing') ON CONFLICT (quick_hostname) DO UPDATE SET action_run_id=EXCLUDED.action_run_id,status='probing',retired_at=NULL RETURNING *"
    ).bind(id).bind(&hostname).bind(&state.config.tunnel_upstream_host).bind(request.action_run_id)
        .fetch_one(&state.pool).await?;
    let mut transaction = state.pool.begin().await?;
    sqlx::query("UPDATE tunnel_endpoints SET status='retired',retired_at=now() WHERE status='active' AND id<>$1")
        .bind(endpoint.id)
        .execute(&mut *transaction)
        .await?;
    let active = sqlx::query_as::<_, TunnelEndpoint>(
        "UPDATE tunnel_endpoints SET status='active',activated_at=now(),last_healthcheck_at=now(),retired_at=NULL WHERE id=$1 RETURNING *"
    ).bind(endpoint.id).fetch_one(&mut *transaction).await?;
    transaction.commit().await?;
    if let Err(error) = crate::notifications::queue_admins(
        state,
        "tunnel.active",
        serde_json::json!({"hostname":active.quick_hostname,"upstream":active.upstream_hostname}),
    )
    .await
    {
        tracing::warn!(%error,"tunnel activated but notification could not be queued");
    }
    Ok(active)
}

pub async fn active(pool: &PgPool) -> AppResult<Option<TunnelEndpoint>> {
    Ok(sqlx::query_as::<_, TunnelEndpoint>(
        "SELECT * FROM tunnel_endpoints WHERE status='active' ORDER BY activated_at DESC LIMIT 1",
    )
    .fetch_optional(pool)
    .await?)
}

pub async fn list(pool: &PgPool) -> AppResult<Vec<TunnelEndpoint>> {
    Ok(
        sqlx::query_as::<_, TunnelEndpoint>("SELECT * FROM tunnel_endpoints ORDER BY created_at DESC LIMIT 100")
            .fetch_all(pool)
            .await?,
    )
}

pub async fn retire(pool: &PgPool, id: Uuid) -> AppResult<()> {
    sqlx::query("UPDATE tunnel_endpoints SET status='retired',retired_at=$2 WHERE id=$1 AND status<>'retired'")
        .bind(id)
        .bind(Utc::now())
        .execute(pool)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_only_quick_cloudflare_hosts() {
        assert!(validate_quick_hostname("Some-Host.trycloudflare.com").is_ok());
        assert!(validate_quick_hostname("go.mezd.ir").is_err());
        assert!(validate_quick_hostname("evil.trycloudflare.com.example.org").is_err());
        assert!(validate_quick_hostname("127.0.0.1").is_err());
    }
}

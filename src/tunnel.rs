use crate::{domain::TunnelEndpoint, security::constant_time_eq, AppError, AppResult, AppState};
use chrono::Utc;
use secrecy::ExposeSecret;
use serde::Deserialize;
use sqlx::PgPool;
use std::time::Duration;
use uuid::Uuid;

const HEALTH_BODY_LIMIT: usize = 128;
const HEALTH_BODY: &str = "mezd-tunnel-upstream-ok";
const WEBSOCKET_KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";
const WEBSOCKET_ACCEPT: &str = "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=";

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
            !label.is_empty()
                && label.len() <= 63
                && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && label.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric())
                && label.bytes().last().is_some_and(|b| b.is_ascii_alphanumeric())
        });
    if valid {
        Ok(normalized)
    } else {
        Err(AppError::BadRequest(
            "quick_hostname must be a valid trycloudflare.com hostname".into(),
        ))
    }
}

/// Prove both the authenticated health endpoint and an actual WebSocket
/// upgrade on the candidate hostname and configured VLESS path. TLS and HTTP
/// Host/SNI are derived from the candidate URL; no upstream attestation is
/// inferred beyond the responses observed through the candidate connection.
pub async fn probe(hostname: &str, ws_path: &str, http: &reqwest::Client) -> AppResult<()> {
    probe_health(hostname, http).await?;
    probe_websocket_path(hostname, ws_path, http).await
}

async fn probe_health(hostname: &str, http: &reqwest::Client) -> AppResult<()> {
    let mut response = http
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
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| AppError::Upstream("quick tunnel health response could not be read".into()))?
    {
        if body.len().saturating_add(chunk.len()) > HEALTH_BODY_LIMIT {
            return Err(AppError::Upstream("quick tunnel health response was too large".into()));
        }
        body.extend_from_slice(&chunk);
    }
    let body =
        String::from_utf8(body).map_err(|_| AppError::Upstream("quick tunnel health response was not UTF-8".into()))?;
    if body.trim() != HEALTH_BODY {
        return Err(AppError::Upstream(
            "quick tunnel returned an unexpected health body".into(),
        ));
    }
    Ok(())
}

async fn probe_websocket_path(hostname: &str, ws_path: &str, http: &reqwest::Client) -> AppResult<()> {
    if !ws_path.starts_with('/') || ws_path.contains(['?', '#', ' ', '\r', '\n']) {
        return Err(AppError::Internal("invalid configured VLESS WebSocket path".into()));
    }
    websocket_upgrade(format!("https://{hostname}{ws_path}"), http).await
}

async fn websocket_upgrade(url: String, http: &reqwest::Client) -> AppResult<()> {
    let response = http
        .get(url)
        .header(reqwest::header::CONNECTION, "Upgrade")
        .header(reqwest::header::UPGRADE, "websocket")
        .header("sec-websocket-key", WEBSOCKET_KEY)
        .header("sec-websocket-version", "13")
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|error| AppError::Upstream(format!("quick tunnel WebSocket health check failed: {error}")))?;
    let valid_upgrade = response
        .headers()
        .get(reqwest::header::UPGRADE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.eq_ignore_ascii_case("websocket"));
    let valid_accept = response
        .headers()
        .get("sec-websocket-accept")
        .and_then(|value| value.to_str().ok())
        == Some(WEBSOCKET_ACCEPT);
    if response.status() != reqwest::StatusCode::SWITCHING_PROTOCOLS || !valid_upgrade || !valid_accept {
        return Err(AppError::Upstream(format!(
            "quick tunnel VLESS WebSocket path did not complete a valid upgrade (HTTP {})",
            response.status()
        )));
    }
    Ok(())
}

pub async fn ingest(state: &AppState, request: TunnelIngestRequest) -> AppResult<TunnelEndpoint> {
    let hostname = validate_quick_hostname(&request.quick_hostname)?;
    if request.action_run_id.as_ref().is_some_and(|id| id.len() > 128) {
        return Err(AppError::BadRequest("action_run_id is too long".into()));
    }
    if let Some(existing) =
        sqlx::query_as::<_, TunnelEndpoint>("SELECT * FROM tunnel_endpoints WHERE quick_hostname=$1")
            .bind(&hostname)
            .fetch_optional(&state.pool)
            .await?
    {
        match existing.status.as_str() {
            "active" => {
                probe(&hostname, &state.config.default_ws_path, &state.http).await?;
                return sqlx::query_as::<_, TunnelEndpoint>(
                    "UPDATE tunnel_endpoints SET last_healthcheck_at=now() WHERE id=$1 AND generation=$2 AND status='active' RETURNING *",
                )
                .bind(existing.id)
                .bind(existing.generation)
                .fetch_optional(&state.pool)
                .await?
                .ok_or_else(|| {
                    AppError::Conflict("the active Quick Tunnel changed during its health check".into())
                });
            }
            // A hostname whose only probe failed (for example while Xray was
            // briefly unavailable) was never advertised, so the supervisor's
            // retry of the same cloudflared instance may probe it again.
            // Generation fencing in activate_probed still prevents a
            // superseded candidate from replacing a newer active tunnel, and
            // retired hostnames remain terminal below.
            "failed" => {
                let candidate = requeue_failed(&state.pool, existing.id).await?;
                if let Err(error) = probe(&hostname, &state.config.default_ws_path, &state.http).await {
                    sqlx::query("UPDATE tunnel_endpoints SET status='failed' WHERE id=$1 AND status='probing'")
                        .bind(candidate.id)
                        .execute(&state.pool)
                        .await?;
                    return Err(error);
                }
                return activate_probed(state, &candidate).await;
            }
            "probing" => {
                return Err(AppError::Conflict("this Quick hostname is already being probed".into()));
            }
            _ => {
                return Err(AppError::Conflict(
                    "a retired Quick hostname cannot be reactivated".into(),
                ));
            }
        }
    }

    // Allocate the generation before probing. If this probe completes late, the
    // activation transaction can prove that a newer request superseded it.
    let candidate = sqlx::query_as::<_, TunnelEndpoint>(
        "INSERT INTO tunnel_endpoints (id,quick_hostname,upstream_hostname,action_run_id,status) VALUES ($1,$2,$3,$4,'probing') ON CONFLICT (quick_hostname) DO NOTHING RETURNING *",
    )
    .bind(Uuid::new_v4())
    .bind(&hostname)
    .bind(&state.config.tunnel_upstream_host)
    .bind(request.action_run_id)
    .fetch_optional(&state.pool)
    .await?;
    let Some(candidate) = candidate else {
        return Err(AppError::Conflict(
            "this Quick hostname was already processed; generate a new hostname".into(),
        ));
    };
    if let Err(error) = probe(&hostname, &state.config.default_ws_path, &state.http).await {
        sqlx::query("UPDATE tunnel_endpoints SET status='failed' WHERE id=$1 AND status='probing'")
            .bind(candidate.id)
            .execute(&state.pool)
            .await?;
        return Err(error);
    }

    activate_probed(state, &candidate).await
}

/// Move a never-activated candidate whose probe failed back to `probing` for
/// one retry. The compare-and-swap on status makes concurrent retries safe,
/// and retired/active endpoints are rejected. Public for the PostgreSQL
/// integration suite, like [`activate_probed`].
pub async fn requeue_failed(pool: &PgPool, id: Uuid) -> AppResult<TunnelEndpoint> {
    sqlx::query_as::<_, TunnelEndpoint>(
        "UPDATE tunnel_endpoints SET status='probing' WHERE id=$1 AND status='failed' RETURNING *",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| AppError::Conflict("only a failed Quick Tunnel candidate can be re-probed".into()))
}

/// Activate a candidate only after its real health probe has succeeded. This
/// storage operation is public so delayed-probe generation fencing can be
/// exercised by the PostgreSQL integration suite without external DNS.
pub async fn activate_probed(state: &AppState, candidate: &TunnelEndpoint) -> AppResult<TunnelEndpoint> {
    let mut transaction = state.pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('mezd_tunnel_activation'))")
        .execute(&mut *transaction)
        .await?;
    // Only an actual newer activation fences this candidate. Failed or
    // abandoned probes must not suppress an earlier healthy candidate.
    let superseded = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM tunnel_endpoints WHERE generation>$1 AND activated_at IS NOT NULL)",
    )
    .bind(candidate.generation)
    .fetch_one(&mut *transaction)
    .await?;
    if superseded {
        sqlx::query("UPDATE tunnel_endpoints SET status='failed' WHERE id=$1 AND status='probing'")
            .bind(candidate.id)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        return Err(AppError::Conflict(
            "this Quick Tunnel was superseded by a newer ingestion request".into(),
        ));
    }
    // Probe before changing the active endpoint. A failed replacement never
    // removes the currently advertised working endpoint.
    sqlx::query("UPDATE tunnel_endpoints SET status='retired',retired_at=now() WHERE status='active' AND id<>$1")
        .bind(candidate.id)
        .execute(&mut *transaction)
        .await?;
    let active = sqlx::query_as::<_, TunnelEndpoint>(
        "UPDATE tunnel_endpoints SET status='active',activated_at=now(),last_healthcheck_at=now(),retired_at=NULL WHERE id=$1 AND status='probing' RETURNING *",
    )
    .bind(candidate.id)
    .fetch_one(&mut *transaction)
    .await?;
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

/// Apply a successful probe only if the exact activation is still current.
/// Incident resolution is scoped to that endpoint, never to a newer hostname.
pub async fn record_probe_success(pool: &PgPool, endpoint: &TunnelEndpoint) -> AppResult<bool> {
    let mut transaction = pool.begin().await?;
    let updated = sqlx::query(
        "UPDATE tunnel_endpoints SET last_healthcheck_at=now() WHERE id=$1 AND generation=$2 AND status='active' AND activated_at IS NOT DISTINCT FROM $3",
    )
    .bind(endpoint.id)
    .bind(endpoint.generation)
    .bind(endpoint.activated_at)
    .execute(&mut *transaction)
    .await?;
    if updated.rows_affected() == 1 {
        sqlx::query("UPDATE incidents SET status='resolved',resolved_at=now() WHERE kind='quick_tunnel_unhealthy' AND status<>'resolved' AND sanitized_context->>'endpoint_id'=$1")
            .bind(endpoint.id.to_string())
            .execute(&mut *transaction)
            .await?;
    }
    transaction.commit().await?;
    Ok(updated.rows_affected() == 1)
}

/// Record an unhealthy result only while the probed activation is still active.
pub async fn record_probe_failure(state: &AppState, endpoint: &TunnelEndpoint) -> AppResult<bool> {
    let mut transaction = state.pool.begin().await?;
    let current = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM tunnel_endpoints WHERE id=$1 AND generation=$2 AND status='active' AND activated_at IS NOT DISTINCT FROM $3)",
    )
    .bind(endpoint.id)
    .bind(endpoint.generation)
    .bind(endpoint.activated_at)
    .fetch_one(&mut *transaction)
    .await?;
    if current {
        sqlx::query("INSERT INTO incidents(id,kind,severity,status,sanitized_context) SELECT $1,'quick_tunnel_unhealthy','critical','open',$2 WHERE NOT EXISTS(SELECT 1 FROM incidents WHERE kind='quick_tunnel_unhealthy' AND status<>'resolved' AND sanitized_context->>'endpoint_id'=$3)")
            .bind(Uuid::new_v4())
            .bind(serde_json::json!({"endpoint_id":endpoint.id,"generation":endpoint.generation,"hostname":endpoint.quick_hostname,"upstream":endpoint.upstream_hostname,"time":Utc::now()}))
            .bind(endpoint.id.to_string())
            .execute(&mut *transaction)
            .await?;
    }
    transaction.commit().await?;
    Ok(current)
}

/// Retire only the exact activation that failed; an old in-flight probe cannot
/// retire a newer activation, including a newer generation with the same UUID.
pub async fn retire(pool: &PgPool, endpoint: &TunnelEndpoint) -> AppResult<bool> {
    let result = sqlx::query(
        "UPDATE tunnel_endpoints SET status='retired',retired_at=$4 WHERE id=$1 AND generation=$2 AND status='active' AND activated_at IS NOT DISTINCT FROM $3",
    )
    .bind(endpoint.id)
    .bind(endpoint.generation)
    .bind(endpoint.activated_at)
    .bind(Utc::now())
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn candidate_websocket_requires_a_real_valid_upgrade() {
        use wiremock::{
            matchers::{header, method, path},
            Mock, MockServer, ResponseTemplate,
        };
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/ws"))
            .and(header("upgrade", "websocket"))
            .and(header("sec-websocket-key", WEBSOCKET_KEY))
            .and(header("sec-websocket-version", "13"))
            .respond_with(
                ResponseTemplate::new(101)
                    .insert_header("upgrade", "websocket")
                    .insert_header("sec-websocket-accept", WEBSOCKET_ACCEPT),
            )
            .expect(1)
            .mount(&server)
            .await;
        let client = reqwest::Client::new();
        websocket_upgrade(format!("{}/ws", server.uri()), &client)
            .await
            .unwrap();

        let rejected = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/ws"))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&rejected)
            .await;
        assert!(websocket_upgrade(format!("{}/ws", rejected.uri()), &client)
            .await
            .is_err());
    }

    #[test]
    fn validates_only_quick_cloudflare_hosts() {
        assert!(validate_quick_hostname("Some-Host.trycloudflare.com").is_ok());
        assert!(validate_quick_hostname("go.mezd.ir").is_err());
        assert!(validate_quick_hostname("evil.trycloudflare.com.example.org").is_err());
        assert!(validate_quick_hostname("127.0.0.1").is_err());
        assert!(validate_quick_hostname("-invalid.trycloudflare.com").is_err());
        assert!(validate_quick_hostname("invalid-.trycloudflare.com").is_err());
    }
}

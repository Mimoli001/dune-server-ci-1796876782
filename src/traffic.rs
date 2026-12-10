use crate::{
    domain::{ServiceIdentity, TrafficSample, UserRecord},
    xray::{protocol_client_email, ProxyProtocol, XrayTraffic},
    AppResult, AppState,
};
use futures::{stream, StreamExt};
use regex::Regex;
use sqlx::PgPool;
use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{Arc, LazyLock},
};

pub async fn sync_all(state: &Arc<AppState>) -> AppResult<()> {
    sync_counters(state).await?;
    enforce_limits(state).await
}

pub async fn sync_counters(state: &Arc<AppState>) -> AppResult<()> {
    let users = sqlx::query_as::<_, UserRecord>("SELECT u.* FROM users u JOIN service_identities s ON s.user_id=u.id WHERE u.role='user' AND s.revoked_at IS NULL").fetch_all(&state.pool).await?;
    let identities = sqlx::query_as::<_, ServiceIdentity>("SELECT * FROM service_identities WHERE revoked_at IS NULL")
        .fetch_all(&state.pool)
        .await?
        .into_iter()
        .map(|identity| (identity.user_id, identity))
        .collect::<HashMap<_, _>>();
    stream::iter(
        users
            .into_iter()
            .filter_map(|user| identities.get(&user.id).cloned().map(|identity| (user, identity))),
    )
    .map(|(user, identity)| {
        let state = state.clone();
        async move {
            if let Err(error) = sync_one(&state, &user, &identity).await {
                tracing::warn!(user_id=%user.id, error=%error, "traffic synchronization failed");
            }
        }
    })
    .buffer_unordered(8)
    .collect::<Vec<_>>()
    .await;
    Ok(())
}

async fn sync_one(state: &AppState, user: &UserRecord, identity: &ServiceIdentity) -> AppResult<()> {
    let mut transaction = state.pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(user.id.to_string())
        .execute(&mut *transaction)
        .await?;
    // Quota, usage and enabled state may have changed while this request waited
    // for the per-user lock. Never calculate warnings from the stale snapshot.
    let user = sqlx::query_as::<_, UserRecord>("SELECT * FROM users WHERE id=$1 FOR UPDATE")
        .bind(user.id)
        .fetch_one(&mut *transaction)
        .await?;
    let current = state.xray.traffic_by_protocol(identity).await?;
    let previous = sqlx::query_as::<_, (String, i64, i64, bool)>(
        "SELECT protocol,xray_up,xray_down,initialized FROM protocol_traffic_state WHERE user_id=$1 FOR UPDATE",
    )
    .bind(user.id)
    .fetch_all(&mut *transaction)
    .await?
    .into_iter()
    .map(|(protocol, up, down, initialized)| (protocol, (up, down, initialized)))
    .collect::<HashMap<_, _>>();
    let mut delta_up = 0_i64;
    let mut delta_down = 0_i64;
    let mut aggregate_up = 0_i64;
    let mut aggregate_down = 0_i64;
    for counters in &current {
        let protocol = counters.protocol.as_str();
        let (up, down) = deltas(
            previous.get(protocol).copied(),
            XrayTraffic {
                up: counters.up,
                down: counters.down,
            },
        );
        delta_up = delta_up.saturating_add(up);
        delta_down = delta_down.saturating_add(down);
        aggregate_up = aggregate_up.saturating_add(counters.up);
        aggregate_down = aggregate_down.saturating_add(counters.down);
        sqlx::query(
            "INSERT INTO protocol_traffic_state(user_id,protocol,xray_up,xray_down,initialized) VALUES($1,$2,$3,$4,true) ON CONFLICT(user_id,protocol) DO UPDATE SET xray_up=$3,xray_down=$4,initialized=true",
        )
        .bind(user.id)
        .bind(protocol)
        .bind(counters.up)
        .bind(counters.down)
        .execute(&mut *transaction)
        .await?;
    }
    sqlx::query(
        "INSERT INTO traffic_state (user_id,xray_up,xray_down,initialized,last_sync_at,last_error,accounted_up,accounted_down) VALUES ($1,$2,$3,true,now(),NULL,$4,$5) ON CONFLICT(user_id) DO UPDATE SET xray_up=$2,xray_down=$3,initialized=true,last_sync_at=now(),last_error=NULL,accounted_up=traffic_state.accounted_up+$4,accounted_down=traffic_state.accounted_down+$5"
    ).bind(user.id).bind(aggregate_up).bind(aggregate_down).bind(delta_up).bind(delta_down).execute(&mut *transaction).await?;
    if delta_up > 0 || delta_down > 0 {
        sqlx::query("UPDATE users SET used_bytes=used_bytes+$2 WHERE id=$1")
            .bind(user.id)
            .bind(delta_up.saturating_add(delta_down))
            .execute(&mut *transaction)
            .await?;
        sqlx::query(
            "INSERT INTO traffic_samples (user_id,bucket,upload_bytes,download_bytes) VALUES ($1,date_trunc('hour',now()),$2,$3) ON CONFLICT(user_id,bucket) DO UPDATE SET upload_bytes=traffic_samples.upload_bytes+$2,download_bytes=traffic_samples.download_bytes+$3"
        ).bind(user.id).bind(delta_up).bind(delta_down).execute(&mut *transaction).await?;
    }
    transaction.commit().await?;
    if user.quota_bytes > 0 {
        let new_used = user.used_bytes.saturating_add(delta_up).saturating_add(delta_down);
        for threshold in [80_i64, 90] {
            let before = user.used_bytes.saturating_mul(100) / user.quota_bytes;
            let after = new_used.saturating_mul(100) / user.quota_bytes;
            if before < threshold && after >= threshold {
                let payload = serde_json::json!({"username":user.username,"percent":threshold});
                crate::notifications::queue_user_once(state, user.id, "user.quota", payload.clone()).await?;
                crate::notifications::queue_admins(state, "user.quota", payload).await?;
            }
        }
    }
    Ok(())
}

fn deltas(previous: Option<(i64, i64, bool)>, current: XrayTraffic) -> (i64, i64) {
    match previous {
        Some((up, down, true)) => (
            if current.up >= up { current.up - up } else { current.up },
            if current.down >= down {
                current.down - down
            } else {
                current.down
            },
        ),
        _ => (current.up.max(0), current.down.max(0)),
    }
}

pub async fn enforce_limits(state: &AppState) -> AppResult<()> {
    let users = sqlx::query_as::<_, UserRecord>("SELECT * FROM users WHERE enabled=true AND role='user' AND (expires_at<=now() OR (quota_bytes>0 AND used_bytes>=quota_bytes))").fetch_all(&state.pool).await?;
    for user in users {
        if let Err(error) = disable_for_limit(state, &user).await {
            tracing::warn!(user_id=%user.id,%error,"could not enforce user limit; retrying next cycle");
        }
    }
    let expiring = sqlx::query_as::<_, UserRecord>("SELECT * FROM users WHERE enabled=true AND role='user' AND expires_at>now() AND expires_at<=now()+interval '24 hours'").fetch_all(&state.pool).await?;
    for user in expiring {
        let payload = serde_json::json!({"username":user.username,"expires_at":user.expires_at});
        crate::notifications::queue_user_once(state, user.id, "user.expiry", payload.clone()).await?;
        crate::notifications::queue_admins_once(state, "user.expiry", payload).await?;
    }
    Ok(())
}

async fn disable_for_limit(state: &AppState, user: &UserRecord) -> AppResult<()> {
    let mut transaction = state.pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(user.id.to_string())
        .execute(&mut *transaction)
        .await?;
    let user = sqlx::query_as::<_, UserRecord>("SELECT * FROM users WHERE id=$1 AND role='user' FOR UPDATE")
        .bind(user.id)
        .fetch_one(&mut *transaction)
        .await?;
    if !user.enabled || (!user.is_expired() && (user.quota_bytes == 0 || user.used_bytes < user.quota_bytes)) {
        return Ok(());
    }
    let identity = crate::subscription::identity_for_user(&state.pool, user.id).await?;
    if let Err(error) = state.xray.set_enabled(&user, &identity, false).await {
        // Disabling is fail-closed: retry the safe state rather than restoring
        // the previously enabled client after an ambiguous upstream response.
        let compensation = state.xray.set_enabled(&user, &identity, false).await;
        let compensation_succeeded = compensation.is_ok();
        if let Err(compensation_error) = &compensation {
            tracing::error!(error=%compensation_error.admin_diagnostic(),user_id=%user.id,"upstream limit-disable compensation failed");
        }
        if let Err(incident_error) =
            record_upstream_drift(&state.pool, user.id, user.enabled, compensation_succeeded).await
        {
            tracing::error!(%incident_error,user_id=%user.id,"could not record upstream state drift");
        }
        return Err(error);
    }
    sqlx::query("UPDATE users SET enabled=false WHERE id=$1")
        .bind(user.id)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    crate::auth::revoke_user_sessions(&state.pool, user.id).await?;
    audit(
        state,
        user.id,
        "service.limit_enforced",
        serde_json::json!({"reason":if user.is_expired(){"expired"}else{"quota_exhausted"}}),
    )
    .await?;
    let payload = serde_json::json!({"username":user.username});
    crate::notifications::queue_user_once(state, user.id, "user.disabled", payload.clone()).await?;
    crate::notifications::queue_admins(state, "user.disabled", payload).await
}

pub async fn samples(pool: &PgPool, user_id: uuid::Uuid, days: i32) -> AppResult<Vec<TrafficSample>> {
    Ok(sqlx::query_as::<_, TrafficSample>(
        "SELECT date_trunc('day',bucket) AS bucket,sum(upload_bytes)::bigint AS upload_bytes,sum(download_bytes)::bigint AS download_bytes FROM traffic_samples WHERE user_id=$1 AND bucket>=now()-($2||' days')::interval GROUP BY 1 ORDER BY 1"
    ).bind(user_id).bind(days.clamp(1, 90)).fetch_all(pool).await?)
}

pub async fn domain_usage(
    pool: &PgPool,
    user_id: uuid::Uuid,
    days: i32,
    limit: i64,
) -> AppResult<Vec<crate::domain::DomainUsage>> {
    Ok(sqlx::query_as::<_, crate::domain::DomainUsage>(
        "SELECT d.domain,s.rank,s.category,sum(d.connections)::bigint AS connections,sum(d.observed_bytes)::bigint AS observed_bytes FROM domain_usage_hourly d JOIN top_sites s ON s.domain=d.domain WHERE d.user_id=$1 AND d.bucket>=now()-($2||' days')::interval GROUP BY d.domain,s.rank,s.category ORDER BY connections DESC,d.domain LIMIT $3"
    ).bind(user_id).bind(days.clamp(1,90)).bind(limit.clamp(1,100)).fetch_all(pool).await?)
}

pub async fn record_domain_event(pool: &PgPool, user_id: uuid::Uuid, domain: &str) -> AppResult<bool> {
    let Some(domain) = normalize_domain(domain) else {
        return Ok(false);
    };
    let result = sqlx::query(
        "INSERT INTO domain_usage_hourly (user_id,bucket,domain,connections,observed_bytes) SELECT $1,date_trunc('hour',now()),$2,1,NULL WHERE EXISTS (SELECT 1 FROM top_sites WHERE domain=$2 AND enabled=true) AND EXISTS(SELECT 1 FROM users WHERE id=$1) ON CONFLICT(user_id,bucket,domain) DO UPDATE SET connections=domain_usage_hourly.connections+1"
    ).bind(user_id).bind(domain).execute(pool).await?;
    Ok(result.rows_affected() == 1)
}

/// Store a bounded batch of already grouped access-log events with one query.
/// Unknown or disabled domains are filtered by the top_sites join, and duplicate
/// hourly keys are aggregated rather than counted as byte traffic.
pub async fn record_domain_events(pool: &PgPool, events: &HashMap<(uuid::Uuid, String), i64>) -> AppResult<u64> {
    if events.is_empty() {
        return Ok(0);
    }
    let mut normalized = HashMap::new();
    for ((user_id, domain), connections) in events {
        if let Some(domain) = normalize_domain(domain) {
            if *connections > 0 {
                let total = normalized.entry((*user_id, domain)).or_insert(0_i64);
                *total = total.saturating_add(*connections);
            }
        }
    }
    let events = normalized
        .into_iter()
        .map(|((user_id, domain), connections)| (user_id, domain, connections))
        .collect::<Vec<_>>();
    if events.is_empty() {
        return Ok(0);
    }
    let mut builder = sqlx::QueryBuilder::<sqlx::Postgres>::new(
        "INSERT INTO domain_usage_hourly(user_id,bucket,domain,connections,observed_bytes) SELECT v.user_id,date_trunc('hour',now()),v.domain,v.connections,NULL FROM (",
    );
    builder.push_values(events, |mut row, (user_id, domain, connections)| {
        row.push_bind(user_id).push_bind(domain).push_bind(connections);
    });
    builder.push(") AS v(user_id,domain,connections) JOIN top_sites s ON s.domain=v.domain AND s.enabled=true JOIN users u ON u.id=v.user_id ON CONFLICT(user_id,bucket,domain) DO UPDATE SET connections=domain_usage_hourly.connections+EXCLUDED.connections");
    let result = builder.build().execute(pool).await?;
    Ok(result.rows_affected())
}

pub fn normalize_domain(value: &str) -> Option<String> {
    let domain = value.trim().trim_end_matches('.').to_ascii_lowercase();
    if domain.is_empty()
        || domain.len() > 253
        || domain.parse::<IpAddr>().is_ok()
        || domain.contains(['/', '@', ':', ' '])
    {
        return None;
    }
    if !domain
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
    {
        return None;
    }
    Some(domain)
}

#[derive(Debug, PartialEq, Eq)]
pub struct AccessEvent {
    pub email: String,
    pub domain: String,
}

static ACCESS_LOG_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"accepted\s+(?:tcp|udp):([a-zA-Z0-9.-]+):\d+.*?\bemail:\s*(\S+)")
        .expect("the access log regular expression is valid")
});

pub fn parse_access_log(line: &str) -> Option<AccessEvent> {
    let captures = ACCESS_LOG_PATTERN.captures(line)?;
    Some(AccessEvent {
        domain: captures.get(1)?.as_str().to_owned(),
        email: captures.get(2)?.as_str().to_owned(),
    })
}

pub fn user_id_for_email(email: &str, identities: &HashMap<String, uuid::Uuid>) -> Option<uuid::Uuid> {
    identities.get(email).copied()
}

pub async fn identity_email_map(pool: &PgPool) -> AppResult<HashMap<String, uuid::Uuid>> {
    let identities = sqlx::query_as::<_, ServiceIdentity>("SELECT * FROM service_identities WHERE revoked_at IS NULL")
        .fetch_all(pool)
        .await?;
    Ok(identities
        .into_iter()
        .flat_map(|identity| {
            [ProxyProtocol::Vless, ProxyProtocol::Vmess, ProxyProtocol::Trojan]
                .map(|protocol| (protocol_client_email(protocol, &identity), identity.user_id))
        })
        .collect())
}

/// Record the local/upstream state difference after both successful and failed
/// fail-closed compensation. A successful disable still needs operator review:
/// the rolled-back local row may continue to say that the account is enabled.
pub async fn record_upstream_drift(
    pool: &PgPool,
    user_id: uuid::Uuid,
    expected_enabled: bool,
    compensation_succeeded: bool,
) -> AppResult<()> {
    let context = serde_json::json!({
        "user_id":user_id,
        "expected_enabled":expected_enabled,
        "fail_closed_compensation_succeeded":compensation_succeeded,
    });
    let updated = sqlx::query(
        "UPDATE incidents SET sanitized_context=sanitized_context||$2,updated_at=now() WHERE kind='upstream_state_drift' AND status='open' AND sanitized_context->>'user_id'=$1",
    )
    .bind(user_id.to_string())
    .bind(&context)
    .execute(pool)
    .await?;
    if updated.rows_affected() == 0 {
        sqlx::query(
            "INSERT INTO incidents(id,kind,severity,status,sanitized_context) SELECT $1,'upstream_state_drift','critical','open',$2 WHERE NOT EXISTS(SELECT 1 FROM incidents WHERE kind='upstream_state_drift' AND status='open' AND sanitized_context->>'user_id'=$3)",
        )
        .bind(uuid::Uuid::new_v4())
        .bind(context)
        .bind(user_id.to_string())
        .execute(pool)
        .await?;
    }
    Ok(())
}

pub async fn audit(state: &AppState, actor: uuid::Uuid, action: &str, details: serde_json::Value) -> AppResult<()> {
    sqlx::query("INSERT INTO audit_log (actor_user_id,action,details) VALUES ($1,$2,$3)")
        .bind(actor)
        .bind(action)
        .bind(details)
        .execute(&state.pool)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn counters_do_not_get_double_counted_and_reset_is_detected() {
        assert_eq!(deltas(None, XrayTraffic { up: 10, down: 20 }), (10, 20));
        assert_eq!(deltas(Some((10, 20, true)), XrayTraffic { up: 15, down: 28 }), (5, 8));
        assert_eq!(deltas(Some((100, 200, true)), XrayTraffic { up: 4, down: 8 }), (4, 8));
    }
    #[test]
    fn parses_only_domain_access_events() {
        let event = parse_access_log(
            "2026/12/01 10:00:00 1.2.3.4:123 accepted tcp:Example.com:443 [ws >> direct] email: u_abc",
        )
        .unwrap();
        assert_eq!(event.domain, "Example.com");
        assert_eq!(event.email, "u_abc");
        assert!(parse_access_log("rejected tcp:example.com:443").is_none());
    }
}

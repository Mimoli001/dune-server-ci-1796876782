use crate::{
    domain::{ServiceIdentity, UserRecord},
    subscription::ConfigLink,
    xray::{ProtocolTraffic, ProxyProtocol, XrayService, XrayTraffic},
    AppError, AppResult,
};
use async_trait::async_trait;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use secrecy::ExposeSecret;
use serde_json::{json, Value};
use std::sync::Arc;

#[async_trait]
pub trait MasterDnsVpnService: Send + Sync {
    async fn sync_user(&self, user: &UserRecord, identity: &ServiceIdentity) -> AppResult<()>;
    async fn set_enabled(&self, user: &UserRecord, identity: &ServiceIdentity, enabled: bool) -> AppResult<()>;
    async fn delete_user(&self, identity: &ServiceIdentity) -> AppResult<()>;
    async fn traffic(&self, identity: &ServiceIdentity) -> AppResult<XrayTraffic>;
    async fn reset_traffic(&self, identity: &ServiceIdentity) -> AppResult<()>;
}

pub struct MasterDnsAgentClient {
    http: reqwest::Client,
    base_url: String,
    bearer: secrecy::SecretString,
    domain: String,
    enabled: bool,
}

impl MasterDnsAgentClient {
    pub fn new(config: &crate::AppConfig, http: reqwest::Client) -> Option<Self> {
        Some(Self {
            http,
            base_url: config.masterdnsvpn_agent_url.clone()?,
            bearer: config.masterdnsvpn_agent_secret.clone()?,
            domain: config.masterdnsvpn_domain.clone(),
            enabled: config.masterdnsvpn_enabled,
        })
    }

    fn endpoint(&self, identity: &ServiceIdentity, action: &str) -> String {
        format!("{}/v1/users/{}/{action}", self.base_url, identity.user_id)
    }

    async fn sync_state(&self, user: &UserRecord, identity: &ServiceIdentity, enabled: bool) -> AppResult<()> {
        self.send(
            reqwest::Method::POST,
            self.endpoint(identity, "sync"),
            Some(json!({
                "key":identity.masterdnsvpn_key,
                "port":identity.masterdnsvpn_port,
                "domain":self.domain,
                "enabled":enabled && self.enabled,
                "expires_at":user.expires_at.timestamp(),
            })),
        )
        .await?;
        Ok(())
    }

    async fn send(&self, method: reqwest::Method, url: String, body: Option<Value>) -> AppResult<Value> {
        let mut request = self
            .http
            .request(method, url)
            .header(
                reqwest::header::AUTHORIZATION,
                format!("Bearer {}", self.bearer.expose_secret()),
            )
            .header(reqwest::header::ACCEPT, "application/json");
        if let Some(body) = body {
            request = request.json(&body);
        }
        let mut response = request.send().await?;
        let status = response.status();
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            if bytes.len().saturating_add(chunk.len()) > 65_536 {
                return Err(AppError::Upstream("MasterDnsVPN agent response exceeded 64 KiB".into()));
            }
            bytes.extend_from_slice(&chunk);
        }
        if !status.is_success() {
            return Err(AppError::Upstream(format!("MasterDnsVPN agent returned HTTP {status}")));
        }
        serde_json::from_slice(&bytes)
            .map_err(|_| AppError::Upstream("MasterDnsVPN agent returned invalid JSON".into()))
    }
}

#[async_trait]
impl MasterDnsVpnService for MasterDnsAgentClient {
    async fn sync_user(&self, user: &UserRecord, identity: &ServiceIdentity) -> AppResult<()> {
        self.sync_state(user, identity, user.enabled).await
    }

    async fn set_enabled(&self, user: &UserRecord, identity: &ServiceIdentity, enabled: bool) -> AppResult<()> {
        self.sync_state(user, identity, enabled).await
    }

    async fn delete_user(&self, identity: &ServiceIdentity) -> AppResult<()> {
        self.send(
            reqwest::Method::POST,
            self.endpoint(identity, "delete"),
            Some(json!({})),
        )
        .await?;
        Ok(())
    }

    async fn traffic(&self, identity: &ServiceIdentity) -> AppResult<XrayTraffic> {
        let value = self
            .send(reqwest::Method::GET, self.endpoint(identity, "traffic"), None)
            .await?;
        let up = value.get("up").and_then(Value::as_i64).unwrap_or(-1);
        let down = value.get("down").and_then(Value::as_i64).unwrap_or(-1);
        if up < 0 || down < 0 {
            return Err(AppError::Upstream(
                "MasterDnsVPN agent returned invalid traffic counters; the previous baseline was preserved".into(),
            ));
        }
        Ok(XrayTraffic { up, down })
    }

    async fn reset_traffic(&self, identity: &ServiceIdentity) -> AppResult<()> {
        self.send(reqwest::Method::POST, self.endpoint(identity, "reset"), Some(json!({})))
            .await?;
        Ok(())
    }
}

/// Runs Xray and the isolated direct-resolver service as one account lifecycle.
/// Any enable/update failure drives both data planes to the safe disabled state.
pub struct CompositeService {
    pub xray: Arc<dyn XrayService>,
    pub masterdnsvpn: Arc<dyn MasterDnsVpnService>,
}

#[async_trait]
impl XrayService for CompositeService {
    async fn sync_user(&self, user: &UserRecord, identity: &ServiceIdentity) -> AppResult<()> {
        if !user.enabled {
            return self.set_enabled(user, identity, false).await;
        }
        self.xray.sync_user(user, identity).await?;
        if let Err(error) = self.masterdnsvpn.sync_user(user, identity).await {
            let _ = self.xray.set_enabled(user, identity, false).await;
            let _ = self.masterdnsvpn.set_enabled(user, identity, false).await;
            return Err(error);
        }
        Ok(())
    }

    async fn reconcile_user(&self, user: &UserRecord, identity: &ServiceIdentity) -> AppResult<()> {
        if !user.enabled {
            return self.set_enabled(user, identity, false).await;
        }
        let xray = self.xray.reconcile_user(user, identity).await;
        let dns = self.masterdnsvpn.sync_user(user, identity).await;
        xray.and(dns)
    }

    async fn set_enabled(&self, user: &UserRecord, identity: &ServiceIdentity, enabled: bool) -> AppResult<()> {
        if !enabled {
            // Disabling is fail-closed across independent data planes. Always
            // attempt both, even when the first upstream is unavailable.
            let dns = self.masterdnsvpn.set_enabled(user, identity, false).await;
            let xray = self.xray.set_enabled(user, identity, false).await;
            return xray.and(dns);
        }
        self.xray.set_enabled(user, identity, true).await?;
        if let Err(error) = self.masterdnsvpn.set_enabled(user, identity, true).await {
            let _ = self.xray.set_enabled(user, identity, false).await;
            let _ = self.masterdnsvpn.set_enabled(user, identity, false).await;
            return Err(error);
        }
        Ok(())
    }

    async fn delete_user(&self, user: &UserRecord, identity: &ServiceIdentity) -> AppResult<()> {
        let xray_result = self.xray.delete_user(user, identity).await;
        let dns_result = self.masterdnsvpn.delete_user(identity).await;
        xray_result.and(dns_result)
    }

    async fn traffic(&self, identity: &ServiceIdentity) -> AppResult<XrayTraffic> {
        let xray = self.xray.traffic(identity).await?;
        let dns = self.masterdnsvpn.traffic(identity).await?;
        Ok(XrayTraffic {
            up: xray.up.saturating_add(dns.up),
            down: xray.down.saturating_add(dns.down),
        })
    }

    async fn traffic_by_protocol(&self, identity: &ServiceIdentity) -> AppResult<Vec<ProtocolTraffic>> {
        let mut traffic = self.xray.traffic_by_protocol(identity).await?;
        let dns = self.masterdnsvpn.traffic(identity).await?;
        traffic.push(ProtocolTraffic {
            protocol: ProxyProtocol::MasterDnsVpn,
            up: dns.up,
            down: dns.down,
        });
        Ok(traffic)
    }

    async fn reset_traffic(&self, identity: &ServiceIdentity) -> AppResult<()> {
        self.xray.reset_traffic(identity).await?;
        self.masterdnsvpn.reset_traffic(identity).await
    }

    async fn reset_protocol_traffic(&self, identity: &ServiceIdentity, protocol: ProxyProtocol) -> AppResult<()> {
        if protocol == ProxyProtocol::MasterDnsVpn {
            self.masterdnsvpn.reset_traffic(identity).await
        } else {
            self.xray.reset_protocol_traffic(identity, protocol).await
        }
    }
}

/// Consume a resolver port in its own committed transaction. A later account
/// rollback or failed upstream compensation must never make a live port/UID
/// available to a different account generation.
pub async fn reserve_port(pool: &sqlx::PgPool) -> AppResult<i32> {
    let mut transaction = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('masterdnsvpn_port_allocation'))")
        .execute(&mut *transaction)
        .await?;
    // Dormant identities created while the optional feature was disabled also
    // own their stored port. Skip those ports without ever moving the allocator
    // backwards or reusing a formerly live reservation.
    let port = sqlx::query_scalar::<_, i32>(
        "WITH allocator AS (SELECT next_port FROM masterdnsvpn_port_allocator WHERE singleton=true FOR UPDATE) SELECT candidate FROM allocator CROSS JOIN LATERAL (SELECT generate_series(next_port,60999) AS candidate) AS ports WHERE NOT EXISTS(SELECT 1 FROM service_identities WHERE masterdnsvpn_port=candidate) ORDER BY candidate LIMIT 1",
    )
    .fetch_optional(&mut *transaction)
    .await?
    .ok_or_else(|| AppError::Conflict("the MasterDnsVPN direct resolver port pool is exhausted".into()))?;
    sqlx::query("UPDATE masterdnsvpn_port_allocator SET next_port=$2 WHERE singleton=true")
        .bind(port)
        .bind(port + 1)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(port)
}

/// Base VLESS accounts do not consume the finite, never-reused live resolver
/// reservation sequence while MasterDnsVPN is disabled. Their schema-required
/// port is still unique and remains stable if the feature is enabled later.
pub async fn port_for_new_identity(pool: &sqlx::PgPool, masterdnsvpn_enabled: bool) -> AppResult<i32> {
    if masterdnsvpn_enabled {
        return reserve_port(pool).await;
    }
    let start = (uuid::Uuid::new_v4().as_u128() % 41_000) as i32;
    sqlx::query_scalar::<_, i32>(
        "SELECT 20000+((offset_value+$1)%41000) FROM generate_series(0,40999) AS offsets(offset_value) WHERE NOT EXISTS(SELECT 1 FROM service_identities WHERE masterdnsvpn_port=20000+((offset_value+$1)%41000)) LIMIT 1",
    )
    .bind(start)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| AppError::Conflict("no unused dormant MasterDnsVPN identity port is available".into()))
}

pub async fn sync_existing_users(state: &crate::AppState) -> AppResult<()> {
    let users = sqlx::query_as::<_, UserRecord>("SELECT * FROM users WHERE role='user'")
        .fetch_all(&state.pool)
        .await?;
    for user in users {
        match state.reconcile_protocols_ready(user.id).await {
            Ok(()) => {
                let _ = sqlx::query("UPDATE incidents SET status='resolved',resolved_at=now() WHERE kind='protocol_reconciliation_failed' AND status='open' AND sanitized_context->>'user_id'=$1")
                    .bind(user.id.to_string())
                    .execute(&state.pool)
                    .await;
            }
            Err(AppError::NotFound) => continue,
            Err(error) => {
                tracing::warn!(user_id=%user.id, %error, "periodic protocol reconciliation failed; retry scheduled");
                let _ = sqlx::query("INSERT INTO incidents(id,kind,severity,status,sanitized_context) SELECT $1,'protocol_reconciliation_failed','critical','open',$2::jsonb WHERE NOT EXISTS(SELECT 1 FROM incidents WHERE kind='protocol_reconciliation_failed' AND status='open' AND sanitized_context->>'user_id'=$3)")
                    .bind(uuid::Uuid::new_v4())
                    .bind(json!({"user_id":user.id}))
                    .bind(user.id.to_string())
                    .execute(&state.pool)
                    .await;
            }
        }
    }
    Ok(())
}

pub fn config_link(
    user: &UserRecord,
    identity: &ServiceIdentity,
    public_ip: std::net::IpAddr,
    domain: &str,
) -> ConfigLink {
    let name = format!("{} MasterDnsVPN Direct", user.username);
    let payload = json!({
        "schema":"dune.masterdnsvpn.v1",
        "domains":[domain],
        "resolvers":[std::net::SocketAddr::new(public_ip, identity.masterdnsvpn_port as u16).to_string()],
        "encryption":{"id":5,"name":"aes-256-gcm","key":identity.masterdnsvpn_key},
        "mode":"socks5",
        "listen":{"ip":"127.0.0.1","port":18000},
    });
    ConfigLink {
        name: name.clone(),
        uri: format!("masterdnsvpn://{}", URL_SAFE_NO_PAD.encode(payload.to_string())),
        protocol: ProxyProtocol::MasterDnsVpn,
        route: "dns".into(),
        country_code: "US".into(),
        city_en: "New York".into(),
        city_fa: "نیویورک".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::{random_masterdnsvpn_key, random_token};
    use chrono::Utc;
    use uuid::Uuid;

    fn identity() -> ServiceIdentity {
        ServiceIdentity {
            user_id: Uuid::new_v4(),
            vless_uuid: Uuid::new_v4(),
            subscription_token: random_token(32),
            ws_path: "/ws".into(),
            masterdnsvpn_key: random_masterdnsvpn_key(),
            masterdnsvpn_port: 23456,
            created_at: Utc::now(),
            revoked_at: None,
        }
    }

    fn user(identity: &ServiceIdentity) -> UserRecord {
        UserRecord {
            id: identity.user_id,
            username: "alice".into(),
            password_hash: String::new(),
            role: "user".into(),
            quota_bytes: 0,
            used_bytes: 0,
            expires_at: Utc::now(),
            enabled: true,
            language: "en".into(),
            telegram_id: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn direct_profile_has_unique_port_key_and_secure_encryption() {
        let identity = identity();
        let user = user(&identity);
        let link = config_link(&user, &identity, "192.0.2.10".parse().unwrap(), "d.mezd.ir");
        let encoded = link.uri.strip_prefix("masterdnsvpn://").unwrap();
        let decoded: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(encoded).unwrap()).unwrap();
        assert_eq!(decoded["schema"], "dune.masterdnsvpn.v1");
        assert_eq!(decoded["resolvers"][0], "192.0.2.10:23456");
        assert_eq!(decoded["encryption"]["id"], 5);
        assert_eq!(decoded["encryption"]["key"], identity.masterdnsvpn_key);
        assert_eq!(identity.masterdnsvpn_key.len(), 32);
        assert_eq!(decoded["listen"]["ip"], "127.0.0.1");

        let ipv6 = config_link(&user, &identity, "2001:db8::10".parse().unwrap(), "d.mezd.ir");
        let encoded = ipv6.uri.strip_prefix("masterdnsvpn://").unwrap();
        let decoded: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(encoded).unwrap()).unwrap();
        assert_eq!(decoded["resolvers"][0], "[2001:db8::10]:23456");
    }

    #[tokio::test]
    async fn agent_contract_syncs_isolated_identity_and_reads_counters() {
        use wiremock::{
            matchers::{header, method, path},
            Mock, MockServer, ResponseTemplate,
        };
        let server = MockServer::start().await;
        let identity = identity();
        let user = user(&identity);
        Mock::given(method("POST"))
            .and(path(format!("/v1/users/{}/sync", identity.user_id)))
            .and(header("authorization", "Bearer test-agent-secret"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok":true})))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/v1/users/{}/traffic", identity.user_id)))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"up":123,"down":456})))
            .expect(1)
            .mount(&server)
            .await;
        let client = MasterDnsAgentClient {
            http: reqwest::Client::new(),
            base_url: server.uri(),
            bearer: secrecy::SecretString::from("test-agent-secret"),
            domain: "d.mezd.ir".into(),
            enabled: true,
        };
        client.sync_user(&user, &identity).await.unwrap();
        let traffic = client.traffic(&identity).await.unwrap();
        assert_eq!((traffic.up, traffic.down), (123, 456));
    }

    #[tokio::test]
    async fn disabled_feature_still_decommissions_host_resolver() {
        use wiremock::{
            matchers::{body_partial_json, method, path},
            Mock, MockServer, ResponseTemplate,
        };
        let server = MockServer::start().await;
        let identity = identity();
        let user = user(&identity);
        Mock::given(method("POST"))
            .and(path(format!("/v1/users/{}/sync", identity.user_id)))
            .and(body_partial_json(json!({"enabled":false})))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok":true})))
            .expect(1)
            .mount(&server)
            .await;
        let client = MasterDnsAgentClient {
            http: reqwest::Client::new(),
            base_url: server.uri(),
            bearer: secrecy::SecretString::from("test-agent-secret"),
            domain: "d.mezd.ir".into(),
            enabled: false,
        };
        client.sync_user(&user, &identity).await.unwrap();
    }

    struct FailingXray;

    #[async_trait]
    impl XrayService for FailingXray {
        async fn sync_user(&self, _user: &UserRecord, _identity: &ServiceIdentity) -> AppResult<()> {
            Err(AppError::Upstream("test Xray failure".into()))
        }
        async fn set_enabled(&self, _user: &UserRecord, _identity: &ServiceIdentity, _enabled: bool) -> AppResult<()> {
            Err(AppError::Upstream("test Xray failure".into()))
        }
        async fn delete_user(&self, _user: &UserRecord, _identity: &ServiceIdentity) -> AppResult<()> {
            Ok(())
        }
        async fn traffic(&self, _identity: &ServiceIdentity) -> AppResult<XrayTraffic> {
            Ok(XrayTraffic::default())
        }
        async fn reset_traffic(&self, _identity: &ServiceIdentity) -> AppResult<()> {
            Ok(())
        }
    }

    #[derive(Default)]
    struct RecordingDns {
        disable_calls: std::sync::atomic::AtomicUsize,
    }

    #[async_trait]
    impl MasterDnsVpnService for RecordingDns {
        async fn sync_user(&self, _user: &UserRecord, _identity: &ServiceIdentity) -> AppResult<()> {
            Ok(())
        }
        async fn set_enabled(&self, _user: &UserRecord, _identity: &ServiceIdentity, enabled: bool) -> AppResult<()> {
            if !enabled {
                self.disable_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            Ok(())
        }
        async fn delete_user(&self, _identity: &ServiceIdentity) -> AppResult<()> {
            Ok(())
        }
        async fn traffic(&self, _identity: &ServiceIdentity) -> AppResult<XrayTraffic> {
            Ok(XrayTraffic::default())
        }
        async fn reset_traffic(&self, _identity: &ServiceIdentity) -> AppResult<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn dns_is_disabled_even_when_xray_disable_fails() {
        let identity = identity();
        let mut user = user(&identity);
        user.enabled = false;
        let dns = Arc::new(RecordingDns::default());
        let composite = CompositeService {
            xray: Arc::new(FailingXray),
            masterdnsvpn: dns.clone(),
        };
        assert!(composite.sync_user(&user, &identity).await.is_err());
        assert!(composite.set_enabled(&user, &identity, false).await.is_err());
        assert_eq!(dns.disable_calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    }
}

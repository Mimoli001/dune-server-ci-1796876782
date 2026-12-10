use crate::{
    domain::{ServiceIdentity, UserRecord},
    tunnel,
    xray::ProxyProtocol,
    AppError, AppResult, AppState,
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use chrono::{DateTime, Utc};
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde::Serialize;
use serde_json::json;
use sqlx::PgPool;
use url::form_urlencoded;
use uuid::Uuid;

#[derive(Debug, Serialize, Clone)]
pub struct ConfigLink {
    pub name: String,
    pub uri: String,
    pub protocol: ProxyProtocol,
    pub route: String,
    pub country_code: String,
    pub city_en: String,
    pub city_fa: String,
}

#[derive(Debug, Serialize)]
pub struct UserConfigs {
    pub subscription_url: String,
    /// Backwards-compatible VLESS cards used by the existing web panel.
    pub direct: ConfigLink,
    pub tunnel: Option<ConfigLink>,
    /// Complete native-client catalog, including every enabled protocol.
    pub servers: Vec<ConfigLink>,
    pub generated_at: DateTime<Utc>,
}

pub async fn identity_for_user(pool: &PgPool, user_id: Uuid) -> AppResult<ServiceIdentity> {
    sqlx::query_as::<_, ServiceIdentity>("SELECT * FROM service_identities WHERE user_id=$1 AND revoked_at IS NULL")
        .bind(user_id)
        .fetch_optional(pool)
        .await?
        .ok_or(AppError::NotFound)
}

pub fn vless_uri(uuid: Uuid, hostname: &str, path: &str, label: &str) -> String {
    let query = tls_ws_query(hostname, path);
    format!(
        "vless://{uuid}@{hostname}:443?{query}#{}",
        utf8_percent_encode(label, NON_ALPHANUMERIC)
    )
}

pub fn vmess_uri(uuid: Uuid, hostname: &str, path: &str, label: &str) -> String {
    let payload = json!({
        "v":"2",
        "ps":label,
        "add":hostname,
        "port":"443",
        "id":uuid.to_string(),
        "aid":"0",
        "scy":"auto",
        "net":"ws",
        "type":"none",
        "host":hostname,
        "path":path,
        "tls":"tls",
        "sni":hostname,
    });
    format!("vmess://{}", STANDARD.encode(payload.to_string()))
}

pub fn trojan_uri(uuid: Uuid, hostname: &str, path: &str, label: &str) -> String {
    let query = tls_ws_query(hostname, path);
    format!(
        "trojan://{uuid}@{hostname}:443?{query}#{}",
        utf8_percent_encode(label, NON_ALPHANUMERIC)
    )
}

fn tls_ws_query(hostname: &str, path: &str) -> String {
    form_urlencoded::Serializer::new(String::new())
        .append_pair("encryption", "none")
        .append_pair("security", "tls")
        .append_pair("sni", hostname)
        .append_pair("host", hostname)
        .append_pair("type", "ws")
        .append_pair("path", path)
        .finish()
}

fn protocol_uri(protocol: ProxyProtocol, uuid: Uuid, hostname: &str, path: &str, label: &str) -> String {
    match protocol {
        ProxyProtocol::Vless => vless_uri(uuid, hostname, path, label),
        ProxyProtocol::Vmess => vmess_uri(uuid, hostname, path, label),
        ProxyProtocol::Trojan => trojan_uri(uuid, hostname, path, label),
        ProxyProtocol::MasterDnsVpn => {
            unreachable!("MasterDnsVPN uses a versioned JSON profile instead of an Xray URI")
        }
    }
}

fn protocol_path<'a>(state: &'a AppState, protocol: ProxyProtocol, identity: &'a ServiceIdentity) -> &'a str {
    match protocol {
        ProxyProtocol::Vless => &identity.ws_path,
        ProxyProtocol::Vmess => &state.config.vmess_ws_path,
        ProxyProtocol::Trojan => &state.config.trojan_ws_path,
        ProxyProtocol::MasterDnsVpn => unreachable!("MasterDnsVPN does not use a WebSocket path"),
    }
}

fn enabled_protocols(state: &AppState) -> Vec<ProxyProtocol> {
    let mut protocols = vec![ProxyProtocol::Vless];
    if state.config.xray_vmess_inbound_id.is_some() {
        protocols.push(ProxyProtocol::Vmess);
    }
    if state.config.xray_trojan_inbound_id.is_some() {
        protocols.push(ProxyProtocol::Trojan);
    }
    protocols
}

pub async fn configs(state: &AppState, user: &UserRecord, identity: &ServiceIdentity) -> AppResult<UserConfigs> {
    state.ensure_protocols_ready(user.id).await?;
    let tunnel = tunnel::active(&state.pool).await?;
    let mut servers = Vec::new();
    for protocol in enabled_protocols(state) {
        for (route, hostname) in [
            ("direct", Some(state.config.direct_host.clone())),
            ("quick", tunnel.as_ref().map(|endpoint| endpoint.quick_hostname.clone())),
        ] {
            let Some(hostname) = hostname else {
                continue;
            };
            let route_label = if route == "direct" { "Direct" } else { "Tunnel" };
            let protocol_label = match protocol {
                ProxyProtocol::Vless => "VLESS",
                ProxyProtocol::Vmess => "VMess",
                ProxyProtocol::Trojan => "Trojan",
                ProxyProtocol::MasterDnsVpn => "MasterDnsVPN",
            };
            let label = format!("{} New York {} {}", user.username, protocol_label, route_label);
            servers.push(ConfigLink {
                name: label.clone(),
                uri: protocol_uri(
                    protocol,
                    identity.vless_uuid,
                    &hostname,
                    protocol_path(state, protocol, identity),
                    &label,
                ),
                protocol,
                route: route.to_owned(),
                country_code: "US".into(),
                city_en: "New York".into(),
                city_fa: "نیویورک".into(),
            });
        }
    }
    if state.config.masterdnsvpn_enabled {
        let public_ip = state
            .config
            .masterdnsvpn_public_ip
            .ok_or_else(|| AppError::Internal("MASTERDNSVPN_PUBLIC_IP is required".into()))?;
        servers.push(crate::masterdnsvpn::config_link(
            user,
            identity,
            public_ip,
            &state.config.masterdnsvpn_domain,
        ));
    }
    let direct = servers
        .iter()
        .find(|config| config.protocol == ProxyProtocol::Vless && config.route == "direct")
        .cloned()
        .ok_or_else(|| AppError::Internal("VLESS direct configuration was not generated".into()))?;
    let tunnel = servers
        .iter()
        .find(|config| config.protocol == ProxyProtocol::Vless && config.route == "quick")
        .cloned();
    Ok(UserConfigs {
        subscription_url: format!("{}/s/{}", state.config.public_url, identity.subscription_token),
        direct,
        tunnel,
        servers,
        generated_at: Utc::now(),
    })
}

pub async fn render_subscription(state: &AppState, token: &str) -> AppResult<(String, UserRecord)> {
    let identity = sqlx::query_as::<_, ServiceIdentity>(
        "SELECT * FROM service_identities WHERE subscription_token=$1 AND revoked_at IS NULL",
    )
    .bind(token)
    .fetch_optional(&state.pool)
    .await?
    .ok_or(AppError::NotFound)?;
    let user = crate::auth::find_user(&state.pool, identity.user_id)
        .await?
        .ok_or(AppError::NotFound)?;
    if !user.enabled || user.is_expired() || user.remaining_bytes() == 0 {
        return Err(AppError::Forbidden);
    }
    let configs = configs(state, &user, &identity).await?;
    let links = configs
        .servers
        .into_iter()
        .filter(|config| config.protocol != ProxyProtocol::MasterDnsVpn)
        .map(|config| config.uri)
        .collect::<Vec<_>>();
    Ok((STANDARD.encode(links.join("\n")), user))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vless_uri_preserves_uuid_and_expected_host() {
        let uuid = Uuid::new_v4();
        let uri = vless_uri(uuid, "go.mezd.ir", "/ws", "Test User");
        assert!(uri.starts_with(&format!("vless://{uuid}@go.mezd.ir:443?")));
        assert!(uri.contains("type=ws"));
        assert!(uri.contains("security=tls"));
        assert!(uri.contains("path=%2Fws"));
        assert!(!uri.contains("t.go.mezd.ir"));
    }

    #[test]
    fn vmess_uri_contains_a_real_tls_websocket_payload() {
        let uuid = Uuid::new_v4();
        let uri = vmess_uri(uuid, "go.mezd.ir", "/vmess", "Test VMess");
        let encoded = uri.strip_prefix("vmess://").unwrap();
        let decoded: serde_json::Value = serde_json::from_slice(&STANDARD.decode(encoded).unwrap()).unwrap();
        assert_eq!(decoded["id"], uuid.to_string());
        assert_eq!(decoded["aid"], "0");
        assert_eq!(decoded["net"], "ws");
        assert_eq!(decoded["path"], "/vmess");
        assert_eq!(decoded["tls"], "tls");
        assert_eq!(decoded["sni"], "go.mezd.ir");
    }

    #[test]
    fn trojan_uses_stable_uuid_as_its_own_inbound_password() {
        let uuid = Uuid::new_v4();
        let uri = trojan_uri(uuid, "go.mezd.ir", "/trojan", "Test Trojan");
        assert!(uri.starts_with(&format!("trojan://{uuid}@go.mezd.ir:443?")));
        assert!(uri.contains("path=%2Ftrojan"));
        assert!(uri.contains("security=tls"));
    }
}

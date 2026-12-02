use crate::{
    domain::{ServiceIdentity, UserRecord},
    tunnel, AppError, AppResult, AppState,
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use chrono::{DateTime, Utc};
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde::Serialize;
use sqlx::PgPool;
use url::form_urlencoded;
use uuid::Uuid;

#[derive(Debug, Serialize, Clone)]
pub struct ConfigLink {
    pub name: String,
    pub uri: String,
}
#[derive(Debug, Serialize)]
pub struct UserConfigs {
    pub subscription_url: String,
    pub direct: ConfigLink,
    pub tunnel: Option<ConfigLink>,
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
    let query = form_urlencoded::Serializer::new(String::new())
        .append_pair("encryption", "none")
        .append_pair("security", "tls")
        .append_pair("sni", hostname)
        .append_pair("host", hostname)
        .append_pair("type", "ws")
        .append_pair("path", path)
        .finish();
    format!(
        "vless://{uuid}@{hostname}:443?{query}#{}",
        utf8_percent_encode(label, NON_ALPHANUMERIC)
    )
}

pub async fn configs(state: &AppState, user: &UserRecord, identity: &ServiceIdentity) -> AppResult<UserConfigs> {
    let direct = ConfigLink {
        name: format!("{} - Direct", user.username),
        uri: vless_uri(
            identity.vless_uuid,
            &state.config.direct_host,
            &identity.ws_path,
            &format!("{} Direct", user.username),
        ),
    };
    let tunnel = tunnel::active(&state.pool).await?.map(|endpoint| ConfigLink {
        name: format!("{} - Tunnel", user.username),
        uri: vless_uri(
            identity.vless_uuid,
            &endpoint.quick_hostname,
            &identity.ws_path,
            &format!("{} Tunnel", user.username),
        ),
    });
    Ok(UserConfigs {
        subscription_url: format!("{}/s/{}", state.config.public_url, identity.subscription_token),
        direct,
        tunnel,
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
    let mut links = vec![configs.direct.uri];
    if let Some(tunnel) = configs.tunnel {
        links.push(tunnel.uri);
    }
    Ok((STANDARD.encode(links.join("\n")), user))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn uri_preserves_uuid_and_expected_host() {
        let uuid = Uuid::new_v4();
        let uri = vless_uri(uuid, "go.mezd.ir", "/ws", "Test User");
        assert!(uri.starts_with(&format!("vless://{uuid}@go.mezd.ir:443?")));
        assert!(uri.contains("type=ws"));
        assert!(uri.contains("security=tls"));
        assert!(uri.contains("path=%2Fws"));
        assert!(!uri.contains("t.go.mezd.ir"));
    }
}

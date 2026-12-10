use crate::{AppError, AppResult};
use secrecy::{ExposeSecret, SecretString};
use std::{
    env,
    net::{IpAddr, SocketAddr},
    path::PathBuf,
    time::Duration,
};

#[derive(Clone)]
pub struct AppConfig {
    pub environment: String,
    pub bind: SocketAddr,
    pub public_url: String,
    pub database_url: SecretString,
    pub trust_proxy: bool,
    pub trusted_proxies: Vec<IpAddr>,
    pub secure_cookies: bool,
    pub bootstrap_admin_username: Option<String>,
    pub bootstrap_admin_password: Option<SecretString>,
    pub xray_base_url: String,
    pub xray_username: SecretString,
    pub xray_password: SecretString,
    pub xray_inbound_id: i64,
    pub xray_vmess_inbound_id: Option<i64>,
    pub xray_trojan_inbound_id: Option<i64>,
    pub xray_web_base_path: String,
    pub direct_host: String,
    pub tunnel_upstream_host: String,
    pub default_ws_path: String,
    pub vmess_ws_path: String,
    pub trojan_ws_path: String,
    pub subscription_ttl_seconds: u64,
    pub telegram_bot_token: Option<SecretString>,
    pub telegram_webhook_secret: SecretString,
    pub telegram_bot_username: Option<String>,
    pub tunnel_ingest_secret: SecretString,
    pub checkpoint_trigger_path: PathBuf,
    pub checkpoint_trigger_enabled: bool,
    pub masterdnsvpn_enabled: bool,
    pub masterdnsvpn_domain: String,
    pub masterdnsvpn_public_ip: Option<IpAddr>,
    pub masterdnsvpn_agent_url: Option<String>,
    pub masterdnsvpn_agent_secret: Option<SecretString>,
    pub ai_enabled: bool,
    pub ai_models: Vec<String>,
    pub ai_timeout: Duration,
}

impl AppConfig {
    pub fn from_env() -> AppResult<Self> {
        let models = [
            "AI_MODEL_9ROUTER_1",
            "AI_MODEL_9ROUTER_2",
            "AI_MODEL_9ROUTER_3",
            "AI_MODEL_OPENCODE_FREE_1",
            "AI_MODEL_OPENCODE_FREE_2",
        ]
        .into_iter()
        .filter_map(|key| env::var(key).ok().filter(|value| !value.trim().is_empty()))
        .collect();
        let xray_inbound_id = number("XRAY_INBOUND_ID", 1)?;
        if xray_inbound_id <= 0 {
            return Err(AppError::Internal("XRAY_INBOUND_ID must be positive".into()));
        }
        let xray_vmess_inbound_id = optional_inbound_id("XRAY_VMESS_INBOUND_ID")?;
        let xray_trojan_inbound_id = optional_inbound_id("XRAY_TROJAN_INBOUND_ID")?;
        let mut inbound_ids = vec![xray_inbound_id];
        inbound_ids.extend(xray_vmess_inbound_id);
        inbound_ids.extend(xray_trojan_inbound_id);
        let mut unique_ids = inbound_ids.clone();
        unique_ids.sort_unstable();
        unique_ids.dedup();
        if unique_ids.len() != inbound_ids.len() {
            return Err(AppError::Internal(
                "each protocol must use a distinct 3x-ui inbound ID".into(),
            ));
        }
        let default_ws_path = path("DEFAULT_WS_PATH", "/ws")?;
        let vmess_ws_path = path("VMESS_WS_PATH", "/vmess")?;
        let trojan_ws_path = path("TROJAN_WS_PATH", "/trojan")?;
        if default_ws_path == vmess_ws_path || default_ws_path == trojan_ws_path || vmess_ws_path == trojan_ws_path {
            return Err(AppError::Internal(
                "each protocol must use a distinct WebSocket path".into(),
            ));
        }
        let environment = optional("APP_ENV").unwrap_or_else(|| "development".into());
        let masterdnsvpn_enabled = boolean("MASTERDNSVPN_ENABLED", false)?;
        let masterdnsvpn_domain = hostname("MASTERDNSVPN_DOMAIN", "d.mezd.ir")?;
        let masterdnsvpn_public_ip = optional("MASTERDNSVPN_PUBLIC_IP")
            .map(|value| {
                value
                    .parse()
                    .map_err(|_| AppError::Internal("MASTERDNSVPN_PUBLIC_IP must be an IPv4 or IPv6 address".into()))
            })
            .transpose()?;
        if let Some(ip) = masterdnsvpn_public_ip {
            validate_masterdnsvpn_public_ip(ip, environment == "production")?;
        }
        let masterdnsvpn_agent_url = optional("MASTERDNSVPN_AGENT_URL")
            .map(|value| {
                let value = parse_base_url("MASTERDNSVPN_AGENT_URL", &value)?;
                validate_masterdnsvpn_agent_url(&value)?;
                Ok::<String, AppError>(value)
            })
            .transpose()?;
        let masterdnsvpn_agent_secret = optional("MASTERDNSVPN_AGENT_SECRET").map(SecretString::from);
        if masterdnsvpn_enabled
            && (masterdnsvpn_public_ip.is_none()
                || masterdnsvpn_agent_url.is_none()
                || masterdnsvpn_agent_secret.is_none())
        {
            return Err(AppError::Internal(
                "MASTERDNSVPN_PUBLIC_IP, MASTERDNSVPN_AGENT_URL and MASTERDNSVPN_AGENT_SECRET are required when MASTERDNSVPN_ENABLED=true".into(),
            ));
        }
        if masterdnsvpn_agent_secret
            .as_ref()
            .is_some_and(|secret| secret.expose_secret().len() < 32)
        {
            return Err(AppError::Internal(
                "MASTERDNSVPN_AGENT_SECRET must contain at least 32 characters".into(),
            ));
        }
        Ok(Self {
            environment,
            bind: optional("APP_BIND")
                .unwrap_or_else(|| "127.0.0.1:8080".into())
                .parse()
                .map_err(|_| AppError::Internal("invalid APP_BIND".into()))?,
            public_url: required_url("APP_PUBLIC_URL")?,
            database_url: SecretString::from(required("DATABASE_URL")?),
            trust_proxy: boolean("APP_TRUST_PROXY", false)?,
            trusted_proxies: ip_addresses("TRUSTED_PROXY_IPS")?,
            secure_cookies: boolean("APP_SECURE_COOKIES", true)?,
            bootstrap_admin_username: optional("BOOTSTRAP_ADMIN_USERNAME"),
            bootstrap_admin_password: optional("BOOTSTRAP_ADMIN_PASSWORD").map(SecretString::from),
            xray_base_url: required_url("XRAY_BASE_URL")?,
            xray_username: SecretString::from(required("XRAY_USERNAME")?),
            xray_password: SecretString::from(required("XRAY_PASSWORD")?),
            xray_inbound_id,
            xray_vmess_inbound_id,
            xray_trojan_inbound_id,
            xray_web_base_path: path("XRAY_WEB_BASE_PATH", "/")?,
            direct_host: hostname("DIRECT_HOST", "go.mezd.ir")?,
            tunnel_upstream_host: hostname("TUNNEL_UPSTREAM_HOST", "t.go.mezd.ir")?,
            default_ws_path,
            vmess_ws_path,
            trojan_ws_path,
            subscription_ttl_seconds: number("SUBSCRIPTION_TTL_SECONDS", 3600)?,
            telegram_bot_token: optional("TELEGRAM_BOT_TOKEN")
                .filter(|v| !v.is_empty())
                .map(SecretString::from),
            telegram_webhook_secret: SecretString::from(required("TELEGRAM_WEBHOOK_SECRET")?),
            telegram_bot_username: optional("TELEGRAM_BOT_USERNAME"),
            tunnel_ingest_secret: SecretString::from(required("TUNNEL_INGEST_SECRET")?),
            checkpoint_trigger_path: path_buf("CHECKPOINT_TRIGGER_PATH", "/workspaces/.save-now"),
            checkpoint_trigger_enabled: boolean("CHECKPOINT_TRIGGER_ENABLED", false)?,
            masterdnsvpn_enabled,
            masterdnsvpn_domain,
            masterdnsvpn_public_ip,
            masterdnsvpn_agent_url,
            masterdnsvpn_agent_secret,
            ai_enabled: boolean("AI_ASSISTANT_ENABLED", false)?,
            ai_models: models,
            ai_timeout: Duration::from_secs(number("AI_TIMEOUT_SECONDS", 90)?),
        })
    }

    pub fn worker_interval() -> Duration {
        Duration::from_secs(number("TRAFFIC_POLL_SECONDS", 60).unwrap_or(60).max(15))
    }
}

fn optional_inbound_id(key: &str) -> AppResult<Option<i64>> {
    let value = number(key, 0)?;
    if value < 0 {
        return Err(AppError::Internal(format!(
            "{key} must be zero or a positive inbound ID"
        )));
    }
    Ok((value > 0).then_some(value))
}

fn required(key: &str) -> AppResult<String> {
    if let Ok(file) = env::var(format!("{key}_FILE")) {
        let contents = std::fs::read_to_string(&file)
            .map_err(|_| AppError::Internal(format!("required secret file for {key} is not readable")))?;
        let value = contents.trim();
        if value.is_empty() {
            return Err(AppError::Internal(format!("required secret file for {key} is empty")));
        }
        return Ok(value.to_owned());
    }
    optional(key).ok_or_else(|| AppError::Internal(format!("required environment variable {key} is missing")))
}
fn optional(key: &str) -> Option<String> {
    if let Ok(file) = env::var(format!("{key}_FILE")) {
        if let Ok(contents) = std::fs::read_to_string(file) {
            return Some(contents.trim().to_owned()).filter(|value| !value.is_empty());
        }
    }
    env::var(key)
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}
fn boolean(key: &str, default: bool) -> AppResult<bool> {
    match optional(key).as_deref() {
        None => Ok(default),
        Some("true" | "1" | "yes") => Ok(true),
        Some("false" | "0" | "no") => Ok(false),
        _ => Err(AppError::Internal(format!("{key} must be true or false"))),
    }
}
fn number<T: std::str::FromStr>(key: &str, default: T) -> AppResult<T> {
    optional(key).map_or(Ok(default), |value| {
        value
            .parse()
            .map_err(|_| AppError::Internal(format!("invalid numeric value for {key}")))
    })
}
fn required_url(key: &str) -> AppResult<String> {
    parse_base_url(key, &required(key)?)
}

fn validate_masterdnsvpn_public_ip(ip: IpAddr, production: bool) -> AppResult<()> {
    let invalid = ip.is_unspecified()
        || ip.is_multicast()
        || (production
            && match ip {
                IpAddr::V4(ip) => {
                    ip.is_loopback()
                        || ip.is_private()
                        || ip.is_link_local()
                        || ip.is_broadcast()
                        || ip.is_documentation()
                }
                IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local(),
            });
    if invalid {
        Err(AppError::Internal(
            "MASTERDNSVPN_PUBLIC_IP must be a usable public unicast address in production".into(),
        ))
    } else {
        Ok(())
    }
}

fn validate_masterdnsvpn_agent_url(value: &str) -> AppResult<()> {
    let parsed = url::Url::parse(value).map_err(|_| AppError::Internal("invalid MasterDnsVPN agent URL".into()))?;
    if parsed.scheme() == "https" {
        return Ok(());
    }
    let host = parsed.host_str().unwrap_or_default();
    let internal_name = matches!(host, "localhost" | "host.docker.internal");
    let internal_ip = host.parse::<IpAddr>().ok().is_some_and(|ip| match ip {
        IpAddr::V4(ip) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        IpAddr::V6(ip) => ip.is_loopback() || ip.is_unicast_link_local(),
    });
    if internal_name || internal_ip {
        Ok(())
    } else {
        Err(AppError::Internal(
            "MASTERDNSVPN_AGENT_URL must use HTTPS or a loopback/private host because profiles contain keys".into(),
        ))
    }
}

fn parse_base_url(key: &str, value: &str) -> AppResult<String> {
    let parsed = url::Url::parse(value).map_err(|_| AppError::Internal(format!("{key} must be an absolute URL")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(AppError::Internal(format!("{key} must use HTTP(S)")));
    }
    if parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || parsed.path() != "/"
    {
        return Err(AppError::Internal(format!(
            "{key} must be an HTTP(S) origin without credentials, a path, query or fragment"
        )));
    }
    Ok(value.trim_end_matches('/').to_owned())
}

fn hostname(key: &str, default: &str) -> AppResult<String> {
    normalize_hostname(key, &optional(key).unwrap_or_else(|| default.into()))
}

fn normalize_hostname(key: &str, value: &str) -> AppResult<String> {
    let normalized = value.trim().trim_end_matches('.').to_ascii_lowercase();
    let valid = !normalized.is_empty()
        && normalized.len() <= 253
        && normalized.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                && label.bytes().next().is_some_and(|byte| byte.is_ascii_alphanumeric())
                && label.bytes().last().is_some_and(|byte| byte.is_ascii_alphanumeric())
        });
    if valid {
        Ok(normalized)
    } else {
        Err(AppError::Internal(format!("invalid hostname in {key}")))
    }
}
fn path(key: &str, default: &str) -> AppResult<String> {
    let value = optional(key).unwrap_or_else(|| default.into());
    if !value.starts_with('/') || value.contains(['?', '#', ' ']) {
        return Err(AppError::Internal(format!("invalid path in {key}")));
    }
    Ok(value)
}
fn ip_addresses(key: &str) -> AppResult<Vec<IpAddr>> {
    let value = optional(key).unwrap_or_else(|| "127.0.0.1,::1".into());
    value
        .split(',')
        .map(|part| {
            part.trim()
                .parse()
                .map_err(|_| AppError::Internal(format!("invalid IP address in {key}")))
        })
        .collect()
}

fn path_buf(key: &str, default: &str) -> PathBuf {
    optional(key).map_or_else(|| PathBuf::from(default), PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_urls_are_origins_without_ambiguous_parts() {
        assert_eq!(
            parse_base_url("APP_PUBLIC_URL", "https://panel.mezd.ir/").unwrap(),
            "https://panel.mezd.ir"
        );
        for invalid in [
            "https://user:password@panel.mezd.ir",
            "https://panel.mezd.ir/panel",
            "https://panel.mezd.ir/?next=other",
            "https://panel.mezd.ir/#fragment",
            "file:///tmp/panel",
        ] {
            assert!(parse_base_url("APP_PUBLIC_URL", invalid).is_err(), "accepted {invalid}");
        }
    }

    #[test]
    fn masterdnsvpn_agent_rejects_public_plaintext_transport() {
        assert!(validate_masterdnsvpn_agent_url("http://127.0.0.1:9090").is_ok());
        assert!(validate_masterdnsvpn_agent_url("http://172.31.0.1:9090").is_ok());
        assert!(validate_masterdnsvpn_agent_url("http://host.docker.internal:9090").is_ok());
        assert!(validate_masterdnsvpn_agent_url("https://agent.example.com:9090").is_ok());
        assert!(validate_masterdnsvpn_agent_url("http://203.0.113.10:9090").is_err());
    }

    #[test]
    fn masterdnsvpn_public_addresses_are_validated_for_production() {
        assert!(validate_masterdnsvpn_public_ip("203.0.113.10".parse().unwrap(), false).is_ok());
        assert!(validate_masterdnsvpn_public_ip("10.0.0.8".parse().unwrap(), false).is_ok());
        assert!(validate_masterdnsvpn_public_ip("10.0.0.8".parse().unwrap(), true).is_err());
        assert!(validate_masterdnsvpn_public_ip("2001:4860:4860::8888".parse().unwrap(), true).is_ok());
        assert!(validate_masterdnsvpn_public_ip("0.0.0.0".parse().unwrap(), false).is_err());
        assert!(validate_masterdnsvpn_public_ip("ff02::1".parse().unwrap(), false).is_err());
    }

    #[test]
    fn hostnames_are_normalized_and_labels_validated() {
        assert_eq!(normalize_hostname("DIRECT_HOST", "Go.Mezd.IR.").unwrap(), "go.mezd.ir");
        for invalid in [
            "bad#host.example",
            "-bad.example",
            "bad-.example",
            "bad..example",
            "حاکم.example",
        ] {
            assert!(
                normalize_hostname("DIRECT_HOST", invalid).is_err(),
                "accepted {invalid}"
            );
        }
    }
}

use crate::{AppError, AppResult};
use secrecy::SecretString;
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
    pub xray_web_base_path: String,
    pub direct_host: String,
    pub tunnel_upstream_host: String,
    pub default_ws_path: String,
    pub subscription_ttl_seconds: u64,
    pub telegram_bot_token: Option<SecretString>,
    pub telegram_webhook_secret: SecretString,
    pub telegram_bot_username: Option<String>,
    pub tunnel_ingest_secret: SecretString,
    pub checkpoint_trigger_path: PathBuf,
    pub checkpoint_trigger_enabled: bool,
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
        Ok(Self {
            environment: optional("APP_ENV").unwrap_or_else(|| "development".into()),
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
            xray_web_base_path: path("XRAY_WEB_BASE_PATH", "/")?,
            direct_host: hostname("DIRECT_HOST", "go.mezd.ir")?,
            tunnel_upstream_host: hostname("TUNNEL_UPSTREAM_HOST", "t.go.mezd.ir")?,
            default_ws_path: path("DEFAULT_WS_PATH", "/ws")?,
            subscription_ttl_seconds: number("SUBSCRIPTION_TTL_SECONDS", 3600)?,
            telegram_bot_token: optional("TELEGRAM_BOT_TOKEN")
                .filter(|v| !v.is_empty())
                .map(SecretString::from),
            telegram_webhook_secret: SecretString::from(required("TELEGRAM_WEBHOOK_SECRET")?),
            telegram_bot_username: optional("TELEGRAM_BOT_USERNAME"),
            tunnel_ingest_secret: SecretString::from(required("TUNNEL_INGEST_SECRET")?),
            checkpoint_trigger_path: path_buf("CHECKPOINT_TRIGGER_PATH", "/workspaces/.save-now"),
            checkpoint_trigger_enabled: boolean("CHECKPOINT_TRIGGER_ENABLED", false)?,
            ai_enabled: boolean("AI_ASSISTANT_ENABLED", false)?,
            ai_models: models,
            ai_timeout: Duration::from_secs(number("AI_TIMEOUT_SECONDS", 90)?),
        })
    }

    pub fn worker_interval() -> Duration {
        Duration::from_secs(number("TRAFFIC_POLL_SECONDS", 60).unwrap_or(60).max(15))
    }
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

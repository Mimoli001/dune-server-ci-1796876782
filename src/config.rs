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
            xray_inbound_id: number("XRAY_INBOUND_ID", 1)?,
            xray_web_base_path: optional("XRAY_WEB_BASE_PATH").unwrap_or_else(|| "/".into()),
            direct_host: hostname("DIRECT_HOST", "go.mezd.ir")?,
            tunnel_upstream_host: hostname("TUNNEL_UPSTREAM_HOST", "t.go.mezd.ir")?,
            default_ws_path: path("DEFAULT_WS_PATH", "/ws")?,
            subscription_ttl_seconds: number("SUBSCRIPTION_TTL_SECONDS", 300)?,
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
    let value = required(key)?;
    let parsed = url::Url::parse(&value).map_err(|_| AppError::Internal(format!("{key} must be an absolute URL")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(AppError::Internal(format!("{key} must use HTTP(S)")));
    }
    Ok(value.trim_end_matches('/').to_owned())
}
fn hostname(key: &str, default: &str) -> AppResult<String> {
    let value = optional(key).unwrap_or_else(|| default.into());
    if value.len() > 253 || value.contains(['/', ':', ' ', '@']) {
        return Err(AppError::Internal(format!("invalid hostname in {key}")));
    }
    Ok(value)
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

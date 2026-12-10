use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Admin,
    User,
}

impl Role {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Admin => "admin",
            Self::User => "user",
        }
    }
}

impl std::str::FromStr for Role {
    type Err = crate::AppError;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "admin" => Ok(Self::Admin),
            "user" => Ok(Self::User),
            _ => Err(crate::AppError::Internal("invalid stored role".into())),
        }
    }
}

#[derive(Debug, Clone, FromRow)]
pub struct UserRecord {
    pub id: Uuid,
    pub username: String,
    pub password_hash: String,
    pub role: String,
    pub quota_bytes: i64,
    pub used_bytes: i64,
    pub expires_at: DateTime<Utc>,
    pub enabled: bool,
    pub language: String,
    pub telegram_id: Option<i64>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PublicUser {
    pub id: Uuid,
    pub username: String,
    pub role: String,
    pub quota_bytes: i64,
    pub used_bytes: i64,
    pub remaining_bytes: i64,
    pub expires_at: DateTime<Utc>,
    pub enabled: bool,
    pub language: String,
    pub telegram_id: Option<i64>,
    pub created_at: DateTime<Utc>,
}

impl UserRecord {
    pub fn role(&self) -> crate::AppResult<Role> {
        self.role.parse()
    }
    pub fn remaining_bytes(&self) -> i64 {
        if self.quota_bytes == 0 {
            i64::MAX
        } else {
            (self.quota_bytes - self.used_bytes).max(0)
        }
    }
    pub fn is_expired(&self) -> bool {
        self.expires_at <= Utc::now()
    }
    pub fn into_public(self) -> PublicUser {
        let remaining_bytes = self.remaining_bytes();
        PublicUser {
            id: self.id,
            username: self.username,
            role: self.role,
            quota_bytes: self.quota_bytes,
            used_bytes: self.used_bytes,
            remaining_bytes,
            expires_at: self.expires_at,
            enabled: self.enabled,
            language: self.language,
            telegram_id: self.telegram_id,
            created_at: self.created_at,
        }
    }
}

#[derive(Debug, Clone, FromRow)]
pub struct ServiceIdentity {
    pub user_id: Uuid,
    pub vless_uuid: Uuid,
    pub subscription_token: String,
    pub ws_path: String,
    pub masterdnsvpn_key: String,
    pub masterdnsvpn_port: i32,
    pub created_at: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Deserialize)]
pub struct CreateUserRequest {
    pub username: String,
    pub password: String,
    #[serde(default = "default_quota")]
    pub quota_bytes: i64,
    pub expires_at: DateTime<Utc>,
    #[serde(default = "default_language")]
    pub language: String,
}

const fn default_quota() -> i64 {
    0
}
fn default_language() -> String {
    "en".to_owned()
}

#[derive(Debug, Deserialize)]
pub struct UpdateUserRequest {
    pub quota_bytes: Option<i64>,
    pub expires_at: Option<DateTime<Utc>>,
    pub enabled: Option<bool>,
    pub language: Option<String>,
}

#[derive(Debug, Clone, FromRow, Serialize)]
pub struct TrafficSample {
    pub bucket: DateTime<Utc>,
    pub upload_bytes: i64,
    pub download_bytes: i64,
}

#[derive(Debug, Clone, FromRow, Serialize)]
pub struct DomainUsage {
    pub domain: String,
    pub rank: i32,
    pub category: Option<String>,
    pub connections: i64,
    pub observed_bytes: Option<i64>,
}

#[derive(Debug, Clone, FromRow, Serialize)]
pub struct TunnelEndpoint {
    pub id: Uuid,
    pub generation: i64,
    pub quick_hostname: String,
    pub upstream_hostname: String,
    pub action_run_id: Option<String>,
    pub status: String,
    pub created_at: DateTime<Utc>,
    pub activated_at: Option<DateTime<Utc>>,
    pub retired_at: Option<DateTime<Utc>>,
    pub last_healthcheck_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthStatus {
    pub ok: bool,
    pub database: bool,
    pub direct_host: String,
    pub tunnel_upstream: String,
    pub ai_enabled: bool,
    pub time: DateTime<Utc>,
}

pub fn validate_language(language: &str) -> crate::AppResult<()> {
    if matches!(language, "en" | "fa") {
        Ok(())
    } else {
        Err(crate::AppError::BadRequest("language must be 'en' or 'fa'".into()))
    }
}

pub fn validate_quota(quota: i64) -> crate::AppResult<()> {
    if quota >= 0 {
        Ok(())
    } else {
        Err(crate::AppError::BadRequest("quota_bytes cannot be negative".into()))
    }
}

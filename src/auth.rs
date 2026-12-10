use crate::{
    domain::{PublicUser, UserRecord},
    security::{constant_time_eq, random_token, token_hash},
    AppError, AppResult, AppState,
};
use axum::http::{header, HeaderMap};
use chrono::{Duration, Utc};
use cookie::Cookie;
use sqlx::PgPool;
use uuid::Uuid;

pub const SESSION_COOKIE: &str = "mezd_session";
const SESSION_DAYS: i64 = 7;
const APP_SESSION_DAYS: i64 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionTransport {
    Cookie,
    Bearer,
}

impl SessionTransport {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Cookie => "cookie",
            Self::Bearer => "bearer",
        }
    }
}

pub struct Authenticated {
    pub user: UserRecord,
    pub session_id: Uuid,
    pub csrf_token: String,
    pub transport: SessionTransport,
}

impl Authenticated {
    pub fn public_user(&self) -> AppResult<PublicUser> {
        let mut public = self.user.clone().into_public();
        public.role = self.user.role()?.as_str().to_owned();
        Ok(public)
    }
}

pub async fn create_session(pool: &PgPool, user_id: Uuid) -> AppResult<(String, String)> {
    let (token, csrf, _, _) = create_session_with_transport(pool, user_id, SessionTransport::Cookie, None).await?;
    Ok((token, csrf))
}

pub async fn create_session_with_transport(
    pool: &PgPool,
    user_id: Uuid,
    transport: SessionTransport,
    device_name: Option<&str>,
) -> AppResult<(String, String, chrono::DateTime<Utc>, Uuid)> {
    let token = random_token(32);
    let csrf = random_token(32);
    let id = Uuid::new_v4();
    let lifetime = match transport {
        SessionTransport::Cookie => SESSION_DAYS,
        SessionTransport::Bearer => APP_SESSION_DAYS,
    };
    let expires_at = Utc::now() + Duration::days(lifetime);
    sqlx::query("INSERT INTO sessions (id,token_hash,csrf_token,user_id,expires_at,auth_method,device_name,last_seen_at) VALUES ($1,$2,$3,$4,$5,$6,$7,now())")
        .bind(id)
        .bind(token_hash(&token))
        .bind(&csrf)
        .bind(user_id)
        .bind(expires_at)
        .bind(transport.as_str())
        .bind(device_name)
        .execute(pool)
        .await?;
    Ok((token, csrf, expires_at, id))
}

pub async fn authenticate(state: &AppState, headers: &HeaderMap) -> AppResult<Authenticated> {
    let (token, transport) = session_token(headers).ok_or(AppError::Unauthorized)?;
    let record = sqlx::query_as::<_, (Uuid, Uuid, String, Option<chrono::DateTime<Utc>>)>(
        "SELECT id,user_id,csrf_token,last_seen_at FROM sessions WHERE token_hash=$1 AND auth_method=$2 AND expires_at>now() AND revoked_at IS NULL"
    ).bind(token_hash(&token)).bind(transport.as_str()).fetch_optional(&state.pool).await?
        .ok_or(AppError::Unauthorized)?;
    let user = find_user(&state.pool, record.1).await?.ok_or(AppError::Unauthorized)?;
    if !user.enabled {
        return Err(AppError::Unauthorized);
    }
    if record
        .3
        .is_none_or(|last_seen| Utc::now() - last_seen > Duration::minutes(5))
    {
        sqlx::query("UPDATE sessions SET last_seen_at=now() WHERE id=$1")
            .bind(record.0)
            .execute(&state.pool)
            .await?;
    }
    Ok(Authenticated {
        user,
        session_id: record.0,
        csrf_token: record.2,
        transport,
    })
}

pub async fn find_user(pool: &PgPool, id: Uuid) -> AppResult<Option<UserRecord>> {
    Ok(sqlx::query_as::<_, UserRecord>("SELECT * FROM users WHERE id=$1")
        .bind(id)
        .fetch_optional(pool)
        .await?)
}

pub async fn find_user_by_username(pool: &PgPool, username: &str) -> AppResult<Option<UserRecord>> {
    Ok(
        sqlx::query_as::<_, UserRecord>("SELECT * FROM users WHERE lower(username)=lower($1)")
            .bind(username)
            .fetch_optional(pool)
            .await?,
    )
}

pub fn require_admin(auth: &Authenticated) -> AppResult<()> {
    if auth.user.role()? == crate::domain::Role::Admin {
        Ok(())
    } else {
        Err(AppError::Forbidden)
    }
}

pub fn require_csrf(_state: &AppState, headers: &HeaderMap, auth: &Authenticated) -> AppResult<()> {
    // Bearer tokens are not ambient browser credentials and therefore are not
    // exposed to cookie-based CSRF. Cookie mutations always require the token.
    if auth.transport == SessionTransport::Bearer {
        return Ok(());
    }
    let supplied = headers
        .get("x-csrf-token")
        .and_then(|value| value.to_str().ok())
        .ok_or(AppError::Forbidden)?;
    if constant_time_eq(supplied, &auth.csrf_token) {
        Ok(())
    } else {
        Err(AppError::Forbidden)
    }
}

pub fn session_cookie(token: &str, secure: bool) -> String {
    let mut cookie = Cookie::build((SESSION_COOKIE, token.to_owned()))
        .http_only(true)
        .same_site(cookie::SameSite::Strict)
        .path("/")
        .max_age(cookie::time::Duration::days(SESSION_DAYS));
    if secure {
        cookie = cookie.secure(true);
    }
    cookie.to_string()
}

pub fn logout_cookie(secure: bool) -> String {
    let mut cookie = Cookie::build((SESSION_COOKIE, ""))
        .http_only(true)
        .same_site(cookie::SameSite::Strict)
        .path("/")
        .max_age(cookie::time::Duration::ZERO);
    if secure {
        cookie = cookie.secure(true);
    }
    cookie.to_string()
}

fn session_token(headers: &HeaderMap) -> Option<(String, SessionTransport)> {
    if let Some(value) = headers.get(header::AUTHORIZATION) {
        let value = value.to_str().ok()?;
        let token = value.strip_prefix("Bearer ")?;
        if token.len() < 32 || token.len() > 128 || token.bytes().any(|byte| !byte.is_ascii_graphic()) {
            return None;
        }
        return Some((token.to_owned(), SessionTransport::Bearer));
    }
    headers
        .get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .filter_map(|part| part.trim().split_once('='))
        .find(|(name, _)| *name == SESSION_COOKIE)
        .map(|(_, value)| (value.to_owned(), SessionTransport::Cookie))
}

pub async fn revoke_session(pool: &PgPool, id: Uuid) -> AppResult<()> {
    sqlx::query("UPDATE sessions SET revoked_at=now() WHERE id=$1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn revoke_user_sessions(pool: &PgPool, user_id: Uuid) -> AppResult<()> {
    sqlx::query("UPDATE sessions SET revoked_at=now() WHERE user_id=$1 AND revoked_at IS NULL")
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Change credentials and revoke every existing session atomically. A failed
/// revocation must never leave a new password alongside still-valid old sessions.
pub async fn update_password_and_revoke_sessions(pool: &PgPool, user_id: Uuid, password_hash: String) -> AppResult<()> {
    let mut transaction = pool.begin().await?;
    sqlx::query("UPDATE users SET password_hash=$2 WHERE id=$1")
        .bind(user_id)
        .bind(password_hash)
        .execute(&mut *transaction)
        .await?;
    sqlx::query("UPDATE sessions SET revoked_at=now() WHERE user_id=$1 AND revoked_at IS NULL")
        .bind(user_id)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(())
}

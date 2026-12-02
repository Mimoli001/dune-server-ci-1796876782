use async_trait::async_trait;
use axum::{
    body::{to_bytes, Body},
    http::{header, Request, StatusCode},
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use chrono::{Duration, Utc};
use mezd_panel::{
    api,
    domain::{ServiceIdentity, UserRecord},
    security::{hash_password, random_token, token_hash},
    telegram::{CallbackQuery, TgUser, Update},
    xray::{XrayService, XrayTraffic},
    AppConfig, AppResult, AppState,
};
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tower::ServiceExt;
use uuid::Uuid;

#[derive(Default)]
struct MockXray {
    clients: Mutex<HashMap<Uuid, (bool, XrayTraffic)>>,
}
#[async_trait]
impl XrayService for MockXray {
    async fn sync_user(&self, user: &UserRecord, identity: &ServiceIdentity) -> AppResult<()> {
        self.clients
            .lock()
            .unwrap()
            .insert(identity.vless_uuid, (user.enabled, XrayTraffic::default()));
        Ok(())
    }
    async fn set_enabled(&self, _: &UserRecord, identity: &ServiceIdentity, enabled: bool) -> AppResult<()> {
        self.clients
            .lock()
            .unwrap()
            .entry(identity.vless_uuid)
            .and_modify(|v| v.0 = enabled);
        Ok(())
    }
    async fn delete_user(&self, _user: &UserRecord, identity: &ServiceIdentity) -> AppResult<()> {
        self.clients.lock().unwrap().remove(&identity.vless_uuid);
        Ok(())
    }
    async fn traffic(&self, identity: &ServiceIdentity) -> AppResult<XrayTraffic> {
        Ok(self
            .clients
            .lock()
            .unwrap()
            .get(&identity.vless_uuid)
            .map(|v| v.1)
            .unwrap_or_default())
    }
    async fn reset_traffic(&self, identity: &ServiceIdentity) -> AppResult<()> {
        self.clients
            .lock()
            .unwrap()
            .entry(identity.vless_uuid)
            .and_modify(|v| v.1 = XrayTraffic::default());
        Ok(())
    }
}

#[tokio::test]
async fn real_postgres_auth_user_and_stable_config_flow() -> anyhow::Result<()> {
    let Ok(database_url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("TEST_DATABASE_URL is not set; real PostgreSQL test skipped");
        return Ok(());
    };
    assert!(
        database_url.contains("mezd_test"),
        "refusing to reset a non-test database"
    );
    configure_env(&database_url);
    let pool = PgPoolOptions::new().max_connections(5).connect(&database_url).await?;
    sqlx::query("DROP SCHEMA public CASCADE").execute(&pool).await?;
    sqlx::query("CREATE SCHEMA public").execute(&pool).await?;
    mezd_panel::migrations::run(&pool).await?;
    let config = AppConfig::from_env()?;
    let xray = Arc::new(MockXray::default());
    let state = Arc::new(AppState::new(config, pool.clone(), xray.clone())?);
    let admin_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO users(id,username,password_hash,role,quota_bytes,expires_at) VALUES($1,'admin',$2,'admin',0,$3)",
    )
    .bind(admin_id)
    .bind(hash_password("admin-test-password")?)
    .bind(Utc::now() + Duration::days(365))
    .execute(&pool)
    .await?;
    let app = api::router(state.clone()).layer(axum::Extension(axum::extract::ConnectInfo(
        "127.0.0.1:12345".parse::<std::net::SocketAddr>().unwrap(),
    )));

    let login = request(
        "POST",
        "/api/v1/auth/login",
        json!({"username":"admin","password":"admin-test-password"}),
    );
    let response = app.clone().oneshot(login).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let cookie = response
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()?
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let login_body = body(response).await?;
    let csrf = login_body["csrf_token"].as_str().unwrap().to_owned();

    let missing_csrf = request(
        "POST",
        "/api/v1/admin/users",
        json!({"username":"blocked","password":"blocked-test-password","expires_at":Utc::now()+Duration::days(1)}),
    );
    let mut missing_csrf = missing_csrf;
    missing_csrf.headers_mut().insert(header::COOKIE, cookie.parse()?);
    assert_eq!(app.clone().oneshot(missing_csrf).await?.status(), StatusCode::FORBIDDEN);

    let create = authorized(
        request(
            "POST",
            "/api/v1/admin/users",
            json!({"username":"alice","password":"alice-test-password","quota_bytes":1073741824_i64,"expires_at":Utc::now()+Duration::days(30),"language":"en"}),
        ),
        &cookie,
        &csrf,
    );
    let response = app.clone().oneshot(create).await?;
    assert_eq!(response.status(), StatusCode::OK, "{}", body(response).await?);
    let created = body(response).await?;
    let user_id: Uuid = created["user"]["id"].as_str().unwrap().parse()?;
    let identity_before = sqlx::query_as::<_, (Uuid, String)>(
        "SELECT vless_uuid,subscription_token FROM service_identities WHERE user_id=$1",
    )
    .bind(user_id)
    .fetch_one(&pool)
    .await?;

    let update = authorized(
        request(
            "PATCH",
            &format!("/api/v1/admin/users/{user_id}"),
            json!({"quota_bytes":2147483648_i64}),
        ),
        &cookie,
        &csrf,
    );
    assert_eq!(app.clone().oneshot(update).await?.status(), StatusCode::OK);
    let identity_after = sqlx::query_as::<_, (Uuid, String)>(
        "SELECT vless_uuid,subscription_token FROM service_identities WHERE user_id=$1",
    )
    .bind(user_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        identity_before, identity_after,
        "UUID and subscription token must be stable"
    );

    xray.clients
        .lock()
        .unwrap()
        .insert(identity_before.0, (true, XrayTraffic { up: 100, down: 200 }));
    mezd_panel::traffic::sync_all(&state).await?;
    let used = sqlx::query_scalar::<_, i64>("SELECT used_bytes FROM users WHERE id=$1")
        .bind(user_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(used, 300);
    let (first, second) = tokio::join!(
        mezd_panel::traffic::sync_all(&state),
        mezd_panel::traffic::sync_all(&state)
    );
    first?;
    second?;
    let used_again = sqlx::query_scalar::<_, i64>("SELECT used_bytes FROM users WHERE id=$1")
        .bind(user_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(used_again, 300, "an unchanged counter must not be counted twice");
    xray.clients
        .lock()
        .unwrap()
        .insert(identity_before.0, (true, XrayTraffic { up: 50, down: 50 }));
    mezd_panel::traffic::sync_all(&state).await?;
    let used_after_reset = sqlx::query_scalar::<_, i64>("SELECT used_bytes FROM users WHERE id=$1")
        .bind(user_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        used_after_reset, 400,
        "a reset counter adds only the new counter values"
    );
    xray.clients
        .lock()
        .unwrap()
        .insert(identity_before.0, (true, XrayTraffic { up: 100, down: 200 }));
    let reset_request = authorized(
        request(
            "POST",
            &format!("/api/v1/admin/users/{user_id}/reset-traffic"),
            Value::Null,
        ),
        &cookie,
        &csrf,
    );
    let (reset_response, concurrent_sync) = tokio::join!(
        app.clone().oneshot(reset_request),
        mezd_panel::traffic::sync_all(&state)
    );
    concurrent_sync?;
    assert_eq!(reset_response?.status(), StatusCode::OK);
    let used_after_admin_reset = sqlx::query_scalar::<_, i64>("SELECT used_bytes FROM users WHERE id=$1")
        .bind(user_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        used_after_admin_reset, 0,
        "a reset/sync race must never restore stale usage"
    );
    let response = app
        .clone()
        .oneshot(request("GET", &format!("/s/{}", identity_before.1), Value::Null))
        .await?;
    let usage_header = response.headers().get("subscription-userinfo").unwrap().to_str()?;
    assert!(
        usage_header.contains("upload=0; download=0"),
        "subscription usage must be reset with the panel: {usage_header}"
    );

    sqlx::query("UPDATE users SET used_bytes=quota_bytes,enabled=false WHERE id=$1")
        .bind(user_id)
        .execute(&pool)
        .await?;
    let exhausted_patch = authorized(
        request(
            "PATCH",
            &format!("/api/v1/admin/users/{user_id}"),
            json!({"enabled":true}),
        ),
        &cookie,
        &csrf,
    );
    assert_eq!(
        app.clone().oneshot(exhausted_patch).await?.status(),
        StatusCode::CONFLICT
    );
    let still_disabled = sqlx::query_scalar::<_, bool>("SELECT enabled FROM users WHERE id=$1")
        .bind(user_id)
        .fetch_one(&pool)
        .await?;
    assert!(!still_disabled, "PATCH must not re-enable a quota-exhausted user");
    sqlx::query("UPDATE users SET used_bytes=400,enabled=true WHERE id=$1")
        .bind(user_id)
        .execute(&pool)
        .await?;

    let response = app
        .clone()
        .oneshot(request(
            "POST",
            "/api/v1/auth/login",
            json!({"username":"alice","password":"alice-test-password"}),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let user_cookie = response
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()?
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let user_auth = body(response).await?;
    let user_csrf = user_auth["csrf_token"].as_str().unwrap().to_owned();
    let response = app
        .clone()
        .oneshot(request("GET", "/api/v1/me/configs", Value::Null))
        .await?;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let mut configs_request = request("GET", "/api/v1/me/configs", Value::Null);
    configs_request
        .headers_mut()
        .insert(header::COOKIE, user_cookie.parse()?);
    let response = app.clone().oneshot(configs_request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let configs = body(response).await?;
    assert!(configs["direct"]["uri"]
        .as_str()
        .unwrap()
        .contains(&identity_before.0.to_string()));
    assert!(configs["direct"]["uri"].as_str().unwrap().contains("go.mezd.ir"));

    let response = app
        .clone()
        .oneshot(request("GET", &format!("/s/{}", identity_before.1), Value::Null))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let subscription = body(response).await?;
    let decoded = String::from_utf8(STANDARD.decode(subscription.as_str().unwrap())?)?;
    assert!(decoded.contains("go.mezd.ir"));

    let mut forbidden = request("GET", "/api/v1/admin/users", Value::Null);
    forbidden.headers_mut().insert(header::COOKIE, user_cookie.parse()?);
    assert_eq!(app.clone().oneshot(forbidden).await?.status(), StatusCode::FORBIDDEN);

    let nonce = random_token(32);
    sqlx::query("INSERT INTO telegram_link_requests(id,user_id,telegram_id,action,nonce_hash,expires_at) VALUES($1,$2,$3,'link',$4,$5)")
        .bind(Uuid::new_v4()).bind(user_id).bind(123456789_i64).bind(token_hash(&nonce)).bind(Utc::now()+Duration::minutes(10)).execute(&pool).await?;
    let callback = CallbackQuery {
        id: "confirm-link".into(),
        from: TgUser {
            id: 123456789,
            first_name: Some("Alice".into()),
            language_code: Some("en".into()),
        },
        message: None,
        data: Some(format!("link:{nonce}")),
    };
    mezd_panel::telegram::handle_update(
        &state,
        Update {
            update_id: 999001,
            message: None,
            callback_query: Some(callback),
        },
    )
    .await?;
    let linked = sqlx::query_scalar::<_, Option<i64>>("SELECT telegram_id FROM users WHERE id=$1")
        .bind(user_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(linked, Some(123456789));
    let pending = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM telegram_link_requests WHERE user_id=$1 AND consumed_at IS NULL",
    )
    .bind(user_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        pending, 0,
        "successful linking consumes the current and all outstanding requests"
    );

    let nonce = random_token(32);
    sqlx::query("INSERT INTO telegram_link_requests(id,user_id,telegram_id,action,nonce_hash,expires_at) VALUES($1,$2,$3,'link',$4,$5)")
        .bind(Uuid::new_v4()).bind(user_id).bind(123456789_i64).bind(token_hash(&nonce)).bind(Utc::now()+Duration::minutes(10)).execute(&pool).await?;
    let unlink = authorized(
        request("POST", "/api/v1/me/telegram/unlink", Value::Null),
        &user_cookie,
        &user_csrf,
    );
    assert_eq!(app.clone().oneshot(unlink).await?.status(), StatusCode::OK);
    let pending = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM telegram_link_requests WHERE user_id=$1 AND consumed_at IS NULL",
    )
    .bind(user_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(pending, 0, "web unlink revokes all outstanding requests");

    sqlx::query("INSERT INTO telegram_updates(update_id) VALUES(555)")
        .execute(&pool)
        .await?;
    let mut in_progress = request("POST", "/api/v1/telegram/webhook", json!({"update_id":555}));
    in_progress
        .headers_mut()
        .insert("x-telegram-bot-api-secret-token", "test-webhook-secret".parse()?);
    assert_eq!(app.clone().oneshot(in_progress).await?.status(), StatusCode::CONFLICT);
    sqlx::query("UPDATE telegram_updates SET completed_at=now() WHERE update_id=555")
        .execute(&pool)
        .await?;
    let mut completed = request("POST", "/api/v1/telegram/webhook", json!({"update_id":555}));
    completed
        .headers_mut()
        .insert("x-telegram-bot-api-secret-token", "test-webhook-secret".parse()?);
    assert_eq!(app.clone().oneshot(completed).await?.status(), StatusCode::OK);

    let delete = authorized(
        request("DELETE", &format!("/api/v1/admin/users/{user_id}"), Value::Null),
        &cookie,
        &csrf,
    );
    assert_eq!(app.clone().oneshot(delete).await?.status(), StatusCode::OK);
    assert!(
        !xray.clients.lock().unwrap().contains_key(&identity_before.0),
        "deletion must remove the upstream client"
    );
    let remaining = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM users WHERE id=$1")
        .bind(user_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(remaining, 0);
    Ok(())
}

fn configure_env(database_url: &str) {
    let values = [
        ("APP_ENV", "development"),
        ("APP_BIND", "127.0.0.1:0"),
        ("APP_PUBLIC_URL", "http://localhost:8080"),
        ("APP_SECURE_COOKIES", "false"),
        ("APP_TRUST_PROXY", "false"),
        ("XRAY_BASE_URL", "http://127.0.0.1:2053"),
        ("XRAY_USERNAME", "test"),
        ("XRAY_PASSWORD", "test-password"),
        ("XRAY_INBOUND_ID", "1"),
        ("TELEGRAM_WEBHOOK_SECRET", "test-webhook-secret"),
        ("TUNNEL_INGEST_SECRET", "test-tunnel-secret"),
        ("DIRECT_HOST", "go.mezd.ir"),
        ("TUNNEL_UPSTREAM_HOST", "t.go.mezd.ir"),
        ("AI_ASSISTANT_ENABLED", "false"),
    ];
    for (key, value) in values {
        std::env::set_var(key, value)
    }
    std::env::set_var("DATABASE_URL", database_url);
}
fn request(method: &str, path: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(if body.is_null() {
            String::new()
        } else {
            body.to_string()
        }))
        .unwrap()
}
fn authorized(mut request: Request<Body>, cookie: &str, csrf: &str) -> Request<Body> {
    request.headers_mut().insert(header::COOKIE, cookie.parse().unwrap());
    request.headers_mut().insert("x-csrf-token", csrf.parse().unwrap());
    request
}
async fn body(response: axum::response::Response) -> anyhow::Result<Value> {
    let bytes = to_bytes(response.into_body(), 2 * 1024 * 1024).await?;
    if bytes.is_empty() {
        return Ok(Value::Null);
    }
    Ok(serde_json::from_slice(&bytes).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned())))
}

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
    let parsed_database_url = url::Url::parse(&database_url)?;
    assert_eq!(
        parsed_database_url.path(),
        "/mezd_test",
        "refusing to reset a database whose exact path is not /mezd_test"
    );
    let loopback = parsed_database_url.host_str() == Some("localhost")
        || parsed_database_url
            .host_str()
            .and_then(|host| host.parse::<std::net::IpAddr>().ok())
            .is_some_and(|host| host.is_loopback());
    assert!(loopback, "refusing to reset a non-loopback test database");
    configure_env(&database_url);
    let pool = PgPoolOptions::new().max_connections(5).connect(&database_url).await?;
    sqlx::query("DROP SCHEMA public CASCADE").execute(&pool).await?;
    sqlx::query("CREATE SCHEMA public").execute(&pool).await?;
    for statement in [
        "CREATE TABLE users(id INTEGER)",
        "CREATE TABLE service_identities(id INTEGER)",
        "CREATE TABLE sessions(id INTEGER)",
        "CREATE TABLE traffic_state(id INTEGER)",
    ] {
        sqlx::query(statement).execute(&pool).await?;
    }
    assert!(
        mezd_panel::migrations::run(&pool).await.is_err(),
        "four prototype tables must not suppress the rest of the initial migration"
    );
    sqlx::query("DROP SCHEMA public CASCADE").execute(&pool).await?;
    sqlx::query("CREATE SCHEMA public").execute(&pool).await?;
    mezd_panel::migrations::run(&pool).await?;
    let fresh_version = sqlx::query_scalar::<_, i64>("SELECT MAX(version) FROM schema_migrations")
        .fetch_one(&pool)
        .await?;
    assert_eq!(fresh_version, 5);

    // Exercise an actual v4 -> v5 upgrade, including legacy incident backfill,
    // rather than relying only on a fresh schema created entirely by v5.
    sqlx::query("DROP SCHEMA public CASCADE").execute(&pool).await?;
    sqlx::query("CREATE SCHEMA public").execute(&pool).await?;
    for sql in [
        include_str!("../migrations/0001_initial.sql"),
        include_str!("../migrations/0002_accounted_usage.sql"),
        include_str!("../migrations/0003_telegram_updates.sql"),
        include_str!("../migrations/0004_notification_delivery.sql"),
    ] {
        sqlx::raw_sql(sql).execute(&pool).await?;
    }
    sqlx::query("CREATE TABLE schema_migrations(version BIGINT PRIMARY KEY,name TEXT NOT NULL,applied_at TIMESTAMPTZ NOT NULL DEFAULT now())")
        .execute(&pool)
        .await?;
    for version in 1_i64..=4 {
        sqlx::query("INSERT INTO schema_migrations(version,name) VALUES($1,$2)")
            .bind(version)
            .bind(format!("v{version}"))
            .execute(&pool)
            .await?;
    }
    let legacy_id = Uuid::new_v4();
    let legacy_hostname = format!("{}.trycloudflare.com", Uuid::new_v4().simple());
    sqlx::query("INSERT INTO tunnel_endpoints(id,quick_hostname,upstream_hostname,status,activated_at) VALUES($1,$2,'t.go.mezd.ir','active',now())")
        .bind(legacy_id)
        .bind(&legacy_hostname)
        .execute(&pool)
        .await?;
    let legacy_incident_id = Uuid::new_v4();
    sqlx::query("INSERT INTO incidents(id,kind,severity,status,sanitized_context) VALUES($1,'quick_tunnel_unhealthy','critical','open',$2)")
        .bind(legacy_incident_id)
        .bind(json!({"hostname":legacy_hostname}))
        .execute(&pool)
        .await?;
    mezd_panel::migrations::run(&pool).await?;
    let backfilled_endpoint =
        sqlx::query_scalar::<_, String>("SELECT sanitized_context->>'endpoint_id' FROM incidents WHERE id=$1")
            .bind(legacy_incident_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(backfilled_endpoint, legacy_id.to_string());
    let legacy_endpoint =
        sqlx::query_as::<_, mezd_panel::domain::TunnelEndpoint>("SELECT * FROM tunnel_endpoints WHERE id=$1")
            .bind(legacy_id)
            .fetch_one(&pool)
            .await?;
    assert!(mezd_panel::tunnel::record_probe_success(&pool, &legacy_endpoint).await?);
    let legacy_status = sqlx::query_scalar::<_, String>("SELECT status FROM incidents WHERE id=$1")
        .bind(legacy_incident_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(legacy_status, "resolved");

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

    let malformed = Request::builder()
        .method("POST")
        .uri("/api/v1/auth/login")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{"))?;
    let response = app.clone().oneshot(malformed).await?;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let error = body(response).await?;
    assert_eq!(error["error"]["code"], "bad_request");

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
    xray.clients
        .lock()
        .unwrap()
        .insert(identity_before.0, (true, XrayTraffic { up: 150, down: 300 }));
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
    assert_eq!(
        used_again, 450,
        "concurrent polls must account for exactly one 150-byte delta"
    );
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
        used_after_reset, 550,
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

    sqlx::query("UPDATE users SET used_bytes=quota_bytes,enabled=true WHERE id=$1")
        .bind(user_id)
        .execute(&pool)
        .await?;
    mezd_panel::traffic::enforce_limits(&state).await?;
    let still_disabled = sqlx::query_scalar::<_, bool>("SELECT enabled FROM users WHERE id=$1")
        .bind(user_id)
        .fetch_one(&pool)
        .await?;
    assert!(!still_disabled, "quota enforcement must disable the local user");
    assert!(
        !xray.clients.lock().unwrap().get(&identity_before.0).unwrap().0,
        "quota enforcement must disable the upstream UUID"
    );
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
    sqlx::query("UPDATE users SET used_bytes=400 WHERE id=$1")
        .bind(user_id)
        .execute(&pool)
        .await?;
    let enable = authorized(
        request("POST", &format!("/api/v1/admin/users/{user_id}/enable"), Value::Null),
        &cookie,
        &csrf,
    );
    assert_eq!(app.clone().oneshot(enable).await?.status(), StatusCode::OK);
    let identity_after_enable = sqlx::query_as::<_, (Uuid, String)>(
        "SELECT vless_uuid,subscription_token FROM service_identities WHERE user_id=$1",
    )
    .bind(user_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(identity_before, identity_after_enable);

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

    let reset_password = authorized(
        request(
            "POST",
            &format!("/api/v1/admin/users/{user_id}/password"),
            json!({"new_password":"alice-renewed-password"}),
        ),
        &cookie,
        &csrf,
    );
    assert_eq!(app.clone().oneshot(reset_password).await?.status(), StatusCode::OK);
    let mut old_session = request("GET", "/api/v1/auth/me", Value::Null);
    old_session.headers_mut().insert(header::COOKIE, user_cookie.parse()?);
    assert_eq!(
        app.clone().oneshot(old_session).await?.status(),
        StatusCode::UNAUTHORIZED,
        "a password reset must revoke every existing session"
    );
    let response = app
        .clone()
        .oneshot(request(
            "POST",
            "/api/v1/auth/login",
            json!({"username":"alice","password":"alice-renewed-password"}),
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
    let identity_after_password = sqlx::query_as::<_, (Uuid, String)>(
        "SELECT vless_uuid,subscription_token FROM service_identities WHERE user_id=$1",
    )
    .bind(user_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(identity_before, identity_after_password);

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

    let linked_record = mezd_panel::auth::find_user(&pool, user_id).await?.unwrap();
    assert!(
        mezd_panel::telegram::create_link_request(&state, &linked_record, 987654321)
            .await
            .is_err(),
        "an already-linked account must not create a replacement link request"
    );
    let stale_link_nonce = random_token(32);
    sqlx::query("INSERT INTO telegram_link_requests(id,user_id,telegram_id,action,nonce_hash,expires_at) VALUES($1,$2,$3,'link',$4,$5)")
        .bind(Uuid::new_v4()).bind(user_id).bind(987654321_i64).bind(token_hash(&stale_link_nonce)).bind(Utc::now()+Duration::minutes(10)).execute(&pool).await?;
    let unlink_nonce = random_token(32);
    sqlx::query("INSERT INTO telegram_link_requests(id,user_id,telegram_id,action,nonce_hash,expires_at) VALUES($1,$2,$3,'unlink',$4,$5)")
        .bind(Uuid::new_v4()).bind(user_id).bind(123456789_i64).bind(token_hash(&unlink_nonce)).bind(Utc::now()+Duration::minutes(10)).execute(&pool).await?;
    mezd_panel::telegram::handle_update(
        &state,
        Update {
            update_id: 999002,
            message: None,
            callback_query: Some(CallbackQuery {
                id: "confirm-unlink".into(),
                from: TgUser {
                    id: 123456789,
                    first_name: Some("Alice".into()),
                    language_code: Some("en".into()),
                },
                message: None,
                data: Some(format!("unlink:{unlink_nonce}")),
            }),
        },
    )
    .await?;
    let linked = sqlx::query_scalar::<_, Option<i64>>("SELECT telegram_id FROM users WHERE id=$1")
        .bind(user_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(linked, None);
    // Replaying the pre-unlink link nonce must be a terminal no-op, not a way to
    // restore the revoked Telegram trust relationship.
    mezd_panel::telegram::handle_update(
        &state,
        Update {
            update_id: 999003,
            message: None,
            callback_query: Some(CallbackQuery {
                id: "replay-stale-link".into(),
                from: TgUser {
                    id: 987654321,
                    first_name: Some("Mallory".into()),
                    language_code: Some("en".into()),
                },
                message: None,
                data: Some(format!("link:{stale_link_nonce}")),
            }),
        },
    )
    .await?;
    let linked = sqlx::query_scalar::<_, Option<i64>>("SELECT telegram_id FROM users WHERE id=$1")
        .bind(user_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        linked, None,
        "Telegram unlink must consume every outstanding link nonce"
    );

    // Link once more so the independent web-unlink invalidation path is also
    // exercised with a real current binding.
    let nonce = random_token(32);
    sqlx::query("INSERT INTO telegram_link_requests(id,user_id,telegram_id,action,nonce_hash,expires_at) VALUES($1,$2,$3,'link',$4,$5)")
        .bind(Uuid::new_v4()).bind(user_id).bind(123456789_i64).bind(token_hash(&nonce)).bind(Utc::now()+Duration::minutes(10)).execute(&pool).await?;
    mezd_panel::telegram::handle_update(
        &state,
        Update {
            update_id: 999004,
            message: None,
            callback_query: Some(CallbackQuery {
                id: "confirm-second-link".into(),
                from: TgUser {
                    id: 123456789,
                    first_name: Some("Alice".into()),
                    language_code: Some("en".into()),
                },
                message: None,
                data: Some(format!("link:{nonce}")),
            }),
        },
    )
    .await?;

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

    sqlx::query("UPDATE users SET expires_at=$2,enabled=true WHERE id=$1")
        .bind(user_id)
        .bind(Utc::now() - Duration::minutes(1))
        .execute(&pool)
        .await?;
    mezd_panel::traffic::enforce_limits(&state).await?;
    assert!(
        !xray.clients.lock().unwrap().get(&identity_before.0).unwrap().0,
        "expiry enforcement must disable the upstream UUID"
    );
    let extend = authorized(
        request(
            "PATCH",
            &format!("/api/v1/admin/users/{user_id}"),
            json!({"expires_at":Utc::now()+Duration::days(30),"enabled":true}),
        ),
        &cookie,
        &csrf,
    );
    assert_eq!(app.clone().oneshot(extend).await?.status(), StatusCode::OK);
    let identity_after_expiry = sqlx::query_as::<_, (Uuid, String)>(
        "SELECT vless_uuid,subscription_token FROM service_identities WHERE user_id=$1",
    )
    .bind(user_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(identity_before, identity_after_expiry);

    sqlx::query("INSERT INTO top_sites(rank,domain) VALUES(1,'example.com')")
        .execute(&pool)
        .await?;
    let mut domain_events = HashMap::new();
    domain_events.insert((user_id, "Example.COM.".to_owned()), 2_i64);
    domain_events.insert((user_id, "example.com".to_owned()), 1_i64);
    domain_events.insert((user_id, "not-listed.invalid".to_owned()), 50_i64);
    let deleted_user_id = Uuid::new_v4();
    domain_events.insert((deleted_user_id, "example.com".to_owned()), 100_i64);
    mezd_panel::traffic::record_domain_events(&pool, &domain_events).await?;
    domain_events.clear();
    domain_events.insert((user_id, "example.com".to_owned()), 2_i64);
    mezd_panel::traffic::record_domain_events(&pool, &domain_events).await?;
    let connections = sqlx::query_scalar::<_, i64>(
        "SELECT connections FROM domain_usage_hourly WHERE user_id=$1 AND domain='example.com'",
    )
    .bind(user_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        connections, 5,
        "normalized batches must aggregate connections exactly once"
    );
    let unlisted =
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM domain_usage_hourly WHERE domain='not-listed.invalid'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(unlisted, 0);
    let deleted_events = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM domain_usage_hourly WHERE user_id=$1")
        .bind(deleted_user_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        deleted_events, 0,
        "stale identities must not reject valid users' batches"
    );

    let delayed_old = sqlx::query_as::<_, mezd_panel::domain::TunnelEndpoint>(
        "INSERT INTO tunnel_endpoints(id,quick_hostname,upstream_hostname,status) VALUES($1,$2,'t.go.mezd.ir','probing') RETURNING *",
    )
    .bind(Uuid::new_v4())
    .bind(format!("{}.trycloudflare.com", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    let delayed_new = sqlx::query_as::<_, mezd_panel::domain::TunnelEndpoint>(
        "INSERT INTO tunnel_endpoints(id,quick_hostname,upstream_hostname,status) VALUES($1,$2,'t.go.mezd.ir','probing') RETURNING *",
    )
    .bind(Uuid::new_v4())
    .bind(format!("{}.trycloudflare.com", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    assert!(delayed_new.generation > delayed_old.generation);
    mezd_panel::tunnel::activate_probed(&state, &delayed_new).await?;
    assert!(
        mezd_panel::tunnel::activate_probed(&state, &delayed_old).await.is_err(),
        "a delayed older probe must not replace a newer active tunnel"
    );
    assert_eq!(mezd_panel::tunnel::active(&pool).await?.unwrap().id, delayed_new.id);
    for newer_status in ["failed", "probing"] {
        let healthy = sqlx::query_as::<_, mezd_panel::domain::TunnelEndpoint>(
            "INSERT INTO tunnel_endpoints(id,quick_hostname,upstream_hostname,status) VALUES($1,$2,'t.go.mezd.ir','probing') RETURNING *",
        )
        .bind(Uuid::new_v4())
        .bind(format!("{}.trycloudflare.com", Uuid::new_v4().simple()))
        .fetch_one(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO tunnel_endpoints(id,quick_hostname,upstream_hostname,status) VALUES($1,$2,'t.go.mezd.ir',$3)",
        )
        .bind(Uuid::new_v4())
        .bind(format!("{}.trycloudflare.com", Uuid::new_v4().simple()))
        .bind(newer_status)
        .execute(&pool)
        .await?;
        mezd_panel::tunnel::activate_probed(&state, &healthy).await?;
        assert_eq!(
            mezd_panel::tunnel::active(&pool).await?.unwrap().id,
            healthy.id,
            "a {newer_status} newer request must not suppress an earlier healthy candidate"
        );
    }
    sqlx::query("UPDATE tunnel_endpoints SET status='retired',retired_at=now() WHERE status='active'")
        .execute(&pool)
        .await?;

    let old_hostname = format!("{}.trycloudflare.com", Uuid::new_v4().simple());
    let old_endpoint = sqlx::query_as::<_, mezd_panel::domain::TunnelEndpoint>(
        "INSERT INTO tunnel_endpoints(id,quick_hostname,upstream_hostname,status,activated_at) VALUES($1,$2,'t.go.mezd.ir','active',now()) RETURNING *",
    )
    .bind(Uuid::new_v4())
    .bind(&old_hostname)
    .fetch_one(&pool)
    .await?;
    sqlx::query("UPDATE tunnel_endpoints SET status='retired',retired_at=now() WHERE id=$1")
        .bind(old_endpoint.id)
        .execute(&pool)
        .await?;
    let new_hostname = format!("{}.trycloudflare.com", Uuid::new_v4().simple());
    let new_endpoint = sqlx::query_as::<_, mezd_panel::domain::TunnelEndpoint>(
        "INSERT INTO tunnel_endpoints(id,quick_hostname,upstream_hostname,status,activated_at) VALUES($1,$2,'t.go.mezd.ir','active',now()) RETURNING *",
    )
    .bind(Uuid::new_v4())
    .bind(&new_hostname)
    .fetch_one(&pool)
    .await?;
    assert!(new_endpoint.generation > old_endpoint.generation);
    assert!(
        mezd_panel::tunnel::ingest(
            &state,
            mezd_panel::tunnel::TunnelIngestRequest {
                quick_hostname: old_hostname,
                action_run_id: None
            },
        )
        .await
        .is_err(),
        "a retired Quick hostname must not be reactivated by a replay"
    );
    assert!(!mezd_panel::tunnel::retire(&pool, &old_endpoint).await?);
    assert!(!mezd_panel::tunnel::record_probe_success(&pool, &old_endpoint).await?);
    let active = mezd_panel::tunnel::active(&pool).await?.unwrap();
    assert_eq!(
        active.id, new_endpoint.id,
        "stale probe results must not retire a newer tunnel"
    );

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

    let oversized_username = format!("x{}", "a".repeat(100_000));
    let response = app
        .clone()
        .oneshot(request(
            "POST",
            "/api/v1/auth/login",
            json!({"username":oversized_username,"password":"wrong-password"}),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    for index in 0..4 {
        let response = app
            .clone()
            .oneshot(request(
                "POST",
                "/api/v1/auth/login",
                json!({"username":format!("missing{index}"),"password":"wrong-password"}),
            ))
            .await?;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
    let response = app
        .clone()
        .oneshot(request(
            "POST",
            "/api/v1/auth/login",
            json!({"username":"admin","password":"admin-test-password"}),
        ))
        .await?;
    assert_eq!(
        response.status(),
        StatusCode::TOO_MANY_REQUESTS,
        "failures across rotating usernames must share an IP-only cooldown"
    );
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

use async_trait::async_trait;
use axum::{
    body::{to_bytes, Body},
    http::{header, Request, StatusCode},
};
use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine as _,
};
use chrono::{Duration, Utc};
use mezd_panel::{
    api,
    domain::{ServiceIdentity, UserRecord},
    masterdnsvpn::{CompositeService, MasterDnsVpnService},
    security::{hash_password, random_token, token_hash},
    telegram::{CallbackQuery, TgUser, Update},
    xray::{ProtocolTraffic, ProxyProtocol, XrayService, XrayTraffic},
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
    protocol_clients: Mutex<HashMap<Uuid, Vec<ProtocolTraffic>>>,
    reset_failures: Mutex<HashMap<ProxyProtocol, usize>>,
    fail_next_set_enabled: Mutex<bool>,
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
        let mut fail = self.fail_next_set_enabled.lock().unwrap();
        if *fail {
            *fail = false;
            return Err(mezd_panel::AppError::Upstream(
                "synthetic set-enabled transport failure".into(),
            ));
        }
        drop(fail);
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
    async fn traffic_by_protocol(&self, identity: &ServiceIdentity) -> AppResult<Vec<ProtocolTraffic>> {
        if let Some(traffic) = self.protocol_clients.lock().unwrap().get(&identity.vless_uuid).cloned() {
            return Ok(traffic);
        }
        let traffic = self.traffic(identity).await?;
        Ok(vec![ProtocolTraffic {
            protocol: ProxyProtocol::Vless,
            up: traffic.up,
            down: traffic.down,
        }])
    }
    async fn reset_traffic(&self, identity: &ServiceIdentity) -> AppResult<()> {
        self.clients
            .lock()
            .unwrap()
            .entry(identity.vless_uuid)
            .and_modify(|v| v.1 = XrayTraffic::default());
        Ok(())
    }

    async fn reset_protocol_traffic(&self, identity: &ServiceIdentity, protocol: ProxyProtocol) -> AppResult<()> {
        {
            let mut failures = self.reset_failures.lock().unwrap();
            if let Some(remaining) = failures.get_mut(&protocol) {
                if *remaining > 0 {
                    *remaining -= 1;
                    return Err(mezd_panel::AppError::Upstream(format!(
                        "synthetic {} reset failure",
                        protocol.as_str()
                    )));
                }
            }
        }
        if protocol == ProxyProtocol::Vless {
            self.reset_traffic(identity).await?;
        }
        if let Some(counters) = self.protocol_clients.lock().unwrap().get_mut(&identity.vless_uuid) {
            for counter in counters.iter_mut().filter(|counter| counter.protocol == protocol) {
                counter.up = 0;
                counter.down = 0;
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct MockMasterDns {
    clients: Mutex<HashMap<Uuid, (bool, XrayTraffic)>>,
    ports: Mutex<HashMap<Uuid, i32>>,
}

#[async_trait]
impl MasterDnsVpnService for MockMasterDns {
    async fn sync_user(&self, user: &UserRecord, identity: &ServiceIdentity) -> AppResult<()> {
        self.clients
            .lock()
            .unwrap()
            .insert(identity.user_id, (user.enabled, XrayTraffic::default()));
        self.ports
            .lock()
            .unwrap()
            .insert(identity.user_id, identity.masterdnsvpn_port);
        Ok(())
    }

    async fn set_enabled(&self, _user: &UserRecord, identity: &ServiceIdentity, enabled: bool) -> AppResult<()> {
        self.clients
            .lock()
            .unwrap()
            .entry(identity.user_id)
            .and_modify(|value| value.0 = enabled);
        Ok(())
    }

    async fn delete_user(&self, identity: &ServiceIdentity) -> AppResult<()> {
        self.clients.lock().unwrap().remove(&identity.user_id);
        self.ports.lock().unwrap().remove(&identity.user_id);
        Ok(())
    }

    async fn traffic(&self, identity: &ServiceIdentity) -> AppResult<XrayTraffic> {
        Ok(self
            .clients
            .lock()
            .unwrap()
            .get(&identity.user_id)
            .map(|value| value.1)
            .unwrap_or_default())
    }

    async fn reset_traffic(&self, identity: &ServiceIdentity) -> AppResult<()> {
        self.clients
            .lock()
            .unwrap()
            .entry(identity.user_id)
            .and_modify(|value| value.1 = XrayTraffic::default());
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
    assert_eq!(fresh_version, 6);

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
    let legacy_users = [Uuid::new_v4(), Uuid::new_v4()];
    for (index, legacy_user_id) in legacy_users.iter().enumerate() {
        sqlx::query("INSERT INTO users(id,username,password_hash,role,quota_bytes,expires_at) VALUES($1,$2,'legacy-hash','user',1000,$3)")
            .bind(legacy_user_id)
            .bind(format!("legacy{index}"))
            .bind(Utc::now() + Duration::days(30))
            .execute(&pool)
            .await?;
        sqlx::query(
            "INSERT INTO service_identities(user_id,vless_uuid,subscription_token,ws_path) VALUES($1,$2,$3,'/ws')",
        )
        .bind(legacy_user_id)
        .bind(Uuid::new_v4())
        .bind(random_token(32))
        .execute(&pool)
        .await?;
        sqlx::query("INSERT INTO traffic_state(user_id,xray_up,xray_down,initialized) VALUES($1,111,222,true)")
            .bind(legacy_user_id)
            .execute(&pool)
            .await?;
    }
    sqlx::query("INSERT INTO sessions(id,token_hash,csrf_token,user_id,expires_at) VALUES($1,$2,'legacy-csrf',$3,$4)")
        .bind(Uuid::new_v4())
        .bind(token_hash("legacy-test-session"))
        .bind(legacy_users[0])
        .bind(Utc::now() + Duration::days(1))
        .execute(&pool)
        .await?;
    mezd_panel::migrations::run(&pool).await?;
    let backfilled = sqlx::query_as::<_, (i64, i64, i64, i32, i32, i32, i32)>(
        "SELECT count(*),count(DISTINCT masterdnsvpn_port),count(DISTINCT masterdnsvpn_key),min(masterdnsvpn_port),max(masterdnsvpn_port),min(length(masterdnsvpn_key)),max(length(masterdnsvpn_key)) FROM service_identities",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(backfilled, (2, 2, 2, 20000, 20001, 32, 32));
    let next_port = sqlx::query_scalar::<_, i32>("SELECT next_port FROM masterdnsvpn_port_allocator")
        .fetch_one(&pool)
        .await?;
    assert_eq!(next_port, 20002);
    let dormant_port = mezd_panel::masterdnsvpn::port_for_new_identity(&pool, false).await?;
    let allocator_after_dormant = sqlx::query_scalar::<_, i32>("SELECT next_port FROM masterdnsvpn_port_allocator")
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        allocator_after_dormant, next_port,
        "disabled MasterDnsVPN must not consume live reservations"
    );
    assert!(!(20000..20002).contains(&dormant_port));

    let legacy_baseline = sqlx::query_as::<_, (i64, i64, bool)>(
        "SELECT xray_up,xray_down,initialized FROM protocol_traffic_state WHERE user_id=$1 AND protocol='vless'",
    )
    .bind(legacy_users[0])
    .fetch_one(&pool)
    .await?;
    assert_eq!(legacy_baseline, (111, 222, true));
    let legacy_auth_method = sqlx::query_scalar::<_, String>("SELECT auth_method FROM sessions WHERE user_id=$1")
        .bind(legacy_users[0])
        .fetch_one(&pool)
        .await?;
    assert_eq!(legacy_auth_method, "cookie");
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
    let masterdnsvpn = Arc::new(MockMasterDns::default());
    let service = Arc::new(CompositeService {
        xray: xray.clone(),
        masterdnsvpn: masterdnsvpn.clone(),
    });
    let state = Arc::new(AppState::new(config, pool.clone(), service)?);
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

    sqlx::raw_sql(
        "CREATE FUNCTION reject_ai_message_test() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'synthetic AI insert failure'; END; $$; CREATE TRIGGER reject_ai_message_test BEFORE INSERT ON ai_messages FOR EACH ROW EXECUTE FUNCTION reject_ai_message_test()",
    )
    .execute(&pool)
    .await?;
    let ai_request = authorized(
        request(
            "POST",
            "/api/v1/admin/ai/chat",
            json!({"message":"How do quotas work?","language":"en"}),
        ),
        &cookie,
        &csrf,
    );
    assert_eq!(
        app.clone().oneshot(ai_request).await?.status(),
        StatusCode::INTERNAL_SERVER_ERROR
    );
    let conversations = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM ai_conversations")
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        conversations, 0,
        "conversation creation must roll back with its first message"
    );
    sqlx::raw_sql("DROP TRIGGER reject_ai_message_test ON ai_messages; DROP FUNCTION reject_ai_message_test()")
        .execute(&pool)
        .await?;
    // The failed AI insert above already consumed one unit of the 20-request
    // budget; consume the remaining 19 so the next request is rate limited.
    for _ in 0..19 {
        state
            .link_limiter
            .consume_checked(
                &format!("ai:{admin_id}"),
                20,
                std::time::Duration::from_secs(60),
                std::time::Duration::from_secs(300),
            )
            .unwrap();
    }
    let limited_ai = authorized(
        request(
            "POST",
            "/api/v1/admin/ai/chat",
            json!({"message":"How do quotas work?","language":"en"}),
        ),
        &cookie,
        &csrf,
    );
    assert_eq!(
        app.clone().oneshot(limited_ai).await?.status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    let conversations = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM ai_conversations")
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        conversations, 0,
        "the AI limiter must run before any conversation write"
    );

    for attempt in 0..6 {
        let invalid_link = authorized(
            request("POST", "/api/v1/me/telegram/link", json!({"telegram_id":-1})),
            &cookie,
            &csrf,
        );
        let response = app.clone().oneshot(invalid_link).await?;
        assert_eq!(
            response.status(),
            if attempt < 5 {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::TOO_MANY_REQUESTS
            },
            "every Telegram link attempt must consume the per-user budget"
        );
    }
    let link_requests = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM telegram_link_requests")
        .fetch_one(&pool)
        .await?;
    assert_eq!(link_requests, 0);

    let response = app
        .clone()
        .oneshot(request(
            "POST",
            "/api/v1/app/auth/login",
            json!({"username":"admin","password":"admin-test-password","device_name":"Admin phone"}),
        ))
        .await?;
    assert_eq!(
        response.status(),
        StatusCode::UNAUTHORIZED,
        "native app login must not expose a valid-administrator oracle"
    );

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
    let before_failed_create = sqlx::query_scalar::<_, i32>("SELECT next_port FROM masterdnsvpn_port_allocator")
        .fetch_one(&pool)
        .await?;
    let duplicate = authorized(
        request(
            "POST",
            "/api/v1/admin/users",
            json!({"username":"alice","password":"duplicate-test-password","quota_bytes":0,"expires_at":Utc::now()+Duration::days(30),"language":"en"}),
        ),
        &cookie,
        &csrf,
    );
    assert_eq!(app.clone().oneshot(duplicate).await?.status(), StatusCode::CONFLICT);
    let after_failed_create = sqlx::query_scalar::<_, i32>("SELECT next_port FROM masterdnsvpn_port_allocator")
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        after_failed_create,
        before_failed_create + 1,
        "a rolled-back creation must consume its committed port reservation"
    );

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

    let create_multi = authorized(
        request(
            "POST",
            "/api/v1/admin/users",
            json!({"username":"multiproto","password":"multi-test-password","quota_bytes":0,"expires_at":Utc::now()+Duration::days(30),"language":"en"}),
        ),
        &cookie,
        &csrf,
    );
    let response = app.clone().oneshot(create_multi).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let multi_user = body(response).await?;
    let multi_user_id: Uuid = multi_user["user"]["id"].as_str().unwrap().parse()?;
    let multi_uuid = sqlx::query_scalar::<_, Uuid>("SELECT vless_uuid FROM service_identities WHERE user_id=$1")
        .bind(multi_user_id)
        .fetch_one(&pool)
        .await?;
    xray.protocol_clients.lock().unwrap().insert(
        multi_uuid,
        vec![
            ProtocolTraffic {
                protocol: ProxyProtocol::Vless,
                up: 100,
                down: 200,
            },
            ProtocolTraffic {
                protocol: ProxyProtocol::Vmess,
                up: 50,
                down: 50,
            },
            ProtocolTraffic {
                protocol: ProxyProtocol::Trojan,
                up: 20,
                down: 30,
            },
        ],
    );
    mezd_panel::traffic::sync_all(&state).await?;
    let multi_used = sqlx::query_scalar::<_, i64>("SELECT used_bytes FROM users WHERE id=$1")
        .bind(multi_user_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(multi_used, 450);
    xray.protocol_clients.lock().unwrap().insert(
        multi_uuid,
        vec![
            ProtocolTraffic {
                protocol: ProxyProtocol::Vless,
                up: 100,
                down: 200,
            },
            ProtocolTraffic {
                protocol: ProxyProtocol::Vmess,
                up: 5,
                down: 5,
            },
            ProtocolTraffic {
                protocol: ProxyProtocol::Trojan,
                up: 20,
                down: 30,
            },
        ],
    );
    mezd_panel::traffic::sync_all(&state).await?;
    let multi_used = sqlx::query_scalar::<_, i64>("SELECT used_bytes FROM users WHERE id=$1")
        .bind(multi_user_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        multi_used, 460,
        "only the reset VMess counter contributes its new values"
    );
    xray.protocol_clients.lock().unwrap().insert(
        multi_uuid,
        vec![
            ProtocolTraffic {
                protocol: ProxyProtocol::Vless,
                up: 110,
                down: 210,
            },
            ProtocolTraffic {
                protocol: ProxyProtocol::Vmess,
                up: 5,
                down: 5,
            },
            ProtocolTraffic {
                protocol: ProxyProtocol::Trojan,
                up: 20,
                down: 30,
            },
        ],
    );
    mezd_panel::traffic::sync_all(&state).await?;
    let multi_used = sqlx::query_scalar::<_, i64>("SELECT used_bytes FROM users WHERE id=$1")
        .bind(multi_user_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(multi_used, 480, "other protocol baselines remain independent");
    masterdnsvpn
        .clients
        .lock()
        .unwrap()
        .insert(multi_user_id, (true, XrayTraffic { up: 7, down: 9 }));
    mezd_panel::traffic::sync_all(&state).await?;
    let multi_used = sqlx::query_scalar::<_, i64>("SELECT used_bytes FROM users WHERE id=$1")
        .bind(multi_user_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(multi_used, 496, "MasterDnsVPN network counters join the same quota");
    masterdnsvpn
        .clients
        .lock()
        .unwrap()
        .insert(multi_user_id, (true, XrayTraffic { up: 2, down: 3 }));
    mezd_panel::traffic::sync_all(&state).await?;
    let multi_used = sqlx::query_scalar::<_, i64>("SELECT used_bytes FROM users WHERE id=$1")
        .bind(multi_user_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(multi_used, 501, "MasterDnsVPN reset is independent of Xray baselines");

    sqlx::query("UPDATE users SET used_bytes=1000 WHERE id=$1")
        .bind(multi_user_id)
        .execute(&pool)
        .await?;
    xray.reset_failures.lock().unwrap().insert(ProxyProtocol::Vmess, 1);
    let partial_reset = authorized(
        request(
            "POST",
            &format!("/api/v1/admin/users/{multi_user_id}/reset-traffic"),
            Value::Null,
        ),
        &cookie,
        &csrf,
    );
    let response = app.clone().oneshot(partial_reset).await?;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let public_error = body(response).await?;
    assert_eq!(
        public_error["error"]["message"],
        "An upstream service is temporarily unavailable"
    );
    assert!(!public_error.to_string().contains("synthetic"));
    let used_after_partial = sqlx::query_scalar::<_, i64>("SELECT used_bytes FROM users WHERE id=$1")
        .bind(multi_user_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        used_after_partial, 1000,
        "a partial reset must not claim that all usage was cleared"
    );
    let vless_baseline = sqlx::query_as::<_, (i64, i64, bool)>(
        "SELECT xray_up,xray_down,initialized FROM protocol_traffic_state WHERE user_id=$1 AND protocol='vless'",
    )
    .bind(multi_user_id)
    .fetch_one(&pool)
    .await?;
    let vmess_baseline = sqlx::query_as::<_, (i64, i64, bool)>(
        "SELECT xray_up,xray_down,initialized FROM protocol_traffic_state WHERE user_id=$1 AND protocol='vmess'",
    )
    .bind(multi_user_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(vless_baseline, (0, 0, true));
    assert_eq!(
        vmess_baseline,
        (5, 5, true),
        "the failed protocol retains its old baseline"
    );
    xray.protocol_clients.lock().unwrap().insert(
        multi_uuid,
        vec![
            ProtocolTraffic {
                protocol: ProxyProtocol::Vless,
                up: 6,
                down: 2,
            },
            ProtocolTraffic {
                protocol: ProxyProtocol::Vmess,
                up: 8,
                down: 7,
            },
            ProtocolTraffic {
                protocol: ProxyProtocol::Trojan,
                up: 2,
                down: 1,
            },
        ],
    );
    mezd_panel::traffic::sync_counters(&state).await?;
    let reconciled_usage = sqlx::query_scalar::<_, i64>("SELECT used_bytes FROM users WHERE id=$1")
        .bind(multi_user_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        reconciled_usage, 1016,
        "only post-reset deltas are added after partial failure"
    );

    *xray.fail_next_set_enabled.lock().unwrap() = true;
    let failed_disable = authorized(
        request(
            "POST",
            &format!("/api/v1/admin/users/{multi_user_id}/disable"),
            Value::Null,
        ),
        &cookie,
        &csrf,
    );
    assert_eq!(
        app.clone().oneshot(failed_disable).await?.status(),
        StatusCode::BAD_GATEWAY
    );
    let drift = sqlx::query_scalar::<_, Option<bool>>(
        "SELECT (sanitized_context->>'fail_closed_compensation_succeeded')::boolean FROM incidents WHERE kind='upstream_state_drift' AND sanitized_context->>'user_id'=$1 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(multi_user_id.to_string())
    .fetch_optional(&pool)
    .await?
    .flatten();
    assert_eq!(
        drift,
        Some(true),
        "successful fail-closed compensation is still recorded as drift"
    );
    assert!(!xray.clients.lock().unwrap().get(&multi_uuid).unwrap().0);
    let local_enabled = sqlx::query_scalar::<_, bool>("SELECT enabled FROM users WHERE id=$1")
        .bind(multi_user_id)
        .fetch_one(&pool)
        .await?;
    assert!(
        local_enabled,
        "the failed local mutation rolls back while upstream remains safely disabled"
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
    assert!(
        !masterdnsvpn.clients.lock().unwrap().get(&user_id).unwrap().0,
        "quota enforcement must stop the isolated MasterDnsVPN resolver"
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
    assert_eq!(configs["direct"]["protocol"], "vless");
    let servers = configs["servers"].as_array().unwrap();
    assert!(servers
        .iter()
        .any(|config| config["protocol"] == "vmess" && config["uri"].as_str().unwrap().starts_with("vmess://")));
    assert!(servers
        .iter()
        .any(|config| config["protocol"] == "trojan" && config["uri"].as_str().unwrap().starts_with("trojan://")));
    let master = servers
        .iter()
        .find(|config| config["protocol"] == "masterdnsvpn")
        .expect("MasterDnsVPN profile");
    let master_payload: Value = serde_json::from_slice(
        &URL_SAFE_NO_PAD.decode(master["uri"].as_str().unwrap().strip_prefix("masterdnsvpn://").unwrap())?,
    )?;
    let master_port = master_payload["resolvers"][0]
        .as_str()
        .unwrap()
        .strip_prefix("192.0.2.10:")
        .unwrap()
        .parse::<i32>()?;
    assert_eq!(
        master_port,
        masterdnsvpn.ports.lock().unwrap().get(&user_id).copied().unwrap()
    );
    assert_eq!(master_payload["encryption"]["id"], 5);
    assert_eq!(master_payload["domains"][0], "d.mezd.ir");
    let identity_master_before = sqlx::query_as::<_, (String, i32)>(
        "SELECT masterdnsvpn_key,masterdnsvpn_port FROM service_identities WHERE user_id=$1",
    )
    .bind(user_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(master_payload["encryption"]["key"], identity_master_before.0);
    assert_eq!(master_port, identity_master_before.1);

    let response = app
        .clone()
        .oneshot(request(
            "POST",
            "/api/v1/app/auth/login",
            json!({"username":"alice","password":"alice-test-password","device_name":"Alice Linux"}),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers().get(header::CACHE_CONTROL).unwrap(),
        "private, no-store"
    );
    let app_auth = body(response).await?;
    let app_token = app_auth["access_token"].as_str().unwrap().to_owned();
    assert_eq!(app_auth["token_type"], "Bearer");
    assert_eq!(app_auth["user"]["id"], user_id.to_string());

    let mut bearer_configs = request("GET", "/api/v1/me/configs", Value::Null);
    bearer_configs
        .headers_mut()
        .insert(header::AUTHORIZATION, format!("Bearer {app_token}").parse()?);
    assert_eq!(app.clone().oneshot(bearer_configs).await?.status(), StatusCode::OK);

    // Configuration generation caches a successful reconciliation in this
    // process; the periodic worker must still bypass that cache and restore
    // clients that disappeared from an upstream out-of-band.
    xray.clients.lock().unwrap().remove(&identity_before.0);
    masterdnsvpn.clients.lock().unwrap().remove(&user_id);
    state.reconcile_protocols_ready(user_id).await?;
    assert!(
        xray.clients.lock().unwrap().contains_key(&identity_before.0),
        "forced reconciliation must restore the Xray client"
    );
    assert!(
        masterdnsvpn.clients.lock().unwrap().contains_key(&user_id),
        "forced reconciliation must restore the MasterDnsVPN resolver"
    );

    // A Bearer token is not a cookie and needs no CSRF header. The server must
    // still bind it to the same user and reject it for administrative RBAC.
    let mut bearer_language = request("POST", "/api/v1/me/language", json!({"language":"fa"}));
    bearer_language
        .headers_mut()
        .insert(header::AUTHORIZATION, format!("Bearer {app_token}").parse()?);
    assert_eq!(app.clone().oneshot(bearer_language).await?.status(), StatusCode::OK);
    let mut bearer_admin = request("GET", "/api/v1/admin/users", Value::Null);
    bearer_admin
        .headers_mut()
        .insert(header::AUTHORIZATION, format!("Bearer {app_token}").parse()?);
    assert_eq!(app.clone().oneshot(bearer_admin).await?.status(), StatusCode::FORBIDDEN);

    let response = app
        .clone()
        .oneshot(request(
            "POST",
            "/api/v1/app/auth/login",
            json!({"username":"alice","password":"alice-test-password","device_name":"Alice Android"}),
        ))
        .await?;
    let second_app_auth = body(response).await?;
    let second_app_token = second_app_auth["access_token"].as_str().unwrap().to_owned();
    let second_session_id = second_app_auth["session_id"].as_str().unwrap();
    let mut session_list = request("GET", "/api/v1/me/sessions", Value::Null);
    session_list
        .headers_mut()
        .insert(header::AUTHORIZATION, format!("Bearer {app_token}").parse()?);
    let response = app.clone().oneshot(session_list).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let session_list = body(response).await?;
    let sessions = session_list["sessions"].as_array().unwrap();
    assert!(sessions.len() >= 3);
    assert_eq!(sessions.iter().filter(|session| session["current"] == true).count(), 1);
    assert!(sessions.iter().any(|session| session["device_name"] == "Alice Linux"));
    let mut revoke_second = request(
        "DELETE",
        &format!("/api/v1/me/sessions/{second_session_id}"),
        Value::Null,
    );
    revoke_second
        .headers_mut()
        .insert(header::AUTHORIZATION, format!("Bearer {app_token}").parse()?);
    assert_eq!(app.clone().oneshot(revoke_second).await?.status(), StatusCode::OK);
    let mut revoked_token = request("GET", "/api/v1/auth/me", Value::Null);
    revoked_token
        .headers_mut()
        .insert(header::AUTHORIZATION, format!("Bearer {second_app_token}").parse()?);
    assert_eq!(
        app.clone().oneshot(revoked_token).await?.status(),
        StatusCode::UNAUTHORIZED
    );

    let response = app
        .clone()
        .oneshot(request("GET", &format!("/s/{}", identity_before.1), Value::Null))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let subscription = body(response).await?;
    let decoded = String::from_utf8(STANDARD.decode(subscription.as_str().unwrap())?)?;
    assert!(decoded.contains("go.mezd.ir"));
    assert!(decoded.contains("vmess://"));
    assert!(decoded.contains("trojan://"));
    assert!(
        !decoded.contains("masterdnsvpn://"),
        "custom DNS profiles stay out of generic Xray subscriptions"
    );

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
    let mut old_app_session = request("GET", "/api/v1/auth/me", Value::Null);
    old_app_session
        .headers_mut()
        .insert(header::AUTHORIZATION, format!("Bearer {app_token}").parse()?);
    assert_eq!(
        app.clone().oneshot(old_app_session).await?.status(),
        StatusCode::UNAUTHORIZED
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
    for attempt in 0..6 {
        let wrong_change = authorized(
            request(
                "POST",
                "/api/v1/auth/password",
                json!({"current_password":"definitely-wrong-password","new_password":"another-renewed-password"}),
            ),
            &user_cookie,
            &user_csrf,
        );
        let response = app.clone().oneshot(wrong_change).await?;
        assert_eq!(
            response.status(),
            if attempt < 5 {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::TOO_MANY_REQUESTS
            },
            "password verification must be rate limited per account"
        );
    }
    let identity_after_password = sqlx::query_as::<_, (Uuid, String)>(
        "SELECT vless_uuid,subscription_token FROM service_identities WHERE user_id=$1",
    )
    .bind(user_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(identity_before, identity_after_password);
    let identity_master_after = sqlx::query_as::<_, (String, i32)>(
        "SELECT masterdnsvpn_key,masterdnsvpn_port FROM service_identities WHERE user_id=$1",
    )
    .bind(user_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(identity_master_before, identity_master_after);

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

    let response = app
        .clone()
        .oneshot(request(
            "POST",
            "/api/v1/app/auth/login",
            json!({"username":"alice","password":"alice-renewed-password","device_name":"Revocation primary"}),
        ))
        .await?;
    let primary_native = body(response).await?;
    let primary_token = primary_native["access_token"].as_str().unwrap().to_owned();
    let response = app
        .clone()
        .oneshot(request(
            "POST",
            "/api/v1/app/auth/login",
            json!({"username":"alice","password":"alice-renewed-password","device_name":"Revocation secondary"}),
        ))
        .await?;
    let secondary_native = body(response).await?;
    let secondary_token = secondary_native["access_token"].as_str().unwrap().to_owned();
    let mut revoke_others = request("POST", "/api/v1/me/sessions/revoke-others", Value::Null);
    revoke_others
        .headers_mut()
        .insert(header::AUTHORIZATION, format!("Bearer {primary_token}").parse()?);
    assert_eq!(app.clone().oneshot(revoke_others).await?.status(), StatusCode::OK);
    let mut revoked_secondary = request("GET", "/api/v1/auth/me", Value::Null);
    revoked_secondary
        .headers_mut()
        .insert(header::AUTHORIZATION, format!("Bearer {secondary_token}").parse()?);
    assert_eq!(
        app.clone().oneshot(revoked_secondary).await?.status(),
        StatusCode::UNAUTHORIZED
    );
    let mut revoked_browser = request("GET", "/api/v1/auth/me", Value::Null);
    revoked_browser
        .headers_mut()
        .insert(header::COOKIE, user_cookie.parse()?);
    assert_eq!(
        app.clone().oneshot(revoked_browser).await?.status(),
        StatusCode::UNAUTHORIZED
    );
    let mut native_logout = request("POST", "/api/v1/auth/logout", Value::Null);
    native_logout
        .headers_mut()
        .insert(header::AUTHORIZATION, format!("Bearer {primary_token}").parse()?);
    assert_eq!(app.clone().oneshot(native_logout).await?.status(), StatusCode::OK);
    let mut logged_out = request("GET", "/api/v1/auth/me", Value::Null);
    logged_out
        .headers_mut()
        .insert(header::AUTHORIZATION, format!("Bearer {primary_token}").parse()?);
    assert_eq!(
        app.clone().oneshot(logged_out).await?.status(),
        StatusCode::UNAUTHORIZED
    );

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
    assert!(
        !masterdnsvpn.clients.lock().unwrap().get(&user_id).unwrap().0,
        "expiry enforcement must stop the isolated MasterDnsVPN resolver"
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

    // A superseded candidate stays fenced even when its failed row is
    // requeued for a retry, but a never-activated failed candidate with the
    // newest generation may be re-probed and activated (transient probe
    // failures must not permanently burn the supervisor's hostname).
    let fenced_retry = mezd_panel::tunnel::requeue_failed(&pool, delayed_old.id).await?;
    assert_eq!(fenced_retry.status, "probing");
    assert!(
        mezd_panel::tunnel::activate_probed(&state, &fenced_retry)
            .await
            .is_err(),
        "a requeued superseded candidate must remain generation-fenced"
    );
    let retry_hostname = format!("{}.trycloudflare.com", Uuid::new_v4().simple());
    let failed_candidate = sqlx::query_as::<_, mezd_panel::domain::TunnelEndpoint>(
        "INSERT INTO tunnel_endpoints(id,quick_hostname,upstream_hostname,status) VALUES($1,$2,'t.go.mezd.ir','failed') RETURNING *",
    )
    .bind(Uuid::new_v4())
    .bind(&retry_hostname)
    .fetch_one(&pool)
    .await?;
    let retried = mezd_panel::tunnel::requeue_failed(&pool, failed_candidate.id).await?;
    let activated_retry = mezd_panel::tunnel::activate_probed(&state, &retried).await?;
    assert_eq!(activated_retry.status, "active");
    assert_eq!(
        mezd_panel::tunnel::active(&pool).await?.unwrap().id,
        failed_candidate.id,
        "a re-probed failed candidate activates without touching Direct"
    );
    assert!(
        mezd_panel::tunnel::requeue_failed(&pool, old_endpoint.id)
            .await
            .is_err(),
        "a retired hostname can never be requeued"
    );
    sqlx::query("UPDATE tunnel_endpoints SET status='retired',retired_at=now() WHERE status='active'")
        .execute(&pool)
        .await?;

    let allocator_before_delete = sqlx::query_scalar::<_, i32>("SELECT next_port FROM masterdnsvpn_port_allocator")
        .fetch_one(&pool)
        .await?;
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
    assert!(
        !masterdnsvpn.clients.lock().unwrap().contains_key(&user_id),
        "deletion must remove the isolated MasterDnsVPN resolver"
    );
    let remaining = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM users WHERE id=$1")
        .bind(user_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(remaining, 0);
    let allocator_after_delete = sqlx::query_scalar::<_, i32>("SELECT next_port FROM masterdnsvpn_port_allocator")
        .fetch_one(&pool)
        .await?;
    assert_eq!(allocator_after_delete, allocator_before_delete);
    let replacement = authorized(
        request(
            "POST",
            "/api/v1/admin/users",
            json!({"username":"postdelete","password":"postdelete-test-password","quota_bytes":0,"expires_at":Utc::now()+Duration::days(30),"language":"en"}),
        ),
        &cookie,
        &csrf,
    );
    let response = app.clone().oneshot(replacement).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let replacement = body(response).await?;
    let replacement_id: Uuid = replacement["user"]["id"].as_str().unwrap().parse()?;
    let replacement_port =
        sqlx::query_scalar::<_, i32>("SELECT masterdnsvpn_port FROM service_identities WHERE user_id=$1")
            .bind(replacement_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(replacement_port, allocator_before_delete);
    assert!(
        replacement_port > identity_master_after.1,
        "deleted ports and resolver UIDs are never reused"
    );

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
        ("XRAY_VMESS_INBOUND_ID", "2"),
        ("XRAY_TROJAN_INBOUND_ID", "3"),
        ("TELEGRAM_WEBHOOK_SECRET", "test-webhook-secret"),
        ("TUNNEL_INGEST_SECRET", "test-tunnel-secret"),
        ("DIRECT_HOST", "go.mezd.ir"),
        ("TUNNEL_UPSTREAM_HOST", "t.go.mezd.ir"),
        ("MASTERDNSVPN_ENABLED", "true"),
        ("MASTERDNSVPN_DOMAIN", "d.mezd.ir"),
        ("MASTERDNSVPN_PUBLIC_IP", "192.0.2.10"),
        ("MASTERDNSVPN_AGENT_URL", "http://127.0.0.1:9090"),
        ("MASTERDNSVPN_AGENT_SECRET", "test-masterdnsvpn-agent-secret-32"),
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

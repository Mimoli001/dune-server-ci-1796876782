use mezd_panel::{
    api,
    config::AppConfig,
    masterdnsvpn::{CompositeService, MasterDnsAgentClient},
    security::hash_password_bounded,
    workers,
    xray::{ProxyProtocol, ThreeXuiClient, XrayService},
    AppState,
};
use sqlx::postgres::PgPoolOptions;
use std::{net::SocketAddr, sync::Arc, time::Duration};
use tokio::sync::watch;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "mezd_panel=info,tower_http=info".into()),
        )
        .init();
    let config = AppConfig::from_env()?;
    if config.environment == "production" && !config.secure_cookies {
        return Err(anyhow::anyhow!("APP_SECURE_COOKIES cannot be disabled in production"));
    }
    if config.environment == "production"
        && url::Url::parse(&config.public_url)
            .ok()
            .is_none_or(|url| url.scheme() != "https")
    {
        return Err(anyhow::anyhow!("APP_PUBLIC_URL must use HTTPS in production"));
    }
    let pool = PgPoolOptions::new()
        .max_connections(20)
        .min_connections(1)
        .acquire_timeout(Duration::from_secs(10))
        .connect(secrecy::ExposeSecret::expose_secret(&config.database_url))
        .await?;
    mezd_panel::migrations::run(&pool).await?;
    import_top_sites(&pool).await?;
    bootstrap_admin(&pool, &config).await?;
    register_xray_inbounds(&pool, &config).await?;
    let xray = Arc::new(ThreeXuiClient::new(
        &config,
        reqwest::Client::builder()
            .user_agent("mezd-panel-xray/0.1")
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .build()?,
    ));
    let service: Arc<dyn XrayService> = if let Some(masterdnsvpn) = MasterDnsAgentClient::new(
        &config,
        reqwest::Client::builder()
            .user_agent("mezd-panel-masterdnsvpn/0.1")
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(20))
            .build()?,
    ) {
        Arc::new(CompositeService {
            xray,
            masterdnsvpn: Arc::new(masterdnsvpn),
        })
    } else {
        xray
    };
    let state = Arc::new(AppState::new(config.clone(), pool, service)?);
    if config.telegram_bot_token.is_some() {
        if let Err(error) = state.telegram.register_commands().await {
            tracing::warn!(%error,"could not register Telegram command menus");
        }
    }
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let workers = workers::spawn(state.clone(), shutdown_rx);
    let app = api::router(state);
    let listener = tokio::net::TcpListener::bind(config.bind).await?;
    tracing::info!(address=%config.bind,"Mezd Panel is listening");
    tokio::select! {
        result=axum::serve(listener,app.into_make_service_with_connect_info::<SocketAddr>())=>result?,
        _=shutdown_signal()=>{tracing::info!("shutdown signal received");}
    }
    let _ = shutdown_tx.send(true);
    for worker in workers {
        worker.abort();
    }
    Ok(())
}

async fn register_xray_inbounds(pool: &sqlx::PgPool, config: &AppConfig) -> anyhow::Result<()> {
    let active = [
        Some((ProxyProtocol::Vless, config.xray_inbound_id)),
        config.xray_vmess_inbound_id.map(|id| (ProxyProtocol::Vmess, id)),
        config.xray_trojan_inbound_id.map(|id| (ProxyProtocol::Trojan, id)),
    ];
    let active = active.into_iter().flatten().collect::<Vec<_>>();
    let mut transaction = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('xray_inbound_registration'))")
        .execute(&mut *transaction)
        .await?;
    let managed =
        sqlx::query_as::<_, (String, i64)>("SELECT protocol,inbound_id FROM managed_xray_inbounds FOR UPDATE")
            .fetch_all(&mut *transaction)
            .await?;
    for (protocol, inbound_id) in &managed {
        if !active
            .iter()
            .any(|(active_protocol, active_id)| active_protocol.as_str() == protocol && active_id == inbound_id)
        {
            return Err(anyhow::anyhow!(
                "managed {protocol} inbound {inbound_id} is missing or changed; restore its configuration or perform a reviewed offline decommission"
            ));
        }
    }
    for (protocol, inbound_id) in &active {
        if let Some((_, managed_id)) = managed
            .iter()
            .find(|(managed_protocol, _)| managed_protocol == protocol.as_str())
        {
            if managed_id != inbound_id {
                return Err(anyhow::anyhow!(
                    "managed {} inbound ID cannot change from {managed_id} to {inbound_id}; perform a reviewed offline decommission first",
                    protocol.as_str()
                ));
            }
        }
        sqlx::query(
            "INSERT INTO managed_xray_inbounds(protocol,inbound_id) VALUES($1,$2) ON CONFLICT(protocol) DO UPDATE SET last_seen_at=now()",
        )
        .bind(protocol.as_str())
        .bind(inbound_id)
        .execute(&mut *transaction)
        .await?;
    }
    transaction.commit().await?;
    Ok(())
}

async fn import_top_sites(pool: &sqlx::PgPool) -> anyhow::Result<()> {
    let source = std::env::var("TOP_SITES_FILE").unwrap_or_else(|_| "seed/top-sites.csv".to_owned());
    let csv = tokio::fs::read_to_string(&source).await?;
    let mut rows = Vec::new();
    for line in csv.lines().skip(1) {
        let Some((rank, domain)) = line.trim().split_once(',') else {
            continue;
        };
        let rank: i32 = rank.parse()?;
        if (1..=1000).contains(&rank) && !domain.is_empty() {
            rows.push((rank, domain.to_ascii_lowercase()));
        }
    }
    if rows.len() != 1000 {
        return Err(anyhow::anyhow!("top sites seed must contain exactly 1000 valid rows"));
    }
    let mut transaction = pool.begin().await?;
    sqlx::query("DELETE FROM top_sites").execute(&mut *transaction).await?;
    let mut builder = sqlx::QueryBuilder::<sqlx::Postgres>::new("INSERT INTO top_sites(rank,domain) ");
    builder.push_values(rows, |mut row, (rank, domain)| {
        row.push_bind(rank).push_bind(domain);
    });
    builder.build().execute(&mut *transaction).await?;
    transaction.commit().await?;
    Ok(())
}

async fn bootstrap_admin(pool: &sqlx::PgPool, config: &AppConfig) -> anyhow::Result<()> {
    let count = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM users WHERE role='admin'")
        .fetch_one(pool)
        .await?;
    if count > 0 {
        return Ok(());
    }
    let username = config
        .bootstrap_admin_username
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("BOOTSTRAP_ADMIN_USERNAME is required for the first boot"))?;
    let password = config
        .bootstrap_admin_password
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("BOOTSTRAP_ADMIN_PASSWORD is required for the first boot"))?;
    let password = secrecy::ExposeSecret::expose_secret(password);
    mezd_panel::security::validate_username(username)?;
    let hash = hash_password_bounded(password.to_owned(), Arc::new(tokio::sync::Semaphore::new(1))).await?;
    sqlx::query("INSERT INTO users(id,username,password_hash,role,quota_bytes,expires_at,language) VALUES($1,$2,$3,'admin',0,$4,'en')")
        .bind(uuid::Uuid::new_v4()).bind(username).bind(hash).bind(chrono::Utc::now()+chrono::Duration::days(36500)).execute(pool).await?;
    tracing::info!("bootstrap administrator created");
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    {
        let terminate = async {
            if let Ok(mut signal) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                signal.recv().await;
            }
        };
        tokio::select! {_=ctrl_c=>{},_=terminate=>{}}
    }
    #[cfg(not(unix))]
    {
        ctrl_c.await
    }
}

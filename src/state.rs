use crate::{
    ai::AiService,
    config::AppConfig,
    domain::{ServiceIdentity, UserRecord},
    rate_limit::RateLimiter,
    telegram::TelegramClient,
    xray::XrayService,
};
use sqlx::PgPool;
use std::{collections::HashSet, sync::Arc, time::Duration};
use uuid::Uuid;

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<AppConfig>,
    pub pool: PgPool,
    pub http: reqwest::Client,
    pub xray: Arc<dyn XrayService>,
    pub login_limiter: Arc<RateLimiter>,
    pub link_limiter: Arc<RateLimiter>,
    pub password_semaphore: Arc<tokio::sync::Semaphore>,
    pub telegram: TelegramClient,
    pub ai: AiService,
    protocol_reconciliations: Arc<tokio::sync::RwLock<HashSet<Uuid>>>,
}

impl AppState {
    pub fn new(config: AppConfig, pool: PgPool, xray: Arc<dyn XrayService>) -> crate::AppResult<Self> {
        let config = Arc::new(config);
        let http = reqwest::Client::builder()
            .user_agent("mezd-panel/0.1")
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(crate::AppError::Http)?;
        let telegram = TelegramClient::new(&config, http.clone());
        let ai = AiService::new(&config);
        Ok(Self {
            config,
            pool,
            http,
            xray,
            login_limiter: Arc::new(RateLimiter::default()),
            link_limiter: Arc::new(RateLimiter::default()),
            password_semaphore: Arc::new(tokio::sync::Semaphore::new(4)),
            telegram,
            ai,
            protocol_reconciliations: Arc::new(tokio::sync::RwLock::new(HashSet::new())),
        })
    }

    /// A configuration is never emitted before its upstream client exists.
    /// Successful reconciliation is cached per user for this process; failures
    /// remain retryable and are never converted into a ready configuration.
    pub async fn ensure_protocols_ready(&self, user_id: Uuid) -> crate::AppResult<()> {
        if self.protocol_reconciliations.read().await.contains(&user_id) {
            return Ok(());
        }
        self.reconcile_inner(user_id, false).await
    }

    /// Periodic reconciliation must bypass the configuration cache: a client
    /// deleted or disabled out-of-band in 3x-ui/the host agent has to be
    /// restored by the background worker, not hidden by an earlier success.
    pub async fn reconcile_protocols_ready(&self, user_id: Uuid) -> crate::AppResult<()> {
        self.reconcile_inner(user_id, true).await
    }

    async fn reconcile_inner(&self, user_id: Uuid, force: bool) -> crate::AppResult<()> {
        let mut transaction = self.pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
            .bind(user_id.to_string())
            .execute(&mut *transaction)
            .await?;
        if !force && self.protocol_reconciliations.read().await.contains(&user_id) {
            return Ok(());
        }
        let user = sqlx::query_as::<_, UserRecord>("SELECT * FROM users WHERE id=$1 AND role='user' FOR UPDATE")
            .bind(user_id)
            .fetch_optional(&mut *transaction)
            .await?
            .ok_or(crate::AppError::NotFound)?;
        let identity = sqlx::query_as::<_, ServiceIdentity>(
            "SELECT * FROM service_identities WHERE user_id=$1 AND revoked_at IS NULL",
        )
        .bind(user_id)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(crate::AppError::NotFound)?;
        self.xray.reconcile_user(&user, &identity).await?;
        transaction.commit().await?;
        self.protocol_reconciliations.write().await.insert(user_id);
        Ok(())
    }
}

use crate::{ai::AiService, config::AppConfig, rate_limit::RateLimiter, telegram::TelegramClient, xray::XrayService};
use sqlx::PgPool;
use std::{sync::Arc, time::Duration};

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
        })
    }
}

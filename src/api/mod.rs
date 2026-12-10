mod admin;
mod ai;
mod auth;
mod telegram;
mod user;

use crate::{domain::HealthStatus, AppState};
use axum::{
    body::Body,
    extract::{DefaultBodyLimit, FromRequest, State},
    http::{header, HeaderValue, Request},
    response::Json,
    routing::{get, post},
    Router,
};
use std::sync::Arc;
use tower_http::{
    catch_panic::CatchPanicLayer,
    request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer},
    set_header::SetResponseHeaderLayer,
    trace::TraceLayer,
};

pub(crate) struct ApiJson<T>(pub T);

impl<S, T> FromRequest<S> for ApiJson<T>
where
    S: Send + Sync,
    Json<T>: FromRequest<S>,
{
    type Rejection = crate::AppError;

    async fn from_request(request: Request<Body>, state: &S) -> Result<Self, Self::Rejection> {
        Json::<T>::from_request(request, state)
            .await
            .map(|Json(value)| Self(value))
            .map_err(|_| {
                crate::AppError::BadRequest(
                    "request body must be valid JSON with the required fields and an application/json content type"
                        .into(),
                )
            })
    }
}

pub fn router(state: Arc<AppState>) -> Router {
    let api = Router::new()
        .route("/health", get(health))
        .route("/auth/login", post(auth::login))
        .route("/app/auth/login", post(auth::app_login))
        .route("/auth/logout", post(auth::logout))
        .route("/auth/password", post(auth::change_password))
        .route("/auth/me", get(auth::me))
        .route("/me/usage", get(user::usage))
        .route("/me/configs", get(user::configs))
        .route("/me/domains", get(user::domains))
        .route("/me/language", post(user::language))
        .route("/me/sessions", get(user::sessions))
        .route("/me/sessions/revoke-others", post(user::revoke_other_sessions))
        .route("/me/sessions/{id}", axum::routing::delete(user::revoke_session))
        .route("/me/telegram/info", get(telegram::info))
        .route("/me/telegram/link", post(telegram::link))
        .route("/me/telegram/unlink", post(telegram::unlink))
        .route("/admin/overview", get(admin::overview))
        .route("/admin/users", get(admin::list_users).post(admin::create_user))
        .route(
            "/admin/users/{id}",
            axum::routing::patch(admin::update_user).delete(admin::delete_user),
        )
        .route("/admin/users/{id}/password", post(admin::reset_password))
        .route("/admin/users/{id}/disable", post(admin::disable_user))
        .route("/admin/users/{id}/enable", post(admin::enable_user))
        .route("/admin/users/{id}/reset-traffic", post(admin::reset_traffic))
        .route("/admin/users/{id}/domains", get(admin::user_domains))
        .route("/admin/tunnels", get(admin::tunnels))
        .route("/admin/incidents", get(admin::incidents))
        .route("/admin/audit", get(admin::audit))
        .route("/admin/ai/chat", post(ai::chat))
        .route("/telegram/webhook", post(telegram::webhook))
        .route("/internal/tunnel", post(admin::ingest_tunnel))
        .layer(DefaultBodyLimit::max(2 * 1024 * 1024));

    Router::new()
        .nest("/api/v1", api)
        .route("/s/{token}", get(user::subscription))
        .route("/healthz", get(health))
        .with_state(state)
        .layer(PropagateRequestIdLayer::x_request_id())
        .layer(SetRequestIdLayer::x_request_id(MakeRequestUuid))
        .layer(SetResponseHeaderLayer::if_not_present(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ))
        .layer(SetResponseHeaderLayer::if_not_present(
            header::X_FRAME_OPTIONS,
            HeaderValue::from_static("DENY"),
        ))
        .layer(SetResponseHeaderLayer::if_not_present(
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        ))
        .layer(SetResponseHeaderLayer::if_not_present(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store"),
        ))
        .layer(CatchPanicLayer::new())
        .layer(TraceLayer::new_for_http().make_span_with(|request: &Request<Body>| {
            let path = request.uri().path();
            let path = if path.starts_with("/s/") { "/s/[redacted]" } else { path };
            tracing::info_span!("http.request", method = %request.method(), path)
        }))
}

async fn health(State(state): State<Arc<AppState>>) -> Result<Json<HealthStatus>, crate::AppError> {
    let database = sqlx::query_scalar::<_, i32>("SELECT 1")
        .fetch_one(&state.pool)
        .await
        .is_ok();
    if !database {
        return Err(crate::AppError::Upstream("database is unavailable".into()));
    }
    Ok(Json(HealthStatus {
        ok: true,
        database,
        direct_host: state.config.direct_host.clone(),
        tunnel_upstream: state.config.tunnel_upstream_host.clone(),
        ai_enabled: state.config.ai_enabled,
        time: chrono::Utc::now(),
    }))
}

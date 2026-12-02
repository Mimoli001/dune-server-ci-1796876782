use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::json;

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("HTTP client error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("authentication required")]
    Unauthorized,
    #[error("permission denied")]
    Forbidden,
    #[error("resource not found")]
    NotFound,
    #[error("invalid request: {0}")]
    BadRequest(String),
    #[error("resource conflict: {0}")]
    Conflict(String),
    #[error("too many requests; retry after {retry_after_seconds} seconds")]
    RateLimited { retry_after_seconds: u64 },
    #[error("upstream service error: {0}")]
    Upstream(String),
    #[error("feature is disabled")]
    Disabled,
    #[error("operation failed: {0}")]
    Internal(String),
}

pub type AppResult<T> = Result<T, AppError>;

impl AppError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Database(_) | Self::Http(_) | Self::Internal(_) => "internal_error",
            Self::Unauthorized => "unauthorized",
            Self::Forbidden => "forbidden",
            Self::NotFound => "not_found",
            Self::BadRequest(_) => "bad_request",
            Self::Conflict(_) => "conflict",
            Self::RateLimited { .. } => "rate_limited",
            Self::Upstream(_) => "upstream_error",
            Self::Disabled => "feature_disabled",
        }
    }

    fn status(&self) -> StatusCode {
        match self {
            Self::Database(_) | Self::Http(_) | Self::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
            Self::Unauthorized => StatusCode::UNAUTHORIZED,
            Self::Forbidden => StatusCode::FORBIDDEN,
            Self::NotFound => StatusCode::NOT_FOUND,
            Self::BadRequest(_) => StatusCode::BAD_REQUEST,
            Self::Conflict(_) => StatusCode::CONFLICT,
            Self::RateLimited { .. } => StatusCode::TOO_MANY_REQUESTS,
            Self::Upstream(_) => StatusCode::BAD_GATEWAY,
            Self::Disabled => StatusCode::SERVICE_UNAVAILABLE,
        }
    }

    fn public_message(&self) -> String {
        match self {
            Self::Database(_) | Self::Http(_) | Self::Internal(_) => "An internal error occurred".to_owned(),
            Self::Unauthorized => "Authentication is required".to_owned(),
            Self::Forbidden => "You do not have permission to perform this action".to_owned(),
            Self::NotFound => "The requested resource was not found".to_owned(),
            Self::BadRequest(message) | Self::Conflict(message) | Self::Upstream(message) => message.clone(),
            Self::RateLimited { .. } => "Too many attempts. Please try again later".to_owned(),
            Self::Disabled => "This feature is currently disabled".to_owned(),
        }
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let status = self.status();
        if status.is_server_error() {
            tracing::error!(error = %self, code = self.code(), "request failed");
        }
        let retry_after = match self {
            Self::RateLimited { retry_after_seconds } => Some(retry_after_seconds),
            _ => None,
        };
        let mut response = (
            status,
            Json(json!({
                "error": { "code": self.code(), "message": self.public_message() }
            })),
        )
            .into_response();
        if let Some(seconds) = retry_after {
            if let Ok(value) = seconds.to_string().parse() {
                response.headers_mut().insert("retry-after", value);
            }
        }
        response
    }
}

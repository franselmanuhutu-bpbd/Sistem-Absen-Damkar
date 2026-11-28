use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

#[derive(Debug)]
pub enum ApiError {
    BadRequest(String),
    Unauthorized(String),
    Forbidden(String),
    NotFound(String),
    Conflict(Value),
    TooManyRequests(String),
    Internal(String),
    ServiceUnavailable(String),
}

impl ApiError {
    pub fn conflict_msg(msg: impl Into<String>) -> Self {
        Self::Conflict(Value::String(msg.into()))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, detail) = match self {
            ApiError::BadRequest(msg) => (StatusCode::BAD_REQUEST, Value::String(msg)),
            ApiError::Unauthorized(msg) => (StatusCode::UNAUTHORIZED, Value::String(msg)),
            ApiError::Forbidden(msg) => (StatusCode::FORBIDDEN, Value::String(msg)),
            ApiError::NotFound(msg) => (StatusCode::NOT_FOUND, Value::String(msg)),
            ApiError::Conflict(val) => (StatusCode::CONFLICT, val),
            ApiError::TooManyRequests(msg) => (StatusCode::TOO_MANY_REQUESTS, Value::String(msg)),
            ApiError::Internal(msg) => (StatusCode::INTERNAL_SERVER_ERROR, Value::String(msg)),
            ApiError::ServiceUnavailable(msg) => (StatusCode::SERVICE_UNAVAILABLE, Value::String(msg)),
        };
        (status, Json(json!({ "detail": detail }))).into_response()
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(err: sqlx::Error) -> Self {
        tracing::error!("Database error: {err}");
        ApiError::Internal(format!("Database error: {err}"))
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(err: anyhow::Error) -> Self {
        tracing::error!("Internal error: {err}");
        ApiError::Internal(err.to_string())
    }
}

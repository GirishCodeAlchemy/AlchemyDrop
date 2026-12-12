//! Uniform JSON errors (AGENTS.md §7).
//!
//! Anything that could act as an existence oracle (unknown share, bad token,
//! missing session, hidden/symlink/outside-root paths) is a plain `404
//! not_found` with an identical body.

use axum::{
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::json;
use std::time::Duration;

/// Errors returned by the receiver API.
#[derive(Debug)]
pub enum ApiError {
    /// 404 `not_found`.
    NotFound,
    /// 400 `bad_request`.
    BadRequest(&'static str),
    /// 413 `payload_too_large`.
    PayloadTooLarge,
    /// 401 `password_required`.
    PasswordRequired,
    /// 401 `invalid_password`.
    InvalidPassword,
    /// 429 `rate_limited` with `Retry-After`.
    RateLimited(Duration),
    /// 409 with a specific code.
    Conflict(&'static str, &'static str),
    /// 503 `busy` with `Retry-After`.
    Busy,
    /// 416 `range_not_satisfiable` with `Content-Range: bytes */len`.
    RangeNotSatisfiable(u64),
    /// 415 `preview_unsupported`.
    PreviewUnsupported,
    /// 403 `forbidden` (peer not on a private network).
    Forbidden,
    /// 421 `misdirected_request` (unexpected `Host`).
    Misdirected,
    /// 500 `internal`.
    Internal,
}

impl ApiError {
    fn parts(&self) -> (StatusCode, &'static str, &'static str) {
        match self {
            Self::NotFound => (StatusCode::NOT_FOUND, "not_found", "not found"),
            Self::BadRequest(m) => (StatusCode::BAD_REQUEST, "bad_request", m),
            Self::PayloadTooLarge => (
                StatusCode::PAYLOAD_TOO_LARGE,
                "payload_too_large",
                "request body too large",
            ),
            Self::PasswordRequired => (
                StatusCode::UNAUTHORIZED,
                "password_required",
                "a password is required",
            ),
            Self::InvalidPassword => (
                StatusCode::UNAUTHORIZED,
                "invalid_password",
                "the password is incorrect",
            ),
            Self::RateLimited(_) => (
                StatusCode::TOO_MANY_REQUESTS,
                "rate_limited",
                "too many attempts; try again later",
            ),
            Self::Conflict(code, m) => (StatusCode::CONFLICT, code, m),
            Self::Busy => (
                StatusCode::SERVICE_UNAVAILABLE,
                "busy",
                "the sender is busy; try again shortly",
            ),
            Self::RangeNotSatisfiable(_) => (
                StatusCode::RANGE_NOT_SATISFIABLE,
                "range_not_satisfiable",
                "requested range not satisfiable",
            ),
            Self::PreviewUnsupported => (
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "preview_unsupported",
                "this file type cannot be previewed",
            ),
            Self::Forbidden => (StatusCode::FORBIDDEN, "forbidden", "forbidden"),
            Self::Misdirected => (
                StatusCode::MISDIRECTED_REQUEST,
                "misdirected_request",
                "unexpected host",
            ),
            Self::Internal => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "internal error",
            ),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, code, message) = self.parts();
        let body = json!({ "error": { "code": code, "message": message } }).to_string();
        let mut res = Response::new(axum::body::Body::from(body));
        *res.status_mut() = status;
        let headers = res.headers_mut();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        match self {
            Self::RateLimited(wait) => {
                if let Ok(v) = HeaderValue::from_str(&wait.as_secs().max(1).to_string()) {
                    headers.insert(header::RETRY_AFTER, v);
                }
            }
            Self::Busy => {
                headers.insert(header::RETRY_AFTER, HeaderValue::from_static("2"));
            }
            Self::RangeNotSatisfiable(len) => {
                if let Ok(v) = HeaderValue::from_str(&format!("bytes */{len}")) {
                    headers.insert(header::CONTENT_RANGE, v);
                }
            }
            _ => {}
        }
        res
    }
}

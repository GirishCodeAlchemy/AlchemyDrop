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

/// Time a client gets to deliver a request body (slow-body defence).
pub const BODY_TIMEOUT: Duration = Duration::from_secs(10);

/// Why [`read_body`] gave up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyError {
    /// Larger than the limit (declared or actual).
    TooLarge,
    /// Too slow, or the connection broke.
    Timeout,
}

/// Reads a request body of at most `limit` bytes within [`BODY_TIMEOUT`].
///
/// A declared `Content-Length` above the limit is refused without reading
/// anything.
///
/// # Errors
/// [`BodyError`].
pub async fn read_body(
    req: axum::extract::Request,
    limit: usize,
) -> Result<bytes::Bytes, BodyError> {
    let declared = req
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    if declared.is_some_and(|n| n > limit as u64) {
        return Err(BodyError::TooLarge);
    }
    match tokio::time::timeout(BODY_TIMEOUT, axum::body::to_bytes(req.into_body(), limit)).await {
        Ok(Ok(bytes)) => Ok(bytes),
        Ok(Err(_)) => Err(BodyError::TooLarge),
        Err(_) => Err(BodyError::Timeout),
    }
}

impl From<BodyError> for ApiError {
    fn from(e: BodyError) -> Self {
        match e {
            BodyError::TooLarge => Self::PayloadTooLarge,
            BodyError::Timeout => Self::RequestTimeout,
        }
    }
}

/// Errors returned by the receiver API.
#[derive(Debug)]
pub enum ApiError {
    /// 404 `not_found`.
    NotFound,
    /// 400 `bad_request`.
    BadRequest(&'static str),
    /// 413 `payload_too_large`.
    PayloadTooLarge,
    /// 408 `request_timeout`: the body did not arrive in time.
    RequestTimeout,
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
    /// 431 `header_too_large`.
    HeaderTooLarge,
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
            Self::RequestTimeout => (
                StatusCode::REQUEST_TIMEOUT,
                "request_timeout",
                "the request body took too long to arrive",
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
            Self::HeaderTooLarge => (
                StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE,
                "header_too_large",
                "request headers too large",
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

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, extract::Request};
    use tokio_stream::StreamExt as _;

    #[tokio::test(start_paused = true)]
    async fn a_body_that_never_finishes_times_out() {
        let stalled = tokio_stream::pending::<Result<bytes::Bytes, std::io::Error>>();
        let req = Request::new(Body::from_stream(stalled));
        assert_eq!(read_body(req, 1024).await, Err(BodyError::Timeout));
    }

    #[tokio::test(start_paused = true)]
    async fn a_trickling_body_is_cut_off_at_the_deadline() {
        let slow = tokio_stream::iter(0..)
            .map(|_| Ok::<_, std::io::Error>(bytes::Bytes::from_static(b"x")))
            .throttle(Duration::from_secs(1));
        let req = Request::new(Body::from_stream(slow));
        assert_eq!(read_body(req, 1 << 20).await, Err(BodyError::Timeout));
    }

    #[tokio::test]
    async fn limits_apply_to_declared_and_actual_sizes() {
        let declared = Request::builder()
            .header(header::CONTENT_LENGTH, "5000")
            .body(Body::from(vec![0u8; 10]))
            .unwrap();
        assert_eq!(read_body(declared, 1000).await, Err(BodyError::TooLarge));
        let actual = Request::new(Body::from(vec![0u8; 5000]));
        assert_eq!(read_body(actual, 1000).await, Err(BodyError::TooLarge));
        let fine = Request::new(Body::from(vec![0u8; 900]));
        assert_eq!(read_body(fine, 1000).await.unwrap().len(), 900);
    }
}

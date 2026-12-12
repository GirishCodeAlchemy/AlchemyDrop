//! Axum routers and the shared hardening middleware.

use crate::{
    assets::{self, AdminAssets, ReceiverAssets},
    dto::HealthResponse,
};
use axum::{
    extract::{Path, Request},
    http::{header, HeaderName, HeaderValue},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use std::time::Instant;

const CSP: &str = "default-src 'self'; img-src 'self' data: blob:; media-src 'self' blob:; \
                   style-src 'self' 'unsafe-inline'; frame-ancestors 'none'";

/// Router for the LAN-facing receiver listener.
pub fn receiver_router() -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/s/{share_id}", get(receiver_index))
        .route("/s/{share_id}/{*rest}", get(receiver_index))
        .route("/assets/{*path}", get(receiver_asset))
        .fallback(|| async { assets::not_found() })
        .layer(middleware::from_fn(harden))
}

/// Router for the loopback-only admin listener.
pub fn admin_router() -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/admin", get(admin_index))
        .route("/admin/", get(admin_index))
        .route("/admin/assets/{*path}", get(admin_asset))
        .fallback(|| async { assets::not_found() })
        .layer(middleware::from_fn(harden))
}

async fn healthz() -> Json<HealthResponse> {
    Json(HealthResponse::current())
}

async fn receiver_index() -> Response {
    assets::respond::<ReceiverAssets>("index.html")
}

async fn receiver_asset(Path(path): Path<String>) -> Response {
    assets::respond::<ReceiverAssets>(&format!("assets/{path}"))
}

async fn admin_index() -> Response {
    assets::respond::<AdminAssets>("index.html")
}

async fn admin_asset(Path(path): Path<String>) -> Response {
    assets::respond::<AdminAssets>(&format!("assets/{path}")).into_response()
}

/// Adds security headers, strips HSTS (AGENTS.md §2.6) and logs the request
/// **without** its query string (which may carry paths or tokens).
async fn harden(req: Request, next: Next) -> Response {
    let method = req.method().clone();
    let path = req.uri().path().to_owned();
    let started = Instant::now();

    let mut res = next.run(req).await;

    let headers = res.headers_mut();
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.remove(header::STRICT_TRANSPORT_SECURITY);
    headers.remove(HeaderName::from_static("x-powered-by"));
    let is_html = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/html"));
    if is_html {
        headers.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(CSP),
        );
    }

    tracing::debug!(
        %method,
        path,
        status = res.status().as_u16(),
        elapsed_ms = started.elapsed().as_millis(),
        "request"
    );
    res
}

//! Axum routers and the shared hardening middleware.

use crate::{
    admin_api::{self, AdminConfig},
    api::ApiError,
    assets::{self, AdminAssets, ReceiverAssets},
    dto::HealthResponse,
    guards, receiver, transfers,
};
use alchemydrop_core::{admin::AdminService, context::ReceiverContext};
use axum::{
    extract::{Path, Request},
    http::{header, HeaderName, HeaderValue},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use std::{sync::Arc, time::Instant};

/// Most bytes a request's URI and headers may add up to (names, values and the
/// request target). Real browsers send 1-4 KiB; anything near this is abuse.
pub const MAX_HEADER_BYTES: usize = 16 * 1024;

/// Policy of responses that are neither pages nor previews (JSON, errors,
/// downloads): nothing may load or embed anything.
const API_CSP: &str = "default-src 'none'; frame-ancestors 'none'";

const CSP: &str = "default-src 'self'; img-src 'self' data: blob:; media-src 'self' blob:; \
                   style-src 'self' 'unsafe-inline'; frame-ancestors 'none'";

/// Router for the LAN-facing receiver listener.
pub fn receiver_router(ctx: Arc<ReceiverContext>) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/s/{share_id}", get(receiver_index))
        .route("/s/{share_id}/{*rest}", get(receiver_index))
        .route("/assets/{*path}", get(receiver_asset))
        .route("/api/s/{id}/session", post(receiver::session))
        .route("/api/s/{id}/info", get(receiver::info))
        .route("/api/s/{id}/list", get(receiver::list))
        .route("/api/s/{id}/stat", get(receiver::stat))
        .route("/api/s/{id}/search", get(receiver::search))
        .route("/api/s/{id}/file", get(receiver::file).head(receiver::file))
        .route(
            "/api/s/{id}/preview",
            get(receiver::preview).head(receiver::preview),
        )
        .route("/api/s/{id}/zip", post(transfers::create_zip))
        .route(
            "/api/s/{id}/zip/{zip_id}",
            get(transfers::download_zip).head(transfers::download_zip),
        )
        .route("/api/s/{id}/events", get(transfers::events))
        .route("/api/s/{id}/hash", get(transfers::hash))
        .route("/api/s/{id}/manifest", get(transfers::manifest))
        .fallback(|| async { ApiError::NotFound })
        .layer(middleware::from_fn_with_state(
            Arc::clone(&ctx),
            guards::guard,
        ))
        .layer(middleware::from_fn(harden))
        .with_state(ctx)
}

/// Router for the loopback-only admin listener: the dashboard pages and the
/// admin API, guarded by loopback / `Host` / CSRF / cookie checks.
pub fn admin_router(admin: AdminService, cfg: AdminConfig) -> Router {
    let pages = Router::new()
        .route("/healthz", get(healthz))
        .route("/admin", get(admin_index))
        .route("/admin/", get(admin_index))
        .route("/admin/assets/{*path}", get(admin_asset));
    admin_api::router(admin, cfg, pages).layer(middleware::from_fn(harden))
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

    let mut res = if request_head_len(&req) > MAX_HEADER_BYTES {
        // Refuse before any handler (or log line) sees the oversized head.
        let mut res = ApiError::HeaderTooLarge.into_response();
        res.headers_mut()
            .insert(header::CONNECTION, HeaderValue::from_static("close"));
        res
    } else {
        next.run(req).await
    };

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
    if (path.starts_with("/api/") || path.starts_with("/admin/api/"))
        && !headers.contains_key(header::CACHE_CONTROL)
    {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    let is_html = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/html"));
    if is_html {
        headers.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(CSP),
        );
    } else if !headers.contains_key(header::CONTENT_SECURITY_POLICY) {
        // Previews set their own (stricter) policy; everything else gets the lock-down.
        headers.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(API_CSP),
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

/// Size of the request target plus all header names and values.
fn request_head_len(req: &Request) -> usize {
    let uri = req.uri().to_string().len();
    req.headers().iter().fold(uri, |n, (k, v)| {
        n + k.as_str().len() + v.as_bytes().len() + 4
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request as HttpRequest};
    use tower::ServiceExt;

    /// A handler that tries to enable HSTS must not succeed (AGENTS.md §2.6):
    /// the header would make the self-signed warning non-bypassable.
    #[tokio::test]
    async fn the_hardening_layer_strips_hsts() {
        let app = Router::new()
            .route(
                "/hsts",
                get(|| async {
                    (
                        [(
                            header::STRICT_TRANSPORT_SECURITY,
                            "max-age=31536000; includeSubDomains",
                        )],
                        "x",
                    )
                }),
            )
            .layer(middleware::from_fn(harden));
        let res = app
            .oneshot(HttpRequest::get("/hsts").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        assert!(res
            .headers()
            .get(header::STRICT_TRANSPORT_SECURITY)
            .is_none());
        assert_eq!(res.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    }
}

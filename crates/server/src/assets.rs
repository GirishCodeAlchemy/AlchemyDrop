//! Embedded web assets (built by `cargo xtask web`).

use axum::{
    body::Body,
    http::{header, HeaderValue, StatusCode},
    response::Response,
};
use rust_embed::RustEmbed;
use std::borrow::Cow;

/// Receiver UI bundle (`web/dist/receiver`).
#[derive(RustEmbed)]
#[folder = "../../web/dist/receiver"]
pub struct ReceiverAssets;

/// Admin dashboard bundle (`web/dist/admin`).
#[derive(RustEmbed)]
#[folder = "../../web/dist/admin"]
pub struct AdminAssets;

/// Serves `path` from the embedded bundle `A`, or a JSON 404.
pub fn respond<A: RustEmbed>(path: &str) -> Response {
    let Some(file) = A::get(path) else {
        return not_found();
    };
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    let content_type = if mime.type_() == mime_guess::mime::TEXT
        || mime.essence_str() == "application/javascript"
    {
        format!("{}; charset=utf-8", mime.essence_str())
    } else {
        mime.essence_str().to_string()
    };
    // Hashed bundles under assets/ never change; HTML must always revalidate.
    let cache = if path.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    let body = match file.data {
        Cow::Borrowed(bytes) => Body::from(bytes),
        Cow::Owned(bytes) => Body::from(bytes),
    };
    let mut res = Response::new(body);
    let headers = res.headers_mut();
    if let Ok(v) = HeaderValue::from_str(&content_type) {
        headers.insert(header::CONTENT_TYPE, v);
    }
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    res
}

/// Uniform 404 body (AGENTS.md §7: no existence oracle).
pub fn not_found() -> Response {
    let mut res = Response::new(Body::from(
        r#"{"error":{"code":"not_found","message":"not found"}}"#,
    ));
    *res.status_mut() = StatusCode::NOT_FOUND;
    res.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    res
}

//! Request guards for the LAN listener: peer address and `Host` header.

use crate::api::ApiError;
use alchemydrop_core::context::{peer_allowed, ReceiverContext};
use axum::{
    extract::{ConnectInfo, Request, State},
    http::header,
    middleware::Next,
    response::{IntoResponse, Response},
};
use std::{net::SocketAddr, sync::Arc};

/// Rejects peers outside private/loopback/link-local ranges (403) and requests
/// whose `Host` is not one of ours (421, DNS-rebinding defence).
///
/// Fails closed: a request without connection info is refused.
pub async fn guard(State(ctx): State<Arc<ReceiverContext>>, req: Request, next: Next) -> Response {
    let Some(ConnectInfo(peer)) = req.extensions().get::<ConnectInfo<SocketAddr>>().copied() else {
        return ApiError::Forbidden.into_response();
    };
    if !peer_allowed(peer.ip()) {
        // The path is deliberately not logged.
        tracing::warn!(peer = %peer.ip(), "rejected request from a non-private address");
        return ApiError::Forbidden.into_response();
    }
    let host_ok = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .is_some_and(|h| ctx.allowed_hosts.contains(&h.to_lowercase()));
    if !host_ok {
        tracing::debug!("rejected request with an unexpected Host header");
        return ApiError::Misdirected.into_response();
    }
    next.run(req).await
}

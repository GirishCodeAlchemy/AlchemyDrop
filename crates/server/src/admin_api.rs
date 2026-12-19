//! The loopback-only admin API behind the browser dashboard (`--browser`).
//!
//! Every route maps onto one [`AdminService`] call. Protection, in order:
//!
//! 1. the peer must be loopback (the listener is loopback-only as well);
//! 2. the `Host` header must be `127.0.0.1:<port>` or `localhost:<port>`
//!    (DNS-rebinding defence) → 421;
//! 3. state-changing requests need `Origin: http://127.0.0.1:<port>` and the
//!    custom header `X-AlchemyDrop-Admin: 1` (CSRF) → 403;
//! 4. everything below `/admin/api` except the token exchange needs the
//!    `ad_admin` cookie → 401.

use crate::{
    admin_fs,
    dto::{
        AdminSessionRequest, CreateShareBody, FsSuggestResponse, ShareCreatedDto,
        ShareSettingsPatchBody,
    },
};
use alchemydrop_core::{
    admin::{
        AdminError, AdminEvent, AdminService, CreateShareRequest, SessionId, ShareId,
        ShareSettingsPatch, StopReason,
    },
    auth::{self, AdminAuth, LoginLimiter},
    redact::Redacted,
};
use axum::{
    body::Body,
    extract::{ConnectInfo, FromRequestParts, Path, Request, State},
    http::{header, request::Parts, HeaderValue, Method, StatusCode},
    middleware::Next,
    response::{sse, IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::json;
use std::{convert::Infallible, net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::{broadcast::error::RecvError, mpsc};
use tokio_stream::wrappers::ReceiverStream;
use tokio_util::sync::CancellationToken;

/// Header every state-changing admin request must carry.
pub const CSRF_HEADER: &str = "x-alchemydrop-admin";
/// Largest accepted JSON body.
const MAX_BODY: usize = 64 * 1024;
/// Default and maximum number of access-log entries per request.
const DEFAULT_LOG_LIMIT: usize = 500;
const MAX_LOG_LIMIT: usize = 10_000;
/// Token exchanges allowed per minute (loopback peers share one key).
const SESSION_ATTEMPTS_PER_MINUTE: u32 = 30;

/// Settings of the admin listener's router.
#[derive(Clone)]
pub struct AdminConfig {
    /// The port the admin listener is actually bound to.
    pub port: u16,
    /// Token exchange and cookie validation.
    pub auth: Arc<AdminAuth>,
    /// Home directory for path suggestions (`None` = from the environment).
    pub home: Option<PathBuf>,
    /// Ends long-lived event streams when the program exits.
    pub shutdown: CancellationToken,
}

#[derive(Clone)]
pub(crate) struct AdminState {
    admin: AdminService,
    cfg: AdminConfig,
    limiter: Arc<LoginLimiter>,
}

/// Errors of the admin API (same JSON envelope as the receiver API).
#[derive(Debug)]
pub enum AdminApiError {
    /// An [`AdminService`] failure.
    Service(AdminError),
    /// 400 with a message.
    BadRequest(&'static str),
    /// 401: no valid admin cookie.
    Unauthorized,
    /// 403: wrong peer, `Origin` or CSRF header.
    Forbidden,
    /// 421: unexpected `Host`.
    Misdirected,
    /// 404 for an unknown route.
    NotFound,
    /// 429: too many token exchanges.
    RateLimited,
}

impl From<AdminError> for AdminApiError {
    fn from(e: AdminError) -> Self {
        Self::Service(e)
    }
}

impl IntoResponse for AdminApiError {
    fn into_response(self) -> Response {
        let (status, code, message) = match &self {
            Self::Service(e) => (
                StatusCode::from_u16(e.http_status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                e.code(),
                e.to_string(),
            ),
            Self::BadRequest(m) => (StatusCode::BAD_REQUEST, "bad_request", (*m).to_string()),
            Self::Unauthorized => (
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "open the dashboard from the link printed by alchemydrop".to_string(),
            ),
            Self::Forbidden => (StatusCode::FORBIDDEN, "forbidden", "forbidden".to_string()),
            Self::Misdirected => (
                StatusCode::MISDIRECTED_REQUEST,
                "misdirected_request",
                "unexpected host".to_string(),
            ),
            Self::NotFound => (StatusCode::NOT_FOUND, "not_found", "not found".to_string()),
            Self::RateLimited => (
                StatusCode::TOO_MANY_REQUESTS,
                "rate_limited",
                "too many attempts; try again later".to_string(),
            ),
        };
        let body = json!({ "error": { "code": code, "message": message } }).to_string();
        let mut res = Response::new(Body::from(body));
        *res.status_mut() = status;
        res.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        res
    }
}

/// `Query` extractor reporting errors in the admin JSON envelope.
struct Query<T>(T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequestParts<S> for Query<T> {
    type Rejection = AdminApiError;
    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, AdminApiError> {
        serde_urlencoded::from_str(parts.uri.query().unwrap_or(""))
            .map(Self)
            .map_err(|_| AdminApiError::BadRequest("invalid query string"))
    }
}

async fn read_json<T: DeserializeOwned>(req: Request) -> Result<T, AdminApiError> {
    let bytes = axum::body::to_bytes(req.into_body(), MAX_BODY)
        .await
        .map_err(|_| AdminApiError::BadRequest("request body too large"))?;
    serde_json::from_slice(&bytes).map_err(|_| AdminApiError::BadRequest("invalid JSON body"))
}

/// Builds the admin router: the API under `/admin/api` plus `extra` (static
/// pages), all behind the same peer / `Host` guard.
pub(crate) fn router(admin: AdminService, cfg: AdminConfig, extra: Router) -> Router {
    let state = AdminState {
        admin,
        cfg,
        limiter: Arc::new(LoginLimiter::with_per_minute(SESSION_ATTEMPTS_PER_MINUTE)),
    };
    Router::new()
        .route("/admin/api/session", post(open_session))
        .route("/admin/api/info", get(info))
        .route("/admin/api/shares", get(list_shares).post(create_share))
        .route(
            "/admin/api/shares/{id}",
            get(share_status).patch(update_share).delete(stop_share),
        )
        .route("/admin/api/shares/{id}/access-log", get(access_log))
        .route("/admin/api/sessions/{sid}", delete(kick))
        .route("/admin/api/events", get(events))
        .route("/admin/api/fs/suggest", get(fs_suggest))
        .route("/admin/api/{*rest}", get(not_found).post(not_found))
        .with_state(state.clone())
        .merge(extra)
        .fallback(not_found)
        .layer(axum::middleware::from_fn_with_state(state, guard))
}

async fn not_found() -> AdminApiError {
    AdminApiError::NotFound
}

/// Peer, `Host`, CSRF and cookie checks (see the module docs).
pub(crate) async fn guard(State(state): State<AdminState>, req: Request, next: Next) -> Response {
    let Some(ConnectInfo(peer)) = req.extensions().get::<ConnectInfo<SocketAddr>>().copied() else {
        return AdminApiError::Forbidden.into_response();
    };
    if !peer.ip().is_loopback() {
        tracing::warn!("rejected an admin request from a non-loopback peer");
        return AdminApiError::Forbidden.into_response();
    }
    let port = state.cfg.port;
    let headers = req.headers();
    let host_ok = headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .is_some_and(|h| {
            let h = h.to_ascii_lowercase();
            h == format!("127.0.0.1:{port}") || h == format!("localhost:{port}")
        });
    if !host_ok {
        return AdminApiError::Misdirected.into_response();
    }
    let path = req.uri().path();
    let is_api = path.starts_with("/admin/api/");
    if is_api && !matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS) {
        let origin_ok = headers
            .get(header::ORIGIN)
            .and_then(|o| o.to_str().ok())
            .is_some_and(|o| o == format!("http://127.0.0.1:{port}"));
        let csrf_ok = headers
            .get(CSRF_HEADER)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v == "1");
        if !origin_ok || !csrf_ok {
            return AdminApiError::Forbidden.into_response();
        }
    }
    let exchanging = *req.method() == Method::POST && path == "/admin/api/session";
    if is_api && !exchanging {
        let cookie_ok = headers
            .get(header::COOKIE)
            .and_then(|v| v.to_str().ok())
            .and_then(auth::admin_cookie_from_header)
            .is_some_and(|c| state.cfg.auth.check_cookie(c));
        if !cookie_ok {
            return AdminApiError::Unauthorized.into_response();
        }
    }
    next.run(req).await
}

/// `POST /admin/api/session`: the dashboard token becomes a cookie.
async fn open_session(
    State(state): State<AdminState>,
    req: Request,
) -> Result<Response, AdminApiError> {
    if state
        .limiter
        .check(std::net::IpAddr::from([127, 0, 0, 1]))
        .is_err()
    {
        return Err(AdminApiError::RateLimited);
    }
    let body: AdminSessionRequest = read_json(req).await?;
    if !state.cfg.auth.check_token(&body.token) {
        return Err(AdminApiError::Unauthorized);
    }
    let cookie = auth::admin_set_cookie(&state.cfg.auth.issue_cookie());
    let mut res = StatusCode::NO_CONTENT.into_response();
    res.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&cookie)
            .map_err(|_| AdminApiError::Service(AdminError::Internal(String::new())))?,
    );
    Ok(res)
}

async fn info(State(state): State<AdminState>) -> Response {
    Json(state.admin.server_info()).into_response()
}

async fn list_shares(State(state): State<AdminState>) -> Response {
    Json(state.admin.list_shares()).into_response()
}

async fn create_share(
    State(state): State<AdminState>,
    req: Request,
) -> Result<Response, AdminApiError> {
    let body: CreateShareBody = read_json(req).await?;
    let request = CreateShareRequest {
        paths: body.paths.into_iter().map(PathBuf::from).collect(),
        password: body.password.map(Redacted::new),
        expires_in: body.expires_in_secs.map(Duration::from_secs),
        max_downloads: body.max_downloads,
        label: body.label,
    };
    let created = state.admin.create_share(request).await?;
    let mut res = Json(ShareCreatedDto::from(created)).into_response();
    *res.status_mut() = StatusCode::CREATED;
    Ok(res)
}

async fn share_status(
    State(state): State<AdminState>,
    Path(id): Path<String>,
) -> Result<Response, AdminApiError> {
    let status = state.admin.share_status(&ShareId::from_text(id))?;
    Ok(Json(status).into_response())
}

async fn update_share(
    State(state): State<AdminState>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Response, AdminApiError> {
    let body: ShareSettingsPatchBody = read_json(req).await?;
    let patch = ShareSettingsPatch {
        password: body.password.into_option(Redacted::new),
        expires_in: body.expires_in_secs.into_option(Duration::from_secs),
        max_downloads: body.max_downloads.into_option(|n| n),
        sign_out_receivers: body.sign_out_receivers.unwrap_or(false),
    };
    let status = state
        .admin
        .update_share(&ShareId::from_text(id), patch)
        .await?;
    Ok(Json(status).into_response())
}

async fn stop_share(
    State(state): State<AdminState>,
    Path(id): Path<String>,
) -> Result<Response, AdminApiError> {
    state
        .admin
        .stop_share(&ShareId::from_text(id), StopReason::User)
        .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn kick(
    State(state): State<AdminState>,
    Path(sid): Path<String>,
) -> Result<Response, AdminApiError> {
    state.admin.kick_session(&SessionId::new(sid)).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Deserialize)]
struct LogQuery {
    limit: Option<usize>,
}

async fn access_log(
    State(state): State<AdminState>,
    Path(id): Path<String>,
    Query(q): Query<LogQuery>,
) -> Result<Response, AdminApiError> {
    let limit = q.limit.unwrap_or(DEFAULT_LOG_LIMIT).clamp(1, MAX_LOG_LIMIT);
    let entries = state.admin.access_log(&ShareId::from_text(id), limit)?;
    Ok(Json(entries).into_response())
}

#[derive(Deserialize)]
struct SuggestQuery {
    #[serde(default)]
    prefix: String,
}

async fn fs_suggest(
    State(state): State<AdminState>,
    Query(q): Query<SuggestQuery>,
) -> Result<Response, AdminApiError> {
    let home = state
        .cfg
        .home
        .clone()
        .or_else(admin_fs::home_from_env)
        .ok_or(AdminApiError::NotFound)?;
    let prefix = q.prefix;
    let result = tokio::task::spawn_blocking(move || admin_fs::suggest(&home, &prefix))
        .await
        .map_err(|_| AdminApiError::Service(AdminError::Internal("suggest failed".to_string())))?;
    match result {
        Ok(paths) => Ok(Json(FsSuggestResponse { paths }).into_response()),
        Err(admin_fs::SuggestError::Invalid) => {
            Err(AdminApiError::BadRequest("invalid path prefix"))
        }
        Err(admin_fs::SuggestError::OutsideHome) => Err(AdminApiError::BadRequest(
            "only your home folder can be browsed",
        )),
    }
}

/// `GET /admin/api/events`: every [`AdminEvent`] as one JSON message.
async fn events(State(state): State<AdminState>) -> Response {
    let mut rx = state.admin.subscribe();
    let shutdown = state.cfg.shutdown.clone();
    let (tx, out) = mpsc::channel::<Result<sse::Event, Infallible>>(256);
    tokio::spawn(async move {
        loop {
            let event = tokio::select! {
                () = shutdown.cancelled() => return,
                () = tx.closed() => return,
                received = rx.recv() => match received {
                    Ok(event) => event,
                    Err(RecvError::Lagged(_)) => AdminEvent::Resync,
                    Err(RecvError::Closed) => return,
                },
            };
            let Ok(item) = sse::Event::default().json_data(&event) else {
                continue;
            };
            // A dashboard that stopped reading must not pin this task.
            match tokio::time::timeout(Duration::from_secs(30), tx.send(Ok(item))).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) | Err(_) => return,
            }
        }
    });
    let mut res = sse::Sse::new(ReceiverStream::new(out))
        .keep_alive(sse::KeepAlive::new().interval(Duration::from_secs(15)))
        .into_response();
    let h = res.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert("x-accel-buffering", HeaderValue::from_static("no"));
    res
}

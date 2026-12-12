//! Receiver API handlers: session, info, list, stat, file.

use crate::{
    api::ApiError,
    dto::{EntryDto, ListResponse, RootInfo, SessionRequest, ShareInfo},
};
use alchemydrop_core::{
    auth::{self, Session},
    context::ReceiverContext,
    share::Share,
    transfer::{self, RangeOutcome},
    util,
    vfs::{self, EntryKind, PageRequest, SortKey, SortOrder, Target, VfsError},
};
use axum::{
    body::Body,
    extract::{ConnectInfo, FromRequestParts, Path, Request, State},
    http::{header, request::Parts, HeaderMap, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use std::{net::SocketAddr, sync::Arc};

/// Largest accepted JSON body.
const MAX_JSON_BODY: usize = 16 * 1024;

/// `Query` extractor that reports errors in our JSON envelope and decodes the
/// query string exactly once.
pub struct ApiQuery<T>(pub T);

impl<S: Send + Sync, T: serde::de::DeserializeOwned> FromRequestParts<S> for ApiQuery<T> {
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, ApiError> {
        serde_urlencoded::from_str(parts.uri.query().unwrap_or(""))
            .map(Self)
            .map_err(|_| ApiError::BadRequest("invalid query string"))
    }
}

fn client_ip(addr: SocketAddr) -> std::net::IpAddr {
    auth::canonical_ip(addr.ip())
}

/// Finds the active share and the caller's valid session, or `404`.
fn authorize(
    ctx: &ReceiverContext,
    share_id: &str,
    headers: &HeaderMap,
    addr: SocketAddr,
) -> Result<(Arc<Share>, Session), ApiError> {
    let share = ctx.registry.get(share_id).ok_or(ApiError::NotFound)?;
    let sid = headers
        .get(header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|c| auth::session_from_cookie_header(c, share_id))
        .ok_or(ApiError::NotFound)?;
    let session = ctx
        .sessions
        .validate(sid, share_id, client_ip(addr))
        .ok_or(ApiError::NotFound)?;
    Ok((share, session))
}

fn vfs_error(e: &VfsError) -> ApiError {
    match e {
        VfsError::NotFound => ApiError::NotFound,
        VfsError::BadCursor => ApiError::BadRequest("invalid cursor"),
        VfsError::StaleCursor => ApiError::Conflict(
            "stale_cursor",
            "the folder changed while paging; reload the listing",
        ),
        VfsError::Io(err) => {
            tracing::warn!(kind = ?err.kind(), "i/o error while serving a request");
            ApiError::Internal
        }
    }
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, VfsError> + Send + 'static,
) -> Result<T, ApiError> {
    match tokio::task::spawn_blocking(f).await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(vfs_error(&e)),
        Err(_) => Err(ApiError::Internal),
    }
}

/// `POST /api/s/:id/session`
pub async fn session(
    State(ctx): State<Arc<ReceiverContext>>,
    Path(share_id): Path<String>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    req: Request,
) -> Result<Response, ApiError> {
    ctx.login_limiter
        .check(addr.ip())
        .map_err(ApiError::RateLimited)?;
    let share = ctx.registry.get(&share_id).ok_or(ApiError::NotFound)?;

    let user_agent = req
        .headers()
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let bytes = axum::body::to_bytes(req.into_body(), MAX_JSON_BODY)
        .await
        .map_err(|_| ApiError::PayloadTooLarge)?;
    let body: SessionRequest =
        serde_json::from_slice(&bytes).map_err(|_| ApiError::BadRequest("invalid JSON body"))?;

    // The token comes first so that a caller without it learns nothing else.
    if !share.check_token(&body.token) {
        return Err(ApiError::NotFound);
    }
    if share.password_required() {
        let Some(password) = body.password.filter(|p| !p.is_empty()) else {
            return Err(ApiError::PasswordRequired);
        };
        let s = Arc::clone(&share);
        let ok = tokio::task::spawn_blocking(move || s.verify_password(&password))
            .await
            .map_err(|_| ApiError::Internal)?;
        if !ok {
            return Err(ApiError::InvalidPassword);
        }
    }

    let session = ctx.sessions.create(&share_id, addr.ip(), &user_agent);
    let cookie = auth::set_cookie_value(&share_id, &session.id, ctx.tls);
    let mut res = StatusCode::NO_CONTENT.into_response();
    res.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&cookie).map_err(|_| ApiError::Internal)?,
    );
    Ok(res)
}

/// `GET /api/s/:id/info`
pub async fn info(
    State(ctx): State<Arc<ReceiverContext>>,
    Path(share_id): Path<String>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Result<Json<ShareInfo>, ApiError> {
    let share = ctx.registry.get(&share_id).ok_or(ApiError::NotFound)?;
    let mut info = ShareInfo {
        host_name: ctx.host_name.clone(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        password_required: share.password_required(),
        share_id: None,
        roots: None,
        expires_at: None,
        tls: None,
    };
    if authorize(&ctx, &share_id, &headers, addr).is_ok() {
        info.share_id = Some(share.id.to_string());
        info.roots = Some(
            share
                .roots
                .iter()
                .map(|r| RootInfo {
                    alias: r.alias.clone(),
                    kind: r.kind.into(),
                })
                .collect(),
        );
        info.expires_at = share.expires_at_ms;
        info.tls = Some(ctx.tls);
    }
    Ok(Json(info))
}

/// Query of `GET /api/s/:id/list`.
#[derive(Debug, Deserialize)]
pub struct ListQuery {
    #[serde(default)]
    path: String,
    cursor: Option<String>,
    limit: Option<u16>,
    sort: Option<SortParam>,
    order: Option<OrderParam>,
    dirs_first: Option<bool>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum SortParam {
    Name,
    Size,
    Modified,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum OrderParam {
    Asc,
    Desc,
}

/// `GET /api/s/:id/list`
pub async fn list(
    State(ctx): State<Arc<ReceiverContext>>,
    Path(share_id): Path<String>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    ApiQuery(q): ApiQuery<ListQuery>,
) -> Result<Json<ListResponse>, ApiError> {
    let (share, _) = authorize(&ctx, &share_id, &headers, addr)?;
    let request = PageRequest {
        cursor: q.cursor,
        limit: q.limit,
        sort: match q.sort {
            None | Some(SortParam::Name) => SortKey::Name,
            Some(SortParam::Size) => SortKey::Size,
            Some(SortParam::Modified) => SortKey::Modified,
        },
        order: match q.order {
            None | Some(OrderParam::Asc) => SortOrder::Asc,
            Some(OrderParam::Desc) => SortOrder::Desc,
        },
        dirs_first: q.dirs_first,
    };
    let path = q.path;
    let shown = path.clone();
    let page = blocking(move || vfs::list(&share, &path, &request)).await?;
    Ok(Json(ListResponse {
        path: shown,
        entries: page.entries.into_iter().map(EntryDto::from).collect(),
        next_cursor: page.next_cursor,
        total: page.total,
    }))
}

/// Query of `GET /api/s/:id/stat`.
#[derive(Debug, Deserialize)]
pub struct StatQuery {
    #[serde(default)]
    path: String,
}

/// `GET /api/s/:id/stat`
pub async fn stat(
    State(ctx): State<Arc<ReceiverContext>>,
    Path(share_id): Path<String>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    ApiQuery(q): ApiQuery<StatQuery>,
) -> Result<Json<EntryDto>, ApiError> {
    let (share, _) = authorize(&ctx, &share_id, &headers, addr)?;
    let entry = blocking(move || vfs::stat(&share, &q.path)).await?;
    Ok(Json(entry.into()))
}

/// Query of `GET /api/s/:id/file`.
#[derive(Debug, Deserialize)]
pub struct FileQuery {
    #[serde(default)]
    path: String,
    dl: Option<String>,
}

fn header_str(headers: &HeaderMap, name: header::HeaderName) -> Option<&str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

fn set(headers: &mut HeaderMap, name: header::HeaderName, value: &str) {
    if let Ok(v) = HeaderValue::from_str(value) {
        headers.insert(name, v);
    }
}

/// `GET|HEAD /api/s/:id/file`
#[allow(clippy::too_many_lines)]
pub async fn file(
    State(ctx): State<Arc<ReceiverContext>>,
    Path(share_id): Path<String>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    method: Method,
    headers: HeaderMap,
    ApiQuery(q): ApiQuery<FileQuery>,
) -> Result<Response, ApiError> {
    let (share, _) = authorize(&ctx, &share_id, &headers, addr)?;
    let share_for_open = Arc::clone(&share);
    let path = q.path;
    let (resolved, file, meta) = blocking(move || {
        let Target::Node(resolved) = vfs::resolve(&share_for_open, &path)? else {
            return Err(VfsError::NotFound);
        };
        let (file, meta) = vfs::open_for_read(&resolved)?;
        Ok((resolved, file, meta))
    })
    .await?;
    debug_assert_eq!(resolved.kind, EntryKind::File);

    let name = resolved
        .vpath
        .rsplit('/')
        .next()
        .unwrap_or("download")
        .to_string();
    let etag = transfer::etag(meta.len, meta.mtime_ns, meta.id.ino);
    let last_modified = util::http_date(meta.modified);

    // Conditional GET → 304
    if transfer::not_modified(
        header_str(&headers, header::IF_NONE_MATCH),
        header_str(&headers, header::IF_MODIFIED_SINCE),
        &etag,
        meta.modified,
    ) {
        let mut res = StatusCode::NOT_MODIFIED.into_response();
        set(res.headers_mut(), header::ETAG, &etag);
        set(res.headers_mut(), header::LAST_MODIFIED, &last_modified);
        return Ok(res);
    }

    // Range handling (If-Range mismatch → full body)
    let range_header = header_str(&headers, header::RANGE).filter(|_| {
        transfer::if_range_allows(
            header_str(&headers, header::IF_RANGE),
            &etag,
            &last_modified,
        )
    });
    let outcome = transfer::parse_range(range_header, meta.len);
    let (status, start, len) = match outcome {
        RangeOutcome::Full => (StatusCode::OK, 0, meta.len),
        RangeOutcome::Partial { start, end } => {
            (StatusCode::PARTIAL_CONTENT, start, end - start + 1)
        }
        RangeOutcome::Unsatisfiable => return Err(ApiError::RangeNotSatisfiable(meta.len)),
    };

    let mut res = Response::new(Body::empty());
    *res.status_mut() = status;
    let h = res.headers_mut();
    set(h, header::CONTENT_TYPE, &transfer::content_type_for(&name));
    set(h, header::CONTENT_LENGTH, &len.to_string());
    set(h, header::ACCEPT_RANGES, "bytes");
    set(h, header::ETAG, &etag);
    set(h, header::LAST_MODIFIED, &last_modified);
    set(h, header::CACHE_CONTROL, "no-store");
    // Even if a browser were to render the file, it can run nothing.
    set(
        h,
        header::CONTENT_SECURITY_POLICY,
        "sandbox; default-src 'none'",
    );
    if q.dl.as_deref().is_some_and(|v| v == "1" || v == "true") {
        set(
            h,
            header::CONTENT_DISPOSITION,
            &transfer::content_disposition(&name, true),
        );
    }
    if status == StatusCode::PARTIAL_CONTENT {
        set(
            h,
            header::CONTENT_RANGE,
            &format!("bytes {start}-{}/{}", start + len - 1, meta.len),
        );
    }

    if method == Method::HEAD || len == 0 {
        return Ok(res);
    }

    let permit = Arc::clone(&ctx.transfers)
        .try_acquire_owned()
        .map_err(|_| ApiError::Busy)?;
    let stream = transfer::stream_file(
        file,
        start,
        len,
        ctx.stream,
        share.cancel.clone(),
        Some(permit),
    );
    *res.body_mut() = Body::from_stream(stream);
    Ok(res)
}

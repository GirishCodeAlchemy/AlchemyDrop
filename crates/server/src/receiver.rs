//! Receiver API handlers: session, info, list, stat, file.

use crate::{
    api::ApiError,
    dto::{EntryDto, Features, ListResponse, RootInfo, SearchResponse, SessionRequest, ShareInfo},
};
use alchemydrop_core::{
    admin::access_log::{AccessAction, AccessLogEntry, AccessOutcome},
    auth::{self, Session, MAX_SESSIONS_PER_SHARE},
    context::{ReceiverContext, TransferSpec},
    events::{Event, TransferKind},
    meter::MeterStream,
    share::Share,
    transfer::{self, RangeOutcome},
    util,
    vfs::{
        self,
        index::{live_search, IndexState, LIVE_BUDGET, MAX_QUERY_LEN},
        EntryKind, PageRequest, SortKey, SortOrder, Target, VfsError,
    },
};
use axum::{
    body::Body,
    extract::{ConnectInfo, FromRequestParts, Path, Request, State},
    http::{header, request::Parts, HeaderMap, HeaderName, HeaderValue, Method, StatusCode},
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
pub(crate) fn authorize(
    ctx: &ReceiverContext,
    share_id: &str,
    headers: &HeaderMap,
    addr: SocketAddr,
) -> Result<(Arc<Share>, Session), ApiError> {
    let share = ctx.registry.get(share_id).ok_or(ApiError::NotFound)?;
    // `Authorization: Bearer <session id>` (the CLI) or the session cookie (browsers).
    // Both name the same server-side session, so the IP binding applies to both.
    let sid = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(auth::session_from_bearer_header)
        .or_else(|| {
            headers
                .get(header::COOKIE)
                .and_then(|v| v.to_str().ok())
                .and_then(|c| auth::session_from_cookie_header(c, share_id))
        })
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

pub(crate) async fn blocking<T: Send + 'static>(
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
    let bytes = crate::api::read_body(req, MAX_JSON_BODY).await?;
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
            ctx.access_log.record(
                &share_id,
                AccessLogEntry::new(
                    addr.ip(),
                    &user_agent,
                    AccessAction::PasswordFailed,
                    AccessOutcome::Denied,
                ),
            );
            return Err(ApiError::InvalidPassword);
        }
    }

    let Some(session) = ctx.sessions.try_create(
        &share_id,
        addr.ip(),
        &user_agent,
        &share.cancel,
        MAX_SESSIONS_PER_SHARE,
    ) else {
        tracing::warn!("a share reached its session limit; refusing a new session");
        return Err(ApiError::Busy);
    };
    ctx.access_log.record(
        &share_id,
        AccessLogEntry::new(
            addr.ip(),
            &user_agent,
            AccessAction::SessionOpened,
            AccessOutcome::Ok,
        ),
    );
    ctx.events.emit(Event::SessionOpened {
        share: share_id.clone(),
        session: session.id.clone(),
        ip: session.ip,
        user_agent: session.user_agent.clone(),
    });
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
        tls_fingerprint: ctx.tls.then(|| ctx.tls_fingerprint.clone()).flatten(),
        features: None,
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
        info.expires_at = share.expires_at_ms();
        info.tls = Some(ctx.tls);
        info.features = Some(Features {
            zip: true,
            progress: true,
            search: true,
            preview: true,
            hash: true,
        });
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
    let (share, session) = authorize(&ctx, &share_id, &headers, addr)?;
    if q.cursor.is_none() {
        ctx.access_log.record(
            &share_id,
            AccessLogEntry::new(
                session.ip,
                &session.user_agent,
                AccessAction::List,
                AccessOutcome::Ok,
            )
            .with_vpath(q.path.clone()),
        );
    }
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
    let page = blocking(move || {
        let mut page = vfs::list(&share, &path, &request)?;
        if request.cursor.is_none() && !path.is_empty() {
            // A changed directory mtime schedules an index refresh.
            if let Ok(dir) = vfs::stat(&share, &path) {
                share.index.note_dir_mtime(&path, dir.modified_ms);
            }
        }
        fill_dir_stats(&share, &mut page.entries);
        Ok(page)
    })
    .await?;
    Ok(Json(ListResponse {
        path: shown,
        entries: page.entries.into_iter().map(EntryDto::from).collect(),
        next_cursor: page.next_cursor,
        total: page.total,
    }))
}

/// Fills recursive size and file count of directories from the index.
fn fill_dir_stats(share: &Share, entries: &mut [vfs::Entry]) {
    for e in entries.iter_mut().filter(|e| e.kind == EntryKind::Dir) {
        if let Some(stats) = share.index.dir_stats(&e.vpath) {
            e.size = Some(stats.size);
            e.child_count = Some(stats.files);
        }
    }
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
    let entry = blocking(move || {
        let mut entry = vfs::stat(&share, &q.path)?;
        fill_dir_stats(&share, std::slice::from_mut(&mut entry));
        Ok(entry)
    })
    .await?;
    Ok(Json(entry.into()))
}

/// Query of `GET /api/s/:id/search`.
#[derive(Debug, Deserialize)]
pub struct SearchQuery {
    q: String,
    #[serde(default)]
    path: String,
    limit: Option<u16>,
}

/// Default and maximum number of search results.
const DEFAULT_SEARCH_LIMIT: u16 = 200;
const MAX_SEARCH_LIMIT: u16 = 500;

/// `GET /api/s/:id/search`
pub async fn search(
    State(ctx): State<Arc<ReceiverContext>>,
    Path(share_id): Path<String>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    ApiQuery(q): ApiQuery<SearchQuery>,
) -> Result<Json<SearchResponse>, ApiError> {
    let (share, _) = authorize(&ctx, &share_id, &headers, addr)?;
    let chars = q.q.chars().count();
    if chars == 0 || chars > MAX_QUERY_LEN {
        return Err(ApiError::BadRequest("q must be 1 to 128 characters"));
    }
    let limit = usize::from(
        q.limit
            .unwrap_or(DEFAULT_SEARCH_LIMIT)
            .clamp(1, MAX_SEARCH_LIMIT),
    );
    let query = q.q.clone();
    let scope = q.path;
    let (output, state) = blocking(move || {
        // The scope must be a real, shareable directory (or the root).
        match vfs::resolve(&share, &scope)? {
            Target::Root => {}
            Target::Node(r) if r.kind == EntryKind::Dir => {}
            Target::Node(_) => return Err(VfsError::NotFound),
        }
        let state = share.index.state();
        let output = if state == IndexState::Ready {
            share.index.search(&query, &scope, limit)
        } else {
            live_search(&share, &query, &scope, limit, LIVE_BUDGET)
        };
        Ok((output, state))
    })
    .await?;
    Ok(Json(SearchResponse {
        query: q.q,
        results: output.results.into_iter().map(EntryDto::from).collect(),
        truncated: output.truncated,
        index_state: state.as_str().to_string(),
    }))
}

/// Query of `GET /api/s/:id/file`.
#[derive(Debug, Deserialize)]
pub struct FileQuery {
    #[serde(default)]
    path: String,
    dl: Option<String>,
}

pub(crate) fn header_str(headers: &HeaderMap, name: header::HeaderName) -> Option<&str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

pub(crate) fn set(headers: &mut HeaderMap, name: header::HeaderName, value: &str) {
    if let Ok(v) = HeaderValue::from_str(value) {
        headers.insert(name, v);
    }
}

/// Which flavour of file response to build.
#[derive(Clone, Copy)]
enum Mode {
    /// Plain download (`dl=1` adds `Content-Disposition: attachment`).
    Download { attachment: bool },
    /// Inline preview of an allow-listed type.
    Preview,
}

/// `GET|HEAD /api/s/:id/file`
pub async fn file(
    State(ctx): State<Arc<ReceiverContext>>,
    Path(share_id): Path<String>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    method: Method,
    headers: HeaderMap,
    ApiQuery(q): ApiQuery<FileQuery>,
) -> Result<Response, ApiError> {
    let attachment = q.dl.as_deref().is_some_and(|v| v == "1" || v == "true");
    serve_file(
        &ctx,
        &share_id,
        addr,
        &method,
        &headers,
        q.path,
        Mode::Download { attachment },
    )
    .await
}

/// `GET|HEAD /api/s/:id/preview`
pub async fn preview(
    State(ctx): State<Arc<ReceiverContext>>,
    Path(share_id): Path<String>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    method: Method,
    headers: HeaderMap,
    ApiQuery(q): ApiQuery<FileQuery>,
) -> Result<Response, ApiError> {
    serve_file(
        &ctx,
        &share_id,
        addr,
        &method,
        &headers,
        q.path,
        Mode::Preview,
    )
    .await
}

#[allow(clippy::too_many_lines)]
async fn serve_file(
    ctx: &Arc<ReceiverContext>,
    share_id: &str,
    addr: SocketAddr,
    method: &Method,
    headers: &HeaderMap,
    path: String,
    mode: Mode,
) -> Result<Response, ApiError> {
    let (share, session) = authorize(ctx, share_id, headers, addr)?;
    if share.downloads_exhausted() {
        // The download limit is reached: only transfers already in flight may finish.
        return Err(ApiError::NotFound);
    }
    let share_for_open = Arc::clone(&share);
    let (resolved, file, meta) = blocking(move || {
        let Target::Node(resolved) = vfs::resolve(&share_for_open, &path)? else {
            return Err(VfsError::NotFound);
        };
        let (file, meta) = vfs::open_for_read(&resolved)?;
        Ok((resolved, file, meta))
    })
    .await?;
    debug_assert_eq!(resolved.kind, EntryKind::File);

    // Display name (lossy for non-UTF-8 file names, ADR 0006): used for the
    // download file name and the preview type, never for opening the file.
    let name = vfs::names::display_last(&resolved.vpath).into_owned();
    let preview = match mode {
        Mode::Preview => Some(transfer::preview_type(&name).ok_or(ApiError::PreviewUnsupported)?),
        Mode::Download { .. } => None,
    };
    // Text previews show at most the first MiB, as one whole (non-range) response.
    let text_window = preview
        .as_ref()
        .filter(|p| p.text)
        .map(|_| meta.len.min(transfer::PREVIEW_TEXT_LIMIT));
    let total_len = text_window.unwrap_or(meta.len);
    let etag = transfer::etag(meta.len, meta.mtime_ns, meta.id.ino);
    let last_modified = util::http_date(meta.modified);

    // Conditional GET → 304
    if transfer::not_modified(
        header_str(headers, header::IF_NONE_MATCH),
        header_str(headers, header::IF_MODIFIED_SINCE),
        &etag,
        meta.modified,
    ) {
        let mut res = StatusCode::NOT_MODIFIED.into_response();
        set(res.headers_mut(), header::ETAG, &etag);
        set(res.headers_mut(), header::LAST_MODIFIED, &last_modified);
        return Ok(res);
    }

    // Range handling (If-Range mismatch → full body)
    let range_header = header_str(headers, header::RANGE)
        .filter(|_| text_window.is_none())
        .filter(|_| {
            transfer::if_range_allows(header_str(headers, header::IF_RANGE), &etag, &last_modified)
        });
    let outcome = transfer::parse_range(range_header, total_len);
    let (status, start, len) = match outcome {
        RangeOutcome::Full => (StatusCode::OK, 0, total_len),
        RangeOutcome::Partial { start, end } => {
            (StatusCode::PARTIAL_CONTENT, start, end - start + 1)
        }
        RangeOutcome::Unsatisfiable => return Err(ApiError::RangeNotSatisfiable(total_len)),
    };

    let mut res = Response::new(Body::empty());
    *res.status_mut() = status;
    let h = res.headers_mut();
    let content_type = preview.as_ref().map_or_else(
        || transfer::content_type_for(&name),
        |p| p.content_type.clone(),
    );
    set(h, header::CONTENT_TYPE, &content_type);
    set(h, header::CONTENT_LENGTH, &len.to_string());
    set(
        h,
        header::ACCEPT_RANGES,
        if text_window.is_some() {
            "none"
        } else {
            "bytes"
        },
    );
    set(h, header::ETAG, &etag);
    set(h, header::LAST_MODIFIED, &last_modified);
    set(h, header::CACHE_CONTROL, "no-store");
    // Even if a browser were to render the file, it can run nothing.
    let csp = match &preview {
        // Chrome's built-in PDF viewer does not run inside a `sandbox` frame.
        Some(p) if p.pdf => "default-src 'none'; img-src 'self'; media-src 'self'",
        Some(_) => "sandbox; default-src 'none'; img-src 'self'; media-src 'self'",
        None => "sandbox; default-src 'none'",
    };
    set(h, header::CONTENT_SECURITY_POLICY, csp);
    match mode {
        Mode::Download { attachment: true } => set(
            h,
            header::CONTENT_DISPOSITION,
            &transfer::content_disposition(&name, true),
        ),
        Mode::Preview => set(
            h,
            header::CONTENT_DISPOSITION,
            &transfer::content_disposition(&name, false),
        ),
        Mode::Download { attachment: false } => {}
    }
    if text_window.is_some_and(|w| w < meta.len) {
        set(h, HeaderName::from_static("x-truncated"), "true");
    }
    if status == StatusCode::PARTIAL_CONTENT {
        set(
            h,
            header::CONTENT_RANGE,
            &format!("bytes {start}-{}/{total_len}", start + len - 1),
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
        session.cancel.clone(),
        Some(permit),
    );
    *res.body_mut() = match mode {
        Mode::Download { .. } => {
            // Only a complete response counts towards `--max-downloads`.
            let handle = ctx.begin_transfer(
                &share,
                &session,
                TransferSpec {
                    kind: TransferKind::File,
                    label: &name,
                    vpath: &resolved.vpath,
                    total: Some(len),
                    range_start: start,
                    full: status == StatusCode::OK,
                },
            );
            Body::from_stream(MeterStream::new(stream, handle))
        }
        // Inline previews (including video range probing) are not "transfers".
        Mode::Preview => {
            if start == 0 {
                ctx.access_log.record(
                    share_id,
                    AccessLogEntry::new(
                        session.ip,
                        &session.user_agent,
                        AccessAction::Preview,
                        AccessOutcome::Ok,
                    )
                    .with_vpath(resolved.vpath.clone()),
                );
            }
            Body::from_stream(stream)
        }
    };
    Ok(res)
}

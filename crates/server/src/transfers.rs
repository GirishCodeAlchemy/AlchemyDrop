//! Receiver API: ZIP downloads, the progress event stream, SHA-256 and the
//! manifest.

use crate::{
    api::ApiError,
    dto::{
        HashResponse, ManifestLine, TransferFinishedEvent, TransferProgressEvent,
        TransferStartedEvent, WarningEvent, ZipRequest, ZipResponse,
    },
    receiver::{authorize, blocking, set, ApiQuery},
};
use alchemydrop_core::{
    auth::SessionEnd,
    context::{ReceiverContext, TransferSpec},
    events::{Event, TransferKind},
    hash::{HashKey, HashStatus},
    meter::MeterStream,
    share::StopReason,
    transfer, util,
    vfs::{self, walk::Walker, EntryKind, Target, VfsError},
    zip_stream::{self, ZipError, ZipJob, ZipPlan},
};
use axum::{
    body::Body,
    extract::{ConnectInfo, Path, Request, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    response::{sse, IntoResponse, Response},
    Json,
};
use bytes::Bytes;
use serde::Deserialize;
use std::{convert::Infallible, io, net::SocketAddr, sync::Arc, time::Duration};
use tokio::sync::{broadcast::error::RecvError, mpsc};
use tokio_stream::wrappers::ReceiverStream;

/// Largest accepted `POST /zip` body (10,000 paths of typical length fit easily).
const MAX_ZIP_BODY: usize = 2 * 1024 * 1024;
/// `EventSource` reconnect delay.
const SSE_RETRY: Duration = Duration::from_secs(3);

/// `POST /api/s/:id/zip`
pub async fn create_zip(
    State(ctx): State<Arc<ReceiverContext>>,
    Path(share_id): Path<String>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    req: Request,
) -> Result<Json<ZipResponse>, ApiError> {
    let (share, session) = authorize(&ctx, &share_id, req.headers(), addr)?;
    if share.downloads_exhausted() {
        return Err(ApiError::NotFound);
    }
    let bytes = axum::body::to_bytes(req.into_body(), MAX_ZIP_BODY)
        .await
        .map_err(|_| ApiError::PayloadTooLarge)?;
    let body: ZipRequest =
        serde_json::from_slice(&bytes).map_err(|_| ApiError::BadRequest("invalid JSON body"))?;

    let cancel = share.cancel.clone();
    let paths = body.paths;
    let share_for_plan = Arc::clone(&share);
    let plan =
        tokio::task::spawn_blocking(move || ZipPlan::build(&share_for_plan, &paths, &cancel))
            .await
            .map_err(|_| ApiError::Internal)?
            .map_err(|e| match e {
                ZipError::Empty => ApiError::BadRequest("paths must not be empty"),
                ZipError::TooManyPaths => ApiError::BadRequest("too many paths (at most 10000)"),
                ZipError::TooManyEntries => ApiError::PayloadTooLarge,
                ZipError::NotFound | ZipError::Cancelled => ApiError::NotFound,
            })?;

    let name = body
        .name
        .as_deref()
        .and_then(zip_stream::sanitize_zip_name)
        .unwrap_or_else(|| {
            zip_stream::default_zip_name(
                plan.single_folder.as_deref(),
                &ctx.host_name,
                std::time::SystemTime::now(),
            )
        });
    let plan = Arc::new(plan);
    let response = ZipResponse {
        zip_id: String::new(),
        size: plan.size(),
        entries: plan.entry_count(),
        skipped: plan.skipped,
        name: name.clone(),
    };
    let zip_id = ctx
        .zips
        .insert(&session.id, &share_id, ZipJob { plan, name });
    Ok(Json(ZipResponse { zip_id, ..response }))
}

/// `GET|HEAD /api/s/:id/zip/:zip_id`
pub async fn download_zip(
    State(ctx): State<Arc<ReceiverContext>>,
    Path((share_id, zip_id)): Path<(String, String)>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    method: Method,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let (share, session) = authorize(&ctx, &share_id, &headers, addr)?;
    if share.downloads_exhausted() {
        return Err(ApiError::NotFound);
    }
    let job = ctx
        .zips
        .get(&zip_id, &session.id, &share_id)
        .ok_or(ApiError::NotFound)?;
    let size = job.plan.size();

    let mut res = Response::new(Body::empty());
    let h = res.headers_mut();
    set(h, header::CONTENT_TYPE, "application/zip");
    set(h, header::CONTENT_LENGTH, &size.to_string());
    set(h, header::ACCEPT_RANGES, "none");
    set(h, header::CACHE_CONTROL, "no-store");
    set(
        h,
        header::CONTENT_SECURITY_POLICY,
        "sandbox; default-src 'none'",
    );
    set(
        h,
        header::CONTENT_DISPOSITION,
        &transfer::content_disposition(&job.name, true),
    );
    if method == Method::HEAD {
        return Ok(res);
    }

    let permit = Arc::clone(&ctx.transfers)
        .try_acquire_owned()
        .map_err(|_| ApiError::Busy)?;
    let events = ctx.events.clone();
    let (warn_share, warn_session) = (share_id.clone(), session.id.clone());
    let warn: Arc<dyn Fn(String) + Send + Sync> = Arc::new(move |message| {
        tracing::warn!(share = %warn_share, "zip entry problem");
        events.emit(Event::Warning {
            share: warn_share.clone(),
            session: Some(warn_session.clone()),
            message,
        });
    });
    let handle = ctx.begin_transfer(
        &share,
        &session,
        TransferSpec {
            kind: TransferKind::Zip,
            label: &job.name,
            vpath: &job.name,
            total: Some(size),
            range_start: 0,
            full: true,
        },
    );
    let stream = zip_stream::stream_zip(
        Arc::clone(&job.plan),
        Arc::clone(&share),
        ctx.stream,
        session.cancel.clone(),
        Some(permit),
        warn,
    );
    *res.body_mut() = Body::from_stream(MeterStream::new(stream, handle));
    Ok(res)
}

fn sse_json<T: serde::Serialize>(name: &str, payload: &T) -> sse::Event {
    sse::Event::default()
        .event(name)
        .json_data(payload)
        .unwrap_or_else(|_| sse::Event::default().event(name).data("{}"))
}

fn to_sse(event: &Event) -> Option<sse::Event> {
    Some(match event {
        Event::TransferStarted {
            transfer,
            kind,
            label,
            total,
            range_start,
            ..
        } => sse_json(
            "transfer_started",
            &TransferStartedEvent {
                transfer: *transfer,
                kind: kind.as_str().to_string(),
                label: label.clone(),
                total: *total,
                range_start: *range_start,
            },
        ),
        Event::TransferProgress {
            transfer,
            sent,
            total,
            rate_bps,
            ..
        } => sse_json(
            "transfer_progress",
            &TransferProgressEvent {
                transfer: *transfer,
                sent: *sent,
                total: *total,
                rate_bps: *rate_bps,
            },
        ),
        Event::TransferFinished {
            transfer,
            outcome,
            sent,
            duration_ms,
            ..
        } => sse_json(
            "transfer_finished",
            &TransferFinishedEvent {
                transfer: *transfer,
                outcome: outcome.as_str().to_string(),
                sent: *sent,
                duration_ms: *duration_ms,
            },
        ),
        Event::Warning { message, .. } => sse_json(
            "warning",
            &WarningEvent {
                message: message.clone(),
            },
        ),
        Event::SessionOpened { .. } | Event::SessionClosed { .. } | Event::ShareStopped { .. } => {
            return None
        }
    })
}

/// `GET /api/s/:id/events` — server-sent events for the caller's own session.
pub async fn events(
    State(ctx): State<Arc<ReceiverContext>>,
    Path(share_id): Path<String>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let (share, session) = authorize(&ctx, &share_id, &headers, addr)?;
    let mut rx = ctx.events.subscribe();
    let share_cancel = share.cancel.clone();
    let session_cancel = session.cancel.clone();
    let session_end = session.clone();
    let session_id = session.id;
    let (tx, out) = mpsc::channel::<Result<sse::Event, Infallible>>(64);

    tokio::spawn(async move {
        let first = sse::Event::default()
            .event("ready")
            .retry(SSE_RETRY)
            .data("{}");
        if tx.send(Ok(first)).await.is_err() {
            return;
        }
        let heartbeat = ctx.heartbeat.max(Duration::from_millis(10));
        let mut beat = tokio::time::interval(heartbeat);
        beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        beat.tick().await;
        loop {
            let item = tokio::select! {
                biased;
                // The share's own token is checked first: a stopped share also
                // cancels every session below it.
                () = share_cancel.cancelled() => {
                    let reason = share.stop_reason().map_or("user", StopReason::as_str);
                    let payload = serde_json::json!({ "reason": reason }).to_string();
                    let _ = tx.send(Ok(sse::Event::default().event("share_stopped").data(payload))).await;
                    return;
                }
                () = session_cancel.cancelled() => {
                    let name = match session_end.end_reason() {
                        Some(SessionEnd::SignedOut) => "signed_out",
                        _ => "kicked",
                    };
                    let _ = tx.send(Ok(sse::Event::default().event(name).data("{}"))).await;
                    return;
                }
                () = tx.closed() => return,
                _ = beat.tick() => Some(sse::Event::default().event("heartbeat").data("{}")),
                received = rx.recv() => match received {
                    Ok(ev) if ev.session() == Some(session_id.as_str()) => to_sse(&ev),
                    Ok(_) | Err(RecvError::Lagged(_)) => None,
                    Err(RecvError::Closed) => return,
                },
            };
            if let Some(item) = item {
                // A client that stopped reading must not pin this task.
                match tokio::time::timeout(heartbeat * 2, tx.send(Ok(item))).await {
                    Ok(Ok(())) => {}
                    Ok(Err(_)) | Err(_) => return,
                }
            }
        }
    });

    let mut res = sse::Sse::new(ReceiverStream::new(out)).into_response();
    let h = res.headers_mut();
    set(h, header::CACHE_CONTROL, "no-store");
    h.insert("x-accel-buffering", HeaderValue::from_static("no"));
    Ok(res)
}

/// Query of `GET /api/s/:id/hash` and `GET /api/s/:id/manifest`.
#[derive(Debug, Deserialize)]
pub struct PathQuery {
    #[serde(default)]
    path: String,
}

/// `GET /api/s/:id/hash`
pub async fn hash(
    State(ctx): State<Arc<ReceiverContext>>,
    Path(share_id): Path<String>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    ApiQuery(q): ApiQuery<PathQuery>,
) -> Result<Response, ApiError> {
    let (share, _) = authorize(&ctx, &share_id, &headers, addr)?;
    let share_for_open = Arc::clone(&share);
    let (file, meta) = blocking(move || {
        let Target::Node(resolved) = vfs::resolve(&share_for_open, &q.path)? else {
            return Err(VfsError::NotFound);
        };
        vfs::open_for_read(&resolved)
    })
    .await?;
    let status = ctx
        .hashes
        .request(file, HashKey::of(&meta), share.cancel.clone());
    Ok(match status {
        HashStatus::Ready(sha256) => Json(HashResponse {
            sha256: Some(sha256),
            state: None,
            progress: None,
        })
        .into_response(),
        HashStatus::Computing { progress } => (
            StatusCode::ACCEPTED,
            Json(HashResponse {
                sha256: None,
                state: Some("computing".to_string()),
                progress: Some(progress),
            }),
        )
            .into_response(),
    })
}

/// Flush the manifest after this many buffered bytes…
const MANIFEST_FLUSH_BYTES: usize = 16 * 1024;
/// …or this long after the previous flush, so the first lines arrive early.
const MANIFEST_FLUSH_AFTER: Duration = Duration::from_millis(50);

/// `GET /api/s/:id/manifest` — NDJSON, streamed, never buffered in full.
pub async fn manifest(
    State(ctx): State<Arc<ReceiverContext>>,
    Path(share_id): Path<String>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    ApiQuery(q): ApiQuery<PathQuery>,
) -> Result<Response, ApiError> {
    let (share, _) = authorize(&ctx, &share_id, &headers, addr)?;
    let share_for_walk = Arc::clone(&share);
    // Resolve eagerly so a bad path is a 404 rather than an empty 200.
    let walker = blocking(move || Walker::new(&share_for_walk, &q.path)).await?;

    let (tx, rx) = mpsc::channel::<io::Result<Bytes>>(4);
    let hashes = Arc::clone(&ctx.hashes);
    let cancel = share.cancel.clone();
    let stall = ctx.stream.stall_timeout;
    let rt = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        let send = |buf: Vec<u8>| -> bool {
            rt.block_on(async {
                matches!(
                    tokio::time::timeout(stall, tx.send(Ok(Bytes::from(buf)))).await,
                    Ok(Ok(()))
                )
            })
        };
        let mut buf: Vec<u8> = Vec::with_capacity(MANIFEST_FLUSH_BYTES + 1024);
        let mut last_flush = std::time::Instant::now();
        for item in walker {
            if cancel.is_cancelled() {
                let _ = tx.try_send(Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "share stopped",
                )));
                return;
            }
            let is_file = item.kind == EntryKind::File;
            let line = ManifestLine {
                vpath: item.vpath,
                kind: item.kind.into(),
                size: is_file.then_some(item.size),
                mtime_ms: util::unix_ms(item.modified),
                etag: is_file.then(|| transfer::etag(item.size, item.mtime_ns, item.id.ino)),
                sha256: if is_file {
                    hashes.cached(&HashKey::from_parts(
                        item.id.dev,
                        item.id.ino,
                        item.size,
                        item.mtime_ns,
                    ))
                } else {
                    None
                },
            };
            if serde_json::to_writer(&mut buf, &line).is_err() {
                return;
            }
            buf.push(b'\n');
            if buf.len() >= MANIFEST_FLUSH_BYTES || last_flush.elapsed() >= MANIFEST_FLUSH_AFTER {
                if !send(std::mem::replace(
                    &mut buf,
                    Vec::with_capacity(MANIFEST_FLUSH_BYTES + 1024),
                )) {
                    return;
                }
                last_flush = std::time::Instant::now();
            }
        }
        if !buf.is_empty() {
            let _ = send(buf);
        }
    });

    let mut res = Response::new(Body::from_stream(ReceiverStream::new(rx)));
    let h = res.headers_mut();
    set(h, header::CONTENT_TYPE, "application/x-ndjson");
    set(h, header::CACHE_CONTROL, "no-store");
    Ok(res)
}

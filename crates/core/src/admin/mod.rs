//! [`AdminService`]: the single control API of the sender.
//!
//! The terminal UI, the browser dashboard (through the loopback admin router)
//! and the native window all drive a share exclusively through this type
//! (AGENTS.md §2.7). It owns the lifecycle rules:
//!
//! * **stop** cancels every stream of the share at once, drops its sessions,
//!   removes it from the registry and publishes [`AdminEvent::ShareStopped`];
//! * **expiry** is one scheduler task sleeping until the nearest deadline;
//! * **max downloads** counts completed whole-file / ZIP downloads (see
//!   [`ReceiverContext::begin_transfer`]);
//! * **kick** ends one session and cancels only that session's transfers;
//! * keep-awake follows the number of active transfers ([`PowerGuard`]).

pub mod access_log;
#[cfg(test)]
mod tests;
mod types;

pub use access_log::{AccessAction, AccessLogEntry, AccessLogs, AccessOutcome};
pub use types::{
    AdminError, AdminEvent, CreateShareRequest, RootKind, RootSummary, ServerInfo, ServerMode,
    SessionId, SessionInfo, ShareCreated, ShareLink, ShareSettingsPatch, ShareStatus, ShareSummary,
    Totals, TransferInfo,
};

pub use crate::share::{ShareId, StopReason};

use crate::{
    context::ReceiverContext,
    events::Event,
    meter::TransferSnapshot,
    power::PowerGuard,
    redact::Redacted,
    share::{LimitState, Share, ShareError, ShareOptions},
};
use qrcode::{render::svg, EcLevel, QrCode};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::{broadcast, Notify},
    time::Instant,
};
use tokio_util::sync::CancellationToken;

/// Admin events buffered per subscriber before the oldest are dropped.
const ADMIN_EVENT_CAPACITY: usize = 1024;
/// Longest label kept.
const MAX_LABEL_CHARS: usize = 80;
/// How often [`AdminEvent::AggregateRate`] is published.
const AGGREGATE_INTERVAL: Duration = Duration::from_secs(1);

/// The link of a share, kept so dashboards can show it again after a reload.
#[derive(Debug, Clone)]
struct Link {
    url: ShareLink,
    qr_svg: String,
}

struct Inner {
    ctx: Arc<ReceiverContext>,
    info: ServerInfo,
    events: broadcast::Sender<AdminEvent>,
    links: Mutex<HashMap<String, Link>>,
    power: PowerGuard,
    /// Wakes the expiry scheduler when a deadline appears or changes.
    resched: Notify,
    shutdown: CancellationToken,
}

/// Cloneable handle to the control API.
#[derive(Clone)]
pub struct AdminService {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for AdminService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AdminService")
            .field("info", &self.inner.info)
            .finish_non_exhaustive()
    }
}

fn map_share_error(e: ShareError) -> AdminError {
    match e {
        ShareError::NoPaths => AdminError::InvalidPath(e.to_string()),
        ShareError::Unreadable { .. } | ShareError::Special(_) | ShareError::NoName(_) => {
            AdminError::InvalidPath(e.to_string())
        }
        ShareError::Hidden(_) | ShareError::Symlink(_) => {
            AdminError::HiddenOrSymlinkRoot(e.to_string())
        }
        ShareError::Password(_) => AdminError::Internal(e.to_string()),
    }
}

fn internal(e: impl std::fmt::Display) -> AdminError {
    AdminError::Internal(e.to_string())
}

/// Sum of the transfer rates (the value of [`AdminEvent::AggregateRate`]).
#[must_use]
pub fn aggregate_rate(active: &[TransferSnapshot]) -> u64 {
    active.iter().map(|t| t.rate_bps).sum()
}

fn host_for_url(ip: &str) -> String {
    if ip.contains(':') && !ip.starts_with('[') {
        format!("[{ip}]")
    } else {
        ip.to_string()
    }
}

/// Renders `url` as an SVG document (no XML prolog, ready to embed).
fn qr_svg(url: &str) -> String {
    QrCode::with_error_correction_level(url.as_bytes(), EcLevel::L)
        .map(|code| {
            let doc = code
                .render::<svg::Color>()
                .min_dimensions(200, 200)
                .quiet_zone(true)
                .build();
            doc.find("<svg")
                .map_or_else(|| doc.clone(), |i| doc[i..].to_string())
        })
        .unwrap_or_default()
}

impl AdminService {
    /// Starts the control API on top of the receiver state, keeping the
    /// machine awake during transfers. Must be called inside a Tokio runtime.
    #[must_use]
    pub fn new(ctx: Arc<ReceiverContext>, info: ServerInfo) -> Self {
        Self::with_power(ctx, info, PowerGuard::system())
    }

    /// Like [`new`](Self::new) with a custom keep-awake guard (tests).
    #[must_use]
    pub fn with_power(ctx: Arc<ReceiverContext>, info: ServerInfo, power: PowerGuard) -> Self {
        let inner = Arc::new(Inner {
            ctx,
            info,
            events: broadcast::channel(ADMIN_EVENT_CAPACITY).0,
            links: Mutex::new(HashMap::new()),
            power,
            resched: Notify::new(),
            shutdown: CancellationToken::new(),
        });
        // Subscribe before spawning so no event emitted after `new` returns is missed.
        let rx = inner.ctx.events.subscribe();
        tokio::spawn(translate(Arc::clone(&inner), rx));
        tokio::spawn(schedule_expiry(Arc::clone(&inner)));
        tokio::spawn(tick_aggregate(Arc::clone(&inner)));
        Self { inner }
    }

    /// Stops the background tasks. Shares are not touched: call
    /// [`stop_all`](Self::stop_all) first when exiting.
    pub fn close(&self) {
        self.inner.shutdown.cancel();
    }

    /// Facts about this sender.
    #[must_use]
    pub fn server_info(&self) -> ServerInfo {
        self.inner.info.clone()
    }

    /// Creates a share from `req`.
    ///
    /// # Errors
    /// [`AdminError::InvalidPath`] / [`AdminError::HiddenOrSymlinkRoot`] for
    /// roots that cannot be shared, [`AdminError::BadRequest`] for a zero
    /// expiry or download limit.
    pub async fn create_share(&self, req: CreateShareRequest) -> Result<ShareCreated, AdminError> {
        if req.expires_in.is_some_and(|d| d.is_zero()) {
            return Err(AdminError::BadRequest(
                "the expiry must be longer than zero".to_string(),
            ));
        }
        if req.max_downloads == Some(0) {
            return Err(AdminError::BadRequest(
                "the download limit must be at least 1".to_string(),
            ));
        }
        let opts = ShareOptions {
            password: req.password.filter(|p| !p.expose().is_empty()),
            expires_in: req.expires_in,
            max_downloads: req.max_downloads,
            label: req
                .label
                .map(|l| l.trim().chars().take(MAX_LABEL_CHARS).collect()),
            index_cap: None,
        };
        let ctx = Arc::clone(&self.inner.ctx);
        let paths = req.paths;
        // Path checks, canonicalisation and password hashing are blocking work.
        let (share, token) = tokio::task::spawn_blocking(move || ctx.registry.create(&paths, opts))
            .await
            .map_err(internal)?
            .map_err(map_share_error)?;

        let info = &self.inner.info;
        let scheme = match info.mode {
            ServerMode::Http => "http",
            ServerMode::Https => "https",
        };
        // Under TLS the SPKI pin rides in the fragment too: fragments never
        // reach the network, so only the people holding the link learn it.
        let pin = match (info.mode, &info.tls_pin) {
            (ServerMode::Https, Some(pin)) => format!("&fp={pin}"),
            _ => String::new(),
        };
        let url = format!(
            "{scheme}://{}:{}/s/{}#k={}{pin}",
            host_for_url(&info.ip),
            info.port,
            share.id.as_str(),
            token.expose()
        );
        let qr = qr_svg(&url);
        self.links().insert(
            share.id.to_string(),
            Link {
                url: ShareLink::new(url.clone()),
                qr_svg: qr.clone(),
            },
        );
        let created = ShareCreated {
            id: share.id.clone(),
            url: Redacted::new(url),
            qr_svg: qr,
            roots: root_summaries(&share),
            expires_at: share.expires_at_ms(),
            tls_fingerprint: info.tls_fingerprint.clone(),
        };
        self.emit(AdminEvent::ShareCreated {
            share: self.summary(&share),
        });
        self.inner.resched.notify_one();
        Ok(created)
    }

    /// Checks whether `path` could be shared, with the exact rules of
    /// [`create_share`](Self::create_share) (exists, not hidden, not a
    /// symlink, regular file or folder). Does blocking file I/O: call it from
    /// a blocking task. Used by front-ends that accept dropped files, to
    /// report every unusable path instead of only the first.
    ///
    /// # Errors
    /// [`AdminError::InvalidPath`] or [`AdminError::HiddenOrSymlinkRoot`].
    pub fn check_path(&self, path: &std::path::Path) -> Result<(), AdminError> {
        crate::share::check_root(path).map_err(map_share_error)
    }

    /// Changes a running share's password, expiry or download limit.
    ///
    /// A new password applies to **new** sessions; current receivers keep
    /// working unless `sign_out_receivers` is set.
    ///
    /// # Errors
    /// [`AdminError::NotFound`] for an unknown share,
    /// [`AdminError::BadRequest`] for zero values,
    /// [`AdminError::Conflict`] when lowering the limit ended the share.
    pub async fn update_share(
        &self,
        id: &ShareId,
        patch: ShareSettingsPatch,
    ) -> Result<ShareStatus, AdminError> {
        let share = self.share(id)?;
        if patch.expires_in == Some(Some(Duration::ZERO)) {
            return Err(AdminError::BadRequest(
                "the expiry must be longer than zero".to_string(),
            ));
        }
        if patch.max_downloads == Some(Some(0)) {
            return Err(AdminError::BadRequest(
                "the download limit must be at least 1".to_string(),
            ));
        }
        if let Some(password) = patch.password {
            let target = Arc::clone(&share);
            let password = password.map(Redacted::into_inner);
            tokio::task::spawn_blocking(move || target.set_password(password.as_deref()))
                .await
                .map_err(internal)?
                .map_err(map_share_error)?;
        }
        if let Some(expires_in) = patch.expires_in {
            share.set_expiry(expires_in);
            self.inner.resched.notify_one();
        }
        if let Some(max) = patch.max_downloads {
            share.set_max_downloads(max);
            if share.limit_state_now() == LimitState::Exhausted {
                self.inner
                    .ctx
                    .stop_share_with(id.as_str(), StopReason::MaxDownloadsReached);
                return Err(AdminError::Conflict(
                    "the download limit is already reached; the share has stopped".to_string(),
                ));
            }
        }
        if patch.sign_out_receivers {
            self.inner.ctx.sign_out_share(id.as_str());
        }
        self.emit(AdminEvent::ShareUpdated {
            share: self.summary(&share),
        });
        self.share_status(id)
    }

    /// Stops a share right now: its in-flight downloads are cancelled, its
    /// receivers are dropped, and its link stops working.
    ///
    /// # Errors
    /// [`AdminError::NotFound`] if the share is not running.
    // The seam is async by contract (docs/prompts/M4): front-ends await it, and a
    // remote implementation would really suspend. Today these calls complete inline.
    #[allow(clippy::unused_async)]
    pub async fn stop_share(&self, id: &ShareId, reason: StopReason) -> Result<(), AdminError> {
        if self.inner.ctx.stop_share_with(id.as_str(), reason) {
            Ok(())
        } else {
            Err(AdminError::NotFound)
        }
    }

    /// Starts the `--hash` pass for a share: every file's SHA-256 is computed
    /// in the background at low priority, so receivers get digests instantly.
    /// Must be called inside a Tokio runtime.
    ///
    /// # Errors
    /// [`AdminError::NotFound`] for an unknown share, [`AdminError::Internal`]
    /// if the thread cannot start.
    pub fn precompute_hashes(&self, id: &ShareId) -> Result<(), AdminError> {
        let share = self
            .inner
            .ctx
            .registry
            .peek(id.as_str())
            .ok_or(AdminError::NotFound)?;
        self.inner
            .ctx
            .hashes
            .spawn_precompute(share, tokio::runtime::Handle::current())
            .map(drop)
            .map_err(|e| AdminError::Internal(format!("could not start hashing: {e}")))
    }

    /// Stops every share.
    // The seam is async by contract (docs/prompts/M4): front-ends await it, and a
    // remote implementation would really suspend. Today these calls complete inline.
    #[allow(clippy::unused_async)]
    pub async fn stop_all(&self, reason: StopReason) {
        for share in self.inner.ctx.registry.list() {
            self.inner.ctx.stop_share_with(share.id.as_str(), reason);
        }
    }

    /// Kicks one receiver: it is signed out and its transfers are cancelled.
    ///
    /// # Errors
    /// [`AdminError::NotFound`] for an unknown session.
    // The seam is async by contract (docs/prompts/M4): front-ends await it, and a
    // remote implementation would really suspend. Today these calls complete inline.
    #[allow(clippy::unused_async)]
    pub async fn kick_session(&self, sid: &SessionId) -> Result<(), AdminError> {
        self.inner
            .ctx
            .kick_session(sid.as_str())
            .map(|_| ())
            .ok_or(AdminError::NotFound)
    }

    /// Every running share, oldest first.
    #[must_use]
    pub fn list_shares(&self) -> Vec<ShareSummary> {
        self.inner
            .ctx
            .registry
            .list()
            .iter()
            .filter(|s| s.is_active())
            .map(|s| self.summary(s))
            .collect()
    }

    /// A share with its receivers, transfers and counters.
    ///
    /// # Errors
    /// [`AdminError::NotFound`] if the share is not running.
    pub fn share_status(&self, id: &ShareId) -> Result<ShareStatus, AdminError> {
        let share = self.share(id)?;
        let active = self.inner.ctx.meter.active();
        let mine: Vec<&TransferSnapshot> = active
            .iter()
            .filter(|t| t.share == share.id.as_str())
            .collect();
        let sessions: Vec<SessionInfo> = self
            .inner
            .ctx
            .sessions
            .list_share(share.id.as_str())
            .iter()
            .map(|s| session_info(s, &active))
            .collect();
        let transfers: Vec<TransferInfo> = mine.iter().map(|t| transfer_info(t)).collect();
        let summary = self.summary(&share);
        let totals = Totals {
            receivers: summary.receivers,
            active_transfers: summary.active_transfers,
            downloads_completed: summary.downloads_completed,
            bytes_sent: summary.bytes_sent,
            rate_bps: mine.iter().map(|t| t.rate_bps).sum(),
        };
        let qr = self
            .links()
            .get(share.id.as_str())
            .map(|l| l.qr_svg.clone())
            .unwrap_or_default();
        Ok(ShareStatus {
            summary,
            sessions,
            transfers,
            totals,
            qr_svg: qr,
        })
    }

    /// Subscribes to everything that happens from now on.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<AdminEvent> {
        self.inner.events.subscribe()
    }

    /// The newest `limit` access-log entries of a share, newest first.
    ///
    /// # Errors
    /// [`AdminError::NotFound`] if the share is not running.
    pub fn access_log(
        &self,
        id: &ShareId,
        limit: usize,
    ) -> Result<Vec<AccessLogEntry>, AdminError> {
        self.share(id)?;
        Ok(self.inner.ctx.access_log.list(id.as_str(), limit))
    }

    /// Also append every access-log entry to `path` as JSONL (`0600`).
    ///
    /// # Errors
    /// If the file cannot be opened.
    pub fn enable_access_log_file(&self, path: &std::path::Path) -> std::io::Result<()> {
        self.inner.ctx.access_log.enable_file(path)
    }

    /// Waits until the access-log file has caught up (tests, shutdown).
    pub fn flush_access_log(&self) {
        self.inner.ctx.access_log.flush();
    }

    /// True while the machine is being kept awake for transfers.
    #[must_use]
    pub fn keeping_awake(&self) -> bool {
        self.inner.power.is_held()
    }

    fn share(&self, id: &ShareId) -> Result<Arc<Share>, AdminError> {
        self.inner
            .ctx
            .registry
            .get(id.as_str())
            .ok_or(AdminError::NotFound)
    }

    fn links(&self) -> std::sync::MutexGuard<'_, HashMap<String, Link>> {
        self.inner
            .links
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn emit(&self, event: AdminEvent) {
        let _ = self.inner.events.send(event);
    }

    fn summary(&self, share: &Share) -> ShareSummary {
        summarize(&self.inner, share)
    }
}

fn root_summaries(share: &Share) -> Vec<RootSummary> {
    share
        .roots
        .iter()
        .map(|r| RootSummary {
            alias: r.alias.clone(),
            path: r.canonical.display().to_string(),
            kind: r.kind.into(),
        })
        .collect()
}

fn summarize(inner: &Inner, share: &Share) -> ShareSummary {
    let id = share.id.as_str();
    let active = inner.ctx.meter.active();
    let mine: Vec<&TransferSnapshot> = active.iter().filter(|t| t.share == id).collect();
    let url = inner
        .links
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(id)
        .map_or_else(|| ShareLink::new(String::new()), |l| l.url.clone());
    ShareSummary {
        id: id.to_string(),
        label: share.label.clone(),
        roots: root_summaries(share),
        url,
        created_at: crate::util::unix_ms(share.created_at),
        expires_at: share.expires_at_ms(),
        password_set: share.password_required(),
        max_downloads: share.max_downloads(),
        downloads_completed: share.downloads_completed(),
        receivers: u32::try_from(inner.ctx.sessions.list_share(id).len()).unwrap_or(u32::MAX),
        active_transfers: u32::try_from(mine.len()).unwrap_or(u32::MAX),
        bytes_sent: share.bytes_sent() + mine.iter().map(|t| t.sent).sum::<u64>(),
    }
}

fn transfer_info(t: &TransferSnapshot) -> TransferInfo {
    TransferInfo {
        id: t.id,
        session: t.session.clone(),
        kind: t.kind.as_str().to_string(),
        label: t.label.clone(),
        sent: t.sent,
        total: t.total,
        rate_bps: t.rate_bps,
    }
}

fn session_info(s: &crate::auth::Session, active: &[TransferSnapshot]) -> SessionInfo {
    let mine: Vec<&TransferSnapshot> = active.iter().filter(|t| t.session == s.id).collect();
    SessionInfo {
        id: s.id.clone(),
        share: s.share_id.clone(),
        ip: s.ip.to_string(),
        user_agent: access_log::short_user_agent(&s.user_agent),
        connected_at: s.opened_ms,
        bytes_sent: s.bytes_done() + mine.iter().map(|t| t.sent).sum::<u64>(),
        rate_bps: mine.iter().map(|t| t.rate_bps).sum(),
        active_transfers: u32::try_from(mine.len()).unwrap_or(u32::MAX),
    }
}

/// Turns receiver-side events into [`AdminEvent`]s, in order.
async fn translate(inner: Arc<Inner>, mut rx: broadcast::Receiver<Event>) {
    use broadcast::error::RecvError;
    loop {
        let received = tokio::select! {
            () = inner.shutdown.cancelled() => return,
            r = rx.recv() => r,
        };
        match received {
            Ok(event) => forward(&inner, event),
            Err(RecvError::Lagged(_)) => {
                let _ = inner.events.send(AdminEvent::Resync);
            }
            Err(RecvError::Closed) => return,
        }
    }
}

/// The dashboard's view of a receiver that just connected.
fn opened_event(
    inner: &Inner,
    share: String,
    session: &str,
    ip: std::net::IpAddr,
    user_agent: &str,
) -> AdminEvent {
    let info = inner.ctx.sessions.get(session).map_or_else(
        || SessionInfo {
            id: session.to_string(),
            share: share.clone(),
            ip: ip.to_string(),
            user_agent: access_log::short_user_agent(user_agent),
            connected_at: crate::util::unix_ms(std::time::SystemTime::now()),
            bytes_sent: 0,
            rate_bps: 0,
            active_transfers: 0,
        },
        |s| session_info(&s, &[]),
    );
    AdminEvent::SessionOpened {
        share,
        session: info,
    }
}

fn forward(inner: &Inner, event: Event) {
    let admin = match event {
        Event::SessionOpened {
            share,
            session,
            ip,
            user_agent,
        } => opened_event(inner, share, &session, ip, &user_agent),
        Event::SessionClosed {
            share,
            session,
            reason,
        } => AdminEvent::SessionClosed {
            share,
            session,
            reason,
        },
        Event::TransferStarted {
            share,
            session,
            transfer,
            kind,
            label,
            total,
            ..
        } => {
            inner.power.update(inner.ctx.meter.active().len());
            AdminEvent::TransferStarted {
                share,
                transfer: TransferInfo {
                    id: transfer,
                    session,
                    kind: kind.as_str().to_string(),
                    label,
                    sent: 0,
                    total,
                    rate_bps: 0,
                },
            }
        }
        Event::TransferProgress {
            share,
            session,
            transfer,
            sent,
            total,
            rate_bps,
        } => AdminEvent::TransferProgress {
            share,
            session,
            transfer,
            sent,
            total,
            rate_bps,
        },
        Event::TransferFinished {
            share,
            session,
            transfer,
            outcome,
            sent,
            duration_ms,
        } => {
            inner.power.update(inner.ctx.meter.active().len());
            AdminEvent::TransferFinished {
                share,
                session,
                transfer,
                outcome: outcome.as_str().to_string(),
                sent,
                duration_ms,
            }
        }
        Event::ShareStopped { share, reason } => {
            inner
                .links
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&share);
            AdminEvent::ShareStopped { id: share, reason }
        }
        Event::Warning {
            share,
            session,
            message,
        } => AdminEvent::Warning {
            share,
            session,
            message,
        },
    };
    let _ = inner.events.send(admin);
}

/// One task for every expiry: sleeps until the nearest deadline and is woken
/// whenever a deadline is added or changed.
async fn schedule_expiry(inner: Arc<Inner>) {
    loop {
        let now = Instant::now();
        let mut next: Option<Instant> = None;
        for share in inner.ctx.registry.list() {
            match share.expires_at() {
                Some(deadline) if deadline <= now => {
                    tracing::debug!(share = %share.id, "share expired");
                    inner
                        .ctx
                        .stop_share_with(share.id.as_str(), StopReason::Expired);
                }
                Some(deadline) => next = Some(next.map_or(deadline, |n| n.min(deadline))),
                None => {}
            }
        }
        let sleep = async {
            match next {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = inner.shutdown.cancelled() => return,
            () = inner.resched.notified() => {}
            () = sleep => {}
        }
    }
}

/// Publishes [`AdminEvent::AggregateRate`] once per second and re-syncs the
/// keep-awake guard with the real number of active transfers.
async fn tick_aggregate(inner: Arc<Inner>) {
    let mut interval = tokio::time::interval(AGGREGATE_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    interval.tick().await;
    loop {
        tokio::select! {
            () = inner.shutdown.cancelled() => return,
            _ = interval.tick() => {}
        }
        let active = inner.ctx.meter.active();
        inner.power.update(active.len());
        let _ = inner.events.send(AdminEvent::AggregateRate {
            bps: aggregate_rate(&active),
        });
    }
}

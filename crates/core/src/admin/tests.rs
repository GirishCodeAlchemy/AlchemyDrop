//! Lifecycle tests of [`AdminService`] without any HTTP: transfers are
//! simulated through `ReceiverContext::begin_transfer`, exactly like the
//! server handlers do.

use super::*;
use crate::{
    context::{
        allowed_hosts, ReceiverConfig, ReceiverContext, TransferSpec, DEFAULT_HEARTBEAT,
        DEFAULT_MAX_TRANSFERS,
    },
    events::TransferKind,
    power::{PowerBackend, PowerHold},
    transfer::StreamConfig,
};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};
use tokio::sync::broadcast::{error::TryRecvError, Receiver};

struct TempDir(PathBuf);
impl TempDir {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!("adrop-admin-{}", crate::util::random_alnum(10)));
        fs::create_dir_all(&p).unwrap();
        Self(p.canonicalize().unwrap())
    }
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Default)]
struct FakePower {
    live: Arc<AtomicUsize>,
}
struct FakeHold(Arc<AtomicUsize>);
impl Drop for FakeHold {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}
impl PowerBackend for FakePower {
    fn acquire(&self) -> Result<Box<dyn PowerHold>, String> {
        self.live.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(FakeHold(Arc::clone(&self.live))))
    }
}

struct Fixture {
    admin: AdminService,
    ctx: Arc<ReceiverContext>,
    dir: TempDir,
    root: PathBuf,
    power_live: Arc<AtomicUsize>,
}

fn fixture() -> Fixture {
    let dir = TempDir::new();
    let root = dir.path().join("docs");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("a.txt"), b"hello").unwrap();
    let ctx = ReceiverContext::new(ReceiverConfig {
        host_name: "test-host".to_string(),
        tls: false,
        tls_fingerprint: None,
        allowed_hosts: allowed_hosts(47800, "test-host", &[]),
        max_transfers: DEFAULT_MAX_TRANSFERS,
        stream: StreamConfig::default(),
        login_per_minute: 1000,
        heartbeat: DEFAULT_HEARTBEAT,
    });
    let power = FakePower::default();
    let power_live = Arc::clone(&power.live);
    let admin = AdminService::with_power(
        Arc::clone(&ctx),
        ServerInfo {
            host: "test-host".to_string(),
            iface: "lo0".to_string(),
            ip: "192.168.1.20".to_string(),
            port: 47800,
            mode: ServerMode::Http,
            tls_fingerprint: None,
            tls_fingerprint_full: None,
            tls_pin: None,
            version: "0.0.0".to_string(),
        },
        PowerGuard::new(Box::new(power), Duration::from_secs(30)),
    );
    Fixture {
        admin,
        ctx,
        dir,
        root,
        power_live,
    }
}

fn request(root: &Path) -> CreateShareRequest {
    CreateShareRequest {
        paths: vec![root.to_path_buf()],
        ..CreateShareRequest::default()
    }
}

impl Fixture {
    async fn create(&self, req: CreateShareRequest) -> ShareCreated {
        self.admin.create_share(req).await.unwrap()
    }

    /// Opens a receiver session on `share` like `POST /session` does.
    fn connect(&self, share: &ShareId, ip: &str) -> crate::auth::Session {
        let share = self.ctx.registry.get(share.as_str()).unwrap();
        let session = self.ctx.sessions.create(
            share.id.as_str(),
            ip.parse().unwrap(),
            "Chrome/124 Macintosh",
            &share.cancel,
        );
        self.ctx.events.emit(Event::SessionOpened {
            share: share.id.to_string(),
            session: session.id.clone(),
            ip: session.ip,
            user_agent: session.user_agent.clone(),
        });
        session
    }

    fn start(
        &self,
        share: &ShareId,
        session: &crate::auth::Session,
        total: u64,
        full: bool,
    ) -> crate::meter::TransferHandle {
        let share = self.ctx.registry.get(share.as_str()).unwrap();
        self.ctx.begin_transfer(
            &share,
            session,
            TransferSpec {
                kind: TransferKind::File,
                label: "a.txt",
                vpath: "docs/a.txt",
                total: Some(total),
                range_start: 0,
                full,
            },
        )
    }
}

fn drain(rx: &mut Receiver<AdminEvent>) -> Vec<AdminEvent> {
    let mut out = Vec::new();
    loop {
        match rx.try_recv() {
            Ok(e) => out.push(e),
            Err(TryRecvError::Lagged(_)) => {}
            Err(_) => return out,
        }
    }
}

fn kind(e: &AdminEvent) -> &'static str {
    match e {
        AdminEvent::ShareCreated { .. } => "share_created",
        AdminEvent::ShareUpdated { .. } => "share_updated",
        AdminEvent::ShareStopped { .. } => "share_stopped",
        AdminEvent::SessionOpened { .. } => "session_opened",
        AdminEvent::SessionClosed { .. } => "session_closed",
        AdminEvent::TransferStarted { .. } => "transfer_started",
        AdminEvent::TransferProgress { .. } => "transfer_progress",
        AdminEvent::TransferFinished { .. } => "transfer_finished",
        AdminEvent::Warning { .. } => "warning",
        AdminEvent::AggregateRate { .. } => "aggregate_rate",
        AdminEvent::Resync => "resync",
    }
}

/// Lets the translator task catch up.
async fn settle() {
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    tokio::time::sleep(Duration::from_millis(20)).await;
}

#[tokio::test]
async fn create_status_update_stop() {
    let f = fixture();
    let mut rx = f.admin.subscribe();
    let created = f
        .create(CreateShareRequest {
            password: Some(Redacted::new("pw".to_string())),
            max_downloads: Some(3),
            label: Some("  Quarterly numbers  ".to_string()),
            ..request(&f.root)
        })
        .await;

    assert!(created
        .url
        .expose()
        .starts_with(&format!("http://192.168.1.20:47800/s/{}#k=", created.id)));
    assert!(created.qr_svg.starts_with("<svg"));
    assert_eq!(created.roots[0].alias, "docs");
    assert_eq!(f.admin.server_info().port, 47800);

    let status = f.admin.share_status(&created.id).unwrap();
    assert_eq!(status.summary.label.as_deref(), Some("Quarterly numbers"));
    assert!(status.summary.password_set);
    assert_eq!(status.summary.max_downloads, Some(3));
    assert_eq!(status.summary.url.expose(), created.url.expose());
    assert_eq!(status.qr_svg, created.qr_svg);
    assert_eq!(f.admin.list_shares().len(), 1);

    let after = f
        .admin
        .update_share(
            &created.id,
            ShareSettingsPatch {
                password: Some(None),
                expires_in: Some(Some(Duration::from_hours(1))),
                max_downloads: Some(None),
                ..ShareSettingsPatch::default()
            },
        )
        .await
        .unwrap();
    assert!(!after.summary.password_set);
    assert!(after.summary.expires_at.is_some());
    assert_eq!(after.summary.max_downloads, None);

    f.admin
        .stop_share(&created.id, StopReason::User)
        .await
        .unwrap();
    assert!(f.admin.list_shares().is_empty());
    assert!(matches!(
        f.admin.share_status(&created.id),
        Err(AdminError::NotFound)
    ));
    assert!(matches!(
        f.admin.stop_share(&created.id, StopReason::User).await,
        Err(AdminError::NotFound)
    ));
    settle().await;
    let kinds: Vec<_> = drain(&mut rx).iter().map(kind).collect();
    let created_at = kinds.iter().position(|k| *k == "share_created").unwrap();
    let updated_at = kinds.iter().position(|k| *k == "share_updated").unwrap();
    let stopped_at = kinds.iter().position(|k| *k == "share_stopped").unwrap();
    assert!(
        created_at < updated_at && updated_at < stopped_at,
        "{kinds:?}"
    );
}

#[tokio::test]
async fn check_path_applies_the_same_rules_as_create_share_without_creating_anything() {
    let f = fixture();
    assert!(f.admin.check_path(&f.root).is_ok());
    assert!(f.admin.check_path(&f.root.join("a.txt")).is_ok());
    assert!(matches!(
        f.admin.check_path(&f.dir.path().join("missing")),
        Err(AdminError::InvalidPath(_))
    ));
    let hidden = f.dir.path().join(".secret");
    fs::create_dir(&hidden).unwrap();
    assert!(matches!(
        f.admin.check_path(&hidden),
        Err(AdminError::HiddenOrSymlinkRoot(_))
    ));
    #[cfg(unix)]
    {
        let link = f.dir.path().join("link");
        std::os::unix::fs::symlink(&f.root, &link).unwrap();
        assert!(matches!(
            f.admin.check_path(&link),
            Err(AdminError::HiddenOrSymlinkRoot(_))
        ));
    }
    assert!(
        f.admin.list_shares().is_empty(),
        "checking creates no share"
    );
}

#[tokio::test]
async fn invalid_requests_are_rejected_with_the_right_error() {
    let f = fixture();
    assert!(matches!(
        f.admin.create_share(CreateShareRequest::default()).await,
        Err(AdminError::InvalidPath(_))
    ));
    assert!(matches!(
        f.admin
            .create_share(request(&f.dir.path().join("missing")))
            .await,
        Err(AdminError::InvalidPath(_))
    ));
    let hidden = f.dir.path().join(".secret");
    fs::create_dir(&hidden).unwrap();
    assert!(matches!(
        f.admin.create_share(request(&hidden)).await,
        Err(AdminError::HiddenOrSymlinkRoot(_))
    ));
    assert!(matches!(
        f.admin
            .create_share(CreateShareRequest {
                max_downloads: Some(0),
                ..request(&f.root)
            })
            .await,
        Err(AdminError::BadRequest(_))
    ));
    assert!(matches!(
        f.admin
            .create_share(CreateShareRequest {
                expires_in: Some(Duration::ZERO),
                ..request(&f.root)
            })
            .await,
        Err(AdminError::BadRequest(_))
    ));
    let ghost = ShareId::generate();
    assert!(matches!(
        f.admin
            .update_share(&ghost, ShareSettingsPatch::default())
            .await,
        Err(AdminError::NotFound)
    ));
    assert!(matches!(
        f.admin.kick_session(&SessionId::new("nope")).await,
        Err(AdminError::NotFound)
    ));
    assert!(matches!(
        f.admin.access_log(&ghost, 10),
        Err(AdminError::NotFound)
    ));
    assert_eq!(AdminError::NotFound.http_status(), 404);
    assert_eq!(AdminError::InvalidPath(String::new()).http_status(), 400);
    assert_eq!(
        AdminError::HiddenOrSymlinkRoot(String::new()).http_status(),
        400
    );
    assert_eq!(AdminError::Conflict(String::new()).http_status(), 409);
    assert_eq!(AdminError::Internal(String::new()).http_status(), 500);
}

#[tokio::test]
async fn expiry_stops_the_share_and_cuts_in_flight_streams() {
    let f = fixture();
    let mut rx = f.admin.subscribe();
    let created = f
        .create(CreateShareRequest {
            expires_in: Some(Duration::from_mins(1)),
            ..request(&f.root)
        })
        .await;
    let session = f.connect(&created.id, "192.168.1.30");
    let transfer = f.start(&created.id, &session, 1000, true);
    // Freeze the clock only now: creating the share needs real time to pass.
    tokio::time::pause();

    tokio::time::advance(Duration::from_secs(59)).await;
    settle_paused().await;
    assert_eq!(f.admin.list_shares().len(), 1, "not expired yet");

    tokio::time::advance(Duration::from_secs(2)).await;
    settle_paused().await;
    assert!(f.admin.list_shares().is_empty(), "expired");
    assert!(
        session.cancel.is_cancelled(),
        "in-flight downloads are cut at expiry"
    );
    drop(transfer);
    settle_paused().await;
    let stopped: Vec<_> = drain(&mut rx)
        .into_iter()
        .filter_map(|e| match e {
            AdminEvent::ShareStopped { reason, .. } => Some(reason),
            _ => None,
        })
        .collect();
    assert_eq!(stopped, [StopReason::Expired]);
}

async fn settle_paused() {
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
}

#[tokio::test]
async fn changing_the_expiry_reschedules_the_deadline() {
    let f = fixture();
    let created = f
        .create(CreateShareRequest {
            expires_in: Some(Duration::from_secs(10)),
            ..request(&f.root)
        })
        .await;
    f.admin
        .update_share(
            &created.id,
            ShareSettingsPatch {
                expires_in: Some(Some(Duration::from_mins(10))),
                ..ShareSettingsPatch::default()
            },
        )
        .await
        .unwrap();
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(30)).await;
    settle_paused().await;
    assert_eq!(f.admin.list_shares().len(), 1, "the old deadline is gone");
    tokio::time::advance(Duration::from_mins(10)).await;
    settle_paused().await;
    assert!(f.admin.list_shares().is_empty());
}

#[tokio::test]
async fn password_change_keeps_old_sessions_unless_sign_out_is_requested() {
    let f = fixture();
    let created = f
        .create(CreateShareRequest {
            password: Some(Redacted::new("old".to_string())),
            ..request(&f.root)
        })
        .await;
    let existing = f.connect(&created.id, "192.168.1.30");
    let share = f.ctx.registry.get(created.id.as_str()).unwrap();
    assert!(share.verify_password("old"));

    f.admin
        .update_share(
            &created.id,
            ShareSettingsPatch {
                password: Some(Some(Redacted::new("new".to_string()))),
                ..ShareSettingsPatch::default()
            },
        )
        .await
        .unwrap();
    assert!(
        !share.verify_password("old"),
        "new sessions need the new password"
    );
    assert!(share.verify_password("new"));
    assert!(
        f.ctx
            .sessions
            .validate(
                &existing.id,
                created.id.as_str(),
                "192.168.1.30".parse().unwrap()
            )
            .is_some(),
        "an existing session keeps working"
    );
    assert!(!existing.cancel.is_cancelled());

    let mut rx = f.admin.subscribe();
    f.admin
        .update_share(
            &created.id,
            ShareSettingsPatch {
                password: Some(Some(Redacted::new("newer".to_string()))),
                sign_out_receivers: true,
                ..ShareSettingsPatch::default()
            },
        )
        .await
        .unwrap();
    assert!(existing.cancel.is_cancelled());
    assert_eq!(
        existing.end_reason(),
        Some(crate::auth::SessionEnd::SignedOut)
    );
    assert!(f
        .ctx
        .sessions
        .validate(
            &existing.id,
            created.id.as_str(),
            "192.168.1.30".parse().unwrap()
        )
        .is_none());
    settle().await;
    assert!(drain(&mut rx).iter().any(|e| matches!(
        e,
        AdminEvent::SessionClosed { reason, .. } if reason == "signed_out"
    )));
    assert!(
        f.admin.share_status(&created.id).is_ok(),
        "the share keeps running"
    );
}

#[tokio::test]
async fn kick_cancels_only_that_sessions_transfers() {
    let f = fixture();
    let created = f.create(request(&f.root)).await;
    let alice = f.connect(&created.id, "192.168.1.30");
    let bob = f.connect(&created.id, "192.168.1.31");
    let a1 = f.start(&created.id, &alice, 100, true);
    let a2 = f.start(&created.id, &alice, 100, true);
    let b1 = f.start(&created.id, &bob, 100, true);

    f.admin
        .kick_session(&SessionId::new(alice.id.clone()))
        .await
        .unwrap();
    assert!(alice.cancel.is_cancelled());
    assert!(!bob.cancel.is_cancelled());
    assert!(!f
        .ctx
        .registry
        .get(created.id.as_str())
        .unwrap()
        .cancel
        .is_cancelled());
    let status = f.admin.share_status(&created.id).unwrap();
    assert_eq!(status.sessions.len(), 1);
    assert_eq!(status.sessions[0].id, bob.id);
    drop((a1, a2, b1));

    let log = f.admin.access_log(&created.id, 50).unwrap();
    assert!(log
        .iter()
        .any(|e| e.action == AccessAction::Kicked && e.ip == "192.168.1.30"));
    assert!(matches!(
        f.admin
            .kick_session(&SessionId::new(alice.id.clone()))
            .await,
        Err(AdminError::NotFound)
    ));
}

#[tokio::test]
async fn max_downloads_counts_completed_downloads_and_stops_after_in_flight_ones_finish() {
    let f = fixture();
    let mut rx = f.admin.subscribe();
    let created = f
        .create(CreateShareRequest {
            max_downloads: Some(2),
            ..request(&f.root)
        })
        .await;
    let share = f.ctx.registry.get(created.id.as_str()).unwrap();
    let s = f.connect(&created.id, "192.168.1.30");

    // A range request and an aborted download never count.
    let range = f.start(&created.id, &s, 50, false);
    range.add_sent(50);
    drop(range);
    let aborted = f.start(&created.id, &s, 100, true);
    aborted.add_sent(10);
    drop(aborted);
    assert_eq!(share.downloads_completed(), 0);

    // Three downloads start before the limit is reached.
    let d1 = f.start(&created.id, &s, 100, true);
    let d2 = f.start(&created.id, &s, 100, true);
    let d3 = f.start(&created.id, &s, 100, true);
    d1.add_sent(100);
    drop(d1);
    assert_eq!(share.downloads_completed(), 1);
    assert!(!share.downloads_exhausted());
    d2.add_sent(100);
    drop(d2);
    assert_eq!(share.downloads_completed(), 2);
    assert!(share.downloads_exhausted(), "no new transfers are admitted");
    assert!(
        f.admin.share_status(&created.id).is_ok(),
        "the share waits for the in-flight download"
    );
    assert!(
        !s.cancel.is_cancelled(),
        "the in-flight download is not cut"
    );

    d3.add_sent(100);
    drop(d3);
    assert!(
        matches!(f.admin.share_status(&created.id), Err(AdminError::NotFound)),
        "stopped once the last in-flight download finished"
    );
    settle().await;
    let stopped: Vec<_> = drain(&mut rx)
        .into_iter()
        .filter_map(|e| match e {
            AdminEvent::ShareStopped { reason, .. } => Some(reason),
            _ => None,
        })
        .collect();
    assert_eq!(stopped, [StopReason::MaxDownloadsReached]);
}

#[tokio::test]
async fn lowering_the_limit_below_the_completed_count_stops_the_share() {
    let f = fixture();
    let created = f.create(request(&f.root)).await;
    let s = f.connect(&created.id, "192.168.1.30");
    for _ in 0..2 {
        let t = f.start(&created.id, &s, 10, true);
        t.add_sent(10);
    }
    let result = f
        .admin
        .update_share(
            &created.id,
            ShareSettingsPatch {
                max_downloads: Some(Some(1)),
                ..ShareSettingsPatch::default()
            },
        )
        .await;
    assert!(matches!(result, Err(AdminError::Conflict(_))));
    assert!(f.admin.list_shares().is_empty());
}

#[tokio::test]
async fn download_lifecycle_events_arrive_in_order_and_the_access_log_records_them() {
    let f = fixture();
    let mut rx = f.admin.subscribe();
    let created = f.create(request(&f.root)).await;
    let s = f.connect(&created.id, "192.168.1.30");
    let t = f.start(&created.id, &s, 100, true);
    t.add_sent(100);
    drop(t);
    settle().await;
    f.admin
        .stop_share(&created.id, StopReason::User)
        .await
        .unwrap();
    settle().await;

    let kinds: Vec<_> = drain(&mut rx)
        .iter()
        .map(kind)
        .filter(|k| !matches!(*k, "aggregate_rate" | "transfer_progress"))
        .collect();
    assert_eq!(
        kinds,
        [
            "share_created",
            "session_opened",
            "transfer_started",
            "transfer_finished",
            "session_closed",
            "share_stopped"
        ]
    );
}

#[tokio::test]
async fn access_log_records_downloads_with_bytes_and_outcome() {
    let f = fixture();
    let created = f.create(request(&f.root)).await;
    let s = f.connect(&created.id, "192.168.1.30");
    let done = f.start(&created.id, &s, 100, true);
    done.add_sent(100);
    drop(done);
    let cut = f.start(&created.id, &s, 100, true);
    cut.add_sent(7);
    s.cancel.cancel();
    drop(cut);

    let log = f.admin.access_log(&created.id, 10).unwrap();
    assert_eq!(log.len(), 2);
    assert_eq!(log[1].action, AccessAction::Download);
    assert_eq!(log[1].outcome, AccessOutcome::Completed);
    assert_eq!(log[1].bytes, Some(100));
    assert_eq!(log[1].vpath.as_deref(), Some("docs/a.txt"));
    assert_eq!(log[1].user_agent, "Chrome/macOS");
    assert_eq!(log[0].outcome, AccessOutcome::Cancelled);
    assert_eq!(log[0].bytes, Some(7));

    let status = f.admin.share_status(&created.id).unwrap();
    assert_eq!(status.summary.bytes_sent, 107);
    assert_eq!(status.summary.downloads_completed, 1);
}

#[tokio::test]
async fn secrets_stay_out_of_debug_output_and_the_access_log() {
    let f = fixture();
    let created = f
        .create(CreateShareRequest {
            password: Some(Redacted::new("hunter2-secret".to_string())),
            ..request(&f.root)
        })
        .await;
    let token = created
        .url
        .expose()
        .split("#k=")
        .nth(1)
        .unwrap()
        .to_string();
    let status = f.admin.share_status(&created.id).unwrap();
    for text in [
        format!("{created:?}"),
        format!("{status:?}"),
        format!("{:?}", f.admin.list_shares()),
        format!("{:?}", f.admin),
    ] {
        assert!(!text.contains(&token), "token leaked: {text}");
        assert!(!text.contains("hunter2-secret"), "password leaked: {text}");
    }
    // The dashboard does receive the link (explicit opt-in on `ShareSummary.url`).
    let wire = serde_json::to_string(&status.summary).unwrap();
    assert!(wire.contains(&token));

    let s = f.connect(&created.id, "192.168.1.30");
    f.ctx.access_log.record(
        created.id.as_str(),
        AccessLogEntry::new(
            s.ip,
            "Chrome",
            AccessAction::PasswordFailed,
            AccessOutcome::Denied,
        ),
    );
    let t = f.start(&created.id, &s, 10, true);
    drop(t);
    let log = serde_json::to_string(&f.admin.access_log(&created.id, 100).unwrap()).unwrap();
    assert!(!log.contains(&token));
    assert!(!log.contains(&s.id), "the session cookie is never logged");
    assert!(!log.contains("hunter2-secret"));
}

#[tokio::test]
async fn aggregate_rate_sums_every_active_transfer() {
    let f = fixture();
    let created = f.create(request(&f.root)).await;
    let s1 = f.connect(&created.id, "192.168.1.30");
    let s2 = f.connect(&created.id, "192.168.1.31");
    let a = f.start(&created.id, &s1, 10_000_000, true);
    let b = f.start(&created.id, &s2, 10_000_000, true);
    let mut rx = f.admin.subscribe();
    tokio::time::pause();
    // The meter samples every 250 ms: feed both transfers at fixed rates.
    for _ in 0..8 {
        a.add_sent(250_000);
        b.add_sent(500_000);
        tokio::time::advance(Duration::from_millis(250)).await;
        settle_paused().await;
    }
    let snapshot = f.ctx.meter.active();
    assert_eq!(snapshot.len(), 2);
    assert_eq!(
        aggregate_rate(&snapshot),
        snapshot.iter().map(|t| t.rate_bps).sum::<u64>()
    );
    let rate = aggregate_rate(&snapshot);
    // 1 MB/s + 2 MB/s, smoothed: well within 20 %.
    assert!((2_400_000..=3_600_000).contains(&rate), "{rate}");
    let seen: Vec<u64> = drain(&mut rx)
        .into_iter()
        .filter_map(|e| match e {
            AdminEvent::AggregateRate { bps } => Some(bps),
            _ => None,
        })
        .collect();
    assert!(!seen.is_empty(), "one AggregateRate per second");
    let last = *seen.last().unwrap();
    assert!(last <= rate + 1_000_000 && last > 0, "{last} vs {rate}");
    assert_eq!(status_rate(&f, &created.id), rate);
    drop((a, b));
}

fn status_rate(f: &Fixture, id: &ShareId) -> u64 {
    f.admin.share_status(id).unwrap().totals.rate_bps
}

#[tokio::test]
async fn keep_awake_follows_the_number_of_active_transfers() {
    let f = fixture();
    let created = f.create(request(&f.root)).await;
    let s = f.connect(&created.id, "192.168.1.30");
    assert!(!f.admin.keeping_awake());
    let t = f.start(&created.id, &s, 100, true);
    settle().await;
    assert!(f.admin.keeping_awake());
    assert_eq!(f.power_live.load(Ordering::SeqCst), 1);
    drop(t);
    settle().await;
    assert!(f.admin.keeping_awake(), "held through the grace period");
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(31)).await;
    settle_paused().await;
    assert!(!f.admin.keeping_awake());
    assert_eq!(f.power_live.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn stop_all_stops_every_share() {
    let f = fixture();
    let a = f.create(request(&f.root)).await;
    let other = f.dir.path().join("other");
    fs::create_dir(&other).unwrap();
    let b = f.create(request(&other)).await;
    f.admin.stop_all(StopReason::Shutdown).await;
    assert!(f.admin.list_shares().is_empty());
    for id in [a.id, b.id] {
        assert!(f.ctx.registry.peek(id.as_str()).is_none());
    }
}

#[tokio::test]
async fn precompute_hashes_digests_every_shareable_file_and_skips_the_rest() {
    use crate::{
        hash::HashKey,
        vfs::{self, Target},
    };
    use sha2::{Digest, Sha256};
    let f = fixture();
    fs::create_dir_all(f.root.join("sub")).unwrap();
    fs::write(f.root.join("sub/b.txt"), b"second file").unwrap();
    fs::write(f.root.join(".secret"), b"hidden").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(f.root.join("a.txt"), f.root.join("link.txt")).unwrap();
    let created = f.create(request(&f.root)).await;
    f.admin.precompute_hashes(&created.id).unwrap();

    let share = f.ctx.registry.peek(created.id.as_str()).unwrap();
    for (vpath, content) in [
        ("docs/a.txt", &b"hello"[..]),
        ("docs/sub/b.txt", &b"second file"[..]),
    ] {
        let Target::Node(resolved) = vfs::resolve(&share, vpath).unwrap() else {
            panic!("{vpath} did not resolve");
        };
        let (_file, meta) = vfs::open_for_read(&resolved).unwrap();
        let key = HashKey::of(&meta);
        let digest = f
            .ctx
            .hashes
            .wait(&key, Duration::from_secs(10))
            .await
            .unwrap_or_else(|| panic!("{vpath} was not hashed"));
        let expected = Sha256::digest(content)
            .iter()
            .fold(String::new(), |mut acc, b| {
                use std::fmt::Write as _;
                let _ = write!(acc, "{b:02x}");
                acc
            });
        assert_eq!(digest, expected, "{vpath}");
    }
    // the hidden file and the symlink are not shareable, so they are never opened
    assert_eq!(f.ctx.hashes.computations_started(), 2);
    assert!(f
        .admin
        .precompute_hashes(&ShareId::from_text("nope"))
        .is_err());
}

//! Shared fixture: a real `AdminService` on a temporary folder, no window.
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::disallowed_methods
)]

use alchemydrop_core::{
    admin::{AdminService, ServerInfo, ServerMode, ShareId},
    auth::Session,
    context::{
        allowed_hosts, ReceiverConfig, ReceiverContext, TransferSpec, DEFAULT_HEARTBEAT,
        DEFAULT_MAX_TRANSFERS,
    },
    events::{Event, TransferKind},
    meter::TransferHandle,
    transfer::StreamConfig,
};
use std::{fs, path::PathBuf, sync::Arc};
use tempfile::TempDir;

pub struct Fixture {
    pub admin: AdminService,
    pub ctx: Arc<ReceiverContext>,
    _dir: TempDir,
    /// `<tmp>/docs` with `a.txt` and `sub/b.txt`.
    pub docs: PathBuf,
    /// `<tmp>` (canonical).
    pub base: PathBuf,
}

pub fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let docs = base.join("docs");
    fs::create_dir_all(docs.join("sub")).unwrap();
    fs::write(docs.join("a.txt"), b"hello").unwrap();
    fs::write(docs.join("sub").join("b.txt"), b"world").unwrap();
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
    let admin = AdminService::new(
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
    );
    Fixture {
        admin,
        ctx,
        _dir: dir,
        docs,
        base,
    }
}

impl Fixture {
    /// A receiver session on `share`, like `POST /session` creates.
    pub fn connect(&self, share: &ShareId) -> Session {
        let share = self.ctx.registry.get(share.as_str()).unwrap();
        let session = self.ctx.sessions.create(
            share.id.as_str(),
            "192.168.1.34".parse().unwrap(),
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

    /// A download in progress (until the handle is dropped).
    pub fn start_transfer(&self, share: &ShareId, session: &Session) -> TransferHandle {
        let share = self.ctx.registry.get(share.as_str()).unwrap();
        self.ctx.begin_transfer(
            &share,
            session,
            TransferSpec {
                kind: TransferKind::File,
                label: "a.txt",
                vpath: "docs/a.txt",
                total: Some(5),
                range_start: 0,
                full: true,
            },
        )
    }
}

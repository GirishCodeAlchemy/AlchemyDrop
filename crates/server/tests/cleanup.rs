//! Resource cleanup: starting and stopping 100 shares (each used by a real
//! receiver: login, listing, download, ZIP, event stream) must not leak file
//! descriptors, threads or memory. Its own test binary, because all three are
//! process-wide numbers.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]

mod common;

use alchemydrop_core::{
    admin::{AdminService, CreateShareRequest, ServerInfo, ServerMode, ShareId, StopReason},
    context::{
        allowed_hosts, ReceiverConfig, ReceiverContext, DEFAULT_HEARTBEAT, DEFAULT_MAX_TRANSFERS,
    },
    transfer::StreamConfig,
};
use alchemydrop_server::{listen, router};
use common::{read_head, request, rss_kib, send};
use std::{fs, net::SocketAddr, path::Path, sync::Arc, time::Duration};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

/// Open file descriptors of this process (`/dev/fd` on macOS, `/proc/self/fd` on Linux).
fn open_fds() -> usize {
    let dir = if cfg!(target_os = "macos") {
        "/dev/fd"
    } else {
        "/proc/self/fd"
    };
    fs::read_dir(dir).unwrap().count()
}

/// Threads of this process.
fn thread_count() -> usize {
    if cfg!(target_os = "linux") {
        return fs::read_dir("/proc/self/task").unwrap().count();
    }
    // macOS: `ps -M` prints one line per thread after a header line.
    let out = std::process::Command::new("ps")
        .args(["-M", "-p", &std::process::id().to_string()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .count()
        .saturating_sub(1)
}

struct Env {
    addr: SocketAddr,
    admin: AdminService,
    ctx: Arc<ReceiverContext>,
    shutdown: CancellationToken,
}

impl Env {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let ctx = ReceiverContext::new(ReceiverConfig {
            host_name: "test-host".to_string(),
            tls: false,
            tls_fingerprint: None,
            allowed_hosts: allowed_hosts(addr.port(), "test-host", &[]),
            login_per_minute: 100_000,
            heartbeat: DEFAULT_HEARTBEAT,
            max_transfers: DEFAULT_MAX_TRANSFERS,
            stream: StreamConfig::default(),
        });
        let admin = AdminService::new(
            Arc::clone(&ctx),
            ServerInfo {
                host: "test-host".to_string(),
                iface: "lo0".to_string(),
                ip: "127.0.0.1".to_string(),
                port: addr.port(),
                mode: ServerMode::Http,
                tls_fingerprint: None,
                tls_fingerprint_full: None,
                tls_pin: None,
                version: "test".to_string(),
            },
        );
        let shutdown = CancellationToken::new();
        tokio::spawn(listen::serve(
            listener,
            router::receiver_router(Arc::clone(&ctx)),
            shutdown.clone(),
        ));
        Self {
            addr,
            admin,
            ctx,
            shutdown,
        }
    }

    /// One complete share lifetime with a real receiver.
    async fn one_share(&self, root: &Path) {
        let created = self
            .admin
            .create_share(CreateShareRequest {
                paths: vec![root.to_path_buf()],
                ..CreateShareRequest::default()
            })
            .await
            .unwrap();
        let id: &ShareId = &created.id;
        let token = created
            .url
            .expose()
            .split("#k=")
            .nth(1)
            .unwrap()
            .to_string();
        let api = |tail: &str| format!("/api/s/{}/{tail}", id.as_str());

        let login = request(
            self.addr,
            "POST",
            &api("session"),
            &[("Content-Type", "application/json")],
            Some(format!("{{\"token\":\"{token}\"}}").as_bytes()),
        )
        .await;
        assert_eq!(login.status, 204, "{}", login.text());
        let cookie = login
            .header("set-cookie")
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        let c = [("Cookie", cookie.as_str())];

        let name = root.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(
            request(
                self.addr,
                "GET",
                &api(&format!("list?path={name}")),
                &c,
                None
            )
            .await
            .status,
            200
        );
        let file = request(
            self.addr,
            "GET",
            &api(&format!("file?path={name}/b.bin")),
            &c,
            None,
        )
        .await;
        assert_eq!((file.status, file.body.len()), (200, 200 * 1024));

        let zip = request(
            self.addr,
            "POST",
            &api("zip"),
            &[
                ("Cookie", cookie.as_str()),
                ("Content-Type", "application/json"),
            ],
            Some(format!("{{\"paths\":[\"{name}\"]}}").as_bytes()),
        )
        .await;
        assert_eq!(zip.status, 200, "{}", zip.text());
        let zip_id = zip.json()["zip_id"].as_str().unwrap().to_string();
        let archive = request(self.addr, "GET", &api(&format!("zip/{zip_id}")), &c, None).await;
        assert_eq!(archive.status, 200);

        // an event stream that the receiver abandons
        let mut sse = TcpStream::connect(self.addr).await.unwrap();
        send(&mut sse, self.addr, "GET", &api("events"), &c, None).await;
        let (head, _) = read_head(&mut sse).await;
        assert_eq!(head.status, 200);

        self.admin.stop_share(id, StopReason::User).await.unwrap();
        drop(sse);
        // the old link is dead
        assert_eq!(
            request(self.addr, "GET", &api("list?path=x"), &c, None)
                .await
                .status,
            404
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hundred_shares_start_and_stop_without_leaking() {
    let env = Env::start().await;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("pack");
    common::write(&root.join("a.txt"), &vec![b'a'; 1024]);
    common::write(&root.join("b.bin"), &common::pseudo_random(200 * 1024, 7));
    common::write(&root.join("sub/c.txt"), b"nested");
    let root = root.canonicalize().unwrap();

    // Warm-up: connection pools, allocator arenas and the blocking thread pool settle.
    for _ in 0..15 {
        env.one_share(&root).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    let (fds0, threads0, rss0) = (open_fds(), thread_count(), rss_kib());

    for _ in 0..100 {
        env.one_share(&root).await;
    }
    // let sockets in TIME_WAIT-free teardown and background tasks finish
    tokio::time::sleep(Duration::from_millis(800)).await;
    let (fds1, threads1, rss1) = (open_fds(), thread_count(), rss_kib());
    eprintln!(
        "after 100 shares: fds {fds0}->{fds1}, threads {threads0}->{threads1}, RSS {} MiB -> {} MiB",
        rss0 / 1024,
        rss1 / 1024
    );

    assert!(
        fds1 <= fds0 + 3,
        "file descriptors grew from {fds0} to {fds1} over 100 shares"
    );
    assert!(
        threads1 <= threads0 + 4,
        "threads grew from {threads0} to {threads1} over 100 shares"
    );
    let growth_mib = rss1.saturating_sub(rss0) / 1024;
    assert!(
        growth_mib < 24,
        "RSS grew by {growth_mib} MiB over 100 shares"
    );

    // nothing is left behind in the registries either
    assert!(env.admin.list_shares().is_empty());
    assert_eq!(
        env.ctx.sessions.len(),
        0,
        "sessions of stopped shares are gone"
    );
    env.shutdown.cancel();
}

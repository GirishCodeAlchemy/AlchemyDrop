//! Test support: a real in-process sender (HTTP or HTTPS), a fault-injecting
//! TCP proxy and a few fixtures. Shared by the client and CLI tests.
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::disallowed_methods,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::format_collect,
    clippy::semicolon_if_nothing_returned,
    clippy::duration_suboptimal_units,
    clippy::unnecessary_debug_formatting,
    missing_docs
)]

use alchemydrop_core::{
    context::{
        allowed_hosts, ReceiverConfig, ReceiverContext, DEFAULT_HEARTBEAT, DEFAULT_MAX_TRANSFERS,
    },
    redact::Redacted,
    share::ShareOptions,
    tls::{self, IdentityRequest, Store},
    transfer::StreamConfig,
};
use alchemydrop_server::{
    listen::{self, SocketTuning, TlsServe},
    router,
};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Seek, SeekFrom, Write},
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, SystemTime},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use tokio_util::sync::CancellationToken;

pub struct Server {
    pub addr: SocketAddr,
    pub ctx: Arc<ReceiverContext>,
    pub share_id: String,
    pub token: String,
    /// The shared folder (`<tmp>/share`; the alias is `share`).
    pub root: PathBuf,
    /// SPKI pin (base64url) when serving HTTPS.
    pub pin: Option<String>,
    pub shutdown: CancellationToken,
    pub tmp: tempfile::TempDir,
}

#[derive(Default, Clone)]
pub struct ServerOptions {
    pub tls: bool,
    pub password: Option<&'static str>,
    /// Extra Host header ports to accept (the proxy's).
    pub extra_ports: Vec<u16>,
    /// Pre-populate the share folder before the share is created.
    pub populate: Option<fn(&Path)>,
}

impl Server {
    pub async fn start(opts: ServerOptions) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("share");
        fs::create_dir_all(&root).unwrap();
        match opts.populate {
            Some(f) => f(&root),
            None => make_tree(&root),
        }
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let identity = opts.tls.then(|| {
            Store::at(tmp.path().join("identity"))
                .load_or_create(
                    &IdentityRequest {
                        required_ip: addr.ip(),
                        lan_ips: &[],
                        hostname: "test-host",
                    },
                    SystemTime::now(),
                )
                .unwrap()
        });
        let mut hosts = allowed_hosts(addr.port(), "test-host", &[]);
        for p in &opts.extra_ports {
            hosts.extend(allowed_hosts(*p, "test-host", &[]));
        }
        let ctx = ReceiverContext::new(ReceiverConfig {
            host_name: "test-host".into(),
            tls: identity.is_some(),
            tls_fingerprint: identity.as_ref().map(|i| i.info().cert_short()),
            allowed_hosts: hosts,
            login_per_minute: 10_000,
            heartbeat: DEFAULT_HEARTBEAT,
            max_transfers: DEFAULT_MAX_TRANSFERS,
            stream: StreamConfig::default(),
        });
        let (share, token) = ctx
            .registry
            .create(
                std::slice::from_ref(&root),
                ShareOptions {
                    password: opts.password.map(|p| Redacted::new(p.to_string())),
                    ..ShareOptions::default()
                },
            )
            .unwrap();
        let shutdown = CancellationToken::new();
        let app = router::receiver_router(Arc::clone(&ctx));
        match &identity {
            Some(id) => {
                tokio::spawn(listen::serve_tls(
                    listener,
                    app,
                    shutdown.clone(),
                    SocketTuning::DEFAULT,
                    TlsServe::new(tls::rustls_server_config(id).unwrap()),
                ));
            }
            None => {
                tokio::spawn(listen::serve(listener, app, shutdown.clone()));
            }
        }
        Self {
            addr,
            ctx,
            share_id: share.id.to_string(),
            token: token.expose().to_string(),
            root,
            pin: identity.map(|i| i.info().spki_b64url()),
            shutdown,
            tmp,
        }
    }

    /// The share link as the sender would print it, optionally via another address (a proxy).
    pub fn url_at(&self, addr: SocketAddr) -> String {
        match &self.pin {
            Some(pin) => format!(
                "https://{addr}/s/{}#k={}&fp={pin}",
                self.share_id, self.token
            ),
            None => format!("http://{addr}/s/{}#k={}", self.share_id, self.token),
        }
    }

    pub fn url(&self) -> String {
        self.url_at(self.addr)
    }

    /// The link with a different (wrong) pin.
    pub fn url_with_pin(&self, pin: &str) -> String {
        format!(
            "https://{}/s/{}#k={}&fp={pin}",
            self.addr, self.share_id, self.token
        )
    }

    pub fn url_without_pin(&self) -> String {
        format!("https://{}/s/{}#k={}", self.addr, self.share_id, self.token)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

/// Deterministic pseudo-random bytes (xorshift64*).
pub fn pseudo_random(len: usize, mut seed: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(len + 8);
    while out.len() < len {
        seed ^= seed >> 12;
        seed ^= seed << 25;
        seed ^= seed >> 27;
        out.extend_from_slice(&seed.wrapping_mul(0x2545_F491_4F6C_DD1D).to_le_bytes());
    }
    out.truncate(len);
    out
}

pub fn write(path: &Path, content: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

/// The standard fixture: nested folders, unicode names, an empty file, a few
/// MiB of random data, many small files, plus a hidden file and symlinks that
/// must never be served.
pub fn make_tree(root: &Path) {
    write(&root.join("docs/readme.md"), b"# readme\n");
    write(
        &root.join("docs/\u{fc}n\u{ef}c\u{f8}d\u{e9} na\u{ef}ve (1).txt"),
        "caf\u{e9} \u{2615}".as_bytes(),
    );
    write(&root.join("empty.bin"), b"");
    write(
        &root.join("deep/a/b/c/d.bin"),
        &pseudo_random(300 * 1024 + 17, 7),
    );
    write(
        &root.join("big.bin"),
        &pseudo_random(6 * 1024 * 1024 + 123, 42),
    );
    for i in 0..40 {
        write(
            &root.join(format!("many/f{i:03}.txt")),
            format!("file number {i}\n").repeat(i + 1).as_bytes(),
        );
    }
    write(&root.join(".secret"), b"never served");
    write(&root.join("docs/.hidden-dir/x"), b"never served");
    #[cfg(unix)]
    {
        let _ = std::os::unix::fs::symlink(root.join("docs/readme.md"), root.join("link.md"));
        let _ = std::os::unix::fs::symlink("/etc", root.join("etc_link"));
    }
}

/// `relative path → sha256 hex` for every regular file below `dir` (skipping
/// `.alchemydrop` bookkeeping unless `include_hidden`).
pub fn tree_hashes(dir: &Path) -> BTreeMap<String, String> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).unwrap();
            let rel = path
                .strip_prefix(base)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if meta.is_dir() {
                walk(base, &path, out);
            } else if meta.is_file() {
                out.insert(rel, sha256_hex(&path));
            } else {
                panic!("unexpected non-regular entry {rel}");
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

pub fn sha256_hex(path: &Path) -> String {
    let mut f = fs::File::open(path).unwrap();
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).unwrap();
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// The hashes the receiver should end up with: everything shareable under
/// `root`, keyed with the `share/` alias prefix.
pub fn expected_hashes(root: &Path) -> BTreeMap<String, String> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                continue;
            }
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                walk(base, &path, out);
            } else if meta.is_file() {
                let rel = path
                    .strip_prefix(base)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(format!("share/{rel}"), sha256_hex(&path));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

/// Files named `*.alchemydrop-part` below `dir`.
pub fn leftover_parts(dir: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.to_string_lossy().ends_with(".alchemydrop-part") {
                out.push(path);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, &mut out);
    out
}

/// Creates a sparse file of `len` bytes with a few marker bytes so that its
/// hash is not that of all zeros.
pub fn make_sparse(path: &Path, len: u64) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut f = fs::File::create(path).unwrap();
    f.set_len(len).unwrap();
    for (i, off) in [0, len / 3, len / 2, len - 16].into_iter().enumerate() {
        f.seek(SeekFrom::Start(off)).unwrap();
        f.write_all(&[(i as u8) + 1; 16]).unwrap();
    }
}

// ---------------------------------------------------------------------------
// Fault-injecting proxy
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
pub struct ProxyConfig {
    /// Cut a connection after a random number of response bytes in this range.
    pub drop_after: Option<(u64, u64)>,
    /// Per-connection response bandwidth cap in bytes per second.
    pub rate_bps: Option<u64>,
    /// Extra delay before each response chunk (simulates latency).
    pub chunk_delay: Option<Duration>,
    /// Flip one byte at this offset of a response (the first response long
    /// enough, or every such response with `corrupt_always`).
    pub corrupt_at: Option<u64>,
    pub corrupt_always: bool,
    pub corrupted: Arc<AtomicBool>,
    pub seed: u64,
}

pub struct Proxy {
    pub addr: SocketAddr,
    /// Connections cut on purpose.
    pub drops: Arc<AtomicU64>,
    /// Connections accepted.
    pub connections: Arc<AtomicU64>,
    shutdown: CancellationToken,
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

impl Proxy {
    /// Listens on loopback and relays to `target`, rewriting the `Host`
    /// header so the sender's host check passes.
    pub async fn start(target: SocketAddr, cfg: ProxyConfig) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let drops = Arc::new(AtomicU64::new(0));
        let connections = Arc::new(AtomicU64::new(0));
        let shutdown = CancellationToken::new();
        let (d, c, s) = (
            Arc::clone(&drops),
            Arc::clone(&connections),
            shutdown.clone(),
        );
        tokio::spawn(async move {
            let mut n = 0u64;
            loop {
                let (client, _) = tokio::select! {
                    r = listener.accept() => r.unwrap(),
                    () = s.cancelled() => return,
                };
                n += 1;
                c.fetch_add(1, Ordering::Relaxed);
                let cfg = cfg.clone();
                let d = Arc::clone(&d);
                let s = s.clone();
                let seed = cfg.seed.wrapping_add(n.wrapping_mul(0x9E37_79B9_7F4A_7C15));
                tokio::spawn(async move {
                    let Ok(server) = TcpStream::connect(target).await else {
                        return;
                    };
                    relay(client, server, addr, target, &cfg, seed, &d, &s).await;
                });
            }
        });
        Self {
            addr,
            drops,
            connections,
            shutdown,
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn relay(
    client: TcpStream,
    server: TcpStream,
    proxy_addr: SocketAddr,
    target: SocketAddr,
    cfg: &ProxyConfig,
    seed: u64,
    drops: &Arc<AtomicU64>,
    stop: &CancellationToken,
) {
    let (mut cr, mut cw) = client.into_split();
    let (mut sr, mut sw) = server.into_split();
    let from = proxy_addr.to_string().into_bytes();
    let to = target.to_string().into_bytes();
    let c2s = async move {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = cr.read(&mut buf).await.unwrap_or(0);
            if n == 0 {
                break;
            }
            // The only place the proxy's own address appears is the Host
            // header of a request head: point it at the real sender.
            let out = replace_bytes(&buf[..n], &from, &to);
            if sw.write_all(&out).await.is_err() {
                break;
            }
        }
        let _ = sw.shutdown().await;
    };
    let mut budget = cfg.drop_after.map(|(lo, hi)| {
        let r = pseudo_random(8, seed);
        let v = u64::from_le_bytes(r[..8].try_into().unwrap());
        lo + v % (hi - lo + 1)
    });
    let rate = cfg.rate_bps;
    let delay = cfg.chunk_delay;
    let corrupt_at = cfg.corrupt_at;
    let corrupt_always = cfg.corrupt_always;
    let corrupted = Arc::clone(&cfg.corrupted);
    let s2c = async move {
        let mut buf = vec![0u8; 16 * 1024];
        let mut seen = 0u64;
        loop {
            let n = sr.read(&mut buf).await.unwrap_or(0);
            if n == 0 {
                break false;
            }
            if let Some(at) = corrupt_at {
                if corrupt_always {
                    // Every large chunk past `at` (keep-alive connections are
                    // reused, so an absolute offset would only hit once).
                    if seen >= at && n >= 8192 {
                        buf[n / 2] ^= 0xff;
                    }
                } else if at >= seen
                    && at < seen + n as u64
                    && !corrupted.swap(true, Ordering::SeqCst)
                {
                    buf[(at - seen) as usize] ^= 0xff;
                }
            }
            seen += n as u64;
            let mut send = n;
            let mut cut = false;
            if let Some(b) = budget.as_mut() {
                if (*b as usize) <= n {
                    send = *b as usize;
                    cut = true;
                }
                *b -= send as u64;
            }
            if let Some(d) = delay {
                tokio::time::sleep(d).await;
            }
            if let Some(r) = rate {
                tokio::time::sleep(Duration::from_secs_f64(send as f64 / r as f64)).await;
            }
            if cw.write_all(&buf[..send]).await.is_err() {
                break false;
            }
            if cut {
                break true;
            }
        }
    };
    tokio::select! {
        () = c2s => {}
        cut = s2c => {
            if cut {
                drops.fetch_add(1, Ordering::Relaxed);
            }
        }
        () = stop.cancelled() => {}
    }
    // Dropping the halves closes both sockets: the client sees a reset/EOF.
}

fn replace_bytes(data: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut i = 0;
    while i < data.len() {
        if data[i..].starts_with(from) {
            out.extend_from_slice(to);
            i += from.len();
        } else {
            out.push(data[i]);
            i += 1;
        }
    }
    out
}

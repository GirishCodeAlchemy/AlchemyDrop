//! Shared test harness: a real server on an ephemeral loopback port plus a
//! tiny raw-TCP HTTP/1.1 client (no extra dependencies).
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::disallowed_methods
)]

use alchemydrop_core::{
    context::{
        allowed_hosts, ReceiverConfig, ReceiverContext, DEFAULT_HEARTBEAT, DEFAULT_MAX_TRANSFERS,
    },
    redact::Redacted,
    share::ShareOptions,
    transfer::StreamConfig,
};
use alchemydrop_server::{listen, router};
use std::fmt::Write as _;
use std::{
    fs,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use tokio_util::sync::CancellationToken;

pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).to_string()
    }
    pub fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|e| panic!("not JSON ({e}): {}", self.text()))
    }
    pub fn error_code(&self) -> String {
        self.json()["error"]["code"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    }
}

pub struct Harness {
    pub addr: SocketAddr,
    pub ctx: Arc<ReceiverContext>,
    pub share_id: String,
    pub token: String,
    pub root: PathBuf,
    pub shutdown: CancellationToken,
    pub tmp: TempDir,
}

#[derive(Default)]
pub struct Options {
    pub password: Option<&'static str>,
    pub max_transfers: Option<usize>,
    pub stall_timeout: Option<Duration>,
    pub index_cap: Option<usize>,
    pub heartbeat: Option<Duration>,
    pub login_per_minute: Option<u32>,
    pub tuning: Option<listen::SocketTuning>,
    /// Adds files to `<tmp>/share` before the share (and its index) is created.
    pub setup: Option<fn(&Path)>,
}

pub fn write(path: &Path, content: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

impl Harness {
    /// Starts a server sharing `<tmp>/share`, pre-populated with a few files.
    pub async fn start(opts: Options) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("share");
        write(&root.join("hello.txt"), b"hello world");
        write(&root.join("docs/readme.md"), b"# readme");
        write(&root.join("docs/page.html"), b"<script>alert(1)</script>");
        write(
            &root.join("docs/logo.svg"),
            b"<svg xmlns='http://www.w3.org/2000/svg'/>",
        );
        write(&root.join("empty.bin"), b"");
        write(&root.join("sp ace/\u{e9}t\u{e9}.txt"), b"unicode name");
        write(&root.join(".env"), b"SECRET");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("hello.txt"), root.join("link.txt")).unwrap();
            std::os::unix::fs::symlink("/etc", root.join("etc_link")).unwrap();
        }

        if let Some(setup) = opts.setup {
            setup(&root);
        }
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let ctx = ReceiverContext::new(ReceiverConfig {
            host_name: "test-host".to_string(),
            tls: false,
            tls_fingerprint: None,
            allowed_hosts: allowed_hosts(addr.port(), "test-host", &[]),
            login_per_minute: opts
                .login_per_minute
                .unwrap_or(alchemydrop_core::auth::LOGIN_ATTEMPTS_PER_MINUTE),
            heartbeat: opts.heartbeat.unwrap_or(DEFAULT_HEARTBEAT),
            max_transfers: opts.max_transfers.unwrap_or(DEFAULT_MAX_TRANSFERS),
            stream: StreamConfig {
                stall_timeout: opts
                    .stall_timeout
                    .unwrap_or(StreamConfig::default().stall_timeout),
                ..StreamConfig::default()
            },
        });
        let (share, token) = ctx
            .registry
            .create(
                std::slice::from_ref(&root),
                ShareOptions {
                    password: opts.password.map(|p| Redacted::new(p.to_string())),
                    index_cap: opts.index_cap,
                    ..ShareOptions::default()
                },
            )
            .unwrap();
        let shutdown = CancellationToken::new();
        tokio::spawn(listen::serve_tuned(
            listener,
            router::receiver_router(Arc::clone(&ctx)),
            shutdown.clone(),
            opts.tuning.unwrap_or_else(listen::SocketTuning::from_env),
        ));
        Self {
            addr,
            ctx,
            share_id: share.id.to_string(),
            token: token.expose().to_string(),
            root,
            shutdown,
            tmp,
        }
    }

    /// Waits until the background index has finished its first build.
    pub fn wait_index(&self) {
        let share = self.ctx.registry.get(&self.share_id).expect("share");
        assert!(
            share.index.wait_built(Duration::from_secs(10)),
            "index build timed out"
        );
    }

    pub fn api(&self, tail: &str) -> String {
        format!("/api/s/{}/{tail}", self.share_id)
    }

    /// Logs in and returns the `name=value` cookie pair.
    pub async fn login(&self) -> String {
        self.login_with(None).await
    }

    pub async fn login_with(&self, password: Option<&str>) -> String {
        let body = match password {
            Some(p) => serde_json::json!({"token": self.token, "password": p}),
            None => serde_json::json!({"token": self.token}),
        };
        let res = self
            .post_json(&self.api("session"), &body.to_string(), &[])
            .await;
        assert_eq!(res.status, 204, "login failed: {}", res.text());
        let set = res.header("set-cookie").expect("set-cookie").to_string();
        set.split(';').next().unwrap().to_string()
    }

    pub async fn get(&self, path: &str, headers: &[(&str, &str)]) -> Response {
        request(self.addr, "GET", path, headers, None).await
    }

    pub async fn get_authed(&self, cookie: &str, path: &str) -> Response {
        self.get(path, &[("Cookie", cookie)]).await
    }

    pub async fn get_authed_with(
        &self,
        cookie: &str,
        path: &str,
        extra: &[(&str, &str)],
    ) -> Response {
        let mut h = vec![("Cookie", cookie)];
        h.extend_from_slice(extra);
        self.get(path, &h).await
    }

    pub async fn post_json(&self, path: &str, body: &str, headers: &[(&str, &str)]) -> Response {
        let mut h = vec![("Content-Type", "application/json")];
        h.extend_from_slice(headers);
        request(self.addr, "POST", path, &h, Some(body.as_bytes())).await
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

/// Sends one request with `Connection: close` and reads the whole response.
pub async fn request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
) -> Response {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    send(&mut stream, addr, method, path, headers, body).await;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    parse(&raw)
}

pub async fn send(
    stream: &mut TcpStream,
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
) {
    let mut head = format!("{method} {path} HTTP/1.1\r\n");
    if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host")) {
        let _ = write!(head, "Host: {addr}\r\n");
    }
    for (k, v) in headers {
        let _ = write!(head, "{k}: {v}\r\n");
    }
    if let Some(b) = body {
        let _ = write!(head, "Content-Length: {}\r\n", b.len());
    }
    head.push_str("Connection: close\r\n\r\n");
    // One write: a server that answers without reading the body must not see
    // the body arrive after it already closed the socket (RST).
    let mut wire = head.into_bytes();
    if let Some(b) = body {
        wire.extend_from_slice(b);
    }
    stream.write_all(&wire).await.unwrap();
}

pub fn parse(raw: &[u8]) -> Response {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or_else(|| panic!("no header terminator in {:?}", String::from_utf8_lossy(raw)));
    let head = String::from_utf8_lossy(&raw[..split]).to_string();
    let mut lines = head.lines();
    let status = lines
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect();
    let chunked = headers.iter().any(|(k, v): &(String, String)| {
        k.eq_ignore_ascii_case("transfer-encoding") && v.to_ascii_lowercase().contains("chunked")
    });
    let body = if chunked {
        dechunk(&raw[split + 4..])
    } else {
        raw[split + 4..].to_vec()
    };
    Response {
        status,
        headers,
        body,
    }
}

/// Decodes as much of a `Transfer-Encoding: chunked` body as has arrived.
pub fn dechunk(mut raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let Some(eol) = raw.windows(2).position(|w| w == b"\r\n") else {
            return out;
        };
        let Ok(size) = usize::from_str_radix(
            String::from_utf8_lossy(&raw[..eol])
                .split(';')
                .next()
                .unwrap_or("")
                .trim(),
            16,
        ) else {
            return out;
        };
        if size == 0 {
            return out;
        }
        let start = eol + 2;
        let end = (start + size).min(raw.len());
        out.extend_from_slice(&raw[start..end]);
        if start + size + 2 > raw.len() {
            return out;
        }
        raw = &raw[start + size + 2..];
    }
}

/// Reads response headers from `stream`, returning the parsed head and any body
/// bytes that arrived together with it.
pub async fn read_head(stream: &mut TcpStream) -> (Response, Vec<u8>) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let n = stream.read(&mut chunk).await.unwrap();
        assert!(
            n > 0,
            "connection closed before headers: {:?}",
            String::from_utf8_lossy(&buf)
        );
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let rest = buf[pos + 4..].to_vec();
            let mut head = buf[..pos + 4].to_vec();
            head.truncate(pos + 4);
            return (parse(&head), rest);
        }
    }
}

/// Resident set size of this process in KiB (via `ps`).
pub fn rss_kib() -> u64 {
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
}

/// Deterministic pseudo-random bytes (xorshift64*).
pub fn pseudo_random(len: usize, mut seed: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        seed ^= seed >> 12;
        seed ^= seed << 25;
        seed ^= seed >> 27;
        let v = seed.wrapping_mul(0x2545_F491_4F6C_DD1D);
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.truncate(len);
    out
}

/// Headers that differ per run (time, ids, validators) and are left out of the snapshot.
pub const VOLATILE: [&str; 6] = [
    "date",
    "content-length",
    "etag",
    "last-modified",
    "transfer-encoding",
    "connection",
];

pub fn describe_response(label: &str, res: &Response, replacements: &[(&str, &str)]) -> String {
    let mut headers: Vec<(String, String)> = res
        .headers
        .iter()
        .filter(|(k, _)| !VOLATILE.contains(&k.to_ascii_lowercase().as_str()))
        .map(|(k, v)| {
            let k = k.to_ascii_lowercase();
            let mut v = if k == "set-cookie" {
                // keep the attributes, hide the value
                format!("<cookie>;{}", v.split_once(';').map_or("", |(_, a)| a))
            } else {
                v.clone()
            };
            for (secret, shown) in replacements {
                v = v.replace(secret, shown);
            }
            (k, v)
        })
        .collect();
    headers.sort();
    let mut out = format!("{label} -> {}\n", res.status);
    for (k, v) in headers {
        let _ = writeln!(out, "    {k}: {v}");
    }
    out
}

/// The invariants that hold for *every* response, errors included.
pub fn assert_hardened(label: &str, res: &Response) {
    assert_eq!(
        res.header("x-content-type-options"),
        Some("nosniff"),
        "{label}"
    );
    assert_eq!(
        res.header("referrer-policy"),
        Some("no-referrer"),
        "{label}"
    );
    assert!(
        res.header("content-security-policy").is_some(),
        "{label}: no Content-Security-Policy"
    );
    assert!(
        res.header("strict-transport-security").is_none(),
        "{label}: HSTS must never be sent (AGENTS.md §2.6)"
    );
    assert!(res.header("x-powered-by").is_none(), "{label}");
    assert!(res.header("server").is_none(), "{label}: version banner");
}

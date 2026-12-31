//! HTTPS listener: TLS 1.3 only, no plain HTTP, `Secure` cookies, no HSTS,
//! session resumption, bounded handshakes.
#![cfg(feature = "tls")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::disallowed_methods,
    dead_code
)]

mod common;

use alchemydrop_core::{
    context::{
        allowed_hosts, ReceiverConfig, ReceiverContext, DEFAULT_HEARTBEAT, DEFAULT_MAX_TRANSFERS,
    },
    share::ShareOptions,
    tls::{self, IdentityRequest, Store},
    transfer::StreamConfig,
};
use alchemydrop_server::{
    listen::{self, SocketTuning, TlsServe, TlsStats},
    router,
};
use common::{parse, Response};
use rustls::{
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    pki_types::{CertificateDer, ServerName, UnixTime},
    ClientConfig, DigitallySignedStruct, SignatureScheme,
};
use std::fmt::Write as _;
use std::{
    net::SocketAddr,
    sync::{atomic::Ordering, Arc},
    time::{Duration, Instant, SystemTime},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};
use tokio_rustls::TlsConnector;
use tokio_util::sync::CancellationToken;

/// Test-only verifier that accepts any certificate (the real client pins).
#[derive(Debug)]
struct AcceptAny(Arc<rustls::crypto::CryptoProvider>);

impl ServerCertVerifier for AcceptAny {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

fn client_config(versions: &[&'static rustls::SupportedProtocolVersion]) -> Arc<ClientConfig> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut config = ClientConfig::builder_with_provider(Arc::clone(&provider))
        .with_protocol_versions(versions)
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AcceptAny(provider)))
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Arc::new(config)
}

struct TlsHarness {
    addr: SocketAddr,
    share_id: String,
    token: String,
    stats: Arc<TlsStats>,
    shutdown: CancellationToken,
    short_fp: String,
    _tmp: tempfile::TempDir,
}

impl Drop for TlsHarness {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

async fn start(handshake_timeout: Option<Duration>) -> TlsHarness {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("share");
    common::write(&root.join("hello.txt"), b"hello world");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let identity = Store::at(tmp.path().join("identity"))
        .load_or_create(
            &IdentityRequest {
                required_ip: addr.ip(),
                lan_ips: &[],
                hostname: "test-host",
            },
            SystemTime::now(),
        )
        .unwrap();
    let short_fp = identity.info().cert_short();
    let ctx = ReceiverContext::new(ReceiverConfig {
        host_name: "test-host".into(),
        tls: true,
        tls_fingerprint: Some(short_fp.clone()),
        allowed_hosts: allowed_hosts(addr.port(), "test-host", &[]),
        login_per_minute: 1000,
        heartbeat: DEFAULT_HEARTBEAT,
        max_transfers: DEFAULT_MAX_TRANSFERS,
        stream: StreamConfig::default(),
    });
    let (share, token) = ctx
        .registry
        .create(std::slice::from_ref(&root), ShareOptions::default())
        .unwrap();
    let mut serve = TlsServe::new(tls::rustls_server_config(&identity).unwrap());
    if let Some(t) = handshake_timeout {
        serve.handshake_timeout = t;
    }
    let stats = Arc::clone(&serve.stats);
    let shutdown = CancellationToken::new();
    tokio::spawn(listen::serve_tls(
        listener,
        router::receiver_router(Arc::clone(&ctx)),
        shutdown.clone(),
        SocketTuning::DEFAULT,
        serve,
    ));
    TlsHarness {
        addr,
        share_id: share.id.to_string(),
        token: token.expose().to_string(),
        stats,
        shutdown,
        short_fp,
        _tmp: tmp,
    }
}

/// One HTTPS request on a fresh connection using `config`.
async fn https(
    h: &TlsHarness,
    config: &Arc<ClientConfig>,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> (Response, bool) {
    let tcp = TcpStream::connect(h.addr).await.unwrap();
    let mut tls = TlsConnector::from(Arc::clone(config))
        .connect(ServerName::try_from("127.0.0.1").unwrap(), tcp)
        .await
        .expect("TLS handshake");
    let resumed = tls.get_ref().1.handshake_kind() == Some(rustls::HandshakeKind::Resumed);
    assert_eq!(tls.get_ref().1.alpn_protocol(), Some(&b"http/1.1"[..]));
    assert_eq!(
        tls.get_ref().1.protocol_version(),
        Some(rustls::ProtocolVersion::TLSv1_3)
    );
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {}\r\n", h.addr);
    for (k, v) in headers {
        let _ = write!(head, "{k}: {v}\r\n");
    }
    if let Some(b) = body {
        let _ = write!(
            head,
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            b.len()
        );
    }
    head.push_str("Connection: close\r\n\r\n");
    tls.write_all(head.as_bytes()).await.unwrap();
    if let Some(b) = body {
        tls.write_all(b.as_bytes()).await.unwrap();
    }
    tls.flush().await.unwrap();
    let mut raw = Vec::new();
    // The peer may close without a close_notify; what arrived is what counts.
    let _ = tls.read_to_end(&mut raw).await;
    (parse(&raw), resumed)
}

fn tls13() -> Arc<ClientConfig> {
    client_config(&[&rustls::version::TLS13])
}

#[tokio::test]
async fn serves_https_with_secure_cookie_and_never_hsts() {
    let h = start(None).await;
    let cfg = tls13();

    let (health, _) = https(&h, &cfg, "GET", "/healthz", &[], None).await;
    assert_eq!(health.status, 200);

    // Pre-session info exposes the short fingerprint (public) and nothing private.
    let info_path = format!("/api/s/{}/info", h.share_id);
    let (info, _) = https(&h, &cfg, "GET", &info_path, &[], None).await;
    assert_eq!(info.status, 200);
    assert_eq!(info.json()["tls_fingerprint"], h.short_fp.as_str());

    let body = format!(r#"{{"token":"{}"}}"#, h.token);
    let session_path = format!("/api/s/{}/session", h.share_id);
    let (login, _) = https(&h, &cfg, "POST", &session_path, &[], Some(&body)).await;
    assert_eq!(login.status, 204, "{}", login.text());
    let cookie = login.header("set-cookie").expect("Set-Cookie");
    assert!(
        cookie.contains("; Secure"),
        "cookie must be Secure over TLS: {cookie}"
    );
    assert!(cookie.contains("HttpOnly") && cookie.contains("SameSite=Strict"));

    let pair = cookie.split(';').next().unwrap().to_string();
    let (authed, _) = https(&h, &cfg, "GET", &info_path, &[("Cookie", &pair)], None).await;
    assert_eq!(authed.json()["tls"], true);

    // Never HSTS: it would make the self-signed warning non-bypassable (and
    // force HTTPS for plain-HTTP shares on the same IP).
    let (missing, _) = https(&h, &cfg, "GET", "/nothing-here", &[], None).await;
    let (file, _) = https(
        &h,
        &cfg,
        "GET",
        &format!("/api/s/{}/file?path=share/hello.txt", h.share_id),
        &[("Cookie", &pair)],
        None,
    )
    .await;
    assert_eq!(file.text(), "hello world");
    for res in [&health, &info, &login, &authed, &missing, &file] {
        assert!(
            res.header("strict-transport-security").is_none(),
            "HSTS must never be sent (status {})",
            res.status
        );
    }
}

#[tokio::test]
async fn tls12_clients_are_rejected() {
    let h = start(None).await;
    let cfg = client_config(&[&rustls::version::TLS12]);
    let tcp = TcpStream::connect(h.addr).await.unwrap();
    let result = TlsConnector::from(cfg)
        .connect(ServerName::try_from("127.0.0.1").unwrap(), tcp)
        .await;
    assert!(result.is_err(), "a TLS 1.2-only client must not connect");
    wait_for(|| h.stats.handshake_failures.load(Ordering::Relaxed) >= 1).await;
}

#[tokio::test]
async fn plain_http_on_the_tls_port_gets_no_answer() {
    let h = start(None).await;
    let mut tcp = TcpStream::connect(h.addr).await.unwrap();
    tcp.write_all(
        format!(
            "GET /healthz HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
            h.addr
        )
        .as_bytes(),
    )
    .await
    .unwrap();
    let mut got = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), tcp.read_to_end(&mut got))
        .await
        .expect("the server must close the connection");
    assert!(
        !String::from_utf8_lossy(&got).contains("HTTP/1.1 200"),
        "plain HTTP must never be served on the TLS port"
    );
    wait_for(|| h.stats.handshake_failures.load(Ordering::Relaxed) >= 1).await;
}

#[tokio::test]
async fn second_connection_resumes_the_session() {
    let h = start(None).await;
    let cfg = tls13();
    let started = Instant::now();
    let (_, resumed_first) = https(&h, &cfg, "GET", "/healthz", &[], None).await;
    let full = started.elapsed();
    assert!(!resumed_first);
    let started = Instant::now();
    let (res, resumed_second) = https(&h, &cfg, "GET", "/healthz", &[], None).await;
    let resumed = started.elapsed();
    assert_eq!(res.status, 200);
    assert!(
        resumed_second,
        "the second connection must reuse the session ticket"
    );
    // Informational (see docs/benchmarks.md): full vs resumed connect + request.
    println!("TLS connect+request: full {full:?}, resumed {resumed:?}");
}

#[tokio::test]
async fn stalled_handshakes_time_out_and_are_counted() {
    let h = start(Some(Duration::from_millis(250))).await;
    let mut tcp = TcpStream::connect(h.addr).await.unwrap();
    // Send nothing: the server must hang up on its own.
    let mut buf = [0u8; 16];
    let n = tokio::time::timeout(Duration::from_secs(5), tcp.read(&mut buf))
        .await
        .expect("the server must close an idle pre-handshake connection")
        .unwrap_or(0);
    assert_eq!(n, 0);
    assert_eq!(h.stats.handshake_failures.load(Ordering::Relaxed), 1);
    assert_eq!(h.stats.handshakes.load(Ordering::Relaxed), 0);
}

async fn wait_for(cond: impl Fn() -> bool) {
    for _ in 0..100 {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("condition not reached");
}

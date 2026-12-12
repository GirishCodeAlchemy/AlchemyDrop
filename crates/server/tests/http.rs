//! Integration tests for the M0 server skeleton. Uses a tiny raw-TCP HTTP/1.1
//! client so the test tree needs no extra dependencies.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]

use alchemydrop_server::listen::{self, ListenError, PortRequest};
use alchemydrop_server::router;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

struct Response {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Response {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

async fn get(addr: SocketAddr, path: &str) -> Response {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let req = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    let text = String::from_utf8_lossy(&raw).to_string();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    let mut lines = head.lines();
    let status = lines
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect();
    Response {
        status,
        headers,
        body: body.to_string(),
    }
}

async fn spawn(router: axum::Router) -> (SocketAddr, CancellationToken) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let token = CancellationToken::new();
    tokio::spawn(listen::serve(listener, router, token.clone()));
    (addr, token)
}

#[tokio::test]
async fn healthz_returns_json() {
    let (addr, stop) = spawn(router::receiver_router()).await;
    let res = get(addr, "/healthz").await;
    assert_eq!(res.status, 200);
    assert!(res
        .header("content-type")
        .unwrap()
        .starts_with("application/json"));
    let v: serde_json::Value = serde_json::from_str(res.body.trim()).unwrap();
    assert_eq!(v["status"], "ok");
    assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
    stop.cancel();
}

#[tokio::test]
async fn share_page_serves_html_with_csp() {
    let (addr, stop) = spawn(router::receiver_router()).await;
    let res = get(addr, "/s/abc123").await;
    assert_eq!(res.status, 200);
    assert!(res.header("content-type").unwrap().starts_with("text/html"));
    let csp = res.header("content-security-policy").unwrap();
    assert!(csp.contains("default-src 'self'"));
    assert!(csp.contains("frame-ancestors 'none'"));
    assert_eq!(res.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(res.header("referrer-policy"), Some("no-referrer"));
    assert!(res.body.contains("<div id=\"root\">"));
    stop.cancel();
}

#[tokio::test]
async fn assets_are_immutable_and_unknown_routes_404() {
    let (addr, stop) = spawn(router::receiver_router()).await;
    let page = get(addr, "/s/x").await;
    let src = page
        .body
        .split("src=\"")
        .nth(1)
        .and_then(|s| s.split('"').next())
        .unwrap()
        .to_string();
    assert!(src.starts_with("/assets/"), "script src was {src}");
    let asset = get(addr, &src).await;
    assert_eq!(asset.status, 200);
    assert!(asset.header("content-type").unwrap().contains("javascript"));
    assert!(asset.header("cache-control").unwrap().contains("immutable"));

    let missing = get(addr, "/nope").await;
    assert_eq!(missing.status, 404);
    assert!(missing.body.contains("\"not_found\""));
    let missing_asset = get(addr, "/assets/does-not-exist.js").await;
    assert_eq!(missing_asset.status, 404);
    stop.cancel();
}

#[tokio::test]
async fn no_hsts_header_on_any_response() {
    let (addr, stop) = spawn(router::receiver_router()).await;
    for path in ["/healthz", "/s/abc", "/assets/none.js", "/nope"] {
        let res = get(addr, path).await;
        assert!(
            res.header("strict-transport-security").is_none(),
            "HSTS leaked on {path}"
        );
    }
    stop.cancel();
}

#[tokio::test]
async fn admin_router_serves_dashboard_under_admin_prefix() {
    let (addr, stop) = spawn(router::admin_router()).await;
    let page = get(addr, "/admin").await;
    assert_eq!(page.status, 200);
    assert!(page.body.contains("/admin/assets/"));
    assert!(page.header("strict-transport-security").is_none());
    let src = page
        .body
        .split("src=\"")
        .nth(1)
        .and_then(|s| s.split('"').next())
        .unwrap();
    assert_eq!(get(addr, src).await.status, 200);
    // The receiver UI is not mounted on the admin listener.
    assert_eq!(get(addr, "/s/abc").await.status, 404);
    stop.cancel();
}

#[tokio::test]
async fn admin_listener_refuses_non_loopback() {
    for ip in [
        IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        IpAddr::V4(Ipv4Addr::new(192, 168, 1, 20)),
        IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5)),
    ] {
        let err = listen::bind_admin_at(ip, PortRequest::Explicit(0))
            .await
            .unwrap_err();
        assert!(
            matches!(err, ListenError::NotLoopback(i) if i == ip),
            "{ip}"
        );
    }
    let ok = listen::bind_admin(PortRequest::Explicit(0)).await.unwrap();
    assert!(ok.local_addr().unwrap().ip().is_loopback());
}

#[tokio::test]
async fn explicit_busy_port_fails_but_preferred_falls_back() {
    let loopback = IpAddr::V4(Ipv4Addr::LOCALHOST);
    let first = listen::bind_lan(loopback, PortRequest::Explicit(0))
        .await
        .unwrap();
    let port = first.local_addr().unwrap().port();

    let err = listen::bind_lan(loopback, PortRequest::Explicit(port))
        .await
        .unwrap_err();
    assert!(matches!(err, ListenError::PortInUse(p) if p == port));

    let second = listen::bind_lan(loopback, PortRequest::Preferred(port))
        .await
        .unwrap();
    assert_ne!(second.local_addr().unwrap().port(), port);
}

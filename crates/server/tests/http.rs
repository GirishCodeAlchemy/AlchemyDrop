//! M0 skeleton behaviour plus the request guards.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]

mod common;

use alchemydrop_server::listen::{self, ListenError, PortRequest};
use alchemydrop_server::router;
use axum::{
    body::Body,
    extract::ConnectInfo,
    http::{header, Request, StatusCode},
};
use common::{Harness, Options};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

#[tokio::test]
async fn healthz_returns_json() {
    let h = Harness::start(Options::default()).await;
    let res = h.get("/healthz", &[]).await;
    assert_eq!(res.status, 200);
    assert!(res
        .header("content-type")
        .unwrap()
        .starts_with("application/json"));
    let v = res.json();
    assert_eq!(v["status"], "ok");
    assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
}

#[tokio::test]
async fn share_page_serves_html_with_csp() {
    let h = Harness::start(Options::default()).await;
    let res = h.get("/s/abc123", &[]).await;
    assert_eq!(res.status, 200);
    assert!(res.header("content-type").unwrap().starts_with("text/html"));
    let csp = res.header("content-security-policy").unwrap();
    assert!(csp.contains("default-src 'self'") && csp.contains("frame-ancestors 'none'"));
    assert_eq!(res.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(res.header("referrer-policy"), Some("no-referrer"));
    assert!(res.text().contains("<div id=\"root\">"));
    // deep links used by the explorer also serve the SPA
    assert_eq!(h.get("/s/abc123/browse/docs", &[]).await.status, 200);
}

#[tokio::test]
async fn assets_are_immutable_and_unknown_routes_404() {
    let h = Harness::start(Options::default()).await;
    let page = h.get("/s/x", &[]).await.text();
    let src = page
        .split("src=\"")
        .nth(1)
        .and_then(|s| s.split('"').next())
        .unwrap()
        .to_string();
    assert!(src.starts_with("/assets/"), "script src was {src}");
    let asset = h.get(&src, &[]).await;
    assert_eq!(asset.status, 200);
    assert!(asset.header("content-type").unwrap().contains("javascript"));
    assert!(asset.header("cache-control").unwrap().contains("immutable"));

    let missing = h.get("/nope", &[]).await;
    assert_eq!(missing.status, 404);
    assert_eq!(missing.error_code(), "not_found");
    assert_eq!(h.get("/assets/does-not-exist.js", &[]).await.status, 404);
}

#[tokio::test]
async fn no_hsts_header_on_any_response() {
    let h = Harness::start(Options::default()).await;
    let cookie = h.login().await;
    for path in [
        "/healthz".to_string(),
        "/s/abc".to_string(),
        "/assets/none.js".to_string(),
        "/nope".to_string(),
        h.api("info"),
        h.api("list"),
        h.api("file?path=share/hello.txt"),
    ] {
        let res = h.get(&path, &[("Cookie", &cookie)]).await;
        assert!(
            res.header("strict-transport-security").is_none(),
            "HSTS leaked on {path}"
        );
    }
}

#[tokio::test]
async fn api_responses_are_not_cacheable() {
    let h = Harness::start(Options::default()).await;
    let res = h.get(&h.api("info"), &[]).await;
    assert_eq!(res.header("cache-control"), Some("no-store"));
}

#[tokio::test]
async fn admin_router_serves_dashboard_under_admin_prefix() {
    let tmp_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = tmp_listener.local_addr().unwrap();
    let stop = CancellationToken::new();
    tokio::spawn(listen::serve(
        tmp_listener,
        router::admin_router(),
        stop.clone(),
    ));
    let page = common::request(addr, "GET", "/admin", &[], None).await;
    assert_eq!(page.status, 200);
    let text = page.text();
    assert!(text.contains("/admin/assets/"));
    assert!(page.header("strict-transport-security").is_none());
    let src = text
        .split("src=\"")
        .nth(1)
        .and_then(|s| s.split('"').next())
        .unwrap();
    assert_eq!(
        common::request(addr, "GET", src, &[], None).await.status,
        200
    );
    // the receiver UI is not mounted on the admin listener
    assert_eq!(
        common::request(addr, "GET", "/s/abc", &[], None)
            .await
            .status,
        404
    );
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

// ---- guards (driven through the router so the peer address can be chosen) ----

async fn via_router(
    h: &Harness,
    peer: SocketAddr,
    host: Option<&str>,
    method: &str,
    uri: &str,
    body: Body,
) -> (StatusCode, String) {
    let app = router::receiver_router(std::sync::Arc::clone(&h.ctx));
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(host) = host {
        builder = builder.header(header::HOST, host);
    }
    let mut req = builder.body(body).unwrap();
    req.extensions_mut().insert(ConnectInfo(peer));
    let res = app.oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 20)
        .await
        .unwrap();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

#[tokio::test]
async fn public_peers_are_refused() {
    let h = Harness::start(Options::default()).await;
    let host = h.addr.to_string();
    let public: SocketAddr = "8.8.8.8:5555".parse().unwrap();
    let (status, body) =
        via_router(&h, public, Some(&host), "GET", "/healthz", Body::empty()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body.contains("forbidden"));
    let private: SocketAddr = "192.168.1.9:5555".parse().unwrap();
    let (status, _) = via_router(&h, private, Some(&host), "GET", "/healthz", Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn unexpected_hosts_are_misdirected() {
    let h = Harness::start(Options::default()).await;
    let peer: SocketAddr = "192.168.1.9:5555".parse().unwrap();
    for host in [
        Some("evil.example.com"),
        Some("evil.example.com:80"),
        Some("192.168.1.9:1"),
        None,
    ] {
        let (status, body) = via_router(&h, peer, host, "GET", "/healthz", Body::empty()).await;
        assert_eq!(status, StatusCode::MISDIRECTED_REQUEST, "{host:?}");
        assert!(body.contains("misdirected_request"));
    }
    // `localhost:<port>` and the .local name are accepted
    let port = h.addr.port();
    for host in [
        format!("localhost:{port}"),
        format!("LOCALHOST:{port}"),
        format!("test-host.local:{port}"),
    ] {
        let (status, _) = via_router(&h, peer, Some(&host), "GET", "/healthz", Body::empty()).await;
        assert_eq!(status, StatusCode::OK, "{host}");
    }
}

#[tokio::test]
async fn oversized_json_bodies_are_rejected() {
    let h = Harness::start(Options::default()).await;
    let big = format!(r#"{{"token":"{}"}}"#, "x".repeat(20 * 1024));
    let res = h.post_json(&h.api("session"), &big, &[]).await;
    assert_eq!(res.status, 413);
    assert_eq!(res.error_code(), "payload_too_large");
}

//! Denial-of-service limits (plan §10, M7): request head size, body sizes,
//! query length, connection cap, slow clients and sessions per share.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]

mod common;

use alchemydrop_core::auth::MAX_SESSIONS_PER_SHARE;
use alchemydrop_server::listen::{SocketTuning, DEFAULT_MAX_CONNECTIONS, HEADER_READ_TIMEOUT};
use common::{request, Harness, Options};
use std::time::{Duration, Instant};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

#[test]
fn the_documented_defaults_are_what_the_code_uses() {
    assert_eq!(DEFAULT_MAX_CONNECTIONS, 256);
    assert_eq!(MAX_SESSIONS_PER_SHARE, 64);
    assert_eq!(HEADER_READ_TIMEOUT, Duration::from_secs(10));
    let t = SocketTuning::DEFAULT;
    assert_eq!(t.max_connections, 256);
    assert_eq!(t.header_timeout, Duration::from_secs(10));
}

#[tokio::test]
async fn oversized_request_heads_are_refused_with_431_and_the_security_headers() {
    let h = Harness::start(Options::default()).await;
    // one huge header value
    let big = "x".repeat(20 * 1024);
    let res = h.get("/healthz", &[("X-Big", &big)]).await;
    assert_eq!(res.status, 431);
    assert_eq!(res.error_code(), "header_too_large");
    assert_eq!(res.header("x-content-type-options"), Some("nosniff"));
    assert!(res.header("strict-transport-security").is_none());
    // a huge request target
    let path = format!("/healthz?q={}", "a".repeat(20 * 1024));
    assert_eq!(h.get(&path, &[]).await.status, 431);
    // many small headers (more than the field limit)
    let names: Vec<String> = (0..80).map(|i| format!("X-H{i}")).collect();
    let headers: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), "v")).collect();
    assert_eq!(h.get("/healthz", &headers).await.status, 431);
    // a normal request still works afterwards
    assert_eq!(h.get("/healthz", &[]).await.status, 200);
    // and so does one with a realistic amount of header data
    let cookie = format!("ad_sid_x={}", "c".repeat(1000));
    assert_eq!(h.get("/healthz", &[("Cookie", &cookie)]).await.status, 200);
}

#[tokio::test]
async fn oversized_bodies_are_refused_before_they_are_parsed() {
    let h = Harness::start(Options::default()).await;
    let session_body = format!(r#"{{"token":"{}"}}"#, "x".repeat(17 * 1024));
    let res = h.post_json(&h.api("session"), &session_body, &[]).await;
    assert_eq!(
        (res.status, res.error_code().as_str()),
        (413, "payload_too_large")
    );

    let cookie = h.login().await;
    // Declare 3 MiB but send only a few bytes: the limit must trip on the
    // declared length, without waiting for (or buffering) the body.
    let mut stream = TcpStream::connect(h.addr).await.unwrap();
    let head = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nCookie: {cookie}\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{{\"paths\":[\"",
        h.api("zip"),
        h.addr,
        3 * 1024 * 1024
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut raw))
        .await
        .expect("the server waited for the whole oversized body")
        .unwrap();
    let res = common::parse(&raw);
    assert_eq!(
        (res.status, res.error_code().as_str()),
        (413, "payload_too_large")
    );

    let many: Vec<String> = (0..10_001).map(|i| format!("p{i}")).collect();
    let body = serde_json::json!({ "paths": many }).to_string();
    let res = h
        .post_json(&h.api("zip"), &body, &[("Cookie", &cookie)])
        .await;
    assert_eq!(res.status, 400, "more than 10000 paths: {}", res.text());
}

#[tokio::test]
async fn long_search_queries_are_rejected() {
    let h = Harness::start(Options::default()).await;
    h.wait_index();
    let cookie = h.login().await;
    let ok = h.get_authed(&cookie, &h.api("search?q=hello")).await;
    assert_eq!(ok.status, 200);
    let long = "a".repeat(129);
    let res = h
        .get_authed(&cookie, &h.api(&format!("search?q={long}")))
        .await;
    assert_eq!(
        (res.status, res.error_code().as_str()),
        (400, "bad_request")
    );
    let res = h.get_authed(&cookie, &h.api("search?q=")).await;
    assert_eq!(res.status, 400);
}

/// True when the peer closed the connection (EOF or reset) within `within`.
async fn closed_within(stream: &mut TcpStream, within: Duration) -> bool {
    let mut buf = [0u8; 256];
    match tokio::time::timeout(within, stream.read(&mut buf)).await {
        Ok(Ok(0) | Err(_)) => true,
        Ok(Ok(_)) | Err(_) => false,
    }
}

#[tokio::test]
async fn the_connection_cap_closes_the_extra_connection_and_recovers() {
    let h = Harness::start(Options {
        tuning: Some(SocketTuning::DEFAULT.with_max_connections(3)),
        ..Options::default()
    })
    .await;
    let mut held = Vec::new();
    for _ in 0..3 {
        let s = TcpStream::connect(h.addr).await.unwrap();
        held.push(s);
    }
    // give the accept loop a moment to register all three
    tokio::time::sleep(Duration::from_millis(150)).await;
    let mut extra = TcpStream::connect(h.addr).await.unwrap();
    assert!(
        closed_within(&mut extra, Duration::from_secs(2)).await,
        "the fourth connection should have been closed at once"
    );
    // the held ones are still being served
    let mut first = held.remove(0);
    first
        .write_all(b"GET /healthz HTTP/1.1\r\nHost: x\r\n\r\n")
        .await
        .unwrap();
    // (Host mismatch is a 421, which still proves the connection is served.)
    let mut buf = [0u8; 12];
    first.read_exact(&mut buf).await.unwrap();
    assert!(buf.starts_with(b"HTTP/1.1 "), "{buf:?}");
    // free a slot: a new client is served again
    drop(first);
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(h.get("/healthz", &[]).await.status, 200);
}

#[tokio::test]
async fn a_client_that_never_finishes_its_headers_is_cut_off() {
    let h = Harness::start(Options {
        tuning: Some(SocketTuning::DEFAULT.with_header_timeout(Duration::from_millis(300))),
        ..Options::default()
    })
    .await;
    // slowloris: a few header bytes, then silence
    let mut slow = TcpStream::connect(h.addr).await.unwrap();
    slow.write_all(b"GET /healthz HTTP/1.1\r\nHost: ")
        .await
        .unwrap();
    let started = Instant::now();
    assert!(
        closed_within(&mut slow, Duration::from_secs(5)).await,
        "the server kept a half-sent request open"
    );
    assert!(started.elapsed() < Duration::from_secs(4));

    // a client that connects and says nothing at all is cut off too
    let mut mute = TcpStream::connect(h.addr).await.unwrap();
    assert!(closed_within(&mut mute, Duration::from_secs(5)).await);

    // normal clients are unaffected
    assert_eq!(h.get("/healthz", &[]).await.status, 200);
}

#[tokio::test]
async fn a_share_accepts_at_most_64_sessions() {
    let h = Harness::start(Options {
        login_per_minute: Some(10_000),
        ..Options::default()
    })
    .await;
    for i in 0..MAX_SESSIONS_PER_SHARE {
        let body = serde_json::json!({ "token": h.token }).to_string();
        let res = h.post_json(&h.api("session"), &body, &[]).await;
        assert_eq!(res.status, 204, "session {i}: {}", res.text());
    }
    assert_eq!(h.ctx.sessions.len(), MAX_SESSIONS_PER_SHARE);
    let body = serde_json::json!({ "token": h.token }).to_string();
    let res = h.post_json(&h.api("session"), &body, &[]).await;
    assert_eq!((res.status, res.error_code().as_str()), (503, "busy"));
    assert!(res.header("retry-after").is_some());
    // the token is still checked first: a wrong one learns nothing new
    let wrong = r#"{"token":"nope"}"#;
    assert_eq!(h.post_json(&h.api("session"), wrong, &[]).await.status, 404);
    // ending one session (kick) makes room
    let one = h.ctx.sessions.list_share(&h.share_id).remove(0);
    h.ctx.sessions.kick(&one.id);
    let res = h.post_json(&h.api("session"), &body, &[]).await;
    assert_eq!(res.status, 204);
}

#[tokio::test]
async fn limits_do_not_get_in_the_way_of_a_normal_page_load() {
    let h = Harness::start(Options::default()).await;
    let cookie = h.login().await;
    for path in ["list?path=share", "stat?path=share/hello.txt", "info"] {
        let res = request(
            h.addr,
            "GET",
            &h.api(path),
            &[
                ("Cookie", &cookie),
                ("User-Agent", &"Mozilla/5.0 ".repeat(30)),
            ],
            None,
        )
        .await;
        assert_eq!(res.status, 200, "{path}");
    }
}

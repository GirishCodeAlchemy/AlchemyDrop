//! Auth, session, listing and stat behaviour of the receiver API.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]

mod common;

use alchemydrop_server::router;
use axum::{
    body::Body,
    extract::ConnectInfo,
    http::{header, Request},
};
use common::{Harness, Options};
use std::net::SocketAddr;
use tower::ServiceExt;

fn entry_names(v: &serde_json::Value) -> Vec<String> {
    v["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn info_is_minimal_before_login_and_full_after() {
    let h = Harness::start(Options::default()).await;
    let before = h.get(&h.api("info"), &[]).await;
    assert_eq!(before.status, 200);
    let v = before.json();
    assert_eq!(v["host_name"], "test-host");
    assert_eq!(v["password_required"], false);
    assert!(
        v.get("roots").is_none() && v.get("share_id").is_none(),
        "{v}"
    );

    let cookie = h.login().await;
    let after = h.get_authed(&cookie, &h.api("info")).await.json();
    assert_eq!(after["share_id"], h.share_id.as_str());
    assert_eq!(after["roots"][0]["alias"], "share");
    assert_eq!(after["roots"][0]["kind"], "dir");
    assert_eq!(after["tls"], false);
}

#[tokio::test]
async fn session_cookie_attributes() {
    let h = Harness::start(Options::default()).await;
    let body = serde_json::json!({"token": h.token}).to_string();
    let res = h.post_json(&h.api("session"), &body, &[]).await;
    assert_eq!(res.status, 204);
    let set = res.header("set-cookie").unwrap();
    assert!(set.starts_with(&format!("ad_sid_{}=", h.share_id)), "{set}");
    for attr in ["HttpOnly", "SameSite=Strict", "Path=/", "Max-Age=43200"] {
        assert!(set.contains(attr), "{attr} missing in {set}");
    }
    assert!(!set.contains("Secure"), "plain HTTP must not set Secure");
}

#[tokio::test]
async fn bearer_header_authenticates_like_the_cookie() {
    let h = Harness::start(Options::default()).await;
    let cookie = h.login().await;
    let sid = cookie.split_once('=').unwrap().1.to_string();

    // `alchemydrop get` sends `Authorization: Bearer <session id>`.
    let bearer = format!("Bearer {sid}");
    let res = h
        .get(
            &h.api("file?path=share/hello.txt"),
            &[("Authorization", &bearer)],
        )
        .await;
    assert_eq!(res.status, 200);
    assert_eq!(res.text(), "hello world");
    let listing = h.get(&h.api("list"), &[("Authorization", &bearer)]).await;
    assert_eq!(listing.status, 200);

    // A bad bearer (or one for another share) is as good as none: 404.
    for bad in ["Bearer nope", "Bearer", "Basic abc", "bearer"] {
        let res = h.get(&h.api("list"), &[("Authorization", bad)]).await;
        assert_eq!(res.status, 404, "{bad}");
        assert_eq!(res.error_code(), "not_found");
    }
    // The session must belong to this share.
    let other = h
        .get("/api/s/otherxxx/list", &[("Authorization", &bearer)])
        .await;
    assert_eq!(other.status, 404);
}

#[tokio::test]
async fn data_routes_need_a_session() {
    let h = Harness::start(Options::default()).await;
    for tail in ["list", "stat?path=share", "file?path=share/hello.txt"] {
        let res = h.get(&h.api(tail), &[]).await;
        assert_eq!(res.status, 404, "{tail}");
        assert_eq!(res.error_code(), "not_found");
    }
    // a made-up session id is as good as none
    let res = h
        .get(
            &h.api("list"),
            &[("Cookie", &format!("ad_sid_{}=bogus", h.share_id))],
        )
        .await;
    assert_eq!(res.status, 404);
}

#[tokio::test]
async fn wrong_token_and_unknown_share_look_identical() {
    let h = Harness::start(Options::default()).await;
    let wrong = h
        .post_json(&h.api("session"), r#"{"token":"definitely-wrong"}"#, &[])
        .await;
    let unknown = h
        .post_json(
            "/api/s/NOSUCH12/session",
            &serde_json::json!({"token": h.token}).to_string(),
            &[],
        )
        .await;
    assert_eq!(
        (wrong.status, wrong.text()),
        (unknown.status, unknown.text())
    );
    assert_eq!(wrong.status, 404);
    assert_eq!(h.get("/api/s/NOSUCH12/info", &[]).await.status, 404);
    assert_eq!(h.get("/api/s/NOSUCH12/list", &[]).await.status, 404);
}

#[tokio::test]
async fn malformed_login_bodies_are_bad_requests() {
    let h = Harness::start(Options::default()).await;
    for body in ["", "not json", "{}", r#"{"token": 5}"#] {
        let res = h.post_json(&h.api("session"), body, &[]).await;
        assert_eq!(res.status, 400, "{body:?}");
        assert_eq!(res.error_code(), "bad_request");
    }
}

#[tokio::test]
async fn password_flow() {
    let h = Harness::start(Options {
        password: Some("s3cret"),
        ..Options::default()
    })
    .await;
    assert_eq!(
        h.get(&h.api("info"), &[]).await.json()["password_required"],
        true
    );

    let no_pw = h
        .post_json(
            &h.api("session"),
            &serde_json::json!({"token": h.token}).to_string(),
            &[],
        )
        .await;
    assert_eq!(
        (no_pw.status, no_pw.error_code().as_str()),
        (401, "password_required")
    );

    let bad = h
        .post_json(
            &h.api("session"),
            &serde_json::json!({"token": h.token, "password": "nope"}).to_string(),
            &[],
        )
        .await;
    assert_eq!(
        (bad.status, bad.error_code().as_str()),
        (401, "invalid_password")
    );

    // a wrong token never reveals that a password exists
    let wrong_token = h
        .post_json(
            &h.api("session"),
            r#"{"token":"wrong","password":"s3cret"}"#,
            &[],
        )
        .await;
    assert_eq!(wrong_token.status, 404);

    let cookie = h.login_with(Some("s3cret")).await;
    assert_eq!(h.get_authed(&cookie, &h.api("list")).await.status, 200);
}

#[tokio::test]
async fn sixth_login_attempt_in_a_minute_is_rate_limited() {
    let h = Harness::start(Options::default()).await;
    for i in 0..5 {
        let res = h
            .post_json(&h.api("session"), r#"{"token":"wrong"}"#, &[])
            .await;
        assert_eq!(res.status, 404, "attempt {i}");
    }
    let res = h
        .post_json(
            &h.api("session"),
            &serde_json::json!({"token": h.token}).to_string(),
            &[],
        )
        .await;
    assert_eq!(
        res.status, 429,
        "even a correct token is limited once the quota is spent"
    );
    assert_eq!(res.error_code(), "rate_limited");
    assert!(res.header("retry-after").unwrap().parse::<u64>().unwrap() >= 1);
}

#[tokio::test]
async fn a_cookie_from_another_ip_is_useless() {
    let h = Harness::start(Options::default()).await;
    let cookie = h.login().await; // bound to 127.0.0.1
    let host = h.addr.to_string();
    let app = router::receiver_router(std::sync::Arc::clone(&h.ctx));
    let ask = |peer: &str| {
        let mut req = Request::builder()
            .uri(h.api("list"))
            .header(header::HOST, &host)
            .header(header::COOKIE, &cookie)
            .body(Body::empty())
            .unwrap();
        req.extensions_mut()
            .insert(ConnectInfo(peer.parse::<SocketAddr>().unwrap()));
        app.clone().oneshot(req)
    };
    assert_eq!(ask("127.0.0.1:4000").await.unwrap().status(), 200);
    assert_eq!(ask("192.168.1.77:4000").await.unwrap().status(), 404);
    assert_eq!(
        ask("[::ffff:127.0.0.1]:4000").await.unwrap().status(),
        200,
        "v4-mapped counts as the same client"
    );
}

#[tokio::test]
async fn a_stopped_share_returns_404_everywhere() {
    let h = Harness::start(Options::default()).await;
    let cookie = h.login().await;
    assert_eq!(h.get_authed(&cookie, &h.api("list")).await.status, 200);
    assert!(h.ctx.stop_share(&h.share_id));
    assert_eq!(h.get_authed(&cookie, &h.api("list")).await.status, 404);
    assert_eq!(h.get(&h.api("info"), &[]).await.status, 404);
}

#[tokio::test]
async fn listing_hides_hidden_and_symlinked_entries() {
    let h = Harness::start(Options::default()).await;
    let cookie = h.login().await;

    let root = h.get_authed(&cookie, &h.api("list")).await.json();
    assert_eq!(entry_names(&root), ["share"]);
    assert_eq!(root["path"], "");

    let dir = h
        .get_authed(&cookie, &h.api("list?path=share"))
        .await
        .json();
    let names = entry_names(&dir);
    assert_eq!(
        names,
        ["docs", "sp ace", "empty.bin", "hello.txt"],
        "{names:?}"
    );
    assert_eq!(dir["total"], 4);
    let hello = &dir["entries"][3];
    assert_eq!(hello["size"], 11);
    assert_eq!(hello["mime"], "text/plain");
    assert_eq!(hello["vpath"], "share/hello.txt");
    assert_eq!(hello["kind"], "file");
    // once the background index is ready, directories carry recursive totals
    h.wait_index();
    let dir = h
        .get_authed(&cookie, &h.api("list?path=share"))
        .await
        .json();
    assert!(dir["entries"][0]["size"].as_u64().unwrap() > 0);
    assert_eq!(dir["entries"][0]["child_count"], 3, "docs has 3 files");
}

#[tokio::test]
async fn unicode_and_space_paths_round_trip() {
    let h = Harness::start(Options::default()).await;
    let cookie = h.login().await;
    let res = h
        .get_authed(&cookie, &h.api("list?path=share/sp%20ace"))
        .await;
    assert_eq!(res.status, 200);
    assert_eq!(entry_names(&res.json()), ["\u{e9}t\u{e9}.txt"]);
    let stat = h
        .get_authed(
            &cookie,
            &h.api("stat?path=share/sp%20ace/%C3%A9t%C3%A9.txt"),
        )
        .await;
    assert_eq!(stat.status, 200);
    assert_eq!(stat.json()["size"], 12);
    // '+' is a space in query strings
    assert_eq!(
        h.get_authed(&cookie, &h.api("list?path=share/sp+ace"))
            .await
            .status,
        200
    );
}

#[tokio::test]
async fn traversal_attempts_over_http_are_404() {
    let h = Harness::start(Options::default()).await;
    let cookie = h.login().await;
    for path in [
        "..",
        "../",
        "share/..",
        "share/../..",
        "%2e%2e%2fetc",
        "share/%2e%2e/%2e%2e/etc/passwd",
        "share%2f..%2f..%2fetc%2fpasswd",
        "/etc/passwd",
        "share//hello.txt",
        "share/hello.txt/",
        "share/.env",
        "share/link.txt",
        "share/etc_link",
        "share/etc_link/passwd",
        "share%5c..%5c",
        "share/hello.txt%00.png",
        "C%3A%5CWindows",
    ] {
        for route in ["list", "stat", "file"] {
            let res = h
                .get_authed(&cookie, &h.api(&format!("{route}?path={path}")))
                .await;
            assert_eq!(res.status, 404, "{route} path={path}");
            assert_eq!(res.error_code(), "not_found");
        }
    }
}

#[tokio::test]
async fn paging_sorting_and_bad_parameters() {
    let h = Harness::start(Options::default()).await;
    for i in 0..30 {
        common::write(
            &h.root.join(format!("many/f{i:02}.txt")),
            "x".repeat(i).as_bytes(),
        );
    }
    let cookie = h.login().await;

    let mut seen = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let url = match &cursor {
            Some(c) => h.api(&format!(
                "list?path=share/many&limit=12&sort=size&order=desc&cursor={c}"
            )),
            None => h.api("list?path=share/many&limit=12&sort=size&order=desc"),
        };
        let page = h.get_authed(&cookie, &url).await;
        assert_eq!(page.status, 200, "{}", page.text());
        let v = page.json();
        seen.extend(entry_names(&v));
        match v["next_cursor"].as_str() {
            Some(c) => cursor = Some(c.to_string()),
            None => break,
        }
    }
    assert_eq!(seen.len(), 30);
    assert_eq!(seen[0], "f29.txt", "largest first");
    assert_eq!(seen[29], "f00.txt");

    for bad in [
        "sort=weight",
        "order=sideways",
        "limit=abc",
        "limit=-1",
        "dirs_first=maybe",
    ] {
        let res = h
            .get_authed(&cookie, &h.api(&format!("list?path=share&{bad}")))
            .await;
        assert_eq!(
            (res.status, res.error_code().as_str()),
            (400, "bad_request"),
            "{bad}"
        );
    }
    let res = h
        .get_authed(&cookie, &h.api("list?path=share/many&cursor=%25%25"))
        .await;
    assert_eq!(res.status, 400);
}

#[tokio::test]
async fn stale_cursor_is_a_conflict() {
    let h = Harness::start(Options::default()).await;
    for i in 0..15 {
        common::write(&h.root.join(format!("many/f{i:02}.txt")), b"x");
    }
    let cookie = h.login().await;
    let first = h
        .get_authed(&cookie, &h.api("list?path=share/many&limit=5"))
        .await
        .json();
    let cursor = first["next_cursor"].as_str().unwrap().to_string();
    common::write(&h.root.join("many/late.txt"), b"x");
    let res = h
        .get_authed(
            &cookie,
            &h.api(&format!("list?path=share/many&limit=5&cursor={cursor}")),
        )
        .await;
    assert_eq!(
        (res.status, res.error_code().as_str()),
        (409, "stale_cursor")
    );
}

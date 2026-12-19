//! Header audit: every receiver route (pages, assets, API, preview, ZIP,
//! events, errors) must carry `nosniff`, `no-referrer`, a CSP, and never HSTS.
//! The full header set per route is also snapshotted so a change shows up in
//! review (`UPDATE_SNAPSHOT=1 cargo test -p alchemydrop-server --test headers`).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::disallowed_methods,
    clippy::too_many_lines,
    clippy::case_sensitive_file_extension_comparisons
)]

mod common;

use common::{assert_hardened, describe_response, read_head, send, Harness, Options, Response};
use std::path::PathBuf;
use tokio::net::TcpStream;

fn setup(root: &std::path::Path) {
    common::write(&root.join("doc.pdf"), b"%PDF-1.4\n%%EOF\n");
    common::write(&root.join("pic.png"), b"\x89PNG\r\n\x1a\n");
    common::write(&root.join("big.txt"), &vec![b'a'; 4096]);
}

#[tokio::test]
async fn every_receiver_route_is_hardened_and_its_headers_are_snapshotted() {
    let h = Harness::start(Options {
        setup: Some(setup),
        ..Options::default()
    })
    .await;
    h.wait_index();
    let cookie = h.login().await;
    let c = ("Cookie", cookie.as_str());
    let mut report = String::new();
    let mut record = |label: &str, res: &Response| {
        assert_hardened(label, res);
        report.push_str(&describe_response(
            label,
            res,
            &[(h.share_id.as_str(), "<share>")],
        ));
    };

    // pages and static assets
    record("GET /healthz", &h.get("/healthz", &[]).await);
    let page = h.get(&format!("/s/{}", h.share_id), &[]).await;
    record("GET /s/<share>", &page);
    let html = page.text();
    let asset = html
        .split('"')
        .find(|s| s.starts_with("/assets/") && s.ends_with(".js"))
        .expect("the page references a script")
        .to_string();
    record("GET /assets/<script>", &h.get(&asset, &[]).await);
    record(
        "GET /assets/missing",
        &h.get("/assets/missing.js", &[]).await,
    );
    record("GET /nope (fallback)", &h.get("/nope", &[]).await);

    // session
    let body = serde_json::json!({ "token": h.token }).to_string();
    record(
        "POST session (ok)",
        &h.post_json(&h.api("session"), &body, &[]).await,
    );
    record(
        "POST session (bad token)",
        &h.post_json(&h.api("session"), r#"{"token":"bad"}"#, &[])
            .await,
    );
    record("GET info (no session)", &h.get(&h.api("info"), &[]).await);

    // browsing
    record("GET info", &h.get_authed(&cookie, &h.api("info")).await);
    record(
        "GET list",
        &h.get_authed(&cookie, &h.api("list?path=share")).await,
    );
    record(
        "GET stat",
        &h.get_authed(&cookie, &h.api("stat?path=share/hello.txt"))
            .await,
    );
    record(
        "GET search",
        &h.get_authed(&cookie, &h.api("search?q=hello")).await,
    );
    record(
        "GET hash",
        &h.get_authed(&cookie, &h.api("hash?path=share/hello.txt"))
            .await,
    );
    record(
        "GET manifest",
        &h.get_authed(&cookie, &h.api("manifest?path=share")).await,
    );

    // files
    record(
        "GET file",
        &h.get_authed(&cookie, &h.api("file?path=share/hello.txt"))
            .await,
    );
    record(
        "GET file (download)",
        &h.get_authed(&cookie, &h.api("file?path=share/hello.txt&dl=1"))
            .await,
    );
    record(
        "HEAD file",
        &common::request(
            h.addr,
            "HEAD",
            &h.api("file?path=share/hello.txt"),
            &[c],
            None,
        )
        .await,
    );
    record(
        "GET file (range)",
        &h.get_authed_with(
            &cookie,
            &h.api("file?path=share/hello.txt"),
            &[("Range", "bytes=0-3")],
        )
        .await,
    );
    record(
        "GET file (unsatisfiable range)",
        &h.get_authed_with(
            &cookie,
            &h.api("file?path=share/hello.txt"),
            &[("Range", "bytes=999-")],
        )
        .await,
    );
    record(
        "GET file (html is an attachment)",
        &h.get_authed(&cookie, &h.api("file?path=share/docs/page.html"))
            .await,
    );
    record(
        "GET file (hidden)",
        &h.get_authed(&cookie, &h.api("file?path=share/.env")).await,
    );
    record(
        "GET file (traversal)",
        &h.get_authed(&cookie, &h.api("file?path=share/../../etc/passwd"))
            .await,
    );

    // previews
    for (label, path) in [
        ("GET preview (text)", "share/docs/readme.md"),
        ("GET preview (pdf)", "share/doc.pdf"),
        ("GET preview (image)", "share/pic.png"),
        ("GET preview (html refused)", "share/docs/page.html"),
        ("GET preview (svg refused)", "share/docs/logo.svg"),
    ] {
        record(
            label,
            &h.get_authed(&cookie, &h.api(&format!("preview?path={path}")))
                .await,
        );
    }

    // zip
    let created = h
        .post_json(
            &h.api("zip"),
            &serde_json::json!({ "paths": ["share/docs"] }).to_string(),
            &[c],
        )
        .await;
    record("POST zip", &created);
    let zip_id = created.json()["zip_id"].as_str().unwrap().to_string();
    record(
        "GET zip",
        &h.get_authed(&cookie, &h.api(&format!("zip/{zip_id}")))
            .await,
    );
    record(
        "GET zip (unknown id)",
        &h.get_authed(&cookie, &h.api("zip/nope")).await,
    );

    // events (server-sent events): only the head is read
    let mut stream = TcpStream::connect(h.addr).await.unwrap();
    send(&mut stream, h.addr, "GET", &h.api("events"), &[c], None).await;
    let (head, _) = read_head(&mut stream).await;
    record("GET events", &head);
    drop(stream);

    // method not allowed
    record(
        "DELETE file (method not allowed)",
        &common::request(
            h.addr,
            "DELETE",
            &h.api("file?path=share/hello.txt"),
            &[c],
            None,
        )
        .await,
    );
    // wrong Host
    record(
        "GET healthz (wrong Host)",
        &h.get("/healthz", &[("Host", "evil.example")]).await,
    );

    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/receiver-headers.txt");
    if std::env::var_os("UPDATE_SNAPSHOT").is_some() {
        std::fs::write(&path, &report).unwrap();
    }
    let committed = std::fs::read_to_string(&path).unwrap_or_default();
    assert_eq!(
        report, committed,
        "response headers changed; review the diff and rerun with UPDATE_SNAPSHOT=1"
    );
}

#[tokio::test]
async fn previews_and_downloads_cannot_run_script() {
    let h = Harness::start(Options {
        setup: Some(setup),
        ..Options::default()
    })
    .await;
    let cookie = h.login().await;
    // inline previews are sandboxed
    for path in ["share/docs/readme.md", "share/pic.png"] {
        let res = h
            .get_authed(&cookie, &h.api(&format!("preview?path={path}")))
            .await;
        assert_eq!(res.status, 200, "{path}");
        assert!(
            res.header("content-security-policy")
                .unwrap()
                .contains("sandbox"),
            "{path}"
        );
        assert_eq!(res.header("x-content-type-options"), Some("nosniff"));
    }
    // markup is never rendered: preview refuses it, download is an attachment
    let res = h
        .get_authed(&cookie, &h.api("preview?path=share/docs/page.html"))
        .await;
    assert_eq!(res.status, 415);
    let res = h
        .get_authed(&cookie, &h.api("file?path=share/docs/page.html"))
        .await;
    assert_eq!(
        res.header("content-type"),
        Some("application/octet-stream"),
        "markup must never be served as text/html"
    );
    assert!(res
        .header("content-security-policy")
        .unwrap()
        .contains("sandbox"));
    let res = h
        .get_authed(&cookie, &h.api("file?path=share/docs/page.html&dl=1"))
        .await;
    assert!(res
        .header("content-disposition")
        .unwrap()
        .starts_with("attachment"));
}

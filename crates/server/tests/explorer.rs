//! M2 additions: features, search, folder aggregates, preview, SPA fallback.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]

mod common;

use common::{write, Harness, Options};

fn names(v: &serde_json::Value) -> Vec<String> {
    v["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["vpath"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn info_reports_features_after_login_only() {
    let h = Harness::start(Options::default()).await;
    let before = h.get(&h.api("info"), &[]).await.json();
    assert!(before.get("features").is_none());
    let cookie = h.login().await;
    let after = h.get_authed(&cookie, &h.api("info")).await.json();
    assert_eq!(
        after["features"],
        serde_json::json!({"zip": true, "progress": true, "search": true, "preview": true, "hash": true})
    );
}

#[tokio::test]
async fn search_finds_nested_files_and_ranks_them() {
    let h = Harness::start(Options {
        setup: Some(|root| {
            write(&root.join("a/b/c/report.pdf"), b"x");
            write(&root.join("my-report.txt"), b"x");
            write(&root.join("report"), b"x");
        }),
        ..Options::default()
    })
    .await;
    h.wait_index();
    let cookie = h.login().await;

    let res = h.get_authed(&cookie, &h.api("search?q=REPORT")).await;
    assert_eq!(res.status, 200);
    let body = res.json();
    assert_eq!(body["query"], "REPORT");
    assert_eq!(body["index_state"], "ready");
    assert_eq!(body["truncated"], false);
    assert_eq!(
        names(&body),
        [
            "share/report",
            "share/a/b/c/report.pdf",
            "share/my-report.txt"
        ]
    );

    // scoped
    let res = h
        .get_authed(&cookie, &h.api("search?q=report&path=share/a"))
        .await;
    assert_eq!(names(&res.json()), ["share/a/b/c/report.pdf"]);

    // limit + truncated
    let res = h
        .get_authed(&cookie, &h.api("search?q=report&limit=1"))
        .await;
    let body = res.json();
    assert_eq!(names(&body).len(), 1);
    assert_eq!(body["truncated"], true);
}

#[tokio::test]
async fn search_never_returns_hidden_or_symlinked_entries() {
    let h = Harness::start(Options {
        setup: Some(|root| write(&root.join(".hidden/secret-report.txt"), b"x")),
        ..Options::default()
    })
    .await;
    h.wait_index();
    let cookie = h.login().await;
    for q in ["env", "secret", "link", "etc"] {
        let res = h
            .get_authed(&cookie, &h.api(&format!("search?q={q}")))
            .await;
        assert_eq!(res.status, 200);
        assert!(names(&res.json()).is_empty(), "{q}");
    }
}

#[tokio::test]
async fn search_validates_input_and_auth() {
    let h = Harness::start(Options::default()).await;
    h.wait_index();
    // no session → 404
    assert_eq!(h.get(&h.api("search?q=a"), &[]).await.status, 404);
    let cookie = h.login().await;
    for bad in [
        "search".to_string(),
        "search?q=".to_string(),
        format!("search?q={}", "a".repeat(129)),
    ] {
        let res = h.get_authed(&cookie, &h.api(&bad)).await;
        assert_eq!(res.status, 400, "{bad}");
    }
    // 128 characters is fine
    let ok = format!("search?q={}", "a".repeat(128));
    assert_eq!(h.get_authed(&cookie, &h.api(&ok)).await.status, 200);
    // scopes: unknown / file / traversal / hidden → 404
    for scope in [
        "nope",
        "share/hello.txt",
        "../..",
        "share/.env",
        "share/link.txt",
    ] {
        let res = h
            .get_authed(&cookie, &h.api(&format!("search?q=a&path={scope}")))
            .await;
        assert_eq!(res.status, 404, "{scope}");
    }
}

#[tokio::test]
async fn search_falls_back_to_a_live_walk_when_the_index_is_partial() {
    let h = Harness::start(Options {
        index_cap: Some(3),
        ..Options::default()
    })
    .await;
    h.wait_index();
    let cookie = h.login().await;
    let res = h.get_authed(&cookie, &h.api("search?q=readme")).await;
    let body = res.json();
    assert_eq!(body["index_state"], "partial");
    assert_eq!(names(&body), ["share/docs/readme.md"]);
}

#[tokio::test]
async fn listing_fills_folder_sizes_and_file_counts_once_indexed() {
    let h = Harness::start(Options {
        setup: Some(|root| {
            write(&root.join("data/one.bin"), &[0u8; 1000]);
            write(&root.join("data/sub/two.bin"), &[0u8; 24]);
        }),
        ..Options::default()
    })
    .await;
    h.wait_index();
    let cookie = h.login().await;
    let res = h.get_authed(&cookie, &h.api("list?path=share")).await;
    let body = res.json();
    let data = body["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == "data")
        .unwrap();
    assert_eq!(data["size"], 1024);
    assert_eq!(data["child_count"], 2);
    // stat agrees
    let stat = h
        .get_authed(&cookie, &h.api("stat?path=share/data"))
        .await
        .json();
    assert_eq!(
        (stat["size"].as_u64(), stat["child_count"].as_u64()),
        (Some(1024), Some(2))
    );
}

#[tokio::test]
async fn preview_serves_allow_listed_types_inline_with_a_sandbox() {
    let h = Harness::start(Options::default()).await;
    let png = [0x89, b'P', b'N', b'G', 0, 1, 2, 3];
    write(&h.root.join("pic.png"), &png);
    write(&h.root.join("clip.mp4"), &vec![7u8; 4096]);
    let cookie = h.login().await;

    let res = h
        .get_authed(&cookie, &h.api("preview?path=share/pic.png"))
        .await;
    assert_eq!(res.status, 200);
    assert_eq!(res.body, png);
    assert_eq!(res.header("content-type"), Some("image/png"));
    assert!(res
        .header("content-disposition")
        .unwrap()
        .starts_with("inline"));
    let csp = res.header("content-security-policy").unwrap();
    assert!(
        csp.starts_with("sandbox;") && csp.contains("default-src 'none'"),
        "{csp}"
    );
    assert_eq!(res.header("x-content-type-options"), Some("nosniff"));

    // Range works on media (seeking)
    let res = h
        .get(
            &h.api("preview?path=share/clip.mp4"),
            &[("Cookie", &cookie), ("Range", "bytes=100-199")],
        )
        .await;
    assert_eq!(res.status, 206);
    assert_eq!(res.body.len(), 100);
    assert_eq!(res.header("content-range"), Some("bytes 100-199/4096"));
}

#[tokio::test]
async fn preview_refuses_html_svg_xml_js_and_unknown_types() {
    let h = Harness::start(Options::default()).await;
    write(&h.root.join("a.xml"), b"<a/>");
    write(&h.root.join("a.js"), b"alert(1)");
    write(&h.root.join("a.exe"), b"MZ");
    let cookie = h.login().await;
    for path in [
        "share/docs/page.html",
        "share/docs/logo.svg",
        "share/a.xml",
        "share/a.js",
        "share/a.exe",
    ] {
        let res = h
            .get_authed(&cookie, &h.api(&format!("preview?path={path}")))
            .await;
        assert_eq!(res.status, 415, "{path}");
        assert_eq!(res.error_code(), "preview_unsupported");
    }
    // hidden / symlink / missing stay 404 (no oracle through 415)
    for path in [
        "share/.env",
        "share/link.txt",
        "share/missing.png",
        "share/docs",
    ] {
        let res = h
            .get_authed(&cookie, &h.api(&format!("preview?path={path}")))
            .await;
        assert_eq!(res.status, 404, "{path}");
    }
    // no session
    assert_eq!(
        h.get(&h.api("preview?path=share/hello.txt"), &[])
            .await
            .status,
        404
    );
}

#[tokio::test]
async fn text_preview_is_plain_text_and_cut_at_one_mib() {
    let h = Harness::start(Options::default()).await;
    write(&h.root.join("big.log"), &vec![b'a'; 1024 * 1024 + 500]);
    let cookie = h.login().await;

    let res = h
        .get_authed(&cookie, &h.api("preview?path=share/hello.txt"))
        .await;
    assert_eq!(res.status, 200);
    assert_eq!(
        res.header("content-type"),
        Some("text/plain; charset=utf-8")
    );
    assert_eq!(res.body, b"hello world");
    assert!(res.header("x-truncated").is_none());

    let res = h
        .get_authed(&cookie, &h.api("preview?path=share/big.log"))
        .await;
    assert_eq!(res.status, 200);
    assert_eq!(res.body.len(), 1024 * 1024);
    assert_eq!(res.header("x-truncated"), Some("true"));
    assert_eq!(res.header("content-length"), Some("1048576"));
}

#[tokio::test]
async fn spa_fallback_serves_html_for_share_routes_but_never_shadows_the_api() {
    let h = Harness::start(Options::default()).await;
    for path in [
        format!("/s/{}", h.share_id),
        format!("/s/{}/browse/docs/sub%20dir", h.share_id),
    ] {
        let res = h.get(&path, &[]).await;
        assert_eq!(res.status, 200, "{path}");
        assert!(res.header("content-type").unwrap().starts_with("text/html"));
    }
    // unknown API routes are JSON 404s, not the SPA
    for path in ["/api/nope", "/api/s/abc/unknown", "/api"] {
        let res = h.get(path, &[]).await;
        assert_eq!(res.status, 404, "{path}");
        assert_eq!(res.error_code(), "not_found");
    }
}

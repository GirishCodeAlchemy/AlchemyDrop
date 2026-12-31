//! File serving: headers, HTTP Range, conditional requests, limits, cancellation, memory.
#![allow(
    clippy::cast_possible_truncation,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::disallowed_methods
)]

mod common;

use common::{pseudo_random, read_head, request, send, Harness, Options};
use std::time::{Duration, Instant};
use tokio::{io::AsyncReadExt, net::TcpStream};

fn file_url(h: &Harness, path: &str) -> String {
    h.api(&format!("file?path={path}"))
}

#[tokio::test]
async fn full_download_has_the_right_headers_and_body() {
    let h = Harness::start(Options::default()).await;
    let cookie = h.login().await;
    let res = h
        .get_authed(&cookie, &file_url(&h, "share/hello.txt"))
        .await;
    assert_eq!(res.status, 200);
    assert_eq!(res.body, b"hello world");
    assert_eq!(res.header("content-length"), Some("11"));
    assert_eq!(res.header("content-type"), Some("text/plain"));
    assert_eq!(res.header("accept-ranges"), Some("bytes"));
    assert_eq!(res.header("cache-control"), Some("no-store"));
    assert_eq!(res.header("x-content-type-options"), Some("nosniff"));
    assert!(res.header("etag").unwrap().starts_with('"'));
    assert!(res.header("last-modified").unwrap().ends_with("GMT"));
    assert!(res
        .header("content-security-policy")
        .unwrap()
        .starts_with("sandbox"));
    assert!(
        res.header("content-disposition").is_none(),
        "no dl=1 → no attachment header"
    );
    assert!(res.header("strict-transport-security").is_none());
}

#[tokio::test]
async fn download_flag_sets_a_safe_content_disposition() {
    let h = Harness::start(Options::default()).await;
    let cookie = h.login().await;
    let res = h
        .get_authed(
            &cookie,
            &file_url(&h, "share/sp%20ace/%C3%A9t%C3%A9.txt&dl=1"),
        )
        .await;
    assert_eq!(res.status, 200);
    let cd = res.header("content-disposition").unwrap();
    assert!(cd.starts_with("attachment; filename=\"_t_.txt\""), "{cd}");
    assert!(cd.contains("filename*=UTF-8''%C3%A9t%C3%A9.txt"), "{cd}");
}

#[tokio::test]
async fn html_and_svg_are_never_served_as_renderable_types() {
    let h = Harness::start(Options::default()).await;
    let cookie = h.login().await;
    for path in ["share/docs/page.html", "share/docs/logo.svg"] {
        let res = h.get_authed(&cookie, &file_url(&h, path)).await;
        assert_eq!(res.status, 200, "{path}");
        assert_eq!(
            res.header("content-type"),
            Some("application/octet-stream"),
            "{path}"
        );
        assert!(res
            .header("content-security-policy")
            .unwrap()
            .contains("sandbox"));
        assert_eq!(res.header("x-content-type-options"), Some("nosniff"));
    }
}

#[tokio::test]
async fn head_returns_headers_without_a_body() {
    let h = Harness::start(Options::default()).await;
    let cookie = h.login().await;
    let res = request(
        h.addr,
        "HEAD",
        &file_url(&h, "share/hello.txt"),
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(res.status, 200);
    assert_eq!(res.header("content-length"), Some("11"));
    assert!(res.body.is_empty());
    // HEAD must not consume a transfer slot
    assert_eq!(
        h.ctx.transfers.available_permits(),
        alchemydrop_core::context::DEFAULT_MAX_TRANSFERS
    );
}

#[tokio::test]
async fn empty_files_download_fine() {
    let h = Harness::start(Options::default()).await;
    let cookie = h.login().await;
    let res = h
        .get_authed(&cookie, &file_url(&h, "share/empty.bin"))
        .await;
    assert_eq!((res.status, res.body.len()), (200, 0));
    assert_eq!(res.header("content-length"), Some("0"));
}

#[tokio::test]
async fn hidden_symlinked_and_directory_targets_are_404() {
    let h = Harness::start(Options::default()).await;
    let cookie = h.login().await;
    for path in [
        "share/.env",
        "share/link.txt",
        "share/etc_link/passwd",
        "share/docs",
        "share",
        "",
        "share/missing",
    ] {
        let res = h.get_authed(&cookie, &file_url(&h, path)).await;
        assert_eq!(res.status, 404, "{path}");
        assert_eq!(res.error_code(), "not_found");
    }
}

#[tokio::test]
async fn range_requests_return_exact_bytes() {
    let h = Harness::start(Options::default()).await;
    let content = pseudo_random(64 * 1024 * 1024, 0x00C0_FFEE);
    common::write(&h.root.join("big.bin"), &content);
    let cookie = h.login().await;
    let url = file_url(&h, "share/big.bin");
    let len = content.len() as u64;

    let full = h.get_authed(&cookie, &url).await;
    assert_eq!(full.status, 200);
    assert!(full.body == content, "full body differs");

    // a fixed set of edge cases
    let cases: Vec<(String, u64, u64)> = vec![
        ("bytes=0-0".into(), 0, 0),
        ("bytes=0-99".into(), 0, 99),
        ("bytes=100-".into(), 100, len - 1),
        ("bytes=-100".into(), len - 100, len - 1),
        (format!("bytes={}-{}", len - 1, len - 1), len - 1, len - 1),
        (format!("bytes=0-{}", len * 10), 0, len - 1),
        ("bytes=1048575-1048577".to_string(), 1_048_575, 1_048_577), // straddles a chunk boundary
    ];
    for (header, start, end) in cases {
        let res = h.get_authed_range(&cookie, &url, &header).await;
        assert_eq!(res.status, 206, "{header}");
        assert_eq!(
            res.header("content-range"),
            Some(format!("bytes {start}-{end}/{len}").as_str()),
            "{header}"
        );
        assert_eq!(
            res.header("content-length"),
            Some((end - start + 1).to_string().as_str())
        );
        assert!(
            res.body == content[start as usize..=end as usize],
            "{header}: bytes differ"
        );
    }

    // 40 pseudo-random ranges
    let mut seed = 12345u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for _ in 0..40 {
        let a = next() % len;
        let b = a + next() % (3 * 1024 * 1024).min(len - a);
        let res = h
            .get_authed_range(&cookie, &url, &format!("bytes={a}-{b}"))
            .await;
        assert_eq!(res.status, 206);
        assert!(
            res.body == content[a as usize..=b as usize],
            "bytes={a}-{b}"
        );
    }
}

#[tokio::test]
async fn unsatisfiable_and_ignored_ranges() {
    let h = Harness::start(Options::default()).await;
    let cookie = h.login().await;
    let url = file_url(&h, "share/hello.txt"); // 11 bytes

    let res = h.get_authed_range(&cookie, &url, "bytes=11-").await;
    assert_eq!(res.status, 416);
    assert_eq!(res.header("content-range"), Some("bytes */11"));
    assert_eq!(res.error_code(), "range_not_satisfiable");
    assert_eq!(
        h.get_authed_range(&cookie, &url, "bytes=-0").await.status,
        416
    );

    // multi-range, unknown unit, garbage → full 200 body
    for header in ["bytes=0-1,4-5", "items=0-3", "bytes=banana", "bytes=5-2"] {
        let res = h.get_authed_range(&cookie, &url, header).await;
        assert_eq!(
            (res.status, res.body.as_slice()),
            (200, b"hello world".as_slice()),
            "{header}"
        );
    }
}

#[tokio::test]
async fn if_range_and_conditional_requests() {
    let h = Harness::start(Options::default()).await;
    let cookie = h.login().await;
    let url = file_url(&h, "share/hello.txt");
    let first = h.get_authed(&cookie, &url).await;
    let etag = first.header("etag").unwrap().to_string();
    let modified = first.header("last-modified").unwrap().to_string();

    let get = |extra: Vec<(&'static str, String)>| {
        let (h, cookie, url) = (&h, cookie.clone(), url.clone());
        async move { get_with(h, &cookie, &url, extra).await }
    };

    // If-Range matches → partial; mismatches → whole file
    let res = get(vec![
        ("Range", "bytes=0-4".into()),
        ("If-Range", etag.clone()),
    ])
    .await;
    assert_eq!(
        (res.status, res.body.as_slice()),
        (206, b"hello".as_slice())
    );
    let res = get(vec![
        ("Range", "bytes=0-4".into()),
        ("If-Range", modified.clone()),
    ])
    .await;
    assert_eq!(res.status, 206);
    let res = get(vec![
        ("Range", "bytes=0-4".into()),
        ("If-Range", "\"stale\"".into()),
    ])
    .await;
    assert_eq!((res.status, res.body.len()), (200, 11));

    // 304s
    let res = get(vec![("If-None-Match", etag.clone())]).await;
    assert_eq!((res.status, res.body.len()), (304, 0));
    assert_eq!(
        get(vec![("If-None-Match", "\"other\"".into())])
            .await
            .status,
        200
    );
    assert_eq!(get(vec![("If-Modified-Since", modified)]).await.status, 304);
    assert_eq!(
        get(vec![(
            "If-Modified-Since",
            "Thu, 01 Jan 1970 00:00:00 GMT".into()
        )])
        .await
        .status,
        200
    );

    // changing the file changes the validator
    common::write(&h.root.join("hello.txt"), b"hello again!!");
    let second = h.get_authed(&cookie, &url).await;
    assert_ne!(second.header("etag").unwrap(), etag);
}

#[tokio::test]
async fn transfer_cap_returns_503_and_recovers() {
    let h = Harness::start(Options {
        max_transfers: Some(1),
        ..Options::default()
    })
    .await;
    common::write(&h.root.join("big.bin"), &vec![7u8; 64 * 1024 * 1024]);
    let cookie = h.login().await;
    let url = file_url(&h, "share/big.bin");

    // first download: read the headers, then stop reading → it keeps its slot
    let mut hog = TcpStream::connect(h.addr).await.unwrap();
    send(&mut hog, h.addr, "GET", &url, &[("Cookie", &cookie)], None).await;
    let (head, _) = read_head(&mut hog).await;
    assert_eq!(head.status, 200);

    let busy = h.get_authed(&cookie, &url).await;
    assert_eq!(busy.status, 503);
    assert_eq!(busy.error_code(), "busy");
    assert_eq!(busy.header("retry-after"), Some("2"));
    // small metadata calls are unaffected
    assert_eq!(h.get_authed(&cookie, &h.api("list")).await.status, 200);

    drop(hog);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let res = h.get_authed_range(&cookie, &url, "bytes=0-9").await;
        if res.status == 206 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "slot never freed (last status {})",
            res.status
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn stopping_a_share_cuts_in_flight_downloads_quickly() {
    let h = Harness::start(Options::default()).await;
    common::write(&h.root.join("big.bin"), &vec![9u8; 128 * 1024 * 1024]);
    let cookie = h.login().await;
    let url = file_url(&h, "share/big.bin");

    let mut conn = TcpStream::connect(h.addr).await.unwrap();
    send(&mut conn, h.addr, "GET", &url, &[("Cookie", &cookie)], None).await;
    let (head, mut got) = read_head(&mut conn).await;
    assert_eq!(head.status, 200);
    let total: usize = head.header("content-length").unwrap().parse().unwrap();

    // read a little, then stop the share
    let mut buf = vec![0u8; 64 * 1024];
    while got.len() < 256 * 1024 {
        let n = conn.read(&mut buf).await.unwrap();
        got.extend_from_slice(&buf[..n]);
    }
    let stopped = Instant::now();
    assert!(h.ctx.stop_share(&h.share_id));

    // drain until the server gives up on us
    loop {
        match conn.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => got.extend_from_slice(&buf[..n]),
        }
        assert!(
            stopped.elapsed() < Duration::from_secs(5),
            "download kept going after stop"
        );
    }
    assert!(
        stopped.elapsed() < Duration::from_secs(1),
        "took {:?}",
        stopped.elapsed()
    );
    assert!(
        got.len() < total,
        "the body must be truncated (got {} of {total})",
        got.len()
    );
}

#[tokio::test]
async fn a_client_that_stops_reading_releases_its_slot() {
    let h = Harness::start(Options {
        max_transfers: Some(1),
        stall_timeout: Some(Duration::from_millis(300)),
        ..Options::default()
    })
    .await;
    common::write(&h.root.join("big.bin"), &vec![1u8; 64 * 1024 * 1024]);
    let cookie = h.login().await;
    let url = file_url(&h, "share/big.bin");

    let mut slow = TcpStream::connect(h.addr).await.unwrap();
    send(&mut slow, h.addr, "GET", &url, &[("Cookie", &cookie)], None).await;
    let (head, _) = read_head(&mut slow).await;
    assert_eq!(head.status, 200);
    // keep the socket open but never read: the stall timeout must free the slot
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if h.get_authed_range(&cookie, &url, "bytes=0-0").await.status == 206 {
            break;
        }
        assert!(Instant::now() < deadline, "stalled transfer kept its slot");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    drop(slow);
}

impl Harness {
    async fn get_authed_range(&self, cookie: &str, path: &str, range: &str) -> common::Response {
        self.get(path, &[("Cookie", cookie), ("Range", range)])
            .await
    }
}

async fn get_with(
    h: &Harness,
    cookie: &str,
    url: &str,
    extra: Vec<(&'static str, String)>,
) -> common::Response {
    let mut headers: Vec<(&str, &str)> = vec![("Cookie", cookie)];
    headers.extend(extra.iter().map(|(k, v)| (*k, v.as_str())));
    h.get(url, &headers).await
}

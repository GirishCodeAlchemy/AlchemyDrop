//! ZIP downloads, metering, the SSE stream, SHA-256 and the manifest.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::disallowed_methods,
    clippy::needless_raw_string_hashes,
    clippy::single_match,
    clippy::semicolon_if_nothing_returned,
    clippy::match_same_arms,
    clippy::format_collect
)]

mod common;

use alchemydrop_core::events::{Event, TransferKind, TransferOutcome};
use common::{read_head, request, send, write, Harness, Options};
use sha2::{Digest, Sha256};
use std::{path::Path, process::Command, time::Duration};
use tokio::{io::AsyncReadExt, net::TcpStream};

fn fixture(root: &Path) {
    write(&root.join("tree/a.txt"), b"alpha");
    write(
        &root.join("tree/sub/b.bin"),
        &common::pseudo_random(300_000, 7),
    );
    write(&root.join("tree/sub/deeper/c.txt"), b"ccc");
    write(&root.join("tree/empty/.keep"), b"hidden only");
    write(&root.join("tree/.secret"), b"nope");
    write(&root.join("tree/Zeta.txt"), b"z");
    std::fs::create_dir_all(root.join("tree/emptydir")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("/etc", root.join("tree/etc_link")).unwrap();
}

async fn make_zip(h: &Harness, cookie: &str, body: &serde_json::Value) -> common::Response {
    h.post_json(&h.api("zip"), &body.to_string(), &[("Cookie", cookie)])
        .await
}

fn names_via_python(zip: &Path) -> Vec<String> {
    let out = Command::new("python3")
        .args([
            "-I",
            "-c",
            "import sys,zipfile\nz=zipfile.ZipFile(sys.argv[1])\nassert z.testzip() is None\nprint('\\n'.join(z.namelist()))",
        ])
        .arg(zip)
        .output()
        .expect("python3");
    assert!(
        out.status.success(),
        "python zipfile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect()
}

fn external_tools_accept(zip: &Path) {
    let unzip = Command::new("unzip").arg("-tq").arg(zip).output();
    if let Ok(out) = unzip {
        assert!(
            out.status.success(),
            "unzip -t: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    if let Ok(out) = Command::new("bsdtar").arg("-tf").arg(zip).output() {
        assert!(
            out.status.success(),
            "bsdtar -tf: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[tokio::test]
async fn zip_of_a_folder_has_an_exact_content_length_and_a_valid_archive() {
    let h = Harness::start(Options {
        setup: Some(fixture),
        ..Options::default()
    })
    .await;
    let cookie = h.login().await;
    let res = make_zip(&h, &cookie, &serde_json::json!({"paths": ["share/tree"]})).await;
    assert_eq!(res.status, 200, "{}", res.text());
    let info = res.json();
    let zip_id = info["zip_id"].as_str().unwrap();
    let size = info["size"].as_u64().unwrap();
    assert_eq!(info["name"], "tree.zip");
    // tree, a.txt, sub, sub/b.bin, sub/deeper, sub/deeper/c.txt, empty, emptydir, Zeta.txt
    assert_eq!(info["entries"], 9);

    let dl = h
        .get_authed(&cookie, &h.api(&format!("zip/{zip_id}")))
        .await;
    assert_eq!(dl.status, 200);
    assert_eq!(dl.header("content-type"), Some("application/zip"));
    assert_eq!(dl.header("content-length"), Some(size.to_string().as_str()));
    assert_eq!(
        dl.body.len() as u64,
        size,
        "exact size promised == received"
    );
    let disposition = dl.header("content-disposition").unwrap();
    assert!(disposition.starts_with("attachment; filename=\"tree.zip\""));

    let path = h.tmp.path().join("out.zip");
    std::fs::write(&path, &dl.body).unwrap();
    let names = names_via_python(&path);
    for expected in [
        "tree/",
        "tree/a.txt",
        "tree/sub/",
        "tree/sub/b.bin",
        "tree/sub/deeper/",
        "tree/sub/deeper/c.txt",
        "tree/empty/",
        "tree/emptydir/",
        "tree/Zeta.txt",
    ] {
        assert!(
            names.iter().any(|n| n == expected),
            "{expected} in {names:?}"
        );
    }
    for forbidden in [".secret", ".keep", "etc_link", "link.txt"] {
        assert!(
            !names.iter().any(|n| n.contains(forbidden)),
            "{forbidden} must never be archived: {names:?}"
        );
    }
    external_tools_accept(&path);

    // contents round-trip
    let out = Command::new("python3")
        .args([
            "-I",
            "-c",
            "import sys,zipfile\nz=zipfile.ZipFile(sys.argv[1])\nsys.stdout.buffer.write(z.read('tree/sub/b.bin'))",
        ])
        .arg(&path)
        .output()
        .unwrap();
    assert_eq!(out.stdout, common::pseudo_random(300_000, 7));
}

#[tokio::test]
async fn zip_of_a_selection_names_entries_and_resolves_collisions() {
    let h = Harness::start(Options {
        setup: Some(fixture),
        ..Options::default()
    })
    .await;
    let cookie = h.login().await;
    let res = make_zip(
        &h,
        &cookie,
        &serde_json::json!({
            "paths": ["share/tree/a.txt", "share/hello.txt", "share/tree/sub/b.bin", "share/tree/a.txt"],
            "name": "my selection"
        }),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.text());
    let info = res.json();
    assert_eq!(info["name"], "my selection.zip");
    assert_eq!(info["entries"], 3, "duplicate path counted once");
    let dl = h
        .get_authed(
            &cookie,
            &h.api(&format!("zip/{}", info["zip_id"].as_str().unwrap())),
        )
        .await;
    let path = h.tmp.path().join("sel.zip");
    std::fs::write(&path, &dl.body).unwrap();
    let mut names = names_via_python(&path);
    names.sort();
    assert_eq!(names, ["a.txt", "b.bin", "hello.txt"]);

    // same file name from two folders gets a counter
    write(&h.root.join("other/a.txt"), b"other");
    let res = make_zip(
        &h,
        &cookie,
        &serde_json::json!({"paths": ["share/tree/a.txt", "share/other/a.txt"]}),
    )
    .await;
    assert_eq!(res.status, 200);
    let dl = h
        .get_authed(
            &cookie,
            &h.api(&format!("zip/{}", res.json()["zip_id"].as_str().unwrap())),
        )
        .await;
    std::fs::write(&path, &dl.body).unwrap();
    let mut names = names_via_python(&path);
    names.sort();
    assert_eq!(names, ["a (2).txt", "a.txt"]);
}

#[tokio::test]
async fn zip_request_validation_and_scoping() {
    let h = Harness::start(Options {
        setup: Some(fixture),
        ..Options::default()
    })
    .await;
    let cookie = h.login().await;

    // no session → 404
    let res = h
        .post_json(&h.api("zip"), r#"{"paths":["share/tree"]}"#, &[])
        .await;
    assert_eq!(res.status, 404);

    for (body, status) in [
        (r#"{"paths":[]}"#, 400),
        (r#"{"nope":1}"#, 400),
        (r#"not json"#, 400),
        (r#"{"paths":["share/.env"]}"#, 404),
        (r#"{"paths":["share/etc_link"]}"#, 404),
        (r#"{"paths":["share/../../etc/passwd"]}"#, 404),
        (r#"{"paths":["share/tree","share/missing"]}"#, 404),
    ] {
        let res = h
            .post_json(&h.api("zip"), body, &[("Cookie", &cookie)])
            .await;
        assert_eq!(res.status, status, "{body}: {}", res.text());
    }
    let too_many: Vec<String> = (0..10_001).map(|i| format!("share/f{i}")).collect();
    let res = make_zip(&h, &cookie, &serde_json::json!({ "paths": too_many })).await;
    assert_eq!(res.status, 400);

    // a zip id belongs to the session that created it
    let res = make_zip(&h, &cookie, &serde_json::json!({"paths": ["share/tree"]})).await;
    let zip_id = res.json()["zip_id"].as_str().unwrap().to_string();
    let other = h.login().await;
    assert_ne!(other, cookie);
    let steal = h.get_authed(&other, &h.api(&format!("zip/{zip_id}"))).await;
    assert_eq!(steal.status, 404);
    let anon = h.get(&h.api(&format!("zip/{zip_id}")), &[]).await;
    assert_eq!(anon.status, 404);
    let unknown = h.get_authed(&cookie, &h.api("zip/doesnotexist")).await;
    assert_eq!(unknown.status, 404);

    // HEAD reports the size without sending the body
    let head = request(
        h.addr,
        "HEAD",
        &h.api(&format!("zip/{zip_id}")),
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(head.status, 200);
    assert!(
        head.header("content-length")
            .unwrap()
            .parse::<u64>()
            .unwrap()
            > 0
    );
    assert!(head.body.is_empty());
}

#[tokio::test]
async fn zip_of_the_whole_share_lists_every_top_level_item() {
    let h = Harness::start(Options::default()).await;
    let cookie = h.login().await;
    let res = make_zip(&h, &cookie, &serde_json::json!({"paths": [""]})).await;
    assert_eq!(res.status, 200, "{}", res.text());
    let info = res.json();
    assert!(info["name"].as_str().unwrap().starts_with("share.zip") || info["name"] == "share.zip");
    let dl = h
        .get_authed(
            &cookie,
            &h.api(&format!("zip/{}", info["zip_id"].as_str().unwrap())),
        )
        .await;
    let path = h.tmp.path().join("all.zip");
    std::fs::write(&path, &dl.body).unwrap();
    let names = names_via_python(&path);
    assert!(names.iter().any(|n| n == "share/hello.txt"), "{names:?}");
    assert!(
        names.iter().any(|n| n == "share/sp ace/\u{e9}t\u{e9}.txt"),
        "{names:?}"
    );
    assert!(!names.iter().any(|n| n.contains(".env")));
    assert_eq!(dl.body.len() as u64, info["size"].as_u64().unwrap());
}

#[tokio::test]
async fn a_file_that_changes_after_planning_keeps_the_promised_length() {
    let h = Harness::start(Options {
        setup: Some(fixture),
        ..Options::default()
    })
    .await;
    let cookie = h.login().await;
    let mut events = h.ctx.events.subscribe();
    let res = make_zip(&h, &cookie, &serde_json::json!({"paths": ["share/tree"]})).await;
    let info = res.json();
    let size = info["size"].as_u64().unwrap();
    // shrink one file and delete another between planning and downloading
    write(&h.root.join("tree/sub/b.bin"), b"short now");
    std::fs::remove_file(h.root.join("tree/a.txt")).unwrap();

    let dl = h
        .get_authed(
            &cookie,
            &h.api(&format!("zip/{}", info["zip_id"].as_str().unwrap())),
        )
        .await;
    assert_eq!(dl.status, 200);
    assert_eq!(dl.body.len() as u64, size, "Content-Length stays exact");
    let path = h.tmp.path().join("changed.zip");
    std::fs::write(&path, &dl.body).unwrap();
    names_via_python(&path); // testzip() passes
    external_tools_accept(&path);

    let mut warnings = Vec::new();
    while let Ok(Ok(ev)) = tokio::time::timeout(Duration::from_millis(500), events.recv()).await {
        if let Event::Warning {
            message, session, ..
        } = ev
        {
            assert!(session.is_some(), "warning is session-scoped");
            warnings.push(message);
        }
    }
    assert!(
        warnings.iter().any(|m| m.contains("sub/b.bin")),
        "{warnings:?}"
    );
    assert!(warnings.iter().any(|m| m.contains("a.txt")), "{warnings:?}");
}

#[tokio::test]
async fn metering_reports_bytes_received_and_outcomes() {
    let h = Harness::start(Options {
        setup: Some(|root| write(&root.join("big.bin"), &common::pseudo_random(5_000_000, 3))),
        ..Options::default()
    })
    .await;
    let cookie = h.login().await;
    let mut events = h.ctx.events.subscribe();

    let dl = h
        .get_authed(&cookie, &h.api("file?path=share/big.bin&dl=1"))
        .await;
    assert_eq!(dl.body.len(), 5_000_000);
    let mut started = false;
    let (outcome, sent) = loop {
        match tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .expect("event")
            .unwrap()
        {
            Event::TransferStarted {
                kind,
                label,
                total,
                range_start,
                ..
            } => {
                assert_eq!(kind, TransferKind::File);
                assert_eq!(label, "big.bin");
                assert_eq!(total, Some(5_000_000));
                assert_eq!(range_start, 0);
                started = true;
            }
            Event::TransferFinished { outcome, sent, .. } => break (outcome, sent),
            _ => {}
        }
    };
    assert!(started);
    assert_eq!(outcome, TransferOutcome::Completed);
    assert_eq!(sent, 5_000_000, "bytes reported == bytes received");

    // ranges report their own length and start
    let part = h
        .get_authed_with(
            &cookie,
            &h.api("file?path=share/big.bin"),
            &[("Range", "bytes=1000-1999")],
        )
        .await;
    assert_eq!(part.status, 206);
    loop {
        match tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .unwrap()
            .unwrap()
        {
            Event::TransferStarted {
                range_start, total, ..
            } => {
                assert_eq!(range_start, 1000);
                assert_eq!(total, Some(1000));
            }
            Event::TransferFinished { sent, outcome, .. } => {
                assert_eq!((sent, outcome), (1000, TransferOutcome::Completed));
                break;
            }
            _ => {}
        }
    }
}

#[tokio::test]
async fn a_client_abort_is_reported_and_the_slot_is_freed() {
    let h = Harness::start(Options {
        setup: Some(|root| write(&root.join("big.bin"), &common::pseudo_random(40_000_000, 5))),
        ..Options::default()
    })
    .await;
    let cookie = h.login().await;
    let mut events = h.ctx.events.subscribe();
    let mut stream = TcpStream::connect(h.addr).await.unwrap();
    send(
        &mut stream,
        h.addr,
        "GET",
        &h.api("file?path=share/big.bin"),
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    let (head, _) = read_head(&mut stream).await;
    assert_eq!(head.status, 200);
    let mut buf = [0u8; 1024];
    stream.read_exact(&mut buf).await.unwrap();
    drop(stream); // abort mid-transfer

    loop {
        match tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("finish event")
            .unwrap()
        {
            Event::TransferFinished { outcome, sent, .. } => {
                assert_eq!(outcome, TransferOutcome::ClientAborted);
                assert!(sent < 40_000_000);
                break;
            }
            _ => {}
        }
    }
    assert!(h.ctx.meter.active().is_empty());
}

#[tokio::test]
async fn stopping_the_share_cancels_an_active_zip_within_a_second() {
    let h = Harness::start(Options {
        setup: Some(|root| {
            write(
                &root.join("big/big.bin"),
                &common::pseudo_random(60_000_000, 9),
            )
        }),
        ..Options::default()
    })
    .await;
    let cookie = h.login().await;
    let mut events = h.ctx.events.subscribe();
    let res = make_zip(&h, &cookie, &serde_json::json!({"paths": ["share/big"]})).await;
    let zip_id = res.json()["zip_id"].as_str().unwrap().to_string();

    let mut stream = TcpStream::connect(h.addr).await.unwrap();
    send(
        &mut stream,
        h.addr,
        "GET",
        &h.api(&format!("zip/{zip_id}")),
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    let (head, _) = read_head(&mut stream).await;
    assert_eq!(head.status, 200);
    let mut buf = [0u8; 4096];
    stream.read_exact(&mut buf).await.unwrap();

    let t = std::time::Instant::now();
    assert!(h.ctx.stop_share(&h.share_id));
    // an active client keeps reading, like a browser would
    let drain = tokio::spawn(async move {
        let mut buf = vec![0u8; 64 * 1024];
        while matches!(stream.read(&mut buf).await, Ok(n) if n > 0) {}
    });
    loop {
        match tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .expect("finish event")
            .unwrap()
        {
            Event::TransferFinished { outcome, .. } => {
                assert_eq!(outcome, TransferOutcome::Cancelled);
                break;
            }
            _ => {}
        }
    }
    assert!(
        t.elapsed() < Duration::from_secs(1),
        "took {:?}",
        t.elapsed()
    );
    drain.abort();
}

/// Reads SSE text from `stream` until `needle` shows up (or times out).
async fn read_sse_until(stream: &mut TcpStream, acc: &mut String, needle: &str, secs: u64) -> bool {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    let mut buf = [0u8; 8192];
    while !acc.contains(needle) {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() {
            return false;
        }
        match tokio::time::timeout(left, stream.read(&mut buf)).await {
            Ok(Ok(0)) | Err(_) => return false,
            Ok(Ok(n)) => acc.push_str(&String::from_utf8_lossy(&buf[..n])),
            Ok(Err(_)) => return false,
        }
    }
    true
}

async fn open_events(h: &Harness, cookie: &str) -> (TcpStream, String) {
    let mut stream = TcpStream::connect(h.addr).await.unwrap();
    send(
        &mut stream,
        h.addr,
        "GET",
        &h.api("events"),
        &[("Cookie", cookie), ("Accept", "text/event-stream")],
        None,
    )
    .await;
    let mut acc = String::new();
    assert!(
        read_sse_until(&mut stream, &mut acc, "event: ready", 5).await,
        "{acc}"
    );
    assert!(acc.starts_with("HTTP/1.1 200"), "{acc}");
    assert!(acc
        .to_lowercase()
        .contains("content-type: text/event-stream"));
    assert!(acc.contains("retry: 3000"), "{acc}");
    (stream, acc)
}

#[tokio::test]
async fn sse_is_session_scoped_has_heartbeats_and_announces_share_stop() {
    let h = Harness::start(Options {
        heartbeat: Some(Duration::from_millis(200)),
        setup: Some(|root| write(&root.join("big.bin"), &common::pseudo_random(8_000_000, 1))),
        ..Options::default()
    })
    .await;
    let alice = h.login().await;
    let bob = h.login().await;

    // unauthenticated → 404
    assert_eq!(h.get(&h.api("events"), &[]).await.status, 404);

    let (mut a_stream, mut a_acc) = open_events(&h, &alice).await;
    let (mut b_stream, mut b_acc) = open_events(&h, &bob).await;

    // heartbeat arrives (configured to 200 ms here)
    assert!(
        read_sse_until(&mut a_stream, &mut a_acc, "event: heartbeat", 5).await,
        "{a_acc}"
    );

    // Alice downloads; only Alice sees it
    let dl = h
        .get_authed(&alice, &h.api("file?path=share/big.bin&dl=1"))
        .await;
    assert_eq!(dl.body.len(), 8_000_000);
    assert!(
        read_sse_until(&mut a_stream, &mut a_acc, "event: transfer_finished", 5).await,
        "{a_acc}"
    );
    assert!(a_acc.contains("event: transfer_started"));
    assert!(a_acc.contains("\"label\":\"big.bin\""));
    assert!(a_acc.contains("\"outcome\":\"completed\""));
    assert!(a_acc.contains("\"sent\":8000000"));

    // give Bob's stream time to (not) receive anything
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(read_sse_until(&mut b_stream, &mut b_acc, "event: heartbeat", 5).await);
    assert!(
        !b_acc.contains("transfer_started") && !b_acc.contains("transfer_finished"),
        "Bob must not see Alice's transfer: {b_acc}"
    );

    // stopping the share tells both clients
    assert!(h.ctx.stop_share(&h.share_id));
    assert!(
        read_sse_until(&mut a_stream, &mut a_acc, "event: share_stopped", 5).await,
        "{a_acc}"
    );
    assert!(
        read_sse_until(&mut b_stream, &mut b_acc, "event: share_stopped", 5).await,
        "{b_acc}"
    );
}

#[tokio::test]
async fn sse_progress_events_flow_during_a_slow_download() {
    let h = Harness::start(Options {
        setup: Some(|root| write(&root.join("big.bin"), &common::pseudo_random(30_000_000, 2))),
        ..Options::default()
    })
    .await;
    let cookie = h.login().await;
    let (mut sse, mut acc) = open_events(&h, &cookie).await;

    // a client that reads slowly keeps the transfer open for several ticks
    let mut dl = TcpStream::connect(h.addr).await.unwrap();
    send(
        &mut dl,
        h.addr,
        "GET",
        &h.api("file?path=share/big.bin&dl=1"),
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    let (_, _) = read_head(&mut dl).await;
    let mut buf = vec![0u8; 256 * 1024];
    let mut total = 0usize;
    let start = std::time::Instant::now();
    while start.elapsed() < Duration::from_millis(1200) {
        let n = dl.read(&mut buf).await.unwrap();
        if n == 0 {
            break;
        }
        total += n;
        tokio::time::sleep(Duration::from_millis(60)).await;
    }
    assert!(total > 0);
    assert!(
        read_sse_until(&mut sse, &mut acc, "event: transfer_progress", 5).await,
        "{acc}"
    );
    assert!(acc.contains("\"rate_bps\""), "{acc}");
    drop(dl);
}

#[tokio::test]
async fn hash_matches_sha256_and_reports_progress() {
    let content = common::pseudo_random(12_000_000, 11);
    let h = Harness::start(Options {
        setup: Some(|root| {
            write(
                &root.join("hashme.bin"),
                &common::pseudo_random(12_000_000, 11),
            )
        }),
        ..Options::default()
    })
    .await;
    let cookie = h.login().await;
    let want: String = Sha256::digest(&content)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();

    let mut saw_ready = None;
    let mut saw_computing = false;
    for _ in 0..200 {
        let res = h
            .get_authed(&cookie, &h.api("hash?path=share/hashme.bin"))
            .await;
        match res.status {
            202 => {
                saw_computing = true;
                let j = res.json();
                assert_eq!(j["state"], "computing");
                let p = j["progress"].as_f64().unwrap();
                assert!((0.0..=1.0).contains(&p));
            }
            200 => {
                saw_ready = Some(res.json()["sha256"].as_str().unwrap().to_string());
                break;
            }
            s => panic!("unexpected status {s}: {}", res.text()),
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(saw_ready.as_deref(), Some(want.as_str()));
    let _ = saw_computing; // timing dependent; the first answer is usually 202

    // cached from now on, and shown in the manifest
    let again = h
        .get_authed(&cookie, &h.api("hash?path=share/hashme.bin"))
        .await;
    assert_eq!(again.status, 200);
    let m = h.get_authed(&cookie, &h.api("manifest?path=share")).await;
    let line = m
        .text()
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .find(|v| v["vpath"] == "share/hashme.bin")
        .unwrap();
    assert_eq!(line["sha256"], want.as_str());

    // folders, hidden files and unknown paths are 404
    for bad in ["share", "share/.env", "share/nope", "share/etc_link"] {
        let res = h
            .get_authed(&cookie, &h.api(&format!("hash?path={bad}")))
            .await;
        assert_eq!(res.status, 404, "{bad}");
    }
    assert_eq!(
        h.get(&h.api("hash?path=share/hashme.bin"), &[])
            .await
            .status,
        404
    );
}

#[tokio::test]
async fn manifest_is_ndjson_sorted_and_policy_clean() {
    let h = Harness::start(Options {
        setup: Some(fixture),
        ..Options::default()
    })
    .await;
    let cookie = h.login().await;
    let res = h
        .get_authed(&cookie, &h.api("manifest?path=share/tree"))
        .await;
    assert_eq!(res.status, 200);
    assert_eq!(res.header("content-type"), Some("application/x-ndjson"));
    let lines: Vec<serde_json::Value> = res
        .text()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let paths: Vec<&str> = lines.iter().map(|l| l["vpath"].as_str().unwrap()).collect();
    assert_eq!(
        paths,
        [
            "share/tree",
            "share/tree/Zeta.txt",
            "share/tree/a.txt",
            "share/tree/empty",
            "share/tree/emptydir",
            "share/tree/sub",
            "share/tree/sub/b.bin",
            "share/tree/sub/deeper",
            "share/tree/sub/deeper/c.txt",
        ]
    );
    let a = lines
        .iter()
        .find(|l| l["vpath"] == "share/tree/a.txt")
        .unwrap();
    assert_eq!(a["kind"], "file");
    assert_eq!(a["size"], 5);
    assert!(a["etag"].as_str().unwrap().starts_with('"'));
    assert!(a["mtime_ms"].as_i64().unwrap() > 0);
    assert!(a.get("sha256").is_none());
    let dir = &lines[0];
    assert_eq!(dir["kind"], "dir");
    assert!(dir.get("size").is_none() && dir.get("etag").is_none());

    // deterministic
    let again = h
        .get_authed(&cookie, &h.api("manifest?path=share/tree"))
        .await;
    assert_eq!(again.body, res.body);

    // whole share
    let all = h.get_authed(&cookie, &h.api("manifest")).await;
    let text = all.text();
    assert!(text.contains("\"vpath\":\"share/hello.txt\""));
    assert!(!text.contains(".env") && !text.contains("link.txt") && !text.contains("etc_link"));

    // errors
    assert_eq!(
        h.get_authed(&cookie, &h.api("manifest?path=share/.env"))
            .await
            .status,
        404
    );
    assert_eq!(
        h.get_authed(&cookie, &h.api("manifest?path=nope"))
            .await
            .status,
        404
    );
    assert_eq!(h.get(&h.api("manifest"), &[]).await.status, 404);
}

#[tokio::test]
async fn manifest_streams_the_first_lines_without_waiting_for_the_walk() {
    let h = Harness::start(Options {
        setup: Some(|root| {
            for d in 0..30 {
                for f in 0..1000 {
                    write(&root.join(format!("many/d{d:02}/f{f:04}.txt")), b"x");
                }
            }
        }),
        ..Options::default()
    })
    .await;
    let cookie = h.login().await;
    let mut stream = TcpStream::connect(h.addr).await.unwrap();
    send(
        &mut stream,
        h.addr,
        "GET",
        &h.api("manifest?path=share/many"),
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    let (head, rest) = read_head(&mut stream).await;
    assert_eq!(head.status, 200);
    // read only a little, then walk away: the server must not need to finish
    let mut raw = rest;
    let mut buf = [0u8; 2048];
    while !common::dechunk(&raw).contains(&b'\n') {
        let n = stream.read(&mut buf).await.unwrap();
        assert!(n > 0);
        raw.extend_from_slice(&buf[..n]);
    }
    let first = common::dechunk(&raw);
    let line = String::from_utf8_lossy(&first);
    let first_line: serde_json::Value = serde_json::from_str(line.lines().next().unwrap()).unwrap();
    assert_eq!(first_line["vpath"], "share/many");
    drop(stream);
    // server is still healthy and releases the walk thread
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(h.get("/healthz", &[]).await.status, 200);
}

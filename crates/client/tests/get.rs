//! End-to-end tests of the receiver engine against a real in-process sender.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::disallowed_methods,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::format_collect,
    clippy::semicolon_if_nothing_returned,
    clippy::duration_suboptimal_units,
    clippy::unnecessary_debug_formatting,
    missing_docs
)]

mod common;

use alchemydrop_client::{run, Event, GetError, GetOptions, Reporter, ShareUrl, Summary};
use common::{
    expected_hashes, leftover_parts, make_sparse, pseudo_random, sha256_hex, tree_hashes, write,
    Proxy, ProxyConfig, Server, ServerOptions,
};
use std::{
    collections::BTreeMap,
    fs,
    path::Path,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

type Hook = Box<dyn Fn(&Event) + Send + Sync>;

#[derive(Default)]
struct Rec {
    events: Mutex<Vec<Event>>,
    hook: Mutex<Option<Hook>>,
}

impl Rec {
    fn with_hook(hook: impl Fn(&Event) + Send + Sync + 'static) -> Arc<Self> {
        let r = Self::default();
        *r.hook.lock().unwrap() = Some(Box::new(hook));
        Arc::new(r)
    }
    fn events(&self) -> Vec<Event> {
        self.events.lock().unwrap().clone()
    }
    fn warnings(&self) -> Vec<String> {
        self.events()
            .into_iter()
            .filter_map(|e| match e {
                Event::Warning(m) => Some(m),
                _ => None,
            })
            .collect()
    }
    fn notices(&self) -> Vec<String> {
        self.events()
            .into_iter()
            .filter_map(|e| match e {
                Event::Notice(m) => Some(m),
                _ => None,
            })
            .collect()
    }
    fn resumed_bytes(&self) -> u64 {
        self.events()
            .iter()
            .map(|e| match e {
                Event::FileStarted { resumed_bytes, .. } => *resumed_bytes,
                _ => 0,
            })
            .sum()
    }
    fn resumed_bytes_of(&self, path: &str) -> u64 {
        self.events()
            .iter()
            .map(|e| match e {
                Event::FileStarted {
                    vpath,
                    resumed_bytes,
                    ..
                } if &**vpath == path => *resumed_bytes,
                _ => 0,
            })
            .sum()
    }
}

impl Reporter for Rec {
    fn event(&self, event: Event) {
        if let Some(h) = &*self.hook.lock().unwrap() {
            h(&event);
        }
        self.events.lock().unwrap().push(event);
    }
}

fn options(url: &str, out: &Path) -> GetOptions {
    let mut o = GetOptions::new(ShareUrl::parse(url).unwrap(), out.to_path_buf());
    // Small thresholds so a few MiB are enough to exercise segmentation.
    o.segment_min = 1024 * 1024;
    o.segments = 4;
    o.parallel = 8;
    o.hash_timeout = Duration::from_secs(120);
    o
}

async fn get(
    url: &str,
    out: &Path,
    tweak: impl FnOnce(&mut GetOptions),
) -> (Result<Summary, GetError>, Arc<Rec>) {
    let rec = Arc::new(Rec::default());
    let mut o = options(url, out);
    tweak(&mut o);
    let r = run(o, rec.clone(), CancellationToken::new()).await;
    (r, rec)
}

fn received(out: &Path) -> BTreeMap<String, String> {
    tree_hashes(out)
        .into_iter()
        .filter(|(k, _)| !k.starts_with(".alchemydrop/"))
        .collect()
}

#[tokio::test]
async fn downloads_a_fixture_tree_byte_exact_and_skips_it_the_second_time() {
    let s = Server::start(ServerOptions::default()).await;
    let out = tempfile::tempdir().unwrap();
    let expected = expected_hashes(&s.root);

    let (res, rec) = get(&s.url(), out.path(), |_| {}).await;
    let summary = res.unwrap();
    assert_eq!(summary.files_failed, 0, "{:?}", summary.failures);
    assert_eq!(summary.files_ok as usize, expected.len());
    assert_eq!(received(out.path()), expected, "byte-exact vs the source");
    assert!(leftover_parts(out.path()).is_empty());
    // Hidden entries and symlinks never arrive.
    assert!(!out.path().join("share/.secret").exists());
    assert!(!out.path().join("share/link.md").exists());
    assert!(!out.path().join("share/etc_link").exists());
    // The empty file and the unicode name exist.
    assert_eq!(
        fs::metadata(out.path().join("share/empty.bin"))
            .unwrap()
            .len(),
        0
    );
    assert!(out
        .path()
        .join("share/docs/\u{fc}n\u{ef}c\u{f8}d\u{e9} na\u{ef}ve (1).txt")
        .exists());
    // Plain http: the user is told it is unencrypted (but it is only advice).
    assert!(rec.notices().iter().any(|n| n.contains("unencrypted")));
    assert!(rec.warnings().is_empty(), "{:?}", rec.warnings());

    // Modification times come from the sender.
    let src = fs::metadata(s.root.join("big.bin"))
        .unwrap()
        .modified()
        .unwrap();
    let dst = fs::metadata(out.path().join("share/big.bin"))
        .unwrap()
        .modified()
        .unwrap();
    let delta = src.duration_since(dst).unwrap_or_else(|e| e.duration());
    assert!(delta < Duration::from_secs(2), "mtime differs by {delta:?}");

    // The state file lists everything as complete and holds no secret.
    let state_path = out.path().join(format!(".alchemydrop/{}.json", s.share_id));
    let state = fs::read_to_string(&state_path).unwrap();
    assert!(
        !state.contains(&s.token),
        "the token must never be written to disk"
    );
    let json: serde_json::Value = serde_json::from_str(&state).unwrap();
    assert!(json["files"]
        .as_object()
        .unwrap()
        .values()
        .all(|f| f["complete"] == true));

    // Second run: nothing to do.
    let (res, rec) = get(&s.url(), out.path(), |_| {}).await;
    let again = res.unwrap();
    assert_eq!(again.files_ok, 0);
    assert_eq!(again.files_skipped as usize, expected.len());
    assert_eq!(again.bytes, 0);
    assert!(rec
        .events()
        .iter()
        .all(|e| !matches!(e, Event::Bytes { .. })));
}

#[tokio::test]
async fn a_three_gib_sparse_file_is_byte_exact() {
    fn populate(root: &Path) {
        make_sparse(&root.join("huge.bin"), 3 * 1024 * 1024 * 1024);
        write(&root.join("note.txt"), b"small neighbour");
    }
    let s = Server::start(ServerOptions {
        populate: Some(populate),
        ..ServerOptions::default()
    })
    .await;
    let out = tempfile::tempdir().unwrap();
    let started = Instant::now();
    let (res, _) = get(&s.url(), out.path(), |o| {
        o.segment_min = 64 * 1024 * 1024; // the real default
    })
    .await;
    let summary = res.unwrap();
    assert_eq!(summary.files_failed, 0, "{:?}", summary.failures);
    let dst = out.path().join("share/huge.bin");
    assert_eq!(fs::metadata(&dst).unwrap().len(), 3 * 1024 * 1024 * 1024);
    assert_eq!(sha256_hex(&dst), sha256_hex(&s.root.join("huge.bin")));
    assert!(leftover_parts(out.path()).is_empty());
    println!("3 GiB sparse download + verify: {:?}", started.elapsed());
}

#[tokio::test]
async fn path_option_downloads_only_that_subtree() {
    let s = Server::start(ServerOptions::default()).await;
    let out = tempfile::tempdir().unwrap();
    let (res, _) = get(&s.url(), out.path(), |o| o.path = "share/docs".into()).await;
    res.unwrap();
    let got = received(out.path());
    assert!(!got.is_empty());
    assert!(
        got.keys().all(|k| k.starts_with("share/docs/")),
        "{:?}",
        got.keys()
    );
    let (res, _) = get(&s.url(), out.path(), |o| {
        o.path = "share/nothing-here".into()
    })
    .await;
    assert!(matches!(res, Err(GetError::Usage(_))), "{res:?}");
}

#[tokio::test]
async fn dry_run_writes_nothing() {
    let s = Server::start(ServerOptions::default()).await;
    let parent = tempfile::tempdir().unwrap();
    let out = parent.path().join("not-created");
    let (res, rec) = get(&s.url(), &out, |o| o.dry_run = true).await;
    let summary = res.unwrap();
    assert!(
        !out.exists(),
        "a dry run must not even create the output directory"
    );
    assert_eq!(
        summary.planned_files as usize,
        expected_hashes(&s.root).len()
    );
    assert!(summary.planned_bytes > 6 * 1024 * 1024);
    assert!(rec.events().iter().any(|e| matches!(
        e,
        Event::DryRun {
            action: "download",
            ..
        }
    )));
}

// ---------------------------------------------------------------------------
// TLS and pinning
// ---------------------------------------------------------------------------

#[tokio::test]
async fn https_with_the_right_pin_downloads() {
    let s = Server::start(ServerOptions {
        tls: true,
        ..ServerOptions::default()
    })
    .await;
    let out = tempfile::tempdir().unwrap();
    let (res, rec) = get(&s.url(), out.path(), |_| {}).await;
    let summary = res.unwrap();
    assert_eq!(summary.files_failed, 0, "{:?}", summary.failures);
    assert_eq!(received(out.path()), expected_hashes(&s.root));
    assert!(rec.notices().is_empty(), "no 'unencrypted' advice over TLS");
    assert!(rec.warnings().is_empty());
}

#[tokio::test]
async fn a_wrong_pin_is_exit_5_and_nothing_is_written() {
    let s = Server::start(ServerOptions {
        tls: true,
        ..ServerOptions::default()
    })
    .await;
    let out = tempfile::tempdir().unwrap();
    let wrong = "A".repeat(43);
    let (res, _) = get(&s.url_with_pin(&wrong), out.path(), |_| {}).await;
    let err = res.unwrap_err();
    assert!(matches!(err, GetError::PinMismatch), "{err:?}");
    assert_eq!(err.exit_code(), 5);
    assert!(
        err.to_string().contains("Certificate pin mismatch"),
        "{err}"
    );
    assert_eq!(fs::read_dir(out.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn a_server_with_another_identity_is_rejected() {
    // Man in the middle: the link pins A's key but the connection reaches B.
    let a = Server::start(ServerOptions {
        tls: true,
        ..ServerOptions::default()
    })
    .await;
    let b = Server::start(ServerOptions {
        tls: true,
        ..ServerOptions::default()
    })
    .await;
    let out = tempfile::tempdir().unwrap();
    let url = format!(
        "https://{}/s/{}#k={}&fp={}",
        b.addr,
        b.share_id,
        b.token,
        a.pin.as_ref().unwrap()
    );
    let (res, _) = get(&url, out.path(), |_| {}).await;
    assert!(matches!(res, Err(GetError::PinMismatch)), "{res:?}");
}

#[tokio::test]
async fn https_without_a_pin_is_refused_unless_insecure() {
    let s = Server::start(ServerOptions {
        tls: true,
        ..ServerOptions::default()
    })
    .await;
    let out = tempfile::tempdir().unwrap();
    let (res, _) = get(&s.url_without_pin(), out.path(), |_| {}).await;
    let err = res.unwrap_err();
    assert!(matches!(err, GetError::Usage(_)), "{err:?}");
    assert_eq!(err.exit_code(), 2);
    assert!(err.to_string().contains("fingerprint"), "{err}");
    assert!(err.to_string().contains("--insecure-accept-any-cert"));

    let (res, rec) = get(&s.url_without_pin(), out.path(), |o| {
        o.insecure_accept_any_cert = true;
    })
    .await;
    let summary = res.unwrap();
    assert_eq!(summary.files_failed, 0);
    assert_eq!(received(out.path()), expected_hashes(&s.root));
    let warnings = rec.warnings();
    assert!(
        warnings.iter().any(|w| w.contains("NOT authenticated")),
        "a loud warning is required: {warnings:?}"
    );
}

// ---------------------------------------------------------------------------
// Authentication
// ---------------------------------------------------------------------------

#[tokio::test]
async fn password_flow() {
    let s = Server::start(ServerOptions {
        password: Some("hunter2"),
        ..ServerOptions::default()
    })
    .await;
    let out = tempfile::tempdir().unwrap();

    let (res, _) = get(&s.url(), out.path(), |_| {}).await;
    let err = res.unwrap_err();
    assert!(matches!(err, GetError::PasswordRequired), "{err:?}");
    assert_eq!(err.exit_code(), 6);

    let (res, _) = get(&s.url(), out.path(), |o| {
        o.password = Some(alchemydrop_core::redact::Redacted::new("wrong".into()));
    })
    .await;
    let err = res.unwrap_err();
    assert!(matches!(err, GetError::Auth(_)), "{err:?}");
    assert_eq!(err.exit_code(), 6);

    let (res, _) = get(&s.url(), out.path(), |o| {
        o.password = Some(alchemydrop_core::redact::Redacted::new("hunter2".into()));
    })
    .await;
    assert_eq!(res.unwrap().files_failed, 0);
    assert_eq!(received(out.path()), expected_hashes(&s.root));
}

#[tokio::test]
async fn a_wrong_token_or_stopped_share_is_exit_6() {
    let s = Server::start(ServerOptions::default()).await;
    let out = tempfile::tempdir().unwrap();
    let bad = format!(
        "http://{}/s/{}#k=AAAAAAAAAAAAAAAAAAAAAA",
        s.addr, s.share_id
    );
    let (res, _) = get(&bad, out.path(), |_| {}).await;
    let err = res.unwrap_err();
    assert!(matches!(err, GetError::Auth(_)), "{err:?}");
    assert_eq!(err.exit_code(), 6);
    let bad = format!("http://{}/s/nosuchid#k={}", s.addr, s.token);
    let (res, _) = get(&bad, out.path(), |_| {}).await;
    assert_eq!(res.unwrap_err().exit_code(), 6);
}

// ---------------------------------------------------------------------------
// Resume
// ---------------------------------------------------------------------------

fn big_file_share(root: &Path) {
    write(
        &root.join("big.bin"),
        &pseudo_random(24 * 1024 * 1024 + 5, 99),
    );
    write(&root.join("small.txt"), b"small");
}

/// Cancels the run once `threshold` bytes have been written.
fn cancel_after(threshold: u64, cancel: CancellationToken) -> Arc<Rec> {
    let seen = AtomicU64::new(0);
    Rec::with_hook(move |e| {
        if let Event::Bytes { delta, .. } = e {
            if seen.fetch_add(*delta, Ordering::SeqCst) + delta >= threshold {
                cancel.cancel();
            }
        }
    })
}

#[tokio::test]
async fn an_interrupted_run_resumes_where_it_stopped() {
    let s = Server::start(ServerOptions {
        populate: Some(big_file_share),
        ..ServerOptions::default()
    })
    .await;
    let out = tempfile::tempdir().unwrap();

    let cancel = CancellationToken::new();
    let rec = cancel_after(8 * 1024 * 1024, cancel.clone());
    let first = run(options(&s.url(), out.path()), rec, cancel).await;
    assert!(matches!(first, Err(GetError::Interrupted)), "{first:?}");

    // The resume state survived and records durable progress; the part file is kept.
    let state_path = out.path().join(format!(".alchemydrop/{}.json", s.share_id));
    let state: serde_json::Value = serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();
    let big = &state["files"]["share/big.bin"];
    let written: u64 = big["segments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["written"].as_u64().unwrap())
        .sum();
    assert!(written > 0, "durable progress must be recorded: {big}");
    assert!(!out.path().join("share/big.bin").exists());
    assert!(out.path().join("share/big.bin.alchemydrop-part").exists());

    let (res, rec) = get(&s.url(), out.path(), |_| {}).await;
    let summary = res.unwrap();
    assert_eq!(summary.files_failed, 0, "{:?}", summary.failures);
    assert!(
        rec.resumed_bytes() > 0,
        "the second run must resume, not restart"
    );
    assert!(
        summary.bytes < 24 * 1024 * 1024,
        "only the missing part is fetched, not {} bytes",
        summary.bytes
    );
    assert_eq!(received(out.path()), expected_hashes(&s.root));
    assert!(leftover_parts(out.path()).is_empty());
}

#[tokio::test]
async fn survives_random_connection_drops() {
    let s = Server::start(ServerOptions::default()).await;
    let proxy = Proxy::start(
        s.addr,
        ProxyConfig {
            drop_after: Some((120 * 1024, 1500 * 1024)),
            seed: 1234,
            ..ProxyConfig::default()
        },
    )
    .await;
    let out = tempfile::tempdir().unwrap();
    let (res, _) = get(&s.url_at(proxy.addr), out.path(), |_| {}).await;
    let summary = res.unwrap();
    assert_eq!(summary.files_failed, 0, "{:?}", summary.failures);
    assert!(
        proxy.drops.load(Ordering::Relaxed) > 0,
        "the proxy must actually have cut connections"
    );
    assert_eq!(received(out.path()), expected_hashes(&s.root));
    assert!(leftover_parts(out.path()).is_empty());
}

// ---------------------------------------------------------------------------
// Corruption in transit
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_flipped_byte_is_caught_by_the_sha256_check_and_fetched_again() {
    let s = Server::start(ServerOptions {
        populate: Some(big_file_share),
        ..ServerOptions::default()
    })
    .await;
    // One byte of one response is flipped, once; the second download is clean.
    let proxy = Proxy::start(
        s.addr,
        ProxyConfig {
            corrupt_at: Some(3 * 1024 * 1024),
            ..ProxyConfig::default()
        },
    )
    .await;
    let out = tempfile::tempdir().unwrap();
    let (res, rec) = get(&s.url_at(proxy.addr), out.path(), |_| {}).await;
    let summary = res.unwrap();
    assert_eq!(summary.files_failed, 0, "{:?}", summary.failures);
    assert!(
        rec.warnings()
            .iter()
            .any(|w| w.contains("SHA-256 mismatch")),
        "{:?}",
        rec.warnings()
    );
    assert_eq!(received(out.path()), expected_hashes(&s.root));
    assert!(leftover_parts(out.path()).is_empty());
}

#[tokio::test]
async fn persistent_corruption_fails_the_file_and_leaves_no_bad_file_behind() {
    let s = Server::start(ServerOptions {
        populate: Some(big_file_share),
        ..ServerOptions::default()
    })
    .await;
    let proxy = Proxy::start(
        s.addr,
        ProxyConfig {
            corrupt_at: Some(3 * 1024 * 1024),
            corrupt_always: true,
            ..ProxyConfig::default()
        },
    )
    .await;
    let out = tempfile::tempdir().unwrap();
    let (res, _) = get(&s.url_at(proxy.addr), out.path(), |_| {}).await;
    let summary = res.unwrap();
    assert_eq!(summary.files_failed, 1, "{:?}", summary.failures);
    assert!(summary.failures[0].error.contains("SHA-256 mismatch"));
    assert!(!out.path().join("share/big.bin").exists());
    assert!(leftover_parts(out.path()).is_empty());
    assert_eq!(
        sha256_hex(&out.path().join("share/small.txt")),
        sha256_hex(&s.root.join("small.txt")),
        "other files are unaffected"
    );
}

// ---------------------------------------------------------------------------
// The source changes
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_file_changed_between_runs_is_fetched_again_in_full() {
    let s = Server::start(ServerOptions {
        populate: Some(big_file_share),
        ..ServerOptions::default()
    })
    .await;
    let out = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let rec = cancel_after(8 * 1024 * 1024, cancel.clone());
    assert!(matches!(
        run(options(&s.url(), out.path()), rec, cancel).await,
        Err(GetError::Interrupted)
    ));

    // The sender replaces the file (same size, different bytes and mtime).
    std::thread::sleep(Duration::from_millis(20));
    write(
        &s.root.join("big.bin"),
        &pseudo_random(24 * 1024 * 1024 + 5, 7777),
    );

    let (res, rec) = get(&s.url(), out.path(), |_| {}).await;
    assert_eq!(res.unwrap().files_failed, 0);
    assert_eq!(
        rec.resumed_bytes_of("share/big.bin"),
        0,
        "stale partial data must not be reused"
    );
    assert_eq!(received(out.path()), expected_hashes(&s.root));
    assert_eq!(
        sha256_hex(&out.path().join("share/big.bin")),
        sha256_hex(&s.root.join("big.bin")),
        "the result matches the NEW content"
    );
}

#[tokio::test]
async fn a_file_changed_during_the_run_restarts_via_if_range() {
    let s = Server::start(ServerOptions {
        populate: Some(big_file_share),
        ..ServerOptions::default()
    })
    .await;
    let out = tempfile::tempdir().unwrap();
    let root = s.root.clone();
    let changed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = Arc::clone(&changed);
    // After the manifest was read (so the ETag is stale) but before the first
    // byte is requested, the sender rewrites the file.
    let rec = Rec::with_hook(move |e| {
        if let Event::FileStarted { vpath, .. } = e {
            if &**vpath == "share/big.bin" && !flag.swap(true, Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(20));
                write(
                    &root.join("big.bin"),
                    &pseudo_random(24 * 1024 * 1024 + 5, 4242),
                );
            }
        }
    });
    let summary = run(
        options(&s.url(), out.path()),
        rec.clone(),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(changed.load(Ordering::SeqCst));
    assert_eq!(summary.files_failed, 0, "{:?}", summary.failures);
    assert!(
        rec.warnings()
            .iter()
            .any(|w| w.contains("changed on the sender")),
        "{:?}",
        rec.warnings()
    );
    assert_eq!(
        sha256_hex(&out.path().join("share/big.bin")),
        sha256_hex(&s.root.join("big.bin")),
        "the result matches the NEW content"
    );
    assert!(leftover_parts(out.path()).is_empty());
}

// ---------------------------------------------------------------------------
// Local safety
// ---------------------------------------------------------------------------

#[cfg(unix)]
#[tokio::test]
async fn a_symlink_in_the_output_directory_is_never_followed() {
    let s = Server::start(ServerOptions::default()).await;
    let out = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path(), out.path().join("share")).unwrap();
    let (res, _) = get(&s.url(), out.path(), |o| o.verify = false).await;
    let summary = res.unwrap();
    assert!(
        summary.files_failed > 0,
        "every file under the link must fail"
    );
    assert_eq!(
        fs::read_dir(outside.path()).unwrap().count(),
        0,
        "nothing escaped"
    );
}

#[tokio::test]
async fn foreign_files_are_not_overwritten_without_the_flag() {
    let s = Server::start(ServerOptions::default()).await;
    let out = tempfile::tempdir().unwrap();
    write(
        &out.path().join("share/docs/readme.md"),
        b"MINE, not the sender's",
    );
    let (res, _) = get(&s.url(), out.path(), |_| {}).await;
    let summary = res.unwrap();
    assert_eq!(summary.files_failed, 1, "{:?}", summary.failures);
    assert!(summary.failures[0].error.contains("--overwrite"));
    assert_eq!(
        fs::read(out.path().join("share/docs/readme.md")).unwrap(),
        b"MINE, not the sender's"
    );
    // Everything else arrived.
    assert_eq!(
        summary.files_ok as usize,
        expected_hashes(&s.root).len() - 1
    );

    let (res, _) = get(&s.url(), out.path(), |o| o.overwrite = true).await;
    assert_eq!(res.unwrap().files_failed, 0);
    assert_eq!(received(out.path()), expected_hashes(&s.root));
}

// ---------------------------------------------------------------------------
// Concurrency
// ---------------------------------------------------------------------------

#[tokio::test]
async fn parallel_segments_beat_a_single_stream_on_a_slow_link() {
    fn populate(root: &Path) {
        write(&root.join("blob.bin"), &pseudo_random(12 * 1024 * 1024, 5));
    }
    let s = Server::start(ServerOptions {
        populate: Some(populate),
        ..ServerOptions::default()
    })
    .await;
    // Each connection is capped at 6 MiB/s, like one congested TCP stream.
    let proxy = Proxy::start(
        s.addr,
        ProxyConfig {
            rate_bps: Some(6 * 1024 * 1024),
            ..ProxyConfig::default()
        },
    )
    .await;

    let slow_out = tempfile::tempdir().unwrap();
    let t = Instant::now();
    let (res, _) = get(&s.url_at(proxy.addr), slow_out.path(), |o| {
        o.parallel = 1;
        o.segments = 1;
    })
    .await;
    res.unwrap();
    let single = t.elapsed();

    let fast_out = tempfile::tempdir().unwrap();
    let t = Instant::now();
    let (res, _) = get(&s.url_at(proxy.addr), fast_out.path(), |o| {
        o.parallel = 8;
        o.segments = 4;
    })
    .await;
    res.unwrap();
    let parallel = t.elapsed();

    assert_eq!(received(slow_out.path()), received(fast_out.path()));
    println!("single stream {single:?}, 8 connections x 4 segments {parallel:?}");
    assert!(
        single.as_secs_f64() >= parallel.as_secs_f64() * 1.3,
        "expected at least 1.3x: single {single:?} vs parallel {parallel:?}"
    );
}

// ---------------------------------------------------------------------------
// Windows only (M9). Written on macOS and cross-compiled, never run there.
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[tokio::test]
async fn a_junction_in_the_output_directory_is_never_followed() {
    let s = Server::start(ServerOptions::default()).await;
    let out = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    // `mklink /J` needs neither admin rights nor Developer Mode.
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(out.path().join("share"))
        .arg(outside.path())
        .output()
        .unwrap();
    assert!(made.status.success(), "mklink /J failed");
    let (res, _) = get(&s.url(), out.path(), |o| o.verify = false).await;
    let summary = res.unwrap();
    assert!(
        summary.files_failed > 0,
        "every file under the junction must fail"
    );
    assert_eq!(
        fs::read_dir(outside.path()).unwrap().count(),
        0,
        "nothing escaped through the junction"
    );
}

#[cfg(windows)]
#[tokio::test]
async fn output_paths_longer_than_260_characters_work() {
    use alchemydrop_core::platform::winrules::verbatim_path;
    let s = Server::start(ServerOptions::default()).await;
    let tmp = tempfile::tempdir().unwrap();
    let mut out = tmp.path().to_path_buf();
    for _ in 0..8 {
        out.push("d".repeat(40));
    }
    assert!(out.as_os_str().len() > 320);
    let out = std::path::PathBuf::from(verbatim_path(&out.display().to_string()));
    let expected = expected_hashes(&s.root);
    let (res, _) = get(&s.url(), &out, |_| {}).await;
    let summary = res.unwrap();
    assert_eq!(summary.files_failed, 0, "{:?}", summary.failures);
    assert_eq!(received(&out), expected, "byte-exact below a long path");
}

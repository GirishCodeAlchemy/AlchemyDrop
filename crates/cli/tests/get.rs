//! `alchemydrop get`, `cert` and `share --tls` as real processes.
//!
//! Senders are either the in-process test server (so a fault-injecting proxy
//! can sit in front of it) or a real `alchemydrop share` child process.
#![cfg(feature = "tls")]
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
    dead_code,
    missing_docs
)]

#[path = "../../client/tests/common/mod.rs"]
mod common;

use common::{
    expected_hashes, leftover_parts, pseudo_random, tree_hashes, write, Proxy, ProxyConfig, Server,
    ServerOptions,
};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    time::{Duration, Instant},
};

fn exe() -> PathBuf {
    assert_cmd::cargo::cargo_bin("alchemydrop")
}

fn get_cmd(url: &str, out: &Path, extra: &[&str]) -> Command {
    let mut c = Command::new(exe());
    c.args(["get", url, "-o"])
        .arg(out)
        .args(["--segment-min", "1MiB"])
        .args(extra);
    c
}

fn run(mut c: Command) -> Output {
    c.stdin(Stdio::null());
    c.output().unwrap()
}

fn code(o: &Output) -> i32 {
    o.status.code().unwrap_or(-1)
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).to_string()
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).to_string()
}

fn received(out: &Path) -> BTreeMap<String, String> {
    tree_hashes(out)
        .into_iter()
        .filter(|(k, _)| !k.starts_with(".alchemydrop/"))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn get_over_http_prints_json_events_and_a_summary() {
    let s = Server::start(ServerOptions::default()).await;
    let out = tempfile::tempdir().unwrap();
    let o = run(get_cmd(&s.url(), out.path(), &["--json", "--quiet"]));
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let events: Vec<serde_json::Value> = stdout(&o)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("not JSON ({e}): {l}")))
        .collect();
    let kinds: Vec<&str> = events
        .iter()
        .map(|e| e["event"].as_str().unwrap())
        .collect();
    assert!(kinds.contains(&"file_started") && kinds.contains(&"file_done"));
    let summary = events.last().unwrap();
    assert_eq!(summary["event"], "summary");
    let expected = expected_hashes(&s.root);
    assert_eq!(
        summary["files_ok"].as_u64().unwrap() as usize,
        expected.len()
    );
    assert_eq!(summary["files_failed"], 0);
    assert_eq!(received(out.path()), expected);
    // Output never contains the token.
    assert!(!stdout(&o).contains(&s.token) && !stderr(&o).contains(&s.token));
}

#[tokio::test(flavor = "multi_thread")]
async fn human_output_warns_about_http_and_ends_with_a_summary() {
    let s = Server::start(ServerOptions::default()).await;
    let out = tempfile::tempdir().unwrap();
    let o = run(get_cmd(&s.url(), out.path(), &[]));
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert!(stderr(&o).contains("unencrypted"), "{}", stderr(&o));
    assert!(stdout(&o).contains("Done:"), "{}", stdout(&o));
    // `--quiet` drops the advice.
    let out2 = tempfile::tempdir().unwrap();
    let o = run(get_cmd(&s.url(), out2.path(), &["--quiet"]));
    assert_eq!(code(&o), 0);
    assert!(!stderr(&o).contains("unencrypted"), "{}", stderr(&o));
}

#[tokio::test(flavor = "multi_thread")]
async fn pinning_exit_codes() {
    let s = Server::start(ServerOptions {
        tls: true,
        ..ServerOptions::default()
    })
    .await;

    let out = tempfile::tempdir().unwrap();
    let o = run(get_cmd(&s.url(), out.path(), &["--quiet"]));
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert_eq!(received(out.path()), expected_hashes(&s.root));

    // Wrong pin → 5 with the documented message, nothing written.
    let out = tempfile::tempdir().unwrap();
    let o = run(get_cmd(&s.url_with_pin(&"A".repeat(43)), out.path(), &[]));
    assert_eq!(code(&o), 5, "{}", stderr(&o));
    assert!(
        stderr(&o).contains("Certificate pin mismatch: possible interception, or the sender rotated its certificate."),
        "{}",
        stderr(&o)
    );
    assert_eq!(fs::read_dir(out.path()).unwrap().count(), 0);

    // No pin → usage error (2) unless --insecure-accept-any-cert (loud warning).
    let out = tempfile::tempdir().unwrap();
    let o = run(get_cmd(&s.url_without_pin(), out.path(), &[]));
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    assert!(stderr(&o).contains("fingerprint"));
    let o = run(get_cmd(
        &s.url_without_pin(),
        out.path(),
        &["--insecure-accept-any-cert"],
    ));
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert!(stderr(&o).contains("NOT authenticated"), "{}", stderr(&o));
    assert_eq!(received(out.path()), expected_hashes(&s.root));
}

#[tokio::test(flavor = "multi_thread")]
async fn auth_failures_exit_6_and_the_password_comes_from_stdin() {
    let s = Server::start(ServerOptions {
        password: Some("hunter2"),
        ..ServerOptions::default()
    })
    .await;
    let out = tempfile::tempdir().unwrap();

    // No password available (stdin is not a terminal): exit 6, tells how to fix it.
    let o = run(get_cmd(&s.url(), out.path(), &["--quiet"]));
    assert_eq!(code(&o), 6, "{}", stderr(&o));
    assert!(stderr(&o).contains("--password"), "{}", stderr(&o));

    let with_password = |pw: &str| {
        let mut c = get_cmd(&s.url(), out.path(), &["--quiet", "--password"]);
        c.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = c.spawn().unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(format!("{pw}\n").as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };
    let o = with_password("nope");
    assert_eq!(code(&o), 6, "{}", stderr(&o));
    assert!(stderr(&o).contains("wrong password"), "{}", stderr(&o));
    let o = with_password("hunter2");
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert_eq!(received(out.path()), expected_hashes(&s.root));

    // A link with the wrong token.
    let bad = format!(
        "http://{}/s/{}#k=AAAAAAAAAAAAAAAAAAAAAA",
        s.addr, s.share_id
    );
    let o = run(get_cmd(&bad, out.path(), &["--quiet"]));
    assert_eq!(code(&o), 6);
}

#[tokio::test(flavor = "multi_thread")]
async fn usage_errors_exit_2() {
    let out = tempfile::tempdir().unwrap();
    for (url, extra, expect) in [
        ("not a url", vec![], "valid share link"),
        ("http://127.0.0.1:1/s/abc", vec![], "#k="),
        (
            "http://127.0.0.1:1/s/abc#k=x",
            vec!["--segment-min", "lots"],
            "--segment-min",
        ),
        (
            "http://127.0.0.1:1/s/abc#k=x",
            vec!["--parallel", "0"],
            "at least 1",
        ),
    ] {
        let o = run(get_cmd(url, out.path(), &extra));
        assert_eq!(code(&o), 2, "{url} {extra:?}: {}", stderr(&o));
        assert!(stderr(&o).contains(expect), "{url}: {}", stderr(&o));
        assert!(!stderr(&o).contains("k=x"), "the token must not be echoed");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn some_files_failing_exits_7_with_the_rest_downloaded() {
    let s = Server::start(ServerOptions::default()).await;
    let out = tempfile::tempdir().unwrap();
    write(&out.path().join("share/docs/readme.md"), b"mine");
    let o = run(get_cmd(&s.url(), out.path(), &["--quiet"]));
    assert_eq!(code(&o), 7, "{}", stderr(&o));
    assert!(stderr(&o).contains("--overwrite"), "{}", stderr(&o));
    assert!(
        out.path().join("share/big.bin").exists(),
        "other files still arrive"
    );
    // --overwrite fixes it.
    let o = run(get_cmd(&s.url(), out.path(), &["--quiet", "--overwrite"]));
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert_eq!(received(out.path()), expected_hashes(&s.root));
}

#[tokio::test(flavor = "multi_thread")]
async fn dry_run_lists_without_writing() {
    let s = Server::start(ServerOptions::default()).await;
    let parent = tempfile::tempdir().unwrap();
    let out = parent.path().join("nope");
    let o = run(get_cmd(&s.url(), &out, &["--dry-run", "--quiet"]));
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert!(stdout(&o).contains("Dry run"), "{}", stdout(&o));
    assert!(stdout(&o).contains("share/big.bin"));
    assert!(!out.exists());
}

// ---------------------------------------------------------------------------
// kill -9 and resume
// ---------------------------------------------------------------------------

fn big_share(root: &Path) {
    write(
        &root.join("big.bin"),
        &pseudo_random(64 * 1024 * 1024 + 321, 2024),
    );
    write(
        &root.join("mid/second.bin"),
        &pseudo_random(9 * 1024 * 1024 + 7, 5),
    );
    for i in 0..20 {
        write(
            &root.join(format!("many/f{i:02}.txt")),
            format!("file {i}\n").repeat(100).as_bytes(),
        );
    }
}

/// Bytes the state file says are safely on disk for `vpath`, if it parses.
fn durable_bytes(out: &Path, share_id: &str, vpath: &str) -> Option<u64> {
    let text = fs::read_to_string(out.join(format!(".alchemydrop/{share_id}.json"))).ok()?;
    let json: serde_json::Value = serde_json::from_str(&text)
        .unwrap_or_else(|e| panic!("the state file must never be torn or corrupt ({e}): {text}"));
    let file = json["files"].get(vpath)?;
    Some(
        file["segments"]
            .as_array()?
            .iter()
            .map(|g| {
                if g["done"] == true {
                    g["end"].as_u64().unwrap() - g["start"].as_u64().unwrap() + 1
                } else {
                    g["written"].as_u64().unwrap()
                }
            })
            .sum(),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn kill_9_mid_download_then_rerun_completes_byte_exact() {
    let s = Server::start(ServerOptions {
        populate: Some(big_share),
        ..ServerOptions::default()
    })
    .await;
    // Every connection is slow (1 MiB/s) and gets cut at a random point.
    let proxy = Proxy::start(
        s.addr,
        ProxyConfig {
            rate_bps: Some(1024 * 1024),
            drop_after: Some((2 * 1024 * 1024, 20 * 1024 * 1024)),
            seed: 99,
            ..ProxyConfig::default()
        },
    )
    .await;
    let out = tempfile::tempdir().unwrap();
    let url = s.url_at(proxy.addr);
    let mut best_progress = 0;

    // Three runs, each ended by SIGKILL once some bytes are known to be durable.
    for round in 0..3 {
        let mut child: Child = get_cmd(&url, out.path(), &["--quiet", "--parallel", "2"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        let target = best_progress + 2 * 1024 * 1024;
        loop {
            if let Some(n) = durable_bytes(out.path(), &s.share_id, "share/big.bin") {
                if n >= target {
                    break;
                }
            }
            if let Some(status) = child.try_wait().unwrap() {
                panic!("round {round}: the client ended early ({status}) before the kill");
            }
            assert!(
                Instant::now() < deadline,
                "round {round}: no durable progress"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        child.kill().unwrap(); // SIGKILL: no cleanup handlers run
        child.wait().unwrap();
        best_progress = durable_bytes(out.path(), &s.share_id, "share/big.bin").unwrap_or(0);
        assert!(best_progress >= target, "round {round}");
        assert!(
            out.path().join("share/big.bin.alchemydrop-part").exists(),
            "the partial file survives the kill"
        );
    }

    // Final run (still through the lossy proxy, not killed): resumes and finishes.
    let o = run(get_cmd(
        &url,
        out.path(),
        &["--json", "--quiet", "--parallel", "8"],
    ));
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let events: Vec<serde_json::Value> = stdout(&o)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let resumed: u64 = events
        .iter()
        .filter(|e| e["event"] == "file_started" && e["path"] == "share/big.bin")
        .map(|e| e["resumed_bytes"].as_u64().unwrap())
        .sum();
    assert!(
        resumed > 0,
        "the last run must resume, not start over: {events:?}"
    );
    assert_eq!(
        received(out.path()),
        expected_hashes(&s.root),
        "byte-exact after 3 kill -9"
    );
    assert!(
        leftover_parts(out.path()).is_empty(),
        "no .alchemydrop-part left after success"
    );
    assert!(proxy.drops.load(std::sync::atomic::Ordering::Relaxed) > 0);
}

// ---------------------------------------------------------------------------
// `share --tls` and `cert`
// ---------------------------------------------------------------------------

struct Sender {
    child: Child,
    url: String,
    banner: Vec<String>,
}

impl Drop for Sender {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start_sender(share_dir: &Path, config_dir: &Path, extra: &[&str]) -> Sender {
    let mut child = Command::new(exe())
        .env("ALCHEMYDROP_CONFIG_DIR", config_dir)
        .args(["share"])
        .arg(share_dir)
        .args([
            "--bind",
            "127.0.0.1",
            "--port",
            "0",
            "--admin-port",
            "0",
            "--no-tui",
        ])
        .args(extra)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut banner = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).unwrap();
        assert!(
            n > 0 && Instant::now() < deadline,
            "sender not ready: {banner:?}"
        );
        let done = line.contains("Press Ctrl+C");
        banner.push(line.trim_end().to_string());
        if done {
            break;
        }
    }
    std::thread::spawn(move || {
        let mut sink = String::new();
        while reader.read_line(&mut sink).is_ok_and(|n| n > 0) {
            sink.clear();
        }
    });
    let url = banner
        .iter()
        .find_map(|l| l.trim_start().strip_prefix("URL:"))
        .unwrap()
        .trim()
        .to_string();
    Sender { child, url, banner }
}

fn fixture_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("fixture");
    common::make_tree(&root);
    dir
}

fn fp_of(url: &str) -> String {
    url.split("&fp=").nth(1).unwrap().to_string()
}

#[test]
fn share_tls_serves_https_and_get_pins_it_end_to_end() {
    let share = fixture_dir();
    let config = tempfile::tempdir().unwrap();
    let sender = start_sender(&share.path().join("fixture"), config.path(), &["--tls"]);

    assert!(sender.url.starts_with("https://"), "{}", sender.url);
    assert!(
        sender.url.contains("#k=") && sender.url.contains("&fp="),
        "{}",
        sender.url
    );
    let banner = sender.banner.join("\n");
    assert!(banner.contains("HTTPS (TLS 1.3"), "{banner}");
    assert!(banner.contains("Fingerprint:"), "{banner}");
    assert!(banner.contains("How receivers verify this"), "{banner}");
    assert!(!banner.contains("unencrypted"));

    let out = tempfile::tempdir().unwrap();
    let o = run(get_cmd(&sender.url, out.path(), &["--quiet"]));
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let got = received(out.path());
    assert!(got.contains_key("fixture/big.bin") && got.contains_key("fixture/docs/readme.md"));
    assert!(!got.keys().any(|k| k.contains(".secret")));

    // The identity is on disk with private permissions.
    let identity = config.path().join("identity");
    assert!(identity.join("key.pem").exists() && identity.join("cert.pem").exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: PathBuf| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(identity.clone()), 0o700);
        assert_eq!(mode(identity.join("key.pem")), 0o600);
        assert_eq!(mode(identity.join("cert.pem")), 0o600);
    }
}

#[test]
fn cert_show_and_rotate_and_old_links_stop_pinning() {
    let share = fixture_dir();
    let config = tempfile::tempdir().unwrap();
    let cert = |args: &[&str]| {
        let mut c = Command::new(exe());
        c.env("ALCHEMYDROP_CONFIG_DIR", config.path())
            .arg("cert")
            .args(args);
        run(c)
    };

    let o = cert(&["show"]);
    assert_eq!(code(&o), 0);
    assert!(
        stdout(&o).contains("No device certificate yet"),
        "{}",
        stdout(&o)
    );

    // First `share --tls` creates the identity; `cert show` matches the link's pin.
    let first = start_sender(&share.path().join("fixture"), config.path(), &["--tls"]);
    let old_pin = fp_of(&first.url);
    let o = cert(&["show"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let shown = stdout(&o);
    assert!(
        shown.contains(&old_pin),
        "`cert show` prints the SPKI pin of the link:\n{shown}"
    );
    assert!(shown.contains("short:"), "{shown}");
    let full: &str = shown
        .lines()
        .find(|l| l.trim().matches(':').count() == 31)
        .expect("a colon-separated SHA-256")
        .trim();
    let banner = first.banner.join("\n");
    assert!(
        banner.contains(full),
        "the sender screen and `cert show` agree:\n{banner}\n{shown}"
    );
    drop(first);

    // rotate needs confirmation; a script must pass --yes.
    let o = cert(&["rotate"]);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    assert!(stderr(&o).contains("--yes"));
    let o = cert(&["rotate", "--yes"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert!(
        stdout(&o).contains("pin mismatch") || stdout(&o).contains("fingerprint"),
        "{}",
        stdout(&o)
    );
    assert!(!stdout(&o).contains(&old_pin), "the pin changed");

    // A new sender (new identity). An old link's pin is now wrong → exit 5.
    let second = start_sender(&share.path().join("fixture"), config.path(), &["--tls"]);
    let new_pin = fp_of(&second.url);
    assert_ne!(new_pin, old_pin, "rotate must change the key");
    let stale = second.url.replace(&new_pin, &old_pin);
    let out = tempfile::tempdir().unwrap();
    let o = run(get_cmd(&stale, out.path(), &["--quiet"]));
    assert_eq!(code(&o), 5, "{}", stderr(&o));
    let o = run(get_cmd(&second.url, out.path(), &["--quiet"]));
    assert_eq!(code(&o), 0, "{}", stderr(&o));
}

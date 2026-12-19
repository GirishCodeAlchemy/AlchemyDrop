//! End-to-end tests of the `alchemydrop` binary.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]

use assert_cmd::Command;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    process::{Child, Command as StdCommand, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

fn bin() -> Command {
    Command::cargo_bin("alchemydrop").unwrap()
}

#[test]
fn help_lists_every_command() {
    let out = bin()
        .arg("--help")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let text = String::from_utf8(out).unwrap();
    for cmd in ["share", "ui", "get", "doctor", "cert", "config"] {
        assert!(text.contains(cmd), "--help is missing `{cmd}`");
    }
    assert!(text.contains("Exit codes"));
}

#[test]
fn ui_and_browser_are_mutually_exclusive() {
    bin()
        .args(["share", ".", "--ui", "--browser"])
        .assert()
        .code(2);
}

#[test]
fn unimplemented_commands_exit_2_with_milestone() {
    for (args, expect) in [
        (vec!["get", "http://x/s/a#k=b"], "planned in M6"),
        (vec!["doctor"], "planned in M7"),
        (vec!["cert", "show"], "planned in M6"),
        (vec!["config", "get", "port"], "planned in M7"),
        (vec!["share", ".", "--tls"], "planned in M6"),
        (vec!["share", ".", "--hash"], "planned in M3"),
    ] {
        let assert = bin().args(&args).assert().code(2);
        let err = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
        assert!(err.contains("is not available yet"), "{args:?}: {err}");
        assert!(err.contains(expect), "{args:?}: {err}");
    }
}

#[test]
fn nonexistent_path_exits_1() {
    let assert = bin()
        .args([
            "share",
            "/definitely/not/here",
            "--bind",
            "127.0.0.1",
            "--port",
            "0",
        ])
        .assert()
        .code(1);
    let err = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    assert!(err.contains("path does not exist"), "{err}");
}

#[test]
fn explicit_busy_port_exits_4() {
    let busy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = busy.local_addr().unwrap().port();
    bin()
        .args([
            "share",
            ".",
            "--bind",
            "127.0.0.1",
            "--port",
            &port.to_string(),
        ])
        .assert()
        .code(4);
}

struct Sharing {
    child: Child,
    /// The banner.
    lines: Vec<String>,
    /// Everything printed after the banner (the plain log).
    log: Arc<Mutex<Vec<String>>>,
}

impl Sharing {
    /// Waits until a log line contains `needle` and returns it.
    fn wait_for_log(&self, needle: &str, within: Duration) -> String {
        let deadline = Instant::now() + within;
        loop {
            if let Some(line) = self.log.lock().unwrap().iter().find(|l| l.contains(needle)) {
                return line.clone();
            }
            assert!(
                Instant::now() < deadline,
                "no log line with `{needle}`: {:?}",
                self.log.lock().unwrap()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Sharing {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn spawn_share(extra: &[&str]) -> Sharing {
    let exe = assert_cmd::cargo::cargo_bin("alchemydrop");
    let mut child = StdCommand::new(exe)
        .args([
            "share",
            ".",
            "--bind",
            "127.0.0.1",
            "--port",
            "0",
            "--admin-port",
            "0",
        ])
        .args(extra)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut lines = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).unwrap();
        assert!(
            n > 0 && Instant::now() < deadline,
            "server never became ready: {lines:?}"
        );
        let done = line.contains("Press Ctrl+C");
        lines.push(line.trim_end().to_string());
        if done {
            break;
        }
    }
    // Keep draining stdout so the child never blocks on a full pipe.
    let log = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&log);
    std::thread::spawn(move || {
        let mut line = String::new();
        while reader.read_line(&mut line).is_ok_and(|n| n > 0) {
            sink.lock().unwrap().push(line.trim_end().to_string());
            line.clear();
        }
    });
    Sharing { child, lines, log }
}

fn field<'a>(lines: &'a [String], label: &str) -> &'a str {
    lines
        .iter()
        .find_map(|l| l.trim_start().strip_prefix(label))
        .unwrap_or_else(|| panic!("no `{label}` line in {lines:?}"))
        .trim()
}

fn http_get(authority: &str, path: &str) -> (u16, String) {
    let mut s = TcpStream::connect(authority).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    write!(
        s,
        "GET {path} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut raw = String::new();
    s.read_to_string(&mut raw).unwrap();
    let status = raw.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, raw)
}

fn split_url(url: &str) -> (&str, &str, &str) {
    // http://AUTHORITY/s/ID#k=TOKEN
    let rest = url.strip_prefix("http://").unwrap();
    let (authority, path) = rest.split_once('/').unwrap();
    let (path, frag) = path.split_once("#k=").unwrap();
    (authority, path, frag)
}

fn http_post_json(authority: &str, path: &str, body: &str) -> (u16, String) {
    let mut s = TcpStream::connect(authority).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    // One write, so a server that answers early never sees the body after closing.
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: {authority}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    s.write_all(request.as_bytes()).unwrap();
    let mut raw = String::new();
    s.read_to_string(&mut raw).unwrap();
    let status = raw.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, raw)
}

#[test]
fn share_serves_healthz_and_a_real_share_on_the_printed_url() {
    let sharing = spawn_share(&[]);
    let url = field(&sharing.lines, "URL:");
    let (authority, path, token) = split_url(url);
    assert!(path.starts_with("s/"), "{path}");
    assert_eq!(token.len(), 22, "128-bit base64url token: {token}");
    let (status, body) = http_get(authority, "/healthz");
    assert_eq!(status, 200);
    assert!(body.contains("\"status\":\"ok\""));
    let (status, page) = http_get(authority, &format!("/{path}"));
    assert_eq!(status, 200);
    assert!(page
        .to_ascii_lowercase()
        .contains("content-security-policy"));
    // the token opens a session; the share id alone does not
    let id = path.strip_prefix("s/").unwrap();
    let (status, raw) = http_post_json(
        authority,
        &format!("/api/s/{id}/session"),
        &format!("{{\"token\":\"{token}\"}}"),
    );
    assert_eq!(status, 204, "{raw}");
    assert!(raw.to_ascii_lowercase().contains("set-cookie: ad_sid_"));
    let (status, _) = http_post_json(
        authority,
        &format!("/api/s/{id}/session"),
        "{\"token\":\"nope\"}",
    );
    assert_eq!(status, 404);
}

#[test]
fn expire_flag_stops_the_share() {
    let sharing = spawn_share(&["--expire", "2s"]);
    assert!(field(&sharing.lines, "Expires:").contains("2s"));
    let (authority, path, token) = split_url(field(&sharing.lines, "URL:"));
    let id = path.strip_prefix("s/").unwrap();
    let body = format!("{{\"token\":\"{token}\"}}");
    let (status, _) = http_post_json(authority, &format!("/api/s/{id}/session"), &body);
    assert_eq!(status, 204);
    std::thread::sleep(Duration::from_millis(2500));
    let (status, _) = http_post_json(authority, &format!("/api/s/{id}/session"), &body);
    assert_eq!(status, 404, "expired share must look like an unknown share");
}

#[test]
fn bad_expire_exits_2() {
    for bad in ["soon", "0m", "1.5h"] {
        let assert = bin()
            .args([
                "share",
                ".",
                "--bind",
                "127.0.0.1",
                "--port",
                "0",
                "--expire",
                bad,
            ])
            .assert()
            .code(2);
        let err = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
        assert!(err.contains("--expire"), "{err}");
    }
}

#[test]
fn password_is_read_from_piped_stdin_and_required_by_the_share() {
    let exe = assert_cmd::cargo::cargo_bin("alchemydrop");
    let mut child = StdCommand::new(exe)
        .args([
            "share",
            ".",
            "--bind",
            "127.0.0.1",
            "--port",
            "0",
            "--password",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"correct horse\n")
        .unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut lines = Vec::new();
    loop {
        let mut line = String::new();
        assert!(reader.read_line(&mut line).unwrap() > 0, "{lines:?}");
        let done = line.contains("Press Ctrl+C");
        lines.push(line.trim_end().to_string());
        if done {
            break;
        }
    }
    assert!(field(&lines, "Password:").contains("required"));
    let (authority, path, token) = split_url(field(&lines, "URL:"));
    let id = path.strip_prefix("s/").unwrap();
    let url = format!("/api/s/{id}/session");
    let (status, raw) = http_post_json(authority, &url, &format!("{{\"token\":\"{token}\"}}"));
    assert_eq!(status, 401);
    assert!(raw.contains("password_required"), "{raw}");
    let (status, _) = http_post_json(
        authority,
        &url,
        &format!("{{\"token\":\"{token}\",\"password\":\"wrong\"}}"),
    );
    assert_eq!(status, 401);
    let (status, _) = http_post_json(
        authority,
        &url,
        &format!("{{\"token\":\"{token}\",\"password\":\"correct horse\"}}"),
    );
    assert_eq!(status, 204);
    // the banner must not echo the password
    assert!(!lines.iter().any(|l| l.contains("correct horse")));
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn sharing_a_hidden_path_is_refused() {
    let dir = std::env::temp_dir().join(format!("ad-cli-hidden-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let hidden = dir.join(".secret");
    std::fs::write(&hidden, b"x").unwrap();
    let assert = bin()
        .args([
            "share",
            hidden.to_str().unwrap(),
            "--bind",
            "127.0.0.1",
            "--port",
            "0",
        ])
        .assert()
        .code(1);
    let err = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    assert!(err.contains("hidden"), "{err}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn browser_mode_dashboard_is_loopback_only() {
    // BROWSER=true makes `webbrowser` a no-op on Linux; on macOS the open call
    // may launch a browser, so tests only run the dashboard check headlessly.
    if cfg!(target_os = "macos") && std::env::var_os("ALCHEMYDROP_TEST_OPEN_BROWSER").is_none() {
        eprintln!("skipping on macOS to avoid launching a browser");
        return;
    }
    let sharing = spawn_share(&["--browser"]);
    let dash = field(&sharing.lines, "Dashboard:");
    let url = dash.split_whitespace().next().unwrap();
    let authority = url
        .strip_prefix("http://")
        .unwrap()
        .split('/')
        .next()
        .unwrap();
    assert!(authority.starts_with("127.0.0.1:"), "{authority}");
    let (status, _) = http_get(authority, "/admin");
    assert_eq!(status, 200);
}

#[test]
fn plain_log_tells_the_story_without_secrets() {
    let sharing = spawn_share(&["--expire", "2s", "--max-downloads", "3"]);
    assert!(field(&sharing.lines, "Limit:").contains('3'));
    let (authority, path, token) = split_url(field(&sharing.lines, "URL:"));
    let id = path.strip_prefix("s/").unwrap();
    let (status, _) = http_post_json(
        authority,
        &format!("/api/s/{id}/session"),
        &format!("{{\"token\":\"{token}\"}}"),
    );
    assert_eq!(status, 204);
    let line = sharing.wait_for_log("receiver connected", Duration::from_secs(5));
    assert!(line.contains("127.0.0.1"), "{line}");
    sharing.wait_for_log("share ended: expired", Duration::from_secs(8));
    let log = sharing.log.lock().unwrap().join("\n");
    assert!(!log.contains(token), "the link secret must not be logged");
}

#[test]
fn access_log_file_is_private_and_holds_json_lines() {
    let dir = std::env::temp_dir().join(format!("ad-cli-access-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("access.jsonl");
    let sharing = spawn_share(&["--access-log", file.to_str().unwrap()]);
    let (authority, path, token) = split_url(field(&sharing.lines, "URL:"));
    let id = path.strip_prefix("s/").unwrap();
    let (status, _) = http_post_json(
        authority,
        &format!("/api/s/{id}/session"),
        &format!("{{\"token\":\"{token}\"}}"),
    );
    assert_eq!(status, 204);
    let deadline = Instant::now() + Duration::from_secs(5);
    let text = loop {
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        if text.contains("session_opened") || Instant::now() > deadline {
            break text;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(text.contains("session_opened"), "{text:?}");
    assert!(
        !text.contains(token),
        "the access log never holds the link secret"
    );
    for line in text.lines() {
        assert!(line.starts_with('{') && line.ends_with('}'), "{line}");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    drop(sharing);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn zero_download_limit_is_a_usage_error() {
    bin()
        .args(["share", ".", "--max-downloads", "0"])
        .assert()
        .code(2);
}

/// A running `alchemydrop` with both output streams captured.
struct Spawned {
    child: Child,
    stdout: Arc<Mutex<Vec<String>>>,
    stderr: Arc<Mutex<Vec<String>>>,
}

impl Drop for Spawned {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Spawned {
    fn wait_for(lines: &Arc<Mutex<Vec<String>>>, needle: &str, within: Duration) -> String {
        let deadline = Instant::now() + within;
        loop {
            if let Some(line) = lines.lock().unwrap().iter().find(|l| l.contains(needle)) {
                return line.clone();
            }
            assert!(
                Instant::now() < deadline,
                "no line with `{needle}` in {:?}",
                lines.lock().unwrap()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Sends SIGINT (Ctrl+C) and returns the exit code and how long it took.
    #[cfg(unix)]
    fn interrupt(&mut self) -> (Option<i32>, Duration) {
        let started = Instant::now();
        let status = StdCommand::new("kill")
            .args(["-INT", &self.child.id().to_string()])
            .status()
            .unwrap();
        assert!(status.success());
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(exit) = self.child.try_wait().unwrap() {
                return (exit.code(), started.elapsed());
            }
            assert!(Instant::now() < deadline, "did not exit after Ctrl+C");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn spawn_capturing(args: &[&str], envs: &[(&str, &str)]) -> Spawned {
    let exe = assert_cmd::cargo::cargo_bin("alchemydrop");
    let mut child = StdCommand::new(exe)
        .args(args)
        .envs(envs.iter().copied())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let capture = |stream: Box<dyn Read + Send>| {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&lines);
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            while reader.read_line(&mut line).is_ok_and(|n| n > 0) {
                sink.lock().unwrap().push(line.trim_end().to_string());
                line.clear();
            }
        });
        lines
    };
    let stdout = capture(Box::new(child.stdout.take().unwrap()));
    let stderr = capture(Box::new(child.stderr.take().unwrap()));
    Spawned {
        child,
        stdout,
        stderr,
    }
}

/// The loopback authority in `Open this address in your browser: http://127.0.0.1:PORT/admin#t=…`.
fn dashboard_authority(line: &str) -> String {
    let url = line
        .split_whitespace()
        .find(|w| w.starts_with("http://"))
        .unwrap_or_else(|| panic!("no dashboard address in `{line}`"));
    url.strip_prefix("http://")
        .unwrap()
        .split('/')
        .next()
        .unwrap()
        .to_string()
}

#[cfg(unix)]
#[test]
fn ui_without_a_window_falls_back_to_the_dashboard_and_stays_healthy() {
    // ALCHEMYDROP_NO_WINDOW makes window creation "unavailable", exactly like a
    // Linux box without DISPLAY or a headless machine.
    let mut p = spawn_capturing(
        &[
            "share",
            ".",
            "--ui",
            "--bind",
            "127.0.0.1",
            "--port",
            "0",
            "--admin-port",
            "0",
        ],
        &[
            ("ALCHEMYDROP_NO_WINDOW", "1"),
            ("ALCHEMYDROP_NO_BROWSER", "1"),
        ],
    );
    let note = Spawned::wait_for(&p.stderr, "--ui unavailable", Duration::from_secs(20));
    assert!(note.ends_with("falling back to --browser"), "{note}");

    // The terminal path took over: the banner, the share URL and the dashboard.
    Spawned::wait_for(&p.stdout, "Press Ctrl+C", Duration::from_secs(10));
    let url_line = Spawned::wait_for(&p.stdout, "URL:", Duration::from_secs(5));
    let url = url_line.trim_start().strip_prefix("URL:").unwrap().trim();
    let (authority, _, _) = split_url(url);
    assert_eq!(http_get(authority, "/healthz").0, 200);
    let dash = Spawned::wait_for(&p.stdout, "Open this address", Duration::from_secs(5));
    let admin = dashboard_authority(&dash);
    assert!(admin.starts_with("127.0.0.1:"), "{admin}");
    assert_eq!(http_get(&admin, "/admin").0, 200);

    // Still running, and Ctrl+C ends it cleanly.
    assert!(p.child.try_wait().unwrap().is_none());
    let (code, took) = p.interrupt();
    assert_eq!(code, Some(0));
    assert!(took < Duration::from_secs(5), "{took:?}");
}

#[cfg(unix)]
#[test]
fn ui_command_without_paths_also_falls_back() {
    let mut p = spawn_capturing(
        &[
            "ui",
            "--bind",
            "127.0.0.1",
            "--port",
            "0",
            "--admin-port",
            "0",
        ],
        &[
            ("ALCHEMYDROP_NO_WINDOW", "1"),
            ("ALCHEMYDROP_NO_BROWSER", "1"),
        ],
    );
    Spawned::wait_for(&p.stderr, "--ui unavailable", Duration::from_secs(20));
    let dash = Spawned::wait_for(&p.stdout, "Open this address", Duration::from_secs(10));
    let admin = dashboard_authority(&dash);
    assert_eq!(http_get(&admin, "/admin").0, 200);
    let (code, _) = p.interrupt();
    assert_eq!(code, Some(0));
}

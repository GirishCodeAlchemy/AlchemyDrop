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
#[cfg_attr(not(unix), allow(dead_code))] // only the Unix-only tests below spawn the binary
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
    #[cfg_attr(not(unix), allow(dead_code))]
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

#[cfg_attr(not(unix), allow(dead_code))] // only the Unix-only tests below spawn the binary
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
#[cfg_attr(not(unix), allow(dead_code))] // only the Unix-only tests below spawn the binary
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

/// Linux: no `xdg-open` (empty PATH) or no graphical session must never crash or
/// hang `--browser`; the dashboard address is printed instead.
#[cfg(target_os = "linux")]
#[test]
fn browser_mode_without_a_launcher_prints_the_dashboard_address() {
    for (label, envs) in [
        (
            "display set but no xdg-open on PATH",
            [("PATH", ""), ("DISPLAY", ":99"), ("BROWSER", "")],
        ),
        (
            "no graphical session",
            [("PATH", ""), ("DISPLAY", ""), ("WAYLAND_DISPLAY", "")],
        ),
    ] {
        let mut p = spawn_capturing(
            &[
                "share",
                ".",
                "--browser",
                "--bind",
                "127.0.0.1",
                "--port",
                "0",
                "--admin-port",
                "0",
            ],
            &envs,
        );
        let line = Spawned::wait_for(&p.stdout, "Open this address", Duration::from_secs(20));
        let admin = dashboard_authority(&line);
        assert!(admin.starts_with("127.0.0.1:"), "{label}: {line}");
        assert_eq!(http_get(&admin, "/admin").0, 200, "{label}");
        let (code, _) = p.interrupt();
        assert_eq!(code, Some(0), "{label}");
    }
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

fn bin_in(config_dir: &std::path::Path) -> Command {
    let mut c = bin();
    c.env("ALCHEMYDROP_CONFIG_DIR", config_dir);
    c
}

#[test]
fn version_names_the_build() {
    let out = bin()
        .arg("--version")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let text = String::from_utf8(out).unwrap();
    // alchemydrop <version> (<git short hash>, <build date>, features: gui,tls)
    let re_ok = text.starts_with(&format!("alchemydrop {} (", env!("CARGO_PKG_VERSION")))
        && text.contains(", features: ")
        && text.trim_end().ends_with(')');
    assert!(re_ok, "{text}");
    let inner = text
        .split_once('(')
        .unwrap()
        .1
        .trim_end()
        .trim_end_matches(')');
    let parts: Vec<&str> = inner.split(", ").collect();
    assert_eq!(parts.len(), 3, "{text}");
    assert!(
        parts[0] == "unknown" || parts[0].chars().all(|c| c.is_ascii_hexdigit()),
        "git hash: {text}"
    );
    let date: Vec<&str> = parts[1].split('-').collect();
    assert!(date.len() == 3 && date[0].len() == 4, "date: {text}");
    assert!(parts[2].starts_with("features: "), "{text}");
}

#[test]
fn doctor_json_is_valid_and_the_exit_code_matches_it() {
    let dir = tempfile::tempdir().unwrap();
    let assert = bin_in(dir.path()).args(["doctor", "--json"]).assert();
    let out = assert.get_output().clone();
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["schema"], 1);
    let checks = report["checks"].as_array().unwrap();
    // Nine checks everywhere; Linux adds `webkitgtk` (and `wsl` when running under WSL).
    let has = |id: &str| checks.iter().any(|c| c["id"] == id);
    let linux_extra = if cfg!(target_os = "linux") {
        assert!(has("webkitgtk"));
        1 + usize::from(has("wsl"))
    } else {
        assert!(!has("webkitgtk") && !has("wsl"));
        0
    };
    assert_eq!(checks.len(), 9 + linux_extra);
    let any_fail = checks.iter().any(|c| c["status"] == "fail");
    assert_eq!(report["ok"], !any_fail);
    assert_eq!(out.status.code(), Some(i32::from(any_fail)));
    // version check agrees with --version
    let versions = checks.iter().find(|c| c["id"] == "versions").unwrap();
    assert!(versions["summary"]
        .as_str()
        .unwrap()
        .contains(env!("CARGO_PKG_VERSION")));
    // nothing but JSON on stdout
    assert!(out.stderr.is_empty() || !String::from_utf8_lossy(&out.stderr).contains("error:"));
}

#[test]
fn doctor_text_report_is_readable_and_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let out = bin_in(dir.path())
        .arg("doctor")
        .assert()
        .get_output()
        .clone();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("AlchemyDrop doctor"), "{text}");
    assert!(text.contains("Network interfaces"), "{text}");
    assert!(text.contains("Versions"), "{text}");
    // doctor must not even create the config directory's files
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn doctor_reports_a_broken_config_as_a_failure_with_exit_1() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("config.toml"), "colour = \"blue\"\n").unwrap();
    let assert = bin_in(dir.path())
        .args(["doctor", "--json"])
        .assert()
        .code(1);
    let report: serde_json::Value = serde_json::from_slice(&assert.get_output().stdout).unwrap();
    assert_eq!(report["ok"], false);
    let config = report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "config")
        .unwrap();
    assert_eq!(config["status"], "fail");
    assert!(config["summary"].as_str().unwrap().contains("colour"));
}

#[test]
fn doctor_disk_measures_a_real_file() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("big.bin");
    std::fs::write(&file, vec![3u8; 5_000_000]).unwrap();
    let out = bin_in(dir.path())
        .args(["doctor", "--json", "--disk"])
        .arg(&file)
        .assert()
        .get_output()
        .clone();
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let disk = report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "disk_read")
        .unwrap();
    assert!(disk["summary"].as_str().unwrap().contains("MB/s"), "{disk}");
    // 5 MB ends long before the 64 MiB reliability threshold
    assert_eq!(disk["status"], "warn");
}

#[test]
fn config_set_get_list_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| -> (i32, String) {
        let out = bin_in(dir.path()).args(args).assert().get_output().clone();
        (
            out.status.code().unwrap(),
            String::from_utf8(out.stdout).unwrap(),
        )
    };
    assert_eq!(run(&["config", "get", "port"]), (0, "(not set)\n".into()));
    assert_eq!(run(&["config", "set", "port", "48123"]).0, 0);
    assert_eq!(run(&["config", "get", "port"]), (0, "48123\n".into()));
    assert_eq!(run(&["config", "set", "tls", "true"]).0, 0);
    let (code, list) = run(&["config", "list"]);
    assert_eq!(code, 0);
    assert!(list.contains("config.toml"), "{list}");
    assert!(list.contains("48123"), "{list}");
    assert!(dir.path().join("config.toml").exists());
    // invalid input is a usage error and leaves the file alone
    assert_eq!(run(&["config", "set", "port", "99999"]).0, 2);
    assert_eq!(run(&["config", "set", "nonsense", "1"]).0, 2);
    assert_eq!(run(&["config", "set", "expire", "soon"]).0, 2);
    assert_eq!(run(&["config", "get", "port"]), (0, "48123\n".into()));
    // clearing
    assert_eq!(run(&["config", "set", "port", "none"]).0, 0);
    assert_eq!(run(&["config", "get", "port"]), (0, "(not set)\n".into()));
}

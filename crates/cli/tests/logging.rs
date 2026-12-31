//! Logging audit (AGENTS.md §2.5): a complete session at the most verbose log
//! level (`-vvv`) over HTTPS with a password, the admin dashboard API and
//! `alchemydrop get`, as real processes. Nothing secret may appear in any log:
//! share token, password, session ids, admin token and cookie, the link's
//! fingerprint fragment, or private-key material.
#![cfg(feature = "tls")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::disallowed_methods,
    clippy::too_many_lines,
    missing_docs
)]

use std::{
    fmt::Write as _,
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const PASSWORD: &str = "correct-horse-battery-staple-77";

fn exe() -> PathBuf {
    assert_cmd::cargo::cargo_bin("alchemydrop")
}

/// Sender process with stdout lines and the full stderr log captured.
struct Sender {
    child: Child,
    stdout: Arc<Mutex<Vec<String>>>,
    stderr: Arc<Mutex<Vec<u8>>>,
}

impl Sender {
    fn wait_for_line(&self, needle: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(l) = self
                .stdout
                .lock()
                .unwrap()
                .iter()
                .find(|l| l.contains(needle))
            {
                return l.clone();
            }
            assert!(Instant::now() < deadline, "no line with {needle:?}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Stops the process politely (SIGTERM) and returns everything it logged.
    fn finish(mut self) -> String {
        let _ = Command::new("kill")
            .args(["-TERM", &self.child.id().to_string()])
            .status();
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.child.try_wait().unwrap().is_none() {
            if Instant::now() > deadline {
                let _ = self.child.kill();
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.wait();
        std::thread::sleep(Duration::from_millis(200));
        String::from_utf8_lossy(&self.stderr.lock().unwrap()).into_owned()
    }
}

fn spawn_sender(share: &std::path::Path, config: &std::path::Path) -> Sender {
    let mut child = Command::new(exe())
        .env("ALCHEMYDROP_CONFIG_DIR", config)
        .env("ALCHEMYDROP_NO_BROWSER", "1")
        .args(["-vvv", "share"])
        .arg(share)
        .args([
            "--tls",
            "--browser",
            "--password",
            "--no-tui",
            "--bind",
            "127.0.0.1",
            "--port",
            "0",
            "--admin-port",
            "0",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    writeln!(stdin, "{PASSWORD}").unwrap();
    drop(stdin);

    let stdout = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&stdout);
    let reader = BufReader::new(child.stdout.take().unwrap());
    std::thread::spawn(move || {
        for line in reader.lines().map_while(Result::ok) {
            sink.lock().unwrap().push(line);
        }
    });
    let stderr = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&stderr);
    let mut err = child.stderr.take().unwrap();
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        while let Ok(n) = err.read(&mut buf) {
            if n == 0 {
                break;
            }
            sink.lock().unwrap().extend_from_slice(&buf[..n]);
        }
    });
    Sender {
        child,
        stdout,
        stderr,
    }
}

/// One HTTP/1.1 request over plain TCP (the admin listener is loopback HTTP).
fn http(
    authority: &str,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> (u16, String, String) {
    let mut stream = TcpStream::connect(authority).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n");
    for (k, v) in headers {
        let _ = write!(req, "{k}: {v}\r\n");
    }
    let _ = write!(req, "Content-Length: {}\r\n\r\n{body}", body.len());
    stream.write_all(req.as_bytes()).unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).unwrap();
    let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, head.to_string(), body.to_string())
}

#[test]
fn a_full_tls_password_admin_and_get_session_leaks_no_secret_into_any_log() {
    let work = tempfile::tempdir().unwrap();
    let share = work.path().join("share");
    fs::create_dir_all(share.join("docs")).unwrap();
    fs::write(share.join("hello.txt"), b"hello over tls").unwrap();
    fs::write(share.join("docs/readme.md"), b"# readme").unwrap();
    let config = work.path().join("config");

    let sender = spawn_sender(&share, &config);
    let url_line = sender.wait_for_line("URL:");
    let url = url_line.split_once("URL:").unwrap().1.trim().to_string();
    let (_, fragment) = url.split_once('#').unwrap();
    let token = fragment
        .split('&')
        .find_map(|p| p.strip_prefix("k="))
        .unwrap()
        .to_string();
    let pin = fragment
        .split('&')
        .find_map(|p| p.strip_prefix("fp="))
        .unwrap()
        .to_string();
    assert!(url.starts_with("https://"), "{url}");

    // --- admin dashboard API (loopback): token -> cookie -> status ---------
    let login = sender.wait_for_line("#t=");
    let admin_url = login.split("http://").nth(1).unwrap().trim();
    let (authority, rest) = admin_url.split_once('/').unwrap();
    let admin_token = rest.split("#t=").nth(1).unwrap().trim().to_string();
    let origin = format!("http://{authority}");
    let csrf = [("Origin", origin.as_str()), ("X-AlchemyDrop-Admin", "1")];
    let (status, head, _) = http(
        authority,
        "POST",
        "/admin/api/session",
        &[csrf[0], csrf[1], ("Content-Type", "application/json")],
        &format!(r#"{{"token":"{admin_token}"}}"#),
    );
    assert_eq!(status, 204, "{head}");
    let admin_cookie = head
        .lines()
        .find_map(|l| {
            l.to_ascii_lowercase()
                .starts_with("set-cookie:")
                .then(|| l.to_string())
        })
        .unwrap()
        .split_once(':')
        .unwrap()
        .1
        .split(';')
        .next()
        .unwrap()
        .trim()
        .to_string();
    let admin_cookie_value = admin_cookie.split_once('=').unwrap().1.to_string();
    // a request with a wrong admin token must not be logged either
    let _ = http(
        authority,
        "POST",
        "/admin/api/session",
        &[csrf[0], csrf[1], ("Content-Type", "application/json")],
        r#"{"token":"wrong-admin-token-zzz"}"#,
    );

    // --- a receiver: `alchemydrop get -vvv` with the password --------------
    let out = work.path().join("received");
    let mut get = Command::new(exe())
        .args(["-vvv", "get"])
        .arg(&url)
        .arg("-o")
        .arg(&out)
        .args(["--password", "--quiet"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(get.stdin.take().unwrap(), "{PASSWORD}").unwrap();
    let got = get.wait_with_output().unwrap();
    assert_eq!(
        got.status.code(),
        Some(0),
        "get failed: {}",
        String::from_utf8_lossy(&got.stderr)
    );
    assert_eq!(
        fs::read(out.join("share/hello.txt")).unwrap(),
        b"hello over tls"
    );
    let get_logs = format!(
        "{}\n{}",
        String::from_utf8_lossy(&got.stdout),
        String::from_utf8_lossy(&got.stderr)
    );

    // --- what the sender knows about the receiver's session ----------------
    let (status, _, body) = http(
        authority,
        "GET",
        "/admin/api/shares",
        &[("Cookie", admin_cookie.as_str())],
        "",
    );
    assert_eq!(status, 200, "{body}");
    let shares: serde_json::Value = serde_json::from_str(&body).unwrap();
    let share_id = shares[0]["id"].as_str().unwrap().to_string();
    let (status, _, body) = http(
        authority,
        "GET",
        &format!("/admin/api/shares/{share_id}"),
        &[("Cookie", admin_cookie.as_str())],
        "",
    );
    assert_eq!(status, 200, "{body}");
    let status_json: serde_json::Value = serde_json::from_str(&body).unwrap();
    let session_ids: Vec<String> = status_json["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap().to_string())
        .collect();
    assert!(
        !session_ids.is_empty(),
        "get should have an open session: {body}"
    );

    let sender_logs = sender.finish();

    // The identity's private key, as stored on disk.
    let key_pem = fs::read_to_string(config.join("identity/key.pem")).unwrap();
    let key_body: Vec<&str> = key_pem
        .lines()
        .filter(|l| !l.starts_with("-----"))
        .collect();
    assert!(!key_body.is_empty());

    // The captures are not empty: the audit proves something.
    assert!(
        sender_logs.matches("request").count() > 5,
        "the sender log should hold request lines at -vvv; got {} bytes",
        sender_logs.len()
    );

    let mut secrets: Vec<(&str, String)> = vec![
        ("share token", token),
        ("share password", PASSWORD.to_string()),
        ("admin token", admin_token),
        ("admin cookie", admin_cookie_value),
        ("wrong admin token", "wrong-admin-token-zzz".to_string()),
        ("link fingerprint (fp=)", pin),
        ("URL fragment", fragment.to_string()),
        ("private key header", "PRIVATE KEY".to_string()),
    ];
    for id in session_ids {
        secrets.push(("receiver session id", id));
    }
    for line in key_body {
        secrets.push(("private key body", line.to_string()));
    }
    for (what, secret) in &secrets {
        assert!(
            !sender_logs.contains(secret.as_str()),
            "{what} ({secret:?}) leaked into the sender's -vvv log"
        );
        assert!(
            !get_logs.contains(secret.as_str()),
            "{what} ({secret:?}) leaked into `get -vvv` output"
        );
    }
}

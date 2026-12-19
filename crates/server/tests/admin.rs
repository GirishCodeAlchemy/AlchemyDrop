//! The admin API and the sender controls end to end: a real receiver listener,
//! a real loopback admin listener and real TCP clients.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::disallowed_methods,
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::case_sensitive_file_extension_comparisons
)]

mod common;

use alchemydrop_core::{
    admin::{
        AdminEvent, AdminService, CreateShareRequest, ServerInfo, ServerMode, SessionId, ShareId,
        ShareSettingsPatch, StopReason,
    },
    auth::AdminAuth,
    context::{
        allowed_hosts, ReceiverConfig, ReceiverContext, DEFAULT_HEARTBEAT, DEFAULT_MAX_TRANSFERS,
    },
    redact::Redacted,
    transfer::StreamConfig,
};
use alchemydrop_server::{
    admin_api::AdminConfig,
    listen::{self, PortRequest},
    router,
};
use common::{assert_hardened, describe_response, read_head, request, send, Response};
use std::{
    fs,
    net::SocketAddr,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{io::AsyncReadExt, net::TcpStream};
use tokio_util::sync::CancellationToken;

struct Env {
    lan: SocketAddr,
    admin_addr: SocketAddr,
    admin: AdminService,
    admin_token: String,
    root: PathBuf,
    home: PathBuf,
    shutdown: CancellationToken,
    _tmp: tempfile::TempDir,
}

impl Drop for Env {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

impl Env {
    async fn start() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("share");
        common::write(&root.join("hello.txt"), b"hello world");
        common::write(&root.join("docs/readme.md"), b"# readme");
        let home = tmp.path().join("home");
        fs::create_dir_all(home.join("Documents")).unwrap();
        fs::create_dir_all(home.join(".ssh")).unwrap();
        fs::write(home.join("Documents/a.txt"), b"x").unwrap();
        fs::write(home.join("notes.txt"), b"x").unwrap();
        let home = home.canonicalize().unwrap();

        let lan_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let lan = lan_listener.local_addr().unwrap();
        let ctx = ReceiverContext::new(ReceiverConfig {
            host_name: "test-host".to_string(),
            tls: false,
            tls_fingerprint: None,
            allowed_hosts: allowed_hosts(lan.port(), "test-host", &[]),
            login_per_minute: 10_000,
            heartbeat: DEFAULT_HEARTBEAT,
            max_transfers: DEFAULT_MAX_TRANSFERS,
            stream: StreamConfig::default(),
        });
        let admin = AdminService::new(
            Arc::clone(&ctx),
            ServerInfo {
                host: "test-host".to_string(),
                iface: "lo0".to_string(),
                ip: "127.0.0.1".to_string(),
                port: lan.port(),
                mode: ServerMode::Http,
                tls_fingerprint: None,
                tls_fingerprint_full: None,
                tls_pin: None,
                version: "test".to_string(),
            },
        );
        let shutdown = CancellationToken::new();
        tokio::spawn(listen::serve(
            lan_listener,
            router::receiver_router(Arc::clone(&ctx)),
            shutdown.clone(),
        ));

        let admin_listener = listen::bind_admin(PortRequest::Explicit(0)).await.unwrap();
        let admin_addr = admin_listener.local_addr().unwrap();
        let (auth, token) = AdminAuth::generate();
        tokio::spawn(listen::serve(
            admin_listener,
            router::admin_router(
                admin.clone(),
                AdminConfig {
                    port: admin_addr.port(),
                    auth: Arc::new(auth),
                    home: Some(home.clone()),
                    shutdown: shutdown.clone(),
                },
            ),
            shutdown.clone(),
        ));
        Self {
            lan,
            admin_addr,
            admin,
            admin_token: token.expose().clone(),
            root,
            home,
            shutdown,
            _tmp: tmp,
        }
    }

    /// Creates a share of `<tmp>/share` through the service.
    async fn share(&self, req: CreateShareRequest) -> (ShareId, String) {
        let created = self
            .admin
            .create_share(CreateShareRequest {
                paths: vec![self.root.clone()],
                ..req
            })
            .await
            .unwrap();
        let token = created
            .url
            .expose()
            .split("#k=")
            .nth(1)
            .unwrap()
            .to_string();
        (created.id, token)
    }

    // ---- admin HTTP -------------------------------------------------------

    fn admin_origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.admin_addr.port())
    }

    /// Exchanges the admin token for the cookie pair.
    async fn admin_login(&self) -> String {
        let res = self
            .admin_raw(
                "POST",
                "/admin/api/session",
                Some(&format!("{{\"token\":\"{}\"}}", self.admin_token)),
                &[],
            )
            .await;
        assert_eq!(res.status, 204, "{}", res.text());
        res.header("set-cookie")
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string()
    }

    /// A request with the right Origin and CSRF header for non-GET methods.
    async fn admin_raw(
        &self,
        method: &str,
        path: &str,
        body: Option<&str>,
        extra: &[(&str, &str)],
    ) -> Response {
        let origin = self.admin_origin();
        let mut headers: Vec<(&str, &str)> = vec![("Content-Type", "application/json")];
        if method != "GET" {
            headers.push(("Origin", &origin));
            headers.push(("X-AlchemyDrop-Admin", "1"));
        }
        headers.extend_from_slice(extra);
        request(
            self.admin_addr,
            method,
            path,
            &headers,
            body.map(str::as_bytes),
        )
        .await
    }

    async fn api(&self, cookie: &str, method: &str, path: &str, body: Option<&str>) -> Response {
        self.admin_raw(method, path, body, &[("Cookie", cookie)])
            .await
    }

    // ---- receivers --------------------------------------------------------

    async fn receiver_login(&self, id: &ShareId, token: &str, password: Option<&str>) -> Response {
        let body = match password {
            Some(p) => serde_json::json!({"token": token, "password": p}),
            None => serde_json::json!({"token": token}),
        };
        request(
            self.lan,
            "POST",
            &format!("/api/s/{id}/session"),
            &[("Content-Type", "application/json")],
            Some(body.to_string().as_bytes()),
        )
        .await
    }

    async fn receiver(&self, id: &ShareId, token: &str) -> String {
        let res = self.receiver_login(id, token, None).await;
        assert_eq!(res.status, 204, "{}", res.text());
        res.header("set-cookie")
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string()
    }

    async fn receiver_get(&self, cookie: &str, path: &str) -> Response {
        request(self.lan, "GET", path, &[("Cookie", cookie)], None).await
    }

    /// Starts a download and returns the open connection after the headers.
    async fn download(&self, id: &ShareId, cookie: &str, vpath: &str) -> (TcpStream, usize) {
        let mut conn = TcpStream::connect(self.lan).await.unwrap();
        send(
            &mut conn,
            self.lan,
            "GET",
            &format!("/api/s/{id}/file?path={vpath}&dl=1"),
            &[("Cookie", cookie)],
            None,
        )
        .await;
        let (head, rest) = read_head(&mut conn).await;
        assert_eq!(head.status, 200);
        (conn, rest.len())
    }

    /// Opens the receiver's SSE stream.
    async fn receiver_events(&self, id: &ShareId, cookie: &str) -> (TcpStream, String) {
        let mut s = TcpStream::connect(self.lan).await.unwrap();
        send(
            &mut s,
            self.lan,
            "GET",
            &format!("/api/s/{id}/events"),
            &[("Cookie", cookie)],
            None,
        )
        .await;
        let mut acc = String::new();
        assert!(
            read_until(&mut s, &mut acc, "event: ready", 5).await,
            "{acc}"
        );
        (s, acc)
    }
}

/// Reads from `stream` into `acc` until `needle` appears (or `secs` pass).
async fn read_until(stream: &mut TcpStream, acc: &mut String, needle: &str, secs: u64) -> bool {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    let mut buf = [0u8; 4096];
    while !acc.contains(needle) {
        let Ok(Ok(n)) = tokio::time::timeout_at(deadline, stream.read(&mut buf)).await else {
            return false;
        };
        if n == 0 {
            return false;
        }
        acc.push_str(&String::from_utf8_lossy(&buf[..n]));
    }
    true
}

/// Reads until the peer closes the connection or errors; returns the elapsed
/// time and the bytes received.
async fn drain_until_closed(mut conn: TcpStream, limit: Duration) -> (Duration, usize) {
    let t = Instant::now();
    let mut buf = vec![0u8; 256 * 1024];
    let mut total = 0;
    loop {
        let read = tokio::time::timeout(limit, conn.read(&mut buf)).await;
        assert!(
            read.is_ok(),
            "the download kept going for more than {limit:?}"
        );
        match read.unwrap() {
            Ok(0) | Err(_) => return (t.elapsed(), total),
            Ok(n) => total += n,
        }
    }
}

fn make_big(env: &Env, name: &str, mib: u64) {
    // Sparse: instant to create, reads back as zeros.
    let f = fs::File::create(env.root.join(name)).unwrap();
    f.set_len(mib * 1024 * 1024).unwrap();
}

// ---------------------------------------------------------------------------
// Guards
// ---------------------------------------------------------------------------

#[tokio::test]
async fn admin_api_needs_the_cookie_and_the_token_exchange_issues_a_strict_one() {
    let env = Env::start().await;
    for path in ["/admin/api/info", "/admin/api/shares", "/admin/api/events"] {
        let res = env.admin_raw("GET", path, None, &[]).await;
        assert_eq!(res.status, 401, "{path}");
        assert_eq!(res.error_code(), "unauthorized");
    }
    let forged = env
        .admin_raw(
            "GET",
            "/admin/api/info",
            None,
            &[("Cookie", "ad_admin=forged")],
        )
        .await;
    assert_eq!(forged.status, 401);

    let bad = env
        .admin_raw(
            "POST",
            "/admin/api/session",
            Some("{\"token\":\"nope\"}"),
            &[],
        )
        .await;
    assert_eq!(bad.status, 401);
    assert!(bad.header("set-cookie").is_none());

    let ok = env
        .admin_raw(
            "POST",
            "/admin/api/session",
            Some(&format!("{{\"token\":\"{}\"}}", env.admin_token)),
            &[],
        )
        .await;
    assert_eq!(ok.status, 204);
    let set = ok.header("set-cookie").unwrap().to_string();
    for part in ["ad_admin=", "HttpOnly", "SameSite=Strict", "Path=/admin"] {
        assert!(set.contains(part), "{part} missing in {set}");
    }
    assert!(
        !set.contains(&env.admin_token),
        "the cookie is not the token"
    );

    let cookie = set.split(';').next().unwrap();
    let info = env.api(cookie, "GET", "/admin/api/info", None).await;
    assert_eq!(info.status, 200);
    assert_eq!(info.json()["port"], env.lan.port());
    assert_eq!(info.json()["mode"], "http");
    assert!(
        info.json().get("tls_fingerprint").is_none() || info.json()["tls_fingerprint"].is_null()
    );
    assert_eq!(info.header("cache-control"), Some("no-store"));
    assert!(info.header("strict-transport-security").is_none());

    // unknown API routes are 404 even with a cookie
    assert_eq!(
        env.api(cookie, "GET", "/admin/api/nope", None).await.status,
        404
    );
}

#[tokio::test]
async fn csrf_and_host_guards() {
    let env = Env::start().await;
    let cookie = env.admin_login().await;
    let body = "{\"paths\":[]}";

    // wrong or missing Origin
    for origin in [
        Some("http://evil.example"),
        Some("http://127.0.0.1:1"),
        Some("http://localhost:1"),
        Some("null"),
        None,
    ] {
        let mut headers = vec![
            ("Cookie", cookie.as_str()),
            ("X-AlchemyDrop-Admin", "1"),
            ("Content-Type", "application/json"),
        ];
        if let Some(o) = origin {
            headers.push(("Origin", o));
        }
        let res = request(
            env.admin_addr,
            "POST",
            "/admin/api/shares",
            &headers,
            Some(body.as_bytes()),
        )
        .await;
        assert_eq!(res.status, 403, "{origin:?}");
    }
    // right Origin, missing custom header
    let origin = env.admin_origin();
    let res = request(
        env.admin_addr,
        "POST",
        "/admin/api/shares",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("Content-Type", "application/json"),
        ],
        Some(body.as_bytes()),
    )
    .await;
    assert_eq!(res.status, 403);
    // the same applies to DELETE and PATCH
    for method in ["DELETE", "PATCH"] {
        let res = request(
            env.admin_addr,
            method,
            "/admin/api/shares/abc",
            &[("Cookie", &cookie)],
            None,
        )
        .await;
        assert_eq!(res.status, 403, "{method}");
    }
    // the token exchange is protected too
    let res = request(
        env.admin_addr,
        "POST",
        "/admin/api/session",
        &[
            ("Origin", "http://evil.example"),
            ("X-AlchemyDrop-Admin", "1"),
        ],
        Some(format!("{{\"token\":\"{}\"}}", env.admin_token).as_bytes()),
    )
    .await;
    assert_eq!(res.status, 403, "a cross-site page cannot log in");

    // Host header: DNS rebinding
    for host in [
        "evil.example",
        "evil.example:47801",
        "127.0.0.1",
        "10.0.0.5:47801",
    ] {
        let res = request(
            env.admin_addr,
            "GET",
            "/admin/api/info",
            &[("Host", host), ("Cookie", &cookie)],
            None,
        )
        .await;
        assert_eq!(res.status, 421, "{host}");
    }
    for path in ["/admin", "/healthz"] {
        let res = request(
            env.admin_addr,
            "GET",
            path,
            &[("Host", "evil.example")],
            None,
        )
        .await;
        assert_eq!(res.status, 421, "{path} also checks Host");
    }
    let localhost = format!("localhost:{}", env.admin_addr.port());
    let res = request(
        env.admin_addr,
        "GET",
        "/admin/api/info",
        &[("Host", &localhost), ("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(res.status, 200, "localhost is an accepted Host");
}

#[tokio::test]
async fn the_admin_listener_is_loopback_only() {
    let env = Env::start().await;
    assert!(env.admin_addr.ip().is_loopback());
    assert!(
        listen::bind_admin_at("0.0.0.0".parse().unwrap(), PortRequest::Explicit(0))
            .await
            .is_err()
    );
    assert!(
        listen::bind_admin_at("192.168.1.20".parse().unwrap(), PortRequest::Explicit(0))
            .await
            .is_err()
    );
    // the dashboard page itself is served without a cookie (it only loads the app)
    let page = env.admin_raw("GET", "/admin", None, &[]).await;
    assert_eq!(page.status, 200);
}

#[tokio::test]
async fn the_dashboard_pages_are_served_under_the_admin_prefix_only() {
    let env = Env::start().await;
    let page = env.admin_raw("GET", "/admin", None, &[]).await;
    assert_eq!(page.status, 200);
    let text = page.text();
    assert!(text.contains("/admin/assets/"));
    assert!(page.header("strict-transport-security").is_none());
    assert!(page.header("content-security-policy").is_some());
    let src = text
        .split("src=\"")
        .nth(1)
        .and_then(|s| s.split('"').next())
        .unwrap();
    assert_eq!(env.admin_raw("GET", src, None, &[]).await.status, 200);
    assert_eq!(env.admin_raw("GET", "/admin/", None, &[]).await.status, 200);
    assert_eq!(
        env.admin_raw("GET", "/healthz", None, &[]).await.status,
        200
    );
    // the receiver UI and API are not mounted on the admin listener
    assert_eq!(env.admin_raw("GET", "/s/abc", None, &[]).await.status, 404);
    assert_eq!(
        env.admin_raw("GET", "/api/s/abc/info", None, &[])
            .await
            .status,
        404
    );
}

// ---------------------------------------------------------------------------
// API behaviour
// ---------------------------------------------------------------------------

#[tokio::test]
async fn share_lifecycle_over_http() {
    let env = Env::start().await;
    let cookie = env.admin_login().await;

    let body = serde_json::json!({
        "paths": [env.root.to_str().unwrap()],
        "password": "s3cret-pw",
        "expires_in_secs": 3600,
        "max_downloads": 5,
        "label": "Demo",
    });
    let created = env
        .api(
            &cookie,
            "POST",
            "/admin/api/shares",
            Some(&body.to_string()),
        )
        .await;
    assert_eq!(created.status, 201, "{}", created.text());
    let c = created.json();
    let id = c["id"].as_str().unwrap().to_string();
    let url = c["url"].as_str().unwrap().to_string();
    assert!(url.contains(&format!("/s/{id}#k=")), "{url}");
    assert!(c["qr_svg"].as_str().unwrap().starts_with("<svg"));
    assert_eq!(c["roots"][0]["alias"], "share");
    assert!(c["expires_at"].as_i64().unwrap() > 0);

    let list = env
        .api(&cookie, "GET", "/admin/api/shares", None)
        .await
        .json();
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["label"], "Demo");
    assert_eq!(list[0]["password_set"], true);
    assert_eq!(
        list[0]["url"], url,
        "the dashboard can show the link again after a reload"
    );

    // receivers use the link; the dashboard sees them and the access log
    let token = url.split("#k=").nth(1).unwrap();
    let share_id = ShareId::from_text(id.clone());
    let denied = env.receiver_login(&share_id, token, Some("wrong")).await;
    assert_eq!(denied.status, 401);
    let login = env
        .receiver_login(&share_id, token, Some("s3cret-pw"))
        .await;
    assert_eq!(login.status, 204);
    let rc = login
        .header("set-cookie")
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let file = env
        .receiver_get(&rc, &format!("/api/s/{id}/file?path=share/hello.txt&dl=1"))
        .await;
    assert_eq!(file.body, b"hello world");
    tokio::time::sleep(Duration::from_millis(200)).await;

    let status = env
        .api(&cookie, "GET", &format!("/admin/api/shares/{id}"), None)
        .await
        .json();
    assert_eq!(status["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(status["totals"]["downloads_completed"], 1);
    assert_eq!(status["summary"]["bytes_sent"], 11);
    assert!(status["qr_svg"].as_str().unwrap().starts_with("<svg"));

    let log = env
        .api(
            &cookie,
            "GET",
            &format!("/admin/api/shares/{id}/access-log?limit=50"),
            None,
        )
        .await;
    assert_eq!(log.status, 200);
    let actions: Vec<String> = log
        .json()
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["action"].as_str().unwrap().to_string())
        .collect();
    for want in ["password_failed", "session_opened", "download"] {
        assert!(
            actions.iter().any(|a| a == want),
            "{want} missing in {actions:?}"
        );
    }
    let log_text = log.text();
    for secret in [token, "s3cret-pw", "wrong"] {
        assert!(
            !log_text.contains(secret),
            "{secret} leaked into the access log"
        );
    }

    // PATCH: remove the password, drop the expiry, keep the limit untouched
    let patched = env
        .api(
            &cookie,
            "PATCH",
            &format!("/admin/api/shares/{id}"),
            Some("{\"password\":null,\"expires_in_secs\":null}"),
        )
        .await;
    assert_eq!(patched.status, 200, "{}", patched.text());
    let s = patched.json();
    assert_eq!(s["summary"]["password_set"], false);
    assert!(s["summary"].get("expires_at").is_none() || s["summary"]["expires_at"].is_null());
    assert_eq!(s["summary"]["max_downloads"], 5);
    let bad = env
        .api(
            &cookie,
            "PATCH",
            &format!("/admin/api/shares/{id}"),
            Some("{\"max_downloads\":0}"),
        )
        .await;
    assert_eq!(bad.status, 400);
    assert_eq!(bad.error_code(), "bad_request");

    // DELETE stops it; the old link is a plain 404 afterwards
    let del = env
        .api(&cookie, "DELETE", &format!("/admin/api/shares/{id}"), None)
        .await;
    assert_eq!(del.status, 204);
    assert_eq!(
        env.receiver_get(&rc, &format!("/api/s/{id}/info"))
            .await
            .status,
        404
    );
    assert_eq!(env.receiver_login(&share_id, token, None).await.status, 404);
    assert_eq!(
        env.api(&cookie, "GET", &format!("/admin/api/shares/{id}"), None)
            .await
            .status,
        404
    );
    assert_eq!(
        env.api(&cookie, "DELETE", &format!("/admin/api/shares/{id}"), None)
            .await
            .status,
        404
    );
}

#[tokio::test]
async fn create_share_errors_map_to_http_statuses() {
    let env = Env::start().await;
    let cookie = env.admin_login().await;
    let post = |body: serde_json::Value| {
        let cookie = cookie.clone();
        let env = &env;
        async move {
            env.api(
                &cookie,
                "POST",
                "/admin/api/shares",
                Some(&body.to_string()),
            )
            .await
        }
    };
    let res = post(serde_json::json!({"paths": []})).await;
    assert_eq!(
        (res.status, res.error_code().as_str()),
        (400, "invalid_path")
    );
    let res = post(serde_json::json!({"paths": ["/definitely/not/here"]})).await;
    assert_eq!(
        (res.status, res.error_code().as_str()),
        (400, "invalid_path")
    );
    fs::write(env.root.join(".secret"), b"x").unwrap();
    let hidden = env.root.join(".secret");
    let res = post(serde_json::json!({"paths": [hidden.to_str().unwrap()]})).await;
    assert_eq!(
        (res.status, res.error_code().as_str()),
        (400, "hidden_or_symlink_root")
    );
    assert!(res.text().contains("hidden"));
    let res =
        post(serde_json::json!({"paths": [env.root.to_str().unwrap()], "max_downloads": 0})).await;
    assert_eq!(res.status, 400);
    let res = env
        .api(&cookie, "POST", "/admin/api/shares", Some("not json"))
        .await;
    assert_eq!(
        (res.status, res.error_code().as_str()),
        (400, "bad_request")
    );
    assert_eq!(
        env.api(&cookie, "DELETE", "/admin/api/sessions/nope", None)
            .await
            .status,
        404
    );
}

#[tokio::test]
async fn fs_suggest_never_leaves_home_or_lists_hidden_entries() {
    let env = Env::start().await;
    let cookie = env.admin_login().await;
    let suggest = |prefix: String| {
        let cookie = cookie.clone();
        let env = &env;
        async move {
            let q = serde_urlencoded_prefix(&prefix);
            env.api(
                &cookie,
                "GET",
                &format!("/admin/api/fs/suggest?prefix={q}"),
                None,
            )
            .await
        }
    };
    let home = env.home.display().to_string();

    let res = suggest(format!("{home}/")).await;
    assert_eq!(res.status, 200);
    let paths: Vec<String> = res.json()["paths"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p.as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        paths,
        [format!("{home}/Documents/"), format!("{home}/notes.txt")]
    );
    assert!(
        paths.iter().all(|p| !p.contains(".ssh")),
        "hidden entries never show"
    );

    let res = suggest(format!("{home}/Doc")).await;
    assert_eq!(res.json()["paths"][0], format!("{home}/Documents/"));

    for bad in [
        "/etc/".to_string(),
        "/".to_string(),
        format!("{home}/../"),
        format!("{home}/Documents/../../"),
        "..".to_string(),
        "~/../..".to_string(),
        "a\0b".to_string(),
    ] {
        let res = suggest(bad.clone()).await;
        assert_eq!(res.status, 400, "{bad}: {}", res.text());
        assert!(!res.text().contains("/etc/passwd"));
    }
    // requires the cookie like everything else
    let res = env
        .admin_raw("GET", "/admin/api/fs/suggest?prefix=", None, &[])
        .await;
    assert_eq!(res.status, 401);
}

/// Percent-encodes a query value (tiny, test-only).
fn serde_urlencoded_prefix(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'/' | b'~' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[tokio::test]
async fn the_event_stream_delivers_admin_events_as_json() {
    let env = Env::start().await;
    let cookie = env.admin_login().await;
    let mut sse = TcpStream::connect(env.admin_addr).await.unwrap();
    send(
        &mut sse,
        env.admin_addr,
        "GET",
        "/admin/api/events",
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    let (head, _) = read_head(&mut sse).await;
    assert_eq!(head.status, 200);
    assert!(head
        .header("content-type")
        .unwrap()
        .starts_with("text/event-stream"));

    let (id, token) = env.share(CreateShareRequest::default()).await;
    let rc = env.receiver(&id, &token).await;
    drop(rc);
    let mut acc = String::new();
    assert!(
        read_until(&mut sse, &mut acc, "\"type\":\"session_opened\"", 5).await,
        "{acc}"
    );
    assert!(acc.contains("\"type\":\"share_created\""), "{acc}");
    // The sender's own dashboard needs the link, so `share_created` carries it;
    // nothing else (receiver sessions, passwords) is ever in the stream.
    assert!(
        !acc.contains("ad_sid_") && !acc.contains("password\":\""),
        "{acc}"
    );
    env.admin.stop_share(&id, StopReason::User).await.unwrap();
    assert!(
        read_until(&mut sse, &mut acc, "\"type\":\"share_stopped\"", 5).await,
        "{acc}"
    );
    assert!(acc.contains("\"reason\":\"user\""), "{acc}");
}

// ---------------------------------------------------------------------------
// Stop, kick, expiry, limits, password
// ---------------------------------------------------------------------------

#[tokio::test]
async fn stop_cancels_three_concurrent_downloads_within_a_second() {
    let env = Env::start().await;
    make_big(&env, "big.bin", 256);
    let (id, token) = env.share(CreateShareRequest::default()).await;
    let mut conns = Vec::new();
    for _ in 0..3 {
        let rc = env.receiver(&id, &token).await;
        let (conn, _) = env.download(&id, &rc, "share/big.bin").await;
        conns.push(conn);
    }
    let mut events = env.admin.subscribe();
    let t = Instant::now();
    env.admin.stop_share(&id, StopReason::User).await.unwrap();
    let drains: Vec<_> = conns
        .into_iter()
        .map(|c| tokio::spawn(drain_until_closed(c, Duration::from_secs(5))))
        .collect();
    for d in drains {
        let (_, got) = d.await.unwrap();
        assert!(got < 256 * 1024 * 1024, "the body must be truncated");
    }
    let elapsed = t.elapsed();
    assert!(elapsed < Duration::from_secs(1), "stop took {elapsed:?}");
    // every stream was reported as cancelled, and the share as stopped
    let mut cancelled = 0;
    let mut stopped = false;
    while let Ok(Ok(e)) = tokio::time::timeout(Duration::from_secs(2), events.recv()).await {
        match e {
            AdminEvent::TransferFinished { outcome, .. } if outcome == "cancelled" => {
                cancelled += 1;
            }
            AdminEvent::ShareStopped { reason, .. } => {
                assert_eq!(reason, StopReason::User);
                stopped = true;
            }
            _ => {}
        }
        if cancelled == 3 && stopped {
            break;
        }
    }
    assert_eq!((cancelled, stopped), (3, true));
}

/// p50 / p95 of `samples` (nearest rank).
fn percentiles(mut samples: Vec<Duration>) -> (Duration, Duration) {
    samples.sort();
    let at =
        |p: f64| samples[((samples.len() as f64 * p).ceil() as usize).clamp(1, samples.len()) - 1];
    (at(0.50), at(0.95))
}

/// Measures stop-to-last-byte latency with three in-flight downloads, 20 runs
/// each from the terminal path (`AdminService`) and the dashboard path
/// (`DELETE /admin/api/shares/:id`). The numbers are printed for the phase report.
#[tokio::test]
async fn stop_latency_stays_under_one_second_from_terminal_and_dashboard_paths() {
    let env = Env::start().await;
    make_big(&env, "big.bin", 512);
    let cookie = env.admin_login().await;
    let mut report = Vec::new();
    for via_http in [false, true] {
        let mut samples = Vec::new();
        for _ in 0..20 {
            let (id, token) = env.share(CreateShareRequest::default()).await;
            let mut drains = Vec::new();
            for _ in 0..3 {
                let rc = env.receiver(&id, &token).await;
                let (conn, _) = env.download(&id, &rc, "share/big.bin").await;
                drains.push(conn);
            }
            // let the streams get going
            tokio::time::sleep(Duration::from_millis(50)).await;
            let t = Instant::now();
            if via_http {
                let res = env
                    .api(&cookie, "DELETE", &format!("/admin/api/shares/{id}"), None)
                    .await;
                assert_eq!(res.status, 204);
            } else {
                env.admin.stop_share(&id, StopReason::User).await.unwrap();
            }
            let tasks: Vec<_> = drains
                .into_iter()
                .map(|c| tokio::spawn(drain_until_closed(c, Duration::from_secs(5))))
                .collect();
            for task in tasks {
                task.await.unwrap();
            }
            samples.push(t.elapsed());
        }
        let (p50, p95) = percentiles(samples);
        assert!(p95 < Duration::from_secs(1), "p95 {p95:?}");
        report.push(format!(
            "{}: p50 {:.1} ms, p95 {:.1} ms",
            if via_http {
                "dashboard (DELETE)"
            } else {
                "terminal (AdminService)"
            },
            p50.as_secs_f64() * 1000.0,
            p95.as_secs_f64() * 1000.0
        ));
    }
    println!(
        "STOP LATENCY (3 in-flight downloads, 20 runs): {}",
        report.join(" | ")
    );
}

#[tokio::test]
async fn kick_cuts_only_that_receivers_downloads_and_tells_it() {
    let env = Env::start().await;
    make_big(&env, "big.bin", 256);
    let (id, token) = env.share(CreateShareRequest::default()).await;
    let alice = env.receiver(&id, &token).await;
    let bob = env.receiver(&id, &token).await;
    let (mut alice_sse, mut alice_acc) = env.receiver_events(&id, &alice).await;
    let (mut bob_sse, mut bob_acc) = env.receiver_events(&id, &bob).await;
    let (alice_dl, _) = env.download(&id, &alice, "share/big.bin").await;
    let (mut bob_dl, _) = env.download(&id, &bob, "share/big.bin").await;

    let status = env.admin.share_status(&id).unwrap();
    assert_eq!(status.sessions.len(), 2);
    let alice_sid = {
        // the session whose transfers we started first
        let first = status.transfers.iter().min_by_key(|t| t.id).unwrap();
        first.session.clone()
    };

    let t = Instant::now();
    env.admin
        .kick_session(&SessionId::new(alice_sid))
        .await
        .unwrap();
    let (_, got) = drain_until_closed(alice_dl, Duration::from_secs(5)).await;
    assert!(
        t.elapsed() < Duration::from_secs(1),
        "kick took {:?}",
        t.elapsed()
    );
    assert!(got < 256 * 1024 * 1024);
    assert!(
        read_until(&mut alice_sse, &mut alice_acc, "event: kicked", 5).await,
        "{alice_acc}"
    );

    // Bob keeps downloading and hears nothing
    let mut buf = vec![0u8; 1024 * 1024];
    let mut bob_bytes = 0;
    while bob_bytes < 8 * 1024 * 1024 {
        let n = bob_dl.read(&mut buf).await.unwrap();
        assert!(n > 0, "Bob's download was cut");
        bob_bytes += n;
    }
    assert!(!bob_acc.contains("kicked"));
    // (the heartbeat interval is 15 s; just make sure nothing bad arrived so far)
    let _ = tokio::time::timeout(Duration::from_millis(200), bob_sse.read(&mut [0u8; 64])).await;
    bob_acc.clear();

    // the kicked cookie no longer works, the other one does
    let alice_info = env.receiver_get(&alice, &format!("/api/s/{id}/list")).await;
    assert_eq!(alice_info.status, 404);
    let bob_info = env.receiver_get(&bob, &format!("/api/s/{id}/list")).await;
    assert_eq!(bob_info.status, 200);
    assert_eq!(env.admin.share_status(&id).unwrap().sessions.len(), 1);
    let log = env.admin.access_log(&id, 100).unwrap();
    assert!(log.iter().any(|e| format!("{:?}", e.action) == "Kicked"));
}

#[tokio::test]
async fn receivers_learn_why_a_share_ended() {
    let env = Env::start().await;

    // stopped by the sender
    let (id, token) = env.share(CreateShareRequest::default()).await;
    let rc = env.receiver(&id, &token).await;
    let (mut sse, mut acc) = env.receiver_events(&id, &rc).await;
    env.admin.stop_share(&id, StopReason::User).await.unwrap();
    assert!(
        read_until(&mut sse, &mut acc, "event: share_stopped", 5).await,
        "{acc}"
    );
    assert!(acc.contains("\"reason\":\"user\""), "{acc}");

    // expired
    let (id, token) = env
        .share(CreateShareRequest {
            expires_in: Some(Duration::from_millis(700)),
            ..CreateShareRequest::default()
        })
        .await;
    let rc = env.receiver(&id, &token).await;
    let (mut sse, mut acc) = env.receiver_events(&id, &rc).await;
    assert!(
        read_until(&mut sse, &mut acc, "event: share_stopped", 6).await,
        "{acc}"
    );
    assert!(acc.contains("\"reason\":\"expired\""), "{acc}");
    assert_eq!(env.receiver_login(&id, &token, None).await.status, 404);
}

#[tokio::test]
async fn max_downloads_over_http_counts_whole_downloads_and_then_closes_the_share() {
    let env = Env::start().await;
    let (id, token) = env
        .share(CreateShareRequest {
            max_downloads: Some(2),
            ..CreateShareRequest::default()
        })
        .await;
    let rc = env.receiver(&id, &token).await;
    let file = format!("/api/s/{id}/file?path=share/hello.txt&dl=1");

    // a range request never counts
    let ranged = request(
        env.lan,
        "GET",
        &file,
        &[("Cookie", &rc), ("Range", "bytes=0-4")],
        None,
    )
    .await;
    assert_eq!(ranged.status, 206);
    assert_eq!(
        env.admin
            .share_status(&id)
            .unwrap()
            .summary
            .downloads_completed,
        0
    );

    assert_eq!(env.receiver_get(&rc, &file).await.status, 200);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        env.admin
            .share_status(&id)
            .unwrap()
            .summary
            .downloads_completed,
        1
    );

    assert_eq!(env.receiver_get(&rc, &file).await.status, 200);
    tokio::time::sleep(Duration::from_millis(200)).await;
    // the second completed download reached the limit and nothing was in flight
    assert!(
        env.admin.list_shares().is_empty(),
        "the share stopped by itself"
    );
    assert_eq!(env.receiver_get(&rc, &file).await.status, 404);
}

#[tokio::test]
async fn max_downloads_lets_in_flight_downloads_finish_but_admits_no_new_ones() {
    let env = Env::start().await;
    make_big(&env, "big.bin", 64);
    let (id, token) = env
        .share(CreateShareRequest {
            max_downloads: Some(1),
            ..CreateShareRequest::default()
        })
        .await;
    let rc = env.receiver(&id, &token).await;
    // a slow download is in flight…
    let (mut slow, already_read) = env.download(&id, &rc, "share/big.bin").await;
    // …while another one completes and reaches the limit
    let hello = format!("/api/s/{id}/file?path=share/hello.txt&dl=1");
    assert_eq!(env.receiver_get(&rc, &hello).await.status, 200);
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        env.receiver_get(&rc, &hello).await.status,
        404,
        "no new downloads once the limit is reached"
    );
    assert_eq!(
        env.admin.list_shares().len(),
        1,
        "still draining the in-flight one"
    );

    // the in-flight download is not cut and finishes
    let (_, got) = {
        let t = Instant::now();
        let mut buf = vec![0u8; 1024 * 1024];
        let mut total = already_read;
        loop {
            let n = slow.read(&mut buf).await.unwrap();
            if n == 0 {
                break;
            }
            total += n;
        }
        (t.elapsed(), total)
    };
    assert_eq!(got, 64 * 1024 * 1024);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !env.admin.list_shares().is_empty() {
        assert!(Instant::now() < deadline, "the share never stopped");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn password_change_signs_receivers_out_only_when_asked() {
    let env = Env::start().await;
    let (id, token) = env
        .share(CreateShareRequest {
            password: Some(Redacted::new("one".to_string())),
            ..CreateShareRequest::default()
        })
        .await;
    let login = env.receiver_login(&id, &token, Some("one")).await;
    assert_eq!(login.status, 204);
    let rc = login
        .header("set-cookie")
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let (mut sse, mut acc) = env.receiver_events(&id, &rc).await;

    env.admin
        .update_share(
            &id,
            ShareSettingsPatch {
                password: Some(Some(Redacted::new("two".to_string()))),
                ..ShareSettingsPatch::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        env.receiver_get(&rc, &format!("/api/s/{id}/list"))
            .await
            .status,
        200,
        "existing sessions keep working"
    );
    assert_eq!(
        env.receiver_login(&id, &token, Some("one")).await.status,
        401
    );
    assert_eq!(
        env.receiver_login(&id, &token, Some("two")).await.status,
        204
    );

    env.admin
        .update_share(
            &id,
            ShareSettingsPatch {
                password: Some(Some(Redacted::new("three".to_string()))),
                sign_out_receivers: true,
                ..ShareSettingsPatch::default()
            },
        )
        .await
        .unwrap();
    assert!(
        read_until(&mut sse, &mut acc, "event: signed_out", 5).await,
        "{acc}"
    );
    assert_eq!(
        env.receiver_get(&rc, &format!("/api/s/{id}/list"))
            .await
            .status,
        404
    );
    // the link still works with the new password
    assert_eq!(
        env.receiver_login(&id, &token, Some("three")).await.status,
        204
    );
}

/// Header audit of the loopback admin listener: pages, assets, every API route
/// and every refusal carry the same hardening headers as the receiver.
#[tokio::test]
async fn every_admin_route_is_hardened_and_its_headers_are_snapshotted() {
    let env = Env::start().await;
    let (id, _token) = env.share(CreateShareRequest::default()).await;
    let cookie = env.admin_login().await;
    let mut report = String::new();
    let mut record = |label: &str, res: &Response| {
        assert_hardened(label, res);
        report.push_str(&describe_response(
            label,
            res,
            &[
                (id.as_str(), "<share>"),
                (&env.admin_addr.port().to_string(), "<port>"),
            ],
        ));
    };

    // pages and assets
    record(
        "GET /healthz",
        &request(env.admin_addr, "GET", "/healthz", &[], None).await,
    );
    let page = request(env.admin_addr, "GET", "/admin", &[], None).await;
    record("GET /admin", &page);
    let html = page.text();
    let asset = html
        .split('"')
        .find(|s| s.starts_with("/admin/assets/") && s.ends_with(".js"))
        .expect("the dashboard references a script")
        .to_string();
    record(
        "GET /admin/assets/<script>",
        &request(env.admin_addr, "GET", &asset, &[], None).await,
    );
    record(
        "GET /nope (fallback)",
        &request(env.admin_addr, "GET", "/nope", &[], None).await,
    );

    // API: refusals first
    record(
        "GET info (no cookie)",
        &env.admin_raw("GET", "/admin/api/info", None, &[]).await,
    );
    record(
        "POST session (bad token)",
        &env.admin_raw(
            "POST",
            "/admin/api/session",
            Some(r#"{"token":"bad"}"#),
            &[],
        )
        .await,
    );
    record(
        "GET info (wrong Host)",
        &env.admin_raw(
            "GET",
            "/admin/api/info",
            None,
            &[("Cookie", &cookie), ("Host", "evil.example")],
        )
        .await,
    );
    record(
        "POST shares (cross-site Origin)",
        &request(
            env.admin_addr,
            "POST",
            "/admin/api/shares",
            &[
                ("Cookie", &cookie),
                ("Origin", "http://evil.example"),
                ("X-AlchemyDrop-Admin", "1"),
                ("Content-Type", "application/json"),
            ],
            Some(b"{}"),
        )
        .await,
    );

    // API: the routes themselves
    record(
        "GET info",
        &env.api(&cookie, "GET", "/admin/api/info", None).await,
    );
    record(
        "GET shares",
        &env.api(&cookie, "GET", "/admin/api/shares", None).await,
    );
    let body = serde_json::json!({ "paths": [env.root] }).to_string();
    record(
        "POST shares",
        &env.api(&cookie, "POST", "/admin/api/shares", Some(&body))
            .await,
    );
    let share_path = format!("/admin/api/shares/{id}", id = id.as_str());
    record(
        "GET share",
        &env.api(&cookie, "GET", &share_path, None).await,
    );
    record(
        "PATCH share",
        &env.api(&cookie, "PATCH", &share_path, Some(r#"{"label":"audit"}"#))
            .await,
    );
    record(
        "GET access-log",
        &env.api(&cookie, "GET", &format!("{share_path}/access-log"), None)
            .await,
    );
    record(
        "DELETE session (unknown)",
        &env.api(&cookie, "DELETE", "/admin/api/sessions/nope", None)
            .await,
    );
    record(
        "GET fs/suggest",
        &env.api(&cookie, "GET", "/admin/api/fs/suggest?prefix=Doc", None)
            .await,
    );
    record(
        "GET unknown api path",
        &env.api(&cookie, "GET", "/admin/api/unknown", None).await,
    );
    let mut stream = TcpStream::connect(env.admin_addr).await.unwrap();
    send(
        &mut stream,
        env.admin_addr,
        "GET",
        "/admin/api/events",
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    let (head, _) = read_head(&mut stream).await;
    record("GET events", &head);
    drop(stream);
    record(
        "DELETE share",
        &env.api(&cookie, "DELETE", &share_path, None).await,
    );

    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/snapshots/admin-headers.txt");
    if std::env::var_os("UPDATE_SNAPSHOT").is_some() {
        fs::write(&path, &report).unwrap();
    }
    let committed = fs::read_to_string(&path).unwrap_or_default();
    assert_eq!(
        report, committed,
        "admin response headers changed; review the diff and rerun with UPDATE_SNAPSHOT=1"
    );
}

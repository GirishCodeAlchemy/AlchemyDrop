//! A hostile sender: the client must never write outside the output
//! directory, never create symlinks, and must report what it refused.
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

use alchemydrop_client::{run, Event, GetOptions, Reporter, ShareUrl};
use axum::{
    body::Body,
    extract::Query,
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Router,
};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    path::Path,
    sync::{Arc, Mutex},
};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Rec(Mutex<Vec<Event>>);
impl Reporter for Rec {
    fn event(&self, e: Event) {
        self.0.lock().unwrap().push(e);
    }
}

const MANIFEST: &[(&str, &str, &str)] = &[
    // (vpath, kind, content)
    ("share", "dir", ""),
    ("share/ok.txt", "file", "hello"),
    ("../../evil", "file", "pwned"),
    ("/abs/evil", "file", "pwned"),
    ("C:\\x\\evil.txt", "file", "windows path"),
    ("share/CON", "file", "reserved name"),
    ("share/link", "symlink", ""),
    ("share/a/../../../evil2", "file", "pwned"),
    ("share/ctrl\u{7}name", "file", "control char"),
    ("share/nul\0name", "file", "nul"),
    ("share/../../../etc/cron.d/x", "file", "pwned"),
    ("../sibling-of-output", "dir", ""),
    ("share/dup.txt", "file", "first"),
    (
        "share/DUP.txt",
        "file",
        "second (same name on a case-insensitive disk)",
    ),
];

fn content_of(vpath: &str) -> Option<&'static str> {
    MANIFEST
        .iter()
        .find(|(p, _, _)| *p == vpath)
        .map(|(_, _, c)| *c)
}

async fn session() -> Response {
    Response::builder()
        .status(StatusCode::NO_CONTENT)
        .header(header::SET_COOKIE, "ad_sid_mock=sid123; HttpOnly; Path=/")
        .body(Body::empty())
        .unwrap()
}

async fn manifest() -> Response {
    let mut body = String::new();
    for (vpath, kind, content) in MANIFEST {
        let mut line =
            serde_json::json!({"vpath": vpath, "kind": kind, "mtime_ms": 1_700_000_000_000_i64});
        if *kind == "file" {
            line["size"] = content.len().into();
            line["etag"] = format!("\"e-{}\"", content.len()).into();
        }
        body.push_str(&line.to_string());
        body.push('\n');
    }
    ([(header::CONTENT_TYPE, "application/x-ndjson")], body).into_response()
}

async fn file(Query(q): Query<HashMap<String, String>>, headers: HeaderMap) -> Response {
    assert_eq!(
        headers
            .get(header::AUTHORIZATION)
            .unwrap()
            .to_str()
            .unwrap(),
        "Bearer sid123"
    );
    let Some(content) = q.get("path").and_then(|p| content_of(p)) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let len = content.len();
    Response::builder()
        .status(StatusCode::PARTIAL_CONTENT)
        .header(header::CONTENT_RANGE, format!("bytes 0-{}/{len}", len - 1))
        .header(header::ETAG, format!("\"e-{len}\""))
        .body(Body::from(content))
        .unwrap()
}

async fn hash(Query(q): Query<HashMap<String, String>>) -> Response {
    let Some(content) = q.get("path").and_then(|p| content_of(p)) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let digest: String = Sha256::digest(content.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    axum::Json(serde_json::json!({ "sha256": digest })).into_response()
}

fn all_files(dir: &Path, out: &mut Vec<String>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let meta = fs::symlink_metadata(&path).unwrap();
        assert!(
            !meta.file_type().is_symlink(),
            "a symlink was created: {path:?}"
        );
        if meta.is_dir() {
            all_files(&path, out);
        } else {
            out.push(path.to_string_lossy().to_string());
        }
    }
}

#[tokio::test]
async fn a_hostile_manifest_cannot_write_outside_the_output_directory() {
    let app = Router::new()
        .route("/api/s/mock/session", post(session))
        .route("/api/s/mock/manifest", get(manifest))
        .route("/api/s/mock/file", get(file))
        .route("/api/s/mock/hash", get(hash));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    // Layout: <sandbox>/out is the output directory; everything else in
    // <sandbox> is "outside" and must stay untouched.
    let sandbox = tempfile::tempdir().unwrap();
    let out = sandbox.path().join("out");
    fs::write(sandbox.path().join("canary.txt"), b"untouched").unwrap();

    let url = ShareUrl::parse(&format!("http://{addr}/s/mock#k=token")).unwrap();
    let rec = Arc::new(Rec::default());
    let summary = run(
        GetOptions::new(url, out.clone()),
        rec.clone(),
        CancellationToken::new(),
    )
    .await
    .unwrap();

    // Nothing outside `out`: the sandbox holds only `out` and the canary.
    let mut names: Vec<String> = fs::read_dir(sandbox.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    names.sort();
    assert_eq!(names, ["canary.txt", "out"]);
    assert_eq!(
        fs::read(sandbox.path().join("canary.txt")).unwrap(),
        b"untouched"
    );
    // And the only "evil" file is the neutralised Windows-style name, inside `out`.
    let mut files = Vec::new();
    all_files(sandbox.path(), &mut files);
    let evil: Vec<_> = files.iter().filter(|f| f.contains("evil")).collect();
    assert_eq!(evil.len(), 1, "{files:?}");
    assert!(evil[0].ends_with("/out/C__x_evil.txt"), "{evil:?}");
    assert!(!Path::new("/abs/evil").exists());

    // The safe entries arrived, with unsafe characters neutralised.
    let rel = |p: &str| out.join(p);
    assert_eq!(fs::read(rel("share/ok.txt")).unwrap(), b"hello");
    assert_eq!(fs::read(rel("C__x_evil.txt")).unwrap(), b"windows path");
    assert_eq!(fs::read(rel("share/_CON")).unwrap(), b"reserved name");
    assert!(rel("share").is_dir());
    assert!(
        !rel("share/link").exists(),
        "symlink entries are never created"
    );

    // Refused: traversal, absolute paths, control characters, a name collision.
    let failed: Vec<&str> = summary.failures.iter().map(|f| f.vpath.as_str()).collect();
    for expect in [
        "../../evil",
        "/abs/evil",
        "share/a/../../../evil2",
        "share/../../../etc/cron.d/x",
    ] {
        assert!(
            failed.contains(&expect),
            "{expect} must be refused: {failed:?}"
        );
    }
    assert!(
        failed.iter().any(|f| f.starts_with("share/ctrl")),
        "control characters are refused (and shown safely): {failed:?}"
    );
    assert!(
        failed.iter().all(|f| !f.chars().any(char::is_control)),
        "no raw control characters in reports"
    );
    // One of the two names that collide on a case-insensitive disk is refused.
    assert_eq!(
        failed
            .iter()
            .filter(|f| f.eq_ignore_ascii_case("share/dup.txt"))
            .count(),
        1,
        "{failed:?}"
    );
    assert!(summary.files_ok >= 4);

    // The user is told about renames and the unsupported entry type.
    let events = rec.0.lock().unwrap();
    assert!(events
        .iter()
        .any(|e| matches!(e, Event::Renamed { to, .. } if to == "C__x_evil.txt")));
    assert!(events
        .iter()
        .any(|e| matches!(e, Event::Warning(m) if m.contains("unsupported entry type"))));
}

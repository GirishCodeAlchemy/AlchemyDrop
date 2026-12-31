//! M8 / ADR 0006 end to end: a file whose name is not valid UTF-8 can be
//! listed, downloaded (bytes identical), zipped and found by search; names
//! that differ only in case stay separate.
//!
//! macOS refuses such names, so these tests skip there (with a note) and are
//! only meaningful on Linux, where file creation must succeed.
#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::disallowed_methods,
    clippy::too_many_lines,
    clippy::manual_assert
)]

mod common;

use common::{Harness, Options};
use std::{ffi::OsStr, fs, os::unix::ffi::OsStrExt, path::Path, process::Command};

/// Percent-encodes everything except unreserved characters (UTF-8 bytes of the vpath).
fn pct(text: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'/') {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

fn raw_write(dir: &Path, name: &[u8], content: &[u8]) -> bool {
    if let Err(e) = fs::create_dir_all(dir) {
        if cfg!(target_os = "linux") {
            panic!("cannot create {}: {e}", dir.display());
        }
        return false;
    }
    match fs::write(dir.join(OsStr::from_bytes(name)), content) {
        Ok(()) => true,
        Err(_) if !cfg!(target_os = "linux") => false, // EILSEQ on macOS
        Err(e) => panic!("cannot create {name:?}: {e}"),
    }
}

fn setup_non_utf8(root: &Path) {
    raw_write(root, b"caf\xe9.txt", b"latin-1 bytes \x00\xff end");
    raw_write(root, "caf\u{e9}.txt".as_bytes(), b"utf-8 bytes");
    raw_write(
        &root.join(OsStr::from_bytes(b"d\xffr")),
        b"n\x80.bin",
        b"nested",
    );
}

fn zip_names(zip: &Path) -> Vec<String> {
    let out = Command::new("python3")
        .args([
            "-I",
            "-c",
            "import sys,zipfile\nz=zipfile.ZipFile(sys.argv[1])\nassert z.testzip() is None\nprint('\\n'.join(sorted(z.namelist())))",
        ])
        .arg(zip)
        .output()
        .expect("python3");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect()
}

#[tokio::test]
async fn non_utf8_file_names_round_trip_over_http() {
    let h = Harness::start(Options {
        setup: Some(|root| {
            setup_non_utf8(root);
        }),
        ..Options::default()
    })
    .await;
    if !h.root.join(OsStr::from_bytes(b"caf\xe9.txt")).exists() {
        eprintln!("skipped: this file system refuses non-UTF-8 names");
        return;
    }
    let cookie = h.login().await;

    // list: both "cafe" files are present; the Latin-1 one has a lossy display name
    let res = h.get_authed(&cookie, &h.api("list?path=share")).await;
    assert_eq!(res.status, 200, "{}", res.text());
    let list = res.json();
    let entries = list["entries"].as_array().unwrap();
    let latin1 = entries
        .iter()
        .find(|e| e["name"].as_str().unwrap().contains('\u{FFFD}') && e["kind"] == "file")
        .unwrap_or_else(|| panic!("no lossy entry in {entries:?}"));
    let vpath = latin1["vpath"].as_str().unwrap().to_string();
    assert_eq!(latin1["name"], "caf\u{FFFD}.txt");

    // download by the vpath the listing gave: the exact bytes come back
    let url = h.api(&format!("file?path={}&dl=1", pct(&vpath)));
    let dl = h.get_authed(&cookie, &url).await;
    assert_eq!(dl.status, 200, "{}", dl.text());
    assert_eq!(dl.body, b"latin-1 bytes \x00\xff end");
    let cd = dl.header("content-disposition").unwrap();
    assert!(cd.starts_with("attachment; filename=\""), "{cd}");
    assert!(
        !cd.contains('\u{FDD0}'),
        "the escape never reaches the file name: {cd}"
    );

    // the UTF-8 twin is a different file
    let utf8 = entries
        .iter()
        .find(|e| e["name"] == "caf\u{e9}.txt")
        .unwrap();
    let twin = h
        .get_authed(
            &cookie,
            &h.api(&format!(
                "file?path={}",
                pct(utf8["vpath"].as_str().unwrap())
            )),
        )
        .await;
    assert_eq!(twin.body, b"utf-8 bytes");

    // a directory with bad bytes can be entered
    // (the harness also creates a `docs` directory, so pick the one with the bad byte)
    let dir = entries
        .iter()
        .find(|e| e["kind"] == "dir" && e["name"].as_str().unwrap().contains('\u{FFFD}'))
        .unwrap_or_else(|| panic!("no lossy directory in {entries:?}"));
    let inner = h
        .get_authed(
            &cookie,
            &h.api(&format!(
                "list?path={}",
                pct(dir["vpath"].as_str().unwrap())
            )),
        )
        .await
        .json();
    let nested = inner["entries"][0]["vpath"].as_str().unwrap().to_string();
    let got = h
        .get_authed(&cookie, &h.api(&format!("file?path={}", pct(&nested))))
        .await;
    assert_eq!(got.body, b"nested");

    // search finds it
    h.wait_index();
    let found = h.get_authed(&cookie, &h.api("search?q=caf")).await.json();
    assert_eq!(found["results"].as_array().unwrap().len(), 2, "{found}");

    // a ZIP keeps both, naming the bad byte %E9 so the two names cannot collide
    let res = h
        .post_json(
            &h.api("zip"),
            &serde_json::json!({"paths": ["share"], "name": "all"}).to_string(),
            &[("Cookie", &cookie)],
        )
        .await;
    assert_eq!(res.status, 200, "{}", res.text());
    let zip = h
        .get_authed(
            &cookie,
            &h.api(&format!("zip/{}", res.json()["zip_id"].as_str().unwrap())),
        )
        .await;
    let path = h.tmp.path().join("all.zip");
    fs::write(&path, &zip.body).unwrap();
    let names = zip_names(&path);
    assert!(names.contains(&"share/caf%E9.txt".to_string()), "{names:?}");
    assert!(
        names.contains(&"share/caf\u{e9}.txt".to_string()),
        "{names:?}"
    );
    assert!(
        names.contains(&"share/d%FFr/n%80.bin".to_string()),
        "{names:?}"
    );

    // the manifest lists every file with a vpath that can be fetched
    let manifest = h
        .get_authed(&cookie, &h.api("manifest?path=share"))
        .await
        .text();
    assert!(
        manifest
            .lines()
            .any(|l| l.contains("share/caf\u{FDD0}e9.txt")),
        "{manifest}"
    );

    // a hostile spelling of the escape resolves to nothing
    let bad = h
        .get_authed(
            &cookie,
            &h.api(&format!("file?path={}", pct("share/caf\u{FDD0}E9.txt"))),
        )
        .await;
    assert_eq!(bad.status, 404);
}

#[tokio::test]
async fn names_that_differ_only_in_case_are_separate_files() {
    let h = Harness::start(Options {
        setup: Some(|root| {
            fs::write(root.join("Case.txt"), "upper").unwrap();
            fs::write(root.join("case.txt"), "lower").unwrap();
        }),
        ..Options::default()
    })
    .await;
    // `hello.txt` etc. are always there; two extra files exist only on case-sensitive systems
    let count = fs::read_dir(&h.root)
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .to_lowercase()
                == "case.txt"
        })
        .count();
    if count != 2 {
        eprintln!("skipped: case-insensitive file system");
        return;
    }
    let cookie = h.login().await;
    for (name, body) in [("Case.txt", "upper"), ("case.txt", "lower")] {
        let res = h
            .get_authed(&cookie, &h.api(&format!("file?path=share/{name}")))
            .await;
        assert_eq!(res.status, 200, "{name}");
        assert_eq!(res.text(), body, "{name}");
    }
    let res = h
        .post_json(
            &h.api("zip"),
            r#"{"paths":["share/Case.txt","share/case.txt"]}"#,
            &[("Cookie", &cookie)],
        )
        .await;
    assert_eq!(res.status, 200, "{}", res.text());
    let zip = h
        .get_authed(
            &cookie,
            &h.api(&format!("zip/{}", res.json()["zip_id"].as_str().unwrap())),
        )
        .await;
    let path = h.tmp.path().join("case.zip");
    fs::write(&path, &zip.body).unwrap();
    // two different spellings: both are kept (a Mac/Windows receiver may collide on extraction)
    assert_eq!(zip_names(&path), ["Case.txt", "case.txt"]);
}

/// Runs on every OS (needs no unusual file names): hostile spellings of the
/// escape are plain 404s, never an error page, a traversal or a hidden file.
#[tokio::test]
async fn hostile_escape_spellings_are_404_over_http() {
    let h = Harness::start(Options::default()).await;
    let cookie = h.login().await;
    for bad in [
        "share/hello.txt\u{FDD0}2f..",
        "share/\u{FDD0}2eenv",
        "share/\u{FDD0}2e\u{FDD0}2e/share/hello.txt",
        "share/docs\u{FDD0}2freadme.md",
        "share/\u{FDD0}68ello.txt",
        "share/hello.txt\u{FDD0}",
        "share/\u{FDD0}00",
    ] {
        let res = h
            .get_authed(&cookie, &h.api(&format!("file?path={}", pct(bad))))
            .await;
        assert_eq!(res.status, 404, "{bad:?}");
        assert_eq!(res.error_code(), "not_found", "{bad:?}");
        let list = h
            .get_authed(&cookie, &h.api(&format!("list?path={}", pct(bad))))
            .await;
        assert_eq!(list.status, 404, "{bad:?}");
    }
    // the plain spelling works
    let ok = h
        .get_authed(&cookie, &h.api("file?path=share/hello.txt"))
        .await;
    assert_eq!(ok.body, b"hello world");
}

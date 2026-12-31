//! Linux file-system quirks (M8, ADR 0006): names that are not valid UTF-8 and
//! names that differ only in case.
//!
//! macOS file systems refuse non-UTF-8 names (`EILSEQ`) and are usually case
//! insensitive, so the tests that need such files create them and **skip with a
//! note when the OS cannot** (on Linux they must succeed: the helper asserts it).
//! The escape-form checks do not need such files and run everywhere.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]

use alchemydrop_core::{
    share::{Share, ShareOptions, ShareRegistry},
    vfs::{
        self,
        index::{live_search, IndexState, LIVE_BUDGET},
        names::ESCAPE,
        walk::Walker,
        EntryKind, PageRequest, Target, VfsError,
    },
};
use std::{
    ffi::OsStr,
    fs, io,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

fn raw(bytes: &[u8]) -> &OsStr {
    OsStr::from_bytes(bytes)
}

/// Writes `content` to a file whose name is `name` (raw bytes). Returns false
/// when the file system refuses the name (non-Linux hosts only).
fn try_write(dir: &Path, name: &[u8], content: &[u8]) -> bool {
    fs::create_dir_all(dir).unwrap();
    match fs::write(dir.join(raw(name)), content) {
        Ok(()) => true,
        Err(e) if !cfg!(target_os = "linux") && is_refused(&e) => false,
        Err(e) => panic!("cannot create {name:?}: {e}"),
    }
}

fn is_refused(e: &io::Error) -> bool {
    e.raw_os_error() == Some(libc::EILSEQ) || e.kind() == io::ErrorKind::InvalidInput
}

struct Fixture {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    share: Arc<Share>,
}

fn share_of(setup: impl FnOnce(&Path) -> bool) -> Option<Fixture> {
    let tmp = tempfile::Builder::new().prefix("m8").tempdir().unwrap();
    let root = tmp.path().join("share");
    fs::create_dir_all(&root).unwrap();
    if !setup(&root) {
        eprintln!("skipped: this file system refuses the test names");
        return None;
    }
    let (share, _) = ShareRegistry::new()
        .create(std::slice::from_ref(&root), ShareOptions::default())
        .unwrap();
    assert!(share.index.wait_built(Duration::from_secs(10)));
    assert_eq!(share.index.state(), IndexState::Ready);
    Some(Fixture {
        _tmp: tmp,
        root,
        share,
    })
}

fn entries(share: &Share, path: &str) -> Vec<(String, String)> {
    vfs::list(share, path, &PageRequest::default())
        .unwrap()
        .entries
        .into_iter()
        .map(|e| (e.name, e.vpath))
        .collect()
}

fn read_all(share: &Share, vpath: &str) -> Vec<u8> {
    let Target::Node(r) = vfs::resolve(share, vpath).unwrap() else {
        panic!("{vpath} is the root");
    };
    let (file, meta) = vfs::open_for_read(&r).unwrap();
    let mut buf = vec![0u8; usize::try_from(meta.len).unwrap()];
    alchemydrop_core::platform::read_exact_at(&file, &mut buf, 0).unwrap();
    buf
}

#[test]
fn non_utf8_names_list_resolve_and_serve_the_exact_bytes() {
    let Some(f) = share_of(|root| {
        let ok = try_write(root, b"caf\xe9.txt", b"latin-1 name");
        ok && try_write(root, "caf\u{e9}.txt".as_bytes(), b"utf-8 name")
            && try_write(
                &root.join(raw(b"dir-\xff\xfe")),
                b"inner \x80.bin",
                b"nested",
            )
            && try_write(root, b"plain.txt", b"plain")
    }) else {
        return;
    };

    let top = entries(&f.share, "share");
    // Both spellings of "café" are listed, shown alike but addressed differently.
    let cafes: Vec<_> = top.iter().filter(|(n, _)| n.starts_with("caf")).collect();
    assert_eq!(cafes.len(), 2, "{top:?}");
    let latin1 = cafes
        .iter()
        .find(|(n, _)| n.contains('\u{FFFD}'))
        .expect("lossy display name");
    let utf8 = cafes.iter().find(|(n, _)| n == "caf\u{e9}.txt").unwrap();
    assert_eq!(latin1.1, format!("share/caf{ESCAPE}e9.txt"));
    assert_eq!(utf8.1, "share/caf\u{e9}.txt");

    assert_eq!(read_all(&f.share, &latin1.1), b"latin-1 name");
    assert_eq!(read_all(&f.share, &utf8.1), b"utf-8 name");

    // A directory with invalid bytes: list into it and read the nested file.
    let dir = top.iter().find(|(n, _)| n.starts_with("dir-")).unwrap();
    assert_eq!(dir.0, "dir-\u{FFFD}\u{FFFD}");
    let inner = entries(&f.share, &dir.1);
    assert_eq!(inner.len(), 1);
    assert_eq!(read_all(&f.share, &inner[0].1), b"nested");
    let stat = vfs::stat(&f.share, &inner[0].1).unwrap();
    assert_eq!(stat.kind, EntryKind::File);
    assert_eq!(stat.name, inner[0].0);
    assert_eq!(stat.size, Some(6));

    // The vpath is plain UTF-8 text that round-trips through resolve().
    for (_, vpath) in &top {
        let Target::Node(r) = vfs::resolve(&f.share, vpath).unwrap() else {
            panic!()
        };
        assert_eq!(&r.vpath, vpath);
    }
    // A made-up spelling of an existing name does not resolve.
    assert!(matches!(
        vfs::resolve(&f.share, &format!("share/caf{ESCAPE}e8.txt")),
        Err(VfsError::NotFound)
    ));
}

#[test]
fn walker_search_and_index_see_non_utf8_names() {
    let Some(f) = share_of(|root| {
        try_write(root, b"report-\xe9.pdf", b"one") && try_write(root, b"report.pdf", b"two")
    }) else {
        return;
    };
    let walked: Vec<String> = Walker::new(&f.share, "")
        .unwrap()
        .map(|i| i.vpath)
        .collect();
    assert_eq!(walked.len(), 3, "{walked:?}");
    assert!(walked.contains(&format!("share/report-{ESCAPE}e9.pdf")));

    let hits = f.share.index.search("report", "", 10).results;
    assert_eq!(hits.len(), 2);
    let latin1 = hits.iter().find(|h| h.name.contains('\u{FFFD}')).unwrap();
    assert_eq!(latin1.vpath, format!("share/report-{ESCAPE}e9.pdf"));
    assert_eq!(read_all(&f.share, &latin1.vpath), b"one");

    let live = live_search(&f.share, "report", "", 10, LIVE_BUDGET).results;
    assert_eq!(live.len(), 2);
    assert!(live.iter().any(|h| h.vpath == latin1.vpath));
}

#[test]
fn hidden_and_junk_rules_apply_to_non_utf8_names_too() {
    let Some(f) = share_of(|root| {
        try_write(root, b".\xff-hidden", b"x")
            && try_write(root, b"ok-\xff", b"y")
            && try_write(&root.join(raw(b".trash-\xfe")), b"inside", b"z")
    }) else {
        return;
    };
    let names: Vec<String> = entries(&f.share, "share")
        .into_iter()
        .map(|e| e.0)
        .collect();
    assert_eq!(names, ["ok-\u{FFFD}"]);
    for escaped in [
        format!("share/.{ESCAPE}ff-hidden"),
        format!("share/{ESCAPE}2e{ESCAPE}ff-hidden"), // the dot spelled as an escape
        format!("share/.trash-{ESCAPE}fe/inside"),
    ] {
        assert!(
            matches!(vfs::resolve(&f.share, &escaped), Err(VfsError::NotFound)),
            "{escaped}"
        );
    }
}

/// Needs no unusual file names: hostile spellings of the escape never resolve.
#[test]
fn non_canonical_escapes_cannot_reach_anything() {
    let tmp = tempfile::Builder::new().prefix("m8").tempdir().unwrap();
    let root = tmp.path().join("share");
    fs::create_dir_all(root.join("docs")).unwrap();
    fs::write(root.join("docs/a.txt"), "a").unwrap();
    fs::write(root.join(".env"), "secret").unwrap();
    let (share, _) = ShareRegistry::new()
        .create(std::slice::from_ref(&root), ShareOptions::default())
        .unwrap();
    for bad in [
        format!("share/docs{ESCAPE}2fa.txt"),        // escaped '/'
        format!("share/{ESCAPE}2e{ESCAPE}2e/share"), // escaped ".."
        format!("share/{ESCAPE}2eenv"),              // escaped dot of ".env"
        format!("share/docs/{ESCAPE}61.txt"),        // an escaped 'a' (valid text must stay plain)
        format!("share/docs/a{ESCAPE}2e"),
        format!("share/{ESCAPE}"),
        format!("share/{ESCAPE}0"),
        format!("share/{ESCAPE}zz"),
        format!("share/{ESCAPE}00"),
    ] {
        assert!(
            matches!(vfs::resolve(&share, &bad), Err(VfsError::NotFound)),
            "{bad:?} must not resolve"
        );
        assert!(
            vfs::stat(&share, &bad).is_err()
                && vfs::list(&share, &bad, &PageRequest::default()).is_err(),
            "{bad:?}"
        );
    }
    // the plain spelling still works
    assert!(vfs::resolve(&share, "share/docs/a.txt").is_ok());
}

#[test]
fn case_sensitive_siblings_are_both_listed_and_served() {
    let Some(f) = share_of(|root| {
        fs::write(root.join("Report.txt"), "upper").unwrap();
        // On a case-insensitive file system this overwrites the first file.
        fs::write(root.join("report.txt"), "lower").unwrap();
        fs::read_dir(root).unwrap().count() == 2
    }) else {
        return;
    };
    let top = entries(&f.share, "share");
    assert_eq!(top.len(), 2, "{top:?}");
    assert_eq!(read_all(&f.share, "share/Report.txt"), b"upper");
    assert_eq!(read_all(&f.share, "share/report.txt"), b"lower");
    // search is case-insensitive and finds both
    assert_eq!(f.share.index.search("REPORT", "", 10).results.len(), 2);
    // a stable order, so paging never repeats or skips one of them
    let again = entries(&f.share, "share");
    assert_eq!(top, again);
    let walked: Vec<String> = Walker::new(&f.share, "share")
        .unwrap()
        .map(|i| i.vpath)
        .collect();
    assert_eq!(walked, ["share", "share/Report.txt", "share/report.txt"]);
    assert!(f.root.join("Report.txt").exists());
}

#[test]
fn linux_junk_is_excluded_everywhere() {
    let tmp = tempfile::Builder::new().prefix("m8").tempdir().unwrap();
    let root = tmp.path().join("share");
    fs::create_dir_all(root.join("lost+found")).unwrap();
    fs::write(root.join("lost+found/orphan"), "x").unwrap();
    fs::create_dir_all(root.join(".Trash-1000/files")).unwrap();
    fs::write(root.join(".Trash-1000/files/deleted.txt"), "x").unwrap();
    fs::write(root.join(".directory"), "[Settings]").unwrap(); // KDE folder settings
    fs::write(root.join("keep.txt"), "k").unwrap();
    let (share, _) = ShareRegistry::new()
        .create(std::slice::from_ref(&root), ShareOptions::default())
        .unwrap();
    let names: Vec<String> = entries(&share, "share").into_iter().map(|e| e.0).collect();
    assert_eq!(names, ["keep.txt"], "{names:?}");
    for p in [
        "share/lost+found",
        "share/lost+found/orphan",
        "share/.Trash-1000",
        "share/.Trash-1000/files/deleted.txt",
        "share/.directory",
    ] {
        assert!(vfs::resolve(&share, p).is_err(), "{p}");
    }
}

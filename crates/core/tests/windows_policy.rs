//! NTFS policy fixture (M9). **Windows only, and never run by the author**:
//! this file was written and cross-compiled (`cargo check --target
//! x86_64-pc-windows-msvc --all-targets`) on macOS. Run it on a real Windows
//! machine with `cargo test -p alchemydrop-core --test windows_policy` and
//! record the result in docs/manual-tests/windows.md.
//!
//! It creates, inside a temp directory, a hidden file, a system file, a
//! junction to an outside directory, a junction to `%SystemRoot%`, symlinks
//! (skipped with a message when the account may not create them), the junk
//! names, an alternate data stream, a 400+ character path and a case-only
//! alias collision, then asserts that every excluded entry is invisible and
//! unreachable through list, stat, resolve, open, the ZIP/manifest walker and
//! search, and that a swap to a junction between resolve and open is refused.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]

use alchemydrop_core::{
    platform::winrules,
    share::{Share, ShareOptions, ShareRegistry},
    vfs::{self, walk::Walker, EntryKind, PageRequest, Target, VfsError},
};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::Duration,
};

struct Fixture {
    tmp: tempfile::TempDir,
    root: PathBuf,
    share: Arc<Share>,
    /// Names (relative to the share) that must never be reachable.
    blocked: Vec<String>,
    deep: String,
}

fn write(path: &Path, content: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn attrib(flag: &str, path: &Path) {
    let status = Command::new("attrib").arg(flag).arg(path).status().unwrap();
    assert!(status.success(), "attrib {flag} {}", path.display());
}

/// `mklink /J` needs neither admin rights nor Developer Mode.
fn junction(link: &Path, target: &Path) {
    let out = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "mklink /J failed: {}",
        String::from_utf8_lossy(&out.stdout)
    );
}

/// The standard policy fixture. The share root is `<tmp>/share`.
fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("share");
    let outside = tmp.path().join("outside");
    write(&root.join("visible.txt"), "hello");
    write(&root.join("docs/readme.txt"), "readme");
    write(&outside.join("secret.txt"), "TOP SECRET");

    let mut blocked: Vec<String> = Vec::new();
    // attributes
    write(&root.join("hidden.txt"), "x");
    attrib("+h", &root.join("hidden.txt"));
    write(&root.join("system.txt"), "x");
    attrib("+s", &root.join("system.txt"));
    write(&root.join("hidden_dir/inside.txt"), "x");
    attrib("+h", &root.join("hidden_dir"));
    blocked.extend(
        [
            "hidden.txt",
            "system.txt",
            "hidden_dir",
            "hidden_dir/inside.txt",
        ]
        .map(String::from),
    );
    // junk names and dot names
    for junk in ["desktop.ini", "Thumbs.db", "~$lock.docx", ".env"] {
        write(&root.join(junk), "x");
        blocked.push(junk.to_string());
    }
    write(&root.join("$RECYCLE.BIN/entry"), "x");
    blocked.push("$RECYCLE.BIN".into());
    blocked.push("$RECYCLE.BIN/entry".into());
    // junctions: never followed, never listed
    junction(&root.join("junction_out"), &outside);
    blocked.push("junction_out".into());
    blocked.push("junction_out/secret.txt".into());
    let system_root = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
    junction(&root.join("junction_windows"), &system_root);
    blocked.push("junction_windows".into());
    blocked.push("junction_windows/win.ini".into());
    // symlinks need Developer Mode or elevation: best effort
    match std::os::windows::fs::symlink_file(root.join("visible.txt"), root.join("symlink_file")) {
        Ok(()) => blocked.push("symlink_file".into()),
        Err(e) => eprintln!("SKIP symlink_file: {e} (needs Developer Mode or admin)"),
    }
    match std::os::windows::fs::symlink_dir(&outside, root.join("symlink_dir")) {
        Ok(()) => {
            blocked.push("symlink_dir".into());
            blocked.push("symlink_dir/secret.txt".into());
        }
        Err(e) => eprintln!("SKIP symlink_dir: {e} (needs Developer Mode or admin)"),
    }
    // alternate data stream on a visible file
    fs::write(root.join("visible.txt:secret"), "stream data").unwrap();
    blocked.push("visible.txt:secret".into());
    blocked.push("visible.txt::$DATA:x".into());

    // 400+ characters below the share root, created with a verbatim path
    let deep = vec!["d".repeat(40); 10].join("\\");
    let verbatim_root = PathBuf::from(winrules::verbatim_path(&root.display().to_string()));
    fs::create_dir_all(verbatim_root.join(&deep)).unwrap();
    fs::write(verbatim_root.join(&deep).join("leaf.txt"), "deep leaf").unwrap();

    let reg = ShareRegistry::new();
    let (share, _token) = reg
        .create(std::slice::from_ref(&root), ShareOptions::default())
        .unwrap();
    Fixture {
        tmp,
        root,
        share,
        blocked,
        deep: deep.replace('\\', "/"),
    }
}

fn names(share: &Share, path: &str) -> Vec<String> {
    vfs::list(share, path, &PageRequest::default())
        .unwrap()
        .entries
        .into_iter()
        .map(|e| e.name)
        .collect()
}

#[test]
fn listing_shows_only_shareable_entries() {
    let f = fixture();
    let listed = names(&f.share, "share");
    for expected in ["docs", "visible.txt"] {
        assert!(listed.iter().any(|n| n == expected), "{listed:?}");
    }
    for name in &f.blocked {
        let top = name.split('/').next().unwrap();
        assert!(
            !listed.iter().any(|n| n == top),
            "{top} must not be listed: {listed:?}"
        );
    }
    // the stream is not a separate entry either
    assert!(!listed.iter().any(|n| n.contains(':')), "{listed:?}");
}

#[test]
fn excluded_entries_are_unreachable_everywhere() {
    let f = fixture();
    assert!(f.share.index.wait_built(Duration::from_secs(30)));

    let walked: Vec<String> = Walker::new(&f.share, "")
        .unwrap()
        .map(|i| i.vpath)
        .collect();
    let found: Vec<String> = f
        .share
        .index
        .search("secret", "", 100)
        .results
        .into_iter()
        .map(|e| e.vpath)
        .collect();
    assert!(
        found
            .iter()
            .all(|p| !p.contains("junction") && !p.contains("symlink")),
        "search followed a link: {found:?}"
    );

    for name in &f.blocked {
        let vpath = format!("share/{name}");
        assert!(
            matches!(vfs::resolve(&f.share, &vpath), Err(VfsError::NotFound)),
            "resolve {vpath}"
        );
        assert!(
            matches!(vfs::stat(&f.share, &vpath), Err(VfsError::NotFound)),
            "stat {vpath}"
        );
        assert!(
            matches!(
                vfs::list(&f.share, &vpath, &PageRequest::default()),
                Err(VfsError::NotFound)
            ),
            "list {vpath}"
        );
        assert!(
            !walked.iter().any(|w| w == &vpath),
            "the ZIP/manifest walker produced {vpath}"
        );
    }
    // nothing the walker produced lies below a link or a hidden directory
    for w in &walked {
        for bad in [
            "junction",
            "symlink",
            "hidden",
            "system",
            "$RECYCLE",
            "desktop.ini",
        ] {
            assert!(!w.contains(bad), "walker produced {w}");
        }
    }
}

#[test]
fn legitimate_paths_resolve_and_open() {
    let f = fixture();
    for (p, kind) in [
        ("share", EntryKind::Dir),
        ("share/visible.txt", EntryKind::File),
        ("share/docs/readme.txt", EntryKind::File),
    ] {
        match vfs::resolve(&f.share, p).unwrap() {
            Target::Node(r) => {
                assert_eq!(r.kind, kind, "{p}");
                if kind == EntryKind::File {
                    let (_file, meta) = vfs::open_for_read(&r).unwrap();
                    assert!(meta.len > 0);
                }
            }
            Target::Root => panic!("{p} resolved to the root"),
        }
    }
}

#[test]
fn a_path_of_more_than_400_characters_is_served() {
    let f = fixture();
    let vpath = format!("share/{}/leaf.txt", f.deep);
    assert!(vpath.len() > 400);
    let Target::Node(r) = vfs::resolve(&f.share, &vpath).unwrap() else {
        panic!("expected a node");
    };
    let (_file, meta) = vfs::open_for_read(&r).unwrap();
    assert_eq!(meta.len, 9);
    assert!(Walker::new(&f.share, "").unwrap().any(|i| i.vpath == vpath));
}

#[test]
fn a_swap_to_a_junction_between_resolve_and_open_is_refused() {
    let f = fixture();
    let Target::Node(resolved) = vfs::resolve(&f.share, "share/visible.txt").unwrap() else {
        panic!("expected a node");
    };
    assert!(
        vfs::open_for_read(&resolved).is_ok(),
        "untouched file opens"
    );

    // The file is replaced by a junction to a directory.
    fs::remove_file(f.root.join("visible.txt")).unwrap();
    junction(&f.root.join("visible.txt"), &f.tmp.path().join("outside"));
    assert!(
        matches!(vfs::open_for_read(&resolved), Err(VfsError::NotFound)),
        "junction swap of the file"
    );
}

#[test]
fn a_swap_of_a_parent_directory_for_a_junction_is_refused() {
    let f = fixture();
    let outside = f.tmp.path().join("outside2");
    write(&outside.join("readme.txt"), "not the shared file");
    let Target::Node(resolved) = vfs::resolve(&f.share, "share/docs/readme.txt").unwrap() else {
        panic!("expected a node");
    };
    fs::remove_dir_all(f.root.join("docs")).unwrap();
    junction(&f.root.join("docs"), &outside);
    // Same name below the junction, different file identity.
    assert!(
        matches!(vfs::open_for_read(&resolved), Err(VfsError::NotFound)),
        "parent junction swap"
    );
}

#[test]
fn a_file_replaced_by_another_file_is_refused() {
    let f = fixture();
    let Target::Node(resolved) = vfs::resolve(&f.share, "share/visible.txt").unwrap() else {
        panic!("expected a node");
    };
    fs::remove_file(f.root.join("visible.txt")).unwrap();
    write(&f.root.join("visible.txt"), "a different file");
    assert!(matches!(
        vfs::open_for_read(&resolved),
        Err(VfsError::NotFound)
    ));
}

#[test]
fn eight_dot_three_aliases_are_refused() {
    let f = fixture();
    write(&f.root.join("Long Directory Name/inner.txt"), "x");
    // `%~sI` expands to the short path, if the volume has short names.
    let out = Command::new("cmd")
        .args(["/C", "for", "%I", "in"])
        .arg(format!(
            "(\"{}\")",
            f.root.join("Long Directory Name").display()
        ))
        .args(["do", "@echo", "%~sI"])
        .output()
        .unwrap();
    let short_full = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let short = short_full
        .rsplit('\\')
        .next()
        .unwrap_or_default()
        .to_string();
    if !winrules::short_name_suspect(&short) {
        eprintln!("SKIP 8.3 test: no short name generated on this volume ({short_full:?})");
        return;
    }
    assert!(
        matches!(
            vfs::resolve(&f.share, &format!("share/{short}/inner.txt")),
            Err(VfsError::NotFound)
        ),
        "short name {short} must not resolve"
    );
    assert!(vfs::resolve(&f.share, "share/Long Directory Name/inner.txt").is_ok());
}

#[test]
fn aliases_that_differ_only_in_case_are_numbered() {
    let tmp = tempfile::tempdir().unwrap();
    let a = tmp.path().join("a/Photos");
    let b = tmp.path().join("b/photos");
    fs::create_dir_all(&a).unwrap();
    fs::create_dir_all(&b).unwrap();
    let reg = ShareRegistry::new();
    let (share, _t) = reg.create(&[a, b], ShareOptions::default()).unwrap();
    let aliases: Vec<&str> = share.roots.iter().map(|r| r.alias.as_str()).collect();
    assert_eq!(aliases, ["Photos", "photos (2)"]);
}

#[test]
fn sharing_a_junction_as_a_root_is_refused() {
    let f = fixture();
    let reg = ShareRegistry::new();
    assert!(reg
        .create(&[f.root.join("junction_out")], ShareOptions::default())
        .is_err());
    assert!(reg
        .create(&[f.root.join("hidden.txt")], ShareOptions::default())
        .is_err());
}

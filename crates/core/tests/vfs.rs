//! Policy and traversal tests for the virtual file system.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]

use alchemydrop_core::{
    share::{Share, ShareOptions, ShareRegistry},
    vfs::{self, EntryKind, PageRequest, SortKey, SortOrder, Target, VfsError},
};
use std::{
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};
use tempfile::TempDir;

/// Everything a test needs; `tmp` keeps the directory alive.
struct Fixture {
    tmp: TempDir,
    root: PathBuf,
    share: Arc<Share>,
}

fn write(path: &Path, content: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

/// Builds the standard policy fixture. The share root is `<tmp>/share`
/// (temp dir names themselves start with `.tmp`, which would be hidden).
fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("share");
    write(&root.join("a.txt"), "hello");
    write(&root.join("docs/readme.txt"), "readme");
    write(&root.join("docs/nested/deep.txt"), "deep");
    // hidden by name
    write(&root.join(".env"), "SECRET=1");
    write(&root.join(".git/config"), "[core]");
    write(&root.join(".hidden_dir/file"), "x");
    write(&root.join("docs/.hidden"), "x");
    write(&root.join(".DS_Store"), "x");
    write(&root.join("Thumbs.db"), "x");
    write(&root.join("desktop.ini"), "x");
    write(&root.join("~$lock.docx"), "x");
    // symlinks
    symlink(root.join("a.txt"), root.join("link_file")).unwrap();
    symlink(root.join("docs"), root.join("link_dir")).unwrap();
    symlink("/etc", root.join("link_out")).unwrap();
    symlink(root.join("does-not-exist"), root.join("dangling")).unwrap();
    // special file
    assert!(Command::new("mkfifo")
        .arg(root.join("pipe"))
        .status()
        .unwrap()
        .success());
    // OS hidden flag (macOS only)
    #[cfg(target_os = "macos")]
    {
        write(&root.join("flagged.txt"), "x");
        assert!(Command::new("chflags")
            .arg("hidden")
            .arg(root.join("flagged.txt"))
            .status()
            .unwrap()
            .success());
    }
    // a second root that is a single file
    write(&tmp.path().join("single.pdf"), "pdf");

    let reg = ShareRegistry::new();
    let (share, _token) = reg
        .create(
            &[root.clone(), tmp.path().join("single.pdf")],
            ShareOptions::default(),
        )
        .unwrap();
    Fixture { tmp, root, share }
}

fn names(share: &Share, path: &str) -> Vec<String> {
    let page = vfs::list(share, path, &PageRequest::default()).unwrap();
    page.entries.into_iter().map(|e| e.name).collect()
}

#[test]
fn root_lists_aliases() {
    let f = fixture();
    let mut got = names(&f.share, "");
    got.sort();
    assert_eq!(got, ["share", "single.pdf"]);
}

#[test]
fn listing_shows_only_shareable_entries() {
    let f = fixture();
    // directories first, then files, naturally sorted
    assert_eq!(names(&f.share, "share"), ["docs", "a.txt"]);
    assert_eq!(names(&f.share, "share/docs"), ["nested", "readme.txt"]);
}

#[test]
fn hidden_symlink_and_special_entries_are_unreachable() {
    let f = fixture();
    let blocked = [
        "share/.env",
        "share/.git",
        "share/.git/config",
        "share/.hidden_dir",
        "share/.hidden_dir/file",
        "share/docs/.hidden",
        "share/.DS_Store",
        "share/Thumbs.db",
        "share/desktop.ini",
        "share/~$lock.docx",
        "share/link_file",
        "share/link_dir",
        "share/link_dir/readme.txt",
        "share/link_out",
        "share/link_out/passwd",
        "share/dangling",
        "share/pipe",
        #[cfg(target_os = "macos")]
        "share/flagged.txt",
    ];
    for p in blocked {
        assert!(
            matches!(vfs::resolve(&f.share, p), Err(VfsError::NotFound)),
            "resolve {p}"
        );
        assert!(
            matches!(vfs::stat(&f.share, p), Err(VfsError::NotFound)),
            "stat {p}"
        );
        assert!(
            matches!(
                vfs::list(&f.share, p, &PageRequest::default()),
                Err(VfsError::NotFound)
            ),
            "list {p}"
        );
    }
}

#[test]
fn legitimate_paths_resolve() {
    let f = fixture();
    for (p, kind) in [
        ("share", EntryKind::Dir),
        ("share/a.txt", EntryKind::File),
        ("share/docs", EntryKind::Dir),
        ("share/docs/nested/deep.txt", EntryKind::File),
        ("single.pdf", EntryKind::File),
    ] {
        match vfs::resolve(&f.share, p).unwrap() {
            Target::Node(r) => assert_eq!(r.kind, kind, "{p}"),
            Target::Root => panic!("{p} resolved to the virtual root"),
        }
    }
    assert!(matches!(vfs::resolve(&f.share, "").unwrap(), Target::Root));
    // a single-file root has no children
    assert!(matches!(
        vfs::resolve(&f.share, "single.pdf/x"),
        Err(VfsError::NotFound)
    ));
    // a file is not a directory
    assert!(matches!(
        vfs::list(&f.share, "share/a.txt", &PageRequest::default()),
        Err(VfsError::NotFound)
    ));
}

#[test]
fn stat_reports_size_mime_and_kind() {
    let f = fixture();
    let e = vfs::stat(&f.share, "share/a.txt").unwrap();
    assert_eq!(
        (e.name.as_str(), e.size, e.kind),
        ("a.txt", Some(5), EntryKind::File)
    );
    assert_eq!(e.mime.as_deref(), Some("text/plain"));
    assert!(e.modified_ms.unwrap() > 0);
    let d = vfs::stat(&f.share, "share/docs").unwrap();
    assert_eq!((d.kind, d.size, d.mime), (EntryKind::Dir, None, None));
}

#[test]
fn traversal_corpus_is_always_not_found() {
    let f = fixture();
    let long_a = "a/".repeat(3000);
    let long_name = "x".repeat(5000);
    let corpus: Vec<String> = [
        "../",
        "..",
        "../..",
        "..%2f",
        "..%2F",
        "%2e%2e/",
        "%2e%2e%2f",
        "%252e%252e%252f",
        "....//",
        "....\\\\",
        "..\\",
        "..\\..\\",
        "%5c",
        "%5C..%5C",
        "/etc/passwd",
        "//etc/passwd",
        "C:\\Windows",
        "C:/Windows",
        "c:",
        "\\\\server\\share",
        "//server/share",
        "file:stream",
        "file:///etc/passwd",
        "/",
        "//",
        "share/..",
        "share/../..",
        "share/../../etc/passwd",
        "share/./a.txt",
        "share//a.txt",
        "share/a.txt/",
        "share/a.txt/.",
        "share/a.txt/..",
        "share/docs/../../etc/passwd",
        "share/docs/./../a.txt",
        "share/a.txt\0",
        "share/a.txt\0.png",
        "share/%00",
        "share/..%00/",
        "share/a.txt:stream",
        "share/a.txt::$DATA",
        "share/CON",
        "SHARE/a.txt",
        "Share/a.txt",
        "share /a.txt",
        "share\t/a.txt",
        "share/a.txt\n",
        "share/a.txt\r",
        "share/\u{2024}\u{2024}/x",
        "share/\u{ff0e}\u{ff0e}/x",
        "share/\u{202e}txt.a",
        "share/\u{0}",
        "share/\u{7f}",
        "\u{feff}share/a.txt",
        "~/..",
        "share/~root",
        "$HOME",
        "share/$(id)",
        "share/`id`",
        "share/*",
        "share/?",
        "share/a.txt?x=1",
        "share/a.txt#frag",
        "share/docs/..",
        "share/docs/../",
        "share/%2e%2e",
        "share/.%2e",
        "share/.../a.txt",
        "share/....",
        "share/. ",
        "share/ ..",
        "share/..\u{200b}",
    ]
    .into_iter()
    .map(str::to_string)
    .chain([long_a, long_name, format!("share/{}", "x".repeat(300))])
    .collect();
    assert!(corpus.len() >= 40);
    for p in &corpus {
        let shown: String = p.chars().take(60).collect();
        assert!(
            matches!(vfs::resolve(&f.share, p), Err(VfsError::NotFound)),
            "resolve {shown:?}"
        );
        assert!(
            matches!(vfs::stat(&f.share, p), Err(VfsError::NotFound)),
            "stat {shown:?}"
        );
        assert!(
            matches!(
                vfs::list(&f.share, p, &PageRequest::default()),
                Err(VfsError::NotFound)
            ),
            "list {shown:?}"
        );
    }
}

#[test]
fn open_for_read_detects_a_swapped_file() {
    let f = fixture();
    let Target::Node(resolved) = vfs::resolve(&f.share, "share/a.txt").unwrap() else {
        panic!("expected a node");
    };
    // untouched: opens fine
    let (_file, meta) = vfs::open_for_read(&resolved).unwrap();
    assert_eq!(meta.len, 5);

    // replaced by a symlink to another file between resolve and open
    fs::remove_file(f.root.join("a.txt")).unwrap();
    symlink(f.root.join("docs/readme.txt"), f.root.join("a.txt")).unwrap();
    assert!(
        matches!(vfs::open_for_read(&resolved), Err(VfsError::NotFound)),
        "symlink swap"
    );

    // replaced by a different regular file (new inode)
    fs::remove_file(f.root.join("a.txt")).unwrap();
    write(&f.root.join("a.txt"), "different inode");
    assert!(
        matches!(vfs::open_for_read(&resolved), Err(VfsError::NotFound)),
        "inode swap"
    );
}

#[test]
fn open_for_read_refuses_directories() {
    let f = fixture();
    let Target::Node(resolved) = vfs::resolve(&f.share, "share/docs").unwrap() else {
        panic!("expected a node");
    };
    assert!(matches!(
        vfs::open_for_read(&resolved),
        Err(VfsError::NotFound)
    ));
}

#[test]
fn replacing_a_share_root_is_detected() {
    let f = fixture();
    let single = f.tmp.path().join("single.pdf");
    fs::remove_file(&single).unwrap();
    write(&single, "new file, new inode");
    assert!(matches!(
        vfs::resolve(&f.share, "single.pdf"),
        Err(VfsError::NotFound)
    ));
    let root_entries = names(&f.share, "");
    assert_eq!(
        root_entries,
        ["share"],
        "a swapped root disappears from the root listing"
    );
}

fn many_files(f: &Fixture, n: usize) {
    for i in 0..n {
        write(&f.root.join(format!("big/file{i}.txt")), &"x".repeat(i % 7));
    }
}

#[test]
fn pagination_walks_every_entry_once() {
    let f = fixture();
    many_files(&f, 25);
    let mut seen = Vec::new();
    let mut cursor = None;
    loop {
        let page = vfs::list(
            &f.share,
            "share/big",
            &PageRequest {
                cursor: cursor.clone(),
                limit: Some(10),
                ..PageRequest::default()
            },
        )
        .unwrap();
        assert_eq!(page.total, 25);
        seen.extend(page.entries.iter().map(|e| e.name.clone()));
        match page.next_cursor {
            Some(c) => cursor = Some(c),
            None => break,
        }
    }
    assert_eq!(seen.len(), 25);
    // natural order: file2 before file10
    let pos = |n: &str| seen.iter().position(|s| s == n).unwrap();
    assert!(pos("file2.txt") < pos("file10.txt"));
    let mut dedup = seen.clone();
    dedup.sort();
    dedup.dedup();
    assert_eq!(dedup.len(), 25);
}

#[test]
fn stale_and_garbage_cursors_are_rejected() {
    let f = fixture();
    many_files(&f, 25);
    let first = vfs::list(
        &f.share,
        "share/big",
        &PageRequest {
            limit: Some(10),
            ..PageRequest::default()
        },
    )
    .unwrap();
    let cursor = first.next_cursor.unwrap();
    // directory changes → cursor is stale
    write(&f.root.join("big/new.txt"), "x");
    let err = vfs::list(
        &f.share,
        "share/big",
        &PageRequest {
            cursor: Some(cursor.clone()),
            limit: Some(10),
            ..PageRequest::default()
        },
    )
    .unwrap_err();
    assert!(matches!(err, VfsError::StaleCursor), "{err:?}");
    // changing the sort also invalidates it
    let err = vfs::list(
        &f.share,
        "share/big",
        &PageRequest {
            cursor: Some(cursor),
            sort: SortKey::Size,
            ..PageRequest::default()
        },
    );
    assert!(matches!(
        err,
        Err(VfsError::StaleCursor | VfsError::BadCursor)
    ));
    assert!(matches!(
        vfs::list(
            &f.share,
            "share/big",
            &PageRequest {
                cursor: Some("%%%".into()),
                ..PageRequest::default()
            }
        ),
        Err(VfsError::BadCursor)
    ));
}

#[test]
fn sorting_by_size_and_date_with_dirs_first() {
    let f = fixture();
    write(&f.root.join("sorted/small.txt"), "1");
    write(&f.root.join("sorted/large.txt"), "123456789");
    write(&f.root.join("sorted/medium.txt"), "12345");
    fs::create_dir_all(f.root.join("sorted/zdir")).unwrap();
    let list = |sort, order| {
        vfs::list(
            &f.share,
            "share/sorted",
            &PageRequest {
                sort,
                order,
                ..PageRequest::default()
            },
        )
        .unwrap()
        .entries
        .into_iter()
        .map(|e| e.name)
        .collect::<Vec<_>>()
    };
    assert_eq!(
        list(SortKey::Size, SortOrder::Asc),
        ["zdir", "small.txt", "medium.txt", "large.txt"]
    );
    assert_eq!(
        list(SortKey::Size, SortOrder::Desc),
        ["zdir", "large.txt", "medium.txt", "small.txt"]
    );
    assert_eq!(
        list(SortKey::Name, SortOrder::Desc),
        ["zdir", "small.txt", "medium.txt", "large.txt"]
    );
    let by_date = list(SortKey::Modified, SortOrder::Asc);
    assert_eq!(by_date.len(), 4);
    assert_eq!(by_date[0], "zdir");
}

#[test]
fn big_directories_list_quickly() {
    let f = fixture();
    let dir = f.root.join("huge");
    fs::create_dir_all(&dir).unwrap();
    for i in 0..5000 {
        fs::File::create(dir.join(format!("f{i:05}.bin"))).unwrap();
    }
    let started = std::time::Instant::now();
    let page = vfs::list(
        &f.share,
        "share/huge",
        &PageRequest {
            limit: Some(1000),
            ..PageRequest::default()
        },
    )
    .unwrap();
    assert_eq!(page.total, 5000);
    assert_eq!(page.entries.len(), 1000);
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
}

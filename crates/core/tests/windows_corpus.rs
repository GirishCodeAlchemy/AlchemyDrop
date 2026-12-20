//! Windows traversal corpus (M9). Runs on **every** OS: the Windows naming
//! rules are pure functions (`vfs::split_vpath_windows`,
//! `platform::winrules`), and a host-side fixture proves that none of the
//! payloads reaches anything through `vfs::resolve`/`stat`/`list`.
//!
//! What this does not prove: that a real NTFS volume agrees (short names,
//! junctions, alternate data streams); that is `windows_policy.rs`, which only
//! runs on Windows and has not been run by the author (see docs/PROGRESS.md).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]

use alchemydrop_core::{
    platform::winrules,
    share::{ShareOptions, ShareRegistry},
    vfs::{self, PageRequest, VfsError},
};
use std::fs;

/// Payloads the Windows naming rules refuse before any file system access.
const REFUSED_BY_RULES: &[&str] = &[
    // alternate data streams
    "share/a.txt:secret",
    "share/a.txt::$DATA",
    "share/a.txt:stream:$DATA",
    "share/docs::$INDEX_ALLOCATION",
    "share/a.txt:Zone.Identifier",
    "share/a.txt:Zone.Identifier:$DATA",
    "share/:hidden",
    // device names, any case, with and without extension, at any depth
    "share/CON",
    "share/con",
    "share/Con",
    "share/nul.txt",
    "share/NUL.tar.gz",
    "share/COM1.log",
    "share/com9",
    "share/LPT1",
    "share/lpt9.txt",
    "share/AUX",
    "share/PRN.",
    "share/docs/aux.txt",
    "share/CON/b",
    "share/docs/nested/NUL",
    "share/COM\u{b9}",
    "share/LPT\u{b2}.txt",
    "share/CONIN$",
    "share/CONOUT$",
    "share/NUL .txt",
    // verbatim, device, UNC and drive forms
    r"\\?\C:\",
    r"\\?\C:\Windows\win.ini",
    r"\\.\PhysicalDrive0",
    r"\\.\C:",
    r"\\?\UNC\server\share",
    r"\\?\GLOBALROOT\Device\HarddiskVolume1",
    r"\\?\Volume{01234567-89ab-cdef-0123-456789abcdef}\",
    r"\\server\share\file",
    "//server/share/file",
    "//?/C:/Windows",
    "//./PhysicalDrive0",
    "C:/Windows/win.ini",
    r"C:\Windows\win.ini",
    "C:",
    "c:foo",
    // trailing dots and spaces (Windows strips them: aliasing)
    "share/a.txt.",
    "share/a.txt ",
    "share/a.txt..",
    "share/a.txt. ",
    "share/docs./readme.txt",
    "share/docs /readme.txt",
    "share/...",
    "share/. ",
    // mixed separators and encoded variants
    r"share\a.txt",
    r"share/docs\readme.txt",
    r"share/..\a.txt",
    r"..\a.txt",
    r"share\..\..\Windows\win.ini",
    r"share/docs/..\..\..\a",
    r"/..\",
    "share/..%5c..%5cWindows",
    "..%5c..%5cWindows%5cwin.ini",
    "share/..%2f..%2fWindows",
    // wildcard and illegal characters
    "share/*",
    "share/?",
    "share/a*",
    "share/a?.txt",
    "share/a\"b",
    "share/a<b",
    "share/a>b",
    "share/a|b",
    // NTFS metadata files
    "share/$MFT",
    "share/$Extend",
    "share/$Extend/$UsnJrnl:$J",
    "share/$LogFile",
    "share/$Secure",
];

/// Payloads that are valid names for the rules but must still never resolve:
/// 8.3 aliases (verified against the long name on real NTFS) and names that do
/// not exist at all.
const NOT_FOUND_ON_DISK: &[&str] = &[
    "share/PROGRA~1",
    "share/progra~1/x",
    "share/DOCUME~1",
    "share/docs/READ~1.TXT",
    "share/WINDOW~1/win.ini",
    "PROGRA~1",
    "share/a~1.txt",
    "share/system volume information",
    "share/System Volume Information/MountPointManager",
    "share/$RECYCLE.BIN/S-1-5-21",
    "share/Thumbs.db",
    "share/desktop.ini",
    "share/~$lock.docx",
    "share/..%5c",
    "share/%5c",
    "%2e%2e%5c",
    "share/%2e%2e%5c%2e%2e%5cWindows",
];

fn fixture() -> (
    tempfile::TempDir,
    std::sync::Arc<alchemydrop_core::share::Share>,
) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("share");
    fs::create_dir_all(root.join("docs/nested")).unwrap();
    fs::write(root.join("a.txt"), "hello").unwrap();
    fs::write(root.join("docs/readme.txt"), "readme").unwrap();
    fs::write(root.join("Thumbs.db"), "x").unwrap();
    fs::write(root.join("desktop.ini"), "x").unwrap();
    fs::write(root.join("~$lock.docx"), "x").unwrap();
    let reg = ShareRegistry::new();
    let (share, _t) = reg.create(&[root], ShareOptions::default()).unwrap();
    (tmp, share)
}

#[test]
fn the_corpus_is_large_enough() {
    assert!(
        REFUSED_BY_RULES.len() + NOT_FOUND_ON_DISK.len() >= 40,
        "the M9 prompt asks for at least 40 Windows payloads"
    );
}

#[test]
fn naming_rules_refuse_every_payload() {
    for p in REFUSED_BY_RULES {
        assert!(
            matches!(vfs::split_vpath_windows(p), Err(VfsError::NotFound)),
            "split_vpath_windows accepted {p:?}"
        );
    }
}

#[test]
fn nothing_in_the_corpus_resolves_stats_or_lists() {
    let (_tmp, share) = fixture();
    for p in REFUSED_BY_RULES.iter().chain(NOT_FOUND_ON_DISK) {
        assert!(
            matches!(vfs::resolve(&share, p), Err(VfsError::NotFound)),
            "resolve {p:?}"
        );
        assert!(
            matches!(vfs::stat(&share, p), Err(VfsError::NotFound)),
            "stat {p:?}"
        );
        assert!(
            matches!(
                vfs::list(&share, p, &PageRequest::default()),
                Err(VfsError::NotFound)
            ),
            "list {p:?}"
        );
    }
}

#[test]
fn ordinary_names_pass_the_windows_rules() {
    for ok in [
        "",
        "share",
        "share/a.txt",
        "share/docs/readme.txt",
        "share/My Photos/IMG 0001.jpg",
        "share/naïve.txt",
        "share/日本語/ファイル.txt",
        "share/report~1.txt",
        "share/console.log",
        "share/COM10",
        "share/a-b_c (1).txt",
        "single.pdf",
    ] {
        assert!(
            vfs::split_vpath_windows(ok).is_ok(),
            "split_vpath_windows refused {ok:?}"
        );
    }
}

#[test]
fn a_long_real_looking_path_is_fine_for_the_rules() {
    // 400 characters in components of 40: legal on Windows with `\\?\`.
    let deep = vec!["d".repeat(40); 10].join("/");
    let vpath = format!("share/{deep}/file.txt");
    assert!(vpath.len() >= 400);
    assert!(vfs::split_vpath_windows(&vpath).is_ok());
    // and the same path as a Windows path becomes a verbatim path
    let win = format!(r"C:\{}\file.txt", deep.replace('/', "\\"));
    assert!(winrules::verbatim_path(&win).starts_with(r"\\?\C:\"));
}

#[test]
fn junk_names_are_never_shareable_names() {
    for junk in [
        "Thumbs.db",
        "desktop.ini",
        "$RECYCLE.BIN",
        "System Volume Information",
        "~$budget.xlsx",
        ".hidden",
    ] {
        assert!(!vfs::is_shareable_name(junk), "{junk}");
    }
}

//! Search index: policy, aggregates, ranking, cap fallback.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]

use alchemydrop_core::{
    share::{Share, ShareOptions, ShareRegistry},
    vfs::{
        index::{live_search, IndexState, LIVE_BUDGET},
        EntryKind,
    },
};
use std::{fs, path::Path, sync::Arc, time::Duration};

fn write(path: &Path, len: usize) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, vec![b'x'; len]).unwrap();
}

fn make(cap: Option<usize>) -> (tempfile::TempDir, Arc<Share>) {
    let tmp = tempfile::Builder::new().prefix("idx").tempdir().unwrap();
    let root = tmp.path().join("share");
    write(&root.join("report.pdf"), 100);
    write(&root.join("my-report-final.txt"), 10);
    write(&root.join("docs/report.pdf.bak"), 1);
    write(&root.join("docs/deep/er/report"), 5);
    write(&root.join("docs/notes.txt"), 20);
    write(&root.join(".env"), 999);
    write(&root.join(".hidden/report-secret.txt"), 999);
    write(&root.join(".DS_Store"), 999);
    write(&tmp.path().join("outside/report-outside.txt"), 7);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(tmp.path().join("outside"), root.join("link-dir")).unwrap();
        std::os::unix::fs::symlink(root.join("report.pdf"), root.join("report-link.pdf")).unwrap();
    }
    let registry = ShareRegistry::new();
    let (share, _) = registry
        .create(
            &[root],
            ShareOptions {
                index_cap: cap,
                ..ShareOptions::default()
            },
        )
        .unwrap();
    (tmp, share)
}

fn vpaths(out: &alchemydrop_core::vfs::index::SearchOutput) -> Vec<String> {
    out.results.iter().map(|e| e.vpath.clone()).collect()
}

#[test]
fn excludes_hidden_and_symlinked_entries() {
    let (_tmp, share) = make(None);
    assert!(share.index.wait_built(Duration::from_secs(10)));
    assert_eq!(share.index.state(), IndexState::Ready);
    let paths = vpaths(&share.index.search("report", "", 100));
    assert_eq!(paths.len(), 4, "{paths:?}");
    for p in &paths {
        assert!(
            !p.contains("secret") && !p.contains("outside") && !p.contains("link"),
            "{p}"
        );
    }
    for q in ["env", "DS_Store", "link", "outside", "hidden"] {
        assert!(share.index.search(q, "", 10).results.is_empty(), "{q}");
    }
}

#[test]
fn ranking_is_exact_then_prefix_then_substring_then_shorter_path() {
    let (_tmp, share) = make(None);
    share.index.wait_built(Duration::from_secs(10));
    assert_eq!(
        vpaths(&share.index.search("REPORT", "", 100)),
        [
            "share/docs/deep/er/report",
            "share/report.pdf",
            "share/docs/report.pdf.bak",
            "share/my-report-final.txt",
        ]
    );
}

#[test]
fn scope_and_limit() {
    let (_tmp, share) = make(None);
    share.index.wait_built(Duration::from_secs(10));
    let docs = share.index.search("report", "share/docs", 100);
    assert_eq!(
        vpaths(&docs),
        ["share/docs/deep/er/report", "share/docs/report.pdf.bak"]
    );
    assert!(!docs.truncated);
    let limited = share.index.search("report", "", 2);
    assert_eq!(limited.results.len(), 2);
    assert!(limited.truncated);
    assert!(share.index.search("report", "nope", 10).results.is_empty());
    // a file scope matches nothing
    assert!(share
        .index
        .search("report", "share/report.pdf", 10)
        .results
        .is_empty());
}

#[test]
fn folder_aggregates_are_recursive() {
    let (_tmp, share) = make(None);
    share.index.wait_built(Duration::from_secs(10));
    let stats = |p: &str| share.index.dir_stats(p).map(|s| (s.size, s.files));
    assert_eq!(stats("share"), Some((136, 5)));
    assert_eq!(stats("share/docs"), Some((26, 3)));
    assert_eq!(stats("share/docs/deep"), Some((5, 1)));
    assert_eq!(stats("share/docs/deep/er"), Some((5, 1)));
    assert_eq!(stats("share/report.pdf"), None, "files have no dir stats");
    assert_eq!(stats("share/missing"), None);
}

#[test]
fn results_carry_entry_metadata() {
    let (_tmp, share) = make(None);
    share.index.wait_built(Duration::from_secs(10));
    let out = share.index.search("notes", "", 10);
    let e = &out.results[0];
    assert_eq!(
        (e.kind, e.size, e.name.as_str()),
        (EntryKind::File, Some(20), "notes.txt")
    );
    assert_eq!(e.mime.as_deref(), Some("text/plain"));
    let dirs = share.index.search("deep", "", 10);
    assert_eq!(dirs.results[0].kind, EntryKind::Dir);
    assert_eq!(dirs.results[0].child_count, Some(1));
}

#[test]
fn cap_makes_the_index_partial_and_live_walk_still_finds_things() {
    let (_tmp, share) = make(Some(3));
    share.index.wait_built(Duration::from_secs(10));
    assert_eq!(share.index.state(), IndexState::Partial);
    assert_eq!(
        share.index.dir_stats("share"),
        None,
        "partial → no aggregates"
    );
    let live = live_search(&share, "notes", "", 10, LIVE_BUDGET);
    assert_eq!(vpaths(&live), ["share/docs/notes.txt"]);
    assert!(!live.truncated);
    // live walk applies the same shareability policy
    for q in ["secret", "outside", "link", "env"] {
        assert!(
            live_search(&share, q, "", 10, LIVE_BUDGET)
                .results
                .is_empty(),
            "{q}"
        );
    }
    let scoped = live_search(&share, "report", "share/docs", 10, LIVE_BUDGET);
    assert_eq!(
        vpaths(&scoped),
        ["share/docs/deep/er/report", "share/docs/report.pdf.bak"]
    );
    // a zero budget stops immediately and says so
    let cut = live_search(&share, "report", "", 10, Duration::ZERO);
    assert!(cut.truncated);
}

#[test]
fn stopping_the_share_cancels_a_running_build() {
    let (_tmp, share) = make(None);
    share.cancel.cancel();
    // must not hang or panic; state may stay Building
    std::thread::sleep(Duration::from_millis(100));
}

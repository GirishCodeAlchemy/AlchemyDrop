//! Background search index with per-directory aggregates.
//!
//! The index is a compact tree: every node stores its parent, its name and
//! (for directories) a contiguous, name-sorted run of children, so lookups by
//! virtual path are a binary search per component and no per-node `HashMap`
//! is needed. Node `0` is the virtual root whose children are the share roots.
//!
//! It is built by one background thread per share (and rebuilt, rate-limited,
//! when a listing notices a directory whose mtime changed). Every entry goes
//! through [`super::is_shareable`], so hidden files and symlinks are never
//! indexed. Above the entry cap the index is [`IndexState::Partial`] and search
//! falls back to a bounded live walk ([`live_search`]).

use super::{is_shareable, kind_of, mtime_ms, names, Entry, EntryKind, Target};
use crate::share::{Share, ShareRoot};
use std::{
    borrow::Cow,
    collections::VecDeque,
    ffi::OsString,
    fs,
    path::PathBuf,
    sync::{
        atomic::{AtomicU8, Ordering},
        Arc, Mutex, RwLock,
    },
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

/// Default maximum number of indexed entries.
pub const DEFAULT_INDEX_CAP: usize = 1_000_000;
/// Time budget of the live-walk fallback.
pub const LIVE_BUDGET: Duration = Duration::from_secs(2);
/// Minimum time between two automatic rebuilds.
const REBUILD_COOLDOWN: Duration = Duration::from_secs(30);
/// Longest accepted search query (characters).
pub const MAX_QUERY_LEN: usize = 128;
/// Matches collected before ranking (bounds memory for one-letter queries).
const MAX_COLLECTED: usize = 50_000;

/// Lifecycle of the index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexState {
    /// The first walk is still running.
    Building,
    /// Complete.
    Ready,
    /// The entry cap was hit; search uses the live-walk fallback.
    Partial,
}

impl IndexState {
    /// Wire name used by the API.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Building => "building",
            Self::Ready => "ready",
            Self::Partial => "partial",
        }
    }

    fn encode(self) -> u8 {
        match self {
            Self::Building => 0,
            Self::Ready => 1,
            Self::Partial => 2,
        }
    }

    fn decode(v: u8) -> Self {
        match v {
            1 => Self::Ready,
            2 => Self::Partial,
            _ => Self::Building,
        }
    }
}

/// Recursive totals of a directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirStats {
    /// Sum of all file sizes below the directory.
    pub size: u64,
    /// Number of files below the directory.
    pub files: u32,
}

#[derive(Debug)]
struct Node {
    parent: u32,
    first_child: u32,
    child_len: u32,
    kind: EntryKind,
    /// Files: own size. Directories: recursive total.
    size: u64,
    /// Directories: recursive file count.
    files: u32,
    mtime_ms: i64,
    name: Box<str>,
}

#[derive(Debug, Default)]
struct Tree {
    nodes: Vec<Node>,
}

impl Tree {
    fn children(&self, idx: u32) -> &[Node] {
        let n = &self.nodes[idx as usize];
        let start = n.first_child as usize;
        &self.nodes[start..start + n.child_len as usize]
    }

    fn find(&self, comps: &[&str]) -> Option<u32> {
        let mut cur = 0u32;
        for comp in comps {
            let node = self.nodes.get(cur as usize)?;
            if node.kind != EntryKind::Dir {
                return None;
            }
            let start = node.first_child as usize;
            let kids = self.children(cur);
            let pos = kids.binary_search_by(|k| (*k.name).cmp(*comp)).ok()?;
            cur = u32::try_from(start + pos).ok()?;
        }
        Some(cur)
    }

    fn vpath(&self, mut idx: u32) -> String {
        let mut parts: Vec<&str> = Vec::new();
        while idx != 0 {
            let n = &self.nodes[idx as usize];
            parts.push(&n.name);
            idx = n.parent;
        }
        parts.reverse();
        parts.join("/")
    }

    /// Name shown to people and matched by search: top-level aliases are plain
    /// text, deeper names are vpath components that may carry escapes.
    fn display_name(node: &Node) -> Cow<'_, str> {
        if node.parent == 0 {
            Cow::Borrowed(&node.name)
        } else {
            names::display_component(&node.name)
        }
    }

    fn is_within(&self, mut idx: u32, scope: u32) -> bool {
        loop {
            if idx == scope {
                return true;
            }
            if idx == 0 {
                return false;
            }
            idx = self.nodes[idx as usize].parent;
        }
    }
}

/// One search result.
pub type Hit = Entry;

/// Output of [`SearchIndex::search`] and [`live_search`].
#[derive(Debug, Default)]
pub struct SearchOutput {
    /// Ranked results.
    pub results: Vec<Hit>,
    /// More matches exist than were returned (or the time budget ran out).
    pub truncated: bool,
}

/// The per-share search index.
#[derive(Debug)]
pub struct SearchIndex {
    tree: RwLock<Tree>,
    state: AtomicU8,
    cap: usize,
    roots: Vec<ShareRoot>,
    cancel: CancellationToken,
    last_build: Mutex<Instant>,
    building: Mutex<bool>,
}

impl SearchIndex {
    /// Creates an empty index in the `Building` state. Call [`Self::start`].
    #[must_use]
    pub fn new(roots: Vec<ShareRoot>, cap: usize, cancel: CancellationToken) -> Arc<Self> {
        Arc::new(Self {
            tree: RwLock::new(Tree::default()),
            state: AtomicU8::new(IndexState::Building.encode()),
            cap: cap.max(1),
            roots,
            cancel,
            last_build: Mutex::new(Instant::now()),
            building: Mutex::new(false),
        })
    }

    /// Current state.
    #[must_use]
    pub fn state(&self) -> IndexState {
        IndexState::decode(self.state.load(Ordering::Acquire))
    }

    /// Starts the (re)build on a background thread. Does nothing if a build is
    /// already running.
    pub fn start(self: &Arc<Self>) {
        {
            let Ok(mut running) = self.building.lock() else {
                return;
            };
            if *running {
                return;
            }
            *running = true;
        }
        let this = Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name("ad-index".into())
            .spawn(move || {
                let (tree, partial) = build(&this.roots, this.cap, &this.cancel);
                if !this.cancel.is_cancelled() {
                    if let Ok(mut guard) = this.tree.write() {
                        *guard = tree;
                    }
                    let state = if partial {
                        IndexState::Partial
                    } else {
                        IndexState::Ready
                    };
                    this.state.store(state.encode(), Ordering::Release);
                }
                if let Ok(mut t) = this.last_build.lock() {
                    *t = Instant::now();
                }
                if let Ok(mut running) = this.building.lock() {
                    *running = false;
                }
            });
        if spawned.is_err() {
            if let Ok(mut running) = self.building.lock() {
                *running = false;
            }
            tracing::warn!("could not start the index thread");
        }
    }

    /// Blocks until the first build has finished (tests).
    pub fn wait_built(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if self.state() != IndexState::Building {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    /// Recursive totals for the directory at `vpath`, if the index is complete.
    #[must_use]
    pub fn dir_stats(&self, vpath: &str) -> Option<DirStats> {
        if self.state() != IndexState::Ready {
            return None;
        }
        let comps: Vec<&str> = vpath.split('/').filter(|c| !c.is_empty()).collect();
        let tree = self.tree.read().ok()?;
        let idx = tree.find(&comps)?;
        let n = &tree.nodes[idx as usize];
        (n.kind == EntryKind::Dir).then_some(DirStats {
            size: n.size,
            files: n.files,
        })
    }

    /// Compares the directory's current mtime with the indexed one and
    /// schedules a rebuild (at most every 30 s) when they differ.
    pub fn note_dir_mtime(self: &Arc<Self>, vpath: &str, current_ms: Option<i64>) {
        let Some(current) = current_ms else { return };
        if self.state() == IndexState::Building {
            return;
        }
        let comps: Vec<&str> = vpath.split('/').filter(|c| !c.is_empty()).collect();
        let stale = {
            let Ok(tree) = self.tree.read() else { return };
            tree.find(&comps)
                .is_some_and(|i| tree.nodes[i as usize].mtime_ms != current)
        };
        if !stale {
            return;
        }
        let cooled = self
            .last_build
            .lock()
            .is_ok_and(|t| t.elapsed() >= REBUILD_COOLDOWN);
        if cooled {
            self.start();
        }
    }

    /// Case-insensitive substring search below `scope` (`""` = everywhere).
    ///
    /// Ranking: exact name, then prefix, then substring; ties broken by
    /// shorter path, then path order.
    #[must_use]
    pub fn search(&self, query: &str, scope: &str, limit: usize) -> SearchOutput {
        let needle = query.to_lowercase();
        let comps: Vec<&str> = scope.split('/').filter(|c| !c.is_empty()).collect();
        let Ok(tree) = self.tree.read() else {
            return SearchOutput::default();
        };
        let Some(scope_idx) = tree.find(&comps) else {
            return SearchOutput::default();
        };
        let mut found: Vec<(u8, usize, u32)> = Vec::new();
        let mut overflow = false;
        for (i, node) in tree.nodes.iter().enumerate().skip(1) {
            let Some(rank) = rank_name(&Tree::display_name(node), &needle) else {
                continue;
            };
            let Ok(idx) = u32::try_from(i) else { break };
            if scope_idx != 0 && (idx == scope_idx || !tree.is_within(idx, scope_idx)) {
                continue;
            }
            if found.len() >= MAX_COLLECTED {
                overflow = true;
                break;
            }
            found.push((rank, depth_len(&tree, idx), idx));
        }
        found.sort_by_key(|&(rank, len, idx)| (rank, len, idx));
        let truncated = overflow || found.len() > limit;
        found.truncate(limit);
        let results = found
            .into_iter()
            .map(|(_, _, idx)| hit_from(&tree, idx))
            .collect();
        SearchOutput { results, truncated }
    }
}

fn depth_len(tree: &Tree, mut idx: u32) -> usize {
    let mut len = 0;
    while idx != 0 {
        let n = &tree.nodes[idx as usize];
        len += n.name.len() + 1;
        idx = n.parent;
    }
    len
}

fn hit_from(tree: &Tree, idx: u32) -> Hit {
    let n = &tree.nodes[idx as usize];
    let is_file = n.kind == EntryKind::File;
    let shown = Tree::display_name(n);
    Entry {
        name: shown.to_string(),
        vpath: tree.vpath(idx),
        kind: n.kind,
        size: Some(n.size),
        modified_ms: Some(n.mtime_ms),
        mime: is_file.then(|| mime_of(&shown)),
        child_count: (!is_file).then_some(n.files),
        // The compact index does not keep the placeholder flag; listings do.
        cloud: false,
    }
}

fn mime_of(name: &str) -> String {
    mime_guess::from_path(name)
        .first_or_octet_stream()
        .essence_str()
        .to_string()
}

/// `0` exact, `1` prefix, `2` substring; `None` when `needle` is absent.
/// `needle` must already be lower-case.
fn rank_name(name: &str, needle: &str) -> Option<u8> {
    if name.is_ascii() && needle.is_ascii() {
        let h = name.as_bytes();
        let n = needle.as_bytes();
        if n.len() > h.len() {
            return None;
        }
        if h.eq_ignore_ascii_case(n) {
            return Some(0);
        }
        if h[..n.len()].eq_ignore_ascii_case(n) {
            return Some(1);
        }
        return h
            .windows(n.len())
            .any(|w| w.eq_ignore_ascii_case(n))
            .then_some(2);
    }
    let lower = name.to_lowercase();
    if lower == needle {
        Some(0)
    } else if lower.starts_with(needle) {
        Some(1)
    } else {
        lower.contains(needle).then_some(2)
    }
}

// One linear, iterative tree walk; splitting it up would hurt readability.
#[allow(clippy::too_many_lines)]
fn build(roots: &[ShareRoot], cap: usize, cancel: &CancellationToken) -> (Tree, bool) {
    let mut nodes: Vec<Node> = Vec::new();
    nodes.push(Node {
        parent: 0,
        first_child: 1,
        child_len: 0,
        kind: EntryKind::Dir,
        size: 0,
        files: 0,
        mtime_ms: 0,
        name: "".into(),
    });
    let mut partial = false;
    let mut queue: VecDeque<(u32, PathBuf)> = VecDeque::new();

    // Roots, sorted by alias so lookups can binary-search.
    let mut sorted: Vec<&ShareRoot> = roots.iter().collect();
    sorted.sort_by(|a, b| a.alias.cmp(&b.alias));
    for root in sorted {
        if nodes.len() >= cap {
            partial = true;
            break;
        }
        let meta = fs::symlink_metadata(&root.canonical).ok();
        let idx = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
        nodes.push(Node {
            parent: 0,
            first_child: 0,
            child_len: 0,
            kind: root.kind,
            size: if root.kind == EntryKind::File {
                meta.as_ref().map_or(0, fs::Metadata::len)
            } else {
                0
            },
            files: 0,
            mtime_ms: meta.as_ref().and_then(mtime_ms).unwrap_or(0),
            name: root.alias.as_str().into(),
        });
        if root.kind == EntryKind::Dir {
            queue.push_back((idx, root.canonical.clone()));
        }
    }
    nodes[0].child_len = u32::try_from(nodes.len() - 1).unwrap_or(0);

    while let Some((dir_idx, path)) = queue.pop_front() {
        if cancel.is_cancelled() {
            return (Tree { nodes }, true);
        }
        let Ok(read) = fs::read_dir(&path) else {
            continue;
        };
        // (vpath component, real name, metadata)
        let mut kids: Vec<(String, OsString, fs::Metadata)> = Vec::new();
        for entry in read.flatten() {
            let file_name = entry.file_name();
            let Ok(meta) = entry.metadata() else { continue };
            if !is_shareable(&entry.path(), &meta, &file_name) {
                continue;
            }
            kids.push((names::encode(&file_name), file_name, meta));
        }
        kids.sort_by(|a, b| a.0.cmp(&b.0));
        let room = cap.saturating_sub(nodes.len());
        if kids.len() > room {
            kids.truncate(room);
            partial = true;
        }
        let first = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
        let count = u32::try_from(kids.len()).unwrap_or(0);
        for (name, real, meta) in kids {
            let kind = kind_of(&meta);
            let idx = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
            if kind == EntryKind::Dir {
                queue.push_back((idx, path.join(&real)));
            }
            nodes.push(Node {
                parent: dir_idx,
                first_child: 0,
                child_len: 0,
                kind,
                size: if kind == EntryKind::File {
                    meta.len()
                } else {
                    0
                },
                files: 0,
                mtime_ms: mtime_ms(&meta).unwrap_or(0),
                name: name.into(),
            });
        }
        let d = &mut nodes[dir_idx as usize];
        d.first_child = first;
        d.child_len = count;
        if partial {
            break;
        }
    }

    // Aggregate: children always have a higher index than their parent.
    for i in (1..nodes.len()).rev() {
        let (parent, size, files) = {
            let n = &nodes[i];
            let files = if n.kind == EntryKind::File {
                1
            } else {
                n.files
            };
            (n.parent as usize, n.size, files)
        };
        let p = &mut nodes[parent];
        p.size = p.size.saturating_add(size);
        p.files = p.files.saturating_add(files);
    }
    // File roots were counted into the virtual root only; directory roots hold
    // their own totals. Nothing else to fix up.
    (Tree { nodes }, partial)
}

/// Bounded live walk used when the index is `Partial` (or not yet built).
///
/// Walks breadth-first from `scope` for at most `budget`; `truncated` is set
/// when the budget or `limit` cut the search short.
#[must_use]
pub fn live_search(
    share: &Share,
    query: &str,
    scope: &str,
    limit: usize,
    budget: Duration,
) -> SearchOutput {
    let needle = query.to_lowercase();
    let deadline = Instant::now() + budget;
    let mut out = SearchOutput::default();
    let mut queue: VecDeque<(String, PathBuf)> = VecDeque::new();

    match super::resolve(share, scope) {
        Ok(Target::Root) => {
            for root in &share.roots {
                if rank_name(&root.alias, &needle).is_some() {
                    if let Ok(meta) = fs::symlink_metadata(&root.canonical) {
                        out.results
                            .push(super::entry_for(&root.alias, root.alias.clone(), &meta));
                    }
                }
                if root.kind == EntryKind::Dir {
                    queue.push_back((root.alias.clone(), root.canonical.clone()));
                }
            }
        }
        Ok(Target::Node(r)) if r.kind == EntryKind::Dir => queue.push_back((r.vpath, r.path)),
        _ => return out,
    }

    while let Some((vpath, path)) = queue.pop_front() {
        if Instant::now() >= deadline {
            out.truncated = true;
            break;
        }
        let Ok(read) = fs::read_dir(&path) else {
            continue;
        };
        for entry in read.flatten() {
            let file_name = entry.file_name();
            let Ok(meta) = entry.metadata() else { continue };
            if !is_shareable(&entry.path(), &meta, &file_name) {
                continue;
            }
            let name = names::display(&file_name);
            let child_vpath = format!("{vpath}/{}", names::encode(&file_name));
            if rank_name(&name, &needle).is_some() {
                out.results
                    .push(super::entry_for(&name, child_vpath.clone(), &meta));
            }
            if kind_of(&meta) == EntryKind::Dir {
                queue.push_back((child_vpath, entry.path()));
            }
        }
        if out.results.len() >= MAX_COLLECTED {
            out.truncated = true;
            break;
        }
    }

    out.results.sort_by(|a, b| {
        let ra = rank_name(&a.name, &needle).unwrap_or(3);
        let rb = rank_name(&b.name, &needle).unwrap_or(3);
        (ra, a.vpath.len(), &a.vpath).cmp(&(rb, b.vpath.len(), &b.vpath))
    });
    if out.results.len() > limit {
        out.results.truncate(limit);
        out.truncated = true;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_is_compact() {
        // 56 bytes + the name allocation keeps an entry well under the 100 B target.
        assert!(
            std::mem::size_of::<Node>() <= 56,
            "{}",
            std::mem::size_of::<Node>()
        );
    }

    #[test]
    fn ranking() {
        assert_eq!(rank_name("Report.pdf", "report.pdf"), Some(0));
        assert_eq!(rank_name("Report.pdf", "rep"), Some(1));
        assert_eq!(rank_name("my-report.pdf", "rep"), Some(2));
        assert_eq!(rank_name("abc", "abcd"), None);
        assert_eq!(rank_name("ÉTÉ.txt", "été"), Some(1));
        assert_eq!(rank_name("Straße", "straße"), Some(0));
        assert_eq!(rank_name("x", "y"), None);
    }
}

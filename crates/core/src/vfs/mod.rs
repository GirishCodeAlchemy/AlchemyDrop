//! The virtual file system: the **only** way into the real file system.
//!
//! * [`resolve`] turns an untrusted virtual path into a real path, walking
//!   component by component with `lstat` and refusing anything hidden, any
//!   symlink and anything that is not a regular file or directory.
//! * [`is_shareable`] is the single predicate deciding whether an entry exists
//!   for receivers at all (AGENTS.md §2.3). Listing, search, ZIP, manifest and
//!   serving must all use it.
//! * [`list`], [`stat`] and [`open_for_read`] build on `resolve`.
//!
//! Every failure that could reveal *why* something is unreachable collapses
//! to [`VfsError::NotFound`].
//!
//! Names that are not valid UTF-8 (possible on Linux) are shown with a lossy
//! display name but addressed through a reversible escape in the vpath
//! ([`names`], ADR 0006); [`resolve`] decodes each component back to the exact
//! on-disk bytes.

pub mod index;
mod listcache;
pub mod names;
mod sort;
pub mod walk;

pub(crate) use listcache::{ListCache, ListKey};

use crate::{
    platform::{self, winrules, FileId},
    share::Share,
    util,
};
use std::{
    cmp::Ordering,
    ffi::OsStr,
    fs::{File, Metadata},
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};

pub use sort::natural_cmp;

/// Longest accepted virtual path, in bytes.
pub const MAX_VPATH_LEN: usize = 4096;
/// Files at least this large get a sequential read-ahead hint when opened.
const SEQUENTIAL_HINT_MIN: u64 = 1 << 20;
/// Default and maximum listing page size.
pub const DEFAULT_PAGE: u16 = 500;
/// Largest page a client may request.
pub const MAX_PAGE: u16 = 1000;

/// Names that never exist for receivers (compared case-insensitively):
/// macOS (`.DS_Store`, `Icon\r`), Windows (`Thumbs.db`, `desktop.ini`,
/// `$RECYCLE.BIN`, `System Volume Information`) and Linux (`lost+found`; `.directory` and `.Trash-<uid>` are
/// already excluded by the leading dot). The list is the same on every OS so a
/// tree looks identical to receivers no matter where it is shared from.
const JUNK_NAMES: [&str; 7] = [
    ".ds_store",
    "thumbs.db",
    "desktop.ini",
    "$recycle.bin",
    "system volume information",
    "lost+found",
    "icon\r",
];

/// VFS failures. Anything an attacker could use as an oracle is `NotFound`.
#[derive(Debug, thiserror::Error)]
pub enum VfsError {
    /// Does not exist, is hidden, is a symlink, is special, or escapes the root.
    #[error("not found")]
    NotFound,
    /// A pagination cursor could not be decoded.
    #[error("invalid cursor")]
    BadCursor,
    /// The directory changed since the cursor was issued.
    #[error("the listing changed; restart from the first page")]
    StaleCursor,
    /// Unexpected I/O failure (never exposed to receivers verbatim).
    #[error("i/o error: {0}")]
    Io(#[from] io::Error),
}

impl VfsError {
    fn from_io(e: io::Error) -> Self {
        // Missing, permission-denied, loop (O_NOFOLLOW) and not-a-directory all
        // look the same to the outside.
        match e.kind() {
            io::ErrorKind::NotFound
            | io::ErrorKind::PermissionDenied
            | io::ErrorKind::NotADirectory
            | io::ErrorKind::InvalidInput => Self::NotFound,
            _ if e.raw_os_error() == Some(libc::ELOOP) => Self::NotFound,
            // Windows: ERROR_INVALID_NAME, ERROR_BAD_PATHNAME,
            // ERROR_FILENAME_EXCED_RANGE, ERROR_DIRECTORY.
            _ if cfg!(windows) && matches!(e.raw_os_error(), Some(123 | 161 | 206 | 267)) => {
                Self::NotFound
            }
            _ => Self::Io(e),
        }
    }
}

/// Kind of a shareable entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EntryKind {
    /// Regular file.
    File,
    /// Directory.
    Dir,
}

/// A directory listing entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// File or directory name (the share alias for top-level entries).
    pub name: String,
    /// Virtual path, e.g. `Photos/2024/a.jpg`.
    pub vpath: String,
    /// File or directory.
    pub kind: EntryKind,
    /// Size in bytes (files only; directory sizes arrive with the index in M2).
    pub size: Option<u64>,
    /// Modification time, milliseconds since the Unix epoch.
    pub modified_ms: Option<i64>,
    /// MIME type guessed from the extension (files only).
    pub mime: Option<String>,
    /// Number of children (directories; `None` until the index exists).
    pub child_count: Option<u32>,
    /// A cloud placeholder (OneDrive Files On-Demand and similar): the file is
    /// listed but may not be stored locally, so downloading it can be slow
    /// while the sync client fetches it. Always false outside Windows.
    pub cloud: bool,
}

/// Result of resolving a virtual path.
#[derive(Debug)]
#[allow(clippy::large_enum_variant)] // short-lived value, boxing buys nothing
pub enum Target {
    /// The virtual root (lists the share's top-level aliases).
    Root,
    /// A real file or directory inside a share root.
    Node(Resolved),
}

/// A verified real file or directory.
#[derive(Debug)]
pub struct Resolved {
    /// Normalised virtual path.
    pub vpath: String,
    /// Real path (never a symlink at any level below the share root).
    pub path: PathBuf,
    /// File or directory.
    pub kind: EntryKind,
    /// Identity observed during the walk (re-checked at open time).
    pub id: FileId,
    /// `lstat` metadata observed during the walk.
    pub meta: Metadata,
}

/// Metadata of a file opened through [`open_for_read`].
#[derive(Debug, Clone, Copy)]
pub struct FileMeta {
    /// Length in bytes.
    pub len: u64,
    /// Modification time.
    pub modified: SystemTime,
    /// Modification time in nanoseconds since the epoch.
    pub mtime_ns: u128,
    /// File identity.
    pub id: FileId,
}

/// Sort key for listings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortKey {
    /// By name (natural, case-insensitive).
    #[default]
    Name,
    /// By size.
    Size,
    /// By modification time.
    Modified,
}

/// Sort direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortOrder {
    /// Ascending.
    #[default]
    Asc,
    /// Descending.
    Desc,
}

/// Listing request.
#[derive(Debug, Clone, Default)]
pub struct PageRequest {
    /// Opaque cursor from a previous page.
    pub cursor: Option<String>,
    /// Page size (clamped to `1..=MAX_PAGE`; default [`DEFAULT_PAGE`]).
    pub limit: Option<u16>,
    /// Sort key.
    pub sort: SortKey,
    /// Sort order.
    pub order: SortOrder,
    /// Directories before files (default true).
    pub dirs_first: Option<bool>,
}

/// One page of a listing.
#[derive(Debug, Clone)]
pub struct Page {
    /// Entries of this page.
    pub entries: Vec<Entry>,
    /// Cursor for the next page, if any.
    pub next_cursor: Option<String>,
    /// Total number of shareable entries in the directory.
    pub total: u32,
}

/// The single "does this entry exist for receivers?" predicate.
///
/// `meta` must come from `lstat` (never `stat`) so symlinks are visible, and
/// `path` is where it was read from: on Windows a reparse point is confirmed
/// by opening the entry and looking at its tag (only cloud tags pass, ADR
/// 0008); on Unix the path is not used.
#[must_use]
pub fn is_shareable(path: &Path, meta: &Metadata, name: &OsStr) -> bool {
    let ft = meta.file_type();
    if ft.is_symlink() || !(ft.is_file() || ft.is_dir()) {
        return false;
    }
    // Non-UTF-8 names are shareable on Unix (ADR 0006). Invalid bytes can never
    // be a dot, a control character or part of a junk name, so the policy can
    // be applied to the lossy text. A Windows name with an unpaired surrogate
    // has no faithful text form at all, so it is not shared there.
    if cfg!(windows) && name.to_str().is_none() {
        return false;
    }
    let text = name.to_string_lossy();
    if !is_shareable_name(&text) || platform::has_hidden_flag(meta) {
        return false;
    }
    // Device names, trailing dots/spaces and the like cannot be addressed on
    // Windows (and would alias other files), so they do not exist there.
    if cfg!(windows) && !winrules::component_ok(&text) {
        return false;
    }
    platform::reparse_ok(path, meta)
}

/// Name-only part of [`is_shareable`].
#[must_use]
pub fn is_shareable_name(name: &str) -> bool {
    if name.is_empty() || name.starts_with('.') || name.starts_with("~$") {
        return false;
    }
    if name
        .chars()
        .any(|c| c.is_control() && c != '\r' || matches!(c, '\\' | ':' | '/'))
    {
        return false;
    }
    let lower = name.to_lowercase();
    !JUNK_NAMES.contains(&lower.as_str())
}

/// Validates and splits an untrusted virtual path (pure; fuzzed).
///
/// `""` is the virtual root and yields no components. Absolute paths, empty,
/// `.`/`..` and dot-prefixed components, NUL, control characters, `\` and `:`
/// are all rejected. On Windows the stricter [`split_vpath_windows`] rules
/// apply as well.
///
/// # Errors
/// [`VfsError::NotFound`] for anything malformed.
pub fn split_vpath(raw: &str) -> Result<Vec<&str>, VfsError> {
    if cfg!(windows) {
        split_vpath_windows(raw)
    } else {
        split_vpath_common(raw)
    }
}

/// [`split_vpath`] plus the Windows naming rules ([`winrules::component_refusal`]:
/// alternate data streams, device names, `* ? " < > |`, trailing dots and
/// spaces, NTFS metadata names). This is what a Windows sender runs; it is
/// compiled everywhere so the traversal corpus can be tested on every OS.
///
/// 8.3 short names (`PROGRA~1`) are *not* refused here (a real file may be
/// called `report~1.txt`); [`resolve`] compares them with the on-disk long
/// name.
///
/// # Errors
/// [`VfsError::NotFound`] for anything malformed.
pub fn split_vpath_windows(raw: &str) -> Result<Vec<&str>, VfsError> {
    let comps = split_vpath_common(raw)?;
    if comps.iter().any(|c| !winrules::component_ok(c)) {
        return Err(VfsError::NotFound);
    }
    Ok(comps)
}

fn split_vpath_common(raw: &str) -> Result<Vec<&str>, VfsError> {
    if raw.len() > MAX_VPATH_LEN {
        return Err(VfsError::NotFound);
    }
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    if raw
        .chars()
        .any(|c| c.is_control() || matches!(c, '\\' | ':'))
    {
        return Err(VfsError::NotFound);
    }
    let comps: Vec<&str> = raw.split('/').collect();
    for c in &comps {
        if c.is_empty() || *c == "." || *c == ".." || c.starts_with('.') {
            return Err(VfsError::NotFound);
        }
    }
    Ok(comps)
}

fn kind_of(meta: &Metadata) -> EntryKind {
    if meta.is_dir() {
        EntryKind::Dir
    } else {
        EntryKind::File
    }
}

/// `lstat` on a path built from untrusted input. *Any* failure (missing,
/// permission, `ENAMETOOLONG`, invalid name, …) means "not reachable".
fn lstat(path: &std::path::Path) -> Result<Metadata, VfsError> {
    std::fs::symlink_metadata(path).map_err(|e| {
        tracing::trace!(kind = ?e.kind(), "lstat failed during resolve");
        VfsError::NotFound
    })
}

/// Identity of the entry just seen by [`lstat`]. Failure means "not reachable".
pub(crate) fn id_of(path: &Path, meta: &Metadata) -> Result<FileId, VfsError> {
    platform::path_id(path, meta).map_err(|e| {
        tracing::trace!(kind = ?e.kind(), "file identity unavailable during resolve");
        VfsError::NotFound
    })
}

/// Resolves an untrusted virtual path inside `share`.
///
/// # Errors
/// [`VfsError::NotFound`] if the path is malformed, outside the share, hidden,
/// a symlink, special, or missing.
pub fn resolve(share: &Share, raw: &str) -> Result<Target, VfsError> {
    let comps = split_vpath(raw)?;
    let Some((alias, rest)) = comps.split_first() else {
        return Ok(Target::Root);
    };
    let root = share
        .roots
        .iter()
        .find(|r| r.alias == *alias)
        .ok_or(VfsError::NotFound)?;

    let mut path = root.canonical.clone();
    let mut meta = lstat(&path)?;
    let ft = meta.file_type();
    if ft.is_symlink() || !(ft.is_file() || ft.is_dir()) || id_of(&path, &meta)? != root.id {
        return Err(VfsError::NotFound);
    }
    for comp in rest {
        if !meta.is_dir() {
            return Err(VfsError::NotFound);
        }
        // Only the canonical escape form decodes, so every on-disk name has
        // exactly one vpath (and `..`, `/`, `.` cannot be smuggled in escaped).
        let name = names::decode(comp).ok_or(VfsError::NotFound)?;
        path.push(&name);
        meta = lstat(&path)?;
        if !is_shareable(&path, &meta, &name) {
            return Err(VfsError::NotFound);
        }
        // A short name (`PROGRA~1`) is an alias of another entry: serving it
        // would let one file be reached under two names, so only a component
        // that is also the on-disk long name passes (ADR 0008).
        if cfg!(windows)
            && winrules::short_name_suspect(comp)
            && !platform::is_long_name(&path, comp)
        {
            return Err(VfsError::NotFound);
        }
    }
    let id = id_of(&path, &meta)?;
    Ok(Target::Node(Resolved {
        vpath: comps.join("/"),
        path,
        kind: kind_of(&meta),
        id,
        meta,
    }))
}

fn mtime_ms(meta: &Metadata) -> Option<i64> {
    meta.modified().ok().map(util::unix_ms)
}

fn entry_for(name: &str, vpath: String, meta: &Metadata) -> Entry {
    let kind = kind_of(meta);
    Entry {
        name: name.to_string(),
        vpath,
        kind,
        size: (kind == EntryKind::File).then_some(meta.len()),
        modified_ms: mtime_ms(meta),
        mime: (kind == EntryKind::File).then(|| {
            mime_guess::from_path(name)
                .first_or_octet_stream()
                .essence_str()
                .to_string()
        }),
        child_count: None,
        cloud: platform::is_cloud(meta),
    }
}

/// Metadata for one entry.
///
/// # Errors
/// [`VfsError::NotFound`] if it does not resolve.
pub fn stat(share: &Share, raw: &str) -> Result<Entry, VfsError> {
    match resolve(share, raw)? {
        Target::Root => Ok(Entry {
            name: String::new(),
            vpath: String::new(),
            kind: EntryKind::Dir,
            size: None,
            modified_ms: None,
            mime: None,
            child_count: u32::try_from(share.roots.len()).ok(),
            cloud: false,
        }),
        Target::Node(r) => {
            let name = names::display_last(&r.vpath).into_owned();
            Ok(entry_for(&name, r.vpath.clone(), &r.meta))
        }
    }
}

/// FNV-1a, used for the listing fingerprint inside cursors.
fn fnv1a(parts: &[&[u8]]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for part in parts {
        for b in *part {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        h ^= 0xff;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn compare(a: &Entry, b: &Entry, req: &PageRequest) -> Ordering {
    if req.dirs_first.unwrap_or(true) {
        let ad = a.kind == EntryKind::Dir;
        let bd = b.kind == EntryKind::Dir;
        if ad != bd {
            return bd.cmp(&ad); // directories first regardless of order
        }
    }
    let primary = match req.sort {
        SortKey::Name => natural_cmp(&a.name, &b.name),
        SortKey::Size => a
            .size
            .cmp(&b.size)
            .then_with(|| natural_cmp(&a.name, &b.name)),
        SortKey::Modified => a
            .modified_ms
            .cmp(&b.modified_ms)
            .then_with(|| natural_cmp(&a.name, &b.name)),
    };
    // Names that differ only in case (or only in bytes that display alike)
    // must still sort deterministically, or paging could repeat/skip them.
    let primary = primary.then_with(|| a.vpath.cmp(&b.vpath));
    match req.order {
        SortOrder::Asc => primary,
        SortOrder::Desc => primary.reverse(),
    }
}

fn encode_cursor(offset: usize, fingerprint: u64) -> String {
    util::b64url_encode(format!("{offset}.{fingerprint:x}").as_bytes())
}

fn decode_cursor(cursor: &str) -> Result<(usize, u64), VfsError> {
    let bytes = util::b64url_decode(cursor).ok_or(VfsError::BadCursor)?;
    let text = String::from_utf8(bytes).map_err(|_| VfsError::BadCursor)?;
    let (off, fp) = text.split_once('.').ok_or(VfsError::BadCursor)?;
    Ok((
        off.parse().map_err(|_| VfsError::BadCursor)?,
        u64::from_str_radix(fp, 16).map_err(|_| VfsError::BadCursor)?,
    ))
}

/// Lists one directory (or the virtual root), sorted and paginated.
///
/// # Errors
/// [`VfsError::NotFound`] if `raw` is not a shareable directory;
/// [`VfsError::BadCursor`] / [`VfsError::StaleCursor`] for bad pagination state.
pub fn list(share: &Share, raw: &str, req: &PageRequest) -> Result<Page, VfsError> {
    let (sorted, dir_stamp): (Arc<Vec<Entry>>, u128) = match resolve(share, raw)? {
        Target::Root => {
            let mut v = Vec::with_capacity(share.roots.len());
            for root in &share.roots {
                if let Ok(meta) = std::fs::symlink_metadata(&root.canonical) {
                    if id_of(&root.canonical, &meta).is_ok_and(|id| id == root.id) {
                        v.push(entry_for(&root.alias, root.alias.clone(), &meta));
                    }
                }
            }
            v.sort_by(|a, b| compare(a, b, req));
            (Arc::new(v), 0u128)
        }
        Target::Node(r) => {
            if r.kind != EntryKind::Dir {
                return Err(VfsError::NotFound);
            }
            let stamp = r
                .meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            let key = ListKey {
                vpath: r.vpath.clone(),
                sort: req.sort,
                order: req.order,
                dirs_first: req.dirs_first.unwrap_or(true),
            };
            // Paging a big folder re-uses one sorted snapshot instead of
            // re-reading and re-sorting the directory for every page.
            if let Some(hit) = share.list_cache.get(&key, stamp) {
                (hit, stamp)
            } else {
                let mut v = Vec::new();
                for item in std::fs::read_dir(&r.path).map_err(VfsError::from_io)? {
                    let Ok(item) = item else { continue };
                    let file_name = item.file_name();
                    // `DirEntry::metadata` does not follow symlinks.
                    let Ok(meta) = item.metadata() else { continue };
                    if !is_shareable(&item.path(), &meta, &file_name) {
                        continue;
                    }
                    v.push(entry_for(
                        &names::display(&file_name),
                        format!("{}/{}", r.vpath, names::encode(&file_name)),
                        &meta,
                    ));
                }
                v.sort_by(|a, b| compare(a, b, req));
                let arc = Arc::new(v);
                share.list_cache.put(key, stamp, Arc::clone(&arc));
                (arc, stamp)
            }
        }
    };
    let total = sorted.len();

    let fingerprint = fnv1a(&[
        &total.to_le_bytes(),
        &dir_stamp.to_le_bytes(),
        &[
            req.sort as u8,
            req.order as u8,
            u8::from(req.dirs_first.unwrap_or(true)),
        ],
    ]);
    let offset = match &req.cursor {
        Some(c) => {
            let (offset, fp) = decode_cursor(c)?;
            if fp != fingerprint {
                return Err(VfsError::StaleCursor);
            }
            offset
        }
        None => 0,
    };
    let limit = usize::from(req.limit.unwrap_or(DEFAULT_PAGE).clamp(1, MAX_PAGE));
    let end = offset.saturating_add(limit).min(total);
    let page: Vec<Entry> = sorted[offset.min(total)..end].to_vec();
    Ok(Page {
        entries: page,
        next_cursor: (end < total).then(|| encode_cursor(end, fingerprint)),
        total: u32::try_from(total).unwrap_or(u32::MAX),
    })
}

/// Opens a verified file for reading without following symlinks, and checks
/// that it is still the file `resolved` described (TOCTOU guard).
///
/// # Errors
/// [`VfsError::NotFound`] if the target is not a regular file, was swapped, or
/// cannot be opened.
pub fn open_for_read(resolved: &Resolved) -> Result<(File, FileMeta), VfsError> {
    if resolved.kind != EntryKind::File {
        return Err(VfsError::NotFound);
    }
    let file = platform::open_read_nofollow(&resolved.path).map_err(VfsError::from_io)?;
    let meta = file.metadata().map_err(VfsError::from_io)?;
    let id = platform::file_id(&file, &meta).map_err(VfsError::from_io)?;
    if !meta.is_file() || id != resolved.id {
        return Err(VfsError::NotFound);
    }
    if meta.len() >= SEQUENTIAL_HINT_MIN {
        platform::advise_sequential(&file);
    }
    let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
    let mtime_ns = modified
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    Ok((
        file,
        FileMeta {
            len: meta.len(),
            modified,
            mtime_ns,
            id,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_accepts_normal_paths() {
        assert_eq!(split_vpath("").unwrap(), Vec::<&str>::new());
        assert_eq!(split_vpath("Photos").unwrap(), vec!["Photos"]);
        assert_eq!(
            split_vpath("Photos/2024/a b.jpg").unwrap(),
            vec!["Photos", "2024", "a b.jpg"]
        );
        // percent signs are literal: the query extractor already decoded once
        assert_eq!(split_vpath("a%2eb").unwrap(), vec!["a%2eb"]);
    }

    #[test]
    fn split_rejects_malformed_paths() {
        let bad = [
            "/",
            "/etc/passwd",
            "a//b",
            "a/",
            "/a",
            ".",
            "..",
            "a/./b",
            "a/../b",
            "../a",
            "a/..",
            ".hidden",
            "a/.hidden",
            "a/.git/config",
            "a\\b",
            "..\\a",
            "C:\\Windows",
            "C:",
            "a:b",
            "file:stream",
            "a\0b",
            "a\nb",
            "a\tb",
            "\u{7f}",
            "\\\\server\\share",
            "a/..\\b",
            "....//",
            "a/.../b",
        ];
        for b in bad {
            assert!(
                matches!(split_vpath(b), Err(VfsError::NotFound)),
                "should reject {b:?}"
            );
        }
        let long = "a/".repeat(MAX_VPATH_LEN);
        assert!(split_vpath(&long).is_err());
        assert!(split_vpath(&"a".repeat(MAX_VPATH_LEN + 1)).is_err());
    }

    #[test]
    fn name_policy() {
        for ok in [
            "report.pdf",
            "My Photos",
            "a b",
            "naïve.txt",
            "日本語.txt",
            "x~",
        ] {
            assert!(is_shareable_name(ok), "{ok}");
        }
        for bad in [
            "",
            ".env",
            ".git",
            ".DS_Store",
            "Thumbs.db",
            "THUMBS.DB",
            "desktop.ini",
            "$RECYCLE.BIN",
            "lost+found",
            "~$doc.docx",
            "a:b",
            "a\\b",
            "a\u{1}b",
        ] {
            assert!(!is_shareable_name(bad), "{bad}");
        }
    }

    #[test]
    fn cursors_round_trip() {
        let c = encode_cursor(1234, 0xdead_beef);
        assert_eq!(decode_cursor(&c).unwrap(), (1234, 0xdead_beef));
        assert!(matches!(decode_cursor("!!!"), Err(VfsError::BadCursor)));
        assert!(matches!(
            decode_cursor(&util::b64url_encode(b"nodot")),
            Err(VfsError::BadCursor)
        ));
    }
}

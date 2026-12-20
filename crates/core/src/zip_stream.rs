//! Streaming STORED + Zip64 ZIP writer with an exact, precomputed size.
//!
//! See `docs/adr/0002-hand-rolled-zip-writer.md` for the format decisions.
//!
//! The module has three layers:
//!
//! 1. **Pure layout** ([`EntrySpec`], [`zip_size`]): the archive length is a
//!    function of `(name length, size, is_dir)` per entry only. The writer
//!    uses the very same header-length helpers, so the prediction cannot
//!    drift from the output (and a property test proves it).
//! 2. **Plan** ([`ZipPlan`]): resolves the selection through the VFS, expands
//!    folders with the shareable-only [`Walker`] and records what was promised.
//! 3. **Writer** ([`write_archive`], [`stream_zip`]): emits the archive in
//!    bounded chunks from one blocking thread. Entries keep their *declared*
//!    size: grown files are truncated, shrunken or vanished files are padded
//!    with zeros, and a warning is raised. The `Content-Length` therefore
//!    always stays exact.

use crate::{
    platform::{self, FileId},
    share::Share,
    transfer::StreamConfig,
    util,
    vfs::{self, walk::Walker, EntryKind, Target},
};
use bytes::Bytes;
use std::{
    collections::HashMap,
    fs::File,
    io,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};
use tokio::sync::{mpsc, OwnedSemaphorePermit};
use tokio_stream::wrappers::ReceiverStream;
use tokio_util::sync::CancellationToken;
use unicode_normalization::UnicodeNormalization;

/// Most vpaths accepted in one `POST /zip`.
pub const MAX_ZIP_PATHS: usize = 10_000;
/// Most entries (files + folders) in one archive.
pub const MAX_ZIP_ENTRIES: usize = 500_000;
/// Archives kept per session.
pub const MAX_JOBS_PER_SESSION: usize = 8;
/// How long a planned archive can be downloaded.
pub const JOB_TTL: Duration = Duration::from_mins(10);

const SIG_LFH: u32 = 0x0403_4b50;
const SIG_DD: u32 = 0x0807_4b50;
const SIG_CD: u32 = 0x0201_4b50;
const SIG_EOCD64: u32 = 0x0606_4b50;
const SIG_LOC64: u32 = 0x0706_4b50;
const SIG_EOCD: u32 = 0x0605_4b50;

/// Values at or above this need Zip64 fields.
const SENTINEL32: u64 = 0xFFFF_FFFF;
const SENTINEL16: u64 = 0xFFFF;

/// Extended-timestamp extra field (mtime only): header 4 + flags 1 + mtime 4.
const EXT_TS_LEN: u64 = 9;
/// Zip64 extra in a local header: header 4 + two 8-byte sizes.
const LOCAL_ZIP64_EXTRA_LEN: u64 = 20;

// ---------------------------------------------------------------------------
// Layer 1: pure layout
// ---------------------------------------------------------------------------

/// Everything the archive length depends on, per entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntrySpec {
    /// Length of the UTF-8 entry name in bytes (including a trailing `/` for folders).
    pub name_len: u64,
    /// Declared data size (0 for folders).
    pub size: u64,
    /// Folder entry (no data, no data descriptor).
    pub is_dir: bool,
}

impl EntrySpec {
    /// Entries of this size carry Zip64 fields.
    fn big(self) -> bool {
        self.size >= SENTINEL32
    }

    fn lfh_len(self) -> u64 {
        30 + self.name_len + EXT_TS_LEN + if self.big() { LOCAL_ZIP64_EXTRA_LEN } else { 0 }
    }

    fn dd_len(self) -> u64 {
        match (self.is_dir, self.big()) {
            (true, _) => 0,
            (false, true) => 24,
            (false, false) => 16,
        }
    }

    /// Bytes this entry occupies in the body (header + data + descriptor).
    fn body_len(self) -> u64 {
        self.lfh_len() + self.size + self.dd_len()
    }

    /// Length of the Zip64 extra field in the central directory record.
    fn cd_zip64_extra_len(self, offset: u64) -> u64 {
        let mut n = 0;
        if self.big() {
            n += 16;
        }
        if offset >= SENTINEL32 {
            n += 8;
        }
        if n == 0 {
            0
        } else {
            n + 4
        }
    }

    fn cd_len(self, offset: u64) -> u64 {
        46 + self.name_len + EXT_TS_LEN + self.cd_zip64_extra_len(offset)
    }
}

/// Byte layout of a whole archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    /// Total archive size.
    pub total: u64,
    /// Offset of the central directory.
    pub cd_offset: u64,
    /// Size of the central directory.
    pub cd_size: u64,
    /// Number of entries.
    pub entries: u64,
    /// Whether a Zip64 end-of-central-directory record is written.
    pub zip64_eocd: bool,
}

/// Computes the exact layout of the archive made from `specs`.
#[must_use]
pub fn layout<I>(specs: I) -> Layout
where
    I: Iterator<Item = EntrySpec> + Clone,
{
    let mut offset = 0u64;
    let mut entries = 0u64;
    for s in specs.clone() {
        offset += s.body_len();
        entries += 1;
    }
    let cd_offset = offset;
    let mut cd_size = 0u64;
    let mut at = 0u64;
    for s in specs {
        cd_size += s.cd_len(at);
        at += s.body_len();
    }
    let zip64_eocd = entries >= SENTINEL16 || cd_size >= SENTINEL32 || cd_offset >= SENTINEL32;
    let total = cd_offset + cd_size + if zip64_eocd { 56 + 20 } else { 0 } + 22;
    Layout {
        total,
        cd_offset,
        cd_size,
        entries,
        zip64_eocd,
    }
}

/// Exact size in bytes of the archive made from `specs`.
#[must_use]
pub fn zip_size<I>(specs: I) -> u64
where
    I: Iterator<Item = EntrySpec> + Clone,
{
    layout(specs).total
}

/// DOS date/time plus the Unix mtime for the extended-timestamp field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp {
    dos_time: u16,
    dos_date: u16,
    unix: u32,
}

impl Stamp {
    fn from_ns(mtime_ns: u64) -> Self {
        let secs = i64::try_from(mtime_ns / 1_000_000_000).unwrap_or(0);
        // DOS time covers 1980-01-01 .. 2107-12-31.
        let clamped = secs.clamp(315_532_800, 4_354_819_198);
        let c = util::civil_utc(clamped);
        let year = u16::try_from(c.year - 1980).unwrap_or(0);
        let small = |v: u32| u16::try_from(v).unwrap_or(0);
        let dos_date = (year << 9) | (small(c.month) << 5) | small(c.day);
        let dos_time = (small(c.hour) << 11) | (small(c.minute) << 5) | small(c.second / 2);
        Self {
            dos_time,
            dos_date,
            unix: u32::try_from(secs.max(0)).unwrap_or(u32::MAX),
        }
    }
}

fn put16(b: &mut Vec<u8>, v: u16) {
    b.extend_from_slice(&v.to_le_bytes());
}
fn put32(b: &mut Vec<u8>, v: u32) {
    b.extend_from_slice(&v.to_le_bytes());
}
fn put64(b: &mut Vec<u8>, v: u64) {
    b.extend_from_slice(&v.to_le_bytes());
}
fn len16(v: u64) -> u16 {
    u16::try_from(v).unwrap_or(u16::MAX)
}
fn min32(v: u64) -> u32 {
    u32::try_from(v.min(SENTINEL32)).unwrap_or(u32::MAX)
}

fn put_timestamp_extra(b: &mut Vec<u8>, stamp: Stamp) {
    put16(b, 0x5455);
    put16(b, 5);
    b.push(1); // mtime present
    put32(b, stamp.unix);
}

fn version_needed(spec: EntrySpec) -> u16 {
    if spec.big() {
        45
    } else {
        20
    }
}

fn flags(spec: EntrySpec) -> u16 {
    if spec.is_dir {
        0x0800
    } else {
        0x0808
    }
}

fn write_lfh(b: &mut Vec<u8>, name: &[u8], spec: EntrySpec, stamp: Stamp) {
    let start = b.len();
    put32(b, SIG_LFH);
    put16(b, version_needed(spec));
    put16(b, flags(spec));
    put16(b, 0); // STORED
    put16(b, stamp.dos_time);
    put16(b, stamp.dos_date);
    put32(b, 0); // crc: in the data descriptor
    let sizes = if spec.big() { u32::MAX } else { 0 };
    put32(b, sizes);
    put32(b, sizes);
    put16(b, len16(name.len() as u64));
    let extra = EXT_TS_LEN + if spec.big() { LOCAL_ZIP64_EXTRA_LEN } else { 0 };
    put16(b, len16(extra));
    b.extend_from_slice(name);
    if spec.big() {
        put16(b, 0x0001);
        put16(b, 16);
        put64(b, 0);
        put64(b, 0);
    }
    put_timestamp_extra(b, stamp);
    debug_assert_eq!((b.len() - start) as u64, spec.lfh_len());
}

fn write_dd(b: &mut Vec<u8>, spec: EntrySpec, crc: u32) {
    put32(b, SIG_DD);
    put32(b, crc);
    if spec.big() {
        put64(b, spec.size);
        put64(b, spec.size);
    } else {
        put32(b, min32(spec.size));
        put32(b, min32(spec.size));
    }
}

fn write_cd(b: &mut Vec<u8>, name: &[u8], spec: EntrySpec, stamp: Stamp, crc: u32, offset: u64) {
    let start = b.len();
    put32(b, SIG_CD);
    put16(b, 0x032D); // made by Unix, spec 4.5
    put16(b, version_needed(spec));
    put16(b, flags(spec));
    put16(b, 0);
    put16(b, stamp.dos_time);
    put16(b, stamp.dos_date);
    put32(b, if spec.is_dir { 0 } else { crc });
    let sizes = if spec.big() {
        u32::MAX
    } else {
        min32(spec.size)
    };
    put32(b, sizes);
    put32(b, sizes);
    put16(b, len16(name.len() as u64));
    put16(b, len16(spec.cd_zip64_extra_len(offset) + EXT_TS_LEN));
    put16(b, 0); // comment
    put16(b, 0); // disk
    put16(b, 0); // internal attributes
    put32(
        b,
        if spec.is_dir {
            (0o040_755 << 16) | 0x10
        } else {
            0o100_644 << 16
        },
    );
    put32(b, min32(offset));
    b.extend_from_slice(name);
    let z = spec.cd_zip64_extra_len(offset);
    if z > 0 {
        put16(b, 0x0001);
        put16(b, len16(z - 4));
        if spec.big() {
            put64(b, spec.size);
            put64(b, spec.size);
        }
        if offset >= SENTINEL32 {
            put64(b, offset);
        }
    }
    put_timestamp_extra(b, stamp);
    debug_assert_eq!((b.len() - start) as u64, spec.cd_len(offset));
}

fn write_trailer(b: &mut Vec<u8>, l: Layout) {
    if l.zip64_eocd {
        let eocd64_offset = l.cd_offset + l.cd_size;
        put32(b, SIG_EOCD64);
        put64(b, 44);
        put16(b, 45);
        put16(b, 45);
        put32(b, 0);
        put32(b, 0);
        put64(b, l.entries);
        put64(b, l.entries);
        put64(b, l.cd_size);
        put64(b, l.cd_offset);
        put32(b, SIG_LOC64);
        put32(b, 0);
        put64(b, eocd64_offset);
        put32(b, 1);
    }
    put32(b, SIG_EOCD);
    put16(b, 0);
    put16(b, 0);
    put16(b, len16(l.entries.min(SENTINEL16)));
    put16(b, len16(l.entries.min(SENTINEL16)));
    put32(b, min32(l.cd_size));
    put32(b, min32(l.cd_offset));
    put16(b, 0);
}

// ---------------------------------------------------------------------------
// Layer 2: plan
// ---------------------------------------------------------------------------

/// Why a ZIP could not be planned.
#[derive(Debug, thiserror::Error)]
pub enum ZipError {
    /// No paths were given.
    #[error("no paths given")]
    Empty,
    /// More than [`MAX_ZIP_PATHS`] paths.
    #[error("too many paths")]
    TooManyPaths,
    /// The selection expands to more than [`MAX_ZIP_ENTRIES`] entries.
    #[error("the selection contains too many files")]
    TooManyEntries,
    /// A path does not resolve (missing, hidden, symlink, outside the share).
    #[error("not found")]
    NotFound,
    /// Planning was cancelled (the share stopped).
    #[error("cancelled")]
    Cancelled,
}

#[derive(Debug, Clone)]
struct Top {
    /// Name of this selection item inside the archive.
    zip_name: String,
    /// Length of its vpath; the rest of a child's vpath is appended to `zip_name`.
    prefix_len: usize,
}

/// One planned entry.
#[derive(Debug, Clone)]
pub struct PlanEntry {
    /// Virtual path used to re-resolve the file at streaming time.
    pub vpath: Box<str>,
    top: u32,
    name_len: u32,
    /// File or folder.
    pub kind: EntryKind,
    /// Declared size.
    pub size: u64,
    /// Modification time (ns since the epoch) recorded at planning time.
    pub mtime_ns: u64,
    /// Identity recorded at planning time.
    pub id: FileId,
}

impl PlanEntry {
    fn spec(&self) -> EntrySpec {
        EntrySpec {
            name_len: u64::from(self.name_len),
            size: self.size,
            is_dir: self.kind == EntryKind::Dir,
        }
    }
}

/// A fully planned archive: every entry and the exact total size.
#[derive(Debug)]
pub struct ZipPlan {
    entries: Vec<PlanEntry>,
    tops: Vec<Top>,
    size: u64,
    /// Entries that could not be read during planning.
    pub skipped: u32,
    /// Name of the single selected folder, if exactly one folder was chosen.
    pub single_folder: Option<String>,
}

fn nfc(s: &str) -> String {
    s.nfc().collect()
}

/// `name`, `name (2)`, … with the counter placed before the extension of files.
fn numbered(name: &str, n: u32, is_dir: bool) -> String {
    if !is_dir {
        if let Some((stem, ext)) = name.rsplit_once('.') {
            if !stem.is_empty() {
                return format!("{stem} ({n}).{ext}");
            }
        }
    }
    format!("{name} ({n})")
}

impl ZipPlan {
    /// Builds the plan for `vpaths`. Every path is resolved through the VFS and
    /// folders are expanded with the shareable-only walker.
    ///
    /// # Errors
    /// See [`ZipError`].
    pub fn build(
        share: &Share,
        vpaths: &[String],
        cancel: &CancellationToken,
    ) -> Result<Self, ZipError> {
        if vpaths.is_empty() {
            return Err(ZipError::Empty);
        }
        if vpaths.len() > MAX_ZIP_PATHS {
            return Err(ZipError::TooManyPaths);
        }
        let mut seen: Vec<&str> = Vec::new();
        let mut used_names: Vec<String> = Vec::new();
        let mut plan = Self {
            entries: Vec::new(),
            tops: Vec::new(),
            size: 0,
            skipped: 0,
            single_folder: None,
        };
        let mut folders = 0usize;
        let mut items = 0usize;
        for raw in vpaths {
            if seen.contains(&raw.as_str()) {
                continue;
            }
            seen.push(raw);
            let mut walker = Walker::new(share, raw).map_err(|_| ZipError::NotFound)?;
            // The root ("") expands into one selection item per top-level alias.
            let whole_share = raw.is_empty();
            let mut current_top: Option<u32> = None;
            for item in walker.by_ref() {
                if plan.entries.len() >= MAX_ZIP_ENTRIES {
                    return Err(ZipError::TooManyEntries);
                }
                if plan.entries.len().is_multiple_of(1024) && cancel.is_cancelled() {
                    return Err(ZipError::Cancelled);
                }
                let is_top = if whole_share {
                    !item.vpath.contains('/')
                } else {
                    current_top.is_none()
                };
                if is_top {
                    // Top-level names: the alias is plain text; deeper names may carry escapes.
                    let base = if item.vpath.contains('/') {
                        vfs::names::zip_component(item.vpath.rsplit('/').next().unwrap_or_default())
                    } else {
                        std::borrow::Cow::Borrowed(item.vpath.as_str())
                    };
                    let is_dir = item.kind == EntryKind::Dir;
                    let mut name = nfc(&base);
                    let mut n = 2;
                    while used_names.contains(&name) {
                        name = numbered(&nfc(&base), n, is_dir);
                        n += 1;
                    }
                    used_names.push(name.clone());
                    plan.tops.push(Top {
                        zip_name: name,
                        prefix_len: item.vpath.len(),
                    });
                    current_top = Some(u32::try_from(plan.tops.len() - 1).unwrap_or(u32::MAX));
                    items += 1;
                    if is_dir {
                        folders += 1;
                    }
                }
                let top = current_top.unwrap_or(0);
                let mut entry = PlanEntry {
                    vpath: item.vpath.clone().into_boxed_str(),
                    top,
                    name_len: 0,
                    kind: item.kind,
                    size: item.size,
                    mtime_ns: u64::try_from(item.mtime_ns).unwrap_or(0),
                    id: item.id,
                };
                entry.name_len = u32::try_from(plan.entry_name(&entry).len())
                    .map_err(|_| ZipError::TooManyEntries)?;
                plan.entries.push(entry);
            }
            plan.skipped += walker.skipped;
        }
        if plan.entries.is_empty() {
            return Err(ZipError::Empty);
        }
        if items == 1 && folders == 1 {
            plan.single_folder = plan.tops.first().map(|t| t.zip_name.clone());
        }
        plan.size = zip_size(plan.specs());
        Ok(plan)
    }

    /// Entry name inside the archive: NFC, `/` separated, folders end with `/`.
    #[must_use]
    pub fn entry_name(&self, e: &PlanEntry) -> String {
        let top = &self.tops[e.top as usize];
        let rest = e.vpath.get(top.prefix_len..).unwrap_or_default();
        let mut name = format!("{}{}", top.zip_name, nfc(&vfs::names::zip_path(rest)));
        if e.kind == EntryKind::Dir {
            name.push('/');
        }
        name
    }

    fn specs(&self) -> impl Iterator<Item = EntrySpec> + Clone + '_ {
        self.entries.iter().map(PlanEntry::spec)
    }

    /// Exact archive size in bytes (the promised `Content-Length`).
    #[must_use]
    pub fn size(&self) -> u64 {
        self.size
    }

    /// Number of entries (files and folders).
    #[must_use]
    pub fn entry_count(&self) -> u32 {
        u32::try_from(self.entries.len()).unwrap_or(u32::MAX)
    }

    /// The planned entries.
    #[must_use]
    pub fn entries(&self) -> &[PlanEntry] {
        &self.entries
    }
}

/// Suggested archive file name when the client gave none:
/// the single folder's name, else `AlchemyDrop-<host>-<yyyymmdd-hhmm>` (UTC).
#[must_use]
pub fn default_zip_name(single_folder: Option<&str>, host: &str, now: SystemTime) -> String {
    if let Some(name) = single_folder {
        return format!("{name}.zip");
    }
    let secs = i64::try_from(util::unix_secs(now)).unwrap_or(0);
    let c = util::civil_utc(secs);
    let host: String = host
        .chars()
        .map(|ch| if ch.is_alphanumeric() { ch } else { '-' })
        .collect();
    format!(
        "AlchemyDrop-{host}-{:04}{:02}{:02}-{:02}{:02}.zip",
        c.year, c.month, c.day, c.hour, c.minute
    )
}

/// Cleans a client-supplied archive name: no path separators or control
/// characters, at most 120 characters, always ending in `.zip`.
#[must_use]
pub fn sanitize_zip_name(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '/' | '\\' | ':' | '"'))
        .take(120)
        .collect();
    // dots and spaces interleave (". .x"), so trim both in one pass
    let cleaned = cleaned
        .trim_start_matches(|c: char| c == '.' || c.is_whitespace())
        .trim_end()
        .to_string();
    if cleaned.is_empty() {
        return None;
    }
    let has_zip_ext = std::path::Path::new(&cleaned)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"));
    Some(if has_zip_ext {
        cleaned
    } else {
        format!("{cleaned}.zip")
    })
}

// ---------------------------------------------------------------------------
// Layer 3: writer
// ---------------------------------------------------------------------------

/// Why writing stopped early.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// The share was stopped.
    Cancelled,
    /// The client went away.
    ClientGone,
    /// The client stopped reading for too long.
    Stalled,
}

/// Receives finished chunks of the archive.
pub trait Output {
    /// Hands over one chunk; blocks while the consumer is behind.
    ///
    /// # Errors
    /// [`Stop`] when the archive must not be continued.
    fn put(&mut self, chunk: Bytes) -> Result<(), Stop>;
}

/// Data of one file entry, opened for the writer.
pub trait EntryData {
    /// Reads exactly `buf.len()` bytes at `offset`.
    ///
    /// # Errors
    /// Any I/O error; the writer then pads the rest of the entry with zeros.
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()>;
}

/// An opened entry plus whether it differs from what was planned.
pub struct Opened {
    /// The data.
    pub data: Box<dyn EntryData>,
    /// The file's current length, if known.
    pub len: u64,
    /// The file was replaced or modified since planning.
    pub replaced: bool,
}

/// Opens file entries at streaming time.
pub trait ArchiveSource {
    /// Opens `entry`; `None` if it vanished or became unreadable.
    fn open(&mut self, entry: &PlanEntry) -> Option<Opened>;
}

struct FileData(File);

impl EntryData for FileData {
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        platform::read_exact_at(&self.0, buf, offset)
    }
}

/// [`ArchiveSource`] backed by the VFS: every file is re-resolved and opened
/// without following symlinks.
pub struct VfsSource {
    share: Arc<Share>,
}

impl VfsSource {
    /// A source reading from `share`.
    #[must_use]
    pub fn new(share: Arc<Share>) -> Self {
        Self { share }
    }
}

impl ArchiveSource for VfsSource {
    fn open(&mut self, entry: &PlanEntry) -> Option<Opened> {
        let Ok(Target::Node(resolved)) = vfs::resolve(&self.share, &entry.vpath) else {
            return None;
        };
        let (file, meta) = vfs::open_for_read(&resolved).ok()?;
        let replaced = meta.id != entry.id
            || meta.len != entry.size
            || u64::try_from(meta.mtime_ns).unwrap_or(0) != entry.mtime_ns;
        Some(Opened {
            data: Box::new(FileData(file)),
            len: meta.len,
            replaced,
        })
    }
}

struct Buffered<'a> {
    out: &'a mut dyn Output,
    buf: Vec<u8>,
    chunk: usize,
    written: u64,
}

impl Buffered<'_> {
    fn flush(&mut self) -> Result<(), Stop> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let full = std::mem::replace(&mut self.buf, Vec::with_capacity(self.chunk));
        self.written += full.len() as u64;
        self.out.put(Bytes::from(full))
    }

    fn append(&mut self, mut data: &[u8]) -> Result<(), Stop> {
        while !data.is_empty() {
            let room = self.chunk - self.buf.len();
            let n = room.min(data.len());
            self.buf.extend_from_slice(&data[..n]);
            data = &data[n..];
            if self.buf.len() >= self.chunk {
                self.flush()?;
            }
        }
        Ok(())
    }
}

/// Writes the whole archive for `plan` into `out` in chunks of `chunk` bytes.
///
/// File data comes from `source`; `warn` is called (at most once per entry)
/// with a human-readable message when an entry changed or could not be read.
/// Returns the number of bytes written, which always equals [`ZipPlan::size`].
///
/// # Errors
/// [`Stop`] if the output refused a chunk or `cancel` fired.
pub fn write_archive(
    plan: &ZipPlan,
    source: &mut dyn ArchiveSource,
    out: &mut dyn Output,
    chunk: usize,
    cancel: &CancellationToken,
    warn: &mut dyn FnMut(String),
) -> Result<u64, Stop> {
    let chunk = chunk.max(4096);
    let mut w = Buffered {
        out,
        buf: Vec::with_capacity(chunk),
        chunk,
        written: 0,
    };
    let mut crcs: Vec<u32> = Vec::with_capacity(plan.entries.len());
    let mut header = Vec::with_capacity(512);

    for entry in &plan.entries {
        if cancel.is_cancelled() {
            return Err(Stop::Cancelled);
        }
        let spec = entry.spec();
        let name = plan.entry_name(entry);
        let stamp = Stamp::from_ns(entry.mtime_ns);
        header.clear();
        write_lfh(&mut header, name.as_bytes(), spec, stamp);
        w.append(&header)?;
        if spec.is_dir {
            crcs.push(0);
            continue;
        }

        let opened = source.open(entry);
        let mut note = |what: &str| warn(format!("\"{name}\" {what}; re-download that file"));
        match &opened {
            None => note("could not be read and was replaced by zeros"),
            Some(o) if o.replaced || o.len != entry.size => {
                note("changed while the archive was being sent");
            }
            Some(_) => {}
        }
        let mut hasher = crc32fast::Hasher::new();
        let mut readable = opened.is_some();
        let mut offset = 0u64;
        let mut remaining = entry.size;
        let mut failed_mid_read = false;
        while remaining > 0 {
            if cancel.is_cancelled() {
                return Err(Stop::Cancelled);
            }
            let room = w.chunk - w.buf.len();
            let n = usize::try_from(remaining).map_or(room, |r| r.min(room));
            let start = w.buf.len();
            w.buf.resize(start + n, 0);
            if readable {
                if let Some(o) = &opened {
                    if o.data.read_exact_at(&mut w.buf[start..], offset).is_err() {
                        w.buf[start..].fill(0);
                        readable = false;
                        failed_mid_read = true;
                    }
                }
            }
            hasher.update(&w.buf[start..]);
            offset += n as u64;
            remaining -= n as u64;
            if w.buf.len() >= w.chunk {
                w.flush()?;
            }
        }
        if failed_mid_read && opened.as_ref().is_some_and(|o| o.len == entry.size) {
            warn(format!(
                "\"{name}\" became unreadable while being sent; re-download that file"
            ));
        }
        let crc = hasher.finalize();
        crcs.push(crc);
        header.clear();
        write_dd(&mut header, spec, crc);
        w.append(&header)?;
    }

    // Central directory.
    let l = layout(plan.specs());
    let mut offset = 0u64;
    for (entry, crc) in plan.entries.iter().zip(&crcs) {
        let spec = entry.spec();
        let name = plan.entry_name(entry);
        header.clear();
        write_cd(
            &mut header,
            name.as_bytes(),
            spec,
            Stamp::from_ns(entry.mtime_ns),
            *crc,
            offset,
        );
        w.append(&header)?;
        offset += spec.body_len();
    }
    header.clear();
    write_trailer(&mut header, l);
    w.append(&header)?;
    w.flush()?;
    debug_assert_eq!(w.written, plan.size);
    Ok(w.written)
}

/// [`Output`] that pushes chunks into a bounded channel from a blocking thread.
struct ChannelOutput {
    tx: mpsc::Sender<io::Result<Bytes>>,
    rt: tokio::runtime::Handle,
    cancel: CancellationToken,
    stall: Duration,
}

impl Output for ChannelOutput {
    fn put(&mut self, chunk: Bytes) -> Result<(), Stop> {
        let tx = &self.tx;
        let cancel = &self.cancel;
        let stall = self.stall;
        self.rt.block_on(async {
            tokio::select! {
                () = cancel.cancelled() => Err(Stop::Cancelled),
                r = tokio::time::timeout(stall, tx.send(Ok(chunk))) => match r {
                    Ok(Ok(())) => Ok(()),
                    Ok(Err(_)) => Err(Stop::ClientGone),
                    Err(_) => Err(Stop::Stalled),
                },
            }
        })
    }
}

/// Streams the archive of `plan`.
///
/// One blocking thread reads files sequentially and feeds a bounded channel
/// (`cfg.queue_depth` chunks of `cfg.chunk_size`), so memory is bounded by
/// roughly `chunk_size × (queue_depth + 2)` regardless of the archive size.
/// `permit` (the global transfer slot) is held until the archive is done.
/// If the stream ends early (cancel, stall) it yields an error so hyper
/// resets the connection instead of finishing a short body quietly.
#[must_use]
pub fn stream_zip(
    plan: Arc<ZipPlan>,
    share: Arc<Share>,
    cfg: StreamConfig,
    cancel: CancellationToken,
    permit: Option<OwnedSemaphorePermit>,
    warn: Arc<dyn Fn(String) + Send + Sync>,
) -> ReceiverStream<io::Result<Bytes>> {
    let (tx, rx) = mpsc::channel::<io::Result<Bytes>>(cfg.queue_depth.max(1));
    let rt = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let mut out = ChannelOutput {
            tx: tx.clone(),
            rt,
            cancel: cancel.clone(),
            stall: cfg.stall_timeout,
        };
        let mut source = VfsSource::new(share);
        let mut warn_fn = |m: String| warn(m);
        let result = write_archive(
            &plan,
            &mut source,
            &mut out,
            cfg.chunk_size,
            &cancel,
            &mut warn_fn,
        );
        match result {
            Ok(_) | Err(Stop::ClientGone) => {}
            Err(Stop::Cancelled) => {
                let _ = tx.try_send(Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "share stopped",
                )));
            }
            Err(Stop::Stalled) => {
                let _ = tx.try_send(Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "client stalled",
                )));
            }
        }
    });
    ReceiverStream::new(rx)
}

// ---------------------------------------------------------------------------
// Jobs
// ---------------------------------------------------------------------------

/// A planned archive waiting to be downloaded.
#[derive(Debug, Clone)]
pub struct ZipJob {
    /// The plan.
    pub plan: Arc<ZipPlan>,
    /// File name offered to the browser.
    pub name: String,
}

#[derive(Debug)]
struct StoredJob {
    session: String,
    share: String,
    job: ZipJob,
    created: Instant,
}

/// Planned archives, per session, with a TTL and a per-session cap.
#[derive(Debug, Default)]
pub struct ZipJobs {
    map: Mutex<HashMap<String, StoredJob>>,
}

impl ZipJobs {
    /// An empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Stores `job` for `session` and returns its id. The oldest job of the
    /// session is dropped when the per-session cap is reached.
    ///
    /// # Panics
    /// If the lock is poisoned by a panic in another thread.
    #[allow(clippy::expect_used)]
    pub fn insert(&self, session: &str, share: &str, job: ZipJob) -> String {
        let id = util::random_alnum(16);
        let now = Instant::now();
        let mut map = self.map.lock().expect("zip jobs lock poisoned");
        map.retain(|_, j| now.duration_since(j.created) < JOB_TTL);
        let mut mine: Vec<(Instant, String)> = map
            .iter()
            .filter(|(_, j)| j.session == session)
            .map(|(k, j)| (j.created, k.clone()))
            .collect();
        if mine.len() >= MAX_JOBS_PER_SESSION {
            mine.sort();
            for (_, k) in mine.iter().take(mine.len() + 1 - MAX_JOBS_PER_SESSION) {
                map.remove(k);
            }
        }
        map.insert(
            id.clone(),
            StoredJob {
                session: session.to_string(),
                share: share.to_string(),
                job,
                created: now,
            },
        );
        id
    }

    /// The job `id` if it belongs to `session`/`share` and has not expired.
    ///
    /// # Panics
    /// If the lock is poisoned by a panic in another thread.
    #[must_use]
    #[allow(clippy::expect_used)]
    pub fn get(&self, id: &str, session: &str, share: &str) -> Option<ZipJob> {
        let mut map = self.map.lock().expect("zip jobs lock poisoned");
        let stored = map.get(id)?;
        if stored.created.elapsed() >= JOB_TTL {
            map.remove(id);
            return None;
        }
        (stored.session == session && stored.share == share).then(|| stored.job.clone())
    }

    /// Drops every job of a share.
    ///
    /// # Panics
    /// If the lock is poisoned by a panic in another thread.
    #[allow(clippy::expect_used)]
    pub fn drop_share(&self, share: &str) {
        self.map
            .lock()
            .expect("zip jobs lock poisoned")
            .retain(|_, j| j.share != share);
    }

    /// Number of stored jobs.
    ///
    /// # Panics
    /// If the lock is poisoned by a panic in another thread.
    #[must_use]
    #[allow(clippy::expect_used)]
    pub fn len(&self) -> usize {
        self.map.lock().expect("zip jobs lock poisoned").len()
    }

    /// True if no jobs are stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::cast_possible_truncation, clippy::similar_names)]
    use super::*;
    use proptest::prelude::*;
    use std::collections::BTreeMap;

    /// Archive collected sparsely: all-zero chunks are only counted.
    #[derive(Default)]
    struct Sparse {
        total: u64,
        chunks: BTreeMap<u64, Bytes>,
    }

    impl Output for Sparse {
        fn put(&mut self, chunk: Bytes) -> Result<(), Stop> {
            if chunk.iter().any(|b| *b != 0) {
                self.chunks.insert(self.total, chunk.clone());
            }
            self.total += chunk.len() as u64;
            Ok(())
        }
    }

    impl Sparse {
        fn read(&self, off: u64, len: usize) -> Vec<u8> {
            let mut out = vec![0u8; len];
            for (&start, bytes) in self
                .chunks
                .range(off.saturating_sub(1 << 20)..off + len as u64)
            {
                let end = start + bytes.len() as u64;
                if end <= off {
                    continue;
                }
                let from = off.max(start);
                let to = (off + len as u64).min(end);
                out[(from - off) as usize..(to - off) as usize]
                    .copy_from_slice(&bytes[(from - start) as usize..(to - start) as usize]);
            }
            out
        }
        fn u16(&self, off: u64) -> u64 {
            u64::from(u16::from_le_bytes(self.read(off, 2).try_into().unwrap()))
        }
        fn u32(&self, off: u64) -> u64 {
            u64::from(u32::from_le_bytes(self.read(off, 4).try_into().unwrap()))
        }
        fn u64(&self, off: u64) -> u64 {
            u64::from_le_bytes(self.read(off, 8).try_into().unwrap())
        }
    }

    #[derive(Debug)]
    struct Parsed {
        name: String,
        size: u64,
        crc: u32,
        data_offset: u64,
    }

    /// Minimal ZIP reader (central directory, Zip64 aware) used to validate the writer.
    fn parse(a: &Sparse) -> Vec<Parsed> {
        let eocd = a.total - 22;
        assert_eq!(a.u32(eocd), u64::from(SIG_EOCD), "EOCD signature");
        let (mut count, mut cd_size, mut cd_off) =
            (a.u16(eocd + 10), a.u32(eocd + 12), a.u32(eocd + 16));
        if count == 0xFFFF || cd_size == SENTINEL32 || cd_off == SENTINEL32 {
            let loc = eocd - 20;
            assert_eq!(a.u32(loc), u64::from(SIG_LOC64));
            let rec = a.u64(loc + 8);
            assert_eq!(a.u32(rec), u64::from(SIG_EOCD64));
            count = a.u64(rec + 32);
            cd_size = a.u64(rec + 40);
            cd_off = a.u64(rec + 48);
            assert_eq!(rec, cd_off + cd_size, "zip64 EOCD follows the directory");
        } else {
            assert_eq!(eocd, cd_off + cd_size);
        }
        let mut out = Vec::new();
        let mut p = cd_off;
        for _ in 0..count {
            assert_eq!(a.u32(p), u64::from(SIG_CD));
            let flags = a.u16(p + 8);
            assert_eq!(flags & 0x0800, 0x0800, "UTF-8 flag");
            let crc = u32::try_from(a.u32(p + 16)).unwrap();
            let (mut csize, mut usize_) = (a.u32(p + 20), a.u32(p + 24));
            let (nlen, xlen, clen) = (a.u16(p + 28), a.u16(p + 30), a.u16(p + 32));
            let mut offset = a.u32(p + 42);
            let name = String::from_utf8(a.read(p + 46, nlen as usize)).unwrap();
            // extra fields
            let mut x = p + 46 + nlen;
            let end = x + xlen;
            let mut saw_ts = false;
            while x < end {
                let (id, len) = (a.u16(x), a.u16(x + 2));
                if id == 0x0001 {
                    let mut q = x + 4;
                    if usize_ == SENTINEL32 {
                        usize_ = a.u64(q);
                        q += 8;
                    }
                    if csize == SENTINEL32 {
                        csize = a.u64(q);
                        q += 8;
                    }
                    if offset == SENTINEL32 {
                        offset = a.u64(q);
                        q += 8;
                    }
                    assert_eq!(q, x + 4 + len, "zip64 extra fully consumed");
                } else if id == 0x5455 {
                    saw_ts = true;
                }
                x += 4 + len;
            }
            assert!(saw_ts, "extended timestamp present");
            assert_eq!(csize, usize_, "STORED");
            // local header
            assert_eq!(a.u32(offset), u64::from(SIG_LFH), "LFH at {offset}");
            let (lnlen, lxlen) = (a.u16(offset + 26), a.u16(offset + 28));
            assert_eq!(a.read(offset + 30, lnlen as usize), name.as_bytes());
            let data_offset = offset + 30 + lnlen + lxlen;
            if !name.ends_with('/') {
                let dd = data_offset + usize_;
                assert_eq!(a.u32(dd), u64::from(SIG_DD), "descriptor of {name}");
                assert_eq!(a.u32(dd + 4), u64::from(crc), "descriptor crc of {name}");
                if usize_ >= SENTINEL32 {
                    assert_eq!(a.u64(dd + 8), usize_);
                    assert_eq!(a.u64(dd + 16), usize_);
                } else {
                    assert_eq!(a.u32(dd + 8), usize_);
                    assert_eq!(a.u32(dd + 12), usize_);
                }
            }
            out.push(Parsed {
                name,
                size: usize_,
                crc,
                data_offset,
            });
            p += 46 + nlen + xlen + clen;
        }
        assert_eq!(p, cd_off + cd_size, "directory length");
        out
    }

    /// Entry data generated on the fly.
    struct Pattern {
        seed: u8,
        zero: bool,
    }
    impl EntryData for Pattern {
        fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
            for (i, b) in buf.iter_mut().enumerate() {
                *b = if self.zero {
                    0
                } else {
                    self.seed ^ ((offset + i as u64) % 251) as u8
                };
            }
            Ok(())
        }
    }

    struct PatternSource {
        zero: bool,
        /// Entries to treat as changed: `(vpath, actual length)`.
        shrink: Option<(String, u64)>,
    }
    impl ArchiveSource for PatternSource {
        fn open(&mut self, e: &PlanEntry) -> Option<Opened> {
            let seed = e.vpath.bytes().fold(7u8, u8::wrapping_add);
            let (len, replaced) = match &self.shrink {
                Some((v, l)) if **v == *e.vpath => (*l, true),
                _ => (e.size, false),
            };
            let data: Box<dyn EntryData> = if len == e.size {
                Box::new(Pattern {
                    seed,
                    zero: self.zero,
                })
            } else {
                Box::new(Limited {
                    inner: Pattern {
                        seed,
                        zero: self.zero,
                    },
                    len,
                })
            };
            Some(Opened {
                data,
                len,
                replaced,
            })
        }
    }

    struct Limited {
        inner: Pattern,
        len: u64,
    }
    impl EntryData for Limited {
        fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
            if offset + buf.len() as u64 > self.len {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            self.inner.read_exact_at(buf, offset)
        }
    }

    fn plan_of(items: &[(&str, bool, u64)]) -> ZipPlan {
        let mut entries = Vec::new();
        let mut tops = Vec::new();
        for (i, (name, dir, size)) in items.iter().enumerate() {
            let zip_name = nfc(name);
            tops.push(Top {
                zip_name,
                prefix_len: name.len(),
            });
            let mut e = PlanEntry {
                vpath: (*name).into(),
                top: u32::try_from(i).unwrap(),
                name_len: 0,
                kind: if *dir {
                    EntryKind::Dir
                } else {
                    EntryKind::File
                },
                size: if *dir { 0 } else { *size },
                mtime_ns: 1_700_000_000_000_000_000 + i as u64 * 1_000_000_007,
                id: FileId {
                    dev: 1,
                    ino: i as u64,
                },
            };
            let full = format!("{}{}", nfc(name), if *dir { "/" } else { "" });
            e.name_len = u32::try_from(full.len()).unwrap();
            entries.push(e);
        }
        let mut plan = ZipPlan {
            entries,
            tops,
            size: 0,
            skipped: 0,
            single_folder: None,
        };
        plan.size = zip_size(plan.specs());
        plan
    }

    fn run(plan: &ZipPlan, src: &mut PatternSource, chunk: usize) -> (Sparse, Vec<String>) {
        let mut out = Sparse::default();
        let mut warnings = Vec::new();
        let n = write_archive(
            plan,
            src,
            &mut out,
            chunk,
            &CancellationToken::new(),
            &mut |m| warnings.push(m),
        )
        .unwrap();
        assert_eq!(n, plan.size(), "bytes written vs predicted size");
        assert_eq!(out.total, plan.size());
        (out, warnings)
    }

    fn name_strategy() -> impl Strategy<Value = String> {
        prop_oneof![
            "[a-z0-9]{1,12}",
            "[a-z]{1,5} [a-z]{1,5}\\.txt",
            Just("日本語/ファイル.txt".to_string()),
            Just("emoji-😀-🎉.bin".to_string()),
            Just("cafe\u{301}.txt".to_string()), // NFD
            "[a-z]{1,200}",
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(600))]
        #[test]
        fn predicted_size_equals_generated_bytes(
            items in prop::collection::vec(
                (name_strategy(), any::<bool>(), prop_oneof![Just(0u64), 1u64..5000, 60_000u64..70_000]),
                1..40,
            ),
            chunk in prop_oneof![Just(4096usize), Just(65_536), Just(1 << 20)],
        ) {
            let named: Vec<(String, bool, u64)> = items
                .into_iter()
                .enumerate()
                .map(|(i, (n, d, s))| (format!("{i}-{n}"), d, s))
                .collect();
            let refs: Vec<(&str, bool, u64)> =
                named.iter().map(|(n, d, s)| (n.as_str(), *d, *s)).collect();
            let plan = plan_of(&refs);
            let (archive, warnings) = run(&plan, &mut PatternSource { zero: false, shrink: None }, chunk);
            prop_assert!(warnings.is_empty());
            let parsed = parse(&archive);
            prop_assert_eq!(parsed.len(), refs.len());
            for (p, (name, dir, size)) in parsed.iter().zip(&refs) {
                let mut expect = nfc(name);
                if *dir { expect.push('/'); }
                prop_assert_eq!(&p.name, &expect);
                prop_assert_eq!(p.size, if *dir { 0 } else { *size });
                if !*dir {
                    let data = archive.read(p.data_offset, usize::try_from(p.size).unwrap());
                    let seed = name.bytes().fold(7u8, u8::wrapping_add);
                    let want: Vec<u8> = (0..p.size).map(|i| seed ^ (i % 251) as u8).collect();
                    prop_assert!(data == want, "data mismatch for {}", name);
                    prop_assert_eq!(crc32fast::hash(&data), p.crc);
                }
            }
        }
    }

    #[test]
    fn empty_and_zero_byte_entries() {
        let plan = plan_of(&[("empty.txt", false, 0), ("dir", true, 0)]);
        let (a, _) = run(
            &plan,
            &mut PatternSource {
                zero: true,
                shrink: None,
            },
            4096,
        );
        let p = parse(&a);
        assert_eq!(p[0].name, "empty.txt");
        assert_eq!(p[0].size, 0);
        assert_eq!(p[0].crc, 0);
        assert_eq!(p[1].name, "dir/");
        // known size of a minimal one-file archive
        let one = plan_of(&[("a", false, 0)]);
        assert_eq!(one.size(), (30 + 1 + 9) + 16 + (46 + 1 + 9) + 22);
    }

    #[test]
    fn unicode_names_are_nfc_normalised() {
        let plan = plan_of(&[("cafe\u{301}.txt", false, 3)]);
        assert_eq!(plan.entry_name(&plan.entries[0]), "caf\u{e9}.txt");
    }

    #[test]
    fn seventy_thousand_entries_use_a_zip64_directory() {
        let names: Vec<String> = (0..70_000).map(|i| format!("f/{i}.txt")).collect();
        let refs: Vec<(&str, bool, u64)> = names.iter().map(|n| (n.as_str(), false, 3)).collect();
        let plan = plan_of(&refs);
        assert!(layout(plan.specs()).zip64_eocd);
        let (a, w) = run(
            &plan,
            &mut PatternSource {
                zero: false,
                shrink: None,
            },
            1 << 20,
        );
        assert!(w.is_empty());
        let parsed = parse(&a);
        assert_eq!(parsed.len(), 70_000);
        assert_eq!(parsed[69_999].name, "f/69999.txt");
    }

    #[test]
    fn a_file_over_4_gib_is_zip64() {
        let size = SENTINEL32 + 1 + 12_345;
        let plan = plan_of(&[
            ("small.txt", false, 5),
            ("big.bin", false, size),
            ("after.txt", false, 7),
        ]);
        let (a, w) = run(
            &plan,
            &mut PatternSource {
                zero: true,
                shrink: None,
            },
            1 << 20,
        );
        assert!(w.is_empty());
        let parsed = parse(&a);
        assert_eq!(parsed[1].size, size);
        assert_eq!(parsed[2].size, 7);
        // CRC of the zeros
        let mut h = crc32fast::Hasher::new();
        let zeros = vec![0u8; 1 << 20];
        let mut left = size;
        while left > 0 {
            let n = left.min(zeros.len() as u64) as usize;
            h.update(&zeros[..n]);
            left -= n as u64;
        }
        assert_eq!(parsed[1].crc, h.finalize());
        // `after.txt` starts beyond 4 GiB: its offset needs the Zip64 extra
        assert!(parsed[2].data_offset > SENTINEL32);
    }

    #[test]
    fn size_stays_exact_when_a_file_shrinks_or_grows() {
        let plan = plan_of(&[("a.txt", false, 5000), ("b.txt", false, 10)]);
        let (shrunk, w) = run(
            &plan,
            &mut PatternSource {
                zero: false,
                shrink: Some(("a.txt".into(), 1200)),
            },
            4096,
        );
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(w[0].contains("a.txt"));
        let p = parse(&shrunk);
        let data = shrunk.read(p[0].data_offset, 5000);
        assert_eq!(
            crc32fast::hash(&data),
            p[0].crc,
            "crc covers the padded bytes"
        );
        assert!(data[1200..].iter().all(|b| *b == 0), "tail is zero padded");

        // grown: the real file is longer than declared; only the declared bytes are sent
        let (grown, w) = run(
            &plan,
            &mut PatternSource {
                zero: false,
                shrink: Some(("a.txt".into(), 9000)),
            },
            4096,
        );
        assert_eq!(w.len(), 1);
        assert_eq!(grown.total, plan.size());
        parse(&grown);
    }

    #[test]
    fn cancel_stops_the_writer() {
        let plan = plan_of(&[("a.txt", false, 100_000)]);
        let cancel = CancellationToken::new();
        cancel.cancel();
        let mut out = Sparse::default();
        let r = write_archive(
            &plan,
            &mut PatternSource {
                zero: false,
                shrink: None,
            },
            &mut out,
            4096,
            &cancel,
            &mut |_| {},
        );
        assert_eq!(r, Err(Stop::Cancelled));
    }

    /// Found by the `zip_plan_names` fuzz target: dots and blanks interleaved
    /// at the start used to leave a leading dot behind.
    #[test]
    fn sanitize_zip_name_never_keeps_a_leading_dot() {
        for raw in [
            ". .intcshari",
            ". \0\0\0/.\0\0.\nintcshari",
            " . . x",
            "\t.\t.y",
        ] {
            let name = sanitize_zip_name(raw).expect("a name remains");
            assert!(!name.starts_with('.') && !name.starts_with(' '), "{name:?}");
            assert!(name.to_ascii_lowercase().ends_with(".zip"), "{name:?}");
        }
        assert_eq!(sanitize_zip_name(". ."), None);
    }

    #[test]
    fn name_helpers() {
        assert_eq!(numbered("a.txt", 2, false), "a (2).txt");
        assert_eq!(numbered("photos", 3, true), "photos (3)");
        assert_eq!(numbered(".bashrc", 2, false), ".bashrc (2)");
        assert_eq!(
            sanitize_zip_name("my/files"),
            Some("myfiles.zip".to_string())
        );
        assert_eq!(sanitize_zip_name("x.ZIP"), Some("x.ZIP".to_string()));
        assert_eq!(sanitize_zip_name("..\\.."), None);
        assert_eq!(sanitize_zip_name("  "), None);
        let t = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        assert_eq!(
            default_zip_name(None, "My Mac", t),
            "AlchemyDrop-My-Mac-20231114-2213.zip"
        );
        assert_eq!(default_zip_name(Some("Photos"), "h", t), "Photos.zip");
    }

    #[test]
    fn jobs_are_scoped_capped_and_expire() {
        let jobs = ZipJobs::new();
        let plan = Arc::new(plan_of(&[("a", false, 1)]));
        let job = || ZipJob {
            plan: Arc::clone(&plan),
            name: "a.zip".into(),
        };
        let first = jobs.insert("s1", "share", job());
        assert!(jobs.get(&first, "s1", "share").is_some());
        assert!(jobs.get(&first, "s2", "share").is_none(), "other session");
        assert!(jobs.get(&first, "s1", "other").is_none(), "other share");
        for _ in 0..MAX_JOBS_PER_SESSION {
            jobs.insert("s1", "share", job());
        }
        assert!(jobs.get(&first, "s1", "share").is_none(), "oldest evicted");
        assert_eq!(jobs.len(), MAX_JOBS_PER_SESSION);
        jobs.insert("s2", "share", job());
        jobs.drop_share("share");
        assert!(jobs.is_empty());
    }
}

//! The download engine: manifest streaming, scheduling, segmented ranged
//! reads, crash-safe resume, SHA-256 verification and finalisation.
//!
//! Shape of a run:
//!
//! ```text
//! manifest reader ──(bounded queue)──▶ dispatcher ──▶ one task per file
//!                                                      └─ segments (≤ --segments) ──▶ connection permits (--parallel)
//! ```
//!
//! * Files are written with positional writes into a preallocated
//!   `<name>.alchemydrop-part`; nothing is ever buffered beyond 2 × 512 KiB per
//!   running segment.
//! * A segment is `done` only after its bytes are written and `fdatasync`ed;
//!   long segments also checkpoint every [`CHECKPOINT_BYTES`], so a crash
//!   loses little work.
//! * The source is untrusted: every path is sanitised, nothing is written
//!   outside the output directory, symlinks are never created or followed.

use crate::{
    api::{retry_after, Api, ManifestEntry, ManifestReader, ReqError},
    error::GetError,
    fsutil,
    pin::Trust,
    report::{Event, Failure, Reporter, Summary},
    sanitize::{sanitize_vpath, SafePath, PART_SUFFIX},
    state::{FileState, Segment, State},
    url::ShareUrl,
};
use alchemydrop_core::redact::Redacted;
use reqwest::{
    header::{HeaderName, CONTENT_RANGE, IF_RANGE, RANGE},
    StatusCode,
};
use std::{
    collections::HashSet,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant, SystemTime},
};
use tokio::{sync::Semaphore, task::JoinSet};
use tokio_util::sync::CancellationToken;

/// Write buffer per half of the double buffer (2 × 512 KiB = 1 MiB per segment).
const BUF_BYTES: usize = 512 * 1024;
/// Durable progress is recorded after this many bytes within a segment.
const CHECKPOINT_BYTES: u64 = 8 * 1024 * 1024;
/// Manifest entries queued ahead of the downloaders.
const QUEUE_DEPTH: usize = 10_000;
/// Network failures tolerated in a row (without progress) before a file fails.
const MAX_ATTEMPTS: u32 = 6;
/// Times a changed source file is re-planned before giving up.
const MAX_RESTARTS: u32 = 2;

/// Everything `run` needs to know.
#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)] // independent switches mirroring the CLI flags
pub struct GetOptions {
    /// The share link.
    pub url: ShareUrl,
    /// Output directory (created when missing).
    pub output: PathBuf,
    /// Virtual path to download (`""` = the whole share).
    pub path: String,
    /// Concurrent HTTP connections.
    pub parallel: usize,
    /// Segments per large file.
    pub segments: usize,
    /// Files of at least this size are segmented.
    pub segment_min: u64,
    /// Compare the SHA-256 with the sender's before finalising.
    pub verify: bool,
    /// Share password, if the caller already has it.
    pub password: Option<Redacted<String>>,
    /// Accept any certificate (dangerous; signatures are still verified).
    pub insecure_accept_any_cert: bool,
    /// Plan only: nothing is written.
    pub dry_run: bool,
    /// Replace existing files that alchemydrop did not download.
    pub overwrite: bool,
    /// How long to wait for the sender to compute a SHA-256.
    pub hash_timeout: Duration,
}

impl GetOptions {
    /// Options with the documented defaults.
    #[must_use]
    pub fn new(url: ShareUrl, output: PathBuf) -> Self {
        Self {
            url,
            output,
            path: String::new(),
            parallel: 8,
            segments: 4,
            segment_min: 64 * 1024 * 1024,
            verify: true,
            password: None,
            insecure_accept_any_cert: false,
            dry_run: false,
            overwrite: false,
            hash_timeout: Duration::from_mins(10),
        }
    }
}

/// Characters that could mess with a terminal are shown as `?`.
fn printable(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

struct Planned {
    entry: ManifestEntry,
    safe: SafePath,
    display: Arc<str>,
}

struct Ctx {
    api: Arc<Api>,
    reporter: Arc<dyn Reporter>,
    state: State,
    root: PathBuf,
    opts: GetOptions,
    conns: Semaphore,
    run_cancel: CancellationToken,
    used: Mutex<HashSet<String>>,
    fatal: Mutex<Option<GetError>>,
    ok: AtomicU64,
    failed: AtomicU64,
    skipped: AtomicU64,
    bytes: AtomicU64,
    planned_files: AtomicU64,
    planned_bytes: AtomicU64,
    to_download_files: AtomicU64,
    to_download_bytes: AtomicU64,
    failures: Mutex<Vec<Failure>>,
}

impl Ctx {
    fn emit(&self, event: Event) {
        self.reporter.event(event);
    }

    fn set_fatal(&self, error: GetError) {
        let mut g = self
            .fatal
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if g.is_none() {
            *g = Some(error);
        }
        drop(g);
        self.run_cancel.cancel();
    }

    fn fail(&self, display: &Arc<str>, error: String) -> FileResult {
        self.failed.fetch_add(1, Ordering::Relaxed);
        self.failures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(Failure {
                vpath: display.to_string(),
                error: error.clone(),
            });
        self.emit(Event::FileFailed {
            vpath: Arc::clone(display),
            error,
        });
        FileResult::Failed
    }
}

#[derive(Debug, PartialEq, Eq)]
enum FileResult {
    Done,
    Skipped,
    Failed,
    Cancelled,
}

/// Failure modes of one segment.
enum SegErr {
    /// Network trouble: try again from the current position.
    Retry(String),
    /// The sender's file changed (`If-Range` mismatch or size change).
    Changed,
    /// Give up on this file.
    Failed(String),
    /// Stop the whole run.
    Fatal(GetError),
    /// The run was cancelled.
    Cancelled,
}

impl From<ReqError> for SegErr {
    fn from(e: ReqError) -> Self {
        match e {
            ReqError::Fatal(GetError::Interrupted) => Self::Cancelled,
            ReqError::Fatal(e) => Self::Fatal(e),
            ReqError::Transient(m) => Self::Retry(m),
        }
    }
}

/// Downloads a share (or a sub-path of it).
///
/// Per-file failures are collected in the returned [`Summary`]; the `Err`
/// cases stop the whole run (bad link, auth, pin mismatch, cancellation).
///
/// # Errors
/// See [`GetError`].
#[allow(clippy::too_many_lines)]
pub async fn run(
    opts: GetOptions,
    reporter: Arc<dyn Reporter>,
    cancel: CancellationToken,
) -> Result<Summary, GetError> {
    let started = Instant::now();
    let trust = trust_for(&opts, reporter.as_ref())?;
    if opts.parallel == 0 || opts.segments == 0 {
        return Err(GetError::Usage(
            "--parallel and --segments must be at least 1".into(),
        ));
    }
    let api = tokio::select! {
        r = Api::connect(
            opts.url.clone(),
            trust,
            opts.parallel,
            opts.password.clone(),
        ) => r?,
        () = cancel.cancelled() => return Err(GetError::Interrupted),
    };

    let root = prepare_output(&opts.output, opts.dry_run).await?;
    let state = State::load(&root, &opts.url.share_id, &opts.url.without_secrets());
    let run_cancel = cancel.child_token();
    let ctx = Arc::new(Ctx {
        api,
        reporter,
        state: state.clone(),
        root,
        conns: Semaphore::new(opts.parallel),
        opts,
        run_cancel: run_cancel.clone(),
        used: Mutex::new(HashSet::new()),
        fatal: Mutex::new(None),
        ok: AtomicU64::new(0),
        failed: AtomicU64::new(0),
        skipped: AtomicU64::new(0),
        bytes: AtomicU64::new(0),
        planned_files: AtomicU64::new(0),
        planned_bytes: AtomicU64::new(0),
        to_download_files: AtomicU64::new(0),
        to_download_bytes: AtomicU64::new(0),
        failures: Mutex::new(Vec::new()),
    });

    let stop_autosave = CancellationToken::new();
    let autosave =
        (!ctx.opts.dry_run).then(|| tokio::spawn(state.clone().autosave(stop_autosave.clone())));

    let (tx, mut rx) = tokio::sync::mpsc::channel::<Planned>(QUEUE_DEPTH);
    let reader_ctx = Arc::clone(&ctx);
    let reader = tokio::spawn(async move {
        let result = read_manifest(&reader_ctx, tx).await;
        if let Err(e) = result {
            reader_ctx.set_fatal(e);
        }
    });

    let file_slots = Arc::new(Semaphore::new(ctx.opts.parallel));
    let mut files = JoinSet::new();
    loop {
        let next = tokio::select! {
            n = rx.recv() => n,
            () = run_cancel.cancelled() => None,
        };
        let Some(planned) = next else { break };
        let Ok(slot) = Arc::clone(&file_slots).acquire_owned().await else {
            break;
        };
        let task_ctx = Arc::clone(&ctx);
        files.spawn(async move {
            let _slot = slot;
            process_file(&task_ctx, planned).await
        });
        // Reap finished tasks so the set stays small on huge trees.
        while let Some(done) = files.try_join_next() {
            check_joined(&ctx, done);
        }
    }
    reader.abort();
    while let Some(done) = files.join_next().await {
        check_joined(&ctx, done);
    }

    stop_autosave.cancel();
    if let Some(handle) = autosave {
        let _ = handle.await;
    }

    let fatal = ctx
        .fatal
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    if let Some(e) = fatal {
        return Err(e);
    }
    if cancel.is_cancelled() {
        return Err(GetError::Interrupted);
    }

    ctx.emit(Event::PlanComplete {
        files: ctx.planned_files.load(Ordering::Relaxed),
        bytes: ctx.planned_bytes.load(Ordering::Relaxed),
    });
    let failures = std::mem::take(
        &mut *ctx
            .failures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    Ok(Summary {
        files_ok: ctx.ok.load(Ordering::Relaxed),
        files_failed: ctx.failed.load(Ordering::Relaxed),
        files_skipped: ctx.skipped.load(Ordering::Relaxed),
        bytes: ctx.bytes.load(Ordering::Relaxed),
        duration: started.elapsed(),
        failures,
        planned_files: ctx.to_download_files.load(Ordering::Relaxed),
        planned_bytes: ctx.to_download_bytes.load(Ordering::Relaxed),
    })
}

fn check_joined(ctx: &Ctx, joined: Result<FileResult, tokio::task::JoinError>) {
    if let Err(e) = joined {
        ctx.set_fatal(GetError::Runtime(format!(
            "internal error: a download task failed ({e})"
        )));
    }
}

fn trust_for(opts: &GetOptions, reporter: &dyn Reporter) -> Result<Option<Trust>, GetError> {
    if opts.url.is_https() {
        match (opts.url.pin, opts.insecure_accept_any_cert) {
            (Some(pin), false) => Ok(Some(Trust::Pinned(pin))),
            (Some(_), true) => {
                reporter.event(Event::Warning(
                    "--insecure-accept-any-cert: the fingerprint in the link is ignored; \
                     anyone on the network could impersonate the sender"
                        .into(),
                ));
                Ok(Some(Trust::Any))
            }
            (None, true) => {
                reporter.event(Event::Warning(
                    "--insecure-accept-any-cert: the link has no fingerprint, so the sender \
                     is NOT authenticated; anyone on the network could impersonate it"
                        .into(),
                ));
                Ok(Some(Trust::Any))
            }
            (None, false) => Err(GetError::Usage(
                "this https link has no fingerprint (#fp=...), so the sender cannot be \
                 verified. Use the complete link shown by the sender, or pass \
                 --insecure-accept-any-cert to skip the check (not recommended)"
                    .into(),
            )),
        }
    } else {
        reporter.event(Event::Notice(
            "this transfer is unencrypted (plain http): anyone on the network can read it. \
             Ask the sender for a --tls link for confidential files"
                .into(),
        ));
        Ok(None)
    }
}

async fn prepare_output(output: &Path, dry_run: bool) -> Result<PathBuf, GetError> {
    let output = output.to_path_buf();
    tokio::task::spawn_blocking(move || {
        if !dry_run {
            fs::create_dir_all(&output)
                .map_err(|e| GetError::io(&format!("cannot create {}", output.display()), &e))?;
        }
        match fs::canonicalize(&output) {
            Ok(p) if p.is_dir() => Ok(p),
            Ok(p) => Err(GetError::Usage(format!(
                "{} is not a directory",
                p.display()
            ))),
            Err(_) if dry_run => Ok(output),
            Err(e) => Err(GetError::io(
                &format!("cannot use {}", output.display()),
                &e,
            )),
        }
    })
    .await
    .map_err(|e| GetError::Runtime(e.to_string()))?
}

// ---------------------------------------------------------------------------
// Manifest → plan
// ---------------------------------------------------------------------------

/// Streams the manifest (restarting it when the connection breaks, skipping
/// what was already queued) and feeds the downloaders.
async fn read_manifest(
    ctx: &Arc<Ctx>,
    tx: tokio::sync::mpsc::Sender<Planned>,
) -> Result<(), GetError> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut failures_in_a_row = 0u32;
    loop {
        let mut reader = match open_manifest(ctx, &ctx.opts.path).await {
            Ok(r) => r,
            Err(ReqError::Transient(m)) => {
                failures_in_a_row += 1;
                if failures_in_a_row > MAX_ATTEMPTS {
                    return Err(GetError::Runtime(format!(
                        "could not read the file list: {m}"
                    )));
                }
                backoff(ctx, failures_in_a_row).await;
                continue;
            }
            Err(e) => return Err(e.into_get_error()),
        };
        loop {
            match reader.next().await {
                Ok(Some(entry)) => {
                    failures_in_a_row = 0;
                    if !seen.insert(entry.vpath.clone()) {
                        continue;
                    }
                    if let Some(planned) = plan_entry(ctx, entry).await {
                        if tx.send(planned).await.is_err() {
                            return Ok(());
                        }
                    }
                }
                Ok(None) => return Ok(()),
                Err(ReqError::Transient(m)) => {
                    failures_in_a_row += 1;
                    if failures_in_a_row > MAX_ATTEMPTS {
                        return Err(GetError::Runtime(format!(
                            "the file list stopped arriving: {m}"
                        )));
                    }
                    tracing::debug!(error = %m, "manifest stream broke; restarting it");
                    backoff(ctx, failures_in_a_row).await;
                    break;
                }
                Err(e) => return Err(e.into_get_error()),
            }
        }
    }
}

async fn open_manifest(ctx: &Ctx, vpath: &str) -> Result<ManifestReader, ReqError> {
    tokio::select! {
        r = ctx.api.manifest(vpath) => r,
        () = ctx.run_cancel.cancelled() => Err(ReqError::Fatal(GetError::Interrupted)),
    }
}

async fn backoff(ctx: &Ctx, attempt: u32) {
    let delay = Duration::from_millis(250 * 2u64.pow(attempt.min(5)));
    tokio::select! {
        () = tokio::time::sleep(delay) => {}
        () = ctx.run_cancel.cancelled() => {}
    }
}

/// Validates one manifest entry. Directories are created on the spot, files
/// become [`Planned`] work; anything unsafe is reported and dropped.
async fn plan_entry(ctx: &Arc<Ctx>, entry: ManifestEntry) -> Option<Planned> {
    let shown: Arc<str> = Arc::from(printable(&entry.vpath));
    let safe = match sanitize_vpath(&entry.vpath) {
        Ok(s) => s,
        Err(why) => {
            if entry.kind == "file" {
                ctx.fail(
                    &shown,
                    format!("refused an unsafe name from the sender: {why}"),
                );
            } else {
                ctx.emit(Event::Warning(format!(
                    "ignored an unsafe folder name from the sender ({why}): {shown}"
                )));
            }
            return None;
        }
    };
    if safe.changed {
        ctx.emit(Event::Renamed {
            vpath: shown.to_string(),
            to: printable(&safe.display()),
        });
    }
    match entry.kind.as_str() {
        "dir" => {
            if !ctx.opts.dry_run {
                let root = ctx.root.clone();
                let comps = safe.components.clone();
                let made =
                    tokio::task::spawn_blocking(move || fsutil::ensure_dir_path(&root, &comps))
                        .await;
                if let Ok(Err(e)) = made {
                    ctx.emit(Event::Warning(format!("cannot create folder {shown}: {e}")));
                }
            }
            None
        }
        "file" => {
            let (Some(size), Some(_)) = (entry.size, entry.etag.as_ref()) else {
                ctx.fail(
                    &shown,
                    "the sender's file list has no size or ETag for this file".into(),
                );
                return None;
            };
            let key = safe.display().to_lowercase();
            let fresh = ctx
                .used
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(key);
            if !fresh {
                ctx.fail(
                    &shown,
                    "another file maps to the same name on this computer".into(),
                );
                return None;
            }
            let files = ctx.planned_files.fetch_add(1, Ordering::Relaxed) + 1;
            let bytes = ctx.planned_bytes.fetch_add(size, Ordering::Relaxed) + size;
            ctx.emit(Event::Planned { files, bytes });
            Some(Planned {
                entry,
                safe,
                display: shown,
            })
        }
        other => {
            ctx.emit(Event::Warning(format!(
                "skipped {shown}: unsupported entry type '{}'",
                printable(other)
            )));
            None
        }
    }
}

// ---------------------------------------------------------------------------
// One file
// ---------------------------------------------------------------------------

/// What to do with a file after looking at the disk and the saved state.
#[derive(Debug)]
enum Decision {
    Skip(&'static str),
    Fail(String),
    Fresh,
    Resume(FileState),
}

struct Paths {
    final_path: PathBuf,
    part_path: PathBuf,
}

fn paths_for(root: &Path, safe: &SafePath) -> Paths {
    let final_path = safe.join_to(root);
    let mut name = final_path
        .file_name()
        .map(std::ffi::OsStr::to_os_string)
        .unwrap_or_default();
    name.push(PART_SUFFIX);
    let part_path = final_path.with_file_name(name);
    Paths {
        final_path,
        part_path,
    }
}

fn mtimes_match(local: SystemTime, remote_ms: i64) -> bool {
    let local_ms = fsutil::unix_ms(local);
    (local_ms - remote_ms).abs() <= 2000
}

/// Looks at the disk and the saved state (blocking).
fn decide(
    paths: &Paths,
    saved: Option<&FileState>,
    size: u64,
    etag: &str,
    mtime_ms: i64,
    overwrite: bool,
) -> Decision {
    if let Ok(meta) = fs::symlink_metadata(&paths.final_path) {
        if !meta.is_file() {
            return Decision::Fail(
                "a folder or symbolic link is in the way; refusing to touch it".into(),
            );
        }
        let ours = saved.is_some_and(|s| s.complete);
        let same_download = saved.is_some_and(|s| s.complete && s.etag == etag && s.size == size);
        let looks_equal =
            meta.len() == size && meta.modified().is_ok_and(|t| mtimes_match(t, mtime_ms));
        if meta.len() == size && (same_download || looks_equal) {
            return Decision::Skip("already downloaded");
        }
        if !ours && !overwrite {
            return Decision::Fail(
                "a different file with this name already exists (not downloaded by alchemydrop); \
                 use --overwrite to replace it"
                    .into(),
            );
        }
    }
    if let Some(s) = saved {
        let part_ok = fsutil::is_regular_file(&paths.part_path)
            && fs::metadata(&paths.part_path).is_ok_and(|m| m.len() == size);
        if !s.complete
            && s.size == size
            && s.etag == etag
            && part_ok
            && segments_valid(&s.segments, size)
        {
            return Decision::Resume(s.clone());
        }
    }
    Decision::Fresh
}

/// The segments tile `0..size` without gaps and their counters make sense.
fn segments_valid(segments: &[Segment], size: u64) -> bool {
    let mut next = 0u64;
    for s in segments {
        if s.start != next || s.end < s.start || s.end >= size || s.written > s.len() {
            return false;
        }
        next = s.end + 1;
    }
    next == size && !segments.is_empty()
}

/// Splits a file into ranges.
fn plan_segments(size: u64, segments: usize, segment_min: u64) -> Vec<Segment> {
    let n = if size >= segment_min && segments > 1 {
        u64::try_from(segments).unwrap_or(1).min(size).max(1)
    } else {
        1
    };
    let chunk = size.div_ceil(n);
    let mut out = Vec::new();
    let mut start = 0;
    while start < size {
        let end = (start + chunk).min(size) - 1;
        out.push(Segment {
            start,
            end,
            written: 0,
            done: false,
        });
        start = end + 1;
    }
    out
}

/// Everything one attempt at a file needs.
struct FileRun {
    vpath: String,
    display: Arc<str>,
    etag: String,
    size: u64,
    file: Arc<File>,
    cancel: CancellationToken,
    /// Bytes reported as progress for this attempt (resumed bytes included).
    progress: AtomicU64,
}

// One file's whole life (plan, attempts, restarts, verify, finalise) shares many locals; splitting it
// would only scatter them across helpers.
#[allow(clippy::too_many_lines)]
async fn process_file(ctx: &Arc<Ctx>, planned: Planned) -> FileResult {
    let Planned {
        mut entry,
        safe,
        display,
    } = planned;
    let paths = Arc::new(paths_for(&ctx.root, &safe));
    let mut restarts = 0u32;
    let mut verify_failures = 0u32;
    loop {
        if ctx.run_cancel.is_cancelled() {
            return FileResult::Cancelled;
        }
        let (Some(size), Some(etag)) = (entry.size, entry.etag.clone()) else {
            return ctx.fail(
                &display,
                "the sender's file list has no size or ETag".into(),
            );
        };
        // Look at the disk.
        let decision = {
            let paths = Arc::clone(&paths);
            let saved = ctx.state.get(&entry.vpath);
            let (etag, mtime, overwrite) = (etag.clone(), entry.mtime_ms, ctx.opts.overwrite);
            match tokio::task::spawn_blocking(move || {
                decide(&paths, saved.as_ref(), size, &etag, mtime, overwrite)
            })
            .await
            {
                Ok(d) => d,
                Err(e) => return ctx.fail(&display, format!("internal error: {e}")),
            }
        };
        let resume = match decision {
            Decision::Skip(reason) => {
                ctx.skipped.fetch_add(1, Ordering::Relaxed);
                if ctx.opts.dry_run {
                    ctx.emit(Event::DryRun {
                        vpath: Arc::clone(&display),
                        size,
                        action: "skip",
                    });
                } else {
                    ctx.emit(Event::FileSkipped {
                        vpath: Arc::clone(&display),
                        size,
                        reason: reason.to_string(),
                    });
                }
                return FileResult::Skipped;
            }
            Decision::Fail(why) => return ctx.fail(&display, why),
            Decision::Fresh => None,
            Decision::Resume(s) => Some(s),
        };
        if ctx.opts.dry_run {
            ctx.to_download_files.fetch_add(1, Ordering::Relaxed);
            let remaining = resume.as_ref().map_or(size, |s| {
                size - s
                    .segments
                    .iter()
                    .map(|g| if g.done { g.len() } else { g.written })
                    .sum::<u64>()
            });
            ctx.to_download_bytes
                .fetch_add(remaining, Ordering::Relaxed);
            ctx.emit(Event::DryRun {
                vpath: Arc::clone(&display),
                size,
                action: if resume.is_some() {
                    "resume"
                } else {
                    "download"
                },
            });
            return FileResult::Done;
        }

        // Prepare the part file and the saved plan.
        let resumed_bytes = resume.as_ref().map_or(0, |s| {
            s.segments
                .iter()
                .map(|g| if g.done { g.len() } else { g.written })
                .sum()
        });
        let prepared = {
            let paths = Arc::clone(&paths);
            let safe = safe.clone();
            let root = ctx.root.clone();
            let resume = resume.clone();
            let (segments, segment_min) = (ctx.opts.segments, ctx.opts.segment_min);
            tokio::task::spawn_blocking(move || {
                prepare_part(&root, &safe, &paths, size, resume, segments, segment_min)
            })
            .await
        };
        let (file, segments) = match prepared {
            Ok(Ok(p)) => p,
            Ok(Err(e)) => return ctx.fail(&display, format!("cannot prepare the file: {e}")),
            Err(e) => return ctx.fail(&display, format!("internal error: {e}")),
        };
        ctx.state.set(
            &entry.vpath,
            FileState {
                size,
                etag: etag.clone(),
                mtime_ms: entry.mtime_ms,
                complete: false,
                segments: segments.clone(),
            },
        );
        ctx.emit(Event::FileStarted {
            vpath: Arc::clone(&display),
            size,
            resumed_bytes,
        });
        if resumed_bytes > 0 {
            ctx.emit(Event::Bytes {
                vpath: Arc::clone(&display),
                delta: resumed_bytes,
            });
        }

        let run = Arc::new(FileRun {
            vpath: entry.vpath.clone(),
            display: Arc::clone(&display),
            etag: etag.clone(),
            size,
            file: Arc::new(file),
            cancel: ctx.run_cancel.child_token(),
            progress: AtomicU64::new(resumed_bytes),
        });
        let outcome = run_segments(ctx, &run, &segments).await;
        match outcome {
            Ok(()) => {}
            Err(SegErr::Cancelled) => return FileResult::Cancelled,
            Err(SegErr::Fatal(e)) => {
                ctx.set_fatal(e);
                return FileResult::Cancelled;
            }
            Err(SegErr::Failed(m) | SegErr::Retry(m)) => return ctx.fail(&display, m),
            Err(SegErr::Changed) => {
                restarts += 1;
                if restarts > MAX_RESTARTS {
                    return ctx.fail(&display, "the file keeps changing on the sender".into());
                }
                ctx.emit(Event::Warning(format!(
                    "{display} changed on the sender; downloading it again from the start"
                )));
                match restart(
                    ctx,
                    &paths,
                    &display,
                    &entry.vpath,
                    run.progress.load(Ordering::Relaxed),
                )
                .await
                {
                    Ok(fresh) => {
                        entry = fresh;
                        continue;
                    }
                    Err(m) => return ctx.fail(&display, m),
                }
            }
        }

        // Verify, then finalise.
        if ctx.opts.verify && size > 0 {
            ctx.emit(Event::Verifying {
                vpath: Arc::clone(&display),
            });
            match verify(ctx, &entry, &paths.part_path).await {
                Ok(true) => {}
                Ok(false) => {
                    verify_failures += 1;
                    if verify_failures > 1 {
                        let _ = fs::remove_file(&paths.part_path);
                        ctx.state.remove(&entry.vpath);
                        return ctx
                            .fail(&display, "SHA-256 mismatch after downloading twice".into());
                    }
                    ctx.emit(Event::Warning(format!(
                        "{display}: SHA-256 mismatch; downloading it again"
                    )));
                    match restart(
                        ctx,
                        &paths,
                        &display,
                        &entry.vpath,
                        run.progress.load(Ordering::Relaxed),
                    )
                    .await
                    {
                        Ok(fresh) => {
                            entry = fresh;
                            continue;
                        }
                        Err(m) => return ctx.fail(&display, m),
                    }
                }
                Err(SegErr::Cancelled) => return FileResult::Cancelled,
                Err(SegErr::Fatal(e)) => {
                    ctx.set_fatal(e);
                    return FileResult::Cancelled;
                }
                Err(SegErr::Failed(m) | SegErr::Retry(m)) => return ctx.fail(&display, m),
                Err(SegErr::Changed) => {
                    return ctx.fail(&display, "changed while verifying".into())
                }
            }
        }
        let finished = {
            let paths = Arc::clone(&paths);
            let file = Arc::clone(&run.file);
            let mtime = entry.mtime_ms;
            tokio::task::spawn_blocking(move || finalize(&paths, &file, mtime)).await
        };
        match finished {
            Ok(Ok(())) => {
                ctx.state.mark_complete(&entry.vpath);
                ctx.ok.fetch_add(1, Ordering::Relaxed);
                ctx.emit(Event::FileDone {
                    vpath: Arc::clone(&display),
                    size,
                });
                return FileResult::Done;
            }
            Ok(Err(e)) => return ctx.fail(&display, format!("cannot finish the file: {e}")),
            Err(e) => return ctx.fail(&display, format!("internal error: {e}")),
        }
    }
}

/// Throws away a half-done file and fetches the sender's current facts about it.
async fn restart(
    ctx: &Arc<Ctx>,
    paths: &Arc<Paths>,
    display: &Arc<str>,
    vpath: &str,
    counted: u64,
) -> Result<ManifestEntry, String> {
    let part = paths.part_path.clone();
    let _ = tokio::task::spawn_blocking(move || fs::remove_file(part)).await;
    ctx.state.remove(vpath);
    ctx.emit(Event::Rewound {
        vpath: Arc::clone(display),
        bytes: counted,
    });
    let mut reader = ctx.api.manifest(vpath).await.map_err(|e| {
        format!(
            "could not refresh the file's details: {}",
            e.into_get_error()
        )
    })?;
    loop {
        match reader.next().await {
            Ok(Some(e)) if e.vpath == vpath && e.kind == "file" => return Ok(e),
            Ok(Some(_)) => {}
            Ok(None) => return Err("the file is no longer shared".into()),
            Err(e) => {
                return Err(format!(
                    "could not refresh the file's details: {}",
                    e.into_get_error()
                ))
            }
        }
    }
}

/// Creates (or reopens) the part file. Blocking.
fn prepare_part(
    root: &Path,
    safe: &SafePath,
    paths: &Paths,
    size: u64,
    resume: Option<FileState>,
    segments: usize,
    segment_min: u64,
) -> io::Result<(File, Vec<Segment>)> {
    fsutil::ensure_parents(root, &safe.components)?;
    if let Some(saved) = resume {
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&paths.part_path)?;
        return Ok((file, saved.segments));
    }
    match fs::symlink_metadata(&paths.part_path) {
        Ok(_) => fs::remove_file(&paths.part_path)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    // `create_new` (O_EXCL) never follows a symlink that appeared in the meantime.
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&paths.part_path)?;
    file.set_len(size)?;
    Ok((file, plan_segments(size, segments, segment_min)))
}

/// Sets the modification time and moves the part file into place. Blocking.
fn finalize(paths: &Paths, file: &File, mtime_ms: i64) -> io::Result<()> {
    file.sync_all()?;
    // Best effort: a file system that cannot set times is not a failure.
    let _ = file.set_modified(fsutil::from_unix_ms(mtime_ms));
    #[cfg(windows)]
    {
        let _ = fs::remove_file(&paths.final_path);
    }
    fs::rename(&paths.part_path, &paths.final_path)
}

/// Compares the local and the sender's SHA-256. `Ok(false)` = mismatch.
async fn verify(ctx: &Arc<Ctx>, entry: &ManifestEntry, part: &Path) -> Result<bool, SegErr> {
    let local = {
        let part = part.to_path_buf();
        tokio::task::spawn_blocking(move || fsutil::sha256_file(&part))
    };
    let remote = async {
        if let Some(h) = &entry.sha256 {
            return Ok(h.to_ascii_lowercase());
        }
        let mut failures = 0u32;
        loop {
            match ctx
                .api
                .sha256(&entry.vpath, ctx.opts.hash_timeout, &ctx.run_cancel)
                .await
            {
                Ok(h) => return Ok(h),
                Err(ReqError::Transient(m)) => {
                    failures += 1;
                    if failures >= 3 {
                        return Err(SegErr::Failed(format!(
                            "could not get the sender's SHA-256: {m}"
                        )));
                    }
                    backoff(ctx, failures).await;
                }
                Err(e) => return Err(SegErr::from(e)),
            }
        }
    };
    let (local, remote) = tokio::join!(local, remote);
    let remote = remote?;
    let local = local
        .map_err(|e| SegErr::Failed(format!("internal error: {e}")))?
        .map_err(|e| SegErr::Failed(format!("cannot read the downloaded file: {e}")))?;
    Ok(fsutil::hex(&local) == remote)
}

// ---------------------------------------------------------------------------
// Segments
// ---------------------------------------------------------------------------

async fn run_segments(
    ctx: &Arc<Ctx>,
    run: &Arc<FileRun>,
    segments: &[Segment],
) -> Result<(), SegErr> {
    let mut set = JoinSet::new();
    for (index, seg) in segments.iter().enumerate() {
        if seg.done {
            continue;
        }
        let ctx = Arc::clone(ctx);
        let run = Arc::clone(run);
        let seg = seg.clone();
        set.spawn(async move { run_segment(&ctx, &run, index, &seg).await });
    }
    let mut first_error: Option<SegErr> = None;
    while let Some(joined) = set.join_next().await {
        let result = joined.unwrap_or_else(|e| Err(SegErr::Failed(format!("internal error: {e}"))));
        if let Err(e) = result {
            // Stop the sibling segments, but keep the most informative error.
            run.cancel.cancel();
            let better = match (&first_error, &e) {
                (None, _) => true,
                (Some(SegErr::Cancelled), _) => !matches!(e, SegErr::Cancelled),
                _ => false,
            };
            if better {
                first_error = Some(e);
            }
        }
    }
    match first_error {
        None => Ok(()),
        Some(e) => Err(e),
    }
}

async fn run_segment(
    ctx: &Arc<Ctx>,
    run: &Arc<FileRun>,
    index: usize,
    seg: &Segment,
) -> Result<(), SegErr> {
    let mut cursor = seg.start + seg.written;
    let mut attempts = 0u32;
    while cursor <= seg.end {
        let permit = tokio::select! {
            p = ctx.conns.acquire() => p.map_err(|_| SegErr::Cancelled)?,
            () = run.cancel.cancelled() => return Err(SegErr::Cancelled),
        };
        let before = cursor;
        let result = fetch_range(ctx, run, index, seg, &mut cursor).await;
        drop(permit);
        match result {
            Ok(()) => {}
            Err(SegErr::Retry(m)) => {
                if cursor > before {
                    attempts = 0;
                }
                attempts += 1;
                if attempts > MAX_ATTEMPTS {
                    return Err(SegErr::Failed(format!(
                        "giving up after repeated errors: {m}"
                    )));
                }
                tracing::debug!(error = %m, attempt = attempts, "retrying segment");
                tokio::select! {
                    () = tokio::time::sleep(retry_delay(attempts)) => {}
                    () = run.cancel.cancelled() => return Err(SegErr::Cancelled),
                }
            }
            Err(e) => return Err(e),
        }
    }
    ctx.state.update_segment(&run.vpath, index, |s| {
        s.written = s.len();
        s.done = true;
    });
    Ok(())
}

fn retry_delay(attempt: u32) -> Duration {
    Duration::from_millis(200 * 2u64.pow(attempt.min(5)))
}

/// Double-buffered positional writer for one range request.
struct Writer {
    file: Arc<File>,
    /// Offset where `buf` starts in the file.
    buf_offset: u64,
    buf: Vec<u8>,
    pending: Option<tokio::task::JoinHandle<io::Result<Vec<u8>>>>,
    /// Offset after the last byte handed to a write task.
    flushed_to: u64,
    unsynced: u64,
}

impl Writer {
    fn new(file: Arc<File>, offset: u64) -> Self {
        Self {
            file,
            buf_offset: offset,
            buf: Vec::with_capacity(BUF_BYTES),
            pending: None,
            flushed_to: offset,
            unsynced: 0,
        }
    }

    /// Appends received bytes, flushing whenever a buffer fills.
    async fn push(&mut self, mut data: &[u8], on_flushed: &impl Fn(u64)) -> Result<(), SegErr> {
        while !data.is_empty() {
            let room = BUF_BYTES - self.buf.len();
            let take = room.min(data.len());
            self.buf.extend_from_slice(&data[..take]);
            data = &data[take..];
            if self.buf.len() >= BUF_BYTES {
                self.flush(on_flushed).await?;
            }
        }
        Ok(())
    }

    async fn settle(&mut self) -> Result<Option<Vec<u8>>, SegErr> {
        match self.pending.take() {
            None => Ok(None),
            Some(h) => h
                .await
                .map_err(|e| SegErr::Failed(format!("internal error: {e}")))?
                .map(Some)
                .map_err(|e| SegErr::Failed(format!("write failed: {e}"))),
        }
    }

    /// Starts writing the buffer (after the previous write finished).
    async fn flush(&mut self, on_flushed: &impl Fn(u64)) -> Result<(), SegErr> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let recycled = self.settle().await?;
        let n = self.buf.len() as u64;
        let full = std::mem::replace(
            &mut self.buf,
            recycled.unwrap_or_else(|| Vec::with_capacity(BUF_BYTES)),
        );
        self.buf.clear();
        let (file, offset) = (Arc::clone(&self.file), self.buf_offset);
        self.pending = Some(tokio::task::spawn_blocking(move || {
            fsutil::write_all_at(&file, &full, offset).map(|()| full)
        }));
        self.buf_offset += n;
        self.flushed_to += n;
        self.unsynced += n;
        on_flushed(n);
        Ok(())
    }

    /// Writes everything out and `fdatasync`s. Returns the offset up to which
    /// the file is now durable.
    async fn sync(&mut self, on_flushed: &impl Fn(u64)) -> Result<u64, SegErr> {
        self.flush(on_flushed).await?;
        self.settle().await?;
        let file = Arc::clone(&self.file);
        tokio::task::spawn_blocking(move || file.sync_data())
            .await
            .map_err(|e| SegErr::Failed(format!("internal error: {e}")))?
            .map_err(|e| SegErr::Failed(format!("sync failed: {e}")))?;
        self.unsynced = 0;
        Ok(self.flushed_to)
    }
}

/// One ranged request for `cursor..=seg.end`, written as it arrives.
#[allow(clippy::too_many_lines)]
async fn fetch_range(
    ctx: &Arc<Ctx>,
    run: &Arc<FileRun>,
    index: usize,
    seg: &Segment,
    cursor: &mut u64,
) -> Result<(), SegErr> {
    let end = seg.end;
    let headers: [(HeaderName, String); 2] = [
        (RANGE, format!("bytes={}-{end}", *cursor)),
        (IF_RANGE, run.etag.clone()),
    ];
    let mut res = tokio::select! {
        r = ctx.api.get(ctx.api.file_url(&run.vpath), &headers) => r?,
        () = run.cancel.cancelled() => return Err(SegErr::Cancelled),
    };
    match res.status() {
        StatusCode::PARTIAL_CONTENT => {}
        // The validator no longer matches: the sender answered with the whole (new) file.
        StatusCode::OK | StatusCode::RANGE_NOT_SATISFIABLE => return Err(SegErr::Changed),
        StatusCode::NOT_FOUND => {
            return Err(SegErr::Failed("the file is no longer shared".into()));
        }
        StatusCode::SERVICE_UNAVAILABLE | StatusCode::TOO_MANY_REQUESTS => {
            let wait = retry_after(&res)
                .unwrap_or(Duration::from_secs(1))
                .min(Duration::from_secs(30));
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                () = run.cancel.cancelled() => return Err(SegErr::Cancelled),
            }
            return Err(SegErr::Retry("the sender is busy".into()));
        }
        other => return Err(SegErr::Retry(format!("unexpected answer {other}"))),
    }
    // The answer must be exactly the range we asked for, of the file we expect.
    let range_ok = res
        .headers()
        .get(CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(parse_content_range);
    match range_ok {
        Some((start, last, total)) if start == *cursor && last == end && total == run.size => {}
        Some((_, _, total)) if total != run.size => return Err(SegErr::Changed),
        _ => {
            return Err(SegErr::Failed(
                "the sender answered with the wrong byte range".into(),
            ))
        }
    }

    let display = Arc::clone(&run.display);
    let counter = Arc::clone(ctx);
    let file_run = Arc::clone(run);
    let on_flushed = move |n: u64| {
        counter.bytes.fetch_add(n, Ordering::Relaxed);
        file_run.progress.fetch_add(n, Ordering::Relaxed);
        counter.emit(Event::Bytes {
            vpath: Arc::clone(&display),
            delta: n,
        });
    };
    let mut writer = Writer::new(Arc::clone(&run.file), *cursor);
    let mut remaining = end - *cursor + 1;
    let mut outcome: Result<(), SegErr> = Ok(());
    while remaining > 0 {
        let chunk = tokio::select! {
            c = res.chunk() => c,
            () = run.cancel.cancelled() => { outcome = Err(SegErr::Cancelled); break; }
        };
        match chunk {
            Ok(Some(bytes)) => {
                let bytes_len = bytes.len() as u64;
                if bytes_len > remaining {
                    outcome = Err(SegErr::Failed(
                        "the sender sent more data than requested".into(),
                    ));
                    break;
                }
                if let Err(e) = writer.push(&bytes, &on_flushed).await {
                    outcome = Err(e);
                    break;
                }
                remaining -= bytes_len;
                if writer.unsynced >= CHECKPOINT_BYTES {
                    match writer.sync(&on_flushed).await {
                        Ok(durable) => checkpoint(ctx, run, index, seg, durable),
                        Err(e) => {
                            outcome = Err(e);
                            break;
                        }
                    }
                }
            }
            Ok(None) => {
                outcome = Err(SegErr::Retry("the connection ended early".into()));
                break;
            }
            Err(e) => {
                outcome = Err(
                    pin_flag(ctx).unwrap_or_else(|| SegErr::Retry(e.without_url().to_string()))
                );
                break;
            }
        }
    }
    // Whatever happened, keep the bytes already received and record how far
    // the file is durable, so the next attempt (or run) continues from there.
    let settled = writer.sync(&on_flushed).await;
    match settled {
        Ok(durable) => {
            *cursor = durable;
            checkpoint(ctx, run, index, seg, durable);
        }
        Err(e) => {
            return match outcome {
                Err(SegErr::Cancelled) => Err(SegErr::Cancelled),
                _ => Err(e),
            }
        }
    }
    outcome
}

/// Raises the pin-mismatch error if the TLS verifier flagged one.
fn pin_flag(ctx: &Ctx) -> Option<SegErr> {
    ctx.api
        .pin_mismatch()
        .then_some(SegErr::Fatal(GetError::PinMismatch))
}

fn checkpoint(ctx: &Ctx, run: &FileRun, index: usize, seg: &Segment, durable_to: u64) {
    let written = durable_to.saturating_sub(seg.start).min(seg.len());
    ctx.state.update_segment(&run.vpath, index, |s| {
        s.written = s.written.max(written);
    });
}

/// Parses `bytes <start>-<end>/<total>`.
fn parse_content_range(value: &str) -> Option<(u64, u64, u64)> {
    let rest = value.trim().strip_prefix("bytes ")?;
    let (range, total) = rest.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    Some((start.parse().ok()?, end.parse().ok()?, total.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segment_plans_tile_the_file() {
        assert!(plan_segments(0, 4, 10).is_empty());
        let one = plan_segments(5, 4, 10);
        assert_eq!(one.len(), 1, "below the threshold: one segment");
        assert_eq!((one[0].start, one[0].end), (0, 4));
        let four = plan_segments(100, 4, 10);
        assert_eq!(four.len(), 4);
        assert!(segments_valid(&four, 100));
        let odd = plan_segments(101, 4, 10);
        assert!(segments_valid(&odd, 101));
        assert_eq!(odd.last().unwrap().end, 100);
        let tiny = plan_segments(3, 4, 1);
        assert!(segments_valid(&tiny, 3));
        assert!(tiny.len() <= 3);
        assert_eq!(plan_segments(100, 1, 10).len(), 1, "--segments 1");
    }

    #[test]
    fn invalid_saved_segments_are_rejected() {
        let seg = |s, e, w| Segment {
            start: s,
            end: e,
            written: w,
            done: false,
        };
        assert!(segments_valid(&[seg(0, 49, 10), seg(50, 99, 0)], 100));
        assert!(
            !segments_valid(&[seg(0, 49, 10), seg(51, 99, 0)], 100),
            "gap"
        );
        assert!(!segments_valid(&[seg(0, 49, 60)], 50), "written > len");
        assert!(!segments_valid(&[seg(0, 120, 0)], 100), "beyond the file");
        assert!(
            !segments_valid(&[seg(0, 49, 0)], 100),
            "does not cover the file"
        );
        assert!(!segments_valid(&[], 100));
    }

    #[test]
    fn content_range_parsing() {
        assert_eq!(parse_content_range("bytes 5-9/100"), Some((5, 9, 100)));
        assert_eq!(parse_content_range("bytes */100"), None);
        assert_eq!(parse_content_range("items 5-9/100"), None);
    }

    #[test]
    fn control_characters_never_reach_the_terminal() {
        assert_eq!(printable("a\u{1b}[31mb\nc"), "a?[31mb?c");
        assert_eq!(printable("\u{e9}t\u{e9}"), "\u{e9}t\u{e9}");
    }

    #[test]
    fn decide_covers_skip_refuse_resume_and_fresh() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let safe = sanitize_vpath("d/f.bin").unwrap();
        fs::create_dir_all(root.join("d")).unwrap();
        let paths = paths_for(root, &safe);
        assert!(paths
            .part_path
            .to_string_lossy()
            .ends_with("f.bin.alchemydrop-part"));
        let now_ms = fsutil::unix_ms(SystemTime::now());

        // Nothing there: fresh.
        assert!(matches!(
            decide(&paths, None, 10, "\"e\"", now_ms, false),
            Decision::Fresh
        ));

        // A foreign file with the same name: refused unless --overwrite.
        fs::write(&paths.final_path, b"foreign!!!!!").unwrap();
        assert!(matches!(
            decide(&paths, None, 10, "\"e\"", 5, false),
            Decision::Fail(_)
        ));
        assert!(matches!(
            decide(&paths, None, 10, "\"e\"", 5, true),
            Decision::Fresh
        ));

        // Same size and mtime as the sender: nothing to do.
        fs::write(&paths.final_path, b"0123456789").unwrap();
        assert!(matches!(
            decide(&paths, None, 10, "\"e\"", now_ms, false),
            Decision::Skip(_)
        ));

        // Ours (complete in the saved state) but the sender's file changed: replace it.
        let complete = FileState {
            size: 10,
            etag: "\"old\"".into(),
            mtime_ms: 1,
            complete: true,
            segments: vec![],
        };
        assert!(matches!(
            decide(&paths, Some(&complete), 11, "\"new\"", 5, false),
            Decision::Fresh
        ));

        // A valid half-done part file resumes; a different etag restarts.
        fs::remove_file(&paths.final_path).unwrap();
        let part = File::create(&paths.part_path).unwrap();
        part.set_len(100).unwrap();
        let partial = FileState {
            size: 100,
            etag: "\"e\"".into(),
            mtime_ms: 1,
            complete: false,
            segments: plan_segments(100, 2, 10),
        };
        assert!(matches!(
            decide(&paths, Some(&partial), 100, "\"e\"", 1, false),
            Decision::Resume(_)
        ));
        assert!(matches!(
            decide(&paths, Some(&partial), 100, "\"other\"", 1, false),
            Decision::Fresh
        ));
        // Part file of the wrong length: do not trust it.
        part.set_len(99).unwrap();
        assert!(matches!(
            decide(&paths, Some(&partial), 100, "\"e\"", 1, false),
            Decision::Fresh
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_in_the_way_is_never_followed_or_replaced() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let safe = sanitize_vpath("f.txt").unwrap();
        let paths = paths_for(tmp.path(), &safe);
        std::os::unix::fs::symlink(outside.path().join("target"), &paths.final_path).unwrap();
        assert!(matches!(
            decide(&paths, None, 1, "\"e\"", 1, true),
            Decision::Fail(_)
        ));

        // A planted symlink at the part path is removed, not followed.
        fs::remove_file(&paths.final_path).unwrap();
        std::os::unix::fs::symlink(outside.path().join("victim"), &paths.part_path).unwrap();
        let (file, segs) = prepare_part(tmp.path(), &safe, &paths, 4, None, 1, 10).unwrap();
        drop(file);
        assert_eq!(segs.len(), 1);
        assert!(!outside.path().join("victim").exists(), "target untouched");
        assert!(fsutil::is_regular_file(&paths.part_path));
    }
}

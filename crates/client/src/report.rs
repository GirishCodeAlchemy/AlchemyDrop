//! Progress events and the final summary.

use std::{sync::Arc, time::Duration};

/// Something the user interface may want to show.
#[derive(Debug, Clone)]
pub enum Event {
    /// A warning that does not stop the run and must always be shown.
    Warning(String),
    /// Advice that `--quiet` may hide (e.g. "this transfer is unencrypted").
    Notice(String),
    /// The manifest is still arriving; totals so far.
    Planned {
        /// Files seen so far.
        files: u64,
        /// Their total size.
        bytes: u64,
    },
    /// The whole manifest has been read.
    PlanComplete {
        /// Files in the plan.
        files: u64,
        /// Their total size.
        bytes: u64,
    },
    /// A file starts (or resumes after `resumed_bytes`).
    FileStarted {
        /// Virtual path on the sender.
        vpath: Arc<str>,
        /// File size.
        size: u64,
        /// Bytes already on disk from an earlier run.
        resumed_bytes: u64,
    },
    /// `delta` more bytes of a file were received and written.
    Bytes {
        /// Virtual path on the sender.
        vpath: Arc<str>,
        /// Newly written bytes.
        delta: u64,
    },
    /// A file restarts from scratch; `bytes` already counted must be taken back.
    Rewound {
        /// Virtual path on the sender.
        vpath: Arc<str>,
        /// Bytes to subtract from the progress.
        bytes: u64,
    },
    /// All bytes are here; checking the SHA-256.
    Verifying {
        /// Virtual path on the sender.
        vpath: Arc<str>,
    },
    /// A file is complete (and verified unless `--no-verify`).
    FileDone {
        /// Virtual path on the sender.
        vpath: Arc<str>,
        /// File size.
        size: u64,
    },
    /// A file did not need downloading.
    FileSkipped {
        /// Virtual path on the sender.
        vpath: Arc<str>,
        /// File size.
        size: u64,
        /// Why.
        reason: String,
    },
    /// A file could not be downloaded.
    FileFailed {
        /// Virtual path on the sender.
        vpath: Arc<str>,
        /// What went wrong.
        error: String,
    },
    /// A name was changed to be safe on this computer.
    Renamed {
        /// Virtual path on the sender.
        vpath: String,
        /// Where it is written (relative to the output directory).
        to: String,
    },
    /// `--dry-run`: what would happen to a file.
    DryRun {
        /// Virtual path on the sender.
        vpath: Arc<str>,
        /// File size.
        size: u64,
        /// `download`, `resume` or `skip`.
        action: &'static str,
    },
}

/// Receives [`Event`]s. Called from many tasks; keep it cheap.
pub trait Reporter: Send + Sync {
    /// Handles one event.
    fn event(&self, event: Event);
}

/// Ignores everything.
#[derive(Debug, Default, Clone, Copy)]
pub struct NullReporter;

impl Reporter for NullReporter {
    fn event(&self, _event: Event) {}
}

/// One file that failed.
#[derive(Debug, Clone)]
pub struct Failure {
    /// Virtual path on the sender.
    pub vpath: String,
    /// What went wrong.
    pub error: String,
}

/// The result of a run.
#[derive(Debug, Clone, Default)]
pub struct Summary {
    /// Files downloaded (and verified) in this run.
    pub files_ok: u64,
    /// Files that failed.
    pub files_failed: u64,
    /// Files that were already complete or not needed.
    pub files_skipped: u64,
    /// Bytes received in this run (excluding resumed and skipped bytes).
    pub bytes: u64,
    /// Wall-clock time.
    pub duration: Duration,
    /// The failed files.
    pub failures: Vec<Failure>,
    /// `--dry-run` only: files that would be downloaded.
    pub planned_files: u64,
    /// `--dry-run` only: bytes that would be downloaded.
    pub planned_bytes: u64,
}

impl Summary {
    /// Average speed in bytes per second.
    #[must_use]
    #[allow(clippy::cast_precision_loss)] // display value
    pub fn bytes_per_second(&self) -> f64 {
        let secs = self.duration.as_secs_f64();
        if secs > 0.0 {
            self.bytes as f64 / secs
        } else {
            0.0
        }
    }
}

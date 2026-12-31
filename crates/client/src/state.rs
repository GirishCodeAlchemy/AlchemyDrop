//! Resume state: `<DIR>/.alchemydrop/<share_id>.json`.
//!
//! The file is written atomically (temporary file, `fsync`, rename) at most
//! every [`SAVE_INTERVAL`] and when the run ends, so a `kill -9` can lose at
//! most the last two seconds of bookkeeping, never corrupt the file. A segment
//! only counts as done after its bytes were written **and** `fdatasync`ed.

use crate::fsutil;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

/// Current state file format.
pub const VERSION: u32 = 1;
/// How often a dirty state is written.
pub const SAVE_INTERVAL: Duration = Duration::from_secs(2);
/// Directory (inside the output directory) holding state files.
pub const STATE_DIR: &str = ".alchemydrop";

/// One byte range of a file. `end` is inclusive, like HTTP ranges.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Segment {
    /// First byte.
    pub start: u64,
    /// Last byte (inclusive).
    pub end: u64,
    /// Bytes from `start` that are durably on disk (`fdatasync`ed).
    #[serde(default)]
    pub written: u64,
    /// The whole segment is written and synced.
    pub done: bool,
}

impl Segment {
    /// Number of bytes in the segment.
    #[must_use]
    pub fn len(&self) -> u64 {
        self.end - self.start + 1
    }

    /// Never true for a valid segment (segments have at least one byte).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.end < self.start
    }
}

/// What is known about one file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileState {
    /// Size the sender reported.
    pub size: u64,
    /// Strong `ETag` the sender reported.
    pub etag: String,
    /// Modification time the sender reported (ms since the Unix epoch).
    #[serde(default)]
    pub mtime_ms: i64,
    /// The file was verified and moved to its final name.
    #[serde(default)]
    pub complete: bool,
    /// Byte ranges (empty once complete).
    #[serde(default)]
    pub segments: Vec<Segment>,
}

/// The persisted document.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StateFile {
    /// Format version.
    pub version: u32,
    /// The share link without token or pin.
    pub url_without_secrets: String,
    /// Per-file state by virtual path.
    pub files: BTreeMap<String, FileState>,
}

struct Inner {
    data: StateFile,
    dirty: bool,
}

/// Shared, periodically saved state.
#[derive(Clone)]
pub struct State {
    inner: Arc<Mutex<Inner>>,
    path: PathBuf,
}

impl State {
    /// Loads the state for `share_id` from `output/.alchemydrop`, or starts
    /// empty when there is none (or it belongs to a different version).
    #[must_use]
    pub fn load(output: &Path, share_id: &str, url_without_secrets: &str) -> Self {
        let path = output.join(STATE_DIR).join(format!("{share_id}.json"));
        let data = std::fs::File::open(&path)
            .ok()
            .and_then(|f| serde_json::from_reader::<_, StateFile>(std::io::BufReader::new(f)).ok())
            .filter(|s| s.version == VERSION)
            .unwrap_or_else(|| StateFile {
                version: VERSION,
                url_without_secrets: url_without_secrets.to_string(),
                files: BTreeMap::new(),
            });
        Self {
            inner: Arc::new(Mutex::new(Inner { data, dirty: false })),
            path,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// A copy of one file's state.
    #[must_use]
    pub fn get(&self, vpath: &str) -> Option<FileState> {
        self.lock().data.files.get(vpath).cloned()
    }

    /// Replaces one file's state.
    pub fn set(&self, vpath: &str, state: FileState) {
        let mut g = self.lock();
        g.data.files.insert(vpath.to_string(), state);
        g.dirty = true;
    }

    /// Forgets a file.
    pub fn remove(&self, vpath: &str) {
        let mut g = self.lock();
        if g.data.files.remove(vpath).is_some() {
            g.dirty = true;
        }
    }

    /// Updates one segment of a file, if both still exist.
    pub fn update_segment(&self, vpath: &str, index: usize, f: impl FnOnce(&mut Segment)) {
        let mut g = self.lock();
        if let Some(seg) = g
            .data
            .files
            .get_mut(vpath)
            .and_then(|file| file.segments.get_mut(index))
        {
            f(seg);
            g.dirty = true;
        }
    }

    /// Marks a file complete (drops its segment list).
    pub fn mark_complete(&self, vpath: &str) {
        let mut g = self.lock();
        if let Some(file) = g.data.files.get_mut(vpath) {
            file.complete = true;
            file.segments.clear();
            g.dirty = true;
        }
    }

    /// Writes the state now if anything changed.
    ///
    /// # Errors
    /// I/O errors from the atomic write.
    pub fn save(&self) -> std::io::Result<()> {
        let (bytes, was_dirty) = {
            let mut g = self.lock();
            if !g.dirty {
                return Ok(());
            }
            g.dirty = false;
            (
                serde_json::to_vec(&g.data).map_err(std::io::Error::other)?,
                true,
            )
        };
        debug_assert!(was_dirty);
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let result = fsutil::write_atomic(&self.path, &bytes);
        if result.is_err() {
            self.lock().dirty = true;
        }
        result
    }

    /// Saves every [`SAVE_INTERVAL`] until `stop` fires, then once more.
    pub async fn autosave(self, stop: CancellationToken) {
        let mut tick = tokio::time::interval(SAVE_INTERVAL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                () = stop.cancelled() => break,
                _ = tick.tick() => {}
            }
            let this = self.clone();
            match tokio::task::spawn_blocking(move || this.save()).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => tracing::warn!(error = %e, "could not save the resume state"),
                Err(_) => break,
            }
        }
        let this = self.clone();
        if let Ok(Err(e)) = tokio::task::spawn_blocking(move || this.save()).await {
            tracing::warn!(error = %e, "could not save the resume state");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(size: u64) -> FileState {
        FileState {
            size,
            etag: "\"e\"".into(),
            mtime_ms: 5,
            complete: false,
            segments: vec![Segment {
                start: 0,
                end: size - 1,
                written: 0,
                done: false,
            }],
        }
    }

    #[test]
    fn round_trips_and_only_writes_when_dirty() {
        let tmp = tempfile::tempdir().unwrap();
        let s = State::load(tmp.path(), "abc", "http://h:1/s/abc");
        s.save().unwrap();
        assert!(
            !tmp.path().join(".alchemydrop/abc.json").exists(),
            "clean state is not written"
        );

        s.set("d/f.bin", file(100));
        s.update_segment("d/f.bin", 0, |seg| {
            seg.written = 40;
        });
        s.save().unwrap();
        let again = State::load(tmp.path(), "abc", "http://h:1/s/abc");
        let f = again.get("d/f.bin").unwrap();
        assert_eq!(f.segments[0].written, 40);
        assert!(!f.complete);

        again.mark_complete("d/f.bin");
        again.save().unwrap();
        let f = State::load(tmp.path(), "abc", "x").get("d/f.bin").unwrap();
        assert!(f.complete && f.segments.is_empty());
        let json = std::fs::read_to_string(tmp.path().join(".alchemydrop/abc.json")).unwrap();
        assert!(json.contains("http://h:1/s/abc"));
        assert!(!json.contains("#k="), "no secrets in the state file");
    }

    #[test]
    fn a_corrupt_or_foreign_version_file_is_ignored() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(".alchemydrop");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("abc.json"), b"{ not json").unwrap();
        assert!(State::load(tmp.path(), "abc", "u").get("x").is_none());
        std::fs::write(
            dir.join("abc.json"),
            br#"{"version":99,"url_without_secrets":"u","files":{"x":{"size":1,"etag":"e","segments":[]}}}"#,
        )
        .unwrap();
        assert!(State::load(tmp.path(), "abc", "u").get("x").is_none());
    }

    #[test]
    fn segment_lengths() {
        let s = Segment {
            start: 10,
            end: 19,
            written: 0,
            done: false,
        };
        assert_eq!(s.len(), 10);
        assert!(!s.is_empty());
    }
}

//! Lazy, cached SHA-256 of shared files.
//!
//! * At most [`HASH_WORKERS`] files are hashed at once (blocking threads, 1 MiB
//!   buffer each), so hashing never starves transfers of disk bandwidth.
//! * Results are cached by file identity `(dev, inode, len, mtime_ns)`; any
//!   change to the file changes the key, so a stale digest is never served.
//! * Concurrent requests for the same file share one computation.

use crate::{platform, vfs::FileMeta};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fmt::Write as _,
    fs::File,
    io,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

/// Files hashed concurrently.
pub const HASH_WORKERS: usize = 2;
/// Read buffer per worker.
pub const HASH_BUFFER: usize = 1 << 20;
/// Most cached digests.
pub const CACHE_CAP: usize = 100_000;

/// Identity of one version of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HashKey {
    /// Device number.
    pub dev: u64,
    /// Inode number.
    pub ino: u64,
    /// Length in bytes.
    pub len: u64,
    /// Modification time in nanoseconds.
    pub mtime_ns: u128,
}

impl HashKey {
    /// The key of a file opened through the VFS.
    #[must_use]
    pub fn of(meta: &FileMeta) -> Self {
        Self {
            dev: meta.id.dev,
            ino: meta.id.ino,
            len: meta.len,
            mtime_ns: meta.mtime_ns,
        }
    }

    /// The key from raw parts (used by the manifest walker).
    #[must_use]
    pub fn from_parts(dev: u64, ino: u64, len: u64, mtime_ns: u128) -> Self {
        Self {
            dev,
            ino,
            len,
            mtime_ns,
        }
    }
}

#[derive(Debug)]
struct Progress {
    done: AtomicU64,
    total: u64,
    finished: AtomicBool,
}

#[derive(Debug, Clone)]
enum Slot {
    Done(Arc<str>),
    Computing(Arc<Progress>),
}

/// Answer to a hash request.
#[derive(Debug, Clone, PartialEq)]
pub enum HashStatus {
    /// The digest, lower-case hex.
    Ready(String),
    /// Still being computed; `progress` is `0.0..=1.0`.
    Computing {
        /// Fraction hashed so far.
        progress: f64,
    },
}

/// The hashing service.
#[derive(Debug)]
pub struct HashService {
    slots: Mutex<HashMap<HashKey, Slot>>,
    workers: Arc<Semaphore>,
    started: AtomicU64,
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

/// Streams `len` bytes of `file` through SHA-256.
fn digest(
    file: &File,
    len: u64,
    cancel: &CancellationToken,
    progress: Option<&Progress>,
) -> io::Result<String> {
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; HASH_BUFFER];
    let mut offset = 0u64;
    while offset < len {
        if cancel.is_cancelled() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        let n = usize::try_from((len - offset).min(HASH_BUFFER as u64)).unwrap_or(HASH_BUFFER);
        platform::read_exact_at(file, &mut buf[..n], offset)?;
        hasher.update(&buf[..n]);
        offset += n as u64;
        if let Some(p) = progress {
            p.done.store(offset, Ordering::Relaxed);
        }
    }
    Ok(hex(&hasher.finalize()))
}

impl HashService {
    /// A service with [`HASH_WORKERS`] workers.
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            slots: Mutex::new(HashMap::new()),
            workers: Arc::new(Semaphore::new(HASH_WORKERS)),
            started: AtomicU64::new(0),
        })
    }

    /// How many computations were started (tests, diagnostics).
    #[must_use]
    pub fn computations_started(&self) -> u64 {
        self.started.load(Ordering::Relaxed)
    }

    /// The cached digest for `key`, if it is ready.
    ///
    /// # Panics
    /// If the cache lock is poisoned by a panic in another thread.
    #[must_use]
    #[allow(clippy::expect_used)]
    pub fn cached(&self, key: &HashKey) -> Option<String> {
        match self.slots.lock().expect("hash lock poisoned").get(key) {
            Some(Slot::Done(h)) => Some(h.to_string()),
            _ => None,
        }
    }

    #[allow(clippy::expect_used)]
    fn store(&self, key: HashKey, result: Option<String>) {
        let mut slots = self.slots.lock().expect("hash lock poisoned");
        match result {
            Some(h) => {
                if slots.len() >= CACHE_CAP {
                    // Evict finished digests (arbitrary order) down to 90 %.
                    let target = CACHE_CAP / 10 * 9;
                    let victims: Vec<HashKey> = slots
                        .iter()
                        .filter(|(_, s)| matches!(s, Slot::Done(_)))
                        .map(|(k, _)| *k)
                        .take(slots.len().saturating_sub(target))
                        .collect();
                    for k in victims {
                        slots.remove(&k);
                    }
                }
                slots.insert(key, Slot::Done(Arc::from(h)));
            }
            None => {
                slots.remove(&key);
            }
        }
    }

    /// Returns the digest if known, otherwise starts (or joins) a background
    /// computation and reports its progress. Must be called inside a Tokio
    /// runtime. Hashing stops early when `cancel` fires.
    ///
    /// # Panics
    /// If the cache lock is poisoned by a panic in another thread.
    #[allow(clippy::expect_used)]
    pub fn request(
        self: &Arc<Self>,
        file: File,
        key: HashKey,
        cancel: CancellationToken,
    ) -> HashStatus {
        let progress = {
            let mut slots = self.slots.lock().expect("hash lock poisoned");
            match slots.get(&key) {
                Some(Slot::Done(h)) => return HashStatus::Ready(h.to_string()),
                Some(Slot::Computing(p)) => return status_of(p),
                None => {}
            }
            let progress = Arc::new(Progress {
                done: AtomicU64::new(0),
                total: key.len,
                finished: AtomicBool::new(false),
            });
            slots.insert(key, Slot::Computing(Arc::clone(&progress)));
            progress
        };
        self.started.fetch_add(1, Ordering::Relaxed);
        let svc = Arc::clone(self);
        let p = Arc::clone(&progress);
        tokio::spawn(async move {
            let Ok(permit) = Arc::clone(&svc.workers).acquire_owned().await else {
                svc.store(key, None);
                return;
            };
            let p2 = Arc::clone(&p);
            let result = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                digest(&file, key.len, &cancel, Some(&p2)).ok()
            })
            .await
            .ok()
            .flatten();
            svc.store(key, result);
            p.finished.store(true, Ordering::Release);
        });
        status_of(&progress)
    }

    /// Hashes `file` on the **calling blocking thread**, sharing the worker
    /// limit and cache with [`request`](Self::request). Used by the startup
    /// `--hash` pass, which runs on its own thread at low priority.
    ///
    /// Returns `None` if the file is already known, being hashed elsewhere,
    /// unreadable, or `cancel` fired.
    ///
    /// # Panics
    /// If the cache lock is poisoned by a panic in another thread.
    #[allow(clippy::expect_used)]
    pub fn hash_blocking(
        self: &Arc<Self>,
        rt: &tokio::runtime::Handle,
        file: &File,
        key: HashKey,
        cancel: &CancellationToken,
    ) -> Option<String> {
        {
            let mut slots = self.slots.lock().expect("hash lock poisoned");
            if slots.contains_key(&key) {
                return None;
            }
            slots.insert(
                key,
                Slot::Computing(Arc::new(Progress {
                    done: AtomicU64::new(0),
                    total: key.len,
                    finished: AtomicBool::new(false),
                })),
            );
        }
        self.started.fetch_add(1, Ordering::Relaxed);
        let permit = rt.block_on(Arc::clone(&self.workers).acquire_owned()).ok();
        let result = digest(file, key.len, cancel, None).ok();
        drop(permit);
        self.store(key, result.clone());
        result
    }

    /// The `--hash` startup pass: hashes every shareable file of `share` on one
    /// low-priority background thread (it shares the worker limit and the cache
    /// with on-demand requests, so receivers asking for a digest are never
    /// starved). Stops when the share is stopped. The thread returns how many
    /// files it hashed.
    ///
    /// # Errors
    /// If the thread cannot be spawned.
    pub fn spawn_precompute(
        self: &Arc<Self>,
        share: Arc<crate::share::Share>,
        rt: tokio::runtime::Handle,
    ) -> io::Result<std::thread::JoinHandle<u64>> {
        use crate::vfs::{self, walk::Walker, EntryKind, Target};
        let svc = Arc::clone(self);
        std::thread::Builder::new()
            .name("alchemydrop-prehash".to_string())
            .spawn(move || {
                let Ok(walker) = Walker::new(&share, "") else {
                    return 0;
                };
                let mut hashed = 0u64;
                for item in walker {
                    if share.cancel.is_cancelled() {
                        break;
                    }
                    if item.kind != EntryKind::File {
                        continue;
                    }
                    let Ok(Target::Node(resolved)) = vfs::resolve(&share, &item.vpath) else {
                        continue;
                    };
                    let Ok((file, meta)) = vfs::open_for_read(&resolved) else {
                        continue;
                    };
                    if svc
                        .hash_blocking(&rt, &file, HashKey::of(&meta), &share.cancel)
                        .is_some()
                    {
                        hashed += 1;
                    }
                }
                hashed
            })
    }

    /// Waits until `key` is no longer being computed (test helper and polling
    /// aid for callers that need the result).
    pub async fn wait(&self, key: &HashKey, timeout: Duration) -> Option<String> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if let Some(h) = self.cached(key) {
                return Some(h);
            }
            if tokio::time::Instant::now() >= deadline {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

fn status_of(p: &Progress) -> HashStatus {
    #[allow(clippy::cast_precision_loss)]
    let progress = if p.total == 0 {
        0.0
    } else {
        (p.done.load(Ordering::Relaxed) as f64 / p.total as f64).clamp(0.0, 1.0)
    };
    HashStatus::Computing { progress }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn file_with(content: &[u8]) -> (std::path::PathBuf, File, HashKey) {
        let p = std::env::temp_dir().join(format!("adrop-hash-{}", crate::util::random_alnum(10)));
        let mut f = File::create(&p).unwrap();
        f.write_all(content).unwrap();
        drop(f);
        let f = File::open(&p).unwrap();
        let m = f.metadata().unwrap();
        let key = HashKey::from_parts(
            1,
            2,
            m.len(),
            m.modified()
                .unwrap()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        );
        (p, f, key)
    }

    fn reference(content: &[u8]) -> String {
        hex(&Sha256::digest(content))
    }

    #[tokio::test]
    async fn digest_matches_the_reference() {
        let content: Vec<u8> = (0..3_000_000u32).map(|i| (i % 253) as u8).collect();
        let (path, file, key) = file_with(&content);
        let svc = HashService::new();
        let first = svc.request(file, key, CancellationToken::new());
        assert!(
            matches!(first, HashStatus::Computing { .. }) || matches!(first, HashStatus::Ready(_))
        );
        assert_eq!(
            svc.wait(&key, Duration::from_secs(10)).await.unwrap(),
            reference(&content)
        );
        // second request is served from the cache
        let (_, f2, _) = file_with(b"unused");
        assert_eq!(
            svc.request(f2, key, CancellationToken::new()),
            HashStatus::Ready(reference(&content))
        );
        assert_eq!(svc.computations_started(), 1);
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn empty_file_has_the_well_known_digest() {
        let (path, file, key) = file_with(b"");
        let svc = HashService::new();
        let _ = svc.request(file, key, CancellationToken::new());
        assert_eq!(
            svc.wait(&key, Duration::from_secs(5)).await.unwrap(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn concurrent_requests_share_one_computation() {
        let content = vec![9u8; 8_000_000];
        let (path, _f, key) = file_with(&content);
        let svc = HashService::new();
        for _ in 0..10 {
            let f = File::open(&path).unwrap();
            let _ = svc.request(f, key, CancellationToken::new());
        }
        assert_eq!(svc.computations_started(), 1);
        assert!(svc.wait(&key, Duration::from_secs(10)).await.is_some());
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn a_changed_file_gets_a_new_digest() {
        let (path, file, key) = file_with(b"version one");
        let svc = HashService::new();
        let _ = svc.request(file, key, CancellationToken::new());
        let one = svc.wait(&key, Duration::from_secs(5)).await.unwrap();

        std::fs::write(&path, b"version TWO!").unwrap();
        let f = File::open(&path).unwrap();
        let m = f.metadata().unwrap();
        let key2 = HashKey::from_parts(
            key.dev,
            key.ino,
            m.len(),
            m.modified()
                .unwrap()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        );
        assert_ne!(key, key2, "length/mtime changed the key");
        let _ = svc.request(f, key2, CancellationToken::new());
        let two = svc.wait(&key2, Duration::from_secs(5)).await.unwrap();
        assert_ne!(one, two);
        assert_eq!(two, reference(b"version TWO!"));
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn cancelled_hashing_leaves_no_stale_entry() {
        let (path, file, key) = file_with(&vec![1u8; 4_000_000]);
        let svc = HashService::new();
        let cancel = CancellationToken::new();
        cancel.cancel();
        let _ = svc.request(file, key, cancel);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(svc.cached(&key).is_none());
        // and it can be retried
        let f = File::open(&path).unwrap();
        let _ = svc.request(f, key, CancellationToken::new());
        assert!(svc.wait(&key, Duration::from_secs(5)).await.is_some());
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn blocking_pass_fills_the_same_cache() {
        let (path, file, key) = file_with(b"bulk");
        let svc = HashService::new();
        let rt = tokio::runtime::Handle::current();
        let s2 = Arc::clone(&svc);
        let got = tokio::task::spawn_blocking(move || {
            s2.hash_blocking(&rt, &file, key, &CancellationToken::new())
        })
        .await
        .unwrap();
        assert_eq!(got.unwrap(), reference(b"bulk"));
        assert_eq!(svc.cached(&key).unwrap(), reference(b"bulk"));
        std::fs::remove_file(path).unwrap();
    }
}

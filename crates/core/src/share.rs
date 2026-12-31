//! Shares: the explicitly chosen roots a sender exposes, plus access settings.
//!
//! A [`Share`] lives only in memory for the lifetime of the process. Its public
//! slug ([`ShareId`]) reveals nothing; access requires the secret
//! [`ShareToken`] (stored only as a SHA-256 hash) and, optionally, a password
//! (stored only as an argon2id PHC string).

use crate::{
    platform::FileId,
    redact::Redacted,
    util,
    vfs::{
        self,
        index::{SearchIndex, DEFAULT_INDEX_CAP},
        EntryKind,
    },
};
use argon2::{Argon2, PasswordHasher, PasswordVerifier};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fmt,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU32, AtomicU64, Ordering},
        Arc, OnceLock, RwLock,
    },
    time::{Duration, SystemTime},
};
use subtle::ConstantTimeEq;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use ts_rs::TS;

/// Public share slug (8 characters, `[A-Za-z0-9]`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ShareId(String);

impl ShareId {
    /// Generates a fresh random id.
    #[must_use]
    pub fn generate() -> Self {
        Self(util::random_alnum(8))
    }

    /// Wraps an id received from a front-end (it is looked up, never trusted).
    #[must_use]
    pub fn from_text(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// The id as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ShareId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The secret that grants access to a share (128 bits, base64url).
#[derive(Debug, Clone)]
pub struct ShareToken(Redacted<String>);

impl ShareToken {
    /// The token text, for building the share URL. Never log it.
    #[must_use]
    pub fn expose(&self) -> &str {
        self.0.expose()
    }
}

/// One shared file or folder.
#[derive(Debug, Clone)]
pub struct ShareRoot {
    /// Name shown to receivers (unique within the share).
    pub alias: String,
    /// Canonical absolute path (never a symlink itself).
    pub canonical: PathBuf,
    /// File or directory.
    pub kind: EntryKind,
    /// Identity recorded at creation; re-checked on every access.
    pub id: FileId,
}

/// Why a share ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum StopReason {
    /// The sender stopped it.
    User,
    /// The expiry deadline passed.
    Expired,
    /// The download limit was reached and the last in-flight download finished.
    MaxDownloadsReached,
    /// The program is exiting.
    Shutdown,
}

impl StopReason {
    /// Wire name (`user`, `expired`, `max_downloads_reached`, `shutdown`).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Expired => "expired",
            Self::MaxDownloadsReached => "max_downloads_reached",
            Self::Shutdown => "shutdown",
        }
    }
}

/// Options for [`ShareRegistry::create`].
#[derive(Debug, Clone, Default)]
pub struct ShareOptions {
    /// Require this password to open a session.
    pub password: Option<Redacted<String>>,
    /// Expire after this long.
    pub expires_in: Option<Duration>,
    /// Stop after this many completed downloads.
    pub max_downloads: Option<u32>,
    /// Free-form name shown to the sender.
    pub label: Option<String>,
    /// Maximum number of indexed entries (default 1,000,000).
    pub index_cap: Option<usize>,
}

/// Why a share could not be created.
#[derive(Debug, thiserror::Error)]
pub enum ShareError {
    /// No paths were given.
    #[error("nothing to share: no paths given")]
    NoPaths,
    /// A path does not exist or cannot be read.
    #[error("cannot share {path}: {reason}")]
    Unreadable {
        /// Offending path.
        path: String,
        /// Human-readable reason.
        reason: String,
    },
    /// A path is hidden (dotfile, junk file, OS hidden flag).
    #[error("cannot share {0}: hidden files and folders are never shared")]
    Hidden(String),
    /// A path is a symbolic link.
    #[error("cannot share {0}: symbolic links are never shared")]
    Symlink(String),
    /// A path is not a regular file or directory.
    #[error("cannot share {0}: only regular files and folders can be shared")]
    Special(String),
    /// The path is the file-system root or has no usable name.
    #[error("cannot share {0}: it has no folder name (is it the file-system root?)")]
    NoName(String),
    /// Password hashing failed.
    #[error("could not hash the password: {0}")]
    Password(String),
}

/// Settings the sender can change while the share runs.
#[derive(Debug)]
struct Settings {
    password_phc: Option<String>,
    expires_at: Option<Instant>,
    expires_at_ms: Option<i64>,
    max_downloads: Option<u32>,
}

/// An active share.
#[derive(Debug)]
pub struct Share {
    /// Public slug.
    pub id: ShareId,
    token_hash: [u8; 32],
    /// Shared roots (explicit, canonicalised).
    pub roots: Vec<ShareRoot>,
    /// Name shown to the sender.
    pub label: Option<String>,
    /// Creation time.
    pub created_at: SystemTime,
    /// Cancelled when the share is stopped or removed: in-flight streams abort.
    pub cancel: CancellationToken,
    /// Background search index and folder aggregates.
    pub index: Arc<SearchIndex>,
    /// Sorted directory snapshots for fast paging.
    pub(crate) list_cache: vfs::ListCache,
    settings: RwLock<Settings>,
    stop_reason: OnceLock<StopReason>,
    downloads_completed: AtomicU32,
    downloads_in_flight: AtomicU32,
    bytes_sent: AtomicU64,
}

fn hash_token(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

/// What a finished download means for the share's download limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitState {
    /// No limit, or the limit is not reached yet.
    Open,
    /// The limit is reached and downloads are still in flight.
    Draining,
    /// The limit is reached and nothing is in flight: the share must stop now.
    Exhausted,
}

impl Share {
    fn settings(&self) -> std::sync::RwLockReadGuard<'_, Settings> {
        // A poisoned lock only means another thread panicked mid-read; the data is plain values.
        self.settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn settings_mut(&self) -> std::sync::RwLockWriteGuard<'_, Settings> {
        self.settings
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// True while the share has neither expired nor been stopped.
    #[must_use]
    pub fn is_active(&self) -> bool {
        !self.cancel.is_cancelled() && self.expires_at().is_none_or(|t| Instant::now() < t)
    }

    /// Constant-time token check.
    #[must_use]
    pub fn check_token(&self, token: &str) -> bool {
        hash_token(token).ct_eq(&self.token_hash).into()
    }

    /// Whether opening a session needs a password.
    #[must_use]
    pub fn password_required(&self) -> bool {
        self.settings().password_phc.is_some()
    }

    /// Verifies `candidate` against the share password (CPU-heavy: call from a
    /// blocking context). Returns `true` if no password is set.
    #[must_use]
    pub fn verify_password(&self, candidate: &str) -> bool {
        let phc = self.settings().password_phc.clone();
        match phc {
            None => true,
            Some(phc) => Argon2::default()
                .verify_password(candidate.as_bytes(), phc.as_str())
                .is_ok(),
        }
    }

    /// Replaces the password (`None` removes it). Hashing is CPU-heavy: call
    /// from a blocking context. Existing sessions are unaffected.
    ///
    /// # Errors
    /// [`ShareError::Password`] if hashing fails.
    pub fn set_password(&self, password: Option<&str>) -> Result<(), ShareError> {
        let phc = password
            .filter(|p| !p.is_empty())
            .map(hash_password)
            .transpose()?;
        self.settings_mut().password_phc = phc;
        Ok(())
    }

    /// Monotonic expiry deadline, if any.
    #[must_use]
    pub fn expires_at(&self) -> Option<Instant> {
        self.settings().expires_at
    }

    /// Wall-clock expiry in milliseconds since the Unix epoch, for display.
    #[must_use]
    pub fn expires_at_ms(&self) -> Option<i64> {
        self.settings().expires_at_ms
    }

    /// Sets the expiry to `expires_in` from now (`None` removes it).
    pub fn set_expiry(&self, expires_in: Option<Duration>) {
        let mut s = self.settings_mut();
        s.expires_at = expires_in.map(|d| Instant::now() + d);
        s.expires_at_ms = expires_in.map(|d| util::unix_ms(SystemTime::now() + d));
    }

    /// The download limit, if any.
    #[must_use]
    pub fn max_downloads(&self) -> Option<u32> {
        self.settings().max_downloads
    }

    /// Sets the download limit (`None` removes it).
    pub fn set_max_downloads(&self, max: Option<u32>) {
        self.settings_mut().max_downloads = max;
    }

    /// Why the share ended, once it has.
    #[must_use]
    pub fn stop_reason(&self) -> Option<StopReason> {
        self.stop_reason.get().copied()
    }

    /// Records why the share ends (first call wins).
    pub fn set_stop_reason(&self, reason: StopReason) {
        let _ = self.stop_reason.set(reason);
    }

    /// Completed whole-file and ZIP downloads (ranges and partials excluded).
    #[must_use]
    pub fn downloads_completed(&self) -> u32 {
        self.downloads_completed.load(Ordering::SeqCst)
    }

    /// True once the download limit is reached: no *new* transfers are admitted.
    #[must_use]
    pub fn downloads_exhausted(&self) -> bool {
        self.max_downloads()
            .is_some_and(|max| self.downloads_completed() >= max)
    }

    /// Bytes handed to receivers by transfers that already ended.
    #[must_use]
    pub fn bytes_sent(&self) -> u64 {
        self.bytes_sent.load(Ordering::Relaxed)
    }

    /// Adds the bytes of an ended transfer.
    pub fn add_bytes_sent(&self, n: u64) {
        self.bytes_sent.fetch_add(n, Ordering::Relaxed);
    }

    /// Marks a whole-file or ZIP download as started (counts as in flight).
    pub fn begin_download(&self) {
        self.downloads_in_flight.fetch_add(1, Ordering::SeqCst);
    }

    /// Marks a whole-file or ZIP download as ended; `completed` counts it
    /// towards the limit. Returns what that means for the share.
    pub fn end_download(&self, completed: bool) -> LimitState {
        if completed {
            self.downloads_completed.fetch_add(1, Ordering::SeqCst);
        }
        let left = self
            .downloads_in_flight
            .fetch_sub(1, Ordering::SeqCst)
            .saturating_sub(1);
        self.limit_state(left)
    }

    /// Re-evaluates the limit, e.g. after the sender lowered it.
    #[must_use]
    pub fn limit_state_now(&self) -> LimitState {
        self.limit_state(self.downloads_in_flight.load(Ordering::SeqCst))
    }

    fn limit_state(&self, in_flight: u32) -> LimitState {
        if !self.downloads_exhausted() {
            LimitState::Open
        } else if in_flight == 0 {
            LimitState::Exhausted
        } else {
            LimitState::Draining
        }
    }
}

fn hash_password(password: &str) -> Result<String, ShareError> {
    let salt = util::random_bytes::<16>();
    Argon2::default()
        .hash_password_with_salt(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| ShareError::Password(e.to_string()))
}

/// Checks that `path` could be shared as a root (exists, not hidden, not a
/// symlink, a regular file or folder) without creating anything.
///
/// # Errors
/// The same [`ShareError`] that creating a share with this path would return.
pub fn check_root(path: &Path) -> Result<(), ShareError> {
    make_root(path).map(|_| ())
}

/// Aliases that differ only in case are the same alias on Windows, where the
/// file system ignores case (two roots `Photos` and `photos` would otherwise
/// be indistinguishable in a listing).
fn same_alias(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.to_lowercase() == b.to_lowercase()
    } else {
        a == b
    }
}

/// Validates one path and turns it into a root (alias assigned later).
fn make_root(path: &Path) -> Result<(String, ShareRoot), ShareError> {
    let shown = path.display().to_string();
    let lstat = std::fs::symlink_metadata(path).map_err(|e| ShareError::Unreadable {
        path: shown.clone(),
        reason: match e.kind() {
            std::io::ErrorKind::NotFound => "path does not exist".to_string(),
            _ => e.to_string(),
        },
    })?;
    if lstat.file_type().is_symlink() {
        return Err(ShareError::Symlink(shown));
    }
    let canonical = path.canonicalize().map_err(|e| ShareError::Unreadable {
        path: shown.clone(),
        reason: e.to_string(),
    })?;
    // The alias is display text and never decoded, so a name that is not valid
    // UTF-8 simply gets its lossy form (the root itself is found through
    // `canonical`, not through the alias).
    let name = vfs::names::display(
        canonical
            .file_name()
            .ok_or_else(|| ShareError::NoName(shown.clone()))?,
    );
    let meta = std::fs::symlink_metadata(&canonical).map_err(|e| ShareError::Unreadable {
        path: shown.clone(),
        reason: e.to_string(),
    })?;
    let ft = meta.file_type();
    if ft.is_symlink() {
        return Err(ShareError::Symlink(shown));
    }
    if !(ft.is_file() || ft.is_dir()) {
        return Err(ShareError::Special(shown));
    }
    if !vfs::is_shareable(&canonical, &meta, canonical.file_name().unwrap_or_default()) {
        return Err(ShareError::Hidden(shown));
    }
    let kind = if ft.is_dir() {
        EntryKind::Dir
    } else {
        EntryKind::File
    };
    let id = vfs::id_of(&canonical, &meta).map_err(|_| ShareError::Unreadable {
        path: shown.clone(),
        reason: "the file identity could not be read".to_string(),
    })?;
    Ok((
        name.clone(),
        ShareRoot {
            alias: name,
            canonical,
            kind,
            id,
        },
    ))
}

/// All active shares.
#[derive(Debug, Default)]
pub struct ShareRegistry {
    shares: RwLock<HashMap<ShareId, Arc<Share>>>,
}

impl ShareRegistry {
    /// An empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Validates `paths`, creates a share and returns it with its secret token.
    ///
    /// Hashing a password takes tens of milliseconds; call from a context
    /// where that is acceptable (startup, or a blocking task).
    ///
    /// # Errors
    /// See [`ShareError`].
    ///
    /// # Panics
    /// If the registry lock is poisoned by a panic in another thread.
    #[allow(clippy::expect_used)]
    pub fn create(
        &self,
        paths: &[PathBuf],
        opts: ShareOptions,
    ) -> Result<(Arc<Share>, ShareToken), ShareError> {
        if paths.is_empty() {
            return Err(ShareError::NoPaths);
        }
        let mut roots: Vec<ShareRoot> = Vec::with_capacity(paths.len());
        for path in paths {
            let (name, mut root) = make_root(path)?;
            // Same directory shared twice: keep one entry.
            if roots.iter().any(|r| r.id == root.id) {
                continue;
            }
            // Alias collisions get " (2)", " (3)", …
            let mut n = 2;
            while roots.iter().any(|r| same_alias(&r.alias, &root.alias)) {
                root.alias = format!("{name} ({n})");
                n += 1;
            }
            roots.push(root);
        }

        let password_phc = opts
            .password
            .as_ref()
            .filter(|p| !p.expose().is_empty())
            .map(|p| hash_password(p.expose()))
            .transpose()?;

        let token = util::random_token_128();
        let cancel = CancellationToken::new();
        let index = SearchIndex::new(
            roots.clone(),
            opts.index_cap.unwrap_or(DEFAULT_INDEX_CAP),
            cancel.clone(),
        );
        let now = Instant::now();
        let share = Arc::new(Share {
            id: ShareId::generate(),
            token_hash: hash_token(&token),
            roots,
            label: opts.label.filter(|l| !l.trim().is_empty()),
            created_at: SystemTime::now(),
            cancel,
            index: Arc::clone(&index),
            list_cache: vfs::ListCache::default(),
            settings: RwLock::new(Settings {
                password_phc,
                expires_at: opts.expires_in.map(|d| now + d),
                expires_at_ms: opts
                    .expires_in
                    .map(|d| util::unix_ms(SystemTime::now() + d)),
                max_downloads: opts.max_downloads,
            }),
            stop_reason: OnceLock::new(),
            downloads_completed: AtomicU32::new(0),
            downloads_in_flight: AtomicU32::new(0),
            bytes_sent: AtomicU64::new(0),
        });
        index.start();
        self.shares
            .write()
            .expect("share registry lock poisoned")
            .insert(share.id.clone(), Arc::clone(&share));
        Ok((share, ShareToken(Redacted::new(token))))
    }

    /// Looks up an active share. Expired or stopped shares are reported as
    /// absent (the admin scheduler removes them and tells the sender).
    ///
    /// # Panics
    /// If the registry lock is poisoned by a panic in another thread.
    #[must_use]
    #[allow(clippy::expect_used)]
    pub fn get(&self, id: &str) -> Option<Arc<Share>> {
        let share = self.peek(id)?;
        share.is_active().then_some(share)
    }

    /// Looks up a share even if it has expired but was not removed yet.
    ///
    /// # Panics
    /// If the registry lock is poisoned by a panic in another thread.
    #[must_use]
    #[allow(clippy::expect_used)]
    pub fn peek(&self, id: &str) -> Option<Arc<Share>> {
        let map = self.shares.read().expect("share registry lock poisoned");
        map.iter()
            .find(|(k, _)| k.as_str() == id)
            .map(|(_, v)| Arc::clone(v))
    }

    /// Every registered share (expired ones included until they are removed),
    /// oldest first.
    ///
    /// # Panics
    /// If the registry lock is poisoned by a panic in another thread.
    #[must_use]
    #[allow(clippy::expect_used)]
    pub fn list(&self) -> Vec<Arc<Share>> {
        let map = self.shares.read().expect("share registry lock poisoned");
        let mut all: Vec<Arc<Share>> = map.values().cloned().collect();
        all.sort_by_key(|s| s.created_at);
        all
    }

    /// Stops and removes a share; in-flight streams are cancelled.
    ///
    /// # Panics
    /// If the registry lock is poisoned by a panic in another thread.
    #[allow(clippy::expect_used)]
    pub fn remove(&self, id: &str) -> bool {
        let removed = {
            let mut map = self.shares.write().expect("share registry lock poisoned");
            let key = map.keys().find(|k| k.as_str() == id).cloned();
            key.and_then(|k| map.remove(&k))
        };
        removed.is_some_and(|share| {
            share.cancel.cancel();
            true
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn tmp() -> tempfile_dir::Dir {
        tempfile_dir::Dir::new()
    }

    /// Tiny temp-dir helper so core needs no dev-dependency.
    mod tempfile_dir {
        use std::path::{Path, PathBuf};
        pub struct Dir(PathBuf);
        impl Dir {
            pub fn new() -> Self {
                let p = std::env::temp_dir()
                    .join(format!("adrop-share-{}", crate::util::random_alnum(10)));
                std::fs::create_dir_all(&p).unwrap();
                Self(p.canonicalize().unwrap())
            }
            pub fn path(&self) -> &Path {
                &self.0
            }
        }
        impl Drop for Dir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
    }

    #[test]
    fn creates_share_and_checks_token() {
        let d = tmp();
        let root = d.path().join("docs");
        fs::create_dir(&root).unwrap();
        let reg = ShareRegistry::new();
        let (share, token) = reg.create(&[root], ShareOptions::default()).unwrap();
        assert_eq!(share.id.as_str().len(), 8);
        assert_eq!(token.expose().len(), 22);
        assert!(share.check_token(token.expose()));
        assert!(!share.check_token("wrong"));
        assert!(!share.password_required());
        assert_eq!(share.roots[0].alias, "docs");
        assert!(reg.get(share.id.as_str()).is_some());
    }

    #[test]
    fn rejects_bad_roots() {
        let d = tmp();
        let reg = ShareRegistry::new();
        let hidden = d.path().join(".secret");
        fs::create_dir(&hidden).unwrap();
        assert!(matches!(
            reg.create(&[hidden], ShareOptions::default()),
            Err(ShareError::Hidden(_))
        ));
        let missing = d.path().join("nope");
        assert!(matches!(
            reg.create(&[missing], ShareOptions::default()),
            Err(ShareError::Unreadable { .. })
        ));
        assert!(matches!(
            reg.create(&[], ShareOptions::default()),
            Err(ShareError::NoPaths)
        ));
        #[cfg(unix)]
        {
            let real = d.path().join("real");
            fs::create_dir(&real).unwrap();
            let link = d.path().join("link");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            assert!(matches!(
                reg.create(&[link], ShareOptions::default()),
                Err(ShareError::Symlink(_))
            ));
        }
        assert!(matches!(
            reg.create(&[PathBuf::from("/")], ShareOptions::default()),
            Err(ShareError::NoName(_))
        ));
    }

    #[test]
    fn alias_collisions_are_numbered_and_duplicates_dropped() {
        let d = tmp();
        let a = d.path().join("a").join("photos");
        let b = d.path().join("b").join("photos");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        let reg = ShareRegistry::new();
        let (share, _) = reg
            .create(&[a.clone(), b, a], ShareOptions::default())
            .unwrap();
        let aliases: Vec<_> = share.roots.iter().map(|r| r.alias.as_str()).collect();
        assert_eq!(aliases, ["photos", "photos (2)"]);
    }

    #[test]
    fn password_is_hashed_and_verified() {
        let d = tmp();
        let root = d.path().join("docs");
        fs::create_dir(&root).unwrap();
        let reg = ShareRegistry::new();
        let (share, _) = reg
            .create(
                &[root],
                ShareOptions {
                    password: Some(Redacted::new("correct horse".to_string())),
                    ..ShareOptions::default()
                },
            )
            .unwrap();
        assert!(share.password_required());
        assert!(share.verify_password("correct horse"));
        assert!(!share.verify_password("wrong"));
        assert!(!share
            .settings()
            .password_phc
            .as_deref()
            .unwrap()
            .contains("correct horse"));
    }

    #[test]
    fn expiry_and_removal_deactivate_the_share() {
        let d = tmp();
        let root = d.path().join("docs");
        fs::create_dir(&root).unwrap();
        let reg = ShareRegistry::new();
        let (share, _) = reg
            .create(
                std::slice::from_ref(&root),
                ShareOptions {
                    expires_in: Some(Duration::from_millis(1)),
                    ..ShareOptions::default()
                },
            )
            .unwrap();
        std::thread::sleep(Duration::from_millis(10));
        assert!(!share.is_active());
        assert!(reg.get(share.id.as_str()).is_none());

        let (s2, _) = reg.create(&[root], ShareOptions::default()).unwrap();
        assert!(!s2.cancel.is_cancelled());
        assert!(reg.remove(s2.id.as_str()));
        assert!(s2.cancel.is_cancelled());
        assert!(reg.get(s2.id.as_str()).is_none());
    }
}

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
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fmt,
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
    time::{Duration, Instant, SystemTime},
};
use subtle::ConstantTimeEq;
use tokio_util::sync::CancellationToken;

/// Public share slug (8 characters, `[A-Za-z0-9]`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ShareId(String);

impl ShareId {
    /// Generates a fresh random id.
    #[must_use]
    pub fn generate() -> Self {
        Self(util::random_alnum(8))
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

/// Options for [`ShareRegistry::create`].
#[derive(Debug, Clone, Default)]
pub struct ShareOptions {
    /// Require this password to open a session.
    pub password: Option<Redacted<String>>,
    /// Expire after this long.
    pub expires_in: Option<Duration>,
    /// Stop after this many completed downloads (enforced in M4).
    pub max_downloads: Option<u32>,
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

/// An active share.
#[derive(Debug)]
pub struct Share {
    /// Public slug.
    pub id: ShareId,
    token_hash: [u8; 32],
    password_phc: Option<String>,
    /// Shared roots (explicit, canonicalised).
    pub roots: Vec<ShareRoot>,
    /// Monotonic expiry deadline.
    pub expires_at: Option<Instant>,
    /// Wall-clock expiry, for display.
    pub expires_at_ms: Option<i64>,
    /// Download limit (enforced in M4).
    pub max_downloads: Option<u32>,
    /// Creation time.
    pub created_at: SystemTime,
    /// Cancelled when the share is stopped or removed: in-flight streams abort.
    pub cancel: CancellationToken,
    /// Background search index and folder aggregates.
    pub index: Arc<SearchIndex>,
    /// Sorted directory snapshots for fast paging.
    pub(crate) list_cache: vfs::ListCache,
}

fn hash_token(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

impl Share {
    /// True while the share has neither expired nor been stopped.
    #[must_use]
    pub fn is_active(&self) -> bool {
        !self.cancel.is_cancelled() && self.expires_at.is_none_or(|t| Instant::now() < t)
    }

    /// Constant-time token check.
    #[must_use]
    pub fn check_token(&self, token: &str) -> bool {
        hash_token(token).ct_eq(&self.token_hash).into()
    }

    /// Whether opening a session needs a password.
    #[must_use]
    pub fn password_required(&self) -> bool {
        self.password_phc.is_some()
    }

    /// Verifies `candidate` against the share password (CPU-heavy: call from a
    /// blocking context). Returns `true` if no password is set.
    #[must_use]
    pub fn verify_password(&self, candidate: &str) -> bool {
        match &self.password_phc {
            None => true,
            Some(phc) => Argon2::default()
                .verify_password(candidate.as_bytes(), phc.as_str())
                .is_ok(),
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
    let name = canonical
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| ShareError::NoName(shown.clone()))?
        .to_string();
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
    if !vfs::is_shareable(&meta, std::ffi::OsStr::new(&name)) {
        return Err(ShareError::Hidden(shown));
    }
    let kind = if ft.is_dir() {
        EntryKind::Dir
    } else {
        EntryKind::File
    };
    Ok((
        name.clone(),
        ShareRoot {
            alias: name,
            canonical,
            kind,
            id: FileId::of(&meta),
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
            while roots.iter().any(|r| r.alias == root.alias) {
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
        let now = Instant::now();
        let cancel = CancellationToken::new();
        let index = SearchIndex::new(
            roots.clone(),
            opts.index_cap.unwrap_or(DEFAULT_INDEX_CAP),
            cancel.clone(),
        );
        let share = Arc::new(Share {
            id: ShareId::generate(),
            token_hash: hash_token(&token),
            password_phc,
            roots,
            expires_at: opts.expires_in.map(|d| now + d),
            expires_at_ms: opts
                .expires_in
                .map(|d| util::unix_ms(SystemTime::now() + d)),
            max_downloads: opts.max_downloads,
            created_at: SystemTime::now(),
            cancel,
            index: Arc::clone(&index),
            list_cache: vfs::ListCache::default(),
        });
        index.start();
        self.shares
            .write()
            .expect("share registry lock poisoned")
            .insert(share.id.clone(), Arc::clone(&share));
        Ok((share, ShareToken(Redacted::new(token))))
    }

    /// Looks up an active share. Expired or stopped shares are removed and
    /// reported as absent.
    ///
    /// # Panics
    /// If the registry lock is poisoned by a panic in another thread.
    #[must_use]
    #[allow(clippy::expect_used)]
    pub fn get(&self, id: &str) -> Option<Arc<Share>> {
        let share = {
            let map = self.shares.read().expect("share registry lock poisoned");
            map.iter()
                .find(|(k, _)| k.as_str() == id)
                .map(|(_, v)| Arc::clone(v))
        }?;
        if share.is_active() {
            Some(share)
        } else {
            self.remove(id);
            None
        }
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

//! Shared fixture of the fuzz targets: one share over a small tree, built once
//! per process.

use alchemydrop_core::share::{Share, ShareOptions, ShareRegistry};
use std::{fs, path::PathBuf, sync::{Arc, OnceLock}};

/// A share over `<tmp>/share` with files, a folder, a hidden file and (on
/// Unix) a symlink pointing outside the root.
pub struct Fixture {
    _dir: tempfile::TempDir,
    /// The share.
    pub share: Arc<Share>,
    /// Canonical path of the share root.
    pub root: PathBuf,
}

/// The process-wide fixture.
pub fn fixture() -> &'static Fixture {
    static F: OnceLock<Fixture> = OnceLock::new();
    F.get_or_init(|| {
        let dir = tempfile::Builder::new().prefix("fz").tempdir().expect("tempdir");
        let root = dir.path().join("share");
        fs::create_dir_all(root.join("sub/deeper")).expect("mkdir");
        fs::write(root.join("a.txt"), b"a").expect("write");
        fs::write(root.join("sub/b.txt"), b"b").expect("write");
        fs::write(root.join("sub/deeper/c (1).txt"), b"c").expect("write");
        fs::write(root.join(".hidden"), b"h").expect("write");
        fs::write(dir.path().join("outside.txt"), b"secret").expect("write");
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.path().join("outside.txt"), root.join("link.txt"))
            .expect("symlink");
        let registry = ShareRegistry::new();
        let (share, _token) = registry
            .create(&[root.clone()], ShareOptions::default())
            .expect("share");
        let root = root.canonicalize().expect("canonical root");
        Fixture { _dir: dir, share, root }
    })
}

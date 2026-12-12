//! `vfs::resolve` must never panic and must never resolve outside the share.
#![no_main]

use alchemydrop_core::{
    share::{ShareOptions, ShareRegistry},
    vfs::{self, Target},
};
use libfuzzer_sys::fuzz_target;
use std::{fs, sync::OnceLock};

struct Fixture {
    _dir: tempfile::TempDir,
    share: std::sync::Arc<alchemydrop_core::share::Share>,
    root: std::path::PathBuf,
}

fn fixture() -> &'static Fixture {
    static F: OnceLock<Fixture> = OnceLock::new();
    F.get_or_init(|| {
        let dir = tempfile::Builder::new().prefix("fz").tempdir().expect("tempdir");
        let root = dir.path().join("share");
        fs::create_dir_all(root.join("sub")).expect("mkdir");
        fs::write(root.join("a.txt"), b"a").expect("write");
        fs::write(root.join("sub/b.txt"), b"b").expect("write");
        fs::write(dir.path().join("outside.txt"), b"secret").expect("write");
        let registry = ShareRegistry::new();
        let (share, _token) = registry
            .create(&[root.clone()], ShareOptions::default())
            .expect("share");
        let root = root.canonicalize().expect("canonical root");
        Fixture { _dir: dir, share, root }
    })
}

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else { return };
    let f = fixture();
    if let Ok(Target::Node(resolved)) = vfs::resolve(&f.share, text) {
        assert!(
            resolved.path.starts_with(&f.root),
            "resolved outside the share: {:?}",
            resolved.path
        );
    }
});

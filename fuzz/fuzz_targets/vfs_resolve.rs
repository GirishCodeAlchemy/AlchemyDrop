//! `vfs::resolve` must never panic and must never resolve outside the share.
#![no_main]

use alchemydrop_core::vfs::{self, Target};
use alchemydrop_fuzz::fixture;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else { return };
    let f = fixture();
    if let Ok(Target::Node(resolved)) = vfs::resolve(&f.share, text) {
        assert!(
            resolved.path.starts_with(&f.root),
            "resolved outside the share: {:?}",
            resolved.path
        );
        // hidden files and symlinks are never resolvable
        let name = resolved.path.file_name().map(|n| n.to_string_lossy().into_owned());
        assert!(
            name.as_deref().is_none_or(|n| !n.starts_with('.') && n != "link.txt"),
            "resolved a hidden file or a symlink: {:?}",
            resolved.path
        );
    }
});

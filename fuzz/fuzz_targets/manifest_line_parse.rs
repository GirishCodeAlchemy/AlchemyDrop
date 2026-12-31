//! One manifest line from an untrusted sender: parsing never panics, and a
//! path the receiver accepts can only ever land inside the output directory.
#![no_main]

use alchemydrop_client::{api::parse_manifest_line, sanitize::sanitize_vpath};
use libfuzzer_sys::fuzz_target;
use std::path::{Component, Path};

fuzz_target!(|data: &[u8]| {
    let Ok(Some(entry)) = parse_manifest_line(data) else { return };
    let Ok(safe) = sanitize_vpath(&entry.vpath) else { return };
    let root = Path::new("/out/dir");
    let target = safe.join_to(root);
    assert!(target.starts_with(root), "{target:?} escaped the output directory");
    let relative = target.strip_prefix(root).unwrap();
    assert!(
        relative.components().all(|c| matches!(c, Component::Normal(_))),
        "{target:?} has a non-normal component"
    );
    assert!(!safe.display().is_empty());
});

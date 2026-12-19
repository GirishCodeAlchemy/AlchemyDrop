//! ZIP planning with hostile selections: no panic, and every entry name in the
//! archive is a safe, unique, relative path; archive names are sanitised.
#![no_main]

use alchemydrop_core::zip_stream::{sanitize_zip_name, ZipPlan};
use alchemydrop_fuzz::fixture;
use libfuzzer_sys::fuzz_target;
use std::collections::HashSet;
use tokio_util::sync::CancellationToken;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else { return };

    // the archive name the receiver may suggest
    if let Some(name) = sanitize_zip_name(text) {
        // `x.ZIP` is kept as typed, so the extension check is case-insensitive
        assert!(name.to_ascii_lowercase().ends_with(".zip"), "{name:?}");
        assert!(!name.contains('/') && !name.contains('\\') && !name.contains('\0'), "{name:?}");
        assert!(!name.chars().any(char::is_control), "{name:?}");
        assert!(!name.starts_with('.'), "{name:?}");
    }

    // the selection: one virtual path per line
    let paths: Vec<String> = text.lines().take(64).map(str::to_string).collect();
    let f = fixture();
    let Ok(plan) = ZipPlan::build(&f.share, &paths, &CancellationToken::new()) else { return };
    let mut seen = HashSet::new();
    for entry in plan.entries() {
        let name = plan.entry_name(entry);
        assert!(!name.is_empty() && !name.starts_with('/'), "{name:?}");
        assert!(!name.contains('\0') && !name.contains('\\'), "{name:?}");
        assert!(
            !name.trim_end_matches('/').split('/').any(|c| c.is_empty() || c == "." || c == ".."),
            "unsafe component in {name:?}"
        );
        assert!(seen.insert(name.clone()), "duplicate entry name {name:?}");
        assert!(
            !name.contains(".hidden") && !name.contains("link.txt"),
            "a hidden file or symlink reached the archive: {name:?}"
        );
    }
    assert_eq!(plan.entry_count() as usize, plan.entries().len());
});

//! Fails the build with a clear message when the web assets are missing.
//!
//! `build.rs` deliberately does not call npm; run `cargo xtask web` instead.

use std::path::Path;

fn main() {
    let dist = Path::new("../../web/dist");
    for entry in ["receiver", "admin"] {
        let index = dist.join(entry).join("index.html");
        assert!(
            index.exists(),
            "web assets missing: run `cargo xtask web` (expected {})",
            index.display()
        );
    }
    println!("cargo:rerun-if-changed=../../web/dist");
}

//! Verifies the desktop bundle exists, then runs the Tauri build step.

use std::path::Path;

fn main() {
    let index = Path::new("../../web/dist/desktop/index.html");
    assert!(
        index.exists(),
        "web assets missing: run `cargo xtask web` (expected {})",
        index.display()
    );
    println!("cargo:rerun-if-changed=../../web/dist/desktop");
    println!("cargo:rerun-if-changed=tauri.conf.json");
    tauri_build::build();
}

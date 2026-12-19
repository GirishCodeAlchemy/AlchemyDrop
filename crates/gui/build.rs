//! Verifies the desktop bundle exists, then runs the Tauri build step.
//!
//! The app's own commands are declared here so Tauri generates one
//! `allow-<command>` permission for each; `capabilities/main.json` then grants
//! exactly those (nothing is callable from the webview unless listed).

use std::path::Path;
use tauri_build::{AppManifest, Attributes};

/// Keep in sync with `commands::NAMES` (a test compares the two).
const COMMANDS: &[&str] = &[
    "admin_info",
    "admin_list_shares",
    "admin_create_share",
    "admin_update_share",
    "admin_stop_share",
    "admin_kick",
    "admin_status",
    "admin_access_log",
    "pick_paths",
    "copy_text",
    "open_receiver_url",
];

fn main() {
    let index = Path::new("../../web/dist/desktop/index.html");
    assert!(
        index.exists(),
        "web assets missing: run `cargo xtask web` (expected {})",
        index.display()
    );
    println!("cargo:rerun-if-changed=../../web/dist/desktop");
    println!("cargo:rerun-if-changed=tauri.conf.json");
    println!("cargo:rerun-if-changed=capabilities");
    if let Err(error) = tauri_build::try_build(
        Attributes::new().app_manifest(AppManifest::new().commands(COMMANDS)),
    ) {
        eprintln!("tauri build step failed: {error:#}");
        std::process::exit(1);
    }
}

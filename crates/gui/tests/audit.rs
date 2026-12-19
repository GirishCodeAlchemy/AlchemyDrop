//! Security configuration audits: what the webview may call, which plugins and
//! features are in the build. These fail loudly when someone widens access.
#![allow(
    missing_docs,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::disallowed_methods
)]

use alchemydrop_gui::commands::NAMES;
use serde_json::Value;
use std::{collections::BTreeSet, fs, path::Path};

fn crate_file(name: &str) -> String {
    fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(name)).unwrap()
}

fn json(name: &str) -> Value {
    serde_json::from_str(&crate_file(name)).unwrap()
}

/// `admin_list_shares` -> `allow-admin-list-shares`.
fn permission_of(command: &str) -> String {
    format!("allow-{}", command.replace('_', "-"))
}

#[test]
fn capability_allow_list_is_exactly_the_expected_set() {
    let cap = json("capabilities/main.json");
    assert_eq!(cap["identifier"], "main");
    assert_eq!(cap["windows"], serde_json::json!(["main"]));
    assert!(cap.get("webviews").is_none());
    assert!(
        cap.get("remote").is_none(),
        "no remote origin may call commands"
    );
    assert!(cap.get("platforms").is_none() || cap["platforms"].is_array());

    let granted: BTreeSet<String> = cap["permissions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            p.as_str()
                .expect("plain permission strings only (no scopes)")
                .to_string()
        })
        .collect();

    let mut expected: BTreeSet<String> = NAMES.iter().map(|c| permission_of(c)).collect();
    expected.insert("core:event:allow-listen".into());
    expected.insert("core:event:allow-unlisten".into());

    assert_eq!(
        granted, expected,
        "capabilities/main.json must grant exactly the app commands and event listening"
    );
}

#[test]
fn plugins_are_used_from_rust_only() {
    let cap = crate_file("capabilities/main.json");
    for banned in [
        "dialog:",
        "clipboard-manager:",
        "opener:",
        "fs:",
        "shell:",
        "http:",
        "window-state:",
        "core:default",
        "core:window",
        "core:webview",
        "core:app",
        "core:path",
        "core:menu",
        "core:tray",
        "core:resources",
        "core:image",
    ] {
        assert!(
            !cap.contains(banned),
            "the webview must not be granted `{banned}`"
        );
    }
    // Only one capability file exists.
    let files: Vec<_> = fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("capabilities"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(files, ["main.json"]);
}

#[test]
fn every_command_is_registered_declared_and_nothing_else() {
    // build.rs declares the permissions it generates.
    let build = crate_file("build.rs");
    let block_start = build.find("const COMMANDS").unwrap();
    let block = &build[block_start..block_start + build[block_start..].find("];").unwrap()];
    let declared: BTreeSet<&str> = block
        .lines()
        .filter_map(|l| l.trim().strip_prefix('"')?.strip_suffix("\","))
        .collect();
    let named: BTreeSet<&str> = NAMES.iter().copied().collect();
    assert_eq!(
        declared, named,
        "build.rs COMMANDS and commands::NAMES differ"
    );

    // lib.rs registers the same set with the invoke handler.
    let lib = crate_file("src/lib.rs");
    let start = lib.find("generate_handler![").unwrap();
    let end = start + lib[start..].find("])").unwrap();
    let registered: BTreeSet<&str> = lib[start..end]
        .lines()
        .filter_map(|l| l.trim().strip_prefix("commands::")?.strip_suffix(','))
        .collect();
    assert_eq!(
        registered, named,
        "invoke_handler and commands::NAMES differ"
    );
    assert_eq!(NAMES.len(), named.len(), "duplicate command name");
}

#[test]
fn tauri_config_is_locked_down() {
    let conf = json("tauri.conf.json");
    let app = &conf["app"];
    assert_eq!(app["withGlobalTauri"], false);
    assert_eq!(
        app["windows"],
        serde_json::json!([]),
        "the window is created in Rust"
    );
    assert!(conf["build"].get("devUrl").is_none(), "no dev server URL");
    assert_eq!(
        app["security"]["csp"],
        "default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; connect-src ipc: http://ipc.localhost"
    );
    let csp = app["security"]["csp"].as_str().unwrap();
    assert!(
        !csp.contains("http://") || csp.matches("http://").count() == 1,
        "only the IPC scheme may be http"
    );
    assert!(!csp.contains("https:") && !csp.contains('*') && !csp.contains("unsafe-eval"));
    assert!(app["security"]
        .get("dangerousDisableAssetCspModification")
        .is_none());
    assert!(app["security"].get("assetProtocol").is_none());
    assert!(
        app["security"].get("pattern").is_none()
            || app["security"]["pattern"]["use"] == "brownfield"
    );
    assert!(
        conf.get("plugins").is_none(),
        "no plugin configuration (no scopes)"
    );
}

#[test]
fn dependencies_contain_no_fs_shell_http_or_devtools() {
    let manifest = crate_file("Cargo.toml");
    for banned in [
        "tauri-plugin-fs",
        "tauri-plugin-shell",
        "tauri-plugin-http",
        "tauri-plugin-process",
        "tauri-plugin-updater",
        "tauri-plugin-global-shortcut",
        "tauri-plugin-notification",
        "devtools",
        "protocol-asset",
        "dangerous",
    ] {
        assert!(
            !manifest.contains(banned),
            "Cargo.toml must not mention `{banned}`"
        );
    }
    // No plugin may be registered except the three used from Rust.
    let lib = crate_file("src/lib.rs");
    let plugins: Vec<&str> = lib
        .lines()
        .filter(|l| l.trim_start().starts_with(".plugin("))
        .collect();
    assert_eq!(plugins.len(), 3, "{plugins:?}");
    for l in plugins {
        assert!(
            [
                "tauri_plugin_dialog::init()",
                "tauri_plugin_clipboard_manager::init()",
                "tauri_plugin_opener::init()"
            ]
            .iter()
            .any(|p| l.contains(p)),
            "{l}"
        );
    }
    // The page must not be able to open devtools or tweak navigation in release builds.
    assert!(!lib.contains(".devtools("));
    assert!(!lib.contains("tauri_plugin_fs"));
}

#[test]
fn page_loads_nothing_remote() {
    // The desktop bundle must not reference any absolute URL for assets.
    let index = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/dist/desktop/index.html"),
    )
    .unwrap();
    for attr in ["src=\"http", "href=\"http", "src=\"//", "href=\"//"] {
        assert!(
            !index.contains(attr),
            "remote asset reference `{attr}` in index.html"
        );
    }
}

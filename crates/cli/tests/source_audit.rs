//! Source audit (AGENTS.md §2 and §5), run on every `cargo test`:
//!
//! * file-system access happens only in the modules that are allowed to touch
//!   paths, and every other module works with handles it was given;
//! * the "never load a served file into memory" clippy bans are still in
//!   place, and are bypassed only at the places listed here, each justified;
//! * no `unwrap()` and no unexplained `expect()` in non-test code;
//! * `unsafe` exists only in `core::platform`, each block with `// SAFETY:`;
//! * the admin listener can only be bound to loopback (static check; the
//!   behaviour has its own tests in `crates/server`).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::disallowed_methods,
    missing_docs
)]

use std::{
    fs,
    path::{Path, PathBuf},
};

fn crates_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

/// Every non-test source file of the product crates: `(path relative to
/// crates/, code)`. Doc and line comments are blanked and everything from the
/// `#[cfg(test)]` module on is dropped.
fn product_sources() -> Vec<(String, String)> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }
    let mut files = Vec::new();
    for krate in ["core", "server", "client", "cli", "gui"] {
        walk(&crates_dir().join(krate).join("src"), &mut files);
        let build = crates_dir().join(krate).join("build.rs");
        if build.exists() {
            files.push(build);
        }
    }
    files.sort();
    files
        .into_iter()
        .filter(|p| {
            let name = p.file_name().unwrap().to_string_lossy();
            // test-only modules compiled under #[cfg(test)] from their own file
            name != "tests.rs"
        })
        .map(|p| {
            let rel = p
                .strip_prefix(crates_dir())
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let text = fs::read_to_string(&p).unwrap();
            let mut code = String::new();
            let mut in_test_attr = false;
            for line in text.lines() {
                if line.starts_with("#[cfg(test)]") {
                    break;
                }
                // `#![cfg_attr(test, allow(...))]` only relaxes lints for test builds
                if line.starts_with("#![cfg_attr(") {
                    in_test_attr = true;
                }
                if in_test_attr {
                    in_test_attr = !line.trim_end().ends_with(")]");
                    code.push('\n');
                    continue;
                }
                let trimmed = line.trim_start();
                if trimmed.starts_with("//") {
                    code.push('\n');
                } else {
                    code.push_str(line);
                    code.push('\n');
                }
            }
            (rel, code)
        })
        .collect()
}

/// Modules that may open, stat or create paths, with the reason.
const FS_ALLOWED: &[(&str, &str)] = &[
    (
        "core/src/vfs/",
        "the sandbox: every served path is resolved and opened here",
    ),
    (
        "core/src/platform/",
        "OS-specific file calls (O_NOFOLLOW, read-ahead hints)",
    ),
    (
        "core/src/tls.rs",
        "the device identity store (0600 key, 0700 directory)",
    ),
    ("core/src/config.rs", "the user's own config file"),
    (
        "core/src/share.rs",
        "lstat/canonicalize of the roots the sender chose",
    ),
    (
        "core/src/admin/access_log.rs",
        "the sender's own access-log file (0600)",
    ),
    (
        "client/src/engine.rs",
        "the receiver writes downloads into its output directory",
    ),
    ("client/src/fsutil.rs", "the receiver's no-follow writer"),
    ("client/src/state.rs", "the receiver's resume state"),
    (
        "server/src/admin_fs.rs",
        "folder suggestions for the sender's own home folder",
    ),
    ("gui/src/window.rs", "window size/position memory"),
    (
        "cli/src/doctor/disk.rs",
        "doctor --disk reads the one file the user named",
    ),
    (
        "cli/src/doctor/system.rs",
        "doctor reads permission bits and /etc/os-release",
    ),
    (
        "cli/src/doctor/linux.rs",
        "doctor reads /proc/version, /etc/os-release and the library directories (read only, 64 KiB cap)",
    ),
];

/// Calls that take a path (opening a handle on it counts, importing the `File` type does not).
const FS_PATTERNS: &[&str] = &[
    "File::open",
    "File::create",
    "OpenOptions",
    "fs::read(",
    "fs::read_to_string",
    "fs::write(",
    "fs::metadata",
    "fs::symlink_metadata",
    "fs::read_dir",
    "fs::canonicalize",
    "fs::create_dir",
    "fs::remove_",
    "fs::rename",
    "fs::copy",
    "fs::set_permissions",
    "fs::hard_link",
    "fs::DirBuilder",
    "tokio::fs",
];

#[test]
fn only_the_allowed_modules_touch_the_file_system_by_path() {
    let sources = product_sources();
    assert!(
        sources.len() > 50,
        "the audit found only {} files",
        sources.len()
    );
    let mut violations = Vec::new();
    for (path, code) in sources {
        if FS_ALLOWED
            .iter()
            .any(|(prefix, _)| path.starts_with(prefix))
        {
            continue;
        }
        for (n, line) in code.lines().enumerate() {
            if let Some(p) = FS_PATTERNS.iter().find(|p| line.contains(**p)) {
                violations.push(format!("{path}:{}: `{p}`: {}", n + 1, line.trim()));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "path-based file access outside the allowed modules (AGENTS.md §2.2):\n{}",
        violations.join("\n")
    );
}

#[test]
fn every_fs_exception_is_still_needed() {
    // An allow-list entry nobody uses any more is a hole waiting to be used.
    let sources = product_sources();
    for (prefix, why) in FS_ALLOWED {
        let used = sources.iter().any(|(path, code)| {
            path.starts_with(prefix) && FS_PATTERNS.iter().any(|p| code.contains(p))
        });
        assert!(
            used,
            "{prefix} ({why}) no longer touches the file system; remove it from the allow-list"
        );
    }
}

#[test]
fn the_served_file_read_bans_are_in_clippy_toml() {
    let toml = fs::read_to_string(crates_dir().parent().unwrap().join("clippy.toml")).unwrap();
    for banned in [
        "std::fs::read",
        "std::fs::read_to_string",
        "std::io::Read::read_to_end",
        "std::io::Read::read_to_string",
        "tokio::fs::read",
        "tokio::fs::read_to_string",
        "tokio::io::AsyncReadExt::read_to_end",
        "tokio::io::AsyncReadExt::read_to_string",
    ] {
        assert!(
            toml.contains(&format!("path = \"{banned}\"")),
            "clippy.toml no longer bans {banned}"
        );
    }
    let lints = fs::read_to_string(crates_dir().parent().unwrap().join("Cargo.toml")).unwrap();
    assert!(lints.contains("disallowed_methods = \"deny\""));
}

/// The only non-test places that switch the read ban off, with the reason.
const READ_BAN_BYPASS: &[(&str, &str)] = &[(
    "core/src/config.rs",
    "the user's config file, capped at 64 KiB by `take`",
)];

#[test]
fn the_read_ban_is_bypassed_only_where_justified() {
    for (path, code) in product_sources() {
        if !code.contains("disallowed_methods") {
            continue;
        }
        assert!(
            READ_BAN_BYPASS.iter().any(|(p, _)| path == *p),
            "{path} disables clippy::disallowed_methods; add a justification to READ_BAN_BYPASS or remove it"
        );
    }
}

#[test]
fn no_unwrap_and_no_unexplained_expect_in_non_test_code() {
    let mut problems = Vec::new();
    for (path, code) in product_sources() {
        let lines: Vec<&str> = code.lines().collect();
        for (n, line) in lines.iter().enumerate() {
            if line.contains(".unwrap()") {
                problems.push(format!("{path}:{}: unwrap(): {}", n + 1, line.trim()));
            }
            if line.contains(".expect(") {
                // an `expect` must sit in a function carrying an explicit allow
                // with its `# Panics` / invariant documentation
                let from = n.saturating_sub(120);
                let justified = lines[from..=n]
                    .iter()
                    .any(|l| l.contains("allow(") && l.contains("clippy::expect_used"))
                    || code.contains("#![allow(clippy::expect_used");
                if !justified {
                    problems.push(format!("{path}:{}: expect(): {}", n + 1, line.trim()));
                }
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn unsafe_code_lives_only_in_core_platform_with_safety_comments() {
    for (path, code) in product_sources() {
        let lines: Vec<&str> = code.lines().collect();
        let raw = fs::read_to_string(crates_dir().join(&path)).unwrap();
        let raw_lines: Vec<&str> = raw.lines().collect();
        for (n, line) in lines.iter().enumerate() {
            let is_block = line.contains("unsafe {")
                || line.contains("unsafe fn")
                || line.contains("unsafe impl");
            if !is_block {
                continue;
            }
            assert!(
                path.starts_with("core/src/platform/"),
                "{path}:{}: `unsafe` outside core::platform",
                n + 1
            );
            let from = n.saturating_sub(4);
            assert!(
                raw_lines[from..=n].iter().any(|l| l.contains("SAFETY:")),
                "{path}:{}: unsafe block without a `// SAFETY:` comment",
                n + 1
            );
        }
    }
    // every crate except core forbids it outright
    for (krate, file) in [
        ("server", "src/lib.rs"),
        ("client", "src/lib.rs"),
        ("gui", "src/lib.rs"),
        ("cli", "src/main.rs"),
    ] {
        let text = fs::read_to_string(crates_dir().join(krate).join(file)).unwrap();
        assert!(
            text.contains("#![forbid(unsafe_code)]"),
            "{krate} must forbid unsafe code"
        );
    }
    let core = fs::read_to_string(crates_dir().join("core/src/lib.rs")).unwrap();
    assert!(core.contains("#![deny(unsafe_code)]"));
}

#[test]
fn the_admin_listener_refuses_non_loopback_addresses_in_code() {
    let listen = fs::read_to_string(crates_dir().join("server/src/listen.rs")).unwrap();
    assert!(listen.contains("if !ip.is_loopback()"));
    assert!(listen.contains("NotLoopback"));
    assert!(listen.contains("bound.ip().is_loopback()"));
    // and nobody binds the admin router to anything else than `bind_admin*`
    for (path, code) in product_sources() {
        assert!(
            !(code.contains("admin_router") && code.contains("bind_lan"))
                || path.ends_with("share.rs"),
            "{path} mixes admin_router with bind_lan"
        );
    }
}

#[test]
fn nothing_in_the_product_talks_to_the_internet() {
    // AGENTS.md §2.9: no telemetry, update checks, UPnP or external fonts/CDNs.
    let banned_hosts = [
        "googleapis.com",
        "gstatic.com",
        "cdn.",
        "unpkg.com",
        "jsdelivr",
        "sentry",
        "segment.io",
        "mixpanel",
    ];
    for (path, code) in product_sources() {
        for host in banned_hosts {
            assert!(!code.contains(host), "{path} mentions {host}");
        }
        let lower = code.to_ascii_lowercase();
        let words: Vec<&str> = lower.split(|c: char| !c.is_ascii_alphanumeric()).collect();
        for upnp in ["upnp", "igd", "natpmp", "ssdp"] {
            assert!(!words.contains(&upnp), "{path} mentions {upnp}");
        }
    }
}

//! Stamps the binary with its build identity.
//!
//! Emits `ALCHEMYDROP_GIT_HASH`, `ALCHEMYDROP_BUILD_DATE` and
//! `ALCHEMYDROP_FEATURES`, used by `--version` and `doctor`.
//!
//! * The hash comes from `git rev-parse --short=9 HEAD`; without git (a source
//!   tarball) or outside a repository it is `unknown` and the build still works.
//! * The date is UTC. `SOURCE_DATE_EPOCH` (the reproducible-builds convention)
//!   wins over the clock so a release can be rebuilt byte for byte.

use std::{
    env,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

fn main() {
    println!("cargo:rerun-if-env-changed=SOURCE_DATE_EPOCH");
    println!("cargo:rerun-if-env-changed=ALCHEMYDROP_GIT_HASH");
    // A new commit or a branch switch changes these files.
    println!("cargo:rerun-if-changed=../../.git/HEAD");
    println!("cargo:rerun-if-changed=../../.git/refs/heads");

    let hash = env::var("ALCHEMYDROP_GIT_HASH")
        .ok()
        .filter(|h| !h.trim().is_empty())
        .or_else(git_hash)
        .unwrap_or_else(|| "unknown".to_string());
    println!("cargo:rustc-env=ALCHEMYDROP_GIT_HASH={hash}");

    let epoch = env::var("SOURCE_DATE_EPOCH")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .or_else(|| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .ok()
                .map(|d| d.as_secs())
        })
        .unwrap_or(0);
    println!(
        "cargo:rustc-env=ALCHEMYDROP_BUILD_DATE={}",
        civil_date(epoch)
    );

    let mut features = Vec::new();
    if env::var_os("CARGO_FEATURE_GUI").is_some() {
        features.push("gui");
    }
    if env::var_os("CARGO_FEATURE_TLS").is_some() {
        features.push("tls");
    }
    let features = if features.is_empty() {
        "none".to_string()
    } else {
        features.join(",")
    };
    println!("cargo:rustc-env=ALCHEMYDROP_FEATURES={features}");
}

fn git_hash() -> Option<String> {
    let out = Command::new("git")
        .args(["rev-parse", "--short=9", "HEAD"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let hash = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (!hash.is_empty() && hash.chars().all(|c| c.is_ascii_hexdigit())).then_some(hash)
}

/// `YYYY-MM-DD` (UTC) for a Unix timestamp (Howard Hinnant's civil-from-days).
fn civil_date(epoch_secs: u64) -> String {
    let days = i64::try_from(epoch_secs / 86_400).unwrap_or(0);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    format!("{year:04}-{month:02}-{day:02}")
}

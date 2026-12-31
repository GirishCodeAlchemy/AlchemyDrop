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

    embed_windows_resources();
}

/// The application manifest of `alchemydrop.exe`:
///
/// * Common Controls 6, which the native dialogs of the window need (without
///   it the program fails to start with `STATUS_ENTRYPOINT_NOT_FOUND`);
/// * the Windows 10/11 compatibility entry (no legacy compatibility shims);
/// * long-path awareness, so paths over 260 characters work everywhere.
///
/// It is not marked `requireAdministrator`: AlchemyDrop never needs elevation.
const WINDOWS_MANIFEST: &str = r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*" />
    </dependentAssembly>
  </dependency>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}" />
    </application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings xmlns:ws2="http://schemas.microsoft.com/SMI/2016/WindowsSettings">
      <ws2:longPathAware>true</ws2:longPathAware>
    </windowsSettings>
  </application>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false" />
      </requestedPrivileges>
    </security>
  </trustInfo>
</assembly>"#;

/// Adds the icon, the version information and the manifest to
/// `alchemydrop.exe` (Windows targets only).
///
/// The resource compiler is the Windows SDK's `rc.exe`, so this only runs when
/// the build itself runs on Windows. A cross build from another system skips
/// it with a warning (the binary is complete but has no icon or manifest;
/// release builds are made on Windows).
fn embed_windows_resources() {
    println!("cargo:rerun-if-changed=../gui/icons/icon.ico");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    if !cfg!(windows) {
        println!(
            "cargo:warning=cross build for Windows: icon, version information and manifest are not embedded"
        );
        return;
    }
    let version = env::var("CARGO_PKG_VERSION").unwrap_or_default();
    let mut parts = version
        .split(['.', '-', '+'])
        .map(|p| p.parse::<u64>().unwrap_or(0));
    let (major, minor, patch) = (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    );
    let packed = (major << 48) | (minor << 32) | (patch << 16);
    let mut res = tauri_winres::WindowsResource::new();
    // 32512 is the id the window toolkit looks up for the window icon.
    res.set_icon_with_id("../gui/icons/icon.ico", "32512")
        .set_manifest(WINDOWS_MANIFEST)
        .set_version_info(tauri_winres::VersionInfo::FILEVERSION, packed)
        .set_version_info(tauri_winres::VersionInfo::PRODUCTVERSION, packed)
        .set("FileVersion", &version)
        .set("ProductVersion", &version)
        .set("ProductName", "AlchemyDrop")
        .set(
            "FileDescription",
            "AlchemyDrop: share files over your local network",
        )
        .set("InternalName", "alchemydrop")
        .set("OriginalFilename", "alchemydrop.exe")
        .set("CompanyName", "AlchemyDrop");
    if let Err(error) = res.compile() {
        // A missing resource compiler must not hide the real problem.
        println!("cargo:warning=could not embed the Windows resources: {error}");
        std::process::exit(1);
    }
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

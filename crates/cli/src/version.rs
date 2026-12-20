//! Build identity, stamped by `build.rs`.

/// Package version, e.g. `1.2.0`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Short git hash of the build, or `unknown` without git.
pub const GIT_HASH: &str = env!("ALCHEMYDROP_GIT_HASH");
/// UTC build date, `YYYY-MM-DD`.
pub const BUILD_DATE: &str = env!("ALCHEMYDROP_BUILD_DATE");
/// Cargo features of this build, e.g. `gui,tls`.
pub const FEATURES: &str = env!("ALCHEMYDROP_FEATURES");

/// What `--version` prints after the program name:
/// `1.2.0 (abc123def, 2026-12-19, features: gui,tls)`.
pub const LONG: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    " (",
    env!("ALCHEMYDROP_GIT_HASH"),
    ", ",
    env!("ALCHEMYDROP_BUILD_DATE"),
    ", features: ",
    env!("ALCHEMYDROP_FEATURES"),
    ")"
);

//! Errors of the receiver client and the exit codes they map to.

use std::io;

/// Process exit codes of `alchemydrop get`.
pub mod exit {
    /// Everything downloaded and verified.
    pub const OK: u8 = 0;
    /// Runtime error.
    pub const RUNTIME: u8 = 1;
    /// Usage error.
    pub const USAGE: u8 = 2;
    /// The certificate did not match the pin in the URL.
    pub const PIN_MISMATCH: u8 = 5;
    /// The sender refused the link, token or password.
    pub const AUTH: u8 = 6;
    /// Some files failed; the rest were downloaded.
    pub const PARTIAL: u8 = 7;
}

/// Everything that can stop a download as a whole (per-file failures are
/// reported in the [`crate::Summary`] instead).
#[derive(Debug, thiserror::Error)]
pub enum GetError {
    /// Bad URL, bad option or an unusable output directory.
    #[error("{0}")]
    Usage(String),
    /// The server's certificate is not the one the link pins.
    #[error(
        "Certificate pin mismatch: possible interception, or the sender rotated its certificate."
    )]
    PinMismatch,
    /// The link, token or password was refused.
    #[error("{0}")]
    Auth(String),
    /// The share needs a password and none was supplied.
    #[error("this share is protected by a password")]
    PasswordRequired,
    /// The run was cancelled (Ctrl+C); state is saved, re-run to resume.
    #[error("interrupted; run the same command again to resume")]
    Interrupted,
    /// Anything else (network, disk, unexpected server answers).
    #[error("{0}")]
    Runtime(String),
}

impl GetError {
    /// The process exit code for this error.
    #[must_use]
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Usage(_) => exit::USAGE,
            Self::PinMismatch => exit::PIN_MISMATCH,
            Self::Auth(_) | Self::PasswordRequired => exit::AUTH,
            Self::Interrupted | Self::Runtime(_) => exit::RUNTIME,
        }
    }

    pub(crate) fn io(context: &str, e: &io::Error) -> Self {
        Self::Runtime(format!("{context}: {e}"))
    }
}

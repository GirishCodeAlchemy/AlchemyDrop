//! Error type and process exit codes.

use std::process::ExitCode;

/// Process exit codes (documented in `--help` and the user guide).
pub mod code {
    /// Generic runtime error.
    pub const RUNTIME: u8 = 1;
    /// Usage error.
    pub const USAGE: u8 = 2;
    /// No usable LAN interface.
    pub const NO_INTERFACE: u8 = 3;
    /// Requested port is in use.
    pub const PORT_IN_USE: u8 = 4;
}

/// Everything that can end the process with a non-zero status.
#[derive(Debug, thiserror::Error)]
pub enum CliError {
    /// Bad usage.
    #[error("{0}")]
    Usage(String),
    /// Interface selection failed.
    #[error("{0}")]
    NoInterface(#[from] alchemydrop_core::net::NetError),
    /// An explicitly requested port is busy.
    #[error("port {0} is already in use (choose another with --port, or omit it to auto-select)")]
    PortInUse(u16),
    /// A failure with a specific exit code (`alchemydrop get`: 5, 6, 7, …).
    #[error("{message}")]
    Exit {
        /// Process exit code.
        code: u8,
        /// What to print after `error: `.
        message: String,
    },
    /// The command already printed its own report; only the exit code remains.
    #[error("exit {0}")]
    Quiet(u8),
    /// Anything else.
    #[error("{0:#}")]
    Runtime(#[from] anyhow::Error),
}

impl CliError {
    /// Exit code for this error.
    pub fn exit_code(&self) -> ExitCode {
        ExitCode::from(match self {
            Self::Usage(_) => code::USAGE,
            Self::NoInterface(_) => code::NO_INTERFACE,
            Self::PortInUse(_) => code::PORT_IN_USE,
            Self::Exit { code, .. } | Self::Quiet(code) => *code,
            Self::Runtime(_) => code::RUNTIME,
        })
    }
}

impl From<alchemydrop_server::listen::ListenError> for CliError {
    fn from(e: alchemydrop_server::listen::ListenError) -> Self {
        use alchemydrop_server::listen::ListenError;
        match e {
            ListenError::PortInUse(p) => Self::PortInUse(p),
            other => Self::Runtime(anyhow::Error::new(other)),
        }
    }
}

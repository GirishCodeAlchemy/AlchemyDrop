//! Command-line surface.

use clap::{Args, Parser, Subcommand, ValueEnum};
use std::{net::IpAddr, path::PathBuf};

/// Share files over the LAN. Receivers need only a browser.
#[derive(Debug, Parser)]
#[command(
    name = "alchemydrop",
    version = crate::version::LONG,
    about,
    after_help = "Exit codes: 0 ok · 1 runtime error · 2 usage error · \
                  3 no usable LAN interface · 4 requested port in use · \
                  5 `get`: certificate pin mismatch · 6 `get`: link, token or password refused · \
                  7 `get`: some files failed"
)]
pub struct Cli {
    /// Increase log verbosity (-v info, -vv debug, -vvv trace). `RUST_LOG` overrides.
    #[arg(short, long, action = clap::ArgAction::Count, global = true)]
    pub verbose: u8,

    /// Log output format.
    #[arg(long, value_enum, default_value_t = LogFormat::Text, global = true)]
    pub log_format: LogFormat,

    /// What to do.
    #[command(subcommand)]
    pub command: Command,
}

/// Log output format.
#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum LogFormat {
    /// Human-readable lines.
    Text,
    /// One JSON object per line.
    Json,
}

/// Top-level commands.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Share files and folders over the LAN.
    Share(ShareArgs),
    /// Open the native window with nothing shared yet.
    Ui(NetArgs),
    /// Download a share from the command line (parallel, resumable).
    Get(GetArgs),
    /// Diagnose network and environment problems (changes nothing).
    Doctor(DoctorArgs),
    /// Manage the TLS device identity.
    Cert {
        /// Action to run.
        #[command(subcommand)]
        action: CertAction,
    },
    /// Read or write configuration.
    Config {
        /// Action to run.
        #[command(subcommand)]
        action: ConfigAction,
    },
}

/// Network options shared by `share` and `ui`.
#[derive(Debug, Clone, Args)]
pub struct NetArgs {
    /// Network interface to serve on (default: auto-select a private LAN interface).
    #[arg(long, value_name = "NAME")]
    pub iface: Option<String>,
    /// Receiver port. Fails if busy; omit to auto-select starting at 47800.
    #[arg(long, value_name = "PORT")]
    pub port: Option<u16>,
    /// Admin dashboard port (loopback only). Omit to auto-select starting at 47801.
    #[arg(long, value_name = "PORT")]
    pub admin_port: Option<u16>,
    /// Bind to this exact address instead of auto-selecting an interface.
    #[arg(long, value_name = "IP")]
    pub bind: Option<IpAddr>,
    /// Serve HTTPS (TLS 1.3) with this computer's self-signed device certificate.
    #[arg(long, conflicts_with = "no_tls")]
    pub tls: bool,
    /// Serve plain HTTP even if `config set tls true` made HTTPS the default.
    #[arg(long, conflicts_with = "tls")]
    pub no_tls: bool,
    /// Login attempts per minute per client IP (test hook for automated browsers).
    #[arg(
        long,
        hide = true,
        env = "ALCHEMYDROP_LOGIN_RATE",
        value_name = "N",
        default_value_t = alchemydrop_core::auth::LOGIN_ATTEMPTS_PER_MINUTE
    )]
    pub login_rate: u32,
}

/// Arguments of `share`.
#[derive(Debug, Args)]
#[allow(clippy::struct_excessive_bools)] // independent CLI flags
pub struct ShareArgs {
    /// Files and folders to share.
    #[arg(required = true, num_args = 1.., value_name = "PATHS")]
    pub paths: Vec<PathBuf>,

    /// Show the native window (Tauri).
    #[arg(long, conflicts_with = "browser")]
    pub ui: bool,
    /// Open the local browser dashboard.
    #[arg(long, conflicts_with = "ui")]
    pub browser: bool,

    /// Require a password (prompted, never echoed).
    #[arg(long)]
    pub password: bool,
    /// Stop sharing after this long, e.g. 30m, 2h, 1d.
    #[arg(long, value_name = "DURATION")]
    pub expire: Option<String>,
    /// Stop sharing after this many completed downloads.
    #[arg(long, value_name = "N")]
    pub max_downloads: Option<u32>,
    /// Pre-compute SHA-256 for every file.
    #[arg(long)]
    pub hash: bool,

    /// Print log lines instead of the terminal UI (automatic when stdout is not a terminal).
    #[arg(long)]
    pub no_tui: bool,
    /// Draw the QR code with plain characters (automatic in the legacy Windows console).
    #[arg(long)]
    pub qr_ascii: bool,
    /// Append every access-log entry to FILE as JSON lines (file mode 0600).
    #[arg(long, value_name = "FILE")]
    pub access_log: Option<PathBuf>,

    /// Network options.
    #[command(flatten)]
    pub net: NetArgs,
}

/// Arguments of `doctor`.
#[derive(Debug, Args)]
pub struct DoctorArgs {
    /// Print a machine-readable JSON report instead of text.
    #[arg(long)]
    pub json: bool,
    /// Test whether another device can reach this computer: shows a link and a
    /// QR code and waits up to 120 s for a different device to open it.
    #[arg(long)]
    pub probe: bool,
    /// Measure how fast this existing file can be read (up to 3 s, streamed).
    #[arg(long, value_name = "PATH")]
    pub disk: Option<PathBuf>,
    /// Interface to check (like `share --iface`).
    #[arg(long, value_name = "NAME")]
    pub iface: Option<String>,
}

/// Arguments of `get`.
#[derive(Debug, Args)]
#[allow(clippy::struct_excessive_bools)] // independent CLI flags
pub struct GetArgs {
    /// Share link, complete with its `#k=…` (and `&fp=…` for https) part. Quote it.
    pub url: String,
    /// Output directory.
    #[arg(short, long, value_name = "DIR", default_value = ".")]
    pub output: PathBuf,
    /// Download only this path inside the share (a file or a folder).
    #[arg(long, value_name = "VPATH", default_value = "")]
    pub path: String,
    /// Concurrent connections.
    #[arg(long, value_name = "N", default_value_t = 8)]
    pub parallel: u16,
    /// Parallel segments per large file.
    #[arg(long, value_name = "N", default_value_t = 4)]
    pub segments: u16,
    /// Files at least this large are split into segments (e.g. 64MiB, 1GiB).
    #[arg(long, value_name = "SIZE", default_value = "64MiB")]
    pub segment_min: String,
    /// Skip the SHA-256 check of every finished file.
    #[arg(long)]
    pub no_verify: bool,
    /// Prompt for the share password up front (otherwise asked only if needed).
    #[arg(long)]
    pub password: bool,
    /// Accept any TLS certificate, even without a fingerprint (dangerous).
    #[arg(long)]
    pub insecure_accept_any_cert: bool,
    /// Show what would be downloaded; write nothing.
    #[arg(long)]
    pub dry_run: bool,
    /// Print progress as JSON lines on stdout (for scripts).
    #[arg(long)]
    pub json: bool,
    /// Replace existing files that alchemydrop did not download.
    #[arg(long)]
    pub overwrite: bool,
    /// How long to wait for the sender to compute a file's SHA-256 (e.g. 10m).
    #[arg(long, value_name = "DURATION", default_value = "10m")]
    pub hash_timeout: String,
    /// No progress bars and no advice (errors and the summary are still shown).
    #[arg(short, long)]
    pub quiet: bool,
}

/// `cert` actions.
#[derive(Debug, Subcommand)]
pub enum CertAction {
    /// Print the device certificate fingerprints.
    Show,
    /// Generate a new device key and certificate (old links and browser exceptions stop working).
    Rotate {
        /// Do not ask for confirmation.
        #[arg(long)]
        yes: bool,
    },
}

/// `config` actions.
#[derive(Debug, Subcommand)]
pub enum ConfigAction {
    /// Print a configuration value (`(not set)` when it has none).
    Get {
        /// Key to read.
        key: String,
    },
    /// Set a configuration value (an empty value or `none` clears it).
    Set {
        /// Key to write.
        key: String,
        /// New value.
        value: String,
    },
    /// Print every key with its value and the config file location.
    List,
}

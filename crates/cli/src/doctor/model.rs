//! Data model of `alchemydrop doctor`: what was observed ([`Facts`]) and what
//! it means ([`Check`], [`Report`]).
//!
//! Gathering facts touches the system; turning them into checks is pure
//! (`checks::evaluate`), so every rule is unit-tested with injected facts.

use super::{
    linux::{LinuxEnv, LinuxFirewall},
    windows::{WindowsEnv, WindowsFirewall},
};
use alchemydrop_core::net::RawAddr;
use serde::Serialize;
use std::{net::IpAddr, path::PathBuf};

/// Outcome of one check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// Fine.
    Ok,
    /// Works, but something deserves attention.
    Warn,
    /// Sharing will not work until this is fixed.
    Fail,
    /// Not applicable here, or not requested.
    Skip,
}

impl Status {
    /// The marker shown in the text report.
    pub fn marker(self) -> &'static str {
        match self {
            Self::Ok => "✅",
            Self::Warn => "⚠️ ",
            Self::Fail => "❌",
            Self::Skip => "➖",
        }
    }
}

/// One line of the report.
#[derive(Debug, Clone, Serialize)]
pub struct Check {
    /// Stable machine name (`interfaces`, `ports`, ...).
    pub id: &'static str,
    /// Human title.
    pub title: &'static str,
    /// Result.
    pub status: Status,
    /// What was found, one line.
    pub summary: String,
    /// What to do about it, one line (absent when nothing needs doing).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
    /// Extra lines (candidate interfaces, effective config, ...).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub details: Vec<String>,
}

impl Check {
    /// A check without a fix or details.
    pub fn new(id: &'static str, title: &'static str, status: Status, summary: String) -> Self {
        Self {
            id,
            title,
            status,
            summary,
            fix: None,
            details: Vec::new(),
        }
    }

    /// Adds the one-line fix.
    #[must_use]
    pub fn fix(mut self, fix: impl Into<String>) -> Self {
        self.fix = Some(fix.into());
        self
    }

    /// Adds detail lines.
    #[must_use]
    pub fn details(mut self, details: Vec<String>) -> Self {
        self.details = details;
        self
    }
}

/// Identity of the binary (`versions` check and the JSON `build` object).
#[derive(Debug, Clone, Serialize)]
pub struct Build {
    /// Package version.
    pub version: String,
    /// Git short hash.
    pub git_hash: String,
    /// Build date (UTC); `build_date` in the JSON report.
    #[serde(rename = "build_date")]
    pub date: String,
    /// Compiled features.
    pub features: String,
    /// Operating system and version.
    pub os: String,
    /// CPU architecture.
    pub arch: String,
}

/// Schema version of the JSON report; bump when a field changes meaning.
pub const SCHEMA: u32 = 1;

/// The whole report.
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    /// JSON schema version.
    pub schema: u32,
    /// True when no check failed (exit code 0).
    pub ok: bool,
    /// The binary that produced the report.
    pub build: Build,
    /// Every check, in display order.
    pub checks: Vec<Check>,
}

impl Report {
    /// Builds the report from checks.
    pub fn new(build: Build, checks: Vec<Check>) -> Self {
        Self {
            schema: SCHEMA,
            ok: checks.iter().all(|c| c.status != Status::Fail),
            build,
            checks,
        }
    }

    /// Process exit code: 0 unless a check failed.
    pub fn exit_code(&self) -> u8 {
        u8::from(!self.ok)
    }

    /// The human-readable report.
    pub fn render_text(&self) -> String {
        use std::fmt::Write as _;
        let mut out = format!(
            "AlchemyDrop doctor - {} (read-only: nothing is changed on this computer)\n\n",
            self.build.version
        );
        for c in &self.checks {
            let _ = writeln!(out, "{} {}: {}", c.status.marker(), c.title, c.summary);
            for line in &c.details {
                let _ = writeln!(out, "     {line}");
            }
            if let Some(fix) = &c.fix {
                let label = if matches!(c.status, Status::Ok | Status::Skip) {
                    "Tip"
                } else {
                    "Fix"
                };
                let _ = writeln!(out, "     {label}: {fix}");
            }
        }
        let (warn, fail) = (
            self.checks
                .iter()
                .filter(|c| c.status == Status::Warn)
                .count(),
            self.checks
                .iter()
                .filter(|c| c.status == Status::Fail)
                .count(),
        );
        let _ = write!(
            out,
            "\n{}",
            match (fail, warn) {
                (0, 0) => "Everything looks good.".to_string(),
                (0, w) => format!("No problems found, {w} thing(s) worth a look."),
                (f, w) => format!("{f} problem(s) to fix, {w} warning(s)."),
            }
        );
        out.push('\n');
        out
    }

    /// The machine-readable report.
    pub fn render_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".to_string())
    }
}

/// Whether binding a port on an address worked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortState {
    /// Free.
    Free,
    /// Taken by another program.
    InUse,
    /// Any other error (permissions, address not available).
    Error(String),
}

/// A port tried on an address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortFact {
    /// Address tried.
    pub ip: IpAddr,
    /// Port tried.
    pub port: u16,
    /// What happened.
    pub state: PortState,
}

/// Output of the firewall queries (macOS application firewall; ufw/firewalld on Linux).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FirewallFacts {
    /// Neither macOS nor Linux.
    NotApplicable(String),
    /// Linux: what `ufw` and `firewalld` answered.
    Linux(LinuxFirewall),
    /// Windows: what `netsh advfirewall show currentprofile` answered.
    Windows(WindowsFirewall),
    /// The tool could not be run.
    Unavailable(String),
    /// Raw stdout of `--getglobalstate` and `--getstealthmode`.
    Output {
        /// `--getglobalstate`.
        global: String,
        /// `--getstealthmode`.
        stealth: String,
    },
}

/// Result of the peer-reachability probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeerFacts {
    /// `--probe` was not given.
    NotRequested,
    /// There is no LAN address to probe on.
    NoLanIp,
    /// Another device opened the probe link.
    Hit {
        /// Address of that device.
        peer: IpAddr,
    },
    /// Nobody else connected in time.
    Timeout {
        /// How long we waited.
        waited_secs: u64,
    },
    /// Stopped by Ctrl+C.
    Interrupted,
    /// The probe could not run.
    Error(String),
}

/// Result of the optional disk read test.
#[derive(Debug, Clone, PartialEq)]
pub enum DiskFacts {
    /// `--disk` was not given.
    NotRequested,
    /// Measured.
    Measured {
        /// File that was read.
        path: PathBuf,
        /// Bytes read.
        bytes: u64,
        /// Seconds spent.
        secs: f64,
        /// The whole file was read (it ended before the time budget).
        reached_end: bool,
    },
    /// The file could not be read.
    Error {
        /// File.
        path: PathBuf,
        /// Why.
        message: String,
    },
}

/// What is known about the TLS identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TlsFacts {
    /// This build has no TLS support.
    #[cfg_attr(feature = "tls", allow(dead_code))] // only built without the feature
    NotCompiled,
    /// No certificate has been created yet.
    NoIdentity {
        /// Where it will be stored.
        dir: PathBuf,
    },
    /// The stored files cannot be understood.
    Corrupt(String),
    /// A certificate exists.
    Present {
        /// Identity directory.
        dir: PathBuf,
        /// Names and addresses the certificate covers.
        sans: Vec<String>,
        /// Expiry, seconds since the epoch.
        not_after: i64,
        /// Unix mode of the directory.
        dir_mode: Option<u32>,
        /// Unix mode of `key.pem`.
        key_mode: Option<u32>,
    },
}

/// The effective configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigFacts {
    /// Read (or defaults when there is no file).
    Loaded {
        /// The file that is used when it exists.
        path: PathBuf,
        /// Whether it exists.
        from_file: bool,
        /// `key = value` per key; `None` for unset ones.
        entries: Vec<(String, Option<String>)>,
    },
    /// Unreadable or invalid.
    Error {
        /// Why.
        message: String,
        /// Where it lives, if known.
        path: Option<PathBuf>,
    },
}

/// Everything observed on this computer.
#[derive(Debug, Clone)]
pub struct Facts {
    /// Interface addresses (or why they could not be listed).
    pub addrs: Result<Vec<RawAddr>, String>,
    /// The address the OS would use to reach the outside world.
    pub default_route: Option<IpAddr>,
    /// `--iface`, when given.
    pub preferred_iface: Option<String>,
    /// Port tests.
    pub ports: Vec<PortFact>,
    /// Connecting to our own LAN address: `None` when there is none.
    pub local_reach: Option<Result<(), String>>,
    /// Application firewall.
    pub firewall: FirewallFacts,
    /// Peer probe.
    pub peer: PeerFacts,
    /// Disk test.
    pub disk: DiskFacts,
    /// TLS identity.
    pub tls: TlsFacts,
    /// Configuration.
    pub config: ConfigFacts,
    /// The binary.
    pub build: Build,
    /// Linux-only facts (`None` on other systems).
    pub linux: Option<LinuxEnv>,
    /// Windows-only facts (`None` on other systems).
    pub windows: Option<WindowsEnv>,
    /// Current time, seconds since the epoch.
    pub now_unix: i64,
}

//! Data types of the control API.
//!
//! Everything a front-end can observe derives `Serialize` and `ts_rs::TS` and
//! is exported to `web/src/shared/api/generated/`. Secrets stay wrapped in
//! [`Redacted`]: `Debug` and `Display` always print `***`, and the only fields
//! that serialize the real value are marked with [`serialize_exposed`] (the
//! share link, needed by the sender's own dashboard).

use crate::{redact::Redacted, share::StopReason, vfs::EntryKind};
use serde::{Serialize, Serializer};
use std::{fmt, path::PathBuf, time::Duration};
use ts_rs::TS;

/// Opaque id of a receiver session (never the cookie of another receiver:
/// only the sender's front-ends ever see it).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SessionId(String);

impl SessionId {
    /// Wraps a session id received from a front-end.
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// The id as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The share link with its secret `#k=` fragment.
///
/// `Debug` prints `Redacted(***)`. `Serialize` writes the real link: using
/// this type in an admin DTO is the explicit opt-in that sends the link to the
/// sender's own dashboard.
#[derive(Clone)]
pub struct ShareLink(Redacted<String>);

impl ShareLink {
    /// Wraps a link.
    #[must_use]
    pub fn new(url: String) -> Self {
        Self(Redacted::new(url))
    }

    /// The link. Never log it.
    #[must_use]
    pub fn expose(&self) -> &str {
        self.0.expose()
    }
}

impl fmt::Debug for ShareLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl Serialize for ShareLink {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.0.expose())
    }
}

/// HTTP or HTTPS on the LAN listener.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum ServerMode {
    /// Plain HTTP (default).
    Http,
    /// HTTPS with a self-signed certificate (`--tls`).
    Https,
}

/// Facts about this sender, fixed for the life of the process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
pub struct ServerInfo {
    /// Machine name shown to receivers.
    pub host: String,
    /// Network interface name, e.g. `en0`.
    pub iface: String,
    /// LAN address receivers connect to.
    pub ip: String,
    /// LAN port.
    pub port: u16,
    /// `http` or `https`.
    pub mode: ServerMode,
    /// Short certificate SHA-256 (`XXXX-XXXX-XXXX-XXXX`), set with `--tls`.
    /// Receivers compare it with what their browser shows.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tls_fingerprint: Option<String>,
    /// Full certificate SHA-256 as colon-separated hex, set with `--tls`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tls_fingerprint_full: Option<String>,
    /// SPKI pin (base64url) that goes into share links as `&fp=`. Not sent to
    /// the UIs: they only ever see the finished link.
    #[serde(skip)]
    #[ts(skip)]
    pub tls_pin: Option<String>,
    /// Program version.
    pub version: String,
}

/// File or folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum RootKind {
    /// A single file.
    File,
    /// A folder.
    Dir,
}

impl From<EntryKind> for RootKind {
    fn from(k: EntryKind) -> Self {
        match k {
            EntryKind::File => Self::File,
            EntryKind::Dir => Self::Dir,
        }
    }
}

/// One shared item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
pub struct RootSummary {
    /// Name receivers see.
    pub alias: String,
    /// The path on this computer.
    pub path: String,
    /// File or folder.
    pub kind: RootKind,
}

/// A share at a glance.
#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct ShareSummary {
    /// Public share id.
    pub id: String,
    /// Optional name given by the sender.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub label: Option<String>,
    /// What is shared.
    pub roots: Vec<RootSummary>,
    /// The full link including the secret `#k=` fragment.
    #[ts(type = "string")]
    pub url: ShareLink,
    /// Creation time, milliseconds since the Unix epoch.
    #[ts(type = "number")]
    pub created_at: i64,
    /// Expiry, milliseconds since the Unix epoch.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub expires_at: Option<i64>,
    /// A password is required to open the share.
    pub password_set: bool,
    /// Stop after this many completed downloads.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub max_downloads: Option<u32>,
    /// Completed whole-file and ZIP downloads so far.
    pub downloads_completed: u32,
    /// Connected receivers.
    pub receivers: u32,
    /// Transfers in progress.
    pub active_transfers: u32,
    /// Bytes delivered so far (finished + in progress).
    #[ts(type = "number")]
    pub bytes_sent: u64,
}

/// A connected receiver.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
pub struct SessionInfo {
    /// Session id (use it to kick).
    pub id: String,
    /// Share the receiver is in.
    pub share: String,
    /// Client address.
    pub ip: String,
    /// Short client description, e.g. `Chrome/macOS`.
    pub user_agent: String,
    /// Connected since, milliseconds since the Unix epoch.
    #[ts(type = "number")]
    pub connected_at: i64,
    /// Bytes delivered to this receiver (finished + in progress).
    #[ts(type = "number")]
    pub bytes_sent: u64,
    /// Current combined speed in bytes per second.
    #[ts(type = "number")]
    pub rate_bps: u64,
    /// Transfers in progress.
    pub active_transfers: u32,
}

/// A transfer in progress.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
pub struct TransferInfo {
    /// Transfer id.
    #[ts(type = "number")]
    pub id: u64,
    /// Receiver session.
    pub session: String,
    /// `file` or `zip`.
    #[ts(type = "\"file\" | \"zip\"")]
    pub kind: String,
    /// File or archive name.
    pub label: String,
    /// Bytes sent so far.
    #[ts(type = "number")]
    pub sent: u64,
    /// Bytes that will be sent, if known.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub total: Option<u64>,
    /// Smoothed speed in bytes per second.
    #[ts(type = "number")]
    pub rate_bps: u64,
}

/// Counters for one share.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
pub struct Totals {
    /// Connected receivers.
    pub receivers: u32,
    /// Transfers in progress.
    pub active_transfers: u32,
    /// Completed whole-file and ZIP downloads.
    pub downloads_completed: u32,
    /// Bytes delivered (finished + in progress).
    #[ts(type = "number")]
    pub bytes_sent: u64,
    /// Combined current speed in bytes per second.
    #[ts(type = "number")]
    pub rate_bps: u64,
}

/// A share with its receivers and transfers.
#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct ShareStatus {
    /// The share at a glance.
    pub summary: ShareSummary,
    /// Connected receivers.
    pub sessions: Vec<SessionInfo>,
    /// Transfers in progress.
    pub transfers: Vec<TransferInfo>,
    /// Counters.
    pub totals: Totals,
    /// QR code of the share link as an SVG document.
    pub qr_svg: String,
}

/// Something the sender's front-ends can react to.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export)]
pub enum AdminEvent {
    /// A share was created.
    ShareCreated {
        /// The new share.
        share: ShareSummary,
    },
    /// A share's settings changed.
    ShareUpdated {
        /// The share after the change.
        share: ShareSummary,
    },
    /// A share ended.
    ShareStopped {
        /// Share id.
        id: String,
        /// Why it ended.
        reason: StopReason,
    },
    /// A receiver signed in.
    SessionOpened {
        /// Share id.
        share: String,
        /// The receiver.
        session: SessionInfo,
    },
    /// A receiver left or was removed.
    SessionClosed {
        /// Share id.
        share: String,
        /// Session id.
        session: String,
        /// `kicked`, `signed_out` or `share_stopped`.
        reason: String,
    },
    /// A transfer began.
    TransferStarted {
        /// Share id.
        share: String,
        /// The transfer.
        transfer: TransferInfo,
    },
    /// A transfer made progress (about 4 per second per transfer).
    TransferProgress {
        /// Share id.
        share: String,
        /// Receiver session.
        session: String,
        /// Transfer id.
        #[ts(type = "number")]
        transfer: u64,
        /// Bytes sent so far.
        #[ts(type = "number")]
        sent: u64,
        /// Bytes that will be sent, if known.
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "number")]
        total: Option<u64>,
        /// Smoothed speed in bytes per second.
        #[ts(type = "number")]
        rate_bps: u64,
    },
    /// A transfer ended.
    TransferFinished {
        /// Share id.
        share: String,
        /// Receiver session.
        session: String,
        /// Transfer id.
        #[ts(type = "number")]
        transfer: u64,
        /// `completed`, `client_aborted`, `cancelled` or `error`.
        outcome: String,
        /// Bytes sent.
        #[ts(type = "number")]
        sent: u64,
        /// Wall time in milliseconds.
        #[ts(type = "number")]
        duration_ms: u64,
    },
    /// A non-fatal problem worth showing.
    Warning {
        /// Share id.
        share: String,
        /// The affected receiver, if any.
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        session: Option<String>,
        /// Human-readable text.
        message: String,
    },
    /// Combined speed of every active transfer, once per second.
    AggregateRate {
        /// Bytes per second.
        #[ts(type = "number")]
        bps: u64,
    },
    /// Events were dropped (slow consumer): re-read everything.
    Resync,
}

/// What to share and how.
#[derive(Debug, Clone, Default)]
pub struct CreateShareRequest {
    /// Files and folders to share.
    pub paths: Vec<PathBuf>,
    /// Require this password.
    pub password: Option<Redacted<String>>,
    /// Stop after this long.
    pub expires_in: Option<Duration>,
    /// Stop after this many completed downloads.
    pub max_downloads: Option<u32>,
    /// Name shown to the sender.
    pub label: Option<String>,
}

/// A freshly created share. `url` carries the secret token.
#[derive(Debug, Clone)]
pub struct ShareCreated {
    /// Public share id.
    pub id: crate::share::ShareId,
    /// Full link including `#k=`.
    pub url: Redacted<String>,
    /// QR code of the link as an SVG document.
    pub qr_svg: String,
    /// What is shared.
    pub roots: Vec<RootSummary>,
    /// Expiry, milliseconds since the Unix epoch.
    pub expires_at: Option<i64>,
    /// Short certificate fingerprint when the share is served over HTTPS.
    pub tls_fingerprint: Option<String>,
}

/// Changes to a running share. `None` leaves a setting alone; `Some(None)`
/// removes it.
#[derive(Debug, Clone, Default)]
#[allow(clippy::option_option)] // the double option is the point: unchanged vs removed
pub struct ShareSettingsPatch {
    /// New password, or `Some(None)` to remove it. Applies to new sessions.
    pub password: Option<Option<Redacted<String>>>,
    /// New expiry counted from now, or `Some(None)` for "never".
    pub expires_in: Option<Option<Duration>>,
    /// New download limit, or `Some(None)` for "unlimited".
    pub max_downloads: Option<Option<u32>>,
    /// Also end every current receiver session (they must sign in again).
    pub sign_out_receivers: bool,
}

/// Why an admin call failed.
#[derive(Debug, thiserror::Error)]
pub enum AdminError {
    /// Unknown share or session.
    #[error("not found")]
    NotFound,
    /// A path cannot be shared (missing, unreadable, special).
    #[error("{0}")]
    InvalidPath(String),
    /// A root is hidden or a symbolic link.
    #[error("{0}")]
    HiddenOrSymlinkRoot(String),
    /// A setting is out of range.
    #[error("{0}")]
    BadRequest(String),
    /// The request conflicts with the share's state.
    #[error("{0}")]
    Conflict(String),
    /// Something broke on this side.
    #[error("internal error: {0}")]
    Internal(String),
}

impl AdminError {
    /// HTTP status the admin API answers with.
    #[must_use]
    pub fn http_status(&self) -> u16 {
        match self {
            Self::NotFound => 404,
            Self::InvalidPath(_) | Self::HiddenOrSymlinkRoot(_) | Self::BadRequest(_) => 400,
            Self::Conflict(_) => 409,
            Self::Internal(_) => 500,
        }
    }

    /// Machine-readable error code.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotFound => "not_found",
            Self::InvalidPath(_) => "invalid_path",
            Self::HiddenOrSymlinkRoot(_) => "hidden_or_symlink_root",
            Self::BadRequest(_) => "bad_request",
            Self::Conflict(_) => "conflict",
            Self::Internal(_) => "internal",
        }
    }
}

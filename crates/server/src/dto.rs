//! Wire types shared with the web UI. TypeScript definitions are generated
//! into `web/src/shared/api/generated/` by `cargo xtask gen-types`.

use alchemydrop_core::vfs::{Entry, EntryKind};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Response of `GET /healthz`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct HealthResponse {
    /// Always `"ok"` when the server is running.
    pub status: String,
    /// Server version (`CARGO_PKG_VERSION`).
    pub version: String,
}

impl HealthResponse {
    /// Builds the response for the running binary.
    #[must_use]
    pub fn current() -> Self {
        Self {
            status: "ok".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
        }
    }
}

/// Body of `POST /api/s/:id/session`.
#[derive(Debug, Clone, Deserialize, Serialize, TS)]
#[ts(export)]
pub struct SessionRequest {
    /// The share token from the URL fragment (`#k=`).
    pub token: String,
    /// Share password, if one is required.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub password: Option<String>,
}

/// File or directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum EntryKindDto {
    /// Regular file.
    File,
    /// Directory.
    Dir,
}

impl From<EntryKind> for EntryKindDto {
    fn from(k: EntryKind) -> Self {
        match k {
            EntryKind::File => Self::File,
            EntryKind::Dir => Self::Dir,
        }
    }
}

/// A top-level shared item.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RootInfo {
    /// Name shown to receivers.
    pub alias: String,
    /// File or directory.
    pub kind: EntryKindDto,
}

/// Response of `GET /api/s/:id/info`.
///
/// Before a session exists only `host_name`, `version` and `password_required`
/// are present.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ShareInfo {
    /// Sender hostname.
    pub host_name: String,
    /// Server version.
    pub version: String,
    /// Whether opening a session needs a password.
    pub password_required: bool,
    /// Share id (session required).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub share_id: Option<String>,
    /// Top-level items (session required).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub roots: Option<Vec<RootInfo>>,
    /// Expiry, milliseconds since the Unix epoch (session required).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub expires_at: Option<i64>,
    /// True when served over HTTPS (session required).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tls: Option<bool>,
    /// Optional server capabilities (session required).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub features: Option<Features>,
}

/// Optional capabilities the UI feature-checks before showing controls.
#[allow(clippy::struct_excessive_bools)] // independent capability flags, mirrored 1:1 in TS
#[derive(Debug, Clone, Copy, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Features {
    /// `GET /zip` is available (M3).
    pub zip: bool,
    /// Live transfer progress events are available (M3).
    pub progress: bool,
    /// `GET /search` is available.
    pub search: bool,
    /// `GET /preview` is available.
    pub preview: bool,
    /// `GET /hash` is available.
    pub hash: bool,
}

/// Response of `GET /api/s/:id/search`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SearchResponse {
    /// The query as received.
    pub query: String,
    /// Ranked matches (directory entries carry recursive size/file count when known).
    pub results: Vec<EntryDto>,
    /// More matches exist, or the live-walk time budget ran out.
    pub truncated: bool,
    /// State of the background index.
    #[ts(type = "\"building\" | \"ready\" | \"partial\"")]
    pub index_state: String,
}

/// One file or directory.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct EntryDto {
    /// File or directory name.
    pub name: String,
    /// Virtual path, e.g. `Photos/2024/a.jpg`.
    pub vpath: String,
    /// File or directory.
    pub kind: EntryKindDto,
    /// Size in bytes (files; directories: recursive total once indexed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub size: Option<u64>,
    /// Modification time, milliseconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub modified_ms: Option<i64>,
    /// MIME type (files).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mime: Option<String>,
    /// Number of files below a directory, recursively (when the index is ready).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub child_count: Option<u32>,
}

impl From<Entry> for EntryDto {
    fn from(e: Entry) -> Self {
        Self {
            name: e.name,
            vpath: e.vpath,
            kind: e.kind.into(),
            size: e.size,
            modified_ms: e.modified_ms,
            mime: e.mime,
            child_count: e.child_count,
        }
    }
}

/// Response of `GET /api/s/:id/list`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ListResponse {
    /// Directory that was listed (`""` is the virtual root).
    pub path: String,
    /// Entries of this page.
    pub entries: Vec<EntryDto>,
    /// Cursor for the next page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub next_cursor: Option<String>,
    /// Total number of entries in the directory.
    pub total: u32,
}

/// Machine-readable error detail.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ApiErrorDetail {
    /// `snake_case` code.
    pub code: String,
    /// Human-readable message.
    pub message: String,
}

/// JSON error envelope: `{"error":{"code":…,"message":…}}`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ApiErrorBody {
    /// Error detail.
    pub error: ApiErrorDetail,
}

/// Body of `POST /api/s/:id/zip`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ZipRequest {
    /// Virtual paths to include (1 to 10,000). `""` selects the whole share.
    pub paths: Vec<String>,
    /// Archive file name (default: the single folder's name, or a timestamped name).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<String>,
}

/// Response of `POST /api/s/:id/zip`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ZipResponse {
    /// Id to pass to `GET /api/s/:id/zip/:zip_id`.
    pub zip_id: String,
    /// Exact size of the archive in bytes.
    #[ts(type = "number")]
    pub size: u64,
    /// Number of entries (files and folders).
    pub entries: u32,
    /// Entries that could not be read while planning.
    pub skipped: u32,
    /// File name the browser will save the archive as.
    pub name: String,
}

/// Response of `GET /api/s/:id/hash`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct HashResponse {
    /// Lower-case hex SHA-256 (present with `200`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub sha256: Option<String>,
    /// `"computing"` (present with `202`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub state: Option<String>,
    /// Fraction hashed so far, `0..=1` (present with `202`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub progress: Option<f64>,
}

/// One line of `GET /api/s/:id/manifest` (`application/x-ndjson`).
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ManifestLine {
    /// Virtual path.
    pub vpath: String,
    /// File or directory.
    pub kind: EntryKindDto,
    /// Size in bytes (files).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub size: Option<u64>,
    /// Modification time, milliseconds since the Unix epoch.
    #[ts(type = "number")]
    pub mtime_ms: i64,
    /// Strong `ETag` (files).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub etag: Option<String>,
    /// SHA-256 when it has already been computed (files).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub sha256: Option<String>,
}

/// SSE `transfer_started`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TransferStartedEvent {
    /// Transfer id.
    #[ts(type = "number")]
    pub transfer: u64,
    /// `"file"` or `"zip"`.
    #[ts(type = "\"file\" | \"zip\"")]
    pub kind: String,
    /// File or archive name.
    pub label: String,
    /// Bytes that will be sent, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub total: Option<u64>,
    /// First byte of a range request.
    #[ts(type = "number")]
    pub range_start: u64,
}

/// SSE `transfer_progress`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TransferProgressEvent {
    /// Transfer id.
    #[ts(type = "number")]
    pub transfer: u64,
    /// Bytes handed to the socket so far.
    #[ts(type = "number")]
    pub sent: u64,
    /// Bytes that will be sent, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub total: Option<u64>,
    /// Smoothed rate in bytes per second.
    #[ts(type = "number")]
    pub rate_bps: u64,
}

/// SSE `transfer_finished`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TransferFinishedEvent {
    /// Transfer id.
    #[ts(type = "number")]
    pub transfer: u64,
    /// How the transfer ended.
    #[ts(type = "\"completed\" | \"client_aborted\" | \"cancelled\" | \"error\"")]
    pub outcome: String,
    /// Bytes handed to the socket.
    #[ts(type = "number")]
    pub sent: u64,
    /// Wall time in milliseconds.
    #[ts(type = "number")]
    pub duration_ms: u64,
}

/// SSE `warning`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct WarningEvent {
    /// Human-readable message.
    pub message: String,
}

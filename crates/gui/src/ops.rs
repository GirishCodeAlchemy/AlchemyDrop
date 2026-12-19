//! The logic behind every Tauri command, as plain functions over
//! [`AdminService`] so it can be tested without a window.
//!
//! Every argument that comes from the webview is validated here, in Rust.

use alchemydrop_core::admin::{
    AccessLogEntry, AdminError, AdminService, ServerInfo, SessionId, ShareId, ShareStatus,
    ShareSummary, StopReason,
};
use alchemydrop_server::dto::{CreateShareBody, ShareCreatedDto, ShareSettingsPatchBody};
use serde::Serialize;
use std::path::{Component, Path};

/// Most paths one request may carry.
pub const MAX_PATHS: usize = 1000;
/// Longest accepted path, in bytes.
const MAX_PATH_BYTES: usize = 4096;
/// Longest accepted share label, in characters.
const MAX_LABEL_CHARS: usize = 200;
/// Longest accepted password, in bytes.
const MAX_PASSWORD_BYTES: usize = 1024;
/// Longest share lifetime a window may request (10 years).
const MAX_EXPIRY_SECS: u64 = 10 * 365 * 24 * 3600;
/// Longest text the window may put on the clipboard.
pub const MAX_COPY_BYTES: usize = 8 * 1024;
/// Default and maximum access-log page.
const DEFAULT_LOG_LIMIT: usize = 500;
const MAX_LOG_LIMIT: usize = 10_000;

/// A failed command, serialized as `{ code, message }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CmdError {
    /// Machine-readable, snake_case (`not_found`, `bad_request`, …).
    pub code: String,
    /// Text a person can read.
    pub message: String,
}

impl CmdError {
    /// A request the window should not have sent.
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self {
            code: "bad_request".to_string(),
            message: message.into(),
        }
    }

    /// Something on this side failed.
    pub fn internal(message: impl Into<String>) -> Self {
        Self {
            code: "internal".to_string(),
            message: message.into(),
        }
    }
}

impl From<AdminError> for CmdError {
    fn from(e: AdminError) -> Self {
        Self {
            code: e.code().to_string(),
            message: e.to_string(),
        }
    }
}

/// Result type of every command.
pub type CmdResult<T> = Result<T, CmdError>;

/// Checks a path that came from the webview or a drop: absolute, no NUL, no
/// `..`. Existence, hidden files and symlinks are checked by the core when the
/// share is created.
pub fn check_path_text(path: &str) -> CmdResult<()> {
    if path.is_empty() || path.len() > MAX_PATH_BYTES || path.contains('\0') {
        return Err(CmdError::bad_request("that path is not valid"));
    }
    let p = Path::new(path);
    if !p.is_absolute() {
        return Err(CmdError::bad_request(format!(
            "{path} is not an absolute path"
        )));
    }
    if p.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(CmdError::bad_request(format!(
            "{path} contains `..` and cannot be shared"
        )));
    }
    Ok(())
}

/// `admin_info`.
pub fn info(admin: &AdminService) -> ServerInfo {
    admin.server_info()
}

/// `admin_list_shares`.
pub fn list_shares(admin: &AdminService) -> Vec<ShareSummary> {
    admin.list_shares()
}

/// `admin_create_share`.
pub async fn create_share(
    admin: &AdminService,
    body: CreateShareBody,
) -> CmdResult<ShareCreatedDto> {
    if body.paths.is_empty() {
        return Err(CmdError::bad_request("choose at least one file or folder"));
    }
    if body.paths.len() > MAX_PATHS {
        return Err(CmdError::bad_request("too many items at once"));
    }
    for path in &body.paths {
        check_path_text(path)?;
    }
    if body
        .password
        .as_ref()
        .is_some_and(|p| p.len() > MAX_PASSWORD_BYTES)
    {
        return Err(CmdError::bad_request("the password is too long"));
    }
    if body
        .label
        .as_ref()
        .is_some_and(|l| l.chars().count() > MAX_LABEL_CHARS)
    {
        return Err(CmdError::bad_request("the name is too long"));
    }
    if body.expires_in_secs.is_some_and(|s| s > MAX_EXPIRY_SECS) {
        return Err(CmdError::bad_request("the expiry is too far away"));
    }
    let created = admin.create_share(body.into_request()).await?;
    Ok(ShareCreatedDto::from(created))
}

/// `admin_update_share`.
pub async fn update_share(
    admin: &AdminService,
    id: &str,
    patch: ShareSettingsPatchBody,
) -> CmdResult<ShareStatus> {
    Ok(admin
        .update_share(&ShareId::from_text(id), patch.into_patch())
        .await?)
}

/// `admin_stop_share`.
pub async fn stop_share(admin: &AdminService, id: &str) -> CmdResult<()> {
    Ok(admin
        .stop_share(&ShareId::from_text(id), StopReason::User)
        .await?)
}

/// `admin_kick`.
pub async fn kick(admin: &AdminService, session_id: &str) -> CmdResult<()> {
    Ok(admin.kick_session(&SessionId::new(session_id)).await?)
}

/// `admin_status`.
pub fn status(admin: &AdminService, id: &str) -> CmdResult<ShareStatus> {
    Ok(admin.share_status(&ShareId::from_text(id))?)
}

/// `admin_access_log`.
pub fn access_log(
    admin: &AdminService,
    id: &str,
    limit: Option<usize>,
) -> CmdResult<Vec<AccessLogEntry>> {
    let limit = limit.unwrap_or(DEFAULT_LOG_LIMIT).clamp(1, MAX_LOG_LIMIT);
    Ok(admin.access_log(&ShareId::from_text(id), limit)?)
}

/// `copy_text`: the text must be small; the window only copies share links.
pub fn check_copy_text(text: &str) -> CmdResult<()> {
    if text.len() > MAX_COPY_BYTES {
        return Err(CmdError::bad_request("that text is too long to copy"));
    }
    Ok(())
}

/// `open_receiver_url`: the address of a **running** share, exactly as the
/// server built it. Anything else (unknown id, ended share) is refused, so the
/// webview can never make the app open an arbitrary address.
pub fn receiver_url(admin: &AdminService, share_id: &str) -> CmdResult<String> {
    admin
        .list_shares()
        .into_iter()
        .find(|s| s.id == share_id)
        .map(|s| s.url.expose().to_string())
        .ok_or_else(|| CmdError::from(AdminError::NotFound))
}

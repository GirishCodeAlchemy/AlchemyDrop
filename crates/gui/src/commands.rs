//! The Tauri commands: thin wrappers over [`crate::ops`].
//!
//! Plugins (dialog, clipboard, opener) are used from here, in Rust. The
//! webview is never granted their permissions.

use crate::{
    ops::{self, CmdError, CmdResult},
    GuiState,
};
use alchemydrop_core::admin::{AccessLogEntry, ServerInfo, ShareStatus, ShareSummary};
use alchemydrop_server::dto::{CreateShareBody, ShareCreatedDto, ShareSettingsPatchBody};
use serde::Deserialize;
use tauri::{AppHandle, Manager, State, WebviewWindow};
use tauri_plugin_clipboard_manager::ClipboardExt;
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

/// Every command, in the order of `generate_handler!` and `build.rs`.
pub const NAMES: &[&str] = &[
    "admin_info",
    "admin_list_shares",
    "admin_create_share",
    "admin_update_share",
    "admin_stop_share",
    "admin_kick",
    "admin_status",
    "admin_access_log",
    "pick_paths",
    "copy_text",
    "open_receiver_url",
];

/// What the native picker should offer.
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum PickKind {
    /// One or more files.
    Files,
    /// One or more folders.
    Folders,
}

/// Facts about this sender.
#[tauri::command]
pub fn admin_info(state: State<'_, GuiState>) -> ServerInfo {
    ops::info(&state.admin)
}

/// Every running share.
#[tauri::command]
pub fn admin_list_shares(state: State<'_, GuiState>) -> Vec<ShareSummary> {
    ops::list_shares(&state.admin)
}

/// Creates a share from absolute paths.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn admin_create_share(
    state: State<'_, GuiState>,
    paths: Vec<String>,
    password: Option<String>,
    expires_in_secs: Option<u64>,
    max_downloads: Option<u32>,
    label: Option<String>,
) -> CmdResult<ShareCreatedDto> {
    ops::create_share(
        &state.admin,
        CreateShareBody {
            paths,
            password,
            expires_in_secs,
            max_downloads,
            label,
        },
    )
    .await
}

/// Changes password, expiry or download limit.
#[tauri::command]
pub async fn admin_update_share(
    state: State<'_, GuiState>,
    id: String,
    patch: ShareSettingsPatchBody,
) -> CmdResult<ShareStatus> {
    ops::update_share(&state.admin, &id, patch).await
}

/// Stops one share.
#[tauri::command]
pub async fn admin_stop_share(state: State<'_, GuiState>, id: String) -> CmdResult<()> {
    ops::stop_share(&state.admin, &id).await
}

/// Disconnects one receiver.
#[tauri::command]
pub async fn admin_kick(state: State<'_, GuiState>, session_id: String) -> CmdResult<()> {
    ops::kick(&state.admin, &session_id).await
}

/// A share with its receivers and transfers.
#[tauri::command]
pub fn admin_status(state: State<'_, GuiState>, id: String) -> CmdResult<ShareStatus> {
    ops::status(&state.admin, &id)
}

/// Newest access-log entries of a share.
#[tauri::command]
pub fn admin_access_log(
    state: State<'_, GuiState>,
    id: String,
    limit: Option<usize>,
) -> CmdResult<Vec<AccessLogEntry>> {
    ops::access_log(&state.admin, &id, limit)
}

/// Opens the native file or folder picker and returns the chosen absolute paths.
#[tauri::command]
pub async fn pick_paths(window: WebviewWindow, kind: PickKind) -> CmdResult<Vec<String>> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let dialog = window
        .app_handle()
        .dialog()
        .file()
        .set_parent(&window)
        .set_title(match kind {
            PickKind::Files => "Choose files to share",
            PickKind::Folders => "Choose folders to share",
        });
    match kind {
        PickKind::Files => dialog.pick_files(move |picked| {
            let _ = tx.send(picked);
        }),
        PickKind::Folders => dialog.pick_folders(move |picked| {
            let _ = tx.send(picked);
        }),
    }
    let picked = rx
        .await
        .map_err(|_| CmdError::internal("the file picker closed unexpectedly"))?
        .unwrap_or_default();
    let mut out = Vec::with_capacity(picked.len());
    for item in picked {
        let path = item
            .into_path()
            .map_err(|e| CmdError::internal(e.to_string()))?;
        match path.to_str() {
            Some(text) => out.push(text.to_string()),
            None => {
                return Err(CmdError::bad_request(
                    "that file name cannot be shared (it is not valid text)",
                ))
            }
        }
    }
    Ok(out)
}

/// Puts text (a share link) on the clipboard.
#[tauri::command]
pub fn copy_text(app: AppHandle, text: String) -> CmdResult<()> {
    ops::check_copy_text(&text)?;
    app.clipboard()
        .write_text(text)
        .map_err(|e| CmdError::internal(e.to_string()))
}

/// Opens a running share's link in the default browser (self-test). The
/// address is looked up by share id, never taken from the caller.
#[tauri::command]
pub fn open_receiver_url(
    app: AppHandle,
    state: State<'_, GuiState>,
    share_id: String,
) -> CmdResult<()> {
    let url = ops::receiver_url(&state.admin, &share_id)?;
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|e| CmdError::internal(e.to_string()))
}

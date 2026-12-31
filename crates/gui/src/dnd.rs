//! Files dropped onto the window.
//!
//! The window forwards the drag state to the page (for the "Drop to share"
//! overlay); the dropped paths never go through JavaScript. They are checked
//! one by one here with the same rules as `share <paths>`, and the usable ones
//! become one share.

use crate::ops::{check_path_text, CmdError, MAX_PATHS};
use alchemydrop_core::admin::{AdminService, CreateShareRequest};
use serde::Serialize;
use std::path::PathBuf;

/// Event: the drag state changed (`{ "state": "enter" | "over" | "leave" }`).
pub const DRAG_EVENT: &str = "desktop://drag";
/// Event: a drop was processed ([`DropReport`]).
pub const DROP_EVENT: &str = "desktop://drop-result";

/// One dropped path that cannot be shared.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PathProblem {
    /// File or folder name, for the toast.
    pub name: String,
    /// Error code (`hidden_or_symlink_root`, `invalid_path`, `bad_request`, …).
    pub code: String,
    /// What to tell the person.
    pub message: String,
}

/// Outcome of a drop.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct DropReport {
    /// Id of the share that was created, if any path was usable.
    pub created: Option<String>,
    /// Paths that were refused, with the reason.
    pub errors: Vec<PathProblem>,
}

fn display_name(path: &std::path::Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// Validates every dropped path and creates one share from the usable ones.
pub async fn handle_drop(admin: &AdminService, paths: Vec<PathBuf>) -> DropReport {
    let mut report = DropReport::default();
    if paths.is_empty() {
        return report;
    }
    if paths.len() > MAX_PATHS {
        report.errors.push(PathProblem {
            name: String::new(),
            code: "bad_request".to_string(),
            message: "too many items were dropped at once".to_string(),
        });
        return report;
    }
    let mut usable: Vec<PathBuf> = Vec::new();
    for path in paths {
        let name = display_name(&path);
        let text = path.to_string_lossy().into_owned();
        let problem = if let Err(e) = check_path_text(&text) {
            Some(e)
        } else {
            let admin = admin.clone();
            let checked = path.clone();
            match tokio::task::spawn_blocking(move || admin.check_path(&checked)).await {
                Ok(Ok(())) => None,
                Ok(Err(e)) => Some(CmdError::from(e)),
                Err(e) => Some(CmdError::internal(e.to_string())),
            }
        };
        match problem {
            None => usable.push(path),
            Some(e) => report.errors.push(PathProblem {
                name,
                code: e.code,
                message: e.message,
            }),
        }
    }
    if usable.is_empty() {
        return report;
    }
    match admin
        .create_share(CreateShareRequest {
            paths: usable,
            ..CreateShareRequest::default()
        })
        .await
    {
        Ok(created) => report.created = Some(created.id.to_string()),
        Err(e) => {
            let e = CmdError::from(e);
            report.errors.push(PathProblem {
                name: String::new(),
                code: e.code,
                message: e.message,
            });
        }
    }
    report
}

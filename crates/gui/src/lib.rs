//! Native AlchemyDrop window, built on Tauri v2 and linked into the CLI binary.
//!
//! This is a *library*: there is no bundled `.app`. `alchemydrop share --ui`
//! hands the **main thread** to [`run`] (macOS requires the event loop there)
//! while the tokio runtime serves requests on worker threads.
//!
//! The window is a front-end only: every command is a thin, validated wrapper
//! over [`AdminService`] (AGENTS.md §2.7). The webview has no filesystem,
//! shell or network access of its own; see `capabilities/main.json`.

#![forbid(unsafe_code)]

pub mod commands;
pub mod dnd;
pub mod events;
pub mod ops;
pub mod window;

use alchemydrop_core::admin::{AdminService, ShareId, StopReason};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use tauri::{
    image::Image, webview::NewWindowResponse, AppHandle, Emitter, Manager, PhysicalPosition,
    RunEvent, WebviewUrl, WebviewWindowBuilder, WindowEvent,
};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use tokio_util::sync::CancellationToken;

/// Label of the one window.
const MAIN_WINDOW: &str = "main";
/// Window icon (also used for the Dock on macOS).
const ICON_PNG: &[u8] = include_bytes!("../icons/icon.png");
/// Test hook: pretend no window can be created (exercises the fallback).
pub const NO_WINDOW_ENV: &str = "ALCHEMYDROP_NO_WINDOW";
/// The reason reported on Windows when the WebView2 runtime is missing (the
/// CLI prints it as is and continues with `--browser`).
pub const WEBVIEW2_MISSING: &str =
    "WebView2 runtime not found; install it from Microsoft or use --browser";

/// Why the window could not be shown or ran abnormally.
#[derive(Debug, thiserror::Error)]
pub enum GuiError {
    /// No webview is available (no display, missing WebKitGTK/WebView2, …).
    /// The caller falls back to the browser dashboard.
    #[error("{0}")]
    Unavailable(String),
    /// The event loop ended with a non-zero exit code.
    #[error("window event loop exited with code {0}")]
    ExitCode(i32),
}

/// Everything the window needs from the CLI.
pub struct GuiContext {
    /// The control API (the only thing the window talks to).
    pub admin: AdminService,
    /// The runtime that serves requests; Tauri's async commands run on it too.
    pub runtime: tokio::runtime::Handle,
    /// Cancelled to close the window; cancelled by the window when it closes.
    pub shutdown: CancellationToken,
    /// The share created at startup, if any.
    pub initial_share: Option<ShareId>,
}

/// State shared by commands and window handlers.
#[derive(Clone)]
pub struct GuiState {
    /// The control API.
    pub admin: AdminService,
    /// The shared runtime.
    pub runtime: tokio::runtime::Handle,
    /// Closing the window cancels this.
    pub shutdown: CancellationToken,
    /// A close is in progress (a confirmation may be open).
    closing: Arc<AtomicBool>,
}

/// Stops every share, then asks the program to end. This is what closing the
/// window does after the sender confirmed.
pub async fn shutdown_all(admin: &AdminService, shutdown: &CancellationToken) {
    admin.stop_all(StopReason::Shutdown).await;
    shutdown.cancel();
}

/// How many downloads are running across all shares.
#[must_use]
pub fn active_transfers(admin: &AdminService) -> u32 {
    admin.list_shares().iter().map(|s| s.active_transfers).sum()
}

/// Text of the "close with active transfers" confirmation.
#[must_use]
pub fn close_prompt(active: u32) -> String {
    if active == 1 {
        "1 download is still running. Stopping now cuts it off.".to_string()
    } else {
        format!("{active} downloads are still running. Stopping now cuts them off.")
    }
}

/// Opens the AlchemyDrop window and blocks until it is closed.
///
/// * Closing the window (after a confirmation if downloads are running) stops
///   every share and cancels `ctx.shutdown`.
/// * Cancelling `ctx.shutdown` (e.g. Ctrl+C in the launching terminal) stops
///   every share and closes the window.
///
/// Must be called on the **main thread**.
///
/// # Errors
/// [`GuiError::Unavailable`] if the webview cannot be created.
pub fn run(ctx: GuiContext) -> Result<(), GuiError> {
    preflight()?;

    // Let Tauri's async commands share our runtime. Must happen before the
    // Tauri app is built.
    tauri::async_runtime::set(ctx.runtime.clone());

    let state = GuiState {
        admin: ctx.admin,
        runtime: ctx.runtime,
        shutdown: ctx.shutdown,
        closing: Arc::new(AtomicBool::new(false)),
    };
    let initial_share = ctx.initial_share;

    let event_state = state.clone();
    let setup_state = state.clone();
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_opener::init())
        .manage(state.clone())
        .invoke_handler(tauri::generate_handler![
            commands::admin_info,
            commands::admin_list_shares,
            commands::admin_create_share,
            commands::admin_update_share,
            commands::admin_stop_share,
            commands::admin_kick,
            commands::admin_status,
            commands::admin_access_log,
            commands::pick_paths,
            commands::copy_text,
            commands::open_receiver_url,
        ])
        .on_window_event(move |win, event| on_window_event(&event_state, win, event))
        .setup(move |app| {
            setup(app, &setup_state, initial_share.as_ref())?;
            Ok(())
        })
        .build(tauri::generate_context!())
        .map_err(|e| GuiError::Unavailable(format!("could not create the window: {e}")))?;

    let exit_state = state.clone();
    let code = app.run_return(move |handle, event| match event {
        // Cmd+Q and friends: route through the same confirmation as the close button.
        RunEvent::ExitRequested {
            code: None, api, ..
        } => {
            api.prevent_exit();
            request_close(handle, &exit_state);
        }
        RunEvent::Exit => exit_state.shutdown.cancel(),
        _ => {}
    });
    state.shutdown.cancel();

    if code == 0 {
        Ok(())
    } else {
        Err(GuiError::ExitCode(code))
    }
}

fn setup(
    app: &mut tauri::App,
    state: &GuiState,
    initial_share: Option<&ShareId>,
) -> Result<(), Box<dyn std::error::Error>> {
    let host = state.admin.server_info().host;
    if let Some(id) = initial_share {
        tracing::debug!(share = %id, "window opened with a share");
    }

    // Saved size and position, if they still make sense on this setup.
    let monitors: Vec<window::MonitorRect> = app
        .available_monitors()
        .unwrap_or_default()
        .iter()
        .map(|m| window::MonitorRect {
            x: m.position().x,
            y: m.position().y,
            width: m.size().width,
            height: m.size().height,
        })
        .collect();
    let geometry = window::state_file()
        .and_then(|path| window::load(&path))
        .unwrap_or_default()
        .sanitized(&monitors);

    let mut builder =
        WebviewWindowBuilder::new(app, MAIN_WINDOW, WebviewUrl::App("index.html".into()))
            .title(format!("AlchemyDrop \u{2014} {host}"))
            .inner_size(geometry.width, geometry.height)
            .min_inner_size(window::MIN_SIZE.0, window::MIN_SIZE.1)
            // Shown after it is placed, so it never flashes at the wrong spot.
            .visible(false)
            // Never leave the bundled origin; never open another window.
            .on_navigation(|url| {
                let allowed = window::is_allowed_navigation(url);
                if !allowed {
                    tracing::warn!(scheme = url.scheme(), "blocked a navigation in the window");
                }
                allowed
            })
            .on_new_window(|_url, _features| NewWindowResponse::Deny);
    if let Ok(icon) = Image::from_bytes(ICON_PNG) {
        builder = builder.icon(icon)?;
    }
    let win = builder.build()?;
    match (geometry.x, geometry.y) {
        (Some(x), Some(y)) => win.set_position(PhysicalPosition::new(x, y))?,
        _ => win.center()?,
    }
    win.show()?;

    // Events for the page. Subscribed before the page loads, so none is missed.
    let sink = TauriSink(app.handle().clone());
    let rx = state.admin.subscribe();
    let stop = state.shutdown.clone();
    state.runtime.spawn(async move {
        events::forward(rx, &sink, events::ForwardConfig::standard(), stop).await;
    });

    // Ctrl+C / external shutdown: stop sharing, then close the window.
    let handle = app.handle().clone();
    let watcher = state.clone();
    state.runtime.spawn(async move {
        watcher.shutdown.cancelled().await;
        tracing::debug!("shutdown requested; closing window");
        watcher.admin.stop_all(StopReason::Shutdown).await;
        handle.exit(0);
    });
    Ok(())
}

/// Delivers events to every webview.
struct TauriSink(AppHandle);

impl events::EventSink for TauriSink {
    fn emit(&self, event: &str, payload: serde_json::Value) {
        if let Err(e) = self.0.emit(event, payload) {
            tracing::debug!(error = %e, event, "could not deliver an event to the window");
        }
    }
}

fn on_window_event(state: &GuiState, win: &tauri::Window, event: &WindowEvent) {
    match event {
        WindowEvent::CloseRequested { api, .. } => {
            api.prevent_close();
            remember_geometry(win.app_handle());
            request_close(win.app_handle(), state);
        }
        WindowEvent::DragDrop(drag) => on_drag(state, win.app_handle(), drag),
        _ => {}
    }
}

/// Window-level file drag and drop: the page only gets the hover state; the
/// dropped paths are validated and turned into a share here.
fn on_drag(state: &GuiState, app: &AppHandle, drag: &tauri::DragDropEvent) {
    use tauri::DragDropEvent;
    match drag {
        DragDropEvent::Enter { paths, .. } => {
            let _ = app.emit(
                dnd::DRAG_EVENT,
                serde_json::json!({ "state": "enter", "count": paths.len() }),
            );
        }
        DragDropEvent::Leave => {
            let _ = app.emit(dnd::DRAG_EVENT, serde_json::json!({ "state": "leave" }));
        }
        DragDropEvent::Drop { paths, .. } => {
            let _ = app.emit(dnd::DRAG_EVENT, serde_json::json!({ "state": "leave" }));
            let admin = state.admin.clone();
            let app = app.clone();
            let paths = paths.clone();
            state.runtime.spawn(async move {
                let report = dnd::handle_drop(&admin, paths).await;
                let _ = app.emit(dnd::DROP_EVENT, report);
            });
        }
        _ => {}
    }
}

/// Close button, Cmd+Q, window manager: ask first if downloads are running,
/// then stop everything.
fn request_close(app: &AppHandle, state: &GuiState) {
    if state.closing.swap(true, Ordering::SeqCst) {
        return; // already closing, or the confirmation is open
    }
    let active = active_transfers(&state.admin);
    if active == 0 {
        finish_close(app, state);
        return;
    }
    let confirm_state = state.clone();
    let confirm_app = app.clone();
    let mut dialog = app
        .dialog()
        .message(close_prompt(active))
        .title("Stop sharing and close?")
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom(
            "Stop sharing".to_string(),
            "Keep sharing".to_string(),
        ));
    if let Some(win) = app.get_webview_window(MAIN_WINDOW) {
        dialog = dialog.parent(&win);
    }
    dialog.show(move |stop| {
        if stop {
            finish_close(&confirm_app, &confirm_state);
        } else {
            confirm_state.closing.store(false, Ordering::SeqCst);
        }
    });
}

fn finish_close(app: &AppHandle, state: &GuiState) {
    remember_geometry(app);
    if let Some(win) = app.get_webview_window(MAIN_WINDOW) {
        let _ = win.hide(); // feels instant while the shares stop
    }
    let admin = state.admin.clone();
    let shutdown = state.shutdown.clone();
    state
        .runtime
        .spawn(async move { shutdown_all(&admin, &shutdown).await });
}

/// Saves size and position (not while maximized or minimized).
fn remember_geometry(app: &AppHandle) {
    let Some(win) = app.get_webview_window(MAIN_WINDOW) else {
        return;
    };
    if win.is_maximized().unwrap_or(false)
        || win.is_minimized().unwrap_or(false)
        || win.is_fullscreen().unwrap_or(false)
    {
        return;
    }
    let (Some(path), Ok(size), Ok(scale)) =
        (window::state_file(), win.inner_size(), win.scale_factor())
    else {
        return;
    };
    let size = size.to_logical::<f64>(scale);
    let position = win.outer_position().ok();
    let saved = window::SavedGeometry {
        width: size.width,
        height: size.height,
        x: position.map(|p| p.x),
        y: position.map(|p| p.y),
    };
    if let Err(e) = window::save(&path, &saved) {
        tracing::debug!(error = %e, "could not save the window size");
    }
}

/// Cheap checks that avoid a hard crash inside the windowing toolkit.
#[allow(clippy::unnecessary_wraps)]
fn preflight() -> Result<(), GuiError> {
    if std::env::var_os(NO_WINDOW_ENV).is_some_and(|v| !v.is_empty()) {
        return Err(GuiError::Unavailable(format!(
            "disabled by {NO_WINDOW_ENV}"
        )));
    }
    #[cfg(windows)]
    {
        // WebView2 ships with Windows 11 and current Windows 10; a machine
        // without it would fail inside the window toolkit instead.
        if alchemydrop_core::platform::webview2_version().is_none() {
            return Err(GuiError::Unavailable(WEBVIEW2_MISSING.to_string()));
        }
    }
    #[cfg(target_os = "linux")]
    {
        let has_display = std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
            || std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
        if !has_display {
            return Err(GuiError::Unavailable(
                "no display found (DISPLAY/WAYLAND_DISPLAY unset)".to_string(),
            ));
        }
    }
    Ok(())
}

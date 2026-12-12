//! Native AlchemyDrop window, built on Tauri v2 and linked into the CLI binary.
//!
//! This is a *library*: there is no bundled `.app`. `alchemydrop share --ui`
//! hands the **main thread** to [`run`] (macOS requires the event loop there)
//! while the tokio runtime serves requests on worker threads.

#![forbid(unsafe_code)]

use tauri::{RunEvent, WebviewUrl, WebviewWindowBuilder};
use tokio_util::sync::CancellationToken;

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

/// Opens the AlchemyDrop window and blocks until it is closed.
///
/// * Closing the window cancels `shutdown`.
/// * Cancelling `shutdown` (e.g. Ctrl+C in the launching terminal) closes the
///   window.
///
/// Must be called on the **main thread**.
///
/// # Errors
/// [`GuiError::Unavailable`] if the webview cannot be created.
pub fn run(handle: tokio::runtime::Handle, shutdown: CancellationToken) -> Result<(), GuiError> {
    preflight()?;

    // Let Tauri's async commands share our runtime. Must happen before the
    // Tauri app is built.
    tauri::async_runtime::set(handle.clone());

    let watcher_token = shutdown.clone();
    let app = tauri::Builder::default()
        .setup(move |app| {
            WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                .title("AlchemyDrop")
                .inner_size(1100.0, 720.0)
                .min_inner_size(760.0, 520.0)
                .build()?;

            // Ctrl+C / external shutdown closes the window.
            let app_handle = app.handle().clone();
            handle.spawn(async move {
                watcher_token.cancelled().await;
                tracing::debug!("shutdown requested; closing window");
                app_handle.exit(0);
            });
            Ok(())
        })
        .build(tauri::generate_context!())
        .map_err(|e| GuiError::Unavailable(format!("could not create the window: {e}")))?;

    let exit_token = shutdown.clone();
    let code = app.run_return(move |_app, event| {
        if matches!(event, RunEvent::ExitRequested { .. } | RunEvent::Exit) {
            exit_token.cancel();
        }
    });
    shutdown.cancel();

    if code == 0 {
        Ok(())
    } else {
        Err(GuiError::ExitCode(code))
    }
}

/// Cheap checks that avoid a hard crash inside the windowing toolkit.
#[allow(clippy::unnecessary_wraps)]
fn preflight() -> Result<(), GuiError> {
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

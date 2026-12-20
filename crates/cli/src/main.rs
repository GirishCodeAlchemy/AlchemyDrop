//! The `alchemydrop` command-line tool.
//!
//! `main` builds the tokio runtime **explicitly** (no `#[tokio::main]`) so that
//! `--ui` can hand the main thread to the native window while the runtime
//! serves requests on worker threads (required on macOS).

#![forbid(unsafe_code)]

mod cert;
mod cli;
mod config;
mod doctor;
mod duration;
mod error;
mod fmt;
mod get;
mod plain;
mod share;
mod term;
mod tui;
mod version;

use alchemydrop_core::redact::Redacted;
use clap::Parser;
use cli::{Cli, Command, LogFormat, ShareArgs};
use error::CliError;
use share::{Mode, StartParams};
use std::process::ExitCode;
use tokio_util::sync::CancellationToken;
use tracing_subscriber::EnvFilter;

fn main() -> ExitCode {
    let cli = Cli::parse();
    init_tracing(cli.verbose, cli.log_format);

    match run(cli.command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            // `Quiet` means the command already explained itself (e.g. `doctor`).
            if !matches!(e, CliError::Quiet(_)) {
                eprintln!("error: {e}");
            }
            e.exit_code()
        }
    }
}

fn init_tracing(verbose: u8, format: LogFormat) {
    let default = match verbose {
        0 => "warn",
        1 => "info",
        2 => "debug",
        _ => "trace",
    };
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default));
    let builder = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr);
    match format {
        LogFormat::Text => builder.init(),
        LogFormat::Json => builder.json().init(),
    }
}

fn build_runtime() -> Result<tokio::runtime::Runtime, CliError> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("alchemydrop-worker")
        .build()
        .map_err(|e| CliError::Runtime(anyhow::Error::new(e).context("building the tokio runtime")))
}

fn run(command: Command) -> Result<(), CliError> {
    // Best guess for every command that prints a QR code; `share --qr-ascii`
    // overrides it.
    term::set_qr_ascii(term::use_ascii_qr(false, cfg!(windows), &term::process_env));
    match command {
        Command::Share(args) => run_share(args),
        Command::Ui(mut net) => {
            config::apply_to_net(&mut net, &config::load()?.config);
            run_mode(
                StartParams {
                    paths: Vec::new(),
                    net,
                    with_admin: false,
                    password: None,
                    expires_in: None,
                    max_downloads: None,
                    access_log: None,
                    hash: false,
                },
                Mode::Ui,
                false,
            )
        }
        Command::Get(args) => {
            let runtime = build_runtime()?;
            get::execute(&runtime, args)
        }
        Command::Doctor(args) => {
            let runtime = build_runtime()?;
            doctor::execute(&runtime, &args)
        }
        Command::Cert { action } => cert::execute(&action),
        Command::Config { action } => config::execute(&action),
    }
}

fn run_share(args: ShareArgs) -> Result<(), CliError> {
    // Bad flags fail fast, before any networking.
    if args.max_downloads == Some(0) {
        return Err(CliError::Usage("--max-downloads must be at least 1".into()));
    }
    term::set_qr_ascii(term::use_ascii_qr(
        args.qr_ascii,
        cfg!(windows),
        &term::process_env,
    ));
    let loaded = config::load()?;
    let mut net = args.net;
    config::apply_to_net(&mut net, &loaded.config);
    let expires_in = match args.expire.as_deref() {
        Some(text) => {
            Some(duration::parse(text).map_err(|m| CliError::Usage(format!("--expire: {m}")))?)
        }
        None => config::default_expiry(&loaded.config)?,
    };
    let password = if args.password {
        Some(Redacted::new(prompt_password()?))
    } else {
        None
    };
    let mode = if args.ui {
        Mode::Ui
    } else if args.browser {
        Mode::Browser
    } else {
        Mode::Terminal
    };
    let params = StartParams {
        paths: args.paths,
        net,
        with_admin: mode == Mode::Browser,
        password,
        expires_in,
        max_downloads: args.max_downloads,
        access_log: args.access_log,
        hash: args.hash,
    };
    run_mode(params, mode, args.no_tui)
}

/// Reads the share password: prompted twice on a terminal (never echoed), or
/// one line from stdin when piped (for scripts).
fn prompt_password() -> Result<String, CliError> {
    use std::io::{BufRead, IsTerminal};
    let password = if std::io::stdin().is_terminal() {
        let first = rpassword::prompt_password("Password for this share: ")
            .map_err(|e| CliError::Runtime(anyhow::anyhow!("could not read the password: {e}")))?;
        let again = rpassword::prompt_password("Repeat password: ")
            .map_err(|e| CliError::Runtime(anyhow::anyhow!("could not read the password: {e}")))?;
        if first != again {
            return Err(CliError::Usage("the passwords do not match".into()));
        }
        first
    } else {
        let mut line = String::new();
        std::io::stdin()
            .lock()
            .read_line(&mut line)
            .map_err(|e| CliError::Runtime(anyhow::anyhow!("could not read the password: {e}")))?;
        line.trim_end_matches(['\r', '\n']).to_string()
    };
    if password.is_empty() {
        return Err(CliError::Usage("the password must not be empty".into()));
    }
    Ok(password)
}

fn run_mode(params: StartParams, mode: Mode, no_tui: bool) -> Result<(), CliError> {
    let runtime = build_runtime()?;
    let shutdown = CancellationToken::new();

    match mode {
        Mode::Terminal | Mode::Browser => {
            runtime.block_on(run_terminal(params, mode, no_tui, &shutdown))
        }
        Mode::Ui => run_ui(&runtime, params, no_tui, &shutdown),
    }
}

/// True when the terminal UI can be drawn: both ends are a terminal.
fn tui_available(no_tui: bool) -> bool {
    use std::io::IsTerminal;
    !no_tui && std::io::stdout().is_terminal() && std::io::stdin().is_terminal()
}

/// `share` / `share --browser`: terminal UI on a terminal, log lines otherwise.
async fn run_terminal(
    params: StartParams,
    mode: Mode,
    no_tui: bool,
    shutdown: &CancellationToken,
) -> Result<(), CliError> {
    let running = share::start(params, shutdown.clone()).await?;
    run_frontend(running, mode, no_tui, shutdown).await
}

/// Runs the terminal front-end (plus the dashboard in `Browser` mode) on an
/// already started share, then stops everything.
async fn run_frontend(
    running: share::Running,
    mode: Mode,
    no_tui: bool,
    shutdown: &CancellationToken,
) -> Result<(), CliError> {
    // Ctrl+C / SIGTERM outside raw mode (plain output) end the program.
    let signal_token = shutdown.clone();
    tokio::spawn(async move {
        share::wait_for_stop(&signal_token).await;
        signal_token.cancel();
    });

    let startup = if mode == Mode::Browser {
        running.dashboard().open().await.ok()
    } else {
        None
    };
    let result = if tui_available(no_tui) {
        tui::run(&running, shutdown, startup).await
    } else {
        plain::print_banner(running.admin(), running.share_id(), running.dashboard_url());
        if let Some(message) = startup {
            println!("{message}");
        }
        tokio::select! {
            () = shutdown.cancelled() => {}
            () = plain::run(running.admin().clone(), shutdown.clone()) => {}
        }
        Ok(())
    };
    shutdown.cancel();
    running.drain().await;
    result
}

/// `--ui`: the **main thread** belongs to the native window; the runtime keeps
/// serving on its worker threads. If no window can be created, the browser
/// dashboard (and the terminal) take over on the same running share.
#[cfg(feature = "gui")]
fn run_ui(
    runtime: &tokio::runtime::Runtime,
    params: StartParams,
    no_tui: bool,
    shutdown: &CancellationToken,
) -> Result<(), CliError> {
    let running = runtime.block_on(share::start(params, shutdown.clone()))?;

    // Ctrl+C / SIGTERM in the launching terminal closes the window.
    let signal_token = shutdown.clone();
    runtime.spawn(async move {
        share::wait_for_stop(&signal_token).await;
        signal_token.cancel();
    });

    let context = alchemydrop_gui::GuiContext {
        admin: running.admin().clone(),
        runtime: runtime.handle().clone(),
        shutdown: shutdown.clone(),
        initial_share: running.share_id().cloned(),
    };
    match alchemydrop_gui::run(context) {
        Ok(()) => {
            shutdown.cancel();
            runtime.block_on(running.drain());
            Ok(())
        }
        Err(alchemydrop_gui::GuiError::Unavailable(reason)) => {
            if reason == alchemydrop_gui::WEBVIEW2_MISSING {
                eprintln!("--ui unavailable: {reason}");
                eprintln!("continuing with the browser dashboard (--browser)");
            } else {
                eprintln!("--ui unavailable: {reason}; falling back to --browser");
            }
            runtime.block_on(run_frontend(running, Mode::Browser, no_tui, shutdown))
        }
        Err(e) => {
            shutdown.cancel();
            runtime.block_on(running.drain());
            Err(CliError::Runtime(anyhow::Error::new(e)))
        }
    }
}

/// Headless build: no window is available, so `--ui` behaves like `--browser`.
#[cfg(not(feature = "gui"))]
fn run_ui(
    runtime: &tokio::runtime::Runtime,
    params: StartParams,
    no_tui: bool,
    shutdown: &CancellationToken,
) -> Result<(), CliError> {
    eprintln!("--ui unavailable: this build has no GUI support; falling back to --browser");
    let params = StartParams {
        with_admin: true,
        ..params
    };
    runtime.block_on(run_terminal(params, Mode::Browser, no_tui, shutdown))
}

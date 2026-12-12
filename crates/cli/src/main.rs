//! The `alchemydrop` command-line tool.
//!
//! `main` builds the tokio runtime **explicitly** (no `#[tokio::main]`) so that
//! `--ui` can hand the main thread to the native window while the runtime
//! serves requests on worker threads (required on macOS).

mod cli;
mod duration;
mod error;
mod share;

use alchemydrop_core::redact::Redacted;
use clap::Parser;
use cli::{CertAction, Cli, Command, ConfigAction, LogFormat, NetArgs, ShareArgs};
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
            eprintln!("error: {e}");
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
    match command {
        Command::Share(args) => run_share(args),
        Command::Ui(net) => run_mode(Vec::new(), net, Mode::Ui, None, None),
        Command::Get(_) => Err(CliError::not_yet("`get`", "M6")),
        Command::Doctor => Err(CliError::not_yet("`doctor`", "M7")),
        Command::Cert { action } => Err(CliError::not_yet(
            match action {
                CertAction::Show => "`cert show`",
                CertAction::Rotate => "`cert rotate`",
            },
            "M6",
        )),
        Command::Config { action } => Err(CliError::not_yet(
            match action {
                ConfigAction::Get { .. } => "`config get`",
                ConfigAction::Set { .. } => "`config set`",
            },
            "M7",
        )),
    }
}

fn run_share(args: ShareArgs) -> Result<(), CliError> {
    // Flags that belong to later phases fail fast, before any networking.
    if args.tls {
        return Err(CliError::not_yet("`--tls`", "M6"));
    }
    if args.max_downloads.is_some() {
        return Err(CliError::not_yet("`--max-downloads`", "M4"));
    }
    if args.hash {
        return Err(CliError::not_yet("`--hash`", "M3"));
    }
    let expires_in = args
        .expire
        .as_deref()
        .map(|text| duration::parse(text).map_err(|m| CliError::Usage(format!("--expire: {m}"))))
        .transpose()?;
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
    run_mode(args.paths, args.net, mode, password, expires_in)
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

fn run_mode(
    paths: Vec<std::path::PathBuf>,
    net: NetArgs,
    mode: Mode,
    password: Option<Redacted<String>>,
    expires_in: Option<std::time::Duration>,
) -> Result<(), CliError> {
    let runtime = build_runtime()?;
    let shutdown = CancellationToken::new();
    let params = StartParams {
        paths,
        net,
        with_admin: mode == Mode::Browser,
        password,
        expires_in,
    };

    match mode {
        Mode::Terminal | Mode::Browser => runtime.block_on(async {
            let running = share::start(params, shutdown.clone()).await?;
            if mode == Mode::Browser {
                if let Some(url) = running.admin_url() {
                    share::open_in_browser(url);
                }
            }
            share::wait_for_stop(&shutdown).await;
            running.drain().await;
            Ok(())
        }),
        Mode::Ui => run_ui(&runtime, params, &shutdown),
    }
}

/// `--ui`: the **main thread** belongs to the native window; the runtime keeps
/// serving on its worker threads.
#[cfg(feature = "gui")]
fn run_ui(
    runtime: &tokio::runtime::Runtime,
    params: StartParams,
    shutdown: &CancellationToken,
) -> Result<(), CliError> {
    let mut running = runtime.block_on(share::start(params, shutdown.clone()))?;

    // Ctrl+C / SIGTERM in the launching terminal closes the window.
    let signal_token = shutdown.clone();
    runtime.spawn(async move {
        share::wait_for_stop(&signal_token).await;
        signal_token.cancel();
    });

    match alchemydrop_gui::run(runtime.handle().clone(), shutdown.clone()) {
        Ok(()) => {}
        Err(alchemydrop_gui::GuiError::Unavailable(reason)) => {
            eprintln!("--ui unavailable: {reason}; falling back to --browser");
            let url = runtime.block_on(running.ensure_admin())?;
            share::open_in_browser(&url);
            runtime.block_on(share::wait_for_stop(shutdown));
        }
        Err(e) => {
            runtime.block_on(running.drain());
            return Err(CliError::Runtime(anyhow::Error::new(e)));
        }
    }
    runtime.block_on(running.drain());
    Ok(())
}

/// Headless build: no window is available, so `--ui` behaves like `--browser`.
#[cfg(not(feature = "gui"))]
fn run_ui(
    runtime: &tokio::runtime::Runtime,
    params: StartParams,
    shutdown: &CancellationToken,
) -> Result<(), CliError> {
    eprintln!("--ui unavailable: this build has no GUI support; falling back to --browser");
    let params = StartParams {
        with_admin: true,
        ..params
    };
    runtime.block_on(async {
        let running = share::start(params, shutdown.clone()).await?;
        if let Some(url) = running.admin_url() {
            share::open_in_browser(url);
        }
        share::wait_for_stop(shutdown).await;
        running.drain().await;
        Ok(())
    })
}

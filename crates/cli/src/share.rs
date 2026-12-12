//! The `share` / `ui` flow: bind listeners, print the banner, serve until told
//! to stop, then drain gracefully.

use crate::{cli::NetArgs, error::CliError};
use alchemydrop_core::net::{self, LanInterface};
use alchemydrop_server::{
    listen::{self, PortRequest, DEFAULT_ADMIN_PORT, DEFAULT_LAN_PORT},
    router,
};
use anyhow::Context;
use std::{
    io,
    net::{IpAddr, SocketAddr},
    path::PathBuf,
    time::Duration,
};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

/// How long to wait for in-flight connections to finish on shutdown.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(5);

/// Placeholder share id until real shares arrive in M1.
const DEMO_SHARE_ID: &str = "demo";

/// How the sender is presented.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Terminal only.
    Terminal,
    /// Terminal + loopback dashboard opened in the browser.
    Browser,
    /// Native window.
    Ui,
}

/// What `start` needs to know.
#[derive(Debug, Clone)]
pub struct StartParams {
    /// Paths to share (validated, may be empty for `ui`).
    pub paths: Vec<PathBuf>,
    /// Network options.
    pub net: NetArgs,
    /// Whether to start the loopback admin listener now.
    pub with_admin: bool,
}

/// Live servers and their tasks.
pub struct Running {
    shutdown: CancellationToken,
    tasks: Vec<JoinHandle<io::Result<()>>>,
    admin_url: Option<String>,
    admin_port: Option<PortRequest>,
}

impl Running {
    /// URL of the admin dashboard, if the admin listener is running.
    pub fn admin_url(&self) -> Option<&str> {
        self.admin_url.as_deref()
    }

    /// Starts the admin listener if it is not running yet (used by the
    /// `--ui` → browser fallback).
    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    pub async fn ensure_admin(&mut self) -> Result<String, CliError> {
        if let Some(url) = &self.admin_url {
            return Ok(url.clone());
        }
        let port = self
            .admin_port
            .unwrap_or(PortRequest::Preferred(DEFAULT_ADMIN_PORT));
        let (url, task) = spawn_admin(port, self.shutdown.clone()).await?;
        self.tasks.push(task);
        self.admin_url = Some(url.clone());
        Ok(url)
    }

    /// Cancels everything and waits (bounded) for the servers to stop.
    pub async fn drain(self) {
        self.shutdown.cancel();
        let wait = async {
            for task in self.tasks {
                match task.await {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => tracing::warn!(error = %e, "server task ended with an error"),
                    Err(e) => tracing::warn!(error = %e, "server task panicked"),
                }
            }
        };
        if tokio::time::timeout(DRAIN_TIMEOUT, wait).await.is_err() {
            tracing::warn!("timed out waiting for connections to close; exiting anyway");
        }
    }
}

/// Validates paths, selects the interface, binds listeners, prints the banner
/// and starts serving.
pub async fn start(params: StartParams, shutdown: CancellationToken) -> Result<Running, CliError> {
    for path in &params.paths {
        if !path.exists() {
            return Err(CliError::Runtime(anyhow::anyhow!(
                "path does not exist: {}",
                path.display()
            )));
        }
    }

    let (ip, iface_label) = resolve_bind(&params.net)?;
    let lan_port = params.net.port.map_or(
        PortRequest::Preferred(DEFAULT_LAN_PORT),
        PortRequest::Explicit,
    );
    let listener = listen::bind_lan(ip, lan_port).await?;
    let lan_addr = listener
        .local_addr()
        .context("reading the bound LAN address")?;

    let mut tasks = vec![tokio::spawn(listen::serve(
        listener,
        router::receiver_router(),
        shutdown.clone(),
    ))];

    let admin_port = params.net.admin_port.map_or(
        PortRequest::Preferred(DEFAULT_ADMIN_PORT),
        PortRequest::Explicit,
    );
    let mut admin_url = None;
    if params.with_admin {
        let (url, task) = spawn_admin(admin_port, shutdown.clone()).await?;
        tasks.push(task);
        admin_url = Some(url);
    }

    print_banner(&params, &iface_label, lan_addr, admin_url.as_deref());

    Ok(Running {
        shutdown,
        tasks,
        admin_url,
        admin_port: Some(admin_port),
    })
}

async fn spawn_admin(
    port: PortRequest,
    shutdown: CancellationToken,
) -> Result<(String, JoinHandle<io::Result<()>>), CliError> {
    let listener = listen::bind_admin(port).await?;
    let addr = listener
        .local_addr()
        .context("reading the bound admin address")?;
    let url = format!("http://{addr}/admin");
    let task = tokio::spawn(listen::serve(listener, router::admin_router(), shutdown));
    Ok((url, task))
}

/// Picks the address to bind and a human label for it.
fn resolve_bind(net_args: &NetArgs) -> Result<(IpAddr, String), CliError> {
    if let Some(ip) = net_args.bind {
        if ip.is_unspecified() {
            tracing::warn!("binding to {ip} exposes the share on every network interface");
        }
        return Ok((ip, "explicit --bind".to_string()));
    }
    let selection = net::select_interface(net_args.iface.as_deref())?;
    let LanInterface {
        name,
        ip,
        is_vpn_like,
        ..
    } = &selection.chosen;
    if *is_vpn_like {
        tracing::warn!(
            interface = %name,
            "the selected interface looks like a VPN; traffic may not reach other LAN devices"
        );
    }
    if selection.candidates.len() > 1 {
        tracing::info!(
            count = selection.candidates.len(),
            "multiple LAN interfaces found; use --iface to choose another"
        );
    }
    Ok((*ip, name.clone()))
}

fn print_banner(params: &StartParams, iface: &str, lan: SocketAddr, admin_url: Option<&str>) {
    println!("AlchemyDrop · skeleton build (sharing arrives in M1)");
    println!("  Items:     {}", params.paths.len());
    println!("  Interface: {iface} ({})", lan.ip());
    println!("  URL:       http://{lan}/s/{DEMO_SHARE_ID}");
    if let Some(url) = admin_url {
        println!("  Dashboard: {url}   (this computer only)");
    }
    println!("  Mode:      HTTP (unencrypted on the LAN)");
    println!("Press Ctrl+C to stop.");
}

/// Resolves when Ctrl+C / SIGTERM arrives or `shutdown` is cancelled.
pub async fn wait_for_stop(shutdown: &CancellationToken) {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                    () = shutdown.cancelled() => {}
                }
                return;
            }
            Err(e) => tracing::warn!(error = %e, "could not install SIGTERM handler"),
        }
    }
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        () = shutdown.cancelled() => {}
    }
}

/// Opens `url` in the default browser; prints it if that fails.
pub fn open_in_browser(url: &str) {
    if let Err(e) = webbrowser::open(url) {
        tracing::warn!(error = %e, "could not open a browser");
        println!("Open this address in your browser: {url}");
    }
}

//! The `share` / `ui` flow: bind listeners, print the banner, serve until told
//! to stop, then drain gracefully.

use crate::{cli::NetArgs, error::CliError};
use alchemydrop_core::{
    context::{self, ReceiverConfig, ReceiverContext},
    net::{self, LanInterface},
    redact::Redacted,
    share::{ShareError, ShareOptions},
    transfer::StreamConfig,
};
use alchemydrop_server::{
    listen::{self, PortRequest, DEFAULT_ADMIN_PORT, DEFAULT_LAN_PORT},
    router,
};
use anyhow::Context;
use std::{
    io::{self, IsTerminal},
    net::{IpAddr, SocketAddr},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

/// How long to wait for in-flight connections to finish on shutdown.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(5);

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
    /// Optional share password.
    pub password: Option<Redacted<String>>,
    /// Optional share lifetime.
    pub expires_in: Option<Duration>,
}

/// Live servers and their tasks.
pub struct Running {
    shutdown: CancellationToken,
    tasks: Vec<JoinHandle<io::Result<()>>>,
    admin_url: Option<String>,
    admin_port: Option<PortRequest>,
    ctx: Arc<ReceiverContext>,
    share_url: Option<String>,
}

impl Running {
    /// The receiver-side state (shares, sessions).
    #[allow(dead_code)] // consumed by the admin front-ends from M4 on
    pub fn context(&self) -> &Arc<ReceiverContext> {
        &self.ctx
    }

    /// The full share URL including the secret fragment. Never log it.
    #[allow(dead_code)] // consumed by the admin front-ends from M4 on
    pub fn share_url(&self) -> Option<&str> {
        self.share_url.as_deref()
    }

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

    let ctx = ReceiverContext::new(ReceiverConfig {
        host_name: context::host_name(),
        tls: false,
        allowed_hosts: context::allowed_hosts(
            lan_addr.port(),
            &context::host_name(),
            &local_ips(lan_addr.ip()),
        ),
        login_per_minute: params.net.login_rate,
        heartbeat: context::DEFAULT_HEARTBEAT,
        max_transfers: context::DEFAULT_MAX_TRANSFERS,
        stream: StreamConfig::from_env(),
    });

    let share_url = if params.paths.is_empty() {
        None
    } else {
        let paths = params.paths.clone();
        let opts = ShareOptions {
            password: params.password.clone(),
            expires_in: params.expires_in,
            max_downloads: None,
            index_cap: None,
        };
        let registry_ctx = Arc::clone(&ctx);
        // Path checks, canonicalisation and password hashing are blocking work.
        let created =
            tokio::task::spawn_blocking(move || registry_ctx.registry.create(&paths, opts))
                .await
                .map_err(|e| CliError::Runtime(anyhow::anyhow!("share creation panicked: {e}")))?;
        let (share, token) = created.map_err(share_error)?;
        let shown = display_addr(lan_addr);
        Some(format!(
            "http://{shown}/s/{}#k={}",
            share.id.as_str(),
            token.expose()
        ))
    };

    let mut tasks = vec![tokio::spawn(listen::serve(
        listener,
        router::receiver_router(Arc::clone(&ctx)),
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

    print_banner(
        &params,
        &iface_label,
        lan_addr,
        share_url.as_deref(),
        admin_url.as_deref(),
    );

    Ok(Running {
        shutdown,
        tasks,
        admin_url,
        admin_port: Some(admin_port),
        ctx,
        share_url,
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

/// Maps share-creation failures onto CLI errors (all runtime errors, exit 1).
fn share_error(e: ShareError) -> CliError {
    CliError::Runtime(anyhow::Error::new(e))
}

/// Addresses the Host-header allow-list should cover: the bound IP plus every
/// private interface address.
fn local_ips(bound: IpAddr) -> Vec<IpAddr> {
    let mut ips = vec![bound];
    if let Ok(addrs) = net::list_addrs() {
        ips.extend(
            addrs
                .into_iter()
                .map(|a| a.ip)
                .filter(|ip| net::is_private_lan(*ip)),
        );
    }
    ips.sort();
    ips.dedup();
    ips
}

/// A socket address safe to print in a URL (`0.0.0.0` → the default-route IP).
fn display_addr(addr: SocketAddr) -> SocketAddr {
    if addr.ip().is_unspecified() {
        if let Some(ip) = net::default_route_ip() {
            return SocketAddr::new(ip, addr.port());
        }
    }
    addr
}

fn print_banner(
    params: &StartParams,
    iface: &str,
    lan: SocketAddr,
    share_url: Option<&str>,
    admin_url: Option<&str>,
) {
    println!("AlchemyDrop");
    println!("  Items:     {}", params.paths.len());
    println!("  Interface: {iface} ({})", lan.ip());
    if let Some(url) = share_url {
        println!("  URL:       {url}");
        if let Some(d) = params.expires_in {
            println!("  Expires:   in {}", humanize(d));
        }
        println!(
            "  Password:  {}",
            if params.password.is_some() {
                "required"
            } else {
                "none (the link is the secret)"
            }
        );
    }
    if let Some(url) = admin_url {
        println!("  Dashboard: {url}   (this computer only)");
    }
    println!("  Mode:      HTTP (unencrypted on the LAN)");
    if let Some(url) = share_url {
        if io::stdout().is_terminal() {
            print_qr(url);
        }
    }
    println!("Press Ctrl+C to stop.");
}

fn humanize(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0..=119 => format!("{s}s"),
        120..=7199 => format!("{} min", s / 60),
        7200..=172_799 => format!("{} h", s / 3600),
        _ => format!("{} days", s / 86_400),
    }
}

fn print_qr(url: &str) {
    use qrcode::{render::unicode, EcLevel, QrCode};
    match QrCode::with_error_correction_level(url.as_bytes(), EcLevel::L) {
        Ok(code) => {
            let art = code.render::<unicode::Dense1x2>().quiet_zone(true).build();
            println!("{art}");
        }
        Err(e) => tracing::debug!(error = %e, "could not render a QR code"),
    }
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

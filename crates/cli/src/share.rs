//! The `share` / `ui` flow: bind listeners, create the share through
//! [`AdminService`], and hand the service to a front-end (terminal UI, plain
//! logs, browser dashboard or native window).
//!
//! This module is the *wiring* of the sender: it owns sockets and the
//! receiver context. Front-ends (`tui`, `plain`, the dashboard, the window)
//! only ever see the [`AdminService`] it builds (AGENTS.md §2.7).

use crate::{cli::NetArgs, error::CliError};
use alchemydrop_core::{
    admin::{
        AdminError, AdminService, CreateShareRequest, ServerInfo, ServerMode, ShareId, StopReason,
    },
    auth::AdminAuth,
    context::{self, ReceiverConfig, ReceiverContext},
    net::{self, LanInterface},
    redact::Redacted,
    transfer::StreamConfig,
};
use alchemydrop_server::{
    admin_api::AdminConfig,
    listen::{self, PortRequest, DEFAULT_ADMIN_PORT, DEFAULT_LAN_PORT},
    router,
};
use anyhow::Context;
use std::{
    io,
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
    /// Optional download limit.
    pub max_downloads: Option<u32>,
    /// Append every access-log entry to this file (JSONL, `0600`).
    pub access_log: Option<PathBuf>,
    /// Pre-compute SHA-256 for every file in the background (`--hash`).
    pub hash: bool,
}

/// A started dashboard listener.
#[derive(Clone)]
struct DashboardServer {
    /// `http://127.0.0.1:<port>/admin`, without any secret.
    url: String,
    /// The same address with the admin token in the fragment.
    login_url: Redacted<String>,
}

/// The loopback dashboard: its listener starts on demand (`--browser`, or the
/// terminal UI's `b` key) and stops with the program.
pub struct Dashboard {
    admin: AdminService,
    port: PortRequest,
    auth: Arc<AdminAuth>,
    token: Redacted<String>,
    shutdown: CancellationToken,
    state: tokio::sync::Mutex<Option<DashboardServer>>,
    tasks: std::sync::Mutex<Vec<JoinHandle<io::Result<()>>>>,
}

impl Dashboard {
    /// Starts the listener unless it is running.
    async fn ensure(&self) -> Result<DashboardServer, CliError> {
        let mut state = self.state.lock().await;
        if let Some(server) = &*state {
            return Ok(server.clone());
        }
        let listener = listen::bind_admin(self.port).await?;
        let addr = listener
            .local_addr()
            .context("reading the bound admin address")?;
        let url = format!("http://{addr}/admin");
        let login_url = Redacted::new(format!("{url}#t={}", self.token.expose()));
        let app = router::admin_router(
            self.admin.clone(),
            AdminConfig {
                port: addr.port(),
                auth: Arc::clone(&self.auth),
                home: None,
                shutdown: self.shutdown.clone(),
            },
        );
        self.tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(tokio::spawn(listen::serve(
                listener,
                app,
                self.shutdown.clone(),
            )));
        let server = DashboardServer { url, login_url };
        *state = Some(server.clone());
        Ok(server)
    }

    /// Starts the listener if needed and returns its address (no secret).
    pub async fn url(&self) -> Result<String, CliError> {
        Ok(self.ensure().await?.url)
    }

    /// Starts the listener if needed and opens the dashboard in the browser.
    /// Returns a short message for the terminal UI's status line.
    pub async fn open(&self) -> Result<String, String> {
        let server = self.ensure().await.map_err(|e| e.to_string())?;
        if open_in_browser(server.login_url.expose()) {
            Ok(format!("Opened the dashboard: {}", server.url))
        } else {
            // Without a browser the full address (with the access key) is the only way in.
            Ok(format!(
                "Open this address in your browser: {}",
                server.login_url.expose()
            ))
        }
    }

    fn take_tasks(&self) -> Vec<JoinHandle<io::Result<()>>> {
        std::mem::take(
            &mut *self
                .tasks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }
}

/// Live servers and their tasks.
pub struct Running {
    shutdown: CancellationToken,
    tasks: Vec<JoinHandle<io::Result<()>>>,
    admin: AdminService,
    dashboard: Arc<Dashboard>,
    dashboard_url: Option<String>,
    share_id: Option<ShareId>,
}

impl Running {
    /// The control API every front-end uses.
    pub fn admin(&self) -> &AdminService {
        &self.admin
    }

    /// The share created at startup, if any.
    pub fn share_id(&self) -> Option<&ShareId> {
        self.share_id.as_ref()
    }

    /// URL of the dashboard (no secret in it) if it was started with the share.
    pub fn dashboard_url(&self) -> Option<&str> {
        self.dashboard_url.as_deref()
    }

    /// The dashboard, which can also be started later.
    pub fn dashboard(&self) -> Arc<Dashboard> {
        Arc::clone(&self.dashboard)
    }

    /// Stops sharing, cancels everything and waits (bounded) for the servers.
    pub async fn drain(mut self) {
        self.admin.stop_all(StopReason::Shutdown).await;
        self.admin.close();
        self.shutdown.cancel();
        self.tasks.extend(self.dashboard.take_tasks());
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

/// Validates paths, selects the interface, binds listeners, creates the share
/// and starts serving. Prints nothing: the front-end decides what to show.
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

    let host = context::host_name();
    let shown = display_addr(lan_addr);
    let tls = if params.net.tls {
        Some(load_tls(shown.ip(), &host)?)
    } else {
        None
    };
    let ctx = ReceiverContext::new(ReceiverConfig {
        host_name: host.clone(),
        tls: tls.is_some(),
        tls_fingerprint: tls.as_ref().map(|t| t.short.clone()),
        allowed_hosts: context::allowed_hosts(lan_addr.port(), &host, &local_ips(lan_addr.ip())),
        login_per_minute: params.net.login_rate,
        heartbeat: context::DEFAULT_HEARTBEAT,
        max_transfers: context::DEFAULT_MAX_TRANSFERS,
        stream: StreamConfig::from_env(),
    });
    let admin = AdminService::new(
        Arc::clone(&ctx),
        server_info(host, iface_label, shown, tls.as_ref()),
    );
    if let Some(path) = &params.access_log {
        admin
            .enable_access_log_file(path)
            .with_context(|| format!("opening the access log {}", path.display()))?;
    }

    let share_id = if params.paths.is_empty() {
        None
    } else {
        let created = admin
            .create_share(CreateShareRequest {
                paths: params.paths.clone(),
                password: params.password.clone(),
                expires_in: params.expires_in,
                max_downloads: params.max_downloads,
                label: None,
            })
            .await
            .map_err(admin_error)?;
        if params.hash {
            admin.precompute_hashes(&created.id).map_err(admin_error)?;
        }
        Some(created.id)
    };

    let lan_task = spawn_lan(listener, Arc::clone(&ctx), shutdown.clone(), tls)?;
    let tasks = vec![lan_task];

    let admin_port = params.net.admin_port.map_or(
        PortRequest::Preferred(DEFAULT_ADMIN_PORT),
        PortRequest::Explicit,
    );
    let (admin_auth, admin_token) = AdminAuth::generate();
    let dashboard = Arc::new(Dashboard {
        admin: admin.clone(),
        port: admin_port,
        auth: Arc::new(admin_auth),
        token: admin_token,
        shutdown: shutdown.clone(),
        state: tokio::sync::Mutex::new(None),
        tasks: std::sync::Mutex::new(Vec::new()),
    });
    let dashboard_url = if params.with_admin {
        Some(dashboard.ensure().await?.url)
    } else {
        None
    };
    Ok(Running {
        shutdown,
        tasks,
        admin,
        dashboard,
        dashboard_url,
        share_id,
    })
}

#[allow(clippy::unnecessary_wraps)] // fails in a build without the `tls` feature
fn spawn_lan(
    listener: tokio::net::TcpListener,
    ctx: Arc<ReceiverContext>,
    shutdown: CancellationToken,
    tls: Option<TlsSetup>,
) -> Result<tokio::task::JoinHandle<io::Result<()>>, CliError> {
    let app = router::receiver_router(ctx);
    Ok(match tls {
        #[cfg(feature = "tls")]
        Some(tls) => tokio::spawn(listen::serve_tls(
            listener,
            app,
            shutdown,
            listen::SocketTuning::from_env(),
            listen::TlsServe::new(tls.config),
        )),
        // `load_tls` already refused this in a build without TLS support.
        #[cfg(not(feature = "tls"))]
        Some(_) => return Err(no_tls_support()),
        None => tokio::spawn(listen::serve(listener, app, shutdown)),
    })
}

fn server_info(
    host: String,
    iface: String,
    shown: SocketAddr,
    tls: Option<&TlsSetup>,
) -> ServerInfo {
    ServerInfo {
        host,
        iface,
        ip: shown.ip().to_string(),
        port: shown.port(),
        mode: if tls.is_some() {
            ServerMode::Https
        } else {
            ServerMode::Http
        },
        tls_fingerprint: tls.map(|t| t.short.clone()),
        tls_fingerprint_full: tls.map(|t| t.full.clone()),
        tls_pin: tls.map(|t| t.pin.clone()),
        version: env!("CARGO_PKG_VERSION").to_string(),
    }
}

/// The device identity prepared for a `--tls` share.
struct TlsSetup {
    #[cfg(feature = "tls")]
    config: Arc<alchemydrop_server::rustls::ServerConfig>,
    /// `XXXX-XXXX-XXXX-XXXX`.
    short: String,
    /// Colon-separated SHA-256.
    full: String,
    /// SPKI pin, base64url.
    pin: String,
}

#[cfg(feature = "tls")]
fn load_tls(shown: IpAddr, host: &str) -> Result<TlsSetup, CliError> {
    use alchemydrop_core::tls::{self, IdentityRequest, Store};
    let store = Store::default_location().map_err(|e| CliError::Runtime(e.into()))?;
    let lan_ips = local_ips(shown);
    let identity = store
        .load_or_create(
            &IdentityRequest {
                required_ip: shown,
                lan_ips: &lan_ips,
                hostname: host,
            },
            std::time::SystemTime::now(),
        )
        .map_err(|e| CliError::Runtime(e.into()))?;
    let config = tls::rustls_server_config(&identity).map_err(|e| CliError::Runtime(e.into()))?;
    let info = identity.info();
    Ok(TlsSetup {
        config,
        short: info.cert_short(),
        full: info.cert_sha256_colon(),
        pin: info.spki_b64url(),
    })
}

#[cfg(not(feature = "tls"))]
fn load_tls(_shown: IpAddr, _host: &str) -> Result<TlsSetup, CliError> {
    Err(no_tls_support())
}

#[cfg(not(feature = "tls"))]
fn no_tls_support() -> CliError {
    CliError::Usage("this build of alchemydrop was compiled without TLS support (`--tls`)".into())
}

/// Maps control-API failures onto CLI errors (all runtime errors, exit 1).
fn admin_error(e: AdminError) -> CliError {
    CliError::Runtime(anyhow::Error::new(e))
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

/// Whether trying to open a browser can make sense in this session.
///
/// On Linux the `webbrowser` crate falls back to *text-mode* browsers
/// (`lynx`, `w3m`, ...) when there is no graphical session, which would take
/// over the terminal of an SSH session or a server. Without `DISPLAY` or
/// `WAYLAND_DISPLAY` we do not try at all and print the address instead.
#[must_use]
pub fn can_open_browser(linux: bool, has_display: bool) -> bool {
    !linux || has_display
}

/// Opens `url` in the default browser. Returns `false` (and the caller prints
/// the address) when no browser could be launched (for example `xdg-open` is
/// not installed or there is no graphical session), or when
/// `ALCHEMYDROP_NO_BROWSER` is set (automated tests).
pub fn open_in_browser(url: &str) -> bool {
    if std::env::var_os("ALCHEMYDROP_NO_BROWSER").is_some() {
        return false;
    }
    let has = |var: &str| std::env::var_os(var).is_some_and(|v| !v.is_empty());
    if !can_open_browser(
        cfg!(target_os = "linux"),
        has("DISPLAY") || has("WAYLAND_DISPLAY"),
    ) {
        tracing::info!(
            "no graphical session (DISPLAY / WAYLAND_DISPLAY unset); not opening a browser"
        );
        return false;
    }
    if let Err(e) = webbrowser::open(url) {
        tracing::warn!(error = %e, "could not open a browser");
        return false;
    }
    true
}

#[cfg(test)]
mod browser_tests {
    use super::can_open_browser;

    #[test]
    fn a_browser_is_only_attempted_with_a_display_on_linux() {
        assert!(can_open_browser(true, true));
        assert!(
            !can_open_browser(true, false),
            "SSH/server sessions print the URL"
        );
        assert!(
            can_open_browser(false, false),
            "macOS and Windows need no display variable"
        );
        assert!(can_open_browser(false, true));
    }
}

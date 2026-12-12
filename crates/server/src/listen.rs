//! Socket binding rules and graceful serving.
//!
//! * The LAN listener binds one private interface address, never `0.0.0.0`
//!   unless the user explicitly passes `--bind` (AGENTS.md §2.4).
//! * The admin listener **only** binds loopback; [`bind_admin`] refuses
//!   anything else.

use axum::{extract::ConnectInfo, Router};
use hyper::{body::Incoming, server::conn::http1, Request};
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    server::graceful::GracefulShutdown,
    service::TowerToHyperService,
};
use std::{
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    time::Duration,
};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

/// Default LAN port.
pub const DEFAULT_LAN_PORT: u16 = 47800;
/// Default admin (loopback) port.
pub const DEFAULT_ADMIN_PORT: u16 = 47801;
/// How many consecutive ports to try after the default before using an
/// ephemeral one.
const FALLBACK_SPAN: u16 = 10;

/// Which port the caller wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortRequest {
    /// The user passed this port explicitly: fail if it is busy. `0` means
    /// "any free port".
    Explicit(u16),
    /// Try this port, then the next [`FALLBACK_SPAN`], then an ephemeral one.
    Preferred(u16),
}

/// Errors while binding a listener.
#[derive(Debug, thiserror::Error)]
pub enum ListenError {
    /// An explicitly requested port is already in use.
    #[error("port {0} is already in use")]
    PortInUse(u16),
    /// The admin listener was asked to bind a non-loopback address.
    #[error("refusing to bind the admin listener to non-loopback address {0}")]
    NotLoopback(IpAddr),
    /// Any other socket error.
    #[error("could not bind {addr}: {source}")]
    Bind {
        /// Address we tried.
        addr: SocketAddr,
        /// Underlying error.
        #[source]
        source: io::Error,
    },
}

async fn bind_with(ip: IpAddr, port: PortRequest) -> Result<TcpListener, ListenError> {
    let attempt = |p: u16| async move {
        let addr = SocketAddr::new(ip, p);
        TcpListener::bind(addr)
            .await
            .map_err(|source| (addr, source))
    };
    match port {
        PortRequest::Explicit(p) => attempt(p).await.map_err(|(addr, source)| {
            if source.kind() == io::ErrorKind::AddrInUse {
                ListenError::PortInUse(p)
            } else {
                ListenError::Bind { addr, source }
            }
        }),
        PortRequest::Preferred(start) => {
            let mut last_err = None;
            for p in start..=start.saturating_add(FALLBACK_SPAN) {
                match attempt(p).await {
                    Ok(l) => return Ok(l),
                    Err((addr, e)) if e.kind() == io::ErrorKind::AddrInUse => {
                        tracing::debug!(%addr, "port busy, trying next");
                    }
                    Err((addr, source)) => last_err = Some(ListenError::Bind { addr, source }),
                }
            }
            if let Some(e) = last_err {
                return Err(e);
            }
            attempt(0)
                .await
                .map_err(|(addr, source)| ListenError::Bind { addr, source })
        }
    }
}

/// Binds the LAN listener on `ip`.
///
/// # Errors
/// [`ListenError::PortInUse`] for a busy explicit port, [`ListenError::Bind`]
/// otherwise.
pub async fn bind_lan(ip: IpAddr, port: PortRequest) -> Result<TcpListener, ListenError> {
    bind_with(ip, port).await
}

/// Binds the admin listener on `ip`, which **must** be loopback.
///
/// # Errors
/// [`ListenError::NotLoopback`] if `ip` is not a loopback address.
pub async fn bind_admin_at(ip: IpAddr, port: PortRequest) -> Result<TcpListener, ListenError> {
    if !ip.is_loopback() {
        return Err(ListenError::NotLoopback(ip));
    }
    let listener = bind_with(ip, port).await?;
    // Defence in depth: re-check what the OS actually bound.
    let bound = listener.local_addr().map_err(|source| ListenError::Bind {
        addr: SocketAddr::new(ip, 0),
        source,
    })?;
    assert!(
        bound.ip().is_loopback(),
        "admin listener bound to non-loopback address {bound}"
    );
    Ok(listener)
}

/// Binds the admin listener on `127.0.0.1`.
///
/// # Errors
/// See [`bind_admin_at`].
pub async fn bind_admin(port: PortRequest) -> Result<TcpListener, ListenError> {
    bind_admin_at(IpAddr::V4(Ipv4Addr::LOCALHOST), port).await
}

/// Longest time a client may take to send its request headers (slowloris defence).
const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(10);

/// Serves `router` on `listener` until `shutdown` is cancelled.
///
/// Uses hyper directly (rather than `axum::serve`) so connections get a
/// header-read timeout. On shutdown, in-flight connections are asked to finish;
/// callers should bound the wait (the CLI allows 5 s).
///
/// # Errors
/// Never fails today; the `io::Result` keeps the signature stable for TLS (M6).
pub async fn serve(
    listener: TcpListener,
    router: Router,
    shutdown: CancellationToken,
) -> io::Result<()> {
    let graceful = GracefulShutdown::new();
    loop {
        let (stream, peer) = tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok(pair) => pair,
                Err(e) => {
                    // e.g. EMFILE: back off briefly instead of spinning.
                    tracing::warn!(error = %e, "accept failed");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                }
            },
            () = shutdown.cancelled() => break,
        };
        // Bulk transfers don't care, API latency does.
        let _ = stream.set_nodelay(true);

        let app = router.clone();
        let service =
            TowerToHyperService::new(tower::service_fn(move |mut req: Request<Incoming>| {
                req.extensions_mut().insert(ConnectInfo(peer));
                app.clone().oneshot(req)
            }));
        let connection = http1::Builder::new()
            .timer(TokioTimer::new())
            .header_read_timeout(HEADER_READ_TIMEOUT)
            .serve_connection(TokioIo::new(stream), service);
        let connection = graceful.watch(connection);
        tokio::spawn(async move {
            if let Err(e) = connection.await {
                tracing::debug!(error = %e, "connection ended with an error");
            }
        });
    }
    graceful.shutdown().await;
    Ok(())
}

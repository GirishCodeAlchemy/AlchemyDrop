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
use socket2::{SockRef, TcpKeepalive};
use std::{
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Once,
    time::Duration,
};
use tokio::net::{TcpListener, TcpStream};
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

/// Per-connection socket and HTTP tuning for bulk transfers.
///
/// Every knob has an environment override so benchmarks can compare settings
/// without rebuilding (`xtask bench` does exactly that):
/// `ALCHEMYDROP_SNDBUF` (bytes; `0` or `os` keeps the OS auto-tuning) and
/// `ALCHEMYDROP_HTTP_BUF` (hyper `max_buf_size` in bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SocketTuning {
    /// `SO_SNDBUF` to request, or `None` to leave it to OS auto-tuning.
    pub send_buffer: Option<usize>,
    /// TCP keep-alive idle time (probes follow every 10 s).
    pub keepalive: Duration,
    /// hyper's per-connection write buffer limit.
    pub http_buf: Option<usize>,
}

impl SocketTuning {
    /// The chosen defaults (see `docs/benchmarks.md`).
    pub const DEFAULT: Self = Self {
        send_buffer: None,
        keepalive: Duration::from_secs(30),
        http_buf: None,
    };

    /// Defaults with the environment overrides applied.
    #[must_use]
    pub fn from_env() -> Self {
        Self::from_values(
            std::env::var("ALCHEMYDROP_SNDBUF").ok().as_deref(),
            std::env::var("ALCHEMYDROP_HTTP_BUF").ok().as_deref(),
        )
    }

    /// [`from_env`](Self::from_env) with the raw values passed in.
    #[must_use]
    pub fn from_values(sndbuf: Option<&str>, http_buf: Option<&str>) -> Self {
        let mut t = Self::DEFAULT;
        if let Some(v) = sndbuf.map(str::trim) {
            if v.eq_ignore_ascii_case("os") || v == "0" {
                t.send_buffer = None;
            } else if let Ok(n) = v.parse::<usize>() {
                t.send_buffer = Some(n.clamp(64 * 1024, 64 * 1024 * 1024));
            }
        }
        if let Some(n) = http_buf.and_then(|v| v.trim().parse::<usize>().ok()) {
            t.http_buf = Some(n.clamp(8192, 64 * 1024 * 1024));
        }
        t
    }

    fn apply(&self, stream: &TcpStream) {
        static LOG_ONCE: Once = Once::new();
        // Bulk transfers don't care about Nagle, API latency does.
        let _ = stream.set_nodelay(true);
        let sock = SockRef::from(stream);
        let _ = sock.set_tcp_keepalive(
            &TcpKeepalive::new()
                .with_time(self.keepalive)
                .with_interval(Duration::from_secs(10)),
        );
        if let Some(n) = self.send_buffer {
            let _ = sock.set_send_buffer_size(n);
        }
        LOG_ONCE.call_once(|| {
            tracing::debug!(
                requested = ?self.send_buffer,
                effective = ?sock.send_buffer_size().ok(),
                "SO_SNDBUF"
            );
        });
    }
}

impl Default for SocketTuning {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Serves `router` on `listener` until `shutdown` is cancelled, with the
/// socket tuning from the environment ([`SocketTuning::from_env`]).
///
/// See [`serve_tuned`].
///
/// # Errors
/// Never fails today; the `io::Result` keeps the signature stable for TLS (M6).
pub async fn serve(
    listener: TcpListener,
    router: Router,
    shutdown: CancellationToken,
) -> io::Result<()> {
    serve_tuned(listener, router, shutdown, SocketTuning::from_env()).await
}

/// Serves `router` on `listener` until `shutdown` is cancelled.
///
/// Uses hyper directly (rather than `axum::serve`) so connections get a
/// header-read timeout. On shutdown, in-flight connections are asked to finish;
/// callers should bound the wait (the CLI allows 5 s).
///
/// # Errors
/// Never fails today; the `io::Result` keeps the signature stable for TLS (M6).
pub async fn serve_tuned(
    listener: TcpListener,
    router: Router,
    shutdown: CancellationToken,
    tuning: SocketTuning,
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
        tuning.apply(&stream);

        let app = router.clone();
        let service =
            TowerToHyperService::new(tower::service_fn(move |mut req: Request<Incoming>| {
                req.extensions_mut().insert(ConnectInfo(peer));
                app.clone().oneshot(req)
            }));
        let mut builder = http1::Builder::new();
        builder
            .timer(TokioTimer::new())
            .header_read_timeout(HEADER_READ_TIMEOUT);
        if let Some(n) = tuning.http_buf {
            builder.max_buf_size(n);
        }
        let connection = builder.serve_connection(TokioIo::new(stream), service);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tuning_overrides() {
        let d = SocketTuning::from_values(None, None);
        assert_eq!(d, SocketTuning::DEFAULT);
        assert_eq!(
            SocketTuning::from_values(Some("4194304"), None).send_buffer,
            Some(4 << 20)
        );
        assert_eq!(
            SocketTuning::from_values(Some("os"), None).send_buffer,
            None
        );
        assert_eq!(SocketTuning::from_values(Some("0"), None).send_buffer, None);
        assert_eq!(
            SocketTuning::from_values(Some("1"), None).send_buffer,
            Some(64 * 1024)
        );
        assert_eq!(
            SocketTuning::from_values(Some("junk"), None).send_buffer,
            d.send_buffer
        );
        assert_eq!(
            SocketTuning::from_values(None, Some("2097152")).http_buf,
            Some(2 << 20)
        );
        assert_eq!(
            SocketTuning::from_values(None, Some("1")).http_buf,
            Some(8192)
        );
    }
}

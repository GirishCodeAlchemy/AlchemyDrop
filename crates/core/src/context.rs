//! Shared state of the receiver (LAN-facing) side.

use crate::{
    auth::{LoginLimiter, Sessions},
    events::{Event, EventBus},
    hash::HashService,
    meter::Meter,
    share::ShareRegistry,
    transfer::StreamConfig,
    zip_stream::ZipJobs,
};
use std::{
    collections::HashSet,
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use tokio::sync::Semaphore;

/// Default interval of the receiver event stream heartbeat.
pub const DEFAULT_HEARTBEAT: Duration = Duration::from_secs(15);
/// Default cap on simultaneous file transfers.
pub const DEFAULT_MAX_TRANSFERS: usize = 32;

/// Inputs for [`ReceiverContext::new`].
#[derive(Debug, Clone)]
pub struct ReceiverConfig {
    /// Name shown to receivers (the sender's hostname).
    pub host_name: String,
    /// True when the LAN listener serves HTTPS.
    pub tls: bool,
    /// Accepted `Host` header values (lower-case, with port).
    pub allowed_hosts: HashSet<String>,
    /// Simultaneous transfer cap.
    pub max_transfers: usize,
    /// Streaming tuning.
    pub stream: StreamConfig,
    /// Login attempts per minute per client IP.
    pub login_per_minute: u32,
    /// Interval of the `/events` heartbeat.
    pub heartbeat: Duration,
}

/// Everything the receiver API needs, shared behind an `Arc`.
#[derive(Debug)]
pub struct ReceiverContext {
    /// Active shares.
    pub registry: ShareRegistry,
    /// Authenticated sessions.
    pub sessions: Sessions,
    /// Per-IP limiter for `POST /session`.
    pub login_limiter: LoginLimiter,
    /// Global transfer slots.
    pub transfers: Arc<Semaphore>,
    /// Sender hostname.
    pub host_name: String,
    /// True when serving HTTPS.
    pub tls: bool,
    /// Accepted `Host` header values.
    pub allowed_hosts: HashSet<String>,
    /// Streaming tuning.
    pub stream: StreamConfig,
    /// Interval of the `/events` heartbeat.
    pub heartbeat: Duration,
    /// Event bus (receiver progress stream, sender UIs).
    pub events: EventBus,
    /// Transfer metering.
    pub meter: Arc<Meter>,
    /// Lazy SHA-256 service.
    pub hashes: Arc<HashService>,
    /// Planned ZIP archives.
    pub zips: ZipJobs,
}

impl ReceiverContext {
    /// Builds the shared state.
    #[must_use]
    pub fn new(cfg: ReceiverConfig) -> Arc<Self> {
        let events = EventBus::new();
        Arc::new(Self {
            meter: Meter::new(events.clone()),
            events,
            hashes: HashService::new(),
            zips: ZipJobs::new(),
            registry: ShareRegistry::new(),
            sessions: Sessions::new(),
            login_limiter: LoginLimiter::with_per_minute(cfg.login_per_minute),
            transfers: Arc::new(Semaphore::new(cfg.max_transfers.max(1))),
            host_name: cfg.host_name,
            tls: cfg.tls,
            allowed_hosts: cfg.allowed_hosts,
            stream: cfg.stream,
            heartbeat: cfg.heartbeat,
        })
    }

    /// Stops a share: cancels its streams and drops its sessions.
    pub fn stop_share(&self, id: &str) -> bool {
        let removed = self.registry.remove(id);
        for session in self.sessions.drop_share(id) {
            self.events.emit(Event::SessionClosed {
                share: id.to_string(),
                session,
                reason: "share_stopped".to_string(),
            });
        }
        self.zips.drop_share(id);
        removed
    }
}

/// The machine's host name (falls back to `this computer`).
#[must_use]
pub fn host_name() -> String {
    gethostname::gethostname()
        .to_str()
        .filter(|h| !h.is_empty())
        .map_or_else(|| "this computer".to_string(), str::to_string)
}

/// `Host` header values the LAN listener accepts (DNS-rebinding defence).
///
/// Includes every local interface address plus `localhost` and
/// `<hostname>.local`, each with the listening port.
#[must_use]
pub fn allowed_hosts(port: u16, host_name: &str, local_ips: &[IpAddr]) -> HashSet<String> {
    let mut set = HashSet::new();
    let mut add_ip = |ip: IpAddr| {
        set.insert(SocketAddr::new(ip, port).to_string().to_lowercase());
    };
    for ip in local_ips {
        add_ip(*ip);
    }
    add_ip(IpAddr::from([127, 0, 0, 1]));
    add_ip(IpAddr::from([0, 0, 0, 0, 0, 0, 0, 1]));
    set.insert(format!("localhost:{port}"));
    let short = host_name
        .trim_end_matches(".local")
        .trim_end_matches('.')
        .to_lowercase();
    if !short.is_empty() {
        set.insert(format!("{short}.local:{port}"));
    }
    set
}

/// True for peers that may use the receiver API: loopback, RFC 1918, IPv4
/// link-local, and IPv6 unique-local / link-local addresses.
#[must_use]
pub fn peer_allowed(ip: IpAddr) -> bool {
    match crate::auth::canonical_ip(ip) {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || (v6.segments()[0] & 0xfe00) == 0xfc00 // ULA fc00::/7
                || (v6.segments()[0] & 0xffc0) == 0xfe80 // link-local fe80::/10
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peer_policy() {
        for ok in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.9",
            "192.168.1.5",
            "169.254.9.9",
            "::1",
            "fd00::5",
            "fe80::1",
            "::ffff:192.168.1.5",
        ] {
            assert!(peer_allowed(ok.parse().unwrap()), "{ok}");
        }
        for bad in [
            "8.8.8.8",
            "1.1.1.1",
            "172.32.0.1",
            "100.64.0.1",
            "2001:db8::1",
            "::ffff:8.8.8.8",
        ] {
            assert!(!peer_allowed(bad.parse().unwrap()), "{bad}");
        }
    }

    #[test]
    fn host_allow_list() {
        let ips = ["192.168.1.20".parse().unwrap(), "fd00::20".parse().unwrap()];
        let hosts = allowed_hosts(47800, "Office-Laptop-01.local", &ips);
        for h in [
            "192.168.1.20:47800",
            "[fd00::20]:47800",
            "127.0.0.1:47800",
            "[::1]:47800",
            "localhost:47800",
            "office-laptop-01.local:47800",
        ] {
            assert!(hosts.contains(h), "{h} missing from {hosts:?}");
        }
        assert!(!hosts.contains("evil.example.com:47800"));
        assert!(!hosts.contains("192.168.1.20"), "port is required");
    }
}

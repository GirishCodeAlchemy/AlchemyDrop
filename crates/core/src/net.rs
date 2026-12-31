//! LAN interface discovery and selection.
//!
//! The sender binds its LAN listener to exactly one private interface address
//! (AGENTS.md §2.4). [`select_interface`] picks that interface; the pure
//! [`choose`] function holds the policy so it can be unit-tested with a fake
//! interface list.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};

/// Errors from interface selection.
#[derive(Debug, thiserror::Error)]
pub enum NetError {
    /// The OS refused to enumerate interfaces.
    #[error("could not list network interfaces: {0}")]
    Enumerate(#[source] std::io::Error),
    /// No interface with a private address is available.
    #[error("no usable LAN interface found (need an up, non-loopback interface with a private IPv4/ULA address)")]
    NoUsableInterface,
    /// The user asked for an interface that is not usable.
    #[error("interface '{0}' not found or has no private address")]
    UnknownInterface(String),
}

/// One candidate LAN address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanInterface {
    /// OS interface name, e.g. `en0`.
    pub name: String,
    /// Private address of the interface.
    pub ip: IpAddr,
    /// True if the name suggests a VPN/tunnel adapter.
    pub is_vpn_like: bool,
    /// True if this interface carries the default route.
    pub is_default_route: bool,
}

/// Result of [`select_interface`]: the chosen interface plus every candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    /// Interface the listener should bind to.
    pub chosen: LanInterface,
    /// All candidates (chosen one included), best first.
    pub candidates: Vec<LanInterface>,
}

/// Raw interface address, as reported by the OS (or a test).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawAddr {
    /// Interface name.
    pub name: String,
    /// Interface address.
    pub ip: IpAddr,
}

/// True for RFC 1918 IPv4 addresses.
#[must_use]
pub fn is_rfc1918(ip: Ipv4Addr) -> bool {
    ip.is_private()
}

/// True for IPv6 unique-local addresses (`fc00::/7`).
#[must_use]
pub fn is_ula(ip: Ipv6Addr) -> bool {
    (ip.segments()[0] & 0xfe00) == 0xfc00
}

/// True if `ip` is an address we are willing to serve on: private IPv4 or ULA.
#[must_use]
pub fn is_private_lan(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_rfc1918(v4),
        IpAddr::V6(v6) => is_ula(v6),
    }
}

/// Heuristic: does this interface name look like a VPN or tunnel adapter?
#[must_use]
pub fn looks_like_vpn(name: &str) -> bool {
    const PREFIXES: [&str; 6] = ["utun", "ppp", "tun", "wg", "tap", "ipsec"];
    let lower = name.to_ascii_lowercase();
    PREFIXES.iter().any(|p| lower.starts_with(p))
}

/// Pure selection policy.
///
/// * only private IPv4 / IPv6 ULA addresses qualify;
/// * if `preferred` is set, only that interface qualifies;
/// * ordering: non-VPN before VPN, default-route interface first, IPv4 before
///   IPv6, then by name for determinism.
///
/// `default_route_ip` is the local address the OS would use to reach the
/// outside world, if known.
///
/// # Errors
/// [`NetError::UnknownInterface`] / [`NetError::NoUsableInterface`].
pub fn choose(
    addrs: &[RawAddr],
    preferred: Option<&str>,
    default_route_ip: Option<IpAddr>,
) -> Result<Selection, NetError> {
    let mut candidates: Vec<LanInterface> = addrs
        .iter()
        .filter(|a| is_private_lan(a.ip))
        .filter(|a| preferred.is_none_or(|p| a.name == p))
        .map(|a| LanInterface {
            name: a.name.clone(),
            ip: a.ip,
            is_vpn_like: looks_like_vpn(&a.name),
            is_default_route: default_route_ip == Some(a.ip),
        })
        .collect();

    candidates.sort_by(|a, b| {
        (a.is_vpn_like, !a.is_default_route, a.ip.is_ipv6(), &a.name).cmp(&(
            b.is_vpn_like,
            !b.is_default_route,
            b.ip.is_ipv6(),
            &b.name,
        ))
    });

    match (candidates.first().cloned(), preferred) {
        (Some(chosen), _) => Ok(Selection { chosen, candidates }),
        (None, Some(p)) => Err(NetError::UnknownInterface(p.to_string())),
        (None, None) => Err(NetError::NoUsableInterface),
    }
}

/// Asks the OS which local address it would use for outbound traffic.
///
/// Connecting a UDP socket performs a routing lookup but **sends no packets**.
#[must_use]
pub fn default_route_ip() -> Option<IpAddr> {
    // 192.0.2.1 is TEST-NET-1 (RFC 5737): never routable, never contacted.
    let socket = UdpSocket::bind(SocketAddr::from(([0, 0, 0, 0], 0))).ok()?;
    socket.connect(SocketAddr::from(([192, 0, 2, 1], 9))).ok()?;
    socket.local_addr().ok().map(|a| a.ip())
}

/// Enumerates up, non-loopback interface addresses.
///
/// # Errors
/// [`NetError::Enumerate`] if the OS call fails.
pub fn list_addrs() -> Result<Vec<RawAddr>, NetError> {
    let ifaces = if_addrs::get_if_addrs().map_err(NetError::Enumerate)?;
    Ok(ifaces
        .into_iter()
        .filter(|i| !i.is_loopback())
        .map(|i| RawAddr {
            name: i.name.clone(),
            ip: i.ip(),
        })
        .collect())
}

/// Selects the LAN interface to serve on (see [`choose`] for the policy).
///
/// # Errors
/// See [`choose`] and [`list_addrs`].
pub fn select_interface(preferred: Option<&str>) -> Result<Selection, NetError> {
    let addrs = list_addrs()?;
    choose(&addrs, preferred, default_route_ip())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(name: &str, ip: &str) -> RawAddr {
        RawAddr {
            name: name.to_string(),
            ip: ip.parse().unwrap(),
        }
    }

    #[test]
    fn rfc1918_ranges() {
        for ok in ["10.0.0.1", "172.16.5.4", "172.31.255.255", "192.168.1.20"] {
            assert!(is_rfc1918(ok.parse().unwrap()), "{ok}");
        }
        for bad in [
            "8.8.8.8",
            "172.32.0.1",
            "169.254.1.1",
            "100.64.0.1",
            "127.0.0.1",
        ] {
            assert!(!is_rfc1918(bad.parse().unwrap()), "{bad}");
        }
    }

    #[test]
    fn ula_detection() {
        assert!(is_ula("fd12:3456::1".parse().unwrap()));
        assert!(is_ula("fc00::1".parse().unwrap()));
        assert!(!is_ula("2001:db8::1".parse().unwrap()));
        assert!(!is_ula("fe80::1".parse().unwrap()));
    }

    #[test]
    fn vpn_name_heuristic() {
        for n in ["utun3", "ppp0", "tun0", "wg0", "tap1", "WG-corp"] {
            assert!(looks_like_vpn(n), "{n}");
        }
        for n in ["en0", "eth0", "wlan0", "Ethernet"] {
            assert!(!looks_like_vpn(n), "{n}");
        }
    }

    #[test]
    fn avoids_vpn_when_another_candidate_exists() {
        let addrs = [raw("utun3", "10.8.0.2"), raw("en0", "192.168.1.20")];
        let sel = choose(&addrs, None, None).unwrap();
        assert_eq!(sel.chosen.name, "en0");
        assert_eq!(sel.candidates.len(), 2);
        assert!(sel.candidates[1].is_vpn_like);
    }

    #[test]
    fn falls_back_to_vpn_when_it_is_the_only_option() {
        let addrs = [raw("utun3", "10.8.0.2")];
        let sel = choose(&addrs, None, None).unwrap();
        assert_eq!(sel.chosen.name, "utun3");
        assert!(sel.chosen.is_vpn_like);
    }

    #[test]
    fn prefers_default_route_interface() {
        let addrs = [raw("en1", "192.168.50.5"), raw("en0", "192.168.1.20")];
        let default = Some("192.168.50.5".parse().unwrap());
        let sel = choose(&addrs, None, default).unwrap();
        assert_eq!(sel.chosen.name, "en1");
        assert!(sel.chosen.is_default_route);
    }

    #[test]
    fn prefers_ipv4_over_ula() {
        let addrs = [raw("en0", "fd00::5"), raw("en0", "192.168.1.20")];
        let sel = choose(&addrs, None, None).unwrap();
        assert!(sel.chosen.ip.is_ipv4());
    }

    #[test]
    fn ignores_public_and_link_local_addresses() {
        let addrs = [
            raw("en0", "8.8.8.8"),
            raw("en0", "169.254.3.3"),
            raw("en0", "fe80::1"),
        ];
        assert!(matches!(
            choose(&addrs, None, None),
            Err(NetError::NoUsableInterface)
        ));
    }

    #[test]
    fn explicit_interface_is_honoured() {
        let addrs = [raw("en0", "192.168.1.20"), raw("en1", "10.1.1.9")];
        let sel = choose(&addrs, Some("en1"), None).unwrap();
        assert_eq!(sel.chosen.name, "en1");
        assert_eq!(sel.candidates.len(), 1);
    }

    #[test]
    fn unknown_explicit_interface_errors() {
        let addrs = [raw("en0", "192.168.1.20")];
        assert!(matches!(
            choose(&addrs, Some("en9"), None),
            Err(NetError::UnknownInterface(n)) if n == "en9"
        ));
    }

    #[test]
    fn deterministic_order_by_name() {
        let addrs = [raw("en2", "192.168.2.2"), raw("en1", "192.168.1.1")];
        let sel = choose(&addrs, None, None).unwrap();
        assert_eq!(sel.chosen.name, "en1");
    }
}

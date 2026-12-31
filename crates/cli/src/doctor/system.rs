//! Reads facts from this computer. Everything here only *observes*: it binds
//! throw-away sockets and runs read-only queries, and changes no setting.

use super::{
    checks::{ADMIN_PORT, LAN_PORT},
    linux::{self, LinuxEnv},
    model::{Build, ConfigFacts, FirewallFacts, PortFact, PortState, TlsFacts},
    windows::{self, WindowsEnv},
};
use crate::version;
use alchemydrop_core::config::{Config, KEYS};
use std::{
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    process::Command,
    time::Duration,
};

/// Tries to listen on `ip:port`, then lets go of it again.
pub fn try_bind(ip: IpAddr, port: u16) -> PortFact {
    let state = match TcpListener::bind(SocketAddr::new(ip, port)) {
        Ok(_listener) => PortState::Free,
        Err(e) if e.kind() == io::ErrorKind::AddrInUse => PortState::InUse,
        Err(e) => PortState::Error(e.to_string()),
    };
    PortFact { ip, port, state }
}

/// The default ports: receiver on the LAN address, dashboard on loopback.
pub fn port_checks(lan_ip: Option<IpAddr>) -> Vec<PortFact> {
    let mut facts = Vec::new();
    if let Some(ip) = lan_ip {
        facts.push(try_bind(ip, LAN_PORT));
    }
    facts.push(try_bind(IpAddr::V4(Ipv4Addr::LOCALHOST), ADMIN_PORT));
    facts
}

/// Connects to a listener on `ip` through `ip`: catches a local filter that
/// blocks connections to this computer's own LAN address.
pub fn local_reachability(ip: IpAddr) -> Result<(), String> {
    let listener = TcpListener::bind(SocketAddr::new(ip, 0)).map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    TcpStream::connect_timeout(&addr, Duration::from_secs(2))
        .map(drop)
        .map_err(|e| e.to_string())
}

/// Path of the macOS application-firewall query tool.
pub const SOCKETFILTERFW: &str = "/usr/libexec/ApplicationFirewall/socketfilterfw";

/// Linux-only facts: WebKitGTK, WSL, the distribution (read-only).
pub fn linux() -> Option<LinuxEnv> {
    cfg!(target_os = "linux").then(linux::read_env)
}

/// Windows-only facts: WebView2, VPN adapters, identity folder ACL (read-only).
pub fn windows() -> Option<WindowsEnv> {
    if !cfg!(windows) {
        return None;
    }
    #[cfg(feature = "tls")]
    let identity_dir = alchemydrop_core::tls::Store::default_location()
        .ok()
        .map(|s| s.dir().to_path_buf())
        .filter(|d| d.exists());
    #[cfg(not(feature = "tls"))]
    let identity_dir: Option<std::path::PathBuf> = None;
    Some(windows::read_env(
        identity_dir.as_deref(),
        cfg!(feature = "gui"),
    ))
}

/// Asks the firewall: the macOS application firewall (`socketfilterfw`), on
/// Linux `ufw` and `firewalld`, on Windows `netsh advfirewall`. Read-only
/// queries only.
pub fn firewall() -> FirewallFacts {
    if cfg!(target_os = "linux") {
        return FirewallFacts::Linux(linux::query_firewall());
    }
    if cfg!(windows) {
        return FirewallFacts::Windows(windows::query_firewall());
    }
    if !cfg!(target_os = "macos") {
        return FirewallFacts::NotApplicable(std::env::consts::OS.to_string());
    }
    let query = |flag: &str| -> Result<String, String> {
        let out = Command::new(SOCKETFILTERFW)
            .arg(flag)
            .output()
            .map_err(|e| format!("{SOCKETFILTERFW}: {e}"))?;
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    };
    match (query("--getglobalstate"), query("--getstealthmode")) {
        (Ok(global), Ok(stealth)) => FirewallFacts::Output { global, stealth },
        (Err(e), _) | (_, Err(e)) => FirewallFacts::Unavailable(e),
    }
}

/// The TLS identity (public facts and permissions only; the key is never read).
#[cfg(feature = "tls")]
pub fn tls() -> TlsFacts {
    use alchemydrop_core::tls::Store;
    let store = match Store::default_location() {
        Ok(s) => s,
        Err(e) => return TlsFacts::Corrupt(e.to_string()),
    };
    match store.show() {
        Ok(None) => TlsFacts::NoIdentity {
            dir: store.dir().to_path_buf(),
        },
        Err(e) => TlsFacts::Corrupt(e.to_string()),
        Ok(Some(info)) => TlsFacts::Present {
            dir_mode: mode_of(store.dir()),
            key_mode: mode_of(&store.dir().join("key.pem")),
            dir: info.dir,
            sans: info.sans,
            not_after: info.not_after,
        },
    }
}

/// Without TLS support there is nothing to inspect.
#[cfg(not(feature = "tls"))]
pub fn tls() -> TlsFacts {
    TlsFacts::NotCompiled
}

#[cfg(all(feature = "tls", unix))]
fn mode_of(path: &std::path::Path) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .ok()
        .map(|m| m.permissions().mode() & 0o777)
}

#[cfg(all(feature = "tls", not(unix)))]
fn mode_of(_: &std::path::Path) -> Option<u32> {
    None
}

/// The effective configuration and where it came from.
pub fn config() -> ConfigFacts {
    match Config::load() {
        Ok(loaded) => ConfigFacts::Loaded {
            entries: KEYS
                .iter()
                .map(|k| (k.name.to_string(), loaded.config.get(k.name).ok().flatten()))
                .collect(),
            path: loaded.path,
            from_file: loaded.from_file,
        },
        Err(e) => ConfigFacts::Error {
            path: alchemydrop_core::config::config_path().ok(),
            message: e.to_string(),
        },
    }
}

/// Operating system name and version.
pub fn os_version() -> String {
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = Command::new("sw_vers").arg("-productVersion").output() {
            let v = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !v.is_empty() {
                return format!("macOS {v}");
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Some(name) = linux::read_small("/etc/os-release")
            .and_then(|text| alchemydrop_core::platform::linux::OsRelease::parse(&text).pretty_name)
        {
            return name;
        }
    }
    std::env::consts::OS.to_string()
}

/// Identity of this binary and computer.
pub fn build() -> Build {
    Build {
        version: version::VERSION.to_string(),
        git_hash: version::GIT_HASH.to_string(),
        date: version::BUILD_DATE.to_string(),
        features: version::FEATURES.to_string(),
        os: os_version(),
        arch: std::env::consts::ARCH.to_string(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]
mod tests {
    use super::*;

    #[test]
    fn a_free_port_then_a_busy_one() {
        let lo = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let held = TcpListener::bind(SocketAddr::new(lo, 0)).unwrap();
        let port = held.local_addr().unwrap().port();
        assert_eq!(try_bind(lo, port).state, PortState::InUse);
        drop(held);
        assert_eq!(try_bind(lo, port).state, PortState::Free);
    }

    #[test]
    fn an_address_we_do_not_own_is_an_error_not_a_panic() {
        let state = try_bind("203.0.113.9".parse().unwrap(), 0).state;
        assert!(matches!(state, PortState::Error(_)), "{state:?}");
    }

    #[test]
    fn loopback_reaches_itself() {
        local_reachability(IpAddr::V4(Ipv4Addr::LOCALHOST)).unwrap();
        assert!(local_reachability("203.0.113.9".parse().unwrap()).is_err());
    }

    #[test]
    fn the_os_version_is_never_empty() {
        assert!(!os_version().is_empty());
    }
}

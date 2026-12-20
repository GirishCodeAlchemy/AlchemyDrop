//! The doctor's rules: facts in, checks out. Pure functions, no I/O.

use super::model::{
    Check, ConfigFacts, DiskFacts, Facts, FirewallFacts, PeerFacts, PortFact, PortState, Status,
    TlsFacts,
};
use super::{linux, windows};
use alchemydrop_core::net::{self, LanInterface, NetError, Selection};
use std::net::IpAddr;

/// Disk read speeds below this (MB/s, decimal) are called out: the network is
/// usually faster than this, so the disk would be the bottleneck.
const SLOW_DISK_MBPS: f64 = 30.0;
/// A test file smaller than this ends before the disk speed is representative.
const MIN_DISK_TEST_BYTES: u64 = 64 << 20;
/// A certificate this close to expiry is renewed at the next `share --tls`.
const CERT_RENEW_SECS: i64 = 30 * 24 * 3600;

/// Port the receiver listens on by default.
pub const LAN_PORT: u16 = 47800;
/// Port of the loopback dashboard by default.
pub const ADMIN_PORT: u16 = 47801;

/// Applies every rule. The order is the order of the report.
pub fn evaluate(f: &Facts) -> Vec<Check> {
    let selection = select(f);
    let lan_ip = selection.as_ref().ok().map(|s| s.chosen.ip);
    let mut checks = vec![
        interfaces(f, &selection),
        ports(f, lan_ip),
        local_reachability(f, lan_ip),
        firewall(&f.firewall),
        peer(&f.peer, lan_ip),
        disk(&f.disk),
        tls(f, lan_ip),
        config(&f.config),
    ];
    if let Some(env) = &f.linux {
        checks.push(linux::webkit_check(env));
        checks.extend(linux::wsl_check(env));
    }
    if let Some(env) = &f.windows {
        checks.push(windows::webview2_check(env));
        checks.push(windows::vpn_check(env));
        checks.extend(windows::identity_permissions_check(env));
    }
    checks.push(versions(f));
    checks
}

/// The interface the share would use.
pub fn select(f: &Facts) -> Result<Selection, String> {
    match &f.addrs {
        Err(e) => Err(format!("could not list network interfaces: {e}")),
        Ok(addrs) => net::choose(addrs, f.preferred_iface.as_deref(), f.default_route)
            .map_err(|e: NetError| e.to_string()),
    }
}

fn describe(i: &LanInterface, chosen: bool) -> String {
    let mut tags = Vec::new();
    if chosen {
        tags.push("chosen");
    }
    if i.is_default_route {
        tags.push("default route");
    }
    if i.is_vpn_like {
        tags.push("looks like a VPN");
    }
    if tags.is_empty() {
        format!("{} {}", i.name, i.ip)
    } else {
        format!("{} {} ({})", i.name, i.ip, tags.join(", "))
    }
}

fn interfaces(f: &Facts, selection: &Result<Selection, String>) -> Check {
    const ID: &str = "interfaces";
    const TITLE: &str = "Network interfaces";
    let sel = match selection {
        Ok(sel) => sel,
        Err(message) => {
            let (fix, detail) = if f.addrs.is_err() {
                (
                    "Check that the network is up, then run the command again.",
                    None,
                )
            } else if f.preferred_iface.is_some() {
                (
                    "Run without --iface, or pick one of the interface names shown by `ifconfig`.",
                    None,
                )
            } else {
                (
                    "Join a Wi-Fi or Ethernet network (only private addresses such as 192.168.x.x or 10.x.x.x are shared on).",
                    Some("Public addresses and 169.254.x.x self-assigned addresses are never used.".to_string()),
                )
            };
            return Check::new(ID, TITLE, Status::Fail, message.clone())
                .fix(fix)
                .details(detail.into_iter().collect());
        }
    };
    let chosen = &sel.chosen;
    let details: Vec<String> = sel
        .candidates
        .iter()
        .map(|c| describe(c, c == chosen))
        .collect();
    let (status, summary, fix) = if chosen.is_vpn_like {
        (
            Status::Warn,
            format!(
                "{} ({}) looks like a VPN or tunnel; other devices on the LAN may not reach it",
                chosen.name, chosen.ip
            ),
            Some("Disconnect the VPN, or choose the Wi-Fi/Ethernet interface with --iface en0."),
        )
    } else if chosen.ip.is_ipv6() {
        (
            Status::Warn,
            format!(
                "only an IPv6 private address ({}) is available; many phones cannot open such links",
                chosen.ip
            ),
            Some("Connect to a network that hands out a private IPv4 address (192.168.x.x or 10.x.x.x)."),
        )
    } else {
        (
            Status::Ok,
            format!("sharing on {} ({})", chosen.name, chosen.ip),
            (sel.candidates.len() > 1)
                .then_some("Several interfaces qualify; use --iface NAME to pick another one."),
        )
    };
    let check = Check::new(ID, TITLE, status, summary).details(details);
    match fix {
        Some(fix) => check.fix(fix),
        None => check,
    }
}

fn ports(f: &Facts, lan_ip: Option<IpAddr>) -> Check {
    const ID: &str = "ports";
    const TITLE: &str = "Ports";
    if f.ports.is_empty() {
        return Check::new(ID, TITLE, Status::Skip, "no address to test".into());
    }
    let mut details = Vec::new();
    let mut worst = Status::Ok;
    let mut fix = None;
    for PortFact { ip, port, state } in &f.ports {
        let role = if *port == LAN_PORT {
            "receiver"
        } else {
            "dashboard"
        };
        match state {
            PortState::Free => details.push(format!("{ip}:{port} ({role}) is free")),
            PortState::InUse => {
                worst = worst.max_severity(Status::Warn);
                details.push(format!("{ip}:{port} ({role}) is in use by another program"));
                fix.get_or_insert(format!(
                    "Stop the other program (`lsof -nP -iTCP:{port} -sTCP:LISTEN` shows which), or pass --port N; without --port the next free port is used automatically."
                ));
            }
            PortState::Error(e) => {
                worst = worst.max_severity(Status::Fail);
                details.push(format!("{ip}:{port} ({role}) cannot be used: {e}"));
                fix = Some(format!(
                    "Check that {ip} is still assigned to this computer and that no security tool blocks listening sockets."
                ));
            }
        }
    }
    let summary = match worst {
        Status::Ok => format!(
            "{LAN_PORT} and {ADMIN_PORT} are free{}",
            lan_ip.map_or(String::new(), |ip| format!(" on {ip} / 127.0.0.1"))
        ),
        Status::Warn => "a default port is busy; AlchemyDrop will use the next free one".into(),
        _ => "a port cannot be opened".into(),
    };
    let check = Check::new(ID, TITLE, worst, summary).details(details);
    match fix {
        Some(fix) => check.fix(fix),
        None => check,
    }
}

fn local_reachability(f: &Facts, lan_ip: Option<IpAddr>) -> Check {
    const ID: &str = "local_reachability";
    const TITLE: &str = "Reachable on its own LAN address";
    match (&f.local_reach, lan_ip) {
        (Some(Ok(())), Some(ip)) => Check::new(
            ID,
            TITLE,
            Status::Ok,
            format!("this computer can connect to a listener on {ip}"),
        ),
        (Some(Err(e)), Some(ip)) => Check::new(
            ID,
            TITLE,
            Status::Fail,
            format!("connecting to a listener on {ip} failed: {e}"),
        )
        .fix("A local firewall or security tool is probably blocking the connection; allow alchemydrop or pause the filter."),
        _ => Check::new(ID, TITLE, Status::Skip, "no LAN address to test".into()),
    }
}

/// What the macOS application firewall reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FirewallState {
    /// 0 = off, 1 = on, 2 = block all incoming connections.
    pub mode: Option<u8>,
    /// Stealth mode.
    pub stealth: Option<bool>,
}

/// Interprets `socketfilterfw --getglobalstate` and `--getstealthmode`
/// output. Wording differs a little between macOS releases, so this looks for
/// the stable parts.
pub fn parse_firewall(global: &str, stealth: &str) -> FirewallState {
    let g = global.to_ascii_lowercase();
    let mode = if g.contains("block all") || g.contains("state = 2") {
        Some(2)
    } else if g.contains("disabled") || g.contains("state = 0") {
        Some(0)
    } else if g.contains("enabled") || g.contains("state = 1") {
        Some(1)
    } else {
        None
    };
    let s = stealth.to_ascii_lowercase();
    let stealth = if s.contains("disabled") || s.contains("is off") {
        Some(false)
    } else if s.contains("enabled") || s.contains("is on") {
        Some(true)
    } else {
        None
    };
    FirewallState { mode, stealth }
}

fn firewall(f: &FirewallFacts) -> Check {
    const ID: &str = "firewall";
    const TITLE: &str = "macOS application firewall";
    match f {
        FirewallFacts::Linux(fw) => linux::firewall_check(fw, LAN_PORT),
        FirewallFacts::Windows(fw) => windows::firewall_check(fw, LAN_PORT),
        FirewallFacts::NotApplicable(os) => Check::new(
            ID,
            TITLE,
            Status::Skip,
            format!("not applicable on {os}; check your own firewall if receivers cannot connect"),
        ),
        FirewallFacts::Unavailable(why) => Check::new(
            ID,
            TITLE,
            Status::Warn,
            format!("could not query the firewall: {why}"),
        )
        .fix("Open System Settings > Network > Firewall to see whether it is on."),
        FirewallFacts::Output { global, stealth } => {
            let state = parse_firewall(global, stealth);
            let stealth_note = match state.stealth {
                Some(true) => "stealth mode is on, which does not affect file sharing",
                Some(false) => "stealth mode is off",
                None => "stealth mode unknown",
            };
            match state.mode {
                Some(0) => Check::new(
                    ID,
                    TITLE,
                    Status::Ok,
                    format!("off; nothing here blocks incoming connections ({stealth_note})"),
                ),
                Some(1) => Check::new(
                    ID,
                    TITLE,
                    Status::Warn,
                    format!("on ({stealth_note}); macOS asks before a new program accepts connections"),
                )
                .details(vec![
                    "The first `share` shows 'Do you want the application \"alchemydrop\" to accept incoming network connections?'. Choose Allow.".into(),
                    "The question can come back after an upgrade, because a new binary counts as a new program.".into(),
                ])
                .fix("If you clicked Deny: System Settings > Network > Firewall > Options, set alchemydrop to 'Allow incoming connections'."),
                Some(_) => Check::new(
                    ID,
                    TITLE,
                    Status::Fail,
                    "'Block all incoming connections' is on; no device can reach a share".into(),
                )
                .fix("Turn off 'Block all incoming connections' in System Settings > Network > Firewall > Options."),
                None => Check::new(
                    ID,
                    TITLE,
                    Status::Warn,
                    "the firewall's answer was not understood".into(),
                )
                .details(vec![
                    format!("--getglobalstate said: {}", global.trim()),
                    format!("--getstealthmode said: {}", stealth.trim()),
                ])
                .fix("Open System Settings > Network > Firewall to see whether it is on."),
            }
        }
    }
}

/// Message shown when nobody else could connect.
pub const ISOLATION_MESSAGE: &str = "No other device reached this laptop; the network may use client isolation (common on guest/corporate Wi-Fi). AlchemyDrop cannot work around this; try a wired network or a different Wi-Fi.";

fn peer(f: &PeerFacts, lan_ip: Option<IpAddr>) -> Check {
    const ID: &str = "peer_reachability";
    const TITLE: &str = "Other devices can reach this computer";
    match f {
        PeerFacts::NotRequested => Check::new(
            ID,
            TITLE,
            Status::Skip,
            "not tested (it needs a second device)".into(),
        )
        .fix("Run `alchemydrop doctor --probe` and open the link it prints on a phone or another laptop."),
        PeerFacts::NoLanIp => Check::new(ID, TITLE, Status::Skip, "no LAN address to test".into()),
        PeerFacts::Hit { peer } => Check::new(
            ID,
            TITLE,
            Status::Ok,
            format!(
                "peer-to-peer traffic works on this network ({peer} reached {})",
                lan_ip.map_or_else(|| "this computer".to_string(), |ip| ip.to_string())
            ),
        ),
        PeerFacts::Timeout { waited_secs } => Check::new(
            ID,
            TITLE,
            Status::Warn,
            format!("nobody connected within {waited_secs} s"),
        )
        .details(vec![ISOLATION_MESSAGE.to_string()])
        .fix("Make sure the other device is on the same Wi-Fi and opened the exact link; if it was, try a wired network or a different Wi-Fi."),
        PeerFacts::Interrupted => Check::new(
            ID,
            TITLE,
            Status::Skip,
            "interrupted before a result".into(),
        ),
        PeerFacts::Error(e) => Check::new(
            ID,
            TITLE,
            Status::Warn,
            format!("the probe could not run: {e}"),
        )
        .fix("Check that the LAN address is still assigned, then try again."),
    }
}

fn disk(f: &DiskFacts) -> Check {
    const ID: &str = "disk_read";
    const TITLE: &str = "Disk read speed";
    match f {
        DiskFacts::NotRequested => Check::new(ID, TITLE, Status::Skip, "not tested".into())
            .fix("Run `alchemydrop doctor --disk /path/to/a/large/file` to measure it."),
        DiskFacts::Error { path, message } => Check::new(
            ID,
            TITLE,
            Status::Fail,
            format!("cannot read {}: {message}", path.display()),
        )
        .fix("Pass an existing, readable regular file with --disk."),
        DiskFacts::Measured {
            path,
            bytes,
            secs,
            reached_end,
        } => {
            #[allow(clippy::cast_precision_loss)] // a speed readout, not an exact count
            let mbps = if *secs > 0.0 {
                *bytes as f64 / 1_000_000.0 / secs
            } else {
                0.0
            };
            let summary = format!(
                "{mbps:.0} MB/s sequential read ({} read in {secs:.1} s)",
                human_bytes(*bytes)
            );
            let details = vec![path.display().to_string()];
            if *reached_end && *bytes < MIN_DISK_TEST_BYTES {
                Check::new(ID, TITLE, Status::Warn, summary)
                    .details(details)
                    .fix("The file is too small for a reliable number (and may come from the OS cache); test with a file of 1 GB or more.")
            } else if mbps < SLOW_DISK_MBPS {
                Check::new(ID, TITLE, Status::Warn, summary)
                    .details(details)
                    .fix("This disk may be slower than the network; share from an internal SSD if you can.")
            } else {
                Check::new(ID, TITLE, Status::Ok, summary).details(details)
            }
        }
    }
}

fn human_bytes(n: u64) -> String {
    #[allow(clippy::cast_precision_loss)] // display only
    let v = n as f64;
    if v >= 1e9 {
        format!("{:.1} GB", v / 1e9)
    } else {
        format!("{:.0} MB", v / 1e6)
    }
}

fn tls(f: &Facts, lan_ip: Option<IpAddr>) -> Check {
    const ID: &str = "tls_identity";
    const TITLE: &str = "TLS identity (--tls)";
    match &f.tls {
        TlsFacts::NotCompiled => Check::new(
            ID,
            TITLE,
            Status::Skip,
            "this build has no TLS support".into(),
        ),
        TlsFacts::NoIdentity { dir } => Check::new(
            ID,
            TITLE,
            Status::Ok,
            "no certificate yet; one is created the first time you run `share --tls`".into(),
        )
        .details(vec![format!("will be stored in {}", dir.display())]),
        TlsFacts::Corrupt(why) => Check::new(
            ID,
            TITLE,
            Status::Fail,
            format!("the stored certificate or key is unusable: {why}"),
        )
        .fix("Run `alchemydrop cert rotate` to create a new identity (old links with fp= stop working)."),
        TlsFacts::Present {
            dir,
            sans,
            not_after,
            dir_mode,
            key_mode,
        } => {
            let mut problems = Vec::new();
            let mut fix = None;
            let mut status = Status::Ok;
            let mut note = |s: &mut Status, text: String, f: Option<&str>| {
                *s = s.max_severity(Status::Warn);
                problems.push(text);
                if fix.is_none() {
                    fix = f.map(str::to_string);
                }
            };
            for (what, mode, want) in [("directory", dir_mode, 0o700), ("private key", key_mode, 0o600)] {
                if let Some(m) = mode {
                    if m & 0o077 != 0 {
                        note(
                            &mut status,
                            format!("the identity {what} is accessible by others (mode {m:o}, expected {want:o})"),
                            Some("Run `chmod 700` on the identity directory and `chmod 600` on key.pem (the next `share --tls` also tightens them)."),
                        );
                    }
                }
            }
            if let Some(ip) = lan_ip {
                if !sans.iter().any(|s| s == &ip.to_string()) {
                    note(
                        &mut status,
                        format!("the certificate does not cover {ip}"),
                        Some("Nothing to do: `share --tls` re-issues it automatically with the same key, so pins stay valid."),
                    );
                }
            }
            let left = not_after - f.now_unix;
            if left <= 0 {
                note(
                    &mut status,
                    "the certificate has expired".into(),
                    Some("Nothing to do: `share --tls` renews it automatically with the same key."),
                );
            } else if left < CERT_RENEW_SECS {
                note(
                    &mut status,
                    format!("the certificate expires in {} day(s)", left / 86_400),
                    Some("Nothing to do: `share --tls` renews it automatically with the same key."),
                );
            }
            let mut details = vec![
                format!("stored in {}", dir.display()),
                format!("covers: {}", sans.join(", ")),
                format!("valid for another {} day(s)", left.max(0) / 86_400),
            ];
            details.extend(problems.iter().cloned());
            let summary = if problems.is_empty() {
                "certificate present, covers the current address, private permissions".to_string()
            } else {
                problems.join("; ")
            };
            let check = Check::new(ID, TITLE, status, summary).details(details);
            match fix {
                Some(fix) => check.fix(fix),
                None => check,
            }
        }
    }
}

fn config(f: &ConfigFacts) -> Check {
    const ID: &str = "config";
    const TITLE: &str = "Configuration";
    match f {
        ConfigFacts::Loaded {
            path,
            from_file,
            entries,
        } => {
            let summary = if *from_file {
                format!("loaded from {}", path.display())
            } else {
                format!(
                    "no config file ({} would be used); built-in defaults apply",
                    path.display()
                )
            };
            let details = entries
                .iter()
                .map(|(k, v)| format!("{k} = {}", v.as_deref().unwrap_or("(default)")))
                .collect();
            Check::new(ID, TITLE, Status::Ok, summary).details(details)
        }
        ConfigFacts::Error { message, path } => Check::new(
            ID,
            TITLE,
            Status::Fail,
            format!("the configuration cannot be used: {message}"),
        )
        .fix(path.as_ref().map_or_else(
            || "Check the config directory (or ALCHEMYDROP_CONFIG_DIR).".to_string(),
            |p| {
                format!(
                    "Fix or delete {}; `alchemydrop config list` shows the keys.",
                    p.display()
                )
            },
        )),
    }
}

fn versions(f: &Facts) -> Check {
    let b = &f.build;
    Check::new(
        "versions",
        "Versions",
        Status::Ok,
        format!(
            "alchemydrop {} ({}, {}), features: {}, {} {}",
            b.version, b.git_hash, b.date, b.features, b.os, b.arch
        ),
    )
}

impl Status {
    /// The more serious of two statuses (`Fail` > `Warn` > `Ok`; `Skip` is neutral).
    pub fn max_severity(self, other: Self) -> Self {
        fn rank(s: Status) -> u8 {
            match s {
                Status::Skip | Status::Ok => 0,
                Status::Warn => 1,
                Status::Fail => 2,
            }
        }
        if rank(other) > rank(self) {
            other
        } else {
            self
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]
pub(crate) mod tests {
    use super::*;
    use crate::doctor::model::Build;
    use alchemydrop_core::net::RawAddr;
    use std::path::PathBuf;

    pub fn build() -> Build {
        Build {
            version: "1.0.0".into(),
            git_hash: "abc123def".into(),
            date: "2026-12-19".into(),
            features: "gui,tls".into(),
            os: "macOS 15.1".into(),
            arch: "aarch64".into(),
        }
    }

    pub fn addr(name: &str, ip: &str) -> RawAddr {
        RawAddr {
            name: name.into(),
            ip: ip.parse().unwrap(),
        }
    }

    /// A healthy laptop on home Wi-Fi.
    pub fn healthy() -> Facts {
        let ip: IpAddr = "192.168.1.20".parse().unwrap();
        Facts {
            addrs: Ok(vec![addr("en0", "192.168.1.20"), addr("utun3", "10.8.0.2")]),
            default_route: Some(ip),
            preferred_iface: None,
            ports: vec![
                PortFact {
                    ip,
                    port: LAN_PORT,
                    state: PortState::Free,
                },
                PortFact {
                    ip: "127.0.0.1".parse().unwrap(),
                    port: ADMIN_PORT,
                    state: PortState::Free,
                },
            ],
            local_reach: Some(Ok(())),
            firewall: FirewallFacts::Output {
                global: "Firewall is disabled. (State = 0)".into(),
                stealth: "Stealth mode disabled".into(),
            },
            peer: PeerFacts::NotRequested,
            disk: DiskFacts::NotRequested,
            tls: TlsFacts::NoIdentity {
                dir: PathBuf::from("/home/u/.config/alchemydrop/identity"),
            },
            config: ConfigFacts::Loaded {
                path: PathBuf::from("/home/u/.config/alchemydrop/config.toml"),
                from_file: false,
                entries: vec![
                    ("iface".into(), None),
                    ("port".into(), Some("48000".into())),
                ],
            },
            build: build(),
            linux: None,
            windows: None,
            now_unix: 1_800_000_000,
        }
    }

    pub fn check<'a>(checks: &'a [Check], id: &str) -> &'a Check {
        checks.iter().find(|c| c.id == id).unwrap()
    }

    fn run(f: &Facts, id: &str) -> Check {
        check(&evaluate(f), id).clone()
    }

    #[test]
    fn a_healthy_machine_has_no_warnings_or_failures() {
        let checks = evaluate(&healthy());
        for c in &checks {
            assert!(
                matches!(c.status, Status::Ok | Status::Skip),
                "{}: {:?} {}",
                c.id,
                c.status,
                c.summary
            );
        }
        assert_eq!(checks.len(), 9);
        assert!(check(&checks, "interfaces").summary.contains("en0"));
    }

    #[test]
    fn a_vpn_interface_chosen_is_a_warning_with_a_fix() {
        let mut f = healthy();
        f.addrs = Ok(vec![addr("utun3", "10.8.0.2")]);
        f.default_route = None;
        let c = run(&f, "interfaces");
        assert_eq!(c.status, Status::Warn);
        assert!(c.summary.contains("VPN"), "{}", c.summary);
        assert!(c.fix.unwrap().contains("--iface"));
    }

    #[test]
    fn no_private_address_fails() {
        let mut f = healthy();
        f.addrs = Ok(vec![addr("en0", "8.8.8.8"), addr("en0", "169.254.1.1")]);
        let c = run(&f, "interfaces");
        assert_eq!(c.status, Status::Fail);
        assert!(c.fix.is_some());
        // dependent checks do not pretend to know the address
        assert_eq!(run(&f, "local_reachability").status, Status::Skip);
    }

    #[test]
    fn ipv6_only_is_a_warning() {
        let mut f = healthy();
        f.addrs = Ok(vec![addr("en0", "fd12::5")]);
        let c = run(&f, "interfaces");
        assert_eq!(c.status, Status::Warn);
        assert!(c.summary.contains("IPv6"));
    }

    #[test]
    fn listing_failure_fails() {
        let mut f = healthy();
        f.addrs = Err("EPERM".into());
        let c = run(&f, "interfaces");
        assert_eq!(c.status, Status::Fail);
        assert!(c.summary.contains("EPERM"));
    }

    #[test]
    fn an_unknown_requested_interface_fails() {
        let mut f = healthy();
        f.preferred_iface = Some("en9".into());
        let c = run(&f, "interfaces");
        assert_eq!(c.status, Status::Fail);
        assert!(c.summary.contains("en9"));
    }

    #[test]
    fn busy_default_port_warns_and_other_errors_fail() {
        let mut f = healthy();
        f.ports[0].state = PortState::InUse;
        let c = run(&f, "ports");
        assert_eq!(c.status, Status::Warn);
        assert!(c.fix.unwrap().contains("--port"));
        f.ports[1].state = PortState::Error("permission denied".into());
        let c = run(&f, "ports");
        assert_eq!(c.status, Status::Fail);
        assert!(c.details.iter().any(|d| d.contains("permission denied")));
    }

    #[test]
    fn local_reachability_failure_blames_a_local_filter() {
        let mut f = healthy();
        f.local_reach = Some(Err("timed out".into()));
        let c = run(&f, "local_reachability");
        assert_eq!(c.status, Status::Fail);
        assert!(c.fix.unwrap().contains("firewall"));
        f.local_reach = None;
        assert_eq!(run(&f, "local_reachability").status, Status::Skip);
    }

    #[test]
    fn firewall_output_variants_are_understood() {
        use FirewallState as S;
        let p = parse_firewall;
        assert_eq!(
            p("Firewall is enabled. (State = 1)", "Stealth mode enabled"),
            S {
                mode: Some(1),
                stealth: Some(true)
            }
        );
        assert_eq!(
            p(
                "Firewall is disabled. (State = 0)",
                "Firewall stealth mode is off"
            ),
            S {
                mode: Some(0),
                stealth: Some(false)
            }
        );
        assert_eq!(
            p(
                "Firewall is blocking all non-essential incoming connections. (State = 2)",
                ""
            ),
            S {
                mode: Some(2),
                stealth: None
            }
        );
        assert_eq!(
            p("???", "???"),
            S {
                mode: None,
                stealth: None
            }
        );
    }

    fn fw(global: &str, stealth: &str) -> Check {
        let mut f = healthy();
        f.firewall = FirewallFacts::Output {
            global: global.into(),
            stealth: stealth.into(),
        };
        run(&f, "firewall")
    }

    #[test]
    fn an_enabled_firewall_explains_the_allow_prompt() {
        let c = fw("Firewall is enabled. (State = 1)", "Stealth mode enabled");
        assert_eq!(c.status, Status::Warn);
        let text = c.details.join(" ");
        assert!(text.contains("accept incoming network connections"));
        assert!(text.contains("upgrade"));
        assert!(c.fix.unwrap().contains("Allow incoming connections"));
    }

    #[test]
    fn a_disabled_firewall_is_ok_and_block_all_fails() {
        assert_eq!(
            fw("Firewall is disabled. (State = 0)", "Stealth mode disabled").status,
            Status::Ok
        );
        let c = fw(
            "Firewall is blocking all non-essential incoming connections. (State = 2)",
            "",
        );
        assert_eq!(c.status, Status::Fail);
    }

    #[test]
    fn firewall_unknown_unavailable_and_other_platforms() {
        assert_eq!(fw("garbled", "garbled").status, Status::Warn);
        let mut f = healthy();
        f.firewall = FirewallFacts::Unavailable("No such file".into());
        assert_eq!(run(&f, "firewall").status, Status::Warn);
        f.firewall = FirewallFacts::NotApplicable("linux".into());
        assert_eq!(run(&f, "firewall").status, Status::Skip);
    }

    #[test]
    fn peer_probe_results() {
        let mut f = healthy();
        f.peer = PeerFacts::Hit {
            peer: "192.168.1.33".parse().unwrap(),
        };
        let c = run(&f, "peer_reachability");
        assert_eq!(c.status, Status::Ok);
        assert!(c
            .summary
            .contains("peer-to-peer traffic works on this network"));

        f.peer = PeerFacts::Timeout { waited_secs: 120 };
        let c = run(&f, "peer_reachability");
        assert_eq!(c.status, Status::Warn);
        assert!(c.details[0].contains("client isolation"));
        assert!(c.details[0].contains("cannot work around"));

        f.peer = PeerFacts::NotRequested;
        let c = run(&f, "peer_reachability");
        assert_eq!(c.status, Status::Skip);
        assert!(c.fix.unwrap().contains("--probe"));
        f.peer = PeerFacts::Error("boom".into());
        assert_eq!(run(&f, "peer_reachability").status, Status::Warn);
        f.peer = PeerFacts::Interrupted;
        assert_eq!(run(&f, "peer_reachability").status, Status::Skip);
        f.peer = PeerFacts::NoLanIp;
        assert_eq!(run(&f, "peer_reachability").status, Status::Skip);
    }

    #[test]
    fn disk_speed_thresholds() {
        let mut f = healthy();
        let measured = |bytes: u64, secs: f64, end: bool| DiskFacts::Measured {
            path: "/tmp/big.bin".into(),
            bytes,
            secs,
            reached_end: end,
        };
        f.disk = measured(3_000_000_000, 3.0, false);
        let c = run(&f, "disk_read");
        assert_eq!(c.status, Status::Ok);
        assert!(c.summary.contains("1000 MB/s"), "{}", c.summary);
        f.disk = measured(30_000_000, 3.0, false);
        assert_eq!(run(&f, "disk_read").status, Status::Warn);
        f.disk = measured(10_000_000, 0.01, true);
        let c = run(&f, "disk_read");
        assert_eq!(c.status, Status::Warn);
        assert!(c.fix.unwrap().contains("too small"));
        f.disk = DiskFacts::Error {
            path: "/nope".into(),
            message: "not found".into(),
        };
        assert_eq!(run(&f, "disk_read").status, Status::Fail);
    }

    fn present(sans: &[&str], not_after: i64, dir_mode: u32, key_mode: u32) -> TlsFacts {
        TlsFacts::Present {
            dir: "/id".into(),
            sans: sans.iter().map(ToString::to_string).collect(),
            not_after,
            dir_mode: Some(dir_mode),
            key_mode: Some(key_mode),
        }
    }

    #[test]
    fn tls_identity_rules() {
        let mut f = healthy();
        let far = f.now_unix + 300 * 86_400;
        f.tls = present(&["192.168.1.20", "laptop.local"], far, 0o700, 0o600);
        let c = run(&f, "tls_identity");
        assert_eq!(c.status, Status::Ok, "{}", c.summary);

        f.tls = present(&["192.168.1.99"], far, 0o700, 0o600);
        let c = run(&f, "tls_identity");
        assert_eq!(c.status, Status::Warn);
        assert!(c.summary.contains("does not cover 192.168.1.20"));

        f.tls = present(&["192.168.1.20"], f.now_unix + 5 * 86_400, 0o700, 0o600);
        assert!(run(&f, "tls_identity").summary.contains("expires in 5 day"));

        f.tls = present(&["192.168.1.20"], f.now_unix - 10, 0o700, 0o600);
        assert!(run(&f, "tls_identity").summary.contains("expired"));

        f.tls = present(&["192.168.1.20"], far, 0o755, 0o644);
        let c = run(&f, "tls_identity");
        assert_eq!(c.status, Status::Warn);
        assert!(c.summary.contains("accessible by others"));

        f.tls = TlsFacts::Corrupt("bad pem".into());
        let c = run(&f, "tls_identity");
        assert_eq!(c.status, Status::Fail);
        assert!(c.fix.unwrap().contains("cert rotate"));

        f.tls = TlsFacts::NotCompiled;
        assert_eq!(run(&f, "tls_identity").status, Status::Skip);
    }

    #[test]
    fn config_rules() {
        let mut f = healthy();
        let c = run(&f, "config");
        assert_eq!(c.status, Status::Ok);
        assert!(c.summary.contains("no config file"));
        assert!(c.details.contains(&"port = 48000".to_string()));
        assert!(c.details.contains(&"iface = (default)".to_string()));
        f.config = ConfigFacts::Error {
            message: "unknown field `prot`".into(),
            path: Some("/c/config.toml".into()),
        };
        let c = run(&f, "config");
        assert_eq!(c.status, Status::Fail);
        assert!(c.fix.unwrap().contains("/c/config.toml"));
    }

    #[test]
    fn the_versions_check_names_the_build() {
        let c = run(&healthy(), "versions");
        assert!(c.summary.contains("1.0.0 (abc123def, 2026-12-19)"));
        assert!(c.summary.contains("features: gui,tls"));
    }

    #[test]
    fn exit_code_follows_failures_only() {
        let mut checks = evaluate(&healthy());
        let report = super::super::model::Report::new(build(), checks.clone());
        assert!(report.ok);
        assert_eq!(report.exit_code(), 0);
        checks.push(Check::new("x", "X", Status::Warn, "meh".into()));
        assert_eq!(
            super::super::model::Report::new(build(), checks.clone()).exit_code(),
            0
        );
        checks.push(Check::new("y", "Y", Status::Fail, "bad".into()));
        let report = super::super::model::Report::new(build(), checks);
        assert!(!report.ok);
        assert_eq!(report.exit_code(), 1);
        assert!(report.render_text().contains("❌ Y: bad"));
    }
}

//! `alchemydrop doctor`: read-only diagnostics of the network and environment.
//!
//! Each check explains what it found and, when something is off, gives a
//! one-line fix. Doctor **only diagnoses**: it never changes a firewall or
//! network setting, and it never tries to work around client isolation.
//!
//! * [`model`] the facts, checks and report types;
//! * [`checks`] the rules (pure; unit-tested with injected facts);
//! * [`system`] reads the facts from this computer;
//! * [`probe`] the `--probe` listener that waits for a second device;
//! * [`disk`] the `--disk` read-speed test;
//! * [`linux`] the Linux additions (ufw/firewalld, WebKitGTK, WSL);
//! * [`windows`] the Windows additions (Defender Firewall profile, WebView2,
//!   VPN adapters, identity folder permissions).

pub mod checks;
pub mod disk;
pub mod linux;
pub mod model;
pub mod probe;
pub mod system;
pub mod windows;

use crate::{cli::DoctorArgs, error::CliError};
use alchemydrop_core::{net, util};
use model::{DiskFacts, Facts, PeerFacts, Report};
use std::{collections::HashSet, io::IsTerminal, net::IpAddr, time::SystemTime};
use tokio_util::sync::CancellationToken;

/// Runs the diagnostics, prints the report and returns the exit status.
pub fn execute(runtime: &tokio::runtime::Runtime, args: &DoctorArgs) -> Result<(), CliError> {
    let facts = runtime.block_on(gather(args));
    let report = Report::new(facts.build.clone(), checks::evaluate(&facts));
    if args.json {
        println!("{}", report.render_json());
    } else {
        print!("{}", report.render_text());
    }
    match report.exit_code() {
        0 => Ok(()),
        code => Err(CliError::Quiet(code)),
    }
}

/// Where chatter for the person at the keyboard goes: stderr in `--json` mode
/// so stdout stays machine-readable.
fn say(json: bool, text: &str) {
    if json {
        eprintln!("{text}");
    } else {
        println!("{text}");
    }
}

async fn gather(args: &DoctorArgs) -> Facts {
    let addrs = net::list_addrs().map_err(|e| e.to_string());
    let default_route = net::default_route_ip();
    let mut facts = Facts {
        addrs,
        default_route,
        preferred_iface: args.iface.clone(),
        ports: Vec::new(),
        local_reach: None,
        firewall: system::firewall(),
        peer: PeerFacts::NotRequested,
        disk: DiskFacts::NotRequested,
        tls: system::tls(),
        config: system::config(),
        build: system::build(),
        linux: system::linux(),
        windows: system::windows(),
        now_unix: i64::try_from(util::unix_secs(SystemTime::now())).unwrap_or(i64::MAX),
    };
    let lan_ip = checks::select(&facts).ok().map(|s| s.chosen.ip);
    facts.ports = system::port_checks(lan_ip);
    facts.local_reach = lan_ip.map(system::local_reachability);

    if let Some(path) = &args.disk {
        let path = path.clone();
        facts.disk = tokio::task::spawn_blocking(move || disk::measure(&path))
            .await
            .unwrap_or_else(|e| DiskFacts::Error {
                path: args.disk.clone().unwrap_or_default(),
                message: e.to_string(),
            });
    }
    if args.probe {
        facts.peer = match lan_ip {
            Some(ip) => run_probe(ip, args.json).await,
            None => PeerFacts::NoLanIp,
        };
    }
    facts
}

/// Starts the probe, shows the link and QR, and waits for a second device.
async fn run_probe(ip: IpAddr, json: bool) -> PeerFacts {
    let probe = match probe::Probe::bind(ip, checks::LAN_PORT).await {
        Ok(p) => p,
        Err(e) => return PeerFacts::Error(e.to_string()),
    };
    let url = probe.url();
    say(
        json,
        &format!(
            "Peer test: open this link on ANOTHER device (phone or laptop) on the same network:\n\n  {url}\n"
        ),
    );
    if !json && std::io::stdout().is_terminal() {
        for line in crate::plain::qr_lines(&url) {
            println!("{line}");
        }
    }
    say(
        json,
        &format!(
            "Waiting up to {} s (Ctrl+C to skip)...\n",
            probe::WAIT.as_secs()
        ),
    );
    let own: HashSet<IpAddr> = net::list_addrs()
        .map(|a| a.into_iter().map(|x| x.ip).collect())
        .unwrap_or_default();
    let cancel = CancellationToken::new();
    let interrupt = cancel.clone();
    let watcher = tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        interrupt.cancel();
    });
    let outcome = probe.wait_for_peer(&own, probe::WAIT, &cancel).await;
    watcher.abort();
    match outcome {
        probe::Outcome::Hit(peer) => PeerFacts::Hit { peer },
        probe::Outcome::Timeout => PeerFacts::Timeout {
            waited_secs: probe::WAIT.as_secs(),
        },
        probe::Outcome::Cancelled => PeerFacts::Interrupted,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]
mod tests;

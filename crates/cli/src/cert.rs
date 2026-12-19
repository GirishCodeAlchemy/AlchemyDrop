//! `alchemydrop cert show | rotate`: the `--tls` device identity.

use crate::{cli::CertAction, error::CliError};
use alchemydrop_core::{
    context, net,
    tls::{IdentityInfo, IdentityRequest, Store},
    util,
};
use std::{
    io::{BufRead, IsTerminal, Write},
    net::IpAddr,
    time::{Duration, SystemTime},
};

fn runtime_error(e: impl std::fmt::Display) -> CliError {
    CliError::Runtime(anyhow::anyhow!("{e}"))
}

/// Runs a `cert` subcommand.
pub fn execute(action: &CertAction) -> Result<(), CliError> {
    let store = Store::default_location().map_err(runtime_error)?;
    match action {
        CertAction::Show => show(&store),
        CertAction::Rotate { yes } => rotate(&store, *yes),
    }
}

fn show(store: &Store) -> Result<(), CliError> {
    if let Some(info) = store.show().map_err(runtime_error)? {
        print_info(&info);
    } else {
        println!(
            "No device certificate yet. It is created the first time you run \
             `alchemydrop share --tls`.\nLocation: {}",
            store.dir().display()
        );
    }
    Ok(())
}

fn when(secs: i64) -> String {
    let t = if secs >= 0 {
        SystemTime::UNIX_EPOCH + Duration::from_secs(secs.unsigned_abs())
    } else {
        SystemTime::UNIX_EPOCH
    };
    util::http_date(t)
}

fn print_info(info: &IdentityInfo) {
    println!("Certificate SHA-256 (compare this in the browser's certificate viewer):");
    println!("  {}", info.cert_sha256_colon());
    println!("  short: {}", info.cert_short());
    println!("Public key (SPKI) SHA-256, base64url (the pin in share links, `fp=`):");
    println!("  {}", info.spki_b64url());
    println!("Names and addresses: {}", info.sans.join(", "));
    println!(
        "Valid: {} until {}",
        when(info.not_before),
        when(info.not_after)
    );
    println!("Location: {}", info.dir.display());
}

/// What the certificate must cover when it is (re)created outside `share`.
fn request_parts() -> (IpAddr, Vec<IpAddr>, String) {
    let lan: Vec<IpAddr> = net::list_addrs()
        .map(|a| {
            a.into_iter()
                .map(|x| x.ip)
                .filter(|ip| net::is_private_lan(*ip))
                .collect()
        })
        .unwrap_or_default();
    let primary = net::default_route_ip()
        .or_else(|| lan.first().copied())
        .unwrap_or(IpAddr::from([127, 0, 0, 1]));
    (primary, lan, context::host_name())
}

fn confirm() -> Result<bool, CliError> {
    print!("Type 'yes' to rotate the device certificate: ");
    std::io::stdout().flush().map_err(runtime_error)?;
    let mut line = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut line)
        .map_err(runtime_error)?;
    Ok(line.trim().eq_ignore_ascii_case("yes"))
}

fn rotate(store: &Store, yes: bool) -> Result<(), CliError> {
    println!(
        "Rotating creates a NEW key and certificate.\n\
         - Share links that carry the old fingerprint (`fp=`) will fail with a pin mismatch.\n\
         - Browsers that accepted the old certificate will show a fresh warning."
    );
    if !yes {
        if !std::io::stdin().is_terminal() {
            return Err(CliError::Usage(
                "refusing to rotate without confirmation; pass --yes in scripts".into(),
            ));
        }
        if !confirm()? {
            println!("Cancelled; nothing changed.");
            return Ok(());
        }
    }
    let (primary, lan, host) = request_parts();
    let identity = store
        .rotate(
            &IdentityRequest {
                required_ip: primary,
                lan_ips: &lan,
                hostname: &host,
            },
            SystemTime::now(),
        )
        .map_err(runtime_error)?;
    println!("New device certificate created.");
    print_info(identity.info());
    Ok(())
}

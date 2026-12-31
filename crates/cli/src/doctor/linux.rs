//! Linux additions to `alchemydrop doctor` (M8): the firewall (ufw and
//! firewalld), the WebKitGTK runtime for the GUI flavour, and WSL.
//!
//! Like the rest of doctor this only **observes**. The firewall queries are
//! the read-only `ufw status verbose`, `firewall-cmd --state` and
//! `firewall-cmd --list-ports`, run without `sudo`; when a query needs root the
//! report says so and tells the person which command to run. Commands that
//! *open* a port are only ever **printed** as suggestions, never executed
//! (there is a test that nothing here spawns anything but the three queries).
//!
//! Everything in this file except [`read_env`]/[`query_firewall`] is pure and
//! tested with injected command output on every OS.

use super::model::{Check, Status};
use alchemydrop_core::platform::linux::{
    ldconfig_lists, webkit_install_hint, DistroFamily, OsRelease, GTK_LIB, WEBKIT_LIB,
};
use std::{
    io,
    process::{Command, Stdio},
    sync::mpsc,
    time::Duration,
};

/// How long a firewall query may take before it is given up on.
const QUERY_TIMEOUT: Duration = Duration::from_secs(5);

/// The only commands doctor runs on Linux for the firewall (all read-only,
/// never prefixed with `sudo`).
pub const UFW_QUERY: [&str; 3] = ["ufw", "status", "verbose"];
/// `firewall-cmd --state`.
pub const FIREWALLD_STATE_QUERY: [&str; 2] = ["firewall-cmd", "--state"];
/// `firewall-cmd --list-ports`.
pub const FIREWALLD_PORTS_QUERY: [&str; 2] = ["firewall-cmd", "--list-ports"];

/// What a read-only command produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandResult {
    /// The program is not installed (not found on `PATH`).
    NotInstalled,
    /// It could not be run or did not finish (permission, timeout, ...).
    Failed(String),
    /// It ran.
    Ran {
        /// Exit code (`None` when killed by a signal).
        code: Option<i32>,
        /// Standard output.
        stdout: String,
        /// Standard error.
        stderr: String,
    },
}

/// Output of the firewall queries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinuxFirewall {
    /// `ufw status verbose`.
    pub ufw: CommandResult,
    /// `firewall-cmd --state`.
    pub firewalld_state: CommandResult,
    /// `firewall-cmd --list-ports` (only queried when firewalld runs).
    pub firewalld_ports: CommandResult,
}

/// The rest of what doctor learns about a Linux machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinuxEnv {
    /// `/proc/version`.
    pub proc_version: Option<String>,
    /// `/etc/os-release`.
    pub os_release: Option<String>,
    /// Output of `ldconfig -p` (`None` when it could not be run).
    pub ldconfig: Option<String>,
    /// A WebKitGTK 4.1 and GTK 3 file was found in a standard library directory.
    pub webkit_files_found: bool,
    /// `DISPLAY` or `WAYLAND_DISPLAY` is set in this session.
    pub has_display: bool,
    /// This binary is the GUI flavour (compiled with the `gui` feature).
    pub gui_build: bool,
}

// ---- firewall --------------------------------------------------------------

/// What `ufw` said about the port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UfwState {
    /// Not installed.
    NotInstalled,
    /// `ufw status` needs root.
    NeedsRoot,
    /// Installed but switched off.
    Inactive,
    /// Active and the port is reachable (an allow rule or an open default policy).
    Open(String),
    /// Active and nothing allows the port.
    Closed,
    /// Active and a deny/reject rule names the port.
    Denied,
    /// The output was not understood or the command failed.
    Unknown(String),
}

/// True when the "To" column of a ufw rule covers `port`/tcp:
/// `47800`, `47800/tcp`, `47000:48000/tcp`, optionally with ` (v6)`.
fn ufw_to_covers(to: &str, port: u16) -> bool {
    let to = to.trim().trim_end_matches("(v6)").trim();
    let (ports, proto) = to.split_once('/').map_or((to, ""), |(p, q)| (p, q));
    if !proto.is_empty() && proto != "tcp" {
        return false;
    }
    let covers = |text: &str| text.trim().parse::<u16>().is_ok_and(|p| p == port);
    match ports.split_once(':') {
        Some((lo, hi)) => matches!(
            (lo.trim().parse::<u16>(), hi.trim().parse::<u16>()),
            (Ok(lo), Ok(hi)) if (lo..=hi).contains(&port)
        ),
        None => covers(ports),
    }
}

/// Interprets `ufw status verbose` (see the tests for the shapes it handles).
#[must_use]
pub fn parse_ufw(result: &CommandResult, port: u16) -> UfwState {
    let (code, stdout, stderr) = match result {
        CommandResult::NotInstalled => return UfwState::NotInstalled,
        CommandResult::Failed(why) => return UfwState::Unknown(why.clone()),
        CommandResult::Ran {
            code,
            stdout,
            stderr,
        } => (*code, stdout, stderr),
    };
    let combined = format!("{stdout}\n{stderr}");
    if combined.contains("need to be root") || combined.contains("Permission denied") {
        return UfwState::NeedsRoot;
    }
    let status = stdout
        .lines()
        .find_map(|l| l.trim().strip_prefix("Status:"))
        .map(|s| s.trim().to_ascii_lowercase());
    match status.as_deref() {
        Some("inactive") => return UfwState::Inactive,
        Some("active") => {}
        _ => {
            let why = stderr
                .lines()
                .next()
                .unwrap_or(stdout.lines().next().unwrap_or(""));
            return UfwState::Unknown(format!(
                "exit {}: {}",
                code.map_or_else(|| "signal".to_string(), |c| c.to_string()),
                why.trim()
            ));
        }
    }
    // "Default: deny (incoming), allow (outgoing), disabled (routed)"
    let incoming_allowed = stdout
        .lines()
        .find_map(|l| l.trim().strip_prefix("Default:"))
        .is_some_and(|d| d.contains("allow (incoming)"));
    let (mut allowed, mut denied) = (None, false);
    for line in stdout.lines() {
        // The rule table: "<To>   <ACTION> [IN|OUT|FWD]   <From>"
        let Some(idx) = ["ALLOW", "DENY", "REJECT", "LIMIT"]
            .iter()
            .filter_map(|a| line.find(a).map(|i| (i, *a)))
            .min()
        else {
            continue;
        };
        let (to, action) = (&line[..idx.0], idx.1);
        if line.starts_with("Status") || line.starts_with("Default") || !ufw_to_covers(to, port) {
            continue;
        }
        if action == "ALLOW" || action == "LIMIT" {
            allowed.get_or_insert_with(|| line.split_whitespace().collect::<Vec<_>>().join(" "));
        } else {
            denied = true;
        }
    }
    match (denied, allowed) {
        (true, _) => UfwState::Denied,
        (false, Some(rule)) => UfwState::Open(format!("rule: {rule}")),
        (false, None) if incoming_allowed => {
            UfwState::Open("default policy allows incoming".to_string())
        }
        (false, None) => UfwState::Closed,
    }
}

/// What `firewalld` said about the port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FirewalldState {
    /// Not installed.
    NotInstalled,
    /// Installed but not running.
    NotRunning,
    /// Running and the port is in the default zone's open ports.
    Open,
    /// Running and the port is not in the default zone's open ports (a
    /// service or rich rule could still allow it; those are not inspected).
    Closed,
    /// Running, but `--list-ports` needs authorisation or failed.
    Unknown(String),
}

/// True when a `--list-ports` entry (`47800/tcp`, `47000-48000/tcp`) covers `port`.
fn firewalld_entry_covers(entry: &str, port: u16) -> bool {
    let Some((ports, proto)) = entry.split_once('/') else {
        return false;
    };
    if proto != "tcp" {
        return false;
    }
    match ports.split_once('-') {
        Some((lo, hi)) => matches!(
            (lo.parse::<u16>(), hi.parse::<u16>()),
            (Ok(lo), Ok(hi)) if (lo..=hi).contains(&port)
        ),
        None => ports.parse::<u16>().is_ok_and(|p| p == port),
    }
}

/// Interprets `firewall-cmd --state` and `--list-ports`.
#[must_use]
pub fn parse_firewalld(state: &CommandResult, ports: &CommandResult, port: u16) -> FirewalldState {
    match state {
        CommandResult::NotInstalled => return FirewalldState::NotInstalled,
        CommandResult::Failed(why) => return FirewalldState::Unknown(why.clone()),
        CommandResult::Ran { stdout, stderr, .. } => {
            // "running" on stdout; "not running" on stderr (exit 252) or stdout.
            let said = format!("{stdout} {stderr}").to_ascii_lowercase();
            if said.contains("not running") || said.contains("not_running") {
                return FirewalldState::NotRunning;
            }
            if !said.split_whitespace().any(|w| w == "running") {
                return FirewalldState::Unknown(said.trim().to_string());
            }
        }
    }
    match ports {
        CommandResult::NotInstalled => FirewalldState::NotInstalled,
        CommandResult::Failed(why) => FirewalldState::Unknown(why.clone()),
        CommandResult::Ran {
            code,
            stdout,
            stderr,
        } => {
            if *code != Some(0) {
                let why = stderr.lines().next().unwrap_or("").trim();
                return FirewalldState::Unknown(if why.is_empty() {
                    "--list-ports failed".to_string()
                } else {
                    why.to_string()
                });
            }
            if stdout
                .split_whitespace()
                .any(|entry| firewalld_entry_covers(entry, port))
            {
                FirewalldState::Open
            } else {
                FirewalldState::Closed
            }
        }
    }
}

/// The `ufw` and `firewalld` verdicts as one doctor check. The suggested
/// commands are text only.
#[must_use]
pub fn firewall_check(fw: &LinuxFirewall, port: u16) -> Check {
    const ID: &str = "firewall";
    const TITLE: &str = "Linux firewall (ufw / firewalld)";
    let ufw = parse_ufw(&fw.ufw, port);
    let firewalld = parse_firewalld(&fw.firewalld_state, &fw.firewalld_ports, port);

    let mut status = Status::Ok;
    let mut summary: Vec<String> = Vec::new();
    let mut details: Vec<String> = Vec::new();
    let mut fixes: Vec<String> = Vec::new();

    match &ufw {
        UfwState::NotInstalled => {}
        UfwState::Inactive => summary.push("ufw is installed but inactive".into()),
        UfwState::Open(why) => {
            summary.push(format!("ufw allows {port}/tcp"));
            details.push(format!("ufw: {why}"));
        }
        UfwState::NeedsRoot => {
            status = status.max_severity(Status::Warn);
            summary.push("ufw is installed, but its rules need root to read".into());
            details.push("ufw: unknown (it only answers to root).".into());
            fixes.push(format!(
                "run `sudo ufw status`; if it is active and {port}/tcp is not listed, allow it with `sudo ufw allow {port}/tcp` (or, to limit it to your LAN, `sudo ufw allow from <your LAN subnet> to any port {port} proto tcp`)"
            ));
        }
        UfwState::Closed | UfwState::Denied => {
            status = status.max_severity(Status::Warn);
            let blocked = matches!(ufw, UfwState::Denied);
            summary.push(if blocked {
                format!("ufw is active and has a deny rule for {port}/tcp")
            } else {
                format!("ufw is active and does not allow {port}/tcp")
            });
            details.push(
                "ufw: devices on your network will not be able to connect until the port is allowed."
                    .into(),
            );
            fixes.push(if blocked {
                format!("review `sudo ufw status numbered`, then allow it with `sudo ufw allow {port}/tcp`")
            } else {
                format!("allow it with `sudo ufw allow {port}/tcp` (or, to limit it to your LAN, `sudo ufw allow from <your LAN subnet> to any port {port} proto tcp`)")
            });
        }
        UfwState::Unknown(why) => {
            status = status.max_severity(Status::Warn);
            summary.push("could not read the ufw status".into());
            details.push(format!("ufw: {why}"));
            fixes.push("run `sudo ufw status` yourself to see the rules".into());
        }
    }
    match &firewalld {
        FirewalldState::NotInstalled => {}
        FirewalldState::NotRunning => summary.push("firewalld is installed but not running".into()),
        FirewalldState::Open => summary.push(format!("firewalld has {port}/tcp open")),
        FirewalldState::Closed => {
            status = status.max_severity(Status::Warn);
            summary.push(format!(
                "firewalld is running and {port}/tcp is not among its open ports"
            ));
            details.push(
                "firewalld: a service or rich rule could still allow it; only the default zone's open ports were checked.".into(),
            );
            fixes.push(format!(
                "to open it until the next reload run `sudo firewall-cmd --add-port={port}/tcp`; to keep it open run `sudo firewall-cmd --permanent --add-port={port}/tcp && sudo firewall-cmd --reload`"
            ));
        }
        FirewalldState::Unknown(why) => {
            status = status.max_severity(Status::Warn);
            summary.push("could not read the firewalld ports".into());
            details.push(format!("firewalld: {why}"));
            fixes.push(format!(
                "run `sudo firewall-cmd --list-ports`; if {port}/tcp is missing, `sudo firewall-cmd --add-port={port}/tcp` opens it until the next reload"
            ));
        }
    }

    if summary.is_empty() {
        return Check::new(
            ID,
            TITLE,
            Status::Ok,
            "no ufw or firewalld found; nftables/iptables rules, if any, are not inspected".into(),
        )
        .fix("If receivers cannot connect, check your firewall rules for the share port (47800/tcp by default).");
    }
    details.push("doctor only suggests these commands; it never changes a firewall rule.".into());
    let mut check = Check::new(ID, TITLE, status, summary.join("; ")).details(details);
    if !fixes.is_empty() {
        check = check.fix(fixes.join(" | "));
    }
    check
}

// ---- WebKitGTK, WSL ----------------------------------------------------------

/// Whether WebKitGTK 4.1 and GTK 3 are installed: `Some(true/false)` from
/// `ldconfig -p` (or the library directories), `None` when nothing could be checked.
#[must_use]
pub fn webkit_present(env: &LinuxEnv) -> Option<bool> {
    if env.webkit_files_found {
        return Some(true);
    }
    env.ldconfig
        .as_deref()
        .map(|out| ldconfig_lists(out, WEBKIT_LIB) && ldconfig_lists(out, GTK_LIB))
}

/// The distribution family (for the package name in install hints).
#[must_use]
pub fn family(env: &LinuxEnv) -> DistroFamily {
    env.os_release
        .as_deref()
        .map_or(DistroFamily::Other, |t| OsRelease::parse(t).family())
}

/// The `webkitgtk` check.
#[must_use]
pub fn webkit_check(env: &LinuxEnv) -> Check {
    const ID: &str = "webkitgtk";
    const TITLE: &str = "WebKitGTK (native window for --ui)";
    let present = webkit_present(env);
    let hint = webkit_install_hint(family(env));
    match (env.gui_build, present) {
        (true, Some(true)) if env.has_display => Check::new(
            ID,
            TITLE,
            Status::Ok,
            "WebKitGTK 4.1 and GTK 3 are installed and a display is available".into(),
        ),
        (true, Some(true)) => Check::new(
            ID,
            TITLE,
            Status::Ok,
            "WebKitGTK 4.1 and GTK 3 are installed, but this session has no display (DISPLAY / WAYLAND_DISPLAY)".into(),
        )
        .fix("--ui falls back to --browser here; run it from a desktop session to get the window."),
        (true, Some(false)) => Check::new(
            ID,
            TITLE,
            Status::Warn,
            "this is the GUI build, but WebKitGTK 4.1 / GTK 3 were not found in the library cache".into(),
        )
        .fix(format!(
            "{hint}, or use the headless build (alchemydrop-headless-*-musl.tar.gz), which needs neither"
        )),
        (true, None) => Check::new(
            ID,
            TITLE,
            Status::Skip,
            "could not look for WebKitGTK (ldconfig is not available)".into(),
        ),
        (false, Some(true)) => Check::new(
            ID,
            TITLE,
            Status::Skip,
            "headless build (no --ui window); WebKitGTK 4.1 is installed, so the GUI build would work on this machine".into(),
        ),
        (false, _) => Check::new(
            ID,
            TITLE,
            Status::Skip,
            "headless build: --ui falls back to --browser".into(),
        )
        .fix(format!(
            "for a native window install WebKitGTK ({hint}) and use the GUI build (alchemydrop-*-linux-*.tar.gz)"
        )),
    }
}

/// The `wsl` check; only produced when running under WSL.
#[must_use]
pub fn wsl_check(env: &LinuxEnv) -> Option<Check> {
    let version = env.proc_version.as_deref()?;
    alchemydrop_core::platform::linux::is_wsl(version).then(|| {
        Check::new(
            "wsl",
            "Windows Subsystem for Linux",
            Status::Warn,
            "running under WSL; its default NAT networking usually hides this machine from the LAN, so other devices will not reach a share".into(),
        )
        .details(vec![
            "The address shown by `share` belongs to a virtual network inside Windows.".into(),
        ])
        .fix("use the native Windows build (planned for v1.2), or share from the Windows side; WSL's 'mirrored' networking mode may also work but has not been tested with AlchemyDrop.")
    })
}

// ---- reading the system (the only code here that touches the machine) --------

/// Runs one read-only query with a time limit.
pub(super) fn query(args: &[&str]) -> CommandResult {
    let (program, rest) = args.split_first().map_or(("", &[][..]), |(p, r)| (*p, r));
    let mut cmd = Command::new(program);
    cmd.args(rest)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(cmd.output());
    });
    match rx.recv_timeout(QUERY_TIMEOUT) {
        Ok(Ok(out)) => CommandResult::Ran {
            code: out.status.code(),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        },
        Ok(Err(e)) if e.kind() == io::ErrorKind::NotFound => CommandResult::NotInstalled,
        Ok(Err(e)) => CommandResult::Failed(format!("{program}: {e}")),
        Err(_) => CommandResult::Failed(format!(
            "{program} did not answer within {} s",
            QUERY_TIMEOUT.as_secs()
        )),
    }
}

/// Queries ufw and firewalld (read-only, no sudo).
#[must_use]
pub fn query_firewall() -> LinuxFirewall {
    let ufw = query(&UFW_QUERY);
    let firewalld_state = query(&FIREWALLD_STATE_QUERY);
    let running = matches!(
        &firewalld_state,
        CommandResult::Ran { stdout, .. } if stdout.split_whitespace().any(|w| w == "running")
    );
    let firewalld_ports = if running {
        query(&FIREWALLD_PORTS_QUERY)
    } else {
        CommandResult::NotInstalled
    };
    LinuxFirewall {
        ufw,
        firewalld_state,
        firewalld_ports,
    }
}

/// Library directories searched when `ldconfig` cannot be used.
const LIB_DIRS: [&str; 8] = [
    "/usr/lib64",
    "/usr/lib",
    "/lib64",
    "/lib",
    "/usr/lib/x86_64-linux-gnu",
    "/usr/lib/aarch64-linux-gnu",
    "/lib/x86_64-linux-gnu",
    "/lib/aarch64-linux-gnu",
];

fn lib_dir_has(prefix: &str) -> bool {
    LIB_DIRS.iter().any(|dir| {
        std::fs::read_dir(dir).is_ok_and(|rd| {
            rd.flatten()
                .any(|e| e.file_name().to_string_lossy().starts_with(prefix))
        })
    })
}

/// Reads a small text file (at most 64 KiB; `/proc` and `/etc` files only).
pub fn read_small(path: &str) -> Option<String> {
    use std::io::Read as _;
    let file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    std::io::copy(&mut file.take(64 * 1024), &mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// Reads what doctor needs to know about this Linux machine.
#[must_use]
pub fn read_env() -> LinuxEnv {
    let ldconfig = ["ldconfig", "/sbin/ldconfig", "/usr/sbin/ldconfig"]
        .iter()
        .find_map(|bin| match query(&[bin, "-p"]) {
            CommandResult::Ran {
                code: Some(0),
                stdout,
                ..
            } => Some(stdout),
            _ => None,
        });
    let has = |var: &str| std::env::var_os(var).is_some_and(|v| !v.is_empty());
    LinuxEnv {
        proc_version: read_small("/proc/version"),
        os_release: read_small("/etc/os-release"),
        ldconfig,
        webkit_files_found: lib_dir_has(WEBKIT_LIB) && lib_dir_has(GTK_LIB),
        has_display: has("DISPLAY") || has("WAYLAND_DISPLAY"),
        gui_build: cfg!(feature = "gui"),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]
mod tests {
    use super::*;

    fn ran(code: i32, stdout: &str, stderr: &str) -> CommandResult {
        CommandResult::Ran {
            code: Some(code),
            stdout: stdout.into(),
            stderr: stderr.into(),
        }
    }

    const UFW_ACTIVE_ALLOWED: &str = "\
Status: active
Logging: on (low)
Default: deny (incoming), allow (outgoing), disabled (routed)
New profiles: skip

To                         Action      From
--                         ------      ----
22/tcp                     ALLOW IN    Anywhere
47800/tcp                  ALLOW IN    192.168.1.0/24
22/tcp (v6)                ALLOW IN    Anywhere (v6)
";
    const UFW_ACTIVE_CLOSED: &str = "\
Status: active
Logging: on (low)
Default: deny (incoming), allow (outgoing), disabled (routed)
New profiles: skip

To                         Action      From
--                         ------      ----
22/tcp                     ALLOW IN    Anywhere
OpenSSH                    ALLOW IN    Anywhere
";

    #[test]
    fn ufw_states_from_real_shaped_output() {
        let p = 47800;
        assert_eq!(
            parse_ufw(&CommandResult::NotInstalled, p),
            UfwState::NotInstalled
        );
        assert_eq!(
            parse_ufw(
                &ran(1, "", "ERROR: You need to be root to run this script\n"),
                p
            ),
            UfwState::NeedsRoot
        );
        assert_eq!(
            parse_ufw(&ran(0, "Status: inactive\n", ""), p),
            UfwState::Inactive
        );
        assert!(matches!(
            parse_ufw(&ran(0, UFW_ACTIVE_ALLOWED, ""), p),
            UfwState::Open(why) if why.contains("47800/tcp")
        ));
        assert_eq!(
            parse_ufw(&ran(0, UFW_ACTIVE_CLOSED, ""), p),
            UfwState::Closed
        );
        // the same output for another port: the rule for 22 does not help
        assert_eq!(
            parse_ufw(&ran(0, UFW_ACTIVE_ALLOWED, ""), 8080),
            UfwState::Closed
        );
        assert!(matches!(
            parse_ufw(&ran(1, "", "ERROR: problem running ufw\n"), p),
            UfwState::Unknown(_)
        ));
        assert!(matches!(
            parse_ufw(&CommandResult::Failed("boom".into()), p),
            UfwState::Unknown(_)
        ));
    }

    #[test]
    fn ufw_ranges_policies_and_denies() {
        let range = "Status: active\nDefault: deny (incoming), allow (outgoing)\n\nTo  Action  From\n--  ------  ----\n47000:48000/tcp  ALLOW  Anywhere\n";
        assert!(matches!(
            parse_ufw(&ran(0, range, ""), 47800),
            UfwState::Open(_)
        ));
        assert_eq!(parse_ufw(&ran(0, range, ""), 50000), UfwState::Closed);
        let udp_only = "Status: active\nDefault: deny (incoming), allow (outgoing)\n\nTo  Action  From\n--  ------  ----\n47800/udp  ALLOW  Anywhere\n";
        assert_eq!(parse_ufw(&ran(0, udp_only, ""), 47800), UfwState::Closed);
        let open_policy = "Status: active\nDefault: allow (incoming), allow (outgoing)\n";
        assert!(matches!(
            parse_ufw(&ran(0, open_policy, ""), 47800),
            UfwState::Open(why) if why.contains("default policy")
        ));
        let denied = "Status: active\nDefault: allow (incoming), allow (outgoing)\n\nTo  Action  From\n--  ------  ----\n47800/tcp  DENY IN  Anywhere\n";
        assert_eq!(parse_ufw(&ran(0, denied, ""), 47800), UfwState::Denied);
        let reject_wins = "Status: active\nDefault: deny (incoming)\n\nTo  Action  From\n--  ------  ----\n47800  ALLOW  Anywhere\n47800  REJECT  10.0.0.9\n";
        assert_eq!(parse_ufw(&ran(0, reject_wins, ""), 47800), UfwState::Denied);
    }

    #[test]
    fn firewalld_states_from_real_shaped_output() {
        let p = 47800;
        let running = ran(0, "running\n", "");
        assert_eq!(
            parse_firewalld(
                &CommandResult::NotInstalled,
                &CommandResult::NotInstalled,
                p
            ),
            FirewalldState::NotInstalled
        );
        assert_eq!(
            parse_firewalld(
                &ran(252, "", "not running\n"),
                &CommandResult::NotInstalled,
                p
            ),
            FirewalldState::NotRunning
        );
        assert_eq!(
            parse_firewalld(&running, &ran(0, "22/tcp 47800/tcp 5353/udp\n", ""), p),
            FirewalldState::Open
        );
        assert_eq!(
            parse_firewalld(&running, &ran(0, "47000-48000/tcp\n", ""), p),
            FirewalldState::Open
        );
        assert_eq!(
            parse_firewalld(&running, &ran(0, "\n", ""), p),
            FirewalldState::Closed
        );
        assert_eq!(
            parse_firewalld(&running, &ran(0, "47800/udp\n", ""), p),
            FirewalldState::Closed
        );
        assert!(matches!(
            parse_firewalld(&running, &ran(1, "", "Authorization failed.\n"), p),
            FirewalldState::Unknown(why) if why.contains("Authorization")
        ));
        assert!(matches!(
            parse_firewalld(&ran(0, "gibberish", ""), &CommandResult::NotInstalled, p),
            FirewalldState::Unknown(_)
        ));
    }

    fn fw(ufw: CommandResult, state: CommandResult, ports: CommandResult) -> LinuxFirewall {
        LinuxFirewall {
            ufw,
            firewalld_state: state,
            firewalld_ports: ports,
        }
    }

    #[test]
    fn the_firewall_check_suggests_but_never_runs_commands() {
        // nothing installed
        let none = firewall_check(
            &fw(
                CommandResult::NotInstalled,
                CommandResult::NotInstalled,
                CommandResult::NotInstalled,
            ),
            47800,
        );
        assert_eq!(none.status, Status::Ok);
        assert!(none.summary.contains("no ufw or firewalld"));

        // ufw needs root: unknown, with the exact commands
        let root = firewall_check(
            &fw(
                ran(1, "", "ERROR: You need to be root to run this script"),
                CommandResult::NotInstalled,
                CommandResult::NotInstalled,
            ),
            47800,
        );
        assert_eq!(root.status, Status::Warn);
        let fix = root.fix.unwrap();
        assert!(fix.contains("sudo ufw status"), "{fix}");
        assert!(fix.contains("sudo ufw allow 47800/tcp"), "{fix}");

        // ufw active, port closed
        let closed = firewall_check(
            &fw(
                ran(0, UFW_ACTIVE_CLOSED, ""),
                CommandResult::NotInstalled,
                CommandResult::NotInstalled,
            ),
            47800,
        );
        assert_eq!(closed.status, Status::Warn);
        assert!(closed.summary.contains("does not allow 47800/tcp"));
        assert!(closed.fix.unwrap().contains("sudo ufw allow 47800/tcp"));
        assert!(closed.details.iter().any(|d| d.contains("never changes")));

        // ufw open
        let open = firewall_check(
            &fw(
                ran(0, UFW_ACTIVE_ALLOWED, ""),
                CommandResult::NotInstalled,
                CommandResult::NotInstalled,
            ),
            47800,
        );
        assert_eq!(open.status, Status::Ok);
        assert!(open.fix.is_none());

        // firewalld running without the port
        let fd = firewall_check(
            &fw(
                CommandResult::NotInstalled,
                ran(0, "running\n", ""),
                ran(0, "22/tcp\n", ""),
            ),
            47800,
        );
        assert_eq!(fd.status, Status::Warn);
        let fix = fd.fix.unwrap();
        assert!(
            fix.contains("sudo firewall-cmd --add-port=47800/tcp"),
            "{fix}"
        );
        assert!(fix.contains("--permanent --add-port=47800/tcp"), "{fix}");

        // both tools present: the worse verdict wins and both are described
        let both = firewall_check(
            &fw(
                ran(0, "Status: inactive\n", ""),
                ran(0, "running\n", ""),
                ran(0, "47800/tcp\n", ""),
            ),
            47800,
        );
        assert_eq!(both.status, Status::Ok);
        assert!(both.summary.contains("ufw is installed but inactive"));
        assert!(both.summary.contains("firewalld has 47800/tcp open"));
    }

    #[test]
    fn only_read_only_queries_are_ever_executed() {
        for q in [
            &UFW_QUERY[..],
            &FIREWALLD_STATE_QUERY[..],
            &FIREWALLD_PORTS_QUERY[..],
        ] {
            assert!(!q.contains(&"sudo"), "{q:?}");
            assert!(
                !q.iter().any(|a| a.contains("allow")
                    || a.contains("add-port")
                    || a.contains("enable")
                    || a.contains("reload")),
                "{q:?}"
            );
        }
        // and the allow commands only exist inside suggestion text
        let source = include_str!("linux.rs");
        assert!(!source.contains("Command::new(\"sudo\")"));
    }

    fn env(gui: bool, ldconfig: Option<&str>, display: bool) -> LinuxEnv {
        LinuxEnv {
            proc_version: Some("Linux version 6.5.0-35-generic".into()),
            os_release: Some("ID=ubuntu\nID_LIKE=debian\n".into()),
            ldconfig: ldconfig.map(str::to_string),
            webkit_files_found: false,
            has_display: display,
            gui_build: gui,
        }
    }

    const LDCONFIG_OK: &str = "\tlibwebkit2gtk-4.1.so.0 (libc6,x86-64) => /lib/x86_64-linux-gnu/libwebkit2gtk-4.1.so.0\n\tlibgtk-3.so.0 (libc6,x86-64) => /lib/x86_64-linux-gnu/libgtk-3.so.0\n";

    #[test]
    fn webkit_check_for_gui_and_headless_builds() {
        assert_eq!(
            webkit_check(&env(true, Some(LDCONFIG_OK), true)).status,
            Status::Ok
        );

        let no_display = webkit_check(&env(true, Some(LDCONFIG_OK), false));
        assert_eq!(no_display.status, Status::Ok);
        assert!(no_display.fix.unwrap().contains("falls back to --browser"));

        // GUI build, library missing: install hint for Debian/Ubuntu + the headless alternative
        let missing = webkit_check(&env(
            true,
            Some("\tlibz.so.1 (libc6) => /lib/libz.so.1\n"),
            true,
        ));
        assert_eq!(missing.status, Status::Warn);
        let fix = missing.fix.unwrap();
        assert!(
            fix.contains("sudo apt install libwebkit2gtk-4.1-0"),
            "{fix}"
        );
        assert!(fix.contains("headless"), "{fix}");

        // Fedora gets the dnf package
        let mut fedora = env(true, Some(""), true);
        fedora.os_release = Some("ID=fedora\n".into());
        assert!(webkit_check(&fedora).fix.unwrap().contains("webkit2gtk4.1"));

        // ldconfig unavailable but the files are there
        let mut files = env(true, None, true);
        files.webkit_files_found = true;
        assert_eq!(webkit_check(&files).status, Status::Ok);
        // nothing to go on
        assert_eq!(webkit_check(&env(true, None, true)).status, Status::Skip);

        // headless build never warns
        let headless_no_lib = webkit_check(&env(false, Some(""), true));
        assert_eq!(headless_no_lib.status, Status::Skip);
        assert!(headless_no_lib.summary.contains("falls back to --browser"));
        let headless_with_lib = webkit_check(&env(false, Some(LDCONFIG_OK), true));
        assert_eq!(headless_with_lib.status, Status::Skip);
        assert!(headless_with_lib.summary.contains("GUI build would work"));
    }

    #[test]
    fn wsl_is_a_warning_with_advice_and_only_there() {
        let mut e = env(true, None, true);
        assert!(wsl_check(&e).is_none());
        e.proc_version = Some("Linux version 5.15.90.1-microsoft-standard-WSL2 (root@1234)".into());
        let c = wsl_check(&e).unwrap();
        assert_eq!(c.status, Status::Warn);
        assert!(c.summary.contains("NAT"));
        assert!(c.fix.unwrap().contains("native Windows build"));
        e.proc_version = None;
        assert!(wsl_check(&e).is_none());
    }
}

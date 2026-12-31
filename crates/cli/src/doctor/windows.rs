//! Windows additions to `alchemydrop doctor` (M9).
//!
//! Like the Linux module: the **rules** are pure functions of text that was
//! read earlier (`netsh advfirewall show currentprofile`, `ipconfig /all`,
//! `icacls`, the WebView2 registry value), so they are unit-tested with
//! fixtures on every OS. Only [`read_env`] and [`query_firewall`] touch the
//! machine, and only with read-only commands taken from `%SystemRoot%\System32`.
//! Doctor never changes the firewall, a network category or an ACL.
//!
//! The command output is parsed in English. On a localised Windows the
//! profile name and the `State`/`Firewall Policy` keys are translated; the
//! checks then say they did not understand the answer instead of guessing.

use super::{
    linux::CommandResult,
    model::{Check, Status},
};
use alchemydrop_core::platform::winrules;

/// What `netsh advfirewall show currentprofile` printed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsFirewall {
    /// The command's result.
    pub netsh: CommandResult,
}

/// The rest of what doctor learns about a Windows machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsEnv {
    /// Version of the WebView2 runtime, if installed.
    pub webview2: Option<String>,
    /// This binary can show a window (compiled with the `gui` feature).
    pub gui_build: bool,
    /// Output of `ipconfig /all` (`None` when it could not be run).
    pub ipconfig: Option<String>,
    /// Output of `icacls` on the TLS identity directory (`None` when there is
    /// no identity yet or the command failed).
    pub identity_icacls: Option<String>,
}

/// Which Windows network profile a connection uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    /// Public: Windows blocks incoming connections by default.
    Public,
    /// Private (home or work network).
    Private,
    /// Domain-authenticated network.
    Domain,
}

/// One profile block of the `netsh` output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    /// Public, Private or Domain.
    pub category: Category,
    /// `State ON`/`OFF`; `None` when the line is missing.
    pub firewall_on: Option<bool>,
    /// The inbound default (`BlockInbound` or `AllowInbound`); `None` when missing.
    pub block_inbound: Option<bool>,
}

/// Parses the output of `netsh advfirewall show currentprofile`.
///
/// ```text
/// Public Profile Settings:
/// ----------------------------------------------------------------------
/// State                                 ON
/// Firewall Policy                       BlockInbound,AllowOutbound
/// ```
///
/// The command lists the profile(s) of the connected networks; each block
/// starts with `<Name> Profile Settings:`. Returns an empty list when nothing
/// was understood.
#[must_use]
pub fn parse_netsh_currentprofile(output: &str) -> Vec<Profile> {
    let mut profiles: Vec<Profile> = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        if let Some(name) = lower.strip_suffix(" profile settings:") {
            let category = match name {
                "public" => Category::Public,
                "private" => Category::Private,
                "domain" => Category::Domain,
                _ => continue,
            };
            profiles.push(Profile {
                category,
                firewall_on: None,
                block_inbound: None,
            });
            continue;
        }
        let Some(current) = profiles.last_mut() else {
            continue;
        };
        let mut words = lower.split_whitespace();
        match (words.next(), words.next()) {
            (Some("state"), Some("on")) => current.firewall_on = Some(true),
            (Some("state"), Some("off")) => current.firewall_on = Some(false),
            (Some("firewall"), Some("policy")) => {
                let policy = words.next().unwrap_or_default();
                if policy.starts_with("blockinbound") {
                    current.block_inbound = Some(true);
                } else if policy.starts_with("allowinbound") {
                    current.block_inbound = Some(false);
                }
            }
            _ => {}
        }
    }
    profiles
}

/// The firewall check (`firewall`).
#[must_use]
pub fn firewall_check(fw: &WindowsFirewall, port: u16) -> Check {
    const ID: &str = "firewall";
    const TITLE: &str = "Windows Defender Firewall";
    let output = match &fw.netsh {
        CommandResult::NotInstalled => {
            return Check::new(
                ID,
                TITLE,
                Status::Warn,
                "could not query the firewall: netsh was not found".into(),
            )
            .fix("Open Windows Security > Firewall & network protection to see the state.");
        }
        CommandResult::Failed(why) => {
            return Check::new(
                ID,
                TITLE,
                Status::Warn,
                format!("could not query the firewall: {why}"),
            )
            .fix("Open Windows Security > Firewall & network protection to see the state.");
        }
        CommandResult::Ran { stdout, .. } => stdout,
    };
    let profiles = parse_netsh_currentprofile(output);
    if profiles.is_empty() {
        return Check::new(
            ID,
            TITLE,
            Status::Warn,
            "the firewall's answer was not understood (a translated Windows prints other words)"
                .into(),
        )
        .fix("Open Windows Security > Firewall & network protection to see which network type is active.");
    }
    let blocking_public = profiles.iter().any(|p| {
        p.category == Category::Public
            && p.firewall_on != Some(false)
            && p.block_inbound != Some(false)
    });
    let all_off = profiles.iter().all(|p| p.firewall_on == Some(false));
    let names: Vec<&str> = profiles
        .iter()
        .map(|p| match p.category {
            Category::Public => "Public",
            Category::Private => "Private",
            Category::Domain => "Domain",
        })
        .collect();
    let details = vec![
        format!("active network type: {}", names.join(", ")),
        "Windows asks 'Allow access' the first time alchemydrop listens: tick Private networks. Do not tick Public networks.".to_string(),
        "doctor never changes a firewall rule or a network type.".to_string(),
    ];
    if blocking_public {
        return Check::new(
            ID,
            TITLE,
            Status::Warn,
            format!(
                "the active network is Public; Windows blocks incoming connections on Public networks, so other devices cannot reach a share on port {port}"
            ),
        )
        .details(details)
        .fix(
            "switch the network to Private (Settings > Network & internet > Wi-Fi or Ethernet > the network > Network profile type > Private) if you trust it, or allow alchemydrop for Private networks in Windows Defender Firewall. AlchemyDrop never changes either for you.",
        );
    }
    if all_off {
        return Check::new(
            ID,
            TITLE,
            Status::Ok,
            "off for the active network; nothing here blocks incoming connections".into(),
        )
        .details(details);
    }
    Check::new(
        ID,
        TITLE,
        Status::Ok,
        format!(
            "on for a {} network; Windows asks once before a new program accepts connections",
            names.join("/")
        ),
    )
    .details(details)
    .fix("If you chose Cancel in the 'Allow access' dialog, allow alchemydrop for Private networks: Windows Security > Firewall & network protection > Allow an app through firewall.")
}

/// The `webview2` check.
#[must_use]
pub fn webview2_check(env: &WindowsEnv) -> Check {
    const ID: &str = "webview2";
    const TITLE: &str = "WebView2 runtime (for --ui)";
    match (&env.webview2, env.gui_build) {
        (Some(version), true) => Check::new(
            ID,
            TITLE,
            Status::Ok,
            format!("installed (version {version})"),
        ),
        (Some(version), false) => Check::new(
            ID,
            TITLE,
            Status::Ok,
            format!("installed (version {version}); this build has no window anyway"),
        ),
        (None, true) => Check::new(
            ID,
            TITLE,
            Status::Warn,
            "not found; --ui falls back to the browser dashboard".into(),
        )
        .fix("install the Evergreen WebView2 runtime from Microsoft (https://developer.microsoft.com/microsoft-edge/webview2/) or use --browser."),
        (None, false) => Check::new(
            ID,
            TITLE,
            Status::Skip,
            "not installed, and this build has no window".into(),
        ),
    }
}

/// The `vpn_adapters` check.
#[must_use]
pub fn vpn_check(env: &WindowsEnv) -> Check {
    const ID: &str = "vpn_adapters";
    const TITLE: &str = "VPN adapters";
    let Some(text) = &env.ipconfig else {
        return Check::new(
            ID,
            TITLE,
            Status::Skip,
            "could not list the adapters".into(),
        );
    };
    let vpns = winrules::vpn_adapters(&winrules::parse_ipconfig_adapters(text));
    if vpns.is_empty() {
        return Check::new(
            ID,
            TITLE,
            Status::Ok,
            "no connected VPN adapter found".into(),
        );
    }
    Check::new(
        ID,
        TITLE,
        Status::Warn,
        format!(
            "{} connected VPN adapter(s); other devices on the LAN may not reach a share bound to one",
            vpns.len()
        ),
    )
    .details(vpns)
    .fix("disconnect the VPN while sharing, or choose the Wi-Fi/Ethernet adapter with --iface.")
}

/// The `identity_permissions` check: who can read the TLS identity folder.
/// Produced only when the folder exists.
#[must_use]
pub fn identity_permissions_check(env: &WindowsEnv) -> Option<Check> {
    const ID: &str = "identity_permissions";
    const TITLE: &str = "TLS identity folder permissions";
    let text = env.identity_icacls.as_ref()?;
    let broad = winrules::broad_acl_principals(text);
    Some(if broad.is_empty() {
        Check::new(
            ID,
            TITLE,
            Status::Ok,
            "only you, administrators and the system can read the private key folder".into(),
        )
    } else {
        Check::new(
            ID,
            TITLE,
            Status::Warn,
            format!(
                "other users of this computer can read the private key folder ({})",
                broad.join(", ")
            ),
        )
        .fix("keep the identity folder under your profile (the default) or remove those entries in the folder's Security tab; doctor does not change permissions.")
    })
}

// ---- reading the system (the only code here that touches the machine) --------

/// Runs one system tool read-only with a time limit.
fn query(tool: &str, args: &[&str]) -> CommandResult {
    let exe = system_tool_path(tool);
    let mut command: Vec<&str> = vec![exe.as_str()];
    command.extend_from_slice(args);
    super::linux::query(&command)
}

/// `%SystemRoot%\System32\<tool>.exe` as text (the plain name off Windows,
/// where these commands do not exist and the query reports `NotInstalled`).
fn system_tool_path(tool: &str) -> String {
    #[cfg(windows)]
    {
        alchemydrop_core::platform::system_tool(tool)
            .to_string_lossy()
            .into_owned()
    }
    #[cfg(not(windows))]
    {
        tool.to_string()
    }
}

/// Queries the firewall profile (read-only, no elevation needed).
#[must_use]
pub fn query_firewall() -> WindowsFirewall {
    WindowsFirewall {
        netsh: query("netsh", &["advfirewall", "show", "currentprofile"]),
    }
}

/// Reads the Windows-only facts. `identity_dir` is the TLS identity folder if
/// it exists.
#[must_use]
pub fn read_env(identity_dir: Option<&std::path::Path>, gui_build: bool) -> WindowsEnv {
    let stdout_of = |result: CommandResult| match result {
        CommandResult::Ran { stdout, .. } => Some(stdout),
        _ => None,
    };
    #[cfg(windows)]
    let webview2 = alchemydrop_core::platform::webview2_version();
    #[cfg(not(windows))]
    let webview2 = None;
    WindowsEnv {
        webview2,
        gui_build,
        ipconfig: stdout_of(query("ipconfig", &["/all"])),
        identity_icacls: identity_dir
            .and_then(|dir| dir.to_str())
            .and_then(|dir| stdout_of(query("icacls", &[dir]))),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    const PUBLIC_ON: &str = "\r\nPublic Profile Settings: \r\n----------------------------------------------------------------------\r\nState                                 ON\r\nFirewall Policy                       BlockInbound,AllowOutbound\r\nLocalFirewallRules                    N/A (GPO-store only)\r\nInboundUserNotification               Enable\r\n\r\nLogging:\r\nLogAllowedConnections                 Disable\r\nOk.\r\n";
    const PRIVATE_ON: &str = "Private Profile Settings: \nState                                 ON\nFirewall Policy                       BlockInbound,AllowOutbound\nOk.\n";
    const DOMAIN_OFF: &str = "Domain Profile Settings:\nState                                 OFF\nFirewall Policy                       AllowInbound,AllowOutbound\n";

    fn ran(text: &str) -> WindowsFirewall {
        WindowsFirewall {
            netsh: CommandResult::Ran {
                code: Some(0),
                stdout: text.to_string(),
                stderr: String::new(),
            },
        }
    }

    #[test]
    fn netsh_output_is_parsed() {
        assert_eq!(
            parse_netsh_currentprofile(PUBLIC_ON),
            [Profile {
                category: Category::Public,
                firewall_on: Some(true),
                block_inbound: Some(true)
            }]
        );
        assert_eq!(
            parse_netsh_currentprofile(DOMAIN_OFF),
            [Profile {
                category: Category::Domain,
                firewall_on: Some(false),
                block_inbound: Some(false)
            }]
        );
        let two = format!("{PRIVATE_ON}{PUBLIC_ON}");
        let p = parse_netsh_currentprofile(&two);
        assert_eq!(p.len(), 2);
        assert_eq!(
            (p[0].category, p[1].category),
            (Category::Private, Category::Public)
        );
        assert!(parse_netsh_currentprofile("").is_empty());
        assert!(parse_netsh_currentprofile("Ok.").is_empty());
        // a translated Windows is not understood rather than guessed
        assert!(parse_netsh_currentprofile("Profil public :\nEtat ACTIVE\n").is_empty());
    }

    #[test]
    fn a_public_network_warns_and_explains_without_changing_anything() {
        let c = firewall_check(&ran(PUBLIC_ON), 47800);
        assert_eq!(c.status, Status::Warn);
        assert!(c.summary.contains("Public"), "{}", c.summary);
        assert!(c.summary.contains("47800"));
        let fix = c.fix.unwrap();
        assert!(fix.contains("Private"), "{fix}");
        assert!(fix.contains("never changes"), "{fix}");
        assert!(c
            .details
            .iter()
            .any(|d| d.contains("tick Private networks")));
    }

    #[test]
    fn private_domain_and_off_are_fine() {
        let c = firewall_check(&ran(PRIVATE_ON), 47800);
        assert_eq!(c.status, Status::Ok);
        assert!(c.summary.contains("Private"), "{}", c.summary);
        assert!(c.fix.unwrap().contains("Cancel"));
        let c = firewall_check(&ran(DOMAIN_OFF), 47800);
        assert_eq!(c.status, Status::Ok);
        assert!(c.summary.starts_with("off"), "{}", c.summary);
        // Public with the firewall off or with inbound allowed does not block
        let open_public =
            "Public Profile Settings:\nState ON\nFirewall Policy AllowInbound,AllowOutbound\n";
        assert_eq!(firewall_check(&ran(open_public), 47800).status, Status::Ok);
    }

    #[test]
    fn unusable_answers_are_warnings_not_failures() {
        for netsh in [
            CommandResult::NotInstalled,
            CommandResult::Failed("netsh: access denied".into()),
        ] {
            let c = firewall_check(&WindowsFirewall { netsh }, 47800);
            assert_eq!(c.status, Status::Warn);
            assert!(c.summary.contains("could not query"), "{}", c.summary);
        }
        let c = firewall_check(&ran("something else"), 47800);
        assert_eq!(c.status, Status::Warn);
        assert!(c.summary.contains("not understood"));
    }

    fn env() -> WindowsEnv {
        WindowsEnv {
            webview2: Some("120.0.2210.91".into()),
            gui_build: true,
            ipconfig: Some(
                "Wireless LAN adapter Wi-Fi:\n\n   Description . . . : Intel(R) Wi-Fi 6\n".into(),
            ),
            identity_icacls: Some("C:\\x\\identity NT AUTHORITY\\SYSTEM:(OI)(CI)(F)\n".into()),
        }
    }

    #[test]
    fn webview2_rules() {
        assert_eq!(webview2_check(&env()).status, Status::Ok);
        let missing = WindowsEnv {
            webview2: None,
            ..env()
        };
        let c = webview2_check(&missing);
        assert_eq!(c.status, Status::Warn);
        assert!(c.fix.unwrap().contains("--browser"));
        let headless = WindowsEnv {
            gui_build: false,
            ..missing
        };
        assert_eq!(webview2_check(&headless).status, Status::Skip);
    }

    #[test]
    fn vpn_rules() {
        assert_eq!(vpn_check(&env()).status, Status::Ok);
        let with_vpn = WindowsEnv {
            ipconfig: Some(
                "Unknown adapter Local Area Connection:\n\n   Description . . . : TAP-Windows Adapter V9\n"
                    .into(),
            ),
            ..env()
        };
        let c = vpn_check(&with_vpn);
        assert_eq!(c.status, Status::Warn);
        assert!(c.details[0].contains("TAP-Windows"), "{:?}", c.details);
        let unknown = WindowsEnv {
            ipconfig: None,
            ..env()
        };
        assert_eq!(vpn_check(&unknown).status, Status::Skip);
    }

    #[test]
    fn identity_permission_rules() {
        assert_eq!(
            identity_permissions_check(&env()).unwrap().status,
            Status::Ok
        );
        let shared = WindowsEnv {
            identity_icacls: Some("p BUILTIN\\Users:(OI)(CI)(RX)\n  Everyone:(F)\n".into()),
            ..env()
        };
        let c = identity_permissions_check(&shared).unwrap();
        assert_eq!(c.status, Status::Warn);
        assert!(c.summary.contains("Everyone"), "{}", c.summary);
        let none = WindowsEnv {
            identity_icacls: None,
            ..env()
        };
        assert!(identity_permissions_check(&none).is_none());
    }

    #[test]
    fn nothing_here_changes_the_system() {
        // The only commands doctor builds are the three read-only queries.
        let source = include_str!("windows.rs");
        for forbidden in [
            "advfirewall firewall add",
            "set allprofiles",
            "netsh interface",
            "/grant",
            "/deny",
            "/inheritance",
            "Set-NetConnectionProfile",
        ] {
            // Mentioned only inside this very list.
            assert_eq!(
                source.matches(forbidden).count(),
                1,
                "{forbidden} appears outside the audit list"
            );
        }
    }
}

//! Report formatting: the JSON schema snapshot and the text report.

use super::{
    checks::{evaluate, tests::healthy},
    model::{DiskFacts, PeerFacts, Report, TlsFacts},
};
use std::path::PathBuf;

fn snapshot_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/doctor-report.json")
}

/// A report that exercises every status and optional field.
fn sample() -> Report {
    let mut f = healthy();
    f.peer = PeerFacts::Timeout { waited_secs: 120 };
    f.disk = DiskFacts::Measured {
        path: "/data/big.bin".into(),
        bytes: 3_000_000_000,
        secs: 3.0,
        reached_end: false,
    };
    f.tls = TlsFacts::Present {
        dir: "/home/u/.config/alchemydrop/identity".into(),
        sans: vec!["192.168.1.20".into(), "laptop.local".into()],
        not_after: f.now_unix + 300 * 86_400,
        dir_mode: Some(0o700),
        key_mode: Some(0o600),
    };
    f.firewall = super::model::FirewallFacts::Output {
        global: "Firewall is enabled. (State = 1)".into(),
        stealth: "Stealth mode enabled".into(),
    };
    f.local_reach = Some(Err("timed out".into()));
    Report::new(f.build.clone(), evaluate(&f))
}

#[test]
fn the_json_report_matches_the_committed_schema_snapshot() {
    let json = format!("{}\n", sample().render_json());
    let path = snapshot_path();
    if std::env::var_os("UPDATE_SNAPSHOT").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &json).unwrap();
    }
    let committed = std::fs::read_to_string(&path).unwrap_or_default();
    assert_eq!(
        json, committed,
        "doctor JSON changed; if intended, bump model::SCHEMA and rerun with UPDATE_SNAPSHOT=1"
    );
}

#[test]
fn the_json_report_has_the_documented_shape() {
    let value: serde_json::Value = serde_json::from_str(&sample().render_json()).unwrap();
    assert_eq!(value["schema"], 1);
    assert_eq!(value["ok"], false, "a failed check makes ok false");
    assert!(value["build"]["version"].is_string());
    let checks = value["checks"].as_array().unwrap();
    let ids: Vec<&str> = checks.iter().map(|c| c["id"].as_str().unwrap()).collect();
    assert_eq!(
        ids,
        [
            "interfaces",
            "ports",
            "local_reachability",
            "firewall",
            "peer_reachability",
            "disk_read",
            "tls_identity",
            "config",
            "versions"
        ]
    );
    for c in checks {
        assert!(matches!(
            c["status"].as_str().unwrap(),
            "ok" | "warn" | "fail" | "skip"
        ));
        assert!(c["title"].is_string() && c["summary"].is_string());
    }
}

#[test]
fn the_text_report_shows_status_markers_and_fixes() {
    let text = sample().render_text();
    assert!(text.contains("✅ Network interfaces:"), "{text}");
    assert!(
        text.contains("❌ Reachable on its own LAN address:"),
        "{text}"
    );
    assert!(text.contains("⚠️  macOS application firewall:"), "{text}");
    assert!(text.contains("     Fix: "), "{text}");
    assert!(text.contains("1 problem(s) to fix"), "{text}");
    assert!(text.contains("read-only"), "{text}");
}

/// A GUI-flavour report from an Ubuntu machine under WSL with ufw active and
/// the port closed: every Linux-only check and its JSON shape.
fn linux_sample() -> Report {
    use super::linux::{CommandResult, LinuxEnv, LinuxFirewall};
    let mut f = healthy();
    f.build.os = "Ubuntu 22.04.4 LTS".into();
    f.build.arch = "x86_64".into();
    f.firewall = super::model::FirewallFacts::Linux(LinuxFirewall {
        ufw: CommandResult::Ran {
            code: Some(0),
            stdout: "Status: active\nDefault: deny (incoming), allow (outgoing)\n\nTo  Action  From\n--  ------  ----\n22/tcp  ALLOW IN  Anywhere\n".into(),
            stderr: String::new(),
        },
        firewalld_state: CommandResult::NotInstalled,
        firewalld_ports: CommandResult::NotInstalled,
    });
    f.linux = Some(LinuxEnv {
        proc_version: Some("Linux version 5.15.90.1-microsoft-standard-WSL2".into()),
        os_release: Some("ID=ubuntu\nID_LIKE=debian\n".into()),
        ldconfig: Some("\tlibz.so.1 (libc6,x86-64) => /lib/x86_64-linux-gnu/libz.so.1\n".into()),
        webkit_files_found: false,
        has_display: true,
        gui_build: true,
    });
    Report::new(f.build.clone(), evaluate(&f))
}

#[test]
fn the_linux_report_has_the_extra_checks_and_a_stable_shape() {
    let report = linux_sample();
    let value: serde_json::Value = serde_json::from_str(&report.render_json()).unwrap();
    let ids: Vec<&str> = value["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        [
            "interfaces",
            "ports",
            "local_reachability",
            "firewall",
            "peer_reachability",
            "disk_read",
            "tls_identity",
            "config",
            "webkitgtk",
            "wsl",
            "versions"
        ]
    );
    // Additive change: the schema number stays 1.
    assert_eq!(value["schema"], 1);

    let json = format!("{}\n", report.render_json());
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/doctor-report-linux.json");
    if std::env::var_os("UPDATE_SNAPSHOT").is_some() {
        std::fs::write(&path, &json).unwrap();
    }
    let committed = std::fs::read_to_string(&path).unwrap_or_default();
    assert_eq!(
        json, committed,
        "Linux doctor JSON changed; rerun with UPDATE_SNAPSHOT=1 if intended"
    );

    let text = report.render_text();
    assert!(
        text.contains("⚠️  Linux firewall (ufw / firewalld):"),
        "{text}"
    );
    assert!(text.contains("sudo ufw allow 47800/tcp"), "{text}");
    assert!(
        text.contains("sudo apt install libwebkit2gtk-4.1-0"),
        "{text}"
    );
    assert!(text.contains("Windows Subsystem for Linux"), "{text}");
    assert!(!text.contains("macOS application firewall"), "{text}");
}

/// A Windows 11 machine on a Public network with a VPN adapter, no WebView2
/// and an identity folder readable by every local user: every Windows-only
/// check and its JSON shape.
fn windows_sample() -> Report {
    use super::{
        linux::CommandResult,
        windows::{WindowsEnv, WindowsFirewall},
    };
    let mut f = healthy();
    f.build.os = "Windows 11 Pro 23H2".into();
    f.build.arch = "x86_64".into();
    f.firewall = super::model::FirewallFacts::Windows(WindowsFirewall {
        netsh: CommandResult::Ran {
            code: Some(0),
            stdout: "\r\nPublic Profile Settings: \r\n----------------------------------------------------------------------\r\nState                                 ON\r\nFirewall Policy                       BlockInbound,AllowOutbound\r\n\r\nOk.\r\n".into(),
            stderr: String::new(),
        },
    });
    f.windows = Some(WindowsEnv {
        webview2: None,
        gui_build: true,
        ipconfig: Some("Ethernet adapter Ethernet 2:\r\n\r\n   Description . . . . . . . . . . . : TAP-Windows Adapter V9\r\n".into()),
        identity_icacls: Some("D:\\identity BUILTIN\\Users:(OI)(CI)(RX)\r\n             DESKTOP-1\\me:(OI)(CI)(F)\r\n".into()),
    });
    Report::new(f.build.clone(), evaluate(&f))
}

#[test]
fn the_windows_report_has_the_extra_checks_and_a_stable_shape() {
    let report = windows_sample();
    let value: serde_json::Value = serde_json::from_str(&report.render_json()).unwrap();
    let ids: Vec<&str> = value["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        [
            "interfaces",
            "ports",
            "local_reachability",
            "firewall",
            "peer_reachability",
            "disk_read",
            "tls_identity",
            "config",
            "webview2",
            "vpn_adapters",
            "identity_permissions",
            "versions"
        ]
    );
    // Additive change: the schema number stays 1.
    assert_eq!(value["schema"], 1);

    let json = format!("{}\n", report.render_json());
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/snapshots/doctor-report-windows.json");
    if std::env::var_os("UPDATE_SNAPSHOT").is_some() {
        std::fs::write(&path, &json).unwrap();
    }
    let committed = std::fs::read_to_string(&path).unwrap_or_default();
    assert_eq!(
        json, committed,
        "Windows doctor JSON changed; rerun with UPDATE_SNAPSHOT=1 if intended"
    );

    let text = report.render_text();
    assert!(text.contains("Windows Defender Firewall:"), "{text}");
    assert!(text.contains("Public"), "{text}");
    assert!(text.contains("never changes"), "{text}");
    assert!(text.contains("WebView2"), "{text}");
    assert!(text.contains("TAP-Windows"), "{text}");
    assert!(!text.contains("macOS application firewall"), "{text}");
}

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

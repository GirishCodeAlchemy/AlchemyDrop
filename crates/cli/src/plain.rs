//! Plain-text front-end: the banner and one log line per event.
//!
//! Used when stdout is not a terminal (pipes, CI) or with `--no-tui`. Lines
//! never contain tokens or passwords: the share link appears once, in the
//! banner, exactly as the terminal UI shows it in its URL line.

use crate::fmt;
use alchemydrop_core::{
    admin::{AdminEvent, AdminService, ServerMode, ShareId, StopReason},
    util,
};
use std::{
    collections::HashMap,
    io::{self, IsTerminal, Write},
    time::{Duration, SystemTime},
};
use tokio::sync::broadcast::error::RecvError;
use tokio_util::sync::CancellationToken;

/// "How receivers verify this" (plan §10.4.3), shown wherever a fingerprint is.
pub const TLS_HELP: &str = "How receivers verify this: browsers show a warning because the \
certificate is self-signed. Accept it, then (for sensitive files) compare the fingerprint in the \
browser's certificate viewer with the one above. `alchemydrop get` checks it automatically from the link.";

/// Prints the startup banner for `share`.
pub fn print_banner(admin: &AdminService, share: Option<&ShareId>, dashboard_url: Option<&str>) {
    let info = admin.server_info();
    println!("AlchemyDrop");
    if let Some(status) = share.and_then(|id| admin.share_status(id).ok()) {
        let s = &status.summary;
        println!("  Items:     {}", s.roots.len());
        println!("  Interface: {} ({})", info.iface, info.ip);
        println!("  URL:       {}", s.url.expose());
        if let Some(ms) = s.expires_at {
            let left = u64::try_from(ms - util::unix_ms(SystemTime::now())).unwrap_or(0);
            println!(
                "  Expires:   in {}",
                humanize(Duration::from_secs(left.div_ceil(1000)))
            );
        }
        if let Some(max) = s.max_downloads {
            println!("  Limit:     {max} completed downloads");
        }
        println!(
            "  Password:  {}",
            if s.password_set {
                "required"
            } else {
                "none (the link is the secret)"
            }
        );
        println!("  Excluded:  hidden files and symbolic links");
    } else {
        println!("  Interface: {} ({})", info.iface, info.ip);
    }
    if let Some(url) = dashboard_url {
        println!("  Dashboard: {url}   (this computer only)");
    }
    match info.mode {
        ServerMode::Http => {
            println!("  Mode:      HTTP (unencrypted on the LAN; use --tls for sensitive files)");
        }
        ServerMode::Https => {
            println!("  Mode:      HTTPS (TLS 1.3, self-signed certificate)");
            if let Some(fp) = &info.tls_fingerprint {
                println!("  Fingerprint: {fp}  (certificate SHA-256)");
            }
            if let Some(full) = &info.tls_fingerprint_full {
                println!("               {full}");
            }
            println!("  {TLS_HELP}");
        }
    }
    if let Some(url) = share
        .and_then(|id| admin.share_status(id).ok())
        .map(|s| s.summary.url.expose().to_string())
    {
        if io::stdout().is_terminal() {
            print_qr(&url);
        }
    }
    println!("Press Ctrl+C to stop.");
    let _ = io::stdout().flush();
}

fn humanize(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0..=119 => format!("{s}s"),
        120..=7199 => format!("{} min", s / 60),
        7200..=172_799 => format!("{} h", s / 3600),
        _ => format!("{} days", s / 86_400),
    }
}

/// The terminal rendering of a QR code with quiet zone: Unicode half blocks,
/// or `##` pairs when [`crate::term::qr_ascii`] is set (legacy Windows console,
/// `--qr-ascii`).
pub fn qr_lines(url: &str) -> Vec<String> {
    qr_lines_styled(url, crate::term::qr_ascii())
}

/// [`qr_lines`] with an explicit style.
pub fn qr_lines_styled(url: &str, ascii: bool) -> Vec<String> {
    use qrcode::{render::unicode, EcLevel, QrCode};
    let Ok(code) = QrCode::with_error_correction_level(url.as_bytes(), EcLevel::L) else {
        return Vec::new();
    };
    let text = if ascii {
        // Two characters per module and one row per module look square.
        code.render::<&str>()
            .dark_color("##")
            .light_color("  ")
            .quiet_zone(true)
            .module_dimensions(1, 1)
            .build()
    } else {
        code.render::<unicode::Dense1x2>().quiet_zone(true).build()
    };
    text.lines().map(str::to_string).collect()
}

fn print_qr(url: &str) {
    for line in qr_lines(url) {
        println!("{line}");
    }
}

/// Turns events into log lines, remembering who each session is.
#[derive(Debug, Default)]
pub struct LineLogger {
    sessions: HashMap<String, (String, String)>,
    labels: HashMap<u64, String>,
}

impl LineLogger {
    /// The log line for `event`, if it deserves one. `now_ms` stamps it.
    pub fn line(&mut self, event: &AdminEvent, now_ms: i64) -> Option<String> {
        let at = fmt::clock(now_ms);
        let who = |this: &Self, sid: &str| {
            this.sessions
                .get(sid)
                .map_or_else(|| "a receiver".to_string(), |(ip, _)| ip.clone())
        };
        match event {
            AdminEvent::SessionOpened { session, .. } => {
                self.sessions.insert(
                    session.id.clone(),
                    (session.ip.clone(), session.user_agent.clone()),
                );
                Some(format!(
                    "[{at}Z] receiver connected: {} ({})",
                    session.ip, session.user_agent
                ))
            }
            AdminEvent::SessionClosed {
                session, reason, ..
            } => {
                let line = format!(
                    "[{at}Z] receiver left: {} ({})",
                    who(self, session),
                    reason.replace('_', " ")
                );
                self.sessions.remove(session);
                Some(line)
            }
            AdminEvent::TransferStarted { transfer, .. } => {
                self.labels.insert(transfer.id, transfer.label.clone());
                Some(format!(
                    "[{at}Z] download started: {} {}{}",
                    who(self, &transfer.session),
                    transfer.label,
                    transfer
                        .total
                        .map_or_else(String::new, |t| format!(" ({})", fmt::bytes(t)))
                ))
            }
            AdminEvent::TransferFinished {
                session,
                transfer,
                outcome,
                sent,
                duration_ms,
                ..
            } => {
                let label = self.labels.remove(transfer).unwrap_or_default();
                Some(format!(
                    "[{at}Z] download {}: {} {label} - {} in {}",
                    outcome.replace('_', " "),
                    who(self, session),
                    fmt::bytes(*sent),
                    fmt::span(Duration::from_millis(*duration_ms))
                ))
            }
            AdminEvent::ShareStopped { reason, .. } => Some(format!(
                "[{at}Z] share ended: {}",
                match reason {
                    StopReason::User => "stopped",
                    StopReason::Expired => "expired",
                    StopReason::MaxDownloadsReached => "download limit reached",
                    StopReason::Shutdown => "shutting down",
                }
            )),
            AdminEvent::Warning { message, .. } => Some(format!("[{at}Z] warning: {message}")),
            AdminEvent::ShareCreated { .. }
            | AdminEvent::ShareUpdated { .. }
            | AdminEvent::TransferProgress { .. }
            | AdminEvent::AggregateRate { .. }
            | AdminEvent::Resync => None,
        }
    }
}

/// Prints a line per event until `shutdown` is cancelled.
pub async fn run(admin: AdminService, shutdown: CancellationToken) {
    let mut rx = admin.subscribe();
    let mut logger = LineLogger::default();
    loop {
        let event = tokio::select! {
            () = shutdown.cancelled() => return,
            received = rx.recv() => match received {
                Ok(e) => e,
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => return,
            },
        };
        if let Some(line) = logger.line(&event, util::unix_ms(SystemTime::now())) {
            println!("{line}");
            let _ = io::stdout().flush();
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use alchemydrop_core::admin::{SessionInfo, TransferInfo};

    fn session() -> SessionInfo {
        SessionInfo {
            id: "sid-1".into(),
            share: "abc".into(),
            ip: "192.168.1.34".into(),
            user_agent: "Chrome/macOS".into(),
            connected_at: 0,
            bytes_sent: 0,
            rate_bps: 0,
            active_transfers: 0,
        }
    }

    #[test]
    fn a_download_produces_readable_lines_without_secrets() {
        let mut log = LineLogger::default();
        let t0 = 3_723_000;
        let lines: Vec<String> = [
            AdminEvent::SessionOpened {
                share: "abc".into(),
                session: session(),
            },
            AdminEvent::TransferStarted {
                share: "abc".into(),
                transfer: TransferInfo {
                    id: 7,
                    session: "sid-1".into(),
                    kind: "zip".into(),
                    label: "Project Documents.zip".into(),
                    sent: 0,
                    total: Some(1_000_000_000),
                    rate_bps: 0,
                },
            },
            AdminEvent::TransferProgress {
                share: "abc".into(),
                session: "sid-1".into(),
                transfer: 7,
                sent: 5,
                total: None,
                rate_bps: 1,
            },
            AdminEvent::TransferFinished {
                share: "abc".into(),
                session: "sid-1".into(),
                transfer: 7,
                outcome: "client_aborted".into(),
                sent: 680_000_000,
                duration_ms: 12_100,
            },
            AdminEvent::SessionClosed {
                share: "abc".into(),
                session: "sid-1".into(),
                reason: "kicked".into(),
            },
            AdminEvent::ShareStopped {
                id: "abc".into(),
                reason: StopReason::Expired,
            },
            AdminEvent::AggregateRate { bps: 5 },
        ]
        .iter()
        .filter_map(|e| log.line(e, t0))
        .collect();
        assert_eq!(
            lines,
            [
                "[01:02:03Z] receiver connected: 192.168.1.34 (Chrome/macOS)",
                "[01:02:03Z] download started: 192.168.1.34 Project Documents.zip (1.0 GB)",
                "[01:02:03Z] download client aborted: 192.168.1.34 Project Documents.zip - 680 MB in 12s",
                "[01:02:03Z] receiver left: 192.168.1.34 (kicked)",
                "[01:02:03Z] share ended: expired",
            ]
        );
        assert!(
            !lines.iter().any(|l| l.contains("sid-1")),
            "session ids stay out of logs"
        );
    }

    #[test]
    fn the_ascii_qr_uses_only_plain_characters() {
        let url = "http://192.168.1.20:47800/s/abcdEFGH#k=0123456789abcdefghijkl";
        let lines = qr_lines_styled(url, true);
        assert!(lines.len() > 20);
        assert!(lines.iter().all(|l| l.is_ascii()), "no block characters");
        assert!(lines.iter().any(|l| l.contains("##")));
        let width = lines[0].chars().count();
        assert!(lines.iter().all(|l| l.chars().count() == width));
        // two columns per module: the picture is wider than tall by about 2:1
        assert!(width >= lines.len() * 2 - 2, "{width} x {}", lines.len());
        // the block style is not ASCII
        assert!(qr_lines_styled(url, false).iter().any(|l| !l.is_ascii()));
    }

    #[test]
    fn qr_lines_render_a_block_picture() {
        let lines = qr_lines("http://192.168.1.20:47800/s/abcdEFGH#k=0123456789abcdefghijkl");
        assert!(lines.len() > 20);
        assert!(lines
            .iter()
            .all(|l| l.chars().count() == lines[0].chars().count()));
    }
}

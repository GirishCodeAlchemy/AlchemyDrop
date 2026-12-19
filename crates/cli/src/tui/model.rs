//! State of the terminal UI. Pure data plus `apply`: no I/O, so the whole
//! screen can be rendered from a fixed event sequence in tests.

use alchemydrop_core::admin::{
    AdminEvent, ServerInfo, SessionInfo, ShareStatus, StopReason, TransferInfo,
};
use std::time::{Duration, Instant};

/// Smallest terminal height at which the QR code is drawn.
pub const QR_MIN_ROWS: u16 = 40;
/// Smallest terminal width at which the QR code is drawn.
pub const QR_MIN_COLS: u16 = 100;
/// How long a status message stays visible.
pub const MESSAGE_TTL: Duration = Duration::from_secs(6);

/// What the keyboard currently edits.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Modal {
    /// Nothing: keys are commands.
    #[default]
    None,
    /// `q` with transfers running: "stop anyway?".
    ConfirmQuit,
    /// Typing a new password (empty removes it).
    Password {
        /// Characters typed so far.
        text: String,
    },
    /// Password typed; ask whether to sign out current receivers.
    SignOut {
        /// The new password (empty = remove).
        password: String,
    },
    /// Typing a new expiry (`30m`, `2h`, `never`).
    Expiry {
        /// Characters typed so far.
        text: String,
        /// Parse error to show.
        error: Option<String>,
    },
    /// Key help.
    Help,
}

/// Everything the screen shows.
#[derive(Debug, Clone)]
pub struct Model {
    /// Facts about this sender.
    pub info: ServerInfo,
    /// The share on screen (refreshed from the control API).
    pub status: Option<ShareStatus>,
    /// Why the share ended, once it has.
    pub ended: Option<StopReason>,
    /// Combined speed of all transfers.
    pub aggregate_bps: u64,
    /// Highlighted receiver row.
    pub selected: usize,
    /// QR code visible (`r` toggles; also hidden on small terminals).
    pub show_qr: bool,
    /// Active modal dialog.
    pub modal: Modal,
    /// Transient status message.
    pub message: Option<(String, Instant)>,
    /// Dashboard address (no secret), if its listener runs.
    pub dashboard_url: Option<String>,
    /// Wall clock in milliseconds since the Unix epoch (drives the countdown).
    pub now_ms: i64,
}

impl Model {
    /// A model for `info` with no share yet.
    pub fn new(info: ServerInfo) -> Self {
        Self {
            info,
            status: None,
            ended: None,
            aggregate_bps: 0,
            selected: 0,
            show_qr: true,
            modal: Modal::None,
            message: None,
            dashboard_url: None,
            now_ms: 0,
        }
    }

    /// Shows `text` on the status line for a few seconds.
    pub fn say(&mut self, text: impl Into<String>) {
        self.message = Some((text.into(), Instant::now()));
    }

    /// The status message, if it has not timed out.
    pub fn current_message(&self) -> Option<&str> {
        self.message
            .as_ref()
            .filter(|(_, at)| at.elapsed() < MESSAGE_TTL)
            .map(|(m, _)| m.as_str())
    }

    /// Replaces the share on screen with a fresh snapshot.
    pub fn set_status(&mut self, status: ShareStatus) {
        self.ended = None;
        self.selected = self.selected.min(status.sessions.len().saturating_sub(1));
        self.status = Some(status);
    }

    /// Receivers on screen.
    pub fn sessions(&self) -> &[SessionInfo] {
        self.status.as_ref().map_or(&[], |s| s.sessions.as_slice())
    }

    /// Transfers on screen.
    pub fn transfers(&self) -> &[TransferInfo] {
        self.status.as_ref().map_or(&[], |s| s.transfers.as_slice())
    }

    /// Number of transfers in progress.
    pub fn active_transfers(&self) -> usize {
        self.transfers().len()
    }

    /// The highlighted receiver.
    pub fn selected_session(&self) -> Option<&SessionInfo> {
        self.sessions().get(self.selected)
    }

    /// Moves the highlight by `delta` rows, staying inside the table.
    pub fn move_selection(&mut self, delta: isize) {
        let len = self.sessions().len();
        if len == 0 {
            self.selected = 0;
            return;
        }
        self.selected = self.selected.saturating_add_signed(delta).min(len - 1);
    }

    /// True if the QR code fits on a `cols` × `rows` terminal.
    pub fn qr_fits(&self, cols: u16, rows: u16) -> bool {
        self.show_qr && rows >= QR_MIN_ROWS && cols >= QR_MIN_COLS
    }

    /// Updates the screen for one event. Structural changes (receivers coming
    /// and going) are picked up by the next [`set_status`](Self::set_status).
    pub fn apply(&mut self, event: &AdminEvent) {
        let Some(id) = self.status.as_ref().map(|s| s.summary.id.clone()) else {
            if let AdminEvent::AggregateRate { bps } = event {
                self.aggregate_bps = *bps;
            }
            return;
        };
        match event {
            AdminEvent::AggregateRate { bps } => self.aggregate_bps = *bps,
            AdminEvent::TransferProgress {
                share,
                transfer,
                sent,
                total,
                rate_bps,
                ..
            } if *share == id => {
                if let Some(status) = &mut self.status {
                    if let Some(t) = status.transfers.iter_mut().find(|t| t.id == *transfer) {
                        t.sent = *sent;
                        t.total = *total;
                        t.rate_bps = *rate_bps;
                    }
                }
            }
            AdminEvent::TransferStarted { share, transfer } if *share == id => {
                if let Some(status) = &mut self.status {
                    status.transfers.push(transfer.clone());
                }
            }
            AdminEvent::TransferFinished {
                share, transfer, ..
            } if *share == id => {
                if let Some(status) = &mut self.status {
                    status.transfers.retain(|t| t.id != *transfer);
                }
            }
            AdminEvent::SessionOpened { share, session } if *share == id => {
                if let Some(status) = &mut self.status {
                    status.sessions.retain(|s| s.id != session.id);
                    status.sessions.push(session.clone());
                }
            }
            AdminEvent::SessionClosed { share, session, .. } if *share == id => {
                if let Some(status) = &mut self.status {
                    status.sessions.retain(|s| s.id != *session);
                }
                self.selected = self.selected.min(self.sessions().len().saturating_sub(1));
            }
            AdminEvent::ShareStopped {
                id: stopped,
                reason,
            } if *stopped == id => {
                self.ended = Some(*reason);
                self.aggregate_bps = 0;
                if let Some(status) = &mut self.status {
                    status.transfers.clear();
                    status.sessions.clear();
                }
                self.selected = 0;
            }
            AdminEvent::ShareUpdated { share } if share.id == id => {
                if let Some(status) = &mut self.status {
                    status.summary = share.clone();
                }
            }
            AdminEvent::Warning { share, message, .. } if *share == id => {
                self.say(format!("warning: {message}"));
            }
            _ => {}
        }
    }
}

/// Parses the expiry typed in the `e` dialog: `never`/`off`/empty → `None`.
///
/// # Errors
/// A message for the dialog when the text is not a duration.
pub fn parse_expiry(text: &str) -> Result<Option<Duration>, String> {
    let t = text.trim().to_ascii_lowercase();
    if t.is_empty() || t == "never" || t == "off" || t == "none" {
        return Ok(None);
    }
    crate::duration::parse(&t).map(Some)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn expiry_text_parses_durations_and_never() {
        assert_eq!(parse_expiry("30m").unwrap(), Some(Duration::from_mins(30)));
        assert_eq!(parse_expiry(" 2H ").unwrap(), Some(Duration::from_hours(2)));
        assert_eq!(parse_expiry("never").unwrap(), None);
        assert_eq!(parse_expiry("").unwrap(), None);
        assert!(parse_expiry("soon").is_err());
        assert!(parse_expiry("0m").is_err());
    }

    #[test]
    fn selection_stays_inside_the_table() {
        let mut m = Model::new(ServerInfo {
            host: "h".into(),
            iface: "en0".into(),
            ip: "10.0.0.1".into(),
            port: 1,
            mode: alchemydrop_core::admin::ServerMode::Http,
            tls_fingerprint: None,
            tls_fingerprint_full: None,
            tls_pin: None,
            version: "0".into(),
        });
        m.move_selection(1);
        assert_eq!(m.selected, 0, "no receivers yet");
        assert!(!m.qr_fits(120, 39));
        assert!(!m.qr_fits(99, 50));
        assert!(m.qr_fits(100, 40));
        m.show_qr = false;
        assert!(!m.qr_fits(200, 60));
    }
}

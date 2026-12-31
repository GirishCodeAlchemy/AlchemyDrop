//! The event bus: a bounded broadcast channel that carries everything the
//! sender UIs (M4) and the receiver progress stream (`/events`) care about.
//!
//! Slow subscribers never block producers: the channel keeps the last
//! [`EVENT_CAPACITY`] events and a lagging subscriber simply skips ahead.

use crate::share::StopReason;
use std::net::IpAddr;
use tokio::sync::broadcast;

/// Events buffered per subscriber before the oldest are dropped.
pub const EVENT_CAPACITY: usize = 1024;

/// What is being transferred.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferKind {
    /// A single file (possibly a byte range).
    File,
    /// A streamed ZIP archive.
    Zip,
}

impl TransferKind {
    /// Wire name (`"file"` / `"zip"`).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Zip => "zip",
        }
    }
}

/// How a transfer ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransferOutcome {
    /// Every byte was handed to the socket.
    Completed,
    /// The client disconnected before the end.
    ClientAborted,
    /// The share was stopped.
    Cancelled,
    /// Something failed on the sender side.
    Error(String),
}

impl TransferOutcome {
    /// Wire name (`completed`, `client_aborted`, `cancelled`, `error`).
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::ClientAborted => "client_aborted",
            Self::Cancelled => "cancelled",
            Self::Error(_) => "error",
        }
    }
}

/// Something that happened on the receiver side.
#[derive(Debug, Clone)]
pub enum Event {
    /// A receiver opened a session.
    SessionOpened {
        /// Share id.
        share: String,
        /// Session id.
        session: String,
        /// Client address.
        ip: IpAddr,
        /// Shortened `User-Agent`.
        user_agent: String,
    },
    /// A session ended.
    SessionClosed {
        /// Share id.
        share: String,
        /// Session id.
        session: String,
        /// Why (`share_stopped`, …).
        reason: String,
    },
    /// A transfer began.
    TransferStarted {
        /// Share id.
        share: String,
        /// Session id.
        session: String,
        /// Transfer id (unique per process).
        transfer: u64,
        /// File or ZIP.
        kind: TransferKind,
        /// File or archive name.
        label: String,
        /// Bytes that will be sent, if known.
        total: Option<u64>,
        /// First byte of a range request (0 otherwise).
        range_start: u64,
    },
    /// Periodic progress (≤ 4 Hz per transfer).
    TransferProgress {
        /// Share id.
        share: String,
        /// Session id.
        session: String,
        /// Transfer id.
        transfer: u64,
        /// Bytes handed to the socket so far.
        sent: u64,
        /// Bytes that will be sent, if known.
        total: Option<u64>,
        /// Smoothed rate in bytes per second.
        rate_bps: u64,
    },
    /// A transfer ended.
    TransferFinished {
        /// Share id.
        share: String,
        /// Session id.
        session: String,
        /// Transfer id.
        transfer: u64,
        /// How it ended.
        outcome: TransferOutcome,
        /// Bytes handed to the socket.
        sent: u64,
        /// Wall time in milliseconds.
        duration_ms: u64,
    },
    /// A share ended (stopped, expired, limit reached, shutdown). Emitted once,
    /// after the share's `SessionClosed` events.
    ShareStopped {
        /// Share id.
        share: String,
        /// Why it ended.
        reason: StopReason,
    },
    /// A non-fatal problem the sender and the receiver should know about.
    Warning {
        /// Share id.
        share: String,
        /// The affected session, if any.
        session: Option<String>,
        /// Human-readable message.
        message: String,
    },
}

impl Event {
    /// The share this event belongs to.
    #[must_use]
    pub fn share(&self) -> &str {
        match self {
            Self::SessionOpened { share, .. }
            | Self::SessionClosed { share, .. }
            | Self::TransferStarted { share, .. }
            | Self::TransferProgress { share, .. }
            | Self::TransferFinished { share, .. }
            | Self::ShareStopped { share, .. }
            | Self::Warning { share, .. } => share,
        }
    }

    /// The session this event belongs to, if it is session-scoped.
    #[must_use]
    pub fn session(&self) -> Option<&str> {
        match self {
            Self::SessionOpened { session, .. }
            | Self::SessionClosed { session, .. }
            | Self::TransferStarted { session, .. }
            | Self::TransferProgress { session, .. }
            | Self::TransferFinished { session, .. } => Some(session),
            Self::Warning { session, .. } => session.as_deref(),
            Self::ShareStopped { .. } => None,
        }
    }
}

/// Cloneable handle to the broadcast channel.
#[derive(Debug, Clone)]
pub struct EventBus {
    tx: broadcast::Sender<Event>,
}

impl EventBus {
    /// A bus with [`EVENT_CAPACITY`] slots.
    #[must_use]
    pub fn new() -> Self {
        Self {
            tx: broadcast::channel(EVENT_CAPACITY).0,
        }
    }

    /// Publishes `event`; silently dropped when nobody listens.
    pub fn emit(&self, event: Event) {
        let _ = self.tx.send(event);
    }

    /// A new subscriber that sees events emitted from now on.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.tx.subscribe()
    }
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::broadcast::error::RecvError;

    fn warn(n: usize) -> Event {
        Event::Warning {
            share: "s".into(),
            session: None,
            message: n.to_string(),
        }
    }

    #[tokio::test]
    async fn lagging_subscribers_skip_instead_of_blocking() {
        let bus = EventBus::new();
        let mut rx = bus.subscribe();
        for i in 0..(EVENT_CAPACITY + 10) {
            bus.emit(warn(i)); // never blocks
        }
        assert!(matches!(rx.recv().await, Err(RecvError::Lagged(_))));
        assert!(rx.recv().await.is_ok(), "continues after lagging");
    }

    #[test]
    fn emit_without_subscribers_is_fine() {
        EventBus::new().emit(warn(1));
    }

    #[test]
    fn scoping_accessors() {
        let e = warn(1);
        assert_eq!(e.share(), "s");
        assert_eq!(e.session(), None);
        assert_eq!(TransferOutcome::Error("x".into()).as_str(), "error");
        assert_eq!(TransferKind::Zip.as_str(), "zip");
    }
}

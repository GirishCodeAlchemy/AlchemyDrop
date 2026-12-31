//! Forwards [`AdminEvent`]s from the service to the window.
//!
//! * `admin://event` carries one event as JSON.
//! * `admin://resync` means "events were lost, read everything again".
//! * `TransferProgress` is coalesced to at most four events per second per
//!   transfer (the newest value wins), so a fast transfer cannot flood the
//!   webview.
//! * A new receiver rings the terminal bell when stdout is a terminal.

use alchemydrop_core::admin::AdminEvent;
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use tokio::sync::broadcast::{self, error::RecvError};
use tokio_util::sync::CancellationToken;

/// Event name for one [`AdminEvent`].
pub const EVENT: &str = "admin://event";
/// Event name telling the window to refetch everything.
pub const RESYNC: &str = "admin://resync";
/// Smallest gap between two progress events of one transfer (4 Hz).
pub const MIN_PROGRESS_GAP: Duration = Duration::from_millis(250);

/// Where forwarded events go (the Tauri window; a recorder in tests).
pub trait EventSink: Send + Sync + 'static {
    /// Delivers `payload` under `event`.
    fn emit(&self, event: &str, payload: serde_json::Value);
}

/// Rate-limits `TransferProgress` per transfer.
///
/// Time is passed in, so the policy is testable without sleeping.
#[derive(Debug)]
pub struct ProgressCoalescer {
    min_gap: Duration,
    last_emit: HashMap<u64, Instant>,
    pending: HashMap<u64, AdminEvent>,
}

impl ProgressCoalescer {
    /// A coalescer that lets one progress event per transfer through every `min_gap`.
    #[must_use]
    pub fn new(min_gap: Duration) -> Self {
        Self {
            min_gap,
            last_emit: HashMap::new(),
            pending: HashMap::new(),
        }
    }

    /// Offers an event; returns it if it may be sent now. A progress event
    /// that came too soon is held back (replacing an older held one) and is
    /// released by [`flush`](Self::flush).
    pub fn push(&mut self, event: AdminEvent, now: Instant) -> Option<AdminEvent> {
        match &event {
            AdminEvent::TransferProgress { transfer, .. } => {
                let id = *transfer;
                let due = self
                    .last_emit
                    .get(&id)
                    .is_none_or(|last| now.duration_since(*last) >= self.min_gap);
                if due {
                    self.last_emit.insert(id, now);
                    self.pending.remove(&id);
                    Some(event)
                } else {
                    self.pending.insert(id, event);
                    None
                }
            }
            AdminEvent::TransferFinished { transfer, .. } => {
                // The final numbers are in the finish event itself.
                self.pending.remove(transfer);
                self.last_emit.remove(transfer);
                Some(event)
            }
            _ => Some(event),
        }
    }

    /// Releases every held-back progress event that is now allowed.
    pub fn flush(&mut self, now: Instant) -> Vec<AdminEvent> {
        let due: Vec<u64> = self
            .pending
            .keys()
            .copied()
            .filter(|id| {
                self.last_emit
                    .get(id)
                    .is_none_or(|last| now.duration_since(*last) >= self.min_gap)
            })
            .collect();
        let mut out = Vec::with_capacity(due.len());
        for id in due {
            if let Some(event) = self.pending.remove(&id) {
                self.last_emit.insert(id, now);
                out.push(event);
            }
        }
        out
    }

    /// When the next held-back event becomes due, if any is waiting.
    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        self.pending
            .keys()
            .filter_map(|id| self.last_emit.get(id))
            .map(|last| *last + self.min_gap)
            .min()
    }

    /// Forgets everything (after a resync the window refetches state).
    pub fn clear(&mut self) {
        self.pending.clear();
        self.last_emit.clear();
    }
}

/// Settings of [`forward`].
pub struct ForwardConfig {
    /// Minimum gap between progress events of one transfer.
    pub min_progress_gap: Duration,
    /// Called when a receiver connects (the terminal bell).
    pub on_receiver_connected: Box<dyn Fn() + Send + Sync>,
}

impl ForwardConfig {
    /// 4 Hz progress and the terminal bell.
    #[must_use]
    pub fn standard() -> Self {
        Self {
            min_progress_gap: MIN_PROGRESS_GAP,
            on_receiver_connected: Box::new(ring_bell),
        }
    }
}

/// Rings the terminal bell if stdout is a terminal.
pub fn ring_bell() {
    use std::io::{IsTerminal, Write};
    let mut out = std::io::stdout();
    if out.is_terminal() {
        let _ = out.write_all(b"\x07");
        let _ = out.flush();
    }
}

fn send(sink: &dyn EventSink, event: &AdminEvent) {
    match serde_json::to_value(event) {
        Ok(payload) => sink.emit(EVENT, payload),
        Err(e) => tracing::warn!(error = %e, "could not serialize an admin event"),
    }
}

/// Pumps events from `rx` to `sink` until `stop` is cancelled or the service
/// closes. A lagging receiver sends [`RESYNC`] so the window refetches.
pub async fn forward(
    mut rx: broadcast::Receiver<AdminEvent>,
    sink: &dyn EventSink,
    config: ForwardConfig,
    stop: CancellationToken,
) {
    let mut coalescer = ProgressCoalescer::new(config.min_progress_gap);
    loop {
        let deadline = coalescer.next_deadline();
        let wait = async {
            match deadline {
                Some(at) => tokio::time::sleep_until(tokio::time::Instant::from_std(at)).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = stop.cancelled() => return,
            () = wait => {
                for event in coalescer.flush(Instant::now()) {
                    send(sink, &event);
                }
            }
            received = rx.recv() => match received {
                Ok(event) => {
                    if matches!(event, AdminEvent::SessionOpened { .. }) {
                        (config.on_receiver_connected)();
                    }
                    if let Some(event) = coalescer.push(event, Instant::now()) {
                        send(sink, &event);
                    }
                }
                Err(RecvError::Lagged(missed)) => {
                    tracing::debug!(missed, "window event stream lagged; asking for a resync");
                    coalescer.clear();
                    sink.emit(RESYNC, serde_json::Value::Null);
                }
                Err(RecvError::Closed) => return,
            }
        }
    }
}

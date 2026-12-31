//! Transfer metering: counts the bytes a response body hands to the socket,
//! derives a smoothed rate on a single ticker task and publishes
//! [`Event`]s.
//!
//! * [`Meter::begin`] registers a transfer and emits `TransferStarted`.
//! * [`MeterStream`] wraps a body stream, counts every chunk and ends the
//!   transfer when it is dropped. Dropping before the last byte is how a
//!   client abort is detected (hyper drops the body when the connection dies).
//! * One ticker (250 ms) publishes `TransferProgress` for every active
//!   transfer. The rate is an exponentially weighted moving average
//!   (α = 0.3) over the trailing one-second window.

use crate::events::{Event, EventBus, TransferKind, TransferOutcome};
use bytes::Bytes;
use std::{
    collections::{HashMap, VecDeque},
    io,
    pin::Pin,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, Weak,
    },
    task::{Context, Poll},
    time::Duration,
};
use tokio::time::Instant;
use tokio_stream::Stream;
use tokio_util::sync::CancellationToken;

/// Progress events are published at this interval (4 Hz).
pub const TICK: Duration = Duration::from_millis(250);
/// Weight of the newest one-second window in the rate average.
const EWMA_ALPHA: f64 = 0.3;
/// Samples kept per transfer: five ticks span one second.
const WINDOW_SAMPLES: usize = 5;

/// Immutable facts about one transfer plus its live byte counter.
#[derive(Debug)]
pub struct TransferInfo {
    /// Process-unique id.
    pub id: u64,
    /// Share id.
    pub share: String,
    /// Session id.
    pub session: String,
    /// File or ZIP.
    pub kind: TransferKind,
    /// File or archive name.
    pub label: String,
    /// Bytes that will be sent, if known.
    pub total: Option<u64>,
    /// First byte of a range request.
    pub range_start: u64,
    /// When the transfer began.
    pub started: Instant,
    sent: AtomicU64,
}

impl TransferInfo {
    /// Bytes handed to the socket so far.
    #[must_use]
    pub fn sent(&self) -> u64 {
        self.sent.load(Ordering::Relaxed)
    }
}

/// A point-in-time view of an active transfer (for sender UIs).
#[derive(Debug, Clone)]
pub struct TransferSnapshot {
    /// Transfer id.
    pub id: u64,
    /// Share id.
    pub share: String,
    /// Session id.
    pub session: String,
    /// File or ZIP.
    pub kind: TransferKind,
    /// File or archive name.
    pub label: String,
    /// Bytes sent so far.
    pub sent: u64,
    /// Bytes that will be sent, if known.
    pub total: Option<u64>,
    /// Smoothed rate in bytes per second.
    pub rate_bps: u64,
}

#[derive(Debug)]
struct Tracked {
    info: Arc<TransferInfo>,
    samples: VecDeque<(Instant, u64)>,
    ewma: f64,
    rated: bool,
}

/// Registry of active transfers plus the progress ticker.
#[derive(Debug)]
pub struct Meter {
    bus: EventBus,
    next_id: AtomicU64,
    active: Mutex<HashMap<u64, Tracked>>,
    ticking: AtomicBool,
}

impl Meter {
    /// A meter publishing to `bus`.
    #[must_use]
    pub fn new(bus: EventBus) -> Arc<Self> {
        Arc::new(Self {
            bus,
            next_id: AtomicU64::new(1),
            active: Mutex::new(HashMap::new()),
            ticking: AtomicBool::new(false),
        })
    }

    /// The bus this meter publishes to.
    #[must_use]
    pub fn bus(&self) -> &EventBus {
        &self.bus
    }

    /// Registers a transfer, emits `TransferStarted` and makes sure the
    /// ticker runs. Must be called inside a Tokio runtime.
    ///
    /// # Panics
    /// If the registry lock is poisoned by a panic in another thread.
    #[allow(clippy::expect_used, clippy::too_many_arguments)]
    pub fn begin(
        self: &Arc<Self>,
        share: &str,
        session: &str,
        kind: TransferKind,
        label: &str,
        total: Option<u64>,
        range_start: u64,
        cancel: CancellationToken,
    ) -> TransferHandle {
        let info = Arc::new(TransferInfo {
            id: self.next_id.fetch_add(1, Ordering::Relaxed),
            share: share.to_string(),
            session: session.to_string(),
            kind,
            label: label.to_string(),
            total,
            range_start,
            started: Instant::now(),
            sent: AtomicU64::new(0),
        });
        {
            let mut map = self.active.lock().expect("meter lock poisoned");
            map.insert(
                info.id,
                Tracked {
                    info: Arc::clone(&info),
                    samples: VecDeque::from([(info.started, 0)]),
                    ewma: 0.0,
                    rated: false,
                },
            );
            if !self.ticking.swap(true, Ordering::SeqCst) {
                let weak = Arc::downgrade(self);
                tokio::spawn(ticker(weak));
            }
        }
        self.bus.emit(Event::TransferStarted {
            share: info.share.clone(),
            session: info.session.clone(),
            transfer: info.id,
            kind,
            label: info.label.clone(),
            total,
            range_start,
        });
        TransferHandle {
            info,
            meter: Arc::clone(self),
            outcome: None,
            cancel,
            on_finish: None,
        }
    }

    /// Active transfers right now.
    ///
    /// # Panics
    /// If the registry lock is poisoned by a panic in another thread.
    #[must_use]
    #[allow(clippy::expect_used)]
    pub fn active(&self) -> Vec<TransferSnapshot> {
        let map = self.active.lock().expect("meter lock poisoned");
        let mut v: Vec<TransferSnapshot> = map
            .values()
            .map(|t| TransferSnapshot {
                id: t.info.id,
                share: t.info.share.clone(),
                session: t.info.session.clone(),
                kind: t.info.kind,
                label: t.info.label.clone(),
                sent: t.info.sent(),
                total: t.info.total,
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                rate_bps: t.ewma.max(0.0) as u64,
            })
            .collect();
        v.sort_by_key(|s| s.id);
        v
    }

    /// One ticker step. Returns `false` (and clears the running flag) when
    /// nothing is active any more.
    #[allow(clippy::expect_used)]
    fn tick(&self) -> bool {
        let now = Instant::now();
        let mut events = Vec::new();
        {
            let mut map = self.active.lock().expect("meter lock poisoned");
            if map.is_empty() {
                self.ticking.store(false, Ordering::SeqCst);
                return false;
            }
            for t in map.values_mut() {
                let sent = t.info.sent();
                t.samples.push_back((now, sent));
                while t.samples.len() > WINDOW_SAMPLES {
                    t.samples.pop_front();
                }
                if let Some(&(t0, s0)) = t.samples.front() {
                    let dt = now.duration_since(t0).as_secs_f64();
                    if dt > 0.0 {
                        #[allow(clippy::cast_precision_loss)]
                        let rate = sent.saturating_sub(s0) as f64 / dt;
                        t.ewma = if t.rated {
                            EWMA_ALPHA * rate + (1.0 - EWMA_ALPHA) * t.ewma
                        } else {
                            rate
                        };
                        t.rated = true;
                    }
                }
                events.push(Event::TransferProgress {
                    share: t.info.share.clone(),
                    session: t.info.session.clone(),
                    transfer: t.info.id,
                    sent,
                    total: t.info.total,
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    rate_bps: t.ewma.max(0.0) as u64,
                });
            }
        }
        for e in events {
            self.bus.emit(e);
        }
        true
    }

    #[allow(clippy::expect_used)]
    fn finish(&self, info: &Arc<TransferInfo>, outcome: TransferOutcome) {
        self.active
            .lock()
            .expect("meter lock poisoned")
            .remove(&info.id);
        self.bus.emit(Event::TransferFinished {
            share: info.share.clone(),
            session: info.session.clone(),
            transfer: info.id,
            outcome,
            sent: info.sent(),
            duration_ms: u64::try_from(info.started.elapsed().as_millis()).unwrap_or(u64::MAX),
        });
    }
}

async fn ticker(meter: Weak<Meter>) {
    let mut interval = tokio::time::interval(TICK);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    interval.tick().await; // the first tick fires immediately
    loop {
        interval.tick().await;
        let Some(m) = meter.upgrade() else { return };
        if !m.tick() {
            return;
        }
    }
}

/// Callback run once when a transfer ends, after `TransferFinished` was published.
type FinishHook = Box<dyn FnOnce(&TransferInfo, &TransferOutcome) + Send>;

/// One registered transfer. Ending is automatic: dropping the handle
/// publishes `TransferFinished` exactly once.
pub struct TransferHandle {
    info: Arc<TransferInfo>,
    meter: Arc<Meter>,
    outcome: Option<TransferOutcome>,
    cancel: CancellationToken,
    on_finish: Option<FinishHook>,
}

impl std::fmt::Debug for TransferHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TransferHandle")
            .field("info", &self.info)
            .field("outcome", &self.outcome)
            .finish_non_exhaustive()
    }
}

impl TransferHandle {
    /// The transfer's facts and live counter.
    #[must_use]
    pub fn info(&self) -> &Arc<TransferInfo> {
        &self.info
    }

    /// Adds `n` bytes to the sent counter.
    pub fn add_sent(&self, n: u64) {
        self.info.sent.fetch_add(n, Ordering::Relaxed);
    }

    /// Records how the transfer ended (otherwise it is derived on drop).
    pub fn set_outcome(&mut self, outcome: TransferOutcome) {
        self.outcome = Some(outcome);
    }

    /// Runs `hook` once when the transfer ends (access log, download limits).
    /// It runs synchronously on the dropping thread, after `TransferFinished`
    /// was published, so keep it short and non-blocking.
    pub fn on_finish(
        &mut self,
        hook: impl FnOnce(&TransferInfo, &TransferOutcome) + Send + 'static,
    ) {
        self.on_finish = Some(Box::new(hook));
    }
}

impl Drop for TransferHandle {
    fn drop(&mut self) {
        let sent = self.info.sent();
        let outcome = self.outcome.take().unwrap_or_else(|| {
            if self.info.total.is_some_and(|t| sent >= t) {
                // hyper stops polling once Content-Length bytes were taken.
                TransferOutcome::Completed
            } else if self.cancel.is_cancelled() {
                TransferOutcome::Cancelled
            } else {
                TransferOutcome::ClientAborted
            }
        });
        self.meter.finish(&self.info, outcome.clone());
        if let Some(hook) = self.on_finish.take() {
            hook(&self.info, &outcome);
        }
    }
}

/// Wraps a body stream, counting bytes and ending the transfer on drop.
#[derive(Debug)]
pub struct MeterStream<S> {
    inner: S,
    handle: TransferHandle,
}

impl<S> MeterStream<S> {
    /// Meters `inner` under `handle`.
    pub fn new(inner: S, handle: TransferHandle) -> Self {
        Self { inner, handle }
    }
}

impl<S> Stream for MeterStream<S>
where
    S: Stream<Item = io::Result<Bytes>> + Unpin,
{
    type Item = io::Result<Bytes>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = &mut *self;
        match Pin::new(&mut this.inner).poll_next(cx) {
            Poll::Ready(Some(Ok(chunk))) => {
                this.handle.add_sent(chunk.len() as u64);
                Poll::Ready(Some(Ok(chunk)))
            }
            Poll::Ready(Some(Err(e))) => {
                let outcome = if e.kind() == io::ErrorKind::Interrupted
                    || this.handle.cancel.is_cancelled()
                {
                    TransferOutcome::Cancelled
                } else {
                    TransferOutcome::Error(e.to_string())
                };
                this.handle.set_outcome(outcome);
                Poll::Ready(Some(Err(e)))
            }
            Poll::Ready(None) => {
                let short = this
                    .handle
                    .info
                    .total
                    .is_some_and(|t| this.handle.info.sent() < t);
                this.handle
                    .set_outcome(if short && this.handle.cancel.is_cancelled() {
                        TransferOutcome::Cancelled
                    } else if short {
                        TransferOutcome::Error("stream ended early".to_string())
                    } else {
                        TransferOutcome::Completed
                    });
                Poll::Ready(None)
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::broadcast::Receiver;
    use tokio_stream::{iter, StreamExt};

    fn chunks(sizes: &[usize]) -> impl Stream<Item = io::Result<Bytes>> + Unpin {
        iter(
            sizes
                .iter()
                .map(|n| Ok(Bytes::from(vec![0u8; *n])))
                .collect::<Vec<_>>(),
        )
    }

    async fn finished(rx: &mut Receiver<Event>) -> (TransferOutcome, u64) {
        loop {
            if let Event::TransferFinished { outcome, sent, .. } = rx.recv().await.unwrap() {
                return (outcome, sent);
            }
        }
    }

    fn begin(meter: &Arc<Meter>, total: Option<u64>, cancel: CancellationToken) -> TransferHandle {
        meter.begin("sh", "se", TransferKind::File, "a.bin", total, 0, cancel)
    }

    #[tokio::test]
    async fn counts_bytes_and_completes() {
        let meter = Meter::new(EventBus::new());
        let mut rx = meter.bus().subscribe();
        let h = begin(&meter, Some(600), CancellationToken::new());
        let mut s = MeterStream::new(chunks(&[100, 200, 300]), h);
        while s.next().await.is_some() {}
        drop(s);
        assert_eq!(finished(&mut rx).await, (TransferOutcome::Completed, 600));
        assert!(meter.active().is_empty());
    }

    #[tokio::test]
    async fn dropping_early_is_a_client_abort() {
        let meter = Meter::new(EventBus::new());
        let mut rx = meter.bus().subscribe();
        let h = begin(&meter, Some(600), CancellationToken::new());
        let mut s = MeterStream::new(chunks(&[100, 200, 300]), h);
        s.next().await;
        drop(s);
        assert_eq!(
            finished(&mut rx).await,
            (TransferOutcome::ClientAborted, 100)
        );
    }

    #[tokio::test]
    async fn dropping_after_all_bytes_is_completed() {
        let meter = Meter::new(EventBus::new());
        let mut rx = meter.bus().subscribe();
        let h = begin(&meter, Some(300), CancellationToken::new());
        let mut s = MeterStream::new(chunks(&[100, 200]), h);
        s.next().await;
        s.next().await; // hyper never polls the final `None`
        drop(s);
        assert_eq!(finished(&mut rx).await, (TransferOutcome::Completed, 300));
    }

    #[tokio::test]
    async fn interrupted_stream_is_cancelled_and_other_errors_are_errors() {
        let meter = Meter::new(EventBus::new());
        let mut rx = meter.bus().subscribe();
        let h = begin(&meter, Some(10), CancellationToken::new());
        let mut s = MeterStream::new(
            iter(vec![Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "share stopped",
            ))]),
            h,
        );
        assert!(s.next().await.unwrap().is_err());
        drop(s);
        assert_eq!(finished(&mut rx).await.0, TransferOutcome::Cancelled);

        let h = begin(&meter, Some(10), CancellationToken::new());
        let mut s = MeterStream::new(iter(vec![Err(io::Error::other("disk"))]), h);
        assert!(s.next().await.unwrap().is_err());
        drop(s);
        assert!(matches!(
            finished(&mut rx).await.0,
            TransferOutcome::Error(m) if m == "disk"
        ));
    }

    #[tokio::test]
    async fn share_cancel_marks_abandoned_transfers_cancelled() {
        let meter = Meter::new(EventBus::new());
        let mut rx = meter.bus().subscribe();
        let cancel = CancellationToken::new();
        let h = begin(&meter, Some(10), cancel.clone());
        cancel.cancel();
        drop(h);
        assert_eq!(finished(&mut rx).await.0, TransferOutcome::Cancelled);
    }

    #[tokio::test(start_paused = true)]
    async fn progress_is_published_at_4hz_with_a_sane_rate() {
        let meter = Meter::new(EventBus::new());
        let mut rx = meter.bus().subscribe();
        let h = begin(&meter, Some(10_000_000), CancellationToken::new());
        let mut progress = Vec::new();
        for _ in 0..8 {
            h.add_sent(250_000); // 1 MB/s
            tokio::time::sleep(TICK).await;
            while let Ok(e) = rx.try_recv() {
                if let Event::TransferProgress { sent, rate_bps, .. } = e {
                    progress.push((sent, rate_bps));
                }
            }
        }
        assert!(
            (6..=9).contains(&progress.len()),
            "≈ one event per tick, got {}",
            progress.len()
        );
        let (_, rate) = *progress.last().unwrap();
        assert!(
            (800_000..=1_200_000).contains(&rate),
            "rate should settle near 1 MB/s, got {rate}"
        );
        drop(h);
        // ticker stops once nothing is active
        tokio::time::sleep(TICK * 3).await;
        assert!(!meter.ticking.load(Ordering::SeqCst));
    }

    #[tokio::test(start_paused = true)]
    async fn ticker_restarts_for_later_transfers() {
        let meter = Meter::new(EventBus::new());
        drop(begin(&meter, None, CancellationToken::new()));
        tokio::time::sleep(TICK * 3).await;
        assert!(!meter.ticking.load(Ordering::SeqCst));
        let mut rx = meter.bus().subscribe();
        let _h = begin(&meter, None, CancellationToken::new());
        tokio::time::sleep(TICK * 2).await;
        let mut saw = false;
        while let Ok(e) = rx.try_recv() {
            saw |= matches!(e, Event::TransferProgress { .. });
        }
        assert!(saw);
        assert_eq!(meter.active().len(), 1);
    }
}

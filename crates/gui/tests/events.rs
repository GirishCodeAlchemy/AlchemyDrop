//! The event forwarder: coalescing, resync on lag, the bell.
#![allow(
    missing_docs,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::disallowed_methods
)]

use alchemydrop_core::admin::{AdminEvent, SessionInfo};
use alchemydrop_gui::events::{
    forward, EventSink, ForwardConfig, ProgressCoalescer, EVENT, MIN_PROGRESS_GAP, RESYNC,
};
use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

fn progress(transfer: u64, sent: u64) -> AdminEvent {
    AdminEvent::TransferProgress {
        share: "s".into(),
        session: "sess".into(),
        transfer,
        sent,
        total: Some(1000),
        rate_bps: 10,
    }
}

fn finished(transfer: u64, sent: u64) -> AdminEvent {
    AdminEvent::TransferFinished {
        share: "s".into(),
        session: "sess".into(),
        transfer,
        outcome: "completed".into(),
        sent,
        duration_ms: 5,
    }
}

fn sent_of(e: &AdminEvent) -> u64 {
    match e {
        AdminEvent::TransferProgress { sent, .. } => *sent,
        other => panic!("not progress: {other:?}"),
    }
}

#[test]
fn coalescer_lets_at_most_four_progress_events_per_second_per_transfer() {
    let mut c = ProgressCoalescer::new(MIN_PROGRESS_GAP);
    let t0 = Instant::now();
    let mut emitted = Vec::new();
    // 1000 events over 2 seconds (every 2 ms) for transfer 1, plus a few for transfer 2.
    for i in 0..1000u64 {
        let now = t0 + Duration::from_millis(i * 2);
        if c.push(progress(1, i), now).is_some() {
            emitted.push((1, now));
        }
        if i % 100 == 0 && c.push(progress(2, i), now).is_some() {
            emitted.push((2, now));
        }
        for e in c.flush(now) {
            if let AdminEvent::TransferProgress { transfer, .. } = e {
                emitted.push((transfer, now));
            }
        }
    }
    let first: Vec<_> = emitted.iter().filter(|(t, _)| *t == 1).collect();
    // 2 seconds at 4 Hz: 8 or 9 events, never more.
    assert!(first.len() <= 9, "{} events", first.len());
    assert!(first.len() >= 7, "{} events", first.len());
    for pair in first.windows(2) {
        assert!(pair[1].1.duration_since(pair[0].1) >= MIN_PROGRESS_GAP);
    }
    // Transfers are limited independently.
    assert!(emitted.iter().any(|(t, _)| *t == 2));
}

#[test]
fn coalescer_keeps_the_newest_value_and_releases_it_when_due() {
    let mut c = ProgressCoalescer::new(Duration::from_millis(250));
    let t0 = Instant::now();
    assert_eq!(sent_of(&c.push(progress(1, 10), t0).unwrap()), 10);
    assert!(c
        .push(progress(1, 20), t0 + Duration::from_millis(50))
        .is_none());
    assert!(c
        .push(progress(1, 30), t0 + Duration::from_millis(100))
        .is_none());
    assert_eq!(c.next_deadline(), Some(t0 + Duration::from_millis(250)));
    assert!(c.flush(t0 + Duration::from_millis(200)).is_empty());
    let out = c.flush(t0 + Duration::from_millis(250));
    assert_eq!(out.len(), 1);
    assert_eq!(sent_of(&out[0]), 30, "the newest value wins");
    assert_eq!(c.next_deadline(), None);
}

#[test]
fn coalescer_never_delays_other_events_and_finish_drops_held_progress() {
    let mut c = ProgressCoalescer::new(Duration::from_millis(250));
    let t0 = Instant::now();
    let _ = c.push(progress(1, 1), t0);
    assert!(c.push(progress(1, 2), t0).is_none());
    // Everything that is not progress passes at once.
    assert!(c.push(AdminEvent::Resync, t0).is_some());
    assert!(c.push(AdminEvent::AggregateRate { bps: 1 }, t0).is_some());
    let stopped = AdminEvent::ShareStopped {
        id: "s".into(),
        reason: alchemydrop_core::admin::StopReason::User,
    };
    assert!(c.push(stopped, t0).is_some());
    // The finish event carries the final numbers; held progress is discarded.
    assert!(c.push(finished(1, 999), t0).is_some());
    assert!(c.flush(t0 + Duration::from_secs(5)).is_empty());
    assert_eq!(c.next_deadline(), None);
    // A new transfer with a reused id starts fresh.
    assert!(c
        .push(progress(1, 5), t0 + Duration::from_millis(10))
        .is_some());
}

#[derive(Default, Clone)]
struct Recorder(Arc<Mutex<Vec<(String, serde_json::Value)>>>);

impl EventSink for Recorder {
    fn emit(&self, event: &str, payload: serde_json::Value) {
        self.0.lock().unwrap().push((event.to_string(), payload));
    }
}

impl Recorder {
    fn names(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .map(|(n, _)| n.clone())
            .collect()
    }
}

fn config(gap_ms: u64, bell: Arc<AtomicUsize>) -> ForwardConfig {
    ForwardConfig {
        min_progress_gap: Duration::from_millis(gap_ms),
        on_receiver_connected: Box::new(move || {
            bell.fetch_add(1, Ordering::SeqCst);
        }),
    }
}

async fn wait_until(mut ok: impl FnMut() -> bool) {
    for _ in 0..200 {
        if ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out");
}

#[tokio::test]
async fn forwarder_coalesces_a_fast_transfer_and_delivers_the_last_value() {
    let (tx, rx) = broadcast::channel(4096);
    let sink = Recorder::default();
    let stop = CancellationToken::new();
    let task = {
        let sink = sink.clone();
        let stop = stop.clone();
        tokio::spawn(async move {
            forward(rx, &sink, config(50, Arc::default()), stop).await;
        })
    };
    // 400 ms of events every 2 ms.
    let started = Instant::now();
    let mut n = 0u64;
    while started.elapsed() < Duration::from_millis(400) {
        n += 1;
        tx.send(progress(7, n)).unwrap();
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    let total_sent = n;
    assert!(total_sent > 50, "{total_sent}");
    // The held-back last value is released on its own.
    wait_until(|| {
        sink.0
            .lock()
            .unwrap()
            .last()
            .is_some_and(|(_, p)| p["sent"] == total_sent)
    })
    .await;
    let delivered = sink.0.lock().unwrap().len();
    // 400 ms / 50 ms gap: about 8, definitely not hundreds.
    assert!(delivered <= 12, "{delivered} delivered of {total_sent}");
    assert!(sink.names().iter().all(|n| n == EVENT));
    let first = sink.0.lock().unwrap()[0].1.clone();
    assert_eq!(first["type"], "transfer_progress");
    stop.cancel();
    task.await.unwrap();
}

#[tokio::test]
async fn forwarder_asks_for_a_resync_when_it_lags_and_rings_the_bell() {
    // Tiny buffer: sending more than 4 events before the forwarder reads makes it lag.
    let (tx, rx) = broadcast::channel(4);
    for i in 0..50u64 {
        tx.send(progress(1, i)).unwrap();
    }
    let sink = Recorder::default();
    let bell = Arc::new(AtomicUsize::new(0));
    let stop = CancellationToken::new();
    let task = {
        let sink = sink.clone();
        let stop = stop.clone();
        let bell = Arc::clone(&bell);
        tokio::spawn(async move { forward(rx, &sink, config(250, bell), stop).await })
    };
    wait_until(|| sink.names().iter().any(|n| n == RESYNC)).await;

    // A receiver connecting rings the bell once and is forwarded.
    tx.send(AdminEvent::SessionOpened {
        share: "s".into(),
        session: SessionInfo {
            id: "sess".into(),
            share: "s".into(),
            ip: "192.168.1.34".into(),
            user_agent: "Chrome/macOS".into(),
            connected_at: 0,
            bytes_sent: 0,
            rate_bps: 0,
            active_transfers: 0,
        },
    })
    .unwrap();
    wait_until(|| {
        sink.0
            .lock()
            .unwrap()
            .iter()
            .any(|(n, p)| n == EVENT && p["type"] == "session_opened")
    })
    .await;
    assert_eq!(bell.load(Ordering::SeqCst), 1);

    // The service closing ends the forwarder.
    drop(tx);
    task.await.unwrap();
}

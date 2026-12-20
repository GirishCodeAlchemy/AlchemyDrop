//! Keep-awake while transfers are active.
//!
//! [`PowerGuard`] watches the number of active transfers. When it goes from
//! zero to at least one the guard asks its [`PowerBackend`] to prevent idle
//! sleep (the display may still sleep); when it drops back to zero the hold is
//! released after a grace period ([`RELEASE_GRACE`]), so a queue of short
//! downloads does not flap the assertion. Failing to acquire is a warning,
//! never an error, and it is logged **once per process**: on Linux the backend
//! is a systemd-logind inhibitor over the system D-Bus, which is absent in
//! containers and on machines without systemd, and repeating the same warning
//! for every download would only be noise.

use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::time::Instant;

/// How long the hold survives after the last transfer ended.
pub const RELEASE_GRACE: Duration = Duration::from_secs(30);

/// Something that keeps the machine awake while it is alive.
pub trait PowerHold: Send {}

impl<T: Send> PowerHold for T {}

/// Platform power management.
pub trait PowerBackend: Send + Sync {
    /// Prevents idle sleep until the returned hold is dropped.
    ///
    /// # Errors
    /// A human-readable reason when the OS refuses.
    fn acquire(&self) -> Result<Box<dyn PowerHold>, String>;
}

/// The real backend (`keepawake`): prevents idle sleep, allows display sleep.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemPower;

impl PowerBackend for SystemPower {
    fn acquire(&self) -> Result<Box<dyn PowerHold>, String> {
        #[cfg(windows)]
        {
            // `SetThreadExecutionState` belongs to the calling *thread*: the
            // request ends when that thread exits and cannot be cancelled from
            // another one. `PowerGuard` acquires on whatever worker calls it
            // and releases from a timer task, so the request lives on a
            // dedicated long-lived thread instead (M9).
            PinnedHold::spawn("alchemydrop-keepawake", create_keepawake)
                .map(|hold| Box::new(hold) as Box<dyn PowerHold>)
        }
        #[cfg(not(windows))]
        {
            create_keepawake().map(|hold| Box::new(hold) as Box<dyn PowerHold>)
        }
    }
}

/// Asks the OS to prevent idle sleep (not display sleep) until dropped.
fn create_keepawake() -> Result<keepawake::KeepAwake, String> {
    keepawake::Builder::default()
        .display(false)
        .idle(true)
        .sleep(false)
        .reason("AlchemyDrop is transferring files")
        .app_name("AlchemyDrop")
        .app_reverse_domain("com.alchemydrop.cli")
        .create()
        .map_err(|e| e.to_string())
}

/// A value that is created on, lives on and is dropped on **one dedicated
/// thread**, for OS resources that are tied to the thread that made them
/// (Windows `SetThreadExecutionState`). Dropping the `PinnedHold` tells the
/// thread to drop the value and waits for it, so the resource is gone when
/// `drop` returns.
#[cfg(any(windows, test))]
struct PinnedHold {
    stop: Option<std::sync::mpsc::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[cfg(any(windows, test))]
impl PinnedHold {
    /// Runs `create` on a new named thread and keeps its result alive there.
    ///
    /// # Errors
    /// The error of `create`, or a description when the thread cannot start.
    fn spawn<T, F>(name: &str, create: F) -> Result<Self, String>
    where
        F: FnOnce() -> Result<T, String> + Send + 'static,
    {
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
        let thread = std::thread::Builder::new()
            .name(name.to_string())
            .spawn(move || match create() {
                Ok(value) => {
                    let _ = ready_tx.send(Ok(()));
                    // Returns when the sender is dropped or a message arrives.
                    let _ = stop_rx.recv();
                    drop(value);
                }
                Err(reason) => {
                    let _ = ready_tx.send(Err(reason));
                }
            })
            .map_err(|e| format!("could not start the keep-awake thread: {e}"))?;
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                stop: Some(stop_tx),
                thread: Some(thread),
            }),
            Ok(Err(reason)) => {
                let _ = thread.join();
                Err(reason)
            }
            Err(_) => {
                let _ = thread.join();
                Err("the keep-awake thread stopped unexpectedly".to_string())
            }
        }
    }
}

#[cfg(any(windows, test))]
impl Drop for PinnedHold {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

enum Hold {
    /// Nothing held.
    Idle,
    /// A hold is active; dropping it releases the OS assertion.
    Held(#[allow(dead_code)] Box<dyn PowerHold>),
    /// Acquiring failed; do not retry until activity stops and resumes.
    Failed,
}

struct State {
    hold: Hold,
    active: usize,
    /// Bumped whenever a pending release must be cancelled.
    generation: u64,
    release_at: Option<Instant>,
}

struct Inner {
    backend: Box<dyn PowerBackend>,
    grace: Duration,
    /// Set after the first "could not keep awake" warning.
    warned: AtomicBool,
    state: Mutex<State>,
}

/// Holds the machine awake while at least one transfer is active.
#[derive(Clone)]
pub struct PowerGuard {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for PowerGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PowerGuard")
            .field("held", &self.is_held())
            .finish_non_exhaustive()
    }
}

impl PowerGuard {
    /// A guard using the operating system.
    #[must_use]
    pub fn system() -> Self {
        Self::new(Box::new(SystemPower), RELEASE_GRACE)
    }

    /// A guard with a custom backend and release grace period.
    #[must_use]
    pub fn new(backend: Box<dyn PowerBackend>, grace: Duration) -> Self {
        Self {
            inner: Arc::new(Inner {
                backend,
                grace,
                warned: AtomicBool::new(false),
                state: Mutex::new(State {
                    hold: Hold::Idle,
                    active: 0,
                    generation: 0,
                    release_at: None,
                }),
            }),
        }
    }

    #[allow(clippy::expect_used)]
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.inner.state.lock().expect("power guard lock poisoned")
    }

    /// True while the machine is being kept awake.
    #[must_use]
    pub fn is_held(&self) -> bool {
        matches!(self.lock().hold, Hold::Held(_))
    }

    /// Reports the current number of active transfers. Idempotent: callers
    /// pass the absolute count, so a missed event cannot desynchronise the guard.
    /// Must be called inside a Tokio runtime (it schedules the delayed release).
    pub fn update(&self, active: usize) {
        let mut state = self.lock();
        state.active = active;
        if active > 0 {
            // Activity cancels a pending release.
            state.generation += 1;
            state.release_at = None;
            if matches!(state.hold, Hold::Idle) {
                match self.inner.backend.acquire() {
                    Ok(hold) => {
                        tracing::debug!("keep-awake acquired");
                        state.hold = Hold::Held(hold);
                    }
                    Err(reason) => {
                        self.warn_once(&reason);
                        state.hold = Hold::Failed;
                    }
                }
            }
        } else if state.release_at.is_none() {
            match state.hold {
                Hold::Idle => {}
                Hold::Failed => state.hold = Hold::Idle,
                Hold::Held(_) => {
                    state.generation += 1;
                    let generation = state.generation;
                    // The deadline is fixed now, not when the task first runs.
                    let deadline = Instant::now() + self.inner.grace;
                    state.release_at = Some(deadline);
                    let guard = self.clone();
                    drop(state);
                    tokio::spawn(async move {
                        tokio::time::sleep_until(deadline).await;
                        guard.release_if_idle(generation);
                    });
                }
            }
        }
    }

    /// Logs the first failure as a warning and later ones at debug level.
    /// Returns true when it was the first.
    fn warn_once(&self, reason: &str) -> bool {
        let first = !self.inner.warned.swap(true, Ordering::Relaxed);
        if first {
            tracing::warn!(
                %reason,
                "could not keep the computer awake; it may sleep during long transfers (this is only logged once)"
            );
        } else {
            tracing::debug!(%reason, "could not keep the computer awake");
        }
        first
    }

    fn release_if_idle(&self, generation: u64) {
        let mut state = self.lock();
        if state.generation == generation && state.active == 0 {
            if matches!(state.hold, Hold::Held(_)) {
                tracing::debug!("keep-awake released");
            }
            state.hold = Hold::Idle;
            state.release_at = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    /// Counts acquisitions and live holds.
    #[derive(Default)]
    struct Fake {
        acquired: Arc<AtomicUsize>,
        live: Arc<AtomicUsize>,
        fail: bool,
    }

    struct FakeHold(Arc<AtomicUsize>);
    impl Drop for FakeHold {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }

    impl PowerBackend for Fake {
        fn acquire(&self) -> Result<Box<dyn PowerHold>, String> {
            if self.fail {
                return Err("denied".to_string());
            }
            self.acquired.fetch_add(1, Ordering::SeqCst);
            self.live.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(FakeHold(Arc::clone(&self.live))))
        }
    }

    fn guard(fake: Fake) -> (PowerGuard, Arc<AtomicUsize>, Arc<AtomicUsize>) {
        let (acquired, live) = (Arc::clone(&fake.acquired), Arc::clone(&fake.live));
        (
            PowerGuard::new(Box::new(fake), Duration::from_secs(30)),
            acquired,
            live,
        )
    }

    #[tokio::test(start_paused = true)]
    async fn acquires_on_first_transfer_and_releases_after_the_grace_period() {
        let (g, acquired, live) = guard(Fake::default());
        assert!(!g.is_held());
        g.update(1);
        assert!(g.is_held());
        g.update(3); // more transfers: still one hold
        assert_eq!(acquired.load(Ordering::SeqCst), 1);

        g.update(0);
        tokio::time::advance(Duration::from_secs(29)).await;
        tokio::task::yield_now().await;
        assert!(g.is_held(), "still inside the grace period");
        tokio::time::advance(Duration::from_secs(2)).await;
        tokio::task::yield_now().await;
        assert!(!g.is_held());
        assert_eq!(live.load(Ordering::SeqCst), 0, "the hold was dropped");
    }

    #[tokio::test(start_paused = true)]
    async fn activity_within_the_grace_period_keeps_the_same_hold() {
        let (g, acquired, live) = guard(Fake::default());
        g.update(1);
        g.update(0);
        tokio::time::advance(Duration::from_secs(20)).await;
        g.update(1); // a new download starts before the release
        tokio::time::advance(Duration::from_mins(1)).await;
        tokio::task::yield_now().await;
        assert!(g.is_held(), "the stale release must not fire");
        assert_eq!(acquired.load(Ordering::SeqCst), 1, "no re-acquire");
        assert_eq!(live.load(Ordering::SeqCst), 1);

        g.update(0);
        tokio::time::advance(Duration::from_secs(31)).await;
        tokio::task::yield_now().await;
        assert!(!g.is_held());
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_acquire_is_not_fatal_and_retries_after_idle() {
        let (g, _, _) = guard(Fake {
            fail: true,
            ..Fake::default()
        });
        g.update(1);
        assert!(!g.is_held());
        g.update(2); // no retry storm while busy
        g.update(0);
        g.update(1); // a later burst of activity tries again (and fails again)
        assert!(!g.is_held());
    }

    #[tokio::test(start_paused = true)]
    async fn the_failure_is_reported_only_the_first_time() {
        let (g, _, _) = guard(Fake {
            fail: true,
            ..Fake::default()
        });
        assert!(g.warn_once("no D-Bus"), "first failure is announced");
        assert!(!g.warn_once("no D-Bus"), "later failures stay quiet");
        // and the real flow keeps working after the failure
        g.update(1);
        g.update(0);
        g.update(1);
        assert!(!g.is_held());
        assert!(!g.warn_once("again"));
    }

    /// Records the thread that created and dropped it.
    struct ThreadMark {
        created: std::thread::ThreadId,
        dropped_on: Arc<Mutex<Option<std::thread::ThreadId>>>,
    }
    impl Drop for ThreadMark {
        fn drop(&mut self) {
            *self.dropped_on.lock().unwrap() = Some(std::thread::current().id());
        }
    }

    /// The OS request of `SetThreadExecutionState` is per thread, so the value
    /// must be dropped on the thread that created it, whichever thread drops
    /// the `PinnedHold`.
    #[test]
    fn a_pinned_hold_is_created_and_dropped_on_the_same_dedicated_thread() {
        let dropped_on = Arc::new(Mutex::new(None));
        let created = Arc::new(Mutex::new(None));
        let (d, c) = (Arc::clone(&dropped_on), Arc::clone(&created));
        let hold = PinnedHold::spawn("test-keepawake", move || {
            let mark = ThreadMark {
                created: std::thread::current().id(),
                dropped_on: d,
            };
            *c.lock().unwrap() = Some(mark.created);
            Ok(mark)
        })
        .unwrap();
        assert!(dropped_on.lock().unwrap().is_none(), "alive while held");
        // Drop from a different thread, as the guard's timer task would.
        std::thread::spawn(move || drop(hold)).join().unwrap();
        let created = created.lock().unwrap().unwrap();
        let dropped = dropped_on.lock().unwrap().unwrap();
        assert_eq!(created, dropped);
        assert_ne!(created, std::thread::current().id());
    }

    #[test]
    fn a_pinned_hold_reports_a_failed_creation() {
        let err = PinnedHold::spawn::<(), _>("test-keepawake", || Err("denied".to_string()))
            .err()
            .expect("creation failed");
        assert_eq!(err, "denied");
    }

    #[tokio::test(start_paused = true)]
    async fn idle_guard_with_zero_transfers_does_nothing() {
        let (g, acquired, _) = guard(Fake::default());
        g.update(0);
        g.update(0);
        assert_eq!(acquired.load(Ordering::SeqCst), 0);
    }
}

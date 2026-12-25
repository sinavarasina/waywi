//! Synchronization primitives shared across background worker subsystems.

use std::collections::VecDeque;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, WaitTimeoutResult};
use std::task::{Context, Poll, Waker};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// Uniform `std::sync::Mutex` poison-recovery policy.
///
/// Use this helper consistently whenever the guarded data structure preserves its internal
/// invariants across panics (queues, snapshot caches, stop flags, condition state).
#[inline]
pub fn lock_recover<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Uniform `Condvar::wait` poison-recovery helper.
#[inline]
pub fn condvar_wait_recover<'a, T>(cvar: &Condvar, guard: MutexGuard<'a, T>) -> MutexGuard<'a, T> {
    cvar.wait(guard).unwrap_or_else(PoisonError::into_inner)
}

/// Uniform `Condvar::wait_timeout` poison-recovery helper.
#[inline]
pub fn condvar_wait_timeout_recover<'a, T>(
    cvar: &Condvar,
    guard: MutexGuard<'a, T>,
    dur: Duration,
) -> (MutexGuard<'a, T>, WaitTimeoutResult) {
    cvar.wait_timeout(guard, dur)
        .unwrap_or_else(PoisonError::into_inner)
}

struct ReaperState {
    pending: VecDeque<JoinHandle<()>>,
    worker_running: bool,
    in_flight: usize,
}

struct ThreadReaper {
    state: Mutex<ReaperState>,
    drained: Condvar,
}

fn global_reaper() -> &'static ThreadReaper {
    static REAPER: OnceLock<ThreadReaper> = OnceLock::new();
    REAPER.get_or_init(|| ThreadReaper {
        state: Mutex::new(ReaperState {
            pending: VecDeque::new(),
            worker_running: false,
            in_flight: 0,
        }),
        drained: Condvar::new(),
    })
}

/// Retires a background worker [`JoinHandle`] without blocking the calling (UI) thread.
///
/// Callers must trigger the worker's stop signal before calling `retire_thread`. If the worker has
/// already finished, it is joined inline in $O(1)$; otherwise it is handed to a single lazy
/// `"waywi-reaper"` thread that exits automatically once the queue drains.
pub fn retire_thread(handle: JoinHandle<()>) {
    if handle.is_finished() {
        if let Err(err) = handle.join() {
            tracing::warn!(?err, "retired worker thread panicked before join");
        }
        return;
    }
    let reaper = global_reaper();
    let should_spawn = {
        let mut st = lock_recover(&reaper.state);
        st.pending.push_back(handle);
        if st.worker_running {
            false
        } else {
            st.worker_running = true;
            true
        }
    };
    if should_spawn
        && let Err(spawn_err) = thread::Builder::new()
            .name("waywi-reaper".to_owned())
            .spawn(run_reaper_loop)
    {
        tracing::warn!(%spawn_err, "failed to spawn waywi-reaper thread; draining inline");
        let drained: Vec<JoinHandle<()>> = {
            let mut st = lock_recover(&reaper.state);
            let list = st.pending.drain(..).collect();
            st.worker_running = false;
            reaper.drained.notify_all();
            list
        };
        for h in drained {
            if let Err(err) = h.join() {
                tracing::warn!(
                    ?err,
                    "retired worker thread panicked during inline fallback"
                );
            }
        }
    }
}

fn run_reaper_loop() {
    let reaper = global_reaper();
    loop {
        let next = {
            let mut st = lock_recover(&reaper.state);
            if let Some(h) = st.pending.pop_front() {
                st.in_flight += 1;
                Some(h)
            } else {
                st.worker_running = false;
                if st.in_flight == 0 {
                    reaper.drained.notify_all();
                }
                None
            }
        };
        let Some(handle) = next else {
            return;
        };
        if let Err(err) = handle.join() {
            tracing::warn!(
                ?err,
                "retired worker thread panicked during background reap"
            );
        }
        let mut st = lock_recover(&reaper.state);
        st.in_flight = st.in_flight.saturating_sub(1);
        if st.pending.is_empty() && st.in_flight == 0 {
            reaper.drained.notify_all();
        }
    }
}

/// Waits until all retired background worker handles have been joined cleanly.
///
/// Called only during application shutdown so mid-run unsubscribes never stall the UI thread while
/// process teardown still exits with zero leaked worker threads.
pub fn drain_retired_threads() {
    let reaper = global_reaper();
    let mut st = lock_recover(&reaper.state);
    while !st.pending.is_empty() || st.in_flight > 0 || st.worker_running {
        st = condvar_wait_recover(&reaper.drained, st);
    }
}

/// Zero-polling asynchronous stop signal shared across background workers.
#[derive(Clone, Default)]
pub struct AsyncStopSignal {
    stopped: Arc<AtomicBool>,
    waker: Arc<Mutex<Option<Waker>>>,
}

impl fmt::Debug for AsyncStopSignal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AsyncStopSignal")
            .field("stopped", &self.is_stopped())
            .finish()
    }
}

impl AsyncStopSignal {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    #[must_use]
    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    pub fn trigger(&self) {
        self.stopped.store(true, Ordering::Release);
        let waker = {
            let mut guard = lock_recover(&self.waker);
            guard.take()
        };
        if let Some(w) = waker {
            w.wake();
        }
    }

    #[must_use]
    pub fn wait_stopped(&self) -> StopFuture {
        StopFuture {
            stopped: Arc::clone(&self.stopped),
            waker: Arc::clone(&self.waker),
        }
    }
}

/// Future resolved when its originating [`AsyncStopSignal`] is triggered.
pub struct StopFuture {
    stopped: Arc<AtomicBool>,
    waker: Arc<Mutex<Option<Waker>>>,
}

impl fmt::Debug for StopFuture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StopFuture")
            .field("stopped", &self.stopped.load(Ordering::Acquire))
            .finish()
    }
}

impl Future for StopFuture {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.stopped.load(Ordering::Acquire) {
            return Poll::Ready(());
        }
        {
            let mut guard = lock_recover(&self.waker);
            *guard = Some(cx.waker().clone());
        }
        if self.stopped.load(Ordering::Acquire) {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }
}

struct AsyncReplyState<T> {
    reply: Option<T>,
    waker: Option<Waker>,
}

/// Reusable zero-polling waker-backed oneshot slot shared across interactive D-Bus agents
/// (BlueZ, NetworkManager, iwd, Polkit) and background helper threads.
pub struct AsyncReplySlot<T> {
    state: Mutex<AsyncReplyState<T>>,
}

impl<T> fmt::Debug for AsyncReplySlot<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ready = {
            let guard = lock_recover(&self.state);
            guard.reply.is_some()
        };
        f.debug_struct("AsyncReplySlot")
            .field("ready", &ready)
            .finish()
    }
}

impl<T> AsyncReplySlot<T> {
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(AsyncReplyState {
                reply: None,
                waker: None,
            }),
        })
    }

    pub fn resolve(&self, reply: T) {
        let waker = {
            let mut guard = lock_recover(&self.state);
            if guard.reply.is_none() {
                guard.reply = Some(reply);
            }
            guard.waker.take()
        };
        if let Some(w) = waker {
            w.wake();
        }
    }

    #[must_use]
    pub fn wait(&self) -> AsyncReplyFuture<'_, T> {
        AsyncReplyFuture { slot: self }
    }
}

/// Future awaiting resolution of an [`AsyncReplySlot`].
pub struct AsyncReplyFuture<'a, T> {
    slot: &'a AsyncReplySlot<T>,
}

impl<T> fmt::Debug for AsyncReplyFuture<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AsyncReplyFuture")
    }
}

impl<T> Future for AsyncReplyFuture<'_, T> {
    type Output = Option<T>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut guard = lock_recover(&self.slot.state);
        if let Some(reply) = guard.reply.take() {
            return Poll::Ready(Some(reply));
        }
        guard.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn retire_thread_is_non_blocking_and_drain_waits_deterministically() {
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let finished = Arc::new(AtomicBool::new(false));
        let gate_bg = Arc::clone(&gate);
        let fin_bg = Arc::clone(&finished);

        let handle = thread::spawn(move || {
            let mut open = lock_recover(&gate_bg.0);
            while !*open {
                open = condvar_wait_recover(&gate_bg.1, open);
            }
            fin_bg.store(true, Ordering::Release);
        });

        // Must return immediately even while the worker is still parked on `gate`.
        retire_thread(handle);
        assert!(!finished.load(Ordering::Acquire));

        // Release gate; `drain_retired_threads` must join the retired worker cleanly.
        {
            let mut open = lock_recover(&gate.0);
            *open = true;
            gate.1.notify_all();
        }
        drain_retired_threads();
        assert!(finished.load(Ordering::Acquire));
    }
}

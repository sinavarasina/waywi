//! Internal Layer-0 synchronization and one-time initialization primitives shared across
//! background worker subsystems without cross-subsystem coupling.

use std::collections::VecDeque;
#[cfg(feature = "dbus")]
use std::future::Future;
#[cfg(feature = "dbus")]
use std::pin::Pin;
#[cfg(feature = "dbus")]
use std::sync::Arc;
#[cfg(feature = "dbus")]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
#[cfg(feature = "dbus")]
use std::task::{Context, Poll, Waker};
use std::thread::{self, JoinHandle};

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
/// already finished, it is joined inline in O(1); otherwise it is handed to a single lazy
/// `"waywi-reaper"` thread that exits automatically once the queue drains (zero idle threads).
pub(crate) fn retire_thread(handle: JoinHandle<()>) {
    if handle.is_finished() {
        let _ = handle.join();
        return;
    }
    let reaper = global_reaper();
    let should_spawn = {
        let mut st = reaper.state.lock().unwrap_or_else(|e| e.into_inner());
        st.pending.push_back(handle);
        if !st.worker_running {
            st.worker_running = true;
            true
        } else {
            false
        }
    };
    if should_spawn
        && thread::Builder::new()
            .name("waywi-reaper".to_owned())
            .spawn(run_reaper_loop)
            .is_err()
    {
        // Fallback if OS thread creation fails: drain inline so handles are not silently lost.
        let mut st = reaper.state.lock().unwrap_or_else(|e| e.into_inner());
        let drained: Vec<JoinHandle<()>> = st.pending.drain(..).collect();
        st.worker_running = false;
        reaper.drained.notify_all();
        drop(st);
        for h in drained {
            let _ = h.join();
        }
    }
}

fn run_reaper_loop() {
    let reaper = global_reaper();
    loop {
        let next = {
            let mut st = reaper.state.lock().unwrap_or_else(|e| e.into_inner());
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
        let _ = handle.join();
        let mut st = reaper.state.lock().unwrap_or_else(|e| e.into_inner());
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
pub(crate) fn drain_retired_threads() {
    let reaper = global_reaper();
    let mut st = reaper.state.lock().unwrap_or_else(|e| e.into_inner());
    while !st.pending.is_empty() || st.in_flight > 0 || st.worker_running {
        st = reaper.drained.wait(st).unwrap_or_else(|e| e.into_inner());
    }
}

#[cfg(feature = "pipewire")]
static PW_INIT: std::sync::Once = std::sync::Once::new();

/// Initializes `libpipewire` once per process. Shared by `audio::pipewire` and `system::privacy`
/// without creating a cross-subsystem dependency.
#[cfg(feature = "pipewire")]
pub(crate) fn ensure_pipewire_init() {
    PW_INIT.call_once(|| {
        pipewire::init();
    });
}

/// Zero-polling asynchronous stop signal shared across `futures_lite` background workers.
#[cfg(feature = "dbus")]
#[derive(Clone, Default)]
pub(crate) struct AsyncStopSignal {
    stopped: Arc<AtomicBool>,
    waker: Arc<Mutex<Option<Waker>>>,
}

#[cfg(feature = "dbus")]
impl AsyncStopSignal {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    pub(crate) fn trigger(&self) {
        self.stopped.store(true, Ordering::Release);
        if let Ok(mut guard) = self.waker.lock()
            && let Some(w) = guard.take()
        {
            w.wake();
        }
    }

    pub(crate) fn wait_stopped(&self) -> StopFuture {
        StopFuture {
            stopped: Arc::clone(&self.stopped),
            waker: Arc::clone(&self.waker),
        }
    }
}

#[cfg(feature = "dbus")]
pub(crate) struct StopFuture {
    stopped: Arc<AtomicBool>,
    waker: Arc<Mutex<Option<Waker>>>,
}

#[cfg(feature = "dbus")]
impl Future for StopFuture {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.stopped.load(Ordering::Acquire) {
            return Poll::Ready(());
        }
        if let Ok(mut guard) = self.waker.lock() {
            *guard = Some(cx.waker().clone());
        }
        if self.stopped.load(Ordering::Acquire) {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }
}

#[cfg(feature = "dbus")]
struct AsyncReplyState<T> {
    reply: Option<T>,
    waker: Option<Waker>,
}

/// Reusable zero-polling waker-backed oneshot slot shared across interactive D-Bus agents
/// (BlueZ `Agent1`, NetworkManager `SecretAgent`, Polkit `AuthenticationAgent`) and background
/// helper threads.
#[cfg(feature = "dbus")]
pub(crate) struct AsyncReplySlot<T> {
    state: Mutex<AsyncReplyState<T>>,
}

#[cfg(feature = "dbus")]
impl<T> AsyncReplySlot<T> {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(AsyncReplyState {
                reply: None,
                waker: None,
            }),
        })
    }

    pub(crate) fn resolve(&self, reply: T) {
        if let Ok(mut guard) = self.state.lock() {
            if guard.reply.is_none() {
                guard.reply = Some(reply);
            }
            if let Some(waker) = guard.waker.take() {
                waker.wake();
            }
        }
    }

    pub(crate) fn wait(&self) -> AsyncReplyFuture<'_, T> {
        AsyncReplyFuture { slot: self }
    }
}

#[cfg(feature = "dbus")]
pub(crate) struct AsyncReplyFuture<'a, T> {
    slot: &'a AsyncReplySlot<T>,
}

#[cfg(feature = "dbus")]
impl<T> Future for AsyncReplyFuture<'_, T> {
    type Output = Option<T>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let Ok(mut guard) = self.slot.state.lock() else {
            return Poll::Ready(None);
        };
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
    use std::time::{Duration, Instant};

    #[test]
    fn retire_thread_returns_immediately_and_drain_waits_for_completion() {
        let finished = Arc::new(AtomicBool::new(false));
        let f_cl = Arc::clone(&finished);
        let handle = thread::spawn(move || {
            thread::sleep(Duration::from_millis(80));
            f_cl.store(true, Ordering::Release);
        });

        let t0 = Instant::now();
        retire_thread(handle);
        assert!(
            t0.elapsed() < Duration::from_millis(30),
            "retire_thread must not block caller while worker finishes (took {:?})",
            t0.elapsed()
        );

        drain_retired_threads();
        assert!(
            finished.load(Ordering::Acquire),
            "drain_retired_threads must wait until retired worker finishes"
        );
    }
}

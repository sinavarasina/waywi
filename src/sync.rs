//! Internal Layer-0 synchronization and one-time initialization primitives shared across
//! background worker subsystems without cross-subsystem coupling.

#[cfg(feature = "dbus")]
use std::future::Future;
#[cfg(feature = "dbus")]
use std::pin::Pin;
#[cfg(feature = "dbus")]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(feature = "dbus")]
use std::sync::{Arc, Mutex};
#[cfg(feature = "dbus")]
use std::task::{Context, Poll, Waker};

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

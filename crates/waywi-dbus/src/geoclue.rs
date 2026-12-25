//! Background GeoClue2 location-in-use observer (`org.freedesktop.GeoClue2`) for runtime
//! privacy aggregation.

use std::fmt;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use futures_lite::StreamExt;
use waywi_core::sync::{AsyncStopSignal, lock_recover, retire_thread};

type WakeupFn = Arc<dyn Fn() + Send + Sync>;

/// Lazy background observer watching `org.freedesktop.GeoClue2.Manager.InUse` on the system bus.
///
/// Spawns zero background threads until [`Self::start`] is called and retires cleanly on
/// [`Self::stop`] or [`Drop`].
pub struct GeoCluePrivacyMonitor {
    in_use: Arc<AtomicBool>,
    dirty: Arc<AtomicBool>,
    wakeup: Arc<Mutex<Option<WakeupFn>>>,
    stop: Option<AsyncStopSignal>,
    join: Option<JoinHandle<()>>,
}

impl fmt::Debug for GeoCluePrivacyMonitor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GeoCluePrivacyMonitor")
            .field("active", &self.join.is_some())
            .field("in_use", &self.in_use.load(Ordering::Acquire))
            .finish_non_exhaustive()
    }
}

impl Default for GeoCluePrivacyMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for GeoCluePrivacyMonitor {
    fn drop(&mut self) {
        self.stop();
    }
}

impl GeoCluePrivacyMonitor {
    /// Creates an idle [`GeoCluePrivacyMonitor`] with zero background threads.
    #[must_use]
    pub fn new() -> Self {
        Self {
            in_use: Arc::new(AtomicBool::new(false)),
            dirty: Arc::new(AtomicBool::new(false)),
            wakeup: Arc::new(Mutex::new(None)),
            stop: None,
            join: None,
        }
    }

    /// Registers a wakeup callback invoked whenever `InUse` transitions.
    pub fn set_wakeup<F>(&self, wake: F)
    where
        F: Fn() + Send + Sync + 'static,
    {
        *lock_recover(&self.wakeup) = Some(Arc::new(wake));
    }

    /// Returns `true` if `org.freedesktop.GeoClue2.Manager.InUse` is currently active.
    #[inline]
    #[must_use]
    pub fn is_in_use(&self) -> bool {
        self.in_use.load(Ordering::Acquire)
    }

    /// Consumes the dirty flag, returning `true` if location state changed since the last read.
    #[inline]
    #[must_use]
    pub fn take_dirty(&self) -> bool {
        self.dirty.swap(false, Ordering::AcqRel)
    }

    /// Starts the GeoClue2 background observer thread if not already running.
    pub fn start(&mut self) {
        if self.join.is_some() {
            return;
        }
        let active_flag = Arc::clone(&self.in_use);
        let dirty = Arc::clone(&self.dirty);
        let wakeup = Arc::clone(&self.wakeup);
        let stop_flag = AsyncStopSignal::new();
        let stop_cl = stop_flag.clone();
        match std::thread::Builder::new()
            .name("waywi-privacy-geo".to_owned())
            .spawn(move || run_geoclue_privacy_thread(active_flag, dirty, wakeup, stop_cl))
        {
            Ok(join) => {
                self.stop = Some(stop_flag);
                self.join = Some(join);
            }
            Err(err) => {
                tracing::warn!(
                    target: "waywi::dbus::geoclue",
                    ?err,
                    "failed to spawn GeoClue2 privacy monitor thread"
                );
            }
        }
    }

    /// Stops the background observer thread non-blockingly and resets `in_use`.
    pub fn stop(&mut self) {
        self.dirty.store(false, Ordering::Release);
        if let Some(s) = self.stop.take() {
            s.trigger();
        }
        if let Some(j) = self.join.take() {
            retire_thread(j);
        }
        self.in_use.store(false, Ordering::Release);
    }
}

async fn cancellable<T>(stop: &AsyncStopSignal, fut: impl Future<Output = T>) -> Option<T> {
    futures_lite::future::or(async { Some(fut.await) }, async {
        stop.wait_stopped().await;
        None
    })
    .await
}

async fn query_in_use(conn: &zbus::Connection) -> Option<bool> {
    let reply = conn
        .call_method(
            Some("org.freedesktop.GeoClue2"),
            "/org/freedesktop/GeoClue2/Manager",
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &("org.freedesktop.GeoClue2.Manager", "InUse"),
        )
        .await
        .ok()?;
    let val: zbus::zvariant::OwnedValue = reply.body().deserialize().ok()?;
    Some(matches!(&*val, zbus::zvariant::Value::Bool(true)))
}

fn notify_change(dirty: &AtomicBool, wakeup: &Mutex<Option<WakeupFn>>) {
    dirty.store(true, Ordering::Release);
    let wake = lock_recover(wakeup).clone();
    if let Some(w) = wake {
        w();
    }
}

fn run_geoclue_privacy_thread(
    in_use: Arc<AtomicBool>,
    dirty: Arc<AtomicBool>,
    wakeup: Arc<Mutex<Option<WakeupFn>>>,
    stop: AsyncStopSignal,
) {
    futures_lite::future::block_on(async move {
        let Some(Ok(conn)) = cancellable(&stop, zbus::Connection::system()).await else {
            return;
        };
        if let Some(Some(v)) = cancellable(&stop, query_in_use(&conn)).await
            && in_use.swap(v, Ordering::AcqRel) != v
        {
            notify_change(&dirty, &wakeup);
        }
        if stop.is_stopped() {
            return;
        }
        let Ok(rule) = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .sender("org.freedesktop.GeoClue2")
        else {
            return;
        };
        let Some(Ok(mut stream)) = cancellable(
            &stop,
            zbus::MessageStream::for_match_rule(rule.build(), &conn, Some(32)),
        )
        .await
        else {
            return;
        };
        while !stop.is_stopped() {
            let Some(Some(Ok(_))) = cancellable(&stop, stream.next()).await else {
                break;
            };
            if let Some(Some(v)) = cancellable(&stop, query_in_use(&conn)).await
                && in_use.swap(v, Ordering::AcqRel) != v
            {
                notify_change(&dirty, &wakeup);
            }
        }
    });
}

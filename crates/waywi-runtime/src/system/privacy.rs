//! Hardware access / privacy indicator aggregator (camera, microphone, audio capture,
//! screen sharing, and location) combining stateless `/proc/<pid>/fd` scanning from `waywi-system`
//! with opt-in background PipeWire graph monitoring from `waywi-audio` and GeoClue2 from `waywi-dbus`.

use std::collections::BTreeSet;
#[cfg(feature = "pipewire")]
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

pub use waywi_system::privacy::{
    PipeWireNodeProps, PrivacyAccessEntry, PrivacyAccessKind, PrivacyAccessSource, PrivacySnapshot,
    classify_pipewire_node, sample_privacy_oneshot, sample_privacy_oneshot_from, scan_proc_fd,
    scan_proc_fd_from,
};

type WakeupFn = Arc<dyn Fn() + Send + Sync>;

struct PrivacyNotifier {
    dirty: AtomicBool,
    wakeup: Mutex<Option<WakeupFn>>,
}

impl PrivacyNotifier {
    fn new() -> Self {
        Self {
            dirty: AtomicBool::new(false),
            wakeup: Mutex::new(None),
        }
    }

    fn set_wakeup(&self, wake: WakeupFn) {
        *self.wakeup.lock().unwrap_or_else(|e| e.into_inner()) = Some(wake);
    }

    fn mark_dirty_and_wake(&self) {
        self.dirty.store(true, Ordering::Release);
        let wake = self
            .wakeup
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(w) = wake {
            w();
        }
    }

    fn has_dirty(&self) -> bool {
        self.dirty.load(Ordering::Acquire)
    }

    fn take_dirty(&self) -> bool {
        self.dirty.swap(false, Ordering::AcqRel)
    }

    fn clear_dirty(&self) {
        self.dirty.store(false, Ordering::Release);
    }
}

const PROC_FD_POLL_INTERVAL: Duration = Duration::from_secs(1);

/// Stateful privacy monitor aggregating PipeWire active nodes, `/proc/<pid>/fd`, and GeoClue2.
///
/// Background PipeWire and GeoClue2 threads are only started while subscribed via
/// [`Self::set_subscribed`]. For stateless one-shot scanning without threads, call
/// [`sample_privacy_oneshot`].
pub struct PrivacyMonitor {
    subscribed: bool,
    notifier: Arc<PrivacyNotifier>,
    proc_entries: Arc<Mutex<Vec<PrivacyAccessEntry>>>,
    proc_stop: Option<Arc<(Mutex<bool>, Condvar)>>,
    proc_join: Option<JoinHandle<()>>,
    #[cfg(feature = "pipewire")]
    pw_monitor: waywi_audio::privacy::PipeWirePrivacyMonitor,
    #[cfg(feature = "dbus")]
    geoclue_monitor: waywi_dbus::GeoCluePrivacyMonitor,
}

impl std::fmt::Debug for PrivacyMonitor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrivacyMonitor")
            .field("subscribed", &self.subscribed)
            .finish_non_exhaustive()
    }
}

impl Default for PrivacyMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for PrivacyMonitor {
    fn drop(&mut self) {
        self.stop_background();
    }
}

impl PrivacyMonitor {
    #[must_use]
    pub fn new() -> Self {
        let notifier = Arc::new(PrivacyNotifier::new());
        #[cfg(feature = "pipewire")]
        let pw_monitor = {
            let m = waywi_audio::privacy::PipeWirePrivacyMonitor::new();
            let n = Arc::clone(&notifier);
            m.set_wakeup(move || n.mark_dirty_and_wake());
            m
        };
        #[cfg(feature = "dbus")]
        let geoclue_monitor = {
            let m = waywi_dbus::GeoCluePrivacyMonitor::new();
            let n = Arc::clone(&notifier);
            m.set_wakeup(move || n.mark_dirty_and_wake());
            m
        };
        Self {
            subscribed: false,
            notifier,
            proc_entries: Arc::new(Mutex::new(Vec::new())),
            proc_stop: None,
            proc_join: None,
            #[cfg(feature = "pipewire")]
            pw_monitor,
            #[cfg(feature = "dbus")]
            geoclue_monitor,
        }
    }

    /// Returns `true` while background PipeWire/GeoClue2 subscription monitoring is active.
    #[must_use]
    pub const fn is_subscribed(&self) -> bool {
        self.subscribed
    }

    pub(crate) fn set_wakeup<F>(&self, wake: F)
    where
        F: Fn() + Send + Sync + 'static,
    {
        self.notifier.set_wakeup(Arc::new(wake));
    }

    #[inline]
    pub(crate) fn has_dirty(&self) -> bool {
        self.notifier.has_dirty()
    }

    #[inline]
    pub(crate) fn take_dirty(&self) -> bool {
        self.notifier.take_dirty()
    }

    /// Enables or disables background PipeWire and GeoClue2 monitoring.
    pub fn set_subscribed(&mut self, active: bool) {
        if self.subscribed == active {
            return;
        }
        if active {
            self.ensure_started();
        } else {
            self.stop_background();
        }
    }

    pub fn ensure_started(&mut self) {
        self.subscribed = true;
        if self.proc_join.is_none() {
            let shared = Arc::clone(&self.proc_entries);
            let notifier = Arc::clone(&self.notifier);
            let stop_signal = Arc::new((Mutex::new(false), Condvar::new()));
            let worker_stop = Arc::clone(&stop_signal);
            if let Ok(join) = std::thread::Builder::new()
                .name("waywi-privacy-proc".to_owned())
                .spawn(move || {
                    loop {
                        let entries = scan_proc_fd();
                        let changed = if let Ok(mut g) = shared.lock()
                            && *g != entries
                        {
                            *g = entries;
                            true
                        } else {
                            false
                        };
                        if changed {
                            notifier.mark_dirty_and_wake();
                        }
                        let guard = worker_stop.0.lock().unwrap_or_else(|e| e.into_inner());
                        if *guard {
                            break;
                        }
                        let (guard, _) = worker_stop
                            .1
                            .wait_timeout_while(guard, PROC_FD_POLL_INTERVAL, |stopped| !*stopped)
                            .unwrap_or_else(|e| e.into_inner());
                        if *guard {
                            break;
                        }
                    }
                })
            {
                self.proc_stop = Some(stop_signal);
                self.proc_join = Some(join);
            }
        }
        #[cfg(feature = "pipewire")]
        self.pw_monitor.start();
        #[cfg(feature = "dbus")]
        self.geoclue_monitor.start();
    }

    pub fn stop_background(&mut self) {
        self.subscribed = false;
        self.notifier.clear_dirty();
        if let Some(sig) = self.proc_stop.take() {
            let mut stopped = sig.0.lock().unwrap_or_else(|e| e.into_inner());
            *stopped = true;
            sig.1.notify_all();
        }
        if let Some(j) = self.proc_join.take() {
            crate::sync::retire_thread(j);
        }
        if let Ok(mut g) = self.proc_entries.lock() {
            g.clear();
        }
        #[cfg(feature = "pipewire")]
        self.pw_monitor.stop();
        #[cfg(feature = "dbus")]
        self.geoclue_monitor.stop();
    }

    /// Collects the latest aggregated [`PrivacySnapshot`].
    #[must_use]
    pub fn sample(&self) -> PrivacySnapshot {
        if !self.subscribed {
            return sample_privacy_oneshot();
        }
        let mut combined: BTreeSet<PrivacyAccessEntry> = BTreeSet::new();
        #[cfg(feature = "pipewire")]
        let mut seen_pw: HashSet<(PrivacyAccessKind, Option<u32>)> = HashSet::new();

        #[cfg(feature = "pipewire")]
        {
            let _ = self.pw_monitor.take_dirty();
            for obs in self.pw_monitor.observations() {
                if let Some(entry) = classify_pipewire_node(PipeWireNodeProps {
                    media_class: &obs.media_class,
                    media_role: obs.media_role.as_deref(),
                    node_name: obs.node_name.as_deref(),
                    media_name: obs.media_name.as_deref(),
                    app_name: obs.app_name.as_deref(),
                    device_api: obs.device_api.as_deref(),
                    target_object: obs.target_object.as_deref(),
                    pid: obs.pid,
                    is_running: obs.is_running,
                    stream_capture_sink: obs.stream_capture_sink,
                    stream_monitor: obs.stream_monitor,
                    linked_from_output_monitor: obs.linked_from_output_monitor,
                    linked_from_screencast: obs.linked_from_screencast,
                }) {
                    seen_pw.insert((entry.kind, entry.pid));
                    combined.insert(entry);
                }
            }
        }
        if let Ok(g) = self.proc_entries.lock() {
            for entry in g.iter() {
                #[cfg(feature = "pipewire")]
                if entry.pid.is_some() && seen_pw.contains(&(entry.kind, entry.pid)) {
                    continue;
                }
                combined.insert(entry.clone());
            }
        }

        #[cfg(feature = "dbus")]
        {
            let _ = self.geoclue_monitor.take_dirty();
            if self.geoclue_monitor.is_in_use() {
                combined.insert(PrivacyAccessEntry {
                    kind: PrivacyAccessKind::Location,
                    source: PrivacyAccessSource::GeoClue2,
                    app_name: "GeoClue2".to_owned(),
                    node_name: None,
                    pid: None,
                    device_path: None,
                });
            }
        }

        PrivacySnapshot::from_entries(combined)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsubscribed_privacy_monitor_stays_stateless() {
        let monitor = PrivacyMonitor::new();
        assert!(!monitor.is_subscribed());
        let _snap = monitor.sample();
        assert!(!monitor.is_subscribed());
    }
}

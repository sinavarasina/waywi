//! Lazy background DDC/CI worker preventing slow `/dev/i2c-*` waits from blocking Wayland frames.

use std::collections::BTreeMap;
use std::fmt;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use waywi_core::error::{Result, WaywiError};
use waywi_core::sync::{lock_recover, retire_thread};

use super::DdcMonitorInfo;
use super::ddc::{
    VCP_LUMINANCE, decode_ddc_vcp_reply, discover_ddc_candidate_buses_from, encode_ddc_get_vcp,
    encode_ddc_set_vcp, is_safe_display_i2c_bus, is_transient_ddc_error, open_ddc_slave,
};

/// VESA DDC/CI v1.1 mandates >= 40ms between a `Get VCP` write and reply read.
const DDC_READ_SETTLE: Duration = Duration::from_millis(45);
/// VESA DDC/CI v1.1 mandates >= 50ms after a `Set VCP` write before the next command.
const DDC_WRITE_SETTLE: Duration = Duration::from_millis(50);
const DDC_RETRY_BACKOFF: Duration = Duration::from_millis(50);
const DDC_READ_MAX_ATTEMPTS: usize = 3;
const DDC_WRITE_MAX_ATTEMPTS: usize = 2;
/// Debounced hardware verification readback delay after the last `Set VCP` burst settles.
const DDC_VERIFY_DEBOUNCE: Duration = Duration::from_millis(250);
/// Consecutive poll failures required on a known bus before dropping it and triggering a rescan.
const DDC_MAX_CONSECUTIVE_FAILURES: u8 = 3;
const DDC_FULL_RESCAN_INTERVAL: u64 = 60;

type WakeupFn = Arc<dyn Fn() + Send + Sync>;

fn is_stop_requested(shared: &DdcShared) -> bool {
    lock_recover(&shared.state).stopped
}

fn wait_interruptible(shared: &DdcShared, dur: Duration) -> bool {
    let guard = lock_recover(&shared.state);
    if guard.stopped {
        return true;
    }
    let (guard, _) = shared
        .cvar
        .wait_timeout_while(guard, dur, |st| !st.stopped)
        .unwrap_or_else(|e| e.into_inner());
    guard.stopped
}

fn ddc_read_vcp_once(dev_path: &Path, vcp: u8, shared: &DdcShared) -> Result<(u16, u16)> {
    let mut file = open_ddc_slave(dev_path)?;
    let req = encode_ddc_get_vcp(vcp);
    file.write_all(&req)?;
    if wait_interruptible(shared, DDC_READ_SETTLE) {
        return Err(WaywiError::shutdown());
    }
    let mut reply = [0u8; 16];
    let n = file.read(&mut reply)?;
    decode_ddc_vcp_reply(&reply[..n], vcp).ok_or_else(|| {
        WaywiError::invalid_state(format!("invalid DDC/CI reply on {}", dev_path.display()))
    })
}

fn ddc_read_vcp(dev_path: &Path, vcp: u8, shared: &DdcShared) -> Result<(u16, u16)> {
    let mut last_err = None;
    for attempt in 0..DDC_READ_MAX_ATTEMPTS {
        if is_stop_requested(shared) {
            return Err(WaywiError::shutdown());
        }
        match ddc_read_vcp_once(dev_path, vcp, shared) {
            Ok(val) => return Ok(val),
            Err(err) => {
                let retryable = is_transient_ddc_error(&err);
                last_err = Some(err);
                if !retryable || attempt + 1 >= DDC_READ_MAX_ATTEMPTS {
                    break;
                }
                if wait_interruptible(shared, DDC_RETRY_BACKOFF) {
                    return Err(WaywiError::shutdown());
                }
            }
        }
    }
    Err(last_err.unwrap_or_else(|| WaywiError::invalid_state("DDC/CI read failed")))
}

fn ddc_write_vcp(dev_path: &Path, vcp: u8, value: u16, shared: &DdcShared) -> Result<()> {
    let pkt = encode_ddc_set_vcp(vcp, value);
    let mut last_err = None;
    for attempt in 0..DDC_WRITE_MAX_ATTEMPTS {
        if is_stop_requested(shared) {
            return Err(WaywiError::shutdown());
        }
        let write_res = open_ddc_slave(dev_path).and_then(|mut file| {
            file.write_all(&pkt)?;
            Ok(())
        });
        match write_res {
            Ok(()) => {
                if wait_interruptible(shared, DDC_WRITE_SETTLE) {
                    return Err(WaywiError::shutdown());
                }
                return Ok(());
            }
            Err(err) => {
                let retryable = is_transient_ddc_error(&err);
                last_err = Some(err);
                if !retryable || attempt + 1 >= DDC_WRITE_MAX_ATTEMPTS {
                    break;
                }
                if wait_interruptible(shared, DDC_RETRY_BACKOFF) {
                    return Err(WaywiError::shutdown());
                }
            }
        }
    }
    Err(last_err.unwrap_or_else(|| WaywiError::invalid_state("DDC/CI write failed")))
}

fn scan_ddc_monitors(shared: &DdcShared) -> Vec<DdcMonitorInfo> {
    let candidates = discover_ddc_candidate_buses_from(
        Path::new("/sys/class/drm"),
        Path::new("/sys/bus/i2c/devices"),
        Path::new("/dev"),
    );

    let mut monitors = Vec::new();
    for (bus, path) in candidates {
        if is_stop_requested(shared) {
            break;
        }
        if let Ok((cur, max)) = ddc_read_vcp(&path, VCP_LUMINANCE, shared)
            && max > 0
        {
            monitors.push(DdcMonitorInfo {
                i2c_bus: bus,
                device_path: path,
                current_luminance: cur,
                max_luminance: max,
            });
        }
    }
    monitors
}

struct KnownBusTracker {
    info: DdcMonitorInfo,
    consecutive_failures: u8,
}

fn poll_known_ddc_buses(trackers: &mut [KnownBusTracker], shared: &DdcShared) -> bool {
    let mut need_rescan = false;
    for tracker in trackers.iter_mut() {
        if is_stop_requested(shared) {
            return false;
        }
        match ddc_read_vcp(&tracker.info.device_path, VCP_LUMINANCE, shared) {
            Ok((cur, max)) if max > 0 => {
                tracker.info.current_luminance = cur;
                tracker.info.max_luminance = max;
                tracker.consecutive_failures = 0;
            }
            _ => {
                tracker.consecutive_failures = tracker.consecutive_failures.saturating_add(1);
                if tracker.consecutive_failures >= DDC_MAX_CONSECUTIVE_FAILURES {
                    need_rescan = true;
                }
            }
        }
    }
    need_rescan
}

#[derive(Default)]
struct DdcState {
    monitors: Vec<DdcMonitorInfo>,
    pending_writes: BTreeMap<u32, f32>,
    verify_deadlines: BTreeMap<u32, Instant>,
    refresh_requested: bool,
    stopped: bool,
    running: bool,
    wakeup: Option<WakeupFn>,
}

struct DdcShared {
    state: Mutex<DdcState>,
    cvar: Condvar,
    dirty: AtomicBool,
}

impl DdcShared {
    fn new() -> Self {
        Self {
            state: Mutex::new(DdcState::default()),
            cvar: Condvar::new(),
            dirty: AtomicBool::new(false),
        }
    }

    fn publish_monitors(&self, monitors: Vec<DdcMonitorInfo>) {
        let wake = {
            let mut st = lock_recover(&self.state);
            if st.stopped || st.monitors == monitors {
                return;
            }
            st.monitors = monitors;
            self.dirty.store(true, Ordering::Release);
            st.wakeup.clone()
        };
        if let Some(w) = wake {
            w();
        }
    }
}

enum WorkerTask {
    Write { i2c_bus: u32, percent: f32 },
    Refresh,
    Verify { i2c_bus: u32 },
}

fn run_ddc_worker(shared: Arc<DdcShared>) {
    let cached_seed: Vec<DdcMonitorInfo> = lock_recover(&shared.state).monitors.clone();

    let mut trackers: Vec<KnownBusTracker> = if cached_seed.is_empty() {
        let initial = scan_ddc_monitors(&shared);
        shared.publish_monitors(initial.clone());
        initial
            .into_iter()
            .map(|info| KnownBusTracker {
                info,
                consecutive_failures: 0,
            })
            .collect()
    } else {
        let mut seed: Vec<KnownBusTracker> = cached_seed
            .into_iter()
            .map(|info| KnownBusTracker {
                info,
                consecutive_failures: 0,
            })
            .collect();
        let failed = poll_known_ddc_buses(&mut seed, &shared);
        if failed {
            let rescanned = scan_ddc_monitors(&shared);
            shared.publish_monitors(rescanned.clone());
            rescanned
                .into_iter()
                .map(|info| KnownBusTracker {
                    info,
                    consecutive_failures: 0,
                })
                .collect()
        } else {
            let snapshot: Vec<DdcMonitorInfo> = seed.iter().map(|t| t.info.clone()).collect();
            shared.publish_monitors(snapshot);
            seed
        }
    };

    let mut refreshes_since_full = 0u64;

    loop {
        let task = {
            let mut st = lock_recover(&shared.state);
            loop {
                if st.stopped {
                    st.running = false;
                    return;
                }
                if let Some((&bus, &pct)) = st.pending_writes.iter().next() {
                    st.pending_writes.remove(&bus);
                    break WorkerTask::Write {
                        i2c_bus: bus,
                        percent: pct,
                    };
                }
                if st.refresh_requested {
                    st.refresh_requested = false;
                    break WorkerTask::Refresh;
                }
                let now = Instant::now();
                let mut due_verify: Option<u32> = None;
                let mut earliest_verify: Option<Instant> = None;
                for (&bus, &dl) in &st.verify_deadlines {
                    if now >= dl {
                        due_verify = Some(bus);
                        break;
                    }
                    earliest_verify = Some(earliest_verify.map_or(dl, |e| e.min(dl)));
                }
                if let Some(bus) = due_verify {
                    st.verify_deadlines.remove(&bus);
                    break WorkerTask::Verify { i2c_bus: bus };
                }

                st = match earliest_verify {
                    Some(dl) => {
                        let wait_dur = dl.saturating_duration_since(now);
                        let (next_st, _) = shared
                            .cvar
                            .wait_timeout(st, wait_dur)
                            .unwrap_or_else(|e| e.into_inner());
                        next_st
                    }
                    None => shared.cvar.wait(st).unwrap_or_else(|e| e.into_inner()),
                };
            }
        };

        match task {
            WorkerTask::Write { i2c_bus, percent } => {
                let mut max_lum = trackers
                    .iter()
                    .find(|t| t.info.i2c_bus == i2c_bus)
                    .map(|t| t.info.max_luminance);

                let path = PathBuf::from(format!("/dev/i2c-{i2c_bus}"));
                if max_lum.is_none()
                    && is_safe_display_i2c_bus(Path::new("/sys/bus/i2c/devices"), i2c_bus, false)
                    && let Ok((cur, max)) = ddc_read_vcp(&path, VCP_LUMINANCE, &shared)
                    && max > 0
                {
                    trackers.push(KnownBusTracker {
                        info: DdcMonitorInfo {
                            i2c_bus,
                            device_path: path.clone(),
                            current_luminance: cur,
                            max_luminance: max,
                        },
                        consecutive_failures: 0,
                    });
                    trackers.sort_by_key(|t| t.info.i2c_bus);
                    max_lum = Some(max);
                }

                let Some(max_lum) = max_lum else {
                    continue;
                };
                let target = ((f64::from(percent.clamp(0.0, 100.0)) / 100.0) * f64::from(max_lum))
                    .round() as u16;
                let clamped_target = target.min(max_lum);
                if ddc_write_vcp(&path, VCP_LUMINANCE, clamped_target, &shared).is_ok() {
                    if let Some(tr) = trackers.iter_mut().find(|t| t.info.i2c_bus == i2c_bus) {
                        tr.info.current_luminance = clamped_target;
                        tr.consecutive_failures = 0;
                    }
                    let mut st = lock_recover(&shared.state);
                    if !st.stopped {
                        if let Some(m) = st.monitors.iter_mut().find(|m| m.i2c_bus == i2c_bus) {
                            m.current_luminance = clamped_target;
                        } else if let Some(tr) = trackers.iter().find(|t| t.info.i2c_bus == i2c_bus)
                        {
                            st.monitors.push(tr.info.clone());
                            st.monitors.sort_by_key(|m| m.i2c_bus);
                        }
                        st.verify_deadlines
                            .insert(i2c_bus, Instant::now() + DDC_VERIFY_DEBOUNCE);
                    }
                }
            }
            WorkerTask::Verify { i2c_bus } => {
                let Some(idx) = trackers.iter().position(|t| t.info.i2c_bus == i2c_bus) else {
                    continue;
                };
                let path = trackers[idx].info.device_path.clone();
                if let Ok((cur, max)) = ddc_read_vcp(&path, VCP_LUMINANCE, &shared)
                    && max > 0
                {
                    let has_newer_write = lock_recover(&shared.state)
                        .pending_writes
                        .contains_key(&i2c_bus);
                    if !has_newer_write {
                        trackers[idx].info.current_luminance = cur;
                        trackers[idx].info.max_luminance = max;
                        trackers[idx].consecutive_failures = 0;
                        let snap: Vec<DdcMonitorInfo> =
                            trackers.iter().map(|t| t.info.clone()).collect();
                        shared.publish_monitors(snap);
                    }
                }
            }
            WorkerTask::Refresh => {
                if is_stop_requested(&shared) {
                    break;
                }
                refreshes_since_full += 1;
                let do_full =
                    trackers.is_empty() || refreshes_since_full >= DDC_FULL_RESCAN_INTERVAL;
                let need_rescan = if do_full {
                    true
                } else {
                    poll_known_ddc_buses(&mut trackers, &shared)
                };
                if need_rescan {
                    refreshes_since_full = 0;
                    let full = scan_ddc_monitors(&shared);
                    trackers = full
                        .into_iter()
                        .map(|info| KnownBusTracker {
                            info,
                            consecutive_failures: 0,
                        })
                        .collect();
                }
                let snap: Vec<DdcMonitorInfo> = trackers.iter().map(|t| t.info.clone()).collect();
                shared.publish_monitors(snap);
            }
        }
    }

    lock_recover(&shared.state).running = false;
}

/// Lazy background DDC/CI worker preventing slow `/dev/i2c-*` waits from blocking Wayland frames.
///
/// Features latest-wins per-bus write coalescing, DRM + sysfs display-only bus discovery,
/// transient I2C retry with hysteresis, debounced post-write hardware verification, cached
/// known-bus topology across restarts, and instant event-loop push wakeups.
pub struct DdcWorker {
    shared: Arc<DdcShared>,
    join: Option<JoinHandle<()>>,
}

impl fmt::Debug for DdcWorker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DdcWorker")
            .field("has_dirty", &self.shared.dirty.load(Ordering::Acquire))
            .field("active_thread", &self.join.is_some())
            .finish_non_exhaustive()
    }
}

impl Default for DdcWorker {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for DdcWorker {
    fn drop(&mut self) {
        self.stop();
    }
}

impl DdcWorker {
    /// Creates an idle [`DdcWorker`] with zero background threads spawned.
    #[must_use]
    pub fn new() -> Self {
        Self {
            shared: Arc::new(DdcShared::new()),
            join: None,
        }
    }

    /// Registers a wakeup callback invoked whenever fresh DDC/CI monitor data is published.
    pub fn set_wakeup<F>(&self, wake: F)
    where
        F: Fn() + Send + Sync + 'static,
    {
        lock_recover(&self.shared.state).wakeup = Some(Arc::new(wake));
    }

    #[cfg(test)]
    pub(crate) fn is_running(&self) -> bool {
        lock_recover(&self.shared.state).running
    }

    /// Lock-free check indicating whether fresh monitor snapshots are ready to drain.
    #[inline]
    #[must_use]
    pub fn has_dirty(&self) -> bool {
        self.shared.dirty.load(Ordering::Acquire)
    }

    /// Returns the latest monitor list when the background worker published an update since the
    /// previous drain.
    #[must_use]
    pub fn take_dirty_snapshot(&self) -> Option<Vec<DdcMonitorInfo>> {
        if !self.shared.dirty.swap(false, Ordering::AcqRel) {
            return None;
        }
        Some(lock_recover(&self.shared.state).monitors.clone())
    }

    /// Stops the background worker thread non-blockingly while preserving the cached
    /// `known_monitors` topology for instant reconnect.
    pub fn stop(&mut self) {
        {
            let mut st = lock_recover(&self.shared.state);
            st.stopped = true;
            st.refresh_requested = false;
            st.pending_writes.clear();
            st.verify_deadlines.clear();
        }
        self.shared.dirty.store(false, Ordering::Release);
        self.shared.cvar.notify_all();
        if let Some(j) = self.join.take() {
            retire_thread(j);
        }
    }

    /// Clears the retained known-monitor cache (called during explicit memory trimming).
    pub fn clear_cache(&mut self) {
        lock_recover(&self.shared.state).monitors.clear();
    }

    fn ensure_started(&mut self) -> bool {
        let should_spawn = {
            let mut st = lock_recover(&self.shared.state);
            if st.running && !st.stopped {
                return false;
            }
            st.stopped = false;
            st.running = true;
            true
        };
        if should_spawn {
            if let Some(old) = self.join.take() {
                retire_thread(old);
            }
            let shared_cl = Arc::clone(&self.shared);
            match thread::Builder::new()
                .name("waywi-ddc-ci".to_owned())
                .spawn(move || run_ddc_worker(shared_cl))
            {
                Ok(join) => {
                    self.join = Some(join);
                    return true;
                }
                Err(err) => {
                    tracing::warn!(
                        target: "waywi::system::ddc",
                        ?err,
                        "failed to spawn DDC/CI worker thread"
                    );
                    lock_recover(&self.shared.state).running = false;
                }
            }
        }
        false
    }

    /// Returns cached monitors immediately and schedules an asynchronous background refresh.
    pub fn snapshot_and_request_refresh(&mut self) -> Vec<DdcMonitorInfo> {
        let just_started = self.ensure_started();
        let mut st = lock_recover(&self.shared.state);
        if !just_started {
            st.refresh_requested = true;
            self.shared.cvar.notify_one();
        }
        self.shared.dirty.store(false, Ordering::Release);
        st.monitors.clone()
    }

    /// Schedules an asynchronous VCP `0x10` Luminance write (`0.0..=100.0` %) for `i2c_bus`.
    pub fn set_luminance(&mut self, i2c_bus: u32, percent: f32) {
        self.ensure_started();
        {
            let mut st = lock_recover(&self.shared.state);
            st.pending_writes.insert(i2c_bus, percent.clamp(0.0, 100.0));
            st.verify_deadlines.remove(&i2c_bus);
        }
        self.shared.cvar.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::set_backlight_percent;

    #[test]
    fn set_backlight_percent_is_pure_sysfs_and_ddc_worker_stop_is_idempotent() {
        assert!(set_backlight_percent("waywi-nonexistent-backlight", 50.0).is_err());

        let mut worker = DdcWorker::new();
        assert!(!worker.is_running());
        worker.stop();
        assert!(!worker.is_running());
    }

    #[test]
    fn ddc_shared_coalesces_writes_notifies_wakeup_and_preserves_cache_across_stop() {
        let mut worker = DdcWorker::new();
        let woke = Arc::new(AtomicBool::new(false));
        let woke_cl = Arc::clone(&woke);
        worker.set_wakeup(move || woke_cl.store(true, Ordering::Release));

        let mon = DdcMonitorInfo {
            i2c_bus: 9,
            device_path: PathBuf::from("/dev/i2c-9"),
            current_luminance: 50,
            max_luminance: 100,
        };
        worker.shared.publish_monitors(vec![mon.clone()]);
        assert!(woke.load(Ordering::Acquire));
        assert!(worker.has_dirty());
        assert_eq!(worker.take_dirty_snapshot(), Some(vec![mon.clone()]));
        assert!(!worker.has_dirty());

        woke.store(false, Ordering::Release);
        worker.shared.publish_monitors(vec![mon.clone()]);
        assert!(!woke.load(Ordering::Acquire));
        assert!(!worker.has_dirty());

        {
            let mut st = worker.shared.state.lock().unwrap();
            for pct in [10.0, 25.0, 42.0, 88.0] {
                st.pending_writes.insert(9, pct);
            }
            assert_eq!(st.pending_writes.len(), 1);
            assert_eq!(st.pending_writes.get(&9), Some(&88.0));
        }

        worker.stop();
        assert_eq!(worker.shared.state.lock().unwrap().monitors, vec![mon]);
        worker.clear_cache();
        assert!(worker.shared.state.lock().unwrap().monitors.is_empty());
    }
}

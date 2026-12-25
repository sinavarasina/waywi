//! Dedicated lazy background worker thread for periodic I/O-bound system telemetry sampling.
//!
//! Spawned only while at least one I/O-bound stream (`cpu`, `memory`, `gpu`, `disk`, `network`,
//! `battery`, `sensors`, `uptime`, `brightness`) is active. Sleeps via `Condvar::wait_timeout`
//! until the exact earliest stream deadline, coalesces results per stream (latest-only, no
//! backlog/overlap), invokes its registered wakeup hook (`calloop::ping`), and exits automatically
//! when all streams stop (zero idle threads, zero idle wakeups).

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use waywi_core::sync::{lock_recover, retire_thread};

use crate::cpu::{self, CpuSnapshot};
use crate::disk::{self, DiskSnapshot};
use crate::gpu::{self, GpuSnapshot};
use crate::hardware::{self, BacklightDevice, BatteryInfo, ThermalSensor};
use crate::memory::{self, MemorySnapshot};
use crate::network::{self, NetworkSnapshot};
use crate::os::{self, UptimeSnapshot};

/// Number of background I/O telemetry streams scheduled by [`SystemSamplerWorker`].
pub const STREAM_COUNT: usize = 9;

/// Index of a periodic background I/O telemetry stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub enum SamplerKind {
    Cpu = 0,
    Memory = 1,
    Gpu = 2,
    Disk = 3,
    Network = 4,
    Battery = 5,
    Sensors = 6,
    Uptime = 7,
    Brightness = 8,
}

#[derive(Debug, Clone, Copy, Default)]
struct StreamSchedule {
    interval: Option<Duration>,
    next_due: Option<Instant>,
    reset: bool,
}

/// Coalesced latest completed snapshots ready to drain on the event-loop thread.
#[derive(Debug, Default)]
pub struct ReadySamples {
    pub cpu: Option<CpuSnapshot>,
    pub memory: Option<MemorySnapshot>,
    pub gpu: Option<GpuSnapshot>,
    pub disk: Option<DiskSnapshot>,
    pub network: Option<NetworkSnapshot>,
    pub battery: Option<Vec<BatteryInfo>>,
    pub sensors: Option<Vec<ThermalSensor>>,
    pub uptime: Option<UptimeSnapshot>,
    pub backlights: Option<Vec<BacklightDevice>>,
}

impl ReadySamples {
    fn is_empty(&self) -> bool {
        self.cpu.is_none()
            && self.memory.is_none()
            && self.gpu.is_none()
            && self.disk.is_none()
            && self.network.is_none()
            && self.battery.is_none()
            && self.sensors.is_none()
            && self.uptime.is_none()
            && self.backlights.is_none()
    }
}

type WakeupFn = Box<dyn Fn() + Send + Sync>;
type ProbeHook = Arc<dyn Fn(SamplerKind) -> Option<ReadySamples> + Send + Sync>;

struct SharedState {
    schedules: [StreamSchedule; STREAM_COUNT],
    results: ReadySamples,
    stopped: bool,
    worker_running: bool,
    wakeup: Option<WakeupFn>,
    probe_hook: Option<ProbeHook>,
}

impl Default for SharedState {
    fn default() -> Self {
        Self {
            schedules: [StreamSchedule::default(); STREAM_COUNT],
            results: ReadySamples::default(),
            stopped: false,
            worker_running: false,
            wakeup: None,
            probe_hook: None,
        }
    }
}

/// Lazy single-thread background scheduler for I/O-bound system telemetry streams.
pub struct SystemSamplerWorker {
    shared: Arc<(Mutex<SharedState>, Condvar)>,
    has_ready: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl fmt::Debug for SystemSamplerWorker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SystemSamplerWorker")
            .field("has_ready", &self.has_ready.load(Ordering::Acquire))
            .field("active_thread", &self.join.is_some())
            .finish_non_exhaustive()
    }
}

impl Default for SystemSamplerWorker {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for SystemSamplerWorker {
    fn drop(&mut self) {
        self.stop();
    }
}

impl SystemSamplerWorker {
    /// Creates a new idle [`SystemSamplerWorker`] with zero background threads spawned.
    #[must_use]
    pub fn new() -> Self {
        Self {
            shared: Arc::new((Mutex::new(SharedState::default()), Condvar::new())),
            has_ready: Arc::new(AtomicBool::new(false)),
            join: None,
        }
    }

    /// Registers a wakeup callback invoked whenever fresh background snapshots are published.
    pub fn set_wakeup<F>(&self, wake: F)
    where
        F: Fn() + Send + Sync + 'static,
    {
        let mut st = lock_recover(&self.shared.0);
        st.wakeup = Some(Box::new(wake));
    }

    /// Installs a deterministic probe override hook for headless testing.
    #[doc(hidden)]
    pub fn set_test_probe<F>(&self, hook: F)
    where
        F: Fn(SamplerKind) -> Option<ReadySamples> + Send + Sync + 'static,
    {
        let mut st = lock_recover(&self.shared.0);
        st.probe_hook = Some(Arc::new(hook));
    }

    /// Returns `true` if the background worker thread is currently active.
    #[doc(hidden)]
    #[must_use]
    pub fn is_running(&self) -> bool {
        lock_recover(&self.shared.0).worker_running
    }

    /// Lock-free check indicating whether at least one completed background snapshot is ready.
    #[inline]
    #[must_use]
    pub fn has_ready(&self) -> bool {
        self.has_ready.load(Ordering::Acquire)
    }

    /// Drains all completed background snapshots without performing any I/O.
    #[must_use]
    pub fn drain_ready(&self) -> Option<ReadySamples> {
        if !self.has_ready.swap(false, Ordering::AcqRel) {
            return None;
        }
        let mut st = lock_recover(&self.shared.0);
        if st.results.is_empty() {
            return None;
        }
        Some(std::mem::take(&mut st.results))
    }

    /// Updates active stream intervals, lazily spawning the worker when at least one I/O stream
    /// is active and retiring it cleanly when all I/O streams unsubscribe.
    pub fn update_schedule(&mut self, desired: [Option<Duration>; STREAM_COUNT]) {
        let any_active = desired.iter().any(Option::is_some);
        if !any_active {
            self.stop();
            return;
        }

        let now = Instant::now();
        let should_spawn = {
            let mut st = lock_recover(&self.shared.0);
            st.stopped = false;
            for (idx, next_iv) in desired.into_iter().enumerate() {
                let slot = &mut st.schedules[idx];
                match (slot.interval, next_iv) {
                    (None, Some(iv)) => {
                        slot.interval = Some(iv);
                        slot.next_due = Some(now);
                        slot.reset = true;
                    }
                    (Some(old_iv), Some(iv)) => {
                        slot.interval = Some(iv);
                        if iv < old_iv
                            && let Some(prev_due) = slot.next_due
                        {
                            slot.next_due = Some(prev_due.min(now + iv));
                        }
                    }
                    (Some(_), None) => {
                        slot.interval = None;
                        slot.next_due = None;
                        slot.reset = true;
                        clear_result_slot(&mut st.results, idx);
                    }
                    (None, None) => {}
                }
            }
            if !st.worker_running {
                st.worker_running = true;
                true
            } else {
                false
            }
        };

        if should_spawn {
            if let Some(old) = self.join.take() {
                retire_thread(old);
            }
            let shared_cl = Arc::clone(&self.shared);
            let ready_cl = Arc::clone(&self.has_ready);
            match thread::Builder::new()
                .name("waywi-sys-sampler".to_owned())
                .spawn(move || run_sampler_worker(shared_cl, ready_cl))
            {
                Ok(handle) => self.join = Some(handle),
                Err(err) => {
                    tracing::warn!(
                        target: "waywi::system::sampler",
                        ?err,
                        "failed to spawn system sampler worker thread"
                    );
                    let mut st = lock_recover(&self.shared.0);
                    st.worker_running = false;
                }
            }
        } else {
            self.shared.1.notify_one();
        }
    }

    /// Stops the background sampler thread non-blockingly and clears pending snapshots.
    pub fn stop(&mut self) {
        {
            let mut st = lock_recover(&self.shared.0);
            st.stopped = true;
            for slot in &mut st.schedules {
                slot.interval = None;
                slot.next_due = None;
                slot.reset = true;
            }
            st.results = ReadySamples::default();
        }
        self.has_ready.store(false, Ordering::Release);
        self.shared.1.notify_all();
        if let Some(handle) = self.join.take() {
            retire_thread(handle);
        }
    }
}

fn clear_result_slot(res: &mut ReadySamples, idx: usize) {
    match idx {
        0 => res.cpu = None,
        1 => res.memory = None,
        2 => res.gpu = None,
        3 => res.disk = None,
        4 => res.network = None,
        5 => res.battery = None,
        6 => res.sensors = None,
        7 => res.uptime = None,
        8 => res.backlights = None,
        _ => {}
    }
}

fn run_sampler_worker(shared: Arc<(Mutex<SharedState>, Condvar)>, has_ready: Arc<AtomicBool>) {
    let mut cpu_sampler = cpu::CpuSampler::new();
    let mut gpu_sampler = gpu::GpuSampler::new();
    let mut disk_sampler = disk::DiskSampler::new();
    let mut network_sampler = network::NetworkSampler::new();

    loop {
        let mut due_flags = [(false, false); STREAM_COUNT];
        let test_hook: Option<ProbeHook>;

        {
            let mut st = lock_recover(&shared.0);
            loop {
                if st.stopped || st.schedules.iter().all(|s| s.interval.is_none()) {
                    st.worker_running = false;
                    return;
                }

                let now = Instant::now();
                let mut any_due = false;
                let mut earliest: Option<Instant> = None;

                for (idx, slot) in st.schedules.iter_mut().enumerate() {
                    let Some(iv) = slot.interval else {
                        if slot.reset {
                            due_flags[idx] = (false, true);
                            slot.reset = false;
                        }
                        continue;
                    };
                    let due_at = slot.next_due.unwrap_or(now);
                    if now >= due_at {
                        due_flags[idx] = (true, slot.reset);
                        slot.reset = false;
                        slot.next_due = Some(now + iv);
                        any_due = true;
                    } else {
                        earliest = Some(earliest.map_or(due_at, |e| e.min(due_at)));
                    }
                }

                if any_due {
                    test_hook = st.probe_hook.clone();
                    break;
                }

                let wait_dur = earliest
                    .map(|dl| dl.saturating_duration_since(now))
                    .unwrap_or(Duration::from_secs(60));
                let (next_st, _) = shared
                    .1
                    .wait_timeout(st, wait_dur)
                    .unwrap_or_else(|e| e.into_inner());
                st = next_st;
            }
        }

        // Apply resets for unsubscribed or newly subscribed delta samplers.
        if due_flags[SamplerKind::Cpu as usize].1 {
            cpu_sampler.reset();
        }
        if due_flags[SamplerKind::Gpu as usize].1 {
            gpu_sampler.reset();
        }
        if due_flags[SamplerKind::Disk as usize].1 {
            disk_sampler.reset();
        }
        if due_flags[SamplerKind::Network as usize].1 {
            network_sampler.reset();
        }

        // Run due I/O probes strictly outside the shared mutex.
        let mut produced = ReadySamples::default();

        if let Some(ref hook) = test_hook {
            let kinds = [
                SamplerKind::Cpu,
                SamplerKind::Memory,
                SamplerKind::Gpu,
                SamplerKind::Disk,
                SamplerKind::Network,
                SamplerKind::Battery,
                SamplerKind::Sensors,
                SamplerKind::Uptime,
                SamplerKind::Brightness,
            ];
            for k in kinds {
                if due_flags[k as usize].0
                    && let Some(r) = hook(k)
                {
                    merge_samples(&mut produced, r);
                }
            }
        } else {
            run_live_probes(
                &due_flags,
                &mut cpu_sampler,
                &mut gpu_sampler,
                &mut disk_sampler,
                &mut network_sampler,
                &mut produced,
            );
        }

        // Reschedule any due probes relative to completion time so slow probes never overlap or
        // burst-backlog after taking longer than their interval.
        let finish_time = Instant::now();
        let should_wake = if !produced.is_empty() {
            let mut st = lock_recover(&shared.0);
            if st.stopped {
                st.worker_running = false;
                return;
            }
            for (idx, &(was_due, _)) in due_flags.iter().enumerate() {
                if was_due && let Some(iv) = st.schedules[idx].interval {
                    st.schedules[idx].next_due = Some(finish_time + iv);
                }
            }
            // Only publish snapshots for streams still subscribed (guards against races with
            // mid-probe unsubscribe).
            if st.schedules[SamplerKind::Cpu as usize].interval.is_some()
                && let Some(v) = produced.cpu
            {
                st.results.cpu = Some(v);
            }
            if st.schedules[SamplerKind::Memory as usize]
                .interval
                .is_some()
                && let Some(v) = produced.memory
            {
                st.results.memory = Some(v);
            }
            if st.schedules[SamplerKind::Gpu as usize].interval.is_some()
                && let Some(v) = produced.gpu
            {
                st.results.gpu = Some(v);
            }
            if st.schedules[SamplerKind::Disk as usize].interval.is_some()
                && let Some(v) = produced.disk
            {
                st.results.disk = Some(v);
            }
            if st.schedules[SamplerKind::Network as usize]
                .interval
                .is_some()
                && let Some(v) = produced.network
            {
                st.results.network = Some(v);
            }
            if st.schedules[SamplerKind::Battery as usize]
                .interval
                .is_some()
                && let Some(v) = produced.battery
            {
                st.results.battery = Some(v);
            }
            if st.schedules[SamplerKind::Sensors as usize]
                .interval
                .is_some()
                && let Some(v) = produced.sensors
            {
                st.results.sensors = Some(v);
            }
            if st.schedules[SamplerKind::Uptime as usize]
                .interval
                .is_some()
                && let Some(v) = produced.uptime
            {
                st.results.uptime = Some(v);
            }
            if st.schedules[SamplerKind::Brightness as usize]
                .interval
                .is_some()
                && let Some(v) = produced.backlights
            {
                st.results.backlights = Some(v);
            }
            let ready = !st.results.is_empty();
            if ready {
                has_ready.store(true, Ordering::Release);
            }
            ready
        } else {
            let mut st = lock_recover(&shared.0);
            for (idx, &(was_due, _)) in due_flags.iter().enumerate() {
                if was_due && let Some(iv) = st.schedules[idx].interval {
                    st.schedules[idx].next_due = Some(finish_time + iv);
                }
            }
            false
        };

        if should_wake {
            let st = lock_recover(&shared.0);
            if let Some(ref wake) = st.wakeup {
                wake();
            }
        }
    }
}

fn run_live_probes(
    due_flags: &[(bool, bool); STREAM_COUNT],
    cpu_sampler: &mut cpu::CpuSampler,
    gpu_sampler: &mut gpu::GpuSampler,
    disk_sampler: &mut disk::DiskSampler,
    network_sampler: &mut network::NetworkSampler,
    out: &mut ReadySamples,
) {
    if due_flags[SamplerKind::Cpu as usize].0 {
        out.cpu = cpu_sampler.sample_proc_stat().ok().flatten();
    }
    if due_flags[SamplerKind::Memory as usize].0 {
        out.memory = memory::read_proc_meminfo().ok();
    }
    if due_flags[SamplerKind::Gpu as usize].0 {
        out.gpu = gpu_sampler.sample().ok();
    }
    if due_flags[SamplerKind::Disk as usize].0 {
        out.disk = disk_sampler.sample().ok();
    }
    if due_flags[SamplerKind::Network as usize].0 {
        out.network = network_sampler.sample().ok();
    }
    if due_flags[SamplerKind::Battery as usize].0 {
        out.battery = hardware::read_batteries().ok();
    }
    if due_flags[SamplerKind::Sensors as usize].0 {
        out.sensors = hardware::read_sensors().ok();
    }
    if due_flags[SamplerKind::Uptime as usize].0 {
        out.uptime = os::read_uptime().ok();
    }
    if due_flags[SamplerKind::Brightness as usize].0 {
        out.backlights = hardware::read_backlights().ok();
    }
}

fn merge_samples(dst: &mut ReadySamples, src: ReadySamples) {
    if src.cpu.is_some() {
        dst.cpu = src.cpu;
    }
    if src.memory.is_some() {
        dst.memory = src.memory;
    }
    if src.gpu.is_some() {
        dst.gpu = src.gpu;
    }
    if src.disk.is_some() {
        dst.disk = src.disk;
    }
    if src.network.is_some() {
        dst.network = src.network;
    }
    if src.battery.is_some() {
        dst.battery = src.battery;
    }
    if src.sensors.is_some() {
        dst.sensors = src.sensors;
    }
    if src.uptime.is_some() {
        dst.uptime = src.uptime;
    }
    if src.backlights.is_some() {
        dst.backlights = src.backlights;
    }
}

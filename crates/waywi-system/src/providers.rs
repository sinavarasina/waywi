//! Pure Linux hardware and procfs/sysfs probe registry ([`SystemProviders`]).

use std::fmt;

use waywi_core::error::Result;

use crate::cpu::{CpuSampler, CpuSnapshot};
use crate::disk::{DiskSampler, DiskSnapshot};
use crate::gpu::{GpuSampler, GpuSnapshot};
use crate::hardware;
use crate::hardware::{
    BatterySnapshot, BrightnessSnapshot, DdcMonitorInfo, DdcWorker, ThermalSnapshot, UsbDevice,
};
use crate::memory::{self, MemorySnapshot};
use crate::network::{NetworkSampler, NetworkSnapshot};
use crate::os::{self, BootInfo, LoadAverage, OsInfo, UptimeSnapshot};
use crate::privacy::{self, PrivacySnapshot};
use crate::time::{self, TimeSnapshot};

/// Pure Linux hardware and procfs/sysfs probe registry.
///
/// Holds only delta baselines (`cpu`, `disk`, `network`, `gpu`) and the lazy DDC/CI worker;
/// periodic subscription scheduling and PipeWire/GeoClue privacy aggregation live at Layer 4.
pub struct SystemProviders {
    cpu_sampler: CpuSampler,
    disk_sampler: DiskSampler,
    network_sampler: NetworkSampler,
    gpu_sampler: GpuSampler,
    ddc_worker: DdcWorker,
    ddc_subscribed: bool,
}

impl fmt::Debug for SystemProviders {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SystemProviders")
            .field("ddc_subscribed", &self.ddc_subscribed)
            .field("cpu_sample_count", &self.cpu_sampler.sample_reads())
            .finish_non_exhaustive()
    }
}

impl Default for SystemProviders {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemProviders {
    /// Creates a new [`SystemProviders`] with zero background threads started.
    #[must_use]
    pub fn new() -> Self {
        Self {
            cpu_sampler: CpuSampler::new(),
            disk_sampler: DiskSampler::new(),
            network_sampler: NetworkSampler::new(),
            gpu_sampler: GpuSampler::new(),
            ddc_worker: DdcWorker::new(),
            ddc_subscribed: false,
        }
    }

    /// Samples `/proc/stat`, `/proc/loadavg`, and `cpufreq` sysfs once.
    ///
    /// # Blocking
    /// Performs synchronous `/proc` and `/sys` file reads.
    pub fn sample_cpu(&mut self) -> Result<CpuSnapshot> {
        self.cpu_sampler.sample_snapshot()
    }

    /// Reads current Linux RAM, swap, and optional memory PSI metrics from `/proc/meminfo`.
    ///
    /// # Blocking
    /// Performs synchronous `/proc/meminfo` and `/proc/pressure/memory` reads.
    pub fn sample_memory(&self) -> Result<MemorySnapshot> {
        memory::read_proc_meminfo()
    }

    /// Enumerates thermal sensors exposed under `/sys/class/hwmon`.
    ///
    /// # Blocking
    /// Performs synchronous `/sys/class/hwmon` directory traversal and file reads.
    pub fn sample_sensors(&self) -> Result<ThermalSnapshot> {
        hardware::read_sensors()
    }

    /// Enumerates battery and power-supply devices from `/sys/class/power_supply`.
    ///
    /// # Blocking
    /// Performs synchronous `/sys/class/power_supply` reads.
    pub fn sample_battery(&self) -> Result<BatterySnapshot> {
        hardware::read_batteries()
    }

    /// Samples local disk mounts (`statvfs`) and `/proc/diskstats` block I/O throughput.
    ///
    /// # Blocking
    /// Performs synchronous `/proc/mounts`, `statvfs`, and `/proc/diskstats` reads.
    pub fn sample_disk(&mut self) -> Result<DiskSnapshot> {
        self.disk_sampler.sample()
    }

    /// Samples network link status and `/proc/net/dev` Rx/Tx throughput.
    ///
    /// # Blocking
    /// Performs synchronous `/proc/net/dev`, `getifaddrs`, and `/sys/class/net` reads.
    pub fn sample_network(&mut self) -> Result<NetworkSnapshot> {
        self.network_sampler.sample()
    }

    /// Reads internal panel backlights and the latest cached DDC/CI external monitor luminance,
    /// scheduling an async background refresh.
    ///
    /// # Blocking
    /// Performs synchronous `/sys/class/backlight` reads (DDC/CI I2C runs asynchronously).
    pub fn sample_brightness(&mut self) -> Result<BrightnessSnapshot> {
        let backlights = hardware::read_backlights()?;
        let external_monitors = self.ddc_worker.snapshot_and_request_refresh();
        Ok(BrightnessSnapshot {
            backlights,
            external_monitors,
        })
    }

    /// Reads current Linux DRM/hwmon GPU metrics without spawning subprocesses, reusing cached
    /// DRM/hwmon topology across reads.
    ///
    /// # Blocking
    /// Performs synchronous `/sys/class/drm` and `hwmon` reads.
    pub fn sample_gpu(&mut self) -> Result<GpuSnapshot> {
        self.gpu_sampler.sample()
    }

    /// Performs a stateless one-shot privacy scan of `/proc/<pid>/fd` without spawning any
    /// PipeWire or D-Bus background threads.
    ///
    /// # Blocking
    /// Traverses `/proc/<pid>/fd` symlinks synchronously.
    #[must_use]
    pub fn sample_privacy(&self) -> PrivacySnapshot {
        privacy::sample_privacy_oneshot()
    }

    /// Enumerates attached USB hardware devices from `/sys/bus/usb/devices`.
    ///
    /// # Blocking
    /// Performs synchronous `/sys/bus/usb/devices` traversal.
    pub fn sample_usb(&self) -> Result<Vec<UsbDevice>> {
        hardware::read_usb_devices()
    }

    /// Sets laptop backlight brightness (`0.0..=100.0` %) directly via sysfs.
    ///
    /// # Blocking
    /// Performs synchronous `/sys/class/backlight` write I/O.
    pub fn set_backlight_percent(&self, device_name: &str, percent: f32) -> Result<()> {
        hardware::set_backlight_percent(device_name, percent)
    }

    /// Schedules an asynchronous DDC/CI VCP `0x10` Luminance write (`0.0..=100.0` %) for `i2c_bus`.
    pub fn set_ddc_brightness(&mut self, i2c_bus: u32, percent: f32) {
        self.ddc_worker.set_luminance(i2c_bus, percent);
    }

    /// Reads wall-clock and monotonic timestamps.
    #[must_use]
    pub fn sample_time(&self) -> TimeSnapshot {
        time::now_snapshot()
    }

    /// Reads OS release metadata from `/etc/os-release` and `uname`.
    ///
    /// # Blocking
    /// Performs synchronous `/etc/os-release` read.
    pub fn os_info(&self) -> Result<OsInfo> {
        os::read_os_info()
    }

    /// Reads read-only UEFI firmware and UAPI Boot Loader Interface metadata from
    /// `/sys/firmware/efi/efivars` on demand.
    ///
    /// # Blocking
    /// Performs synchronous `/sys/firmware/efi/efivars` reads.
    #[must_use]
    pub fn boot_info(&self) -> BootInfo {
        os::read_boot_info()
    }

    /// Reads current hostname when explicitly requested.
    ///
    /// # Blocking
    /// Performs synchronous `/proc/sys/kernel/hostname` read.
    pub fn hostname(&self) -> Result<String> {
        os::read_hostname()
    }

    /// Reads `/proc/uptime` and `/proc/loadavg`.
    ///
    /// # Blocking
    /// Performs synchronous `/proc` reads.
    pub fn uptime(&self) -> Result<UptimeSnapshot> {
        os::read_uptime()
    }

    /// Reads `/proc/loadavg`.
    ///
    /// # Blocking
    /// Performs synchronous `/proc/loadavg` read.
    pub fn load_average(&self) -> Result<LoadAverage> {
        os::read_load_average()
    }

    /// Total number of `/proc/stat` reads performed by the shared CPU sampler.
    #[must_use]
    pub fn cpu_sample_count(&self) -> u64 {
        self.cpu_sampler.sample_reads()
    }

    /// Stops the DDC/CI background worker if no brightness subscription is active.
    pub fn stop_idle_workers(&mut self) {
        if !self.ddc_subscribed {
            self.ddc_worker.stop();
        }
    }

    /// Stops idle workers and clears delta baselines to reclaim heap allocations.
    pub fn trim_memory(&mut self) {
        self.stop_idle_workers();
        if !self.ddc_subscribed {
            self.ddc_worker.clear_cache();
        }
        self.cpu_sampler.reset();
        self.disk_sampler.reset();
        self.network_sampler.reset();
        self.gpu_sampler.reset();
    }

    /// Registers an event-loop wakeup callback invoked when the DDC/CI worker publishes updates.
    pub fn set_ddc_wakeup<F>(&self, wake: F)
    where
        F: Fn() + Send + Sync + 'static,
    {
        self.ddc_worker.set_wakeup(wake);
    }

    /// Lock-free check indicating whether the DDC/CI worker has published an update.
    #[inline]
    #[must_use]
    pub fn has_ddc_async_updates(&self) -> bool {
        self.ddc_subscribed && self.ddc_worker.has_dirty()
    }

    /// Takes the latest dirty DDC monitor list if updated since the last read.
    #[must_use]
    pub fn take_ddc_dirty_snapshot(&self) -> Option<Vec<DdcMonitorInfo>> {
        self.ddc_worker.take_dirty_snapshot()
    }

    /// Enables or disables DDC/CI background subscription tracking.
    pub fn set_ddc_subscribed(&mut self, active: bool) {
        if self.ddc_subscribed && !active {
            self.ddc_worker.stop();
        }
        self.ddc_subscribed = active;
    }

    /// Returns cached DDC/CI monitor list and requests an async refresh.
    #[must_use]
    pub fn poll_ddc_external_monitors(&mut self) -> Vec<DdcMonitorInfo> {
        self.ddc_worker.snapshot_and_request_refresh()
    }

    /// Samples `/proc/stat` for streaming updates, returning `None` on the initial baseline read.
    #[must_use]
    pub fn poll_cpu_stream(&mut self) -> Option<CpuSnapshot> {
        self.cpu_sampler.sample_proc_stat().ok().flatten()
    }

    /// Resets the CPU delta baseline.
    pub fn reset_cpu_baseline(&mut self) {
        self.cpu_sampler.reset();
    }

    /// Resets the disk I/O delta baseline.
    pub fn reset_disk_baseline(&mut self) {
        self.disk_sampler.reset();
    }

    /// Resets the network I/O delta baseline.
    pub fn reset_network_baseline(&mut self) {
        self.network_sampler.reset();
    }
}

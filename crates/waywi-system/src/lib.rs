//! Linux hardware, `/proc`, `/sys`, DRM, `hwmon`, DDC/CI, UEFI, cgroup, `inotify`, and
//! `/proc/<pid>/fd` privacy telemetry probes.
//!
//! Standalone telemetry crate with no PipeWire, D-Bus, or Wayland dependencies; PipeWire and
//! GeoClue2 privacy feeds are composed at the runtime layer.

pub mod cpu;
pub mod disk;
pub mod gpu;
pub mod hardware;
pub mod memory;
pub mod network;
pub mod os;
pub mod privacy;
pub mod providers;
pub mod sampler_worker;
pub mod sysfs;
pub mod time;
pub mod units;
pub mod watch;

pub use self::cpu::{CpuCounters, CpuSampler, CpuSnapshot};
pub use self::disk::{DiskDeviceIo, DiskMount, DiskSampler, DiskSnapshot};
pub use self::gpu::{GpuDeviceSnapshot, GpuSnapshot, GpuVendor, read_gpus, read_gpus_from};
pub use self::hardware::{
    BacklightDevice, BatteryInfo, BatterySnapshot, BatterySummary, BrightnessSnapshot,
    DdcMonitorInfo, DdcWorker, PowerStatus, ThermalSensor, ThermalSnapshot, UsbDevice,
    VCP_LUMINANCE, backlight_percent_to_raw, decode_ddc_vcp_reply, encode_ddc_get_vcp,
    encode_ddc_set_vcp, read_backlights, read_backlights_from, read_batteries, read_batteries_from,
    read_sensors, read_sensors_from, read_usb_devices, read_usb_devices_from,
    set_backlight_percent, set_backlight_raw, summarize_batteries, write_backlight_sysfs_raw,
};
pub use self::memory::{MemoryPsi, MemorySnapshot, read_proc_meminfo};
pub use self::network::{
    NetInterfaceKind, NetInterfaceSnapshot, NetLinkState, NetworkSampler, NetworkSnapshot,
};
pub use self::os::{
    AncestryRelation, BootInfo, CgroupRelation, DEFAULT_MAX_ANCESTRY_DEPTH, EfiBootEntry,
    LoadAverage, MAX_ANCESTRY_DEPTH, OsInfo, ProcessCgroupInfo, ProcessLineage,
    ProcessLineageMatch, ProcessStatInfo, UptimeSnapshot, cgroup_path_is_ancestor,
    common_cgroup_path, compare_pids, compare_pids_from, parse_efi_load_option,
    parse_efi_u16_list_var, parse_efi_u16_var, parse_efi_utf16_var, parse_os_release,
    parse_parent_pid, parse_process_cgroup, parse_process_stat, read_boot_info,
    read_boot_info_from, read_hostname, read_load_average, read_os_info, read_parent_pid,
    read_parent_pid_from, read_process_ancestry, read_process_ancestry_from, read_process_cgroup,
    read_process_cgroup_from, read_process_lineage, read_process_lineage_from, read_process_stat,
    read_process_stat_from, read_uptime, resolve_ancestry_with,
};
pub use self::privacy::{
    PipeWireNodeProps, PrivacyAccessEntry, PrivacyAccessKind, PrivacyAccessSource, PrivacySnapshot,
    classify_pipewire_node, sample_privacy_oneshot, sample_privacy_oneshot_from, scan_proc_fd,
    scan_proc_fd_from,
};
pub use self::providers::SystemProviders;
pub use self::sampler_worker::{ReadySamples, STREAM_COUNT, SamplerKind, SystemSamplerWorker};
pub use self::time::{
    CalendarDayCell, CalendarMonth, CalendarRow, LocalDateTime, TimeFormat, TimeSnapshot,
    days_in_month, iso_week_number, month_name, now_snapshot, shift_year_month,
};
pub use self::units::{ByteSize, DataRate, FreqUnit, RateUnit};
pub use self::watch::{
    FileWatchEvent, FileWatchKind, InotifyRegistration, InotifyWatcher,
    event_matches_watched_paths, normalize_watch_path,
};

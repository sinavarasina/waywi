//! Linux system telemetry domain: CPU, Memory, Time, OS/Host, Physical Hardware, GPU, Disk,
//! Network, Brightness, and Privacy/Hardware-Access Indicators.

pub mod builders;
pub mod privacy;
pub mod providers;
pub mod watch;

pub use waywi_system::{cpu, disk, gpu, hardware, memory, network, os, time, units};

pub use builders::{
    BatterySubBuilder, BrightnessSubBuilder, CpuSubBuilder, DiskSubBuilder, GpuSubBuilder,
    MemorySubBuilder, NetworkSubBuilder, PrivacySubBuilder, SensorsSubBuilder, SnapshotState,
    System, TimeSubBuilder, UptimeSubBuilder,
};
pub use privacy::{
    PipeWireNodeProps, PrivacyAccessEntry, PrivacyAccessKind, PrivacyAccessSource, PrivacyMonitor,
    PrivacySnapshot, classify_pipewire_node, sample_privacy_oneshot,
};
pub use providers::SystemProviders;
pub(crate) use providers::SystemSamplers;
pub use watch::{FileWatch, FileWatchEvent, FileWatchKind};
pub use waywi_system::{
    AncestryRelation, BacklightDevice, BatteryInfo, BatterySnapshot, BatterySummary, BootInfo,
    BrightnessSnapshot, ByteSize, CalendarDayCell, CalendarMonth, CalendarRow, CgroupRelation,
    CpuCounters, CpuSnapshot, DEFAULT_MAX_ANCESTRY_DEPTH, DataRate, DdcMonitorInfo, DiskDeviceIo,
    DiskMount, DiskSampler, DiskSnapshot, EfiBootEntry, FreqUnit, GpuDeviceSnapshot, GpuSnapshot,
    GpuVendor, LoadAverage, LocalDateTime, MAX_ANCESTRY_DEPTH, MemoryPsi, MemorySnapshot,
    NetInterfaceKind, NetInterfaceSnapshot, NetLinkState, NetworkSampler, NetworkSnapshot, OsInfo,
    PowerStatus, ProcessCgroupInfo, ProcessLineage, ProcessLineageMatch, ProcessStatInfo, RateUnit,
    ThermalSensor, ThermalSnapshot, TimeFormat, TimeSnapshot, UptimeSnapshot, UsbDevice,
    cgroup_path_is_ancestor, common_cgroup_path, compare_pids, compare_pids_from, days_in_month,
    iso_week_number, month_name, parse_efi_load_option, parse_efi_u16_list_var, parse_efi_u16_var,
    parse_efi_utf16_var, parse_parent_pid, parse_process_cgroup, parse_process_stat,
    read_boot_info, read_boot_info_from, read_parent_pid, read_parent_pid_from,
    read_process_ancestry, read_process_ancestry_from, read_process_cgroup,
    read_process_cgroup_from, read_process_lineage, read_process_lineage_from, read_process_stat,
    read_process_stat_from, read_usb_devices, read_usb_devices_from, resolve_ancestry_with,
    set_backlight_percent, set_backlight_raw, shift_year_month, summarize_batteries,
};

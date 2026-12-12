//! Linux system telemetry domain: CPU, Memory, Time, OS/Host, Physical Hardware, GPU, Disk,
//! Network, Brightness, and Privacy/Hardware-Access Indicators.

pub mod builders;
pub mod cpu;
pub mod disk;
pub mod gpu;
pub mod hardware;
pub mod memory;
pub mod network;
pub mod os;
pub mod privacy;
pub mod providers;
pub(crate) mod sampler_worker;
pub(crate) mod sysfs;
pub mod time;
pub mod units;
pub mod watch;

pub use builders::{
    BatterySubBuilder, BrightnessSubBuilder, CpuSubBuilder, DiskSubBuilder, GpuSubBuilder,
    MemorySubBuilder, NetworkSubBuilder, PrivacySubBuilder, SensorsSubBuilder, SnapshotState,
    System, TimeSubBuilder, UptimeSubBuilder,
};
pub use cpu::{CpuCounters, CpuSnapshot};
pub use disk::{DiskDeviceIo, DiskMount, DiskSampler, DiskSnapshot};
pub use gpu::{GpuDeviceSnapshot, GpuSnapshot, GpuVendor};
pub use hardware::{
    BacklightDevice, BatteryInfo, BatterySnapshot, BatterySummary, BrightnessSnapshot,
    DdcMonitorInfo, PowerStatus, ThermalSensor, ThermalSnapshot, UsbDevice, read_usb_devices,
    read_usb_devices_from, set_backlight_percent, set_backlight_raw, summarize_batteries,
};
pub use memory::{MemoryPsi, MemorySnapshot};
pub use network::{
    NetInterfaceKind, NetInterfaceSnapshot, NetLinkState, NetworkSampler, NetworkSnapshot,
};
pub use os::{
    BootInfo, EfiBootEntry, LoadAverage, OsInfo, ProcessCgroupInfo, UptimeSnapshot,
    parse_efi_load_option, parse_efi_u16_list_var, parse_efi_u16_var, parse_efi_utf16_var,
    parse_process_cgroup, read_boot_info, read_boot_info_from, read_process_cgroup,
};
pub use privacy::{
    PipeWireNodeProps, PrivacyAccessEntry, PrivacyAccessKind, PrivacyAccessSource, PrivacyMonitor,
    PrivacySnapshot, classify_pipewire_node, sample_privacy_oneshot,
};
pub use providers::SystemProviders;
pub(crate) use providers::SystemSamplers;
pub use time::{
    CalendarDayCell, CalendarMonth, CalendarRow, LocalDateTime, TimeFormat, TimeSnapshot,
    days_in_month, iso_week_number, month_name, shift_year_month,
};
pub use units::{ByteSize, DataRate, FreqUnit, RateUnit};
pub use watch::{FileWatch, FileWatchEvent, FileWatchKind};

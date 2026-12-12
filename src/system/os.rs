//! OS, kernel, boot metadata, uptime, load-average, and process cgroup telemetry
//! (`/etc/os-release`, `/sys/firmware/efi/efivars`, `/proc/uptime`, `/proc/loadavg`,
//! `/proc/<pid>/cgroup`).

pub mod boot;
pub mod cgroup;
pub mod release;
pub mod uptime;

pub use boot::{
    BootInfo, EfiBootEntry, parse_efi_load_option, parse_efi_u16_list_var, parse_efi_u16_var,
    parse_efi_utf16_var, read_boot_info, read_boot_info_from,
};
pub use cgroup::{ProcessCgroupInfo, parse_process_cgroup, read_process_cgroup};
pub use release::{OsInfo, parse_os_release, read_hostname, read_os_info};
pub use uptime::{
    LoadAverage, UptimeSnapshot, parse_loadavg, parse_uptime, read_load_average, read_uptime,
};

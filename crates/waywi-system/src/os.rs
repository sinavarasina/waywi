//! OS, kernel, boot metadata, uptime, load-average, process lineage, and cgroup telemetry
//! (`/etc/os-release`, `/sys/firmware/efi/efivars`, `/proc/uptime`, `/proc/loadavg`,
//! `/proc/<pid>/cgroup`, `/proc/<pid>/stat`).

pub mod boot;
pub mod cgroup;
pub mod process;
pub mod release;
pub mod uptime;

pub use boot::{
    BootInfo, EfiBootEntry, parse_efi_load_option, parse_efi_u16_list_var, parse_efi_u16_var,
    parse_efi_utf16_var, read_boot_info, read_boot_info_from,
};
pub use cgroup::{
    CgroupRelation, ProcessCgroupInfo, cgroup_path_is_ancestor, common_cgroup_path,
    parse_process_cgroup, read_process_cgroup, read_process_cgroup_from,
};
pub use process::{
    AncestryRelation, DEFAULT_MAX_ANCESTRY_DEPTH, MAX_ANCESTRY_DEPTH, ProcessLineage,
    ProcessLineageMatch, ProcessStatInfo, compare_pids, compare_pids_from, parse_parent_pid,
    parse_process_stat, read_parent_pid, read_parent_pid_from, read_process_ancestry,
    read_process_ancestry_from, read_process_lineage, read_process_lineage_from, read_process_stat,
    read_process_stat_from, resolve_ancestry_with,
};
pub use release::{OsInfo, parse_os_release, read_hostname, read_os_info};
pub use uptime::{
    LoadAverage, UptimeSnapshot, parse_loadavg, parse_uptime, read_load_average, read_uptime,
};

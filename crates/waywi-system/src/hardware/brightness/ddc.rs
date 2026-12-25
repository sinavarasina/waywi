//! VESA DDC/CI VCP packet encoding/decoding, I2C slave `ioctl`, and safe display-bus discovery.

use std::ffi::c_void;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};

use waywi_core::error::{ErrorKind, Result, WaywiError};

use crate::sysfs::read_sysfs_string;

/// VESA MCCS VCP code for display Luminance / Brightness.
pub const VCP_LUMINANCE: u8 = 0x10;
const DDC_I2C_ADDR: usize = 0x37;
const I2C_SLAVE_IOCTL: rustix::ioctl::Opcode = 0x0703;

/// Encodes a VESA DDC/CI "Get VCP Feature" command packet for 7-bit I2C slave `0x37`.
#[must_use]
pub fn encode_ddc_get_vcp(vcp_code: u8) -> [u8; 5] {
    let chk = 0x6Eu8 ^ 0x51 ^ 0x82 ^ 0x01 ^ vcp_code;
    [0x51, 0x82, 0x01, vcp_code, chk]
}

/// Encodes a VESA DDC/CI "Set VCP Feature" command packet for 7-bit I2C slave `0x37`.
#[must_use]
pub fn encode_ddc_set_vcp(vcp_code: u8, value: u16) -> [u8; 7] {
    let hi = (value >> 8) as u8;
    let lo = (value & 0xFF) as u8;
    let chk = 0x6Eu8 ^ 0x51 ^ 0x84 ^ 0x03 ^ vcp_code ^ hi ^ lo;
    [0x51, 0x84, 0x03, vcp_code, hi, lo, chk]
}

/// Decodes a VESA DDC/CI "VCP Feature Reply" packet, validating length, return code, VCP code,
/// and XOR checksum. Returns `(current, max)` on success.
#[must_use]
pub fn decode_ddc_vcp_reply(buf: &[u8], expected_vcp: u8) -> Option<(u16, u16)> {
    if buf.len() < 11 {
        return None;
    }
    let len = buf[1] & 0x7F;
    if buf[0] != 0x6E || len < 8 || buf[2] != 0x02 || buf[3] != 0x00 || buf[4] != expected_vcp {
        return None;
    }
    let mut chk = 0x50u8;
    for &b in &buf[..10] {
        chk ^= b;
    }
    if chk != buf[10] {
        return None;
    }
    let max_val = u16::from_be_bytes([buf[6], buf[7]]);
    let cur_val = u16::from_be_bytes([buf[8], buf[9]]);
    Some((cur_val, max_val))
}

struct I2cSlaveIoctl(usize);

// SAFETY: `I2C_SLAVE` (`0x0703`) expects the 7-bit I2C target address encoded as a scalar
// `unsigned long` argument (`without_provenance_mut(addr)`) and mutates no userspace memory.
unsafe impl rustix::ioctl::Ioctl for I2cSlaveIoctl {
    type Output = ();
    const IS_MUTATING: bool = false;

    fn opcode(&self) -> rustix::ioctl::Opcode {
        I2C_SLAVE_IOCTL
    }

    fn as_ptr(&mut self) -> *mut c_void {
        std::ptr::without_provenance_mut(self.0)
    }

    unsafe fn output_from_ptr(
        _out: rustix::ioctl::IoctlOutput,
        _extract_output: *mut c_void,
    ) -> rustix::io::Result<Self::Output> {
        Ok(())
    }
}

pub(super) fn open_ddc_slave(dev_path: &Path) -> Result<std::fs::File> {
    let file = OpenOptions::new().read(true).write(true).open(dev_path)?;
    // SAFETY: `I2C_SLAVE` on an open `/dev/i2c-*` fd takes the 7-bit scalar address `0x37`
    // and reads/writes no caller pointers.
    unsafe { rustix::ioctl::ioctl(&file, I2cSlaveIoctl(DDC_I2C_ADDR)) }
        .map_err(|e| WaywiError::io(std::io::Error::from_raw_os_error(e.raw_os_error())))?;
    Ok(file)
}

fn is_transient_i2c_io_error(err: &std::io::Error) -> bool {
    if err.kind() == std::io::ErrorKind::Interrupted {
        return true;
    }
    matches!(
        err.raw_os_error(),
        Some(
            libc::EIO
                | libc::ENXIO
                | libc::EAGAIN
                | libc::EBUSY
                | libc::ETIMEDOUT
                | libc::EREMOTEIO
        )
    )
}

pub(super) fn is_transient_ddc_error(err: &WaywiError) -> bool {
    if let Some(io_err) = err.io_source() {
        return is_transient_i2c_io_error(io_err);
    }
    err.kind() == ErrorKind::InvalidState
}

fn parse_i2c_bus_name(name: &str) -> Option<u32> {
    name.strip_prefix("i2c-")?.parse::<u32>().ok()
}

fn is_external_drm_connector(connector_name: &str) -> bool {
    let Some((card, suffix)) = connector_name.split_once('-') else {
        return false;
    };
    if !card.starts_with("card")
        || card.len() <= 4
        || !card[4..].bytes().all(|b| b.is_ascii_digit())
    {
        return false;
    }
    let upper = suffix.to_ascii_uppercase();
    !(upper.starts_with("EDP")
        || upper.starts_with("LVDS")
        || upper.starts_with("DSI")
        || upper.starts_with("WRITEBACK")
        || upper.starts_with("VIRTUAL"))
}

fn is_blacklisted_i2c_adapter_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    low.contains("smbus")
        || low.contains(" smu")
        || low.ends_with("smu")
        || low.starts_with("smu")
        || low.contains("piix4")
        || low.contains("i801")
        || low.contains("synopsys")
        || low.contains("designware")
        || low.contains("elan")
        || low.contains("hid")
        || low.contains("ucsi")
        || low.contains("ish")
}

/// Checks whether `/sys/bus/i2c/devices/i2c-<bus>` is safe to probe for DDC/CI displays.
///
/// Explicitly rejects motherboard SMBus controllers, GPU SMU power buses, HID/touchpad I2C
/// buses, and adapters whose parent PCI device class is not a Display Controller (`0x03xxxx`).
pub(super) fn is_safe_display_i2c_bus(
    i2c_sysfs_root: &Path,
    bus_num: u32,
    require_display_class: bool,
) -> bool {
    let sys_dir = i2c_sysfs_root.join(format!("i2c-{bus_num}"));
    if let Some(name) = read_sysfs_string(&sys_dir.join("name"))
        && is_blacklisted_i2c_adapter_name(&name)
    {
        return false;
    }
    if let Some(class_raw) = read_sysfs_string(&sys_dir.join("device/class")) {
        let trimmed = class_raw.trim_start_matches("0x").trim_start_matches("0X");
        if let Ok(class_code) = u32::from_str_radix(trimmed, 16)
            && (class_code >> 16) != 0x03
        {
            return false;
        }
    } else if require_display_class {
        let Some(name) = read_sysfs_string(&sys_dir.join("name")) else {
            return false;
        };
        let low = name.to_ascii_lowercase();
        let looks_display = low.contains("nvidia")
            || low.contains("amdgpu")
            || low.contains("radeon")
            || low.contains("i915")
            || low.contains("xe ")
            || low.contains("gmbus")
            || low.contains("dpddc")
            || low.contains("aux")
            || low.contains("ddc")
            || low.contains("nouveau")
            || low.contains("drm")
            || low.contains("hdmi")
            || low.contains("displayport");
        if !looks_display {
            return false;
        }
    }
    true
}

/// Discovers candidate `/dev/i2c-*` buses for external DDC/CI monitors.
///
/// 1. Inspects `/sys/class/drm/card*-*` external connectors (skipping internal `eDP`/`LVDS`/`DSI`
///    panels and `disconnected` connectors), collecting **both** the `ddc` symlink target and any
///    nested `i2c-*` DisplayPort AUX subdirectories (essential for AMDGPU/Intel DisplayPort).
/// 2. Falls back to `/dev/i2c-*` filtered via `/sys/bus/i2c/devices/i2c-*` (for setups such as
///    proprietary NVIDIA drivers that expose GPU I2C buses without DRM `ddc` links), strictly
///    excluding `SMBus`, `SMU`, and non-display PCI adapters.
#[must_use]
pub fn discover_ddc_candidate_buses_from(
    drm_root: &Path,
    i2c_sysfs_root: &Path,
    dev_root: &Path,
) -> Vec<(u32, PathBuf)> {
    let mut bus_nums: Vec<u32> = Vec::new();
    let mut push_bus = |bus: u32| {
        if !bus_nums.contains(&bus) {
            bus_nums.push(bus);
        }
    };

    if let Ok(rd) = fs::read_dir(drm_root) {
        for entry in rd.flatten() {
            let name = entry.file_name();
            let Some(conn_name) = name.to_str() else {
                continue;
            };
            if !is_external_drm_connector(conn_name) {
                continue;
            }
            let dir = entry.path();
            if let Some(status) = read_sysfs_string(&dir.join("status"))
                && status.eq_ignore_ascii_case("disconnected")
            {
                continue;
            }
            // 1a. Classic HDMI/DVI/DP++ symlink: `<connector>/ddc -> ../../../i2c-N`
            if let Ok(target) = fs::read_link(dir.join("ddc"))
                && let Some(bus) = target
                    .file_name()
                    .and_then(|f| f.to_str())
                    .and_then(parse_i2c_bus_name)
            {
                push_bus(bus);
            }
            // 1b. DisplayPort AUX-over-I2C child directory: `<connector>/i2c-N`
            if let Ok(children) = fs::read_dir(&dir) {
                for child in children.flatten() {
                    if let Some(bus) = child.file_name().to_str().and_then(parse_i2c_bus_name) {
                        push_bus(bus);
                    }
                }
            }
        }
    }

    let mut candidates: Vec<(u32, PathBuf)> = bus_nums
        .into_iter()
        .filter(|&bus| is_safe_display_i2c_bus(i2c_sysfs_root, bus, false))
        .filter_map(|bus| {
            let dev_path = dev_root.join(format!("i2c-{bus}"));
            dev_path.exists().then_some((bus, dev_path))
        })
        .collect();

    if candidates.is_empty()
        && let Ok(rd) = fs::read_dir(dev_root)
    {
        for entry in rd.flatten() {
            let Some(bus) = entry.file_name().to_str().and_then(parse_i2c_bus_name) else {
                continue;
            };
            if is_safe_display_i2c_bus(i2c_sysfs_root, bus, true) {
                candidates.push((bus, entry.path()));
            }
        }
    }

    candidates.sort_by_key(|(b, _)| *b);
    candidates.dedup_by_key(|(b, _)| *b);
    candidates
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_and_decodes_ddc_vcp_packets_with_valid_checksums() {
        let get = encode_ddc_get_vcp(VCP_LUMINANCE);
        assert_eq!(get, [0x51, 0x82, 0x01, 0x10, 0xAC]);
        let set = encode_ddc_set_vcp(VCP_LUMINANCE, 75);
        assert_eq!(set[3], VCP_LUMINANCE);
        assert_eq!(u16::from_be_bytes([set[4], set[5]]), 75);

        let mut reply = [
            0x6E,
            0x88,
            0x02,
            0x00,
            VCP_LUMINANCE,
            0x00,
            0x00,
            100,
            0x00,
            65,
            0,
        ];
        let mut chk = 0x50u8;
        for &b in &reply[..10] {
            chk ^= b;
        }
        reply[10] = chk;
        assert_eq!(decode_ddc_vcp_reply(&reply, VCP_LUMINANCE), Some((65, 100)));
        reply[10] ^= 1;
        assert_eq!(decode_ddc_vcp_reply(&reply, VCP_LUMINANCE), None);
    }

    #[test]
    fn discovers_drm_ddc_and_dp_aux_buses_while_excluding_smbus_smu_edp_and_disconnected() {
        let root = std::env::temp_dir().join(format!(
            "waywi-ddc-disc-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let drm = root.join("drm");
        let i2c_sys = root.join("i2c");
        let dev = root.join("dev");
        fs::create_dir_all(&drm).unwrap();
        fs::create_dir_all(&i2c_sys).unwrap();
        fs::create_dir_all(&dev).unwrap();

        let dp1 = drm.join("card0-DP-1");
        fs::create_dir_all(dp1.join("i2c-9")).unwrap();
        fs::write(dp1.join("status"), "connected\n").unwrap();
        std::os::unix::fs::symlink("../../../i2c-5", dp1.join("ddc")).unwrap();

        let hdmi1 = drm.join("card0-HDMI-A-1");
        fs::create_dir_all(&hdmi1).unwrap();
        fs::write(hdmi1.join("status"), "disconnected\n").unwrap();
        std::os::unix::fs::symlink("../../../i2c-8", hdmi1.join("ddc")).unwrap();

        let edp1 = drm.join("card0-eDP-1");
        fs::create_dir_all(edp1.join("i2c-12")).unwrap();
        fs::write(edp1.join("status"), "connected\n").unwrap();

        for (bus, name, class) in [
            (0u32, "SMBus PIIX4 adapter port 0", Some("0x0c0500")),
            (3, "AMDGPU SMU 0", Some("0x030000")),
            (5, "AMDGPU DM i2c hw bus 0", Some("0x030000")),
            (8, "AMDGPU DM i2c hw bus 3", Some("0x030000")),
            (9, "AMDGPU DM aux hw bus 0", Some("0x030000")),
            (12, "AMDGPU DM aux hw bus 3", Some("0x030000")),
        ] {
            let ad = i2c_sys.join(format!("i2c-{bus}"));
            fs::create_dir_all(ad.join("device")).unwrap();
            fs::write(ad.join("name"), format!("{name}\n")).unwrap();
            if let Some(c) = class {
                fs::write(ad.join("device/class"), format!("{c}\n")).unwrap();
            }
            fs::write(dev.join(format!("i2c-{bus}")), b"").unwrap();
        }

        let found = discover_ddc_candidate_buses_from(&drm, &i2c_sys, &dev);
        let found_nums: Vec<u32> = found.iter().map(|(b, _)| *b).collect();
        assert_eq!(found_nums, vec![5, 9]);

        let empty_drm = root.join("empty-drm");
        fs::create_dir_all(&empty_drm).unwrap();
        let fallback = discover_ddc_candidate_buses_from(&empty_drm, &i2c_sys, &dev);
        let fallback_nums: Vec<u32> = fallback.iter().map(|(b, _)| *b).collect();
        assert_eq!(fallback_nums, vec![5, 8, 9, 12]);

        let _ = fs::remove_dir_all(&root);
    }
}

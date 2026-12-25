//! Internal lightweight sysfs scalar readers shared across hardware, GPU, and network probes.

use std::fs::File;
use std::io::Read;
use std::path::Path;

/// Reads a small sysfs/procfs scalar file (<= 63 bytes) into a caller-supplied stack buffer
/// without heap allocation, returning the trimmed UTF-8 string slice.
pub(crate) fn read_sysfs_stack<'a>(path: &Path, buf: &'a mut [u8; 64]) -> Option<&'a str> {
    let mut file = File::open(path).ok()?;
    let n = file.read(buf).ok()?;
    if n >= buf.len() {
        return None;
    }
    std::str::from_utf8(&buf[..n]).ok().map(str::trim)
}

pub(crate) fn read_sysfs_string(path: &Path) -> Option<String> {
    let mut raw = std::fs::read_to_string(path).ok()?;
    let trimmed_end = raw.trim_end().len();
    raw.truncate(trimmed_end);
    let leading = raw.len() - raw.trim_start().len();
    if leading > 0 {
        raw.drain(..leading);
    }
    if raw.is_empty() { None } else { Some(raw) }
}

pub(crate) fn read_sysfs_parse<T: std::str::FromStr>(path: &Path) -> Option<T> {
    let mut buf = [0u8; 64];
    if let Some(s) = read_sysfs_stack(path, &mut buf) {
        return s.parse::<T>().ok();
    }
    std::fs::read_to_string(path).ok()?.trim().parse::<T>().ok()
}

pub(crate) fn read_sysfs_u64(path: &Path) -> Option<u64> {
    read_sysfs_parse(path)
}

pub(crate) fn read_sysfs_u32(path: &Path) -> Option<u32> {
    read_sysfs_parse(path)
}

pub(crate) fn read_sysfs_i64(path: &Path) -> Option<i64> {
    read_sysfs_parse(path)
}

pub(crate) fn read_sysfs_hex_u16(path: &Path) -> Option<u16> {
    let mut buf = [0u8; 64];
    if let Some(s) = read_sysfs_stack(path, &mut buf) {
        return parse_hex_u16(s);
    }
    let raw = std::fs::read_to_string(path).ok()?;
    parse_hex_u16(&raw)
}

pub(crate) fn read_sysfs_hex_u8(path: &Path) -> Option<u8> {
    let mut buf = [0u8; 64];
    if let Some(s) = read_sysfs_stack(path, &mut buf) {
        return u8::from_str_radix(s.trim_start_matches("0x").trim_start_matches("0X"), 16).ok();
    }
    let raw = std::fs::read_to_string(path).ok()?;
    let clean = raw
        .trim()
        .strip_prefix("0x")
        .or_else(|| raw.trim().strip_prefix("0X"))
        .unwrap_or_else(|| raw.trim());
    u8::from_str_radix(clean, 16).ok()
}

pub(crate) fn parse_hex_u16(raw: &str) -> Option<u16> {
    let clean = raw
        .trim()
        .strip_prefix("0x")
        .or_else(|| raw.trim().strip_prefix("0X"))
        .unwrap_or_else(|| raw.trim());
    u16::from_str_radix(clean, 16).ok()
}

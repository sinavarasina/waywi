//! Linux `/sys/class/backlight/*` enumeration and sysfs write helpers.

use std::fs;
use std::path::Path;

use waywi_core::error::{Result, WaywiError};

use super::BacklightDevice;
use crate::sysfs::{read_sysfs_string, read_sysfs_u64};

/// Enumerates internal panel backlights under `/sys/class/backlight`.
///
/// # Blocking
/// Performs synchronous `/sys/class/backlight` directory traversal and file reads.
pub fn read_backlights() -> Result<Vec<BacklightDevice>> {
    read_backlights_from(Path::new("/sys/class/backlight"))
}

/// Enumerates backlights from an arbitrary sysfs directory (for deterministic testing).
pub fn read_backlights_from(base: &Path) -> Result<Vec<BacklightDevice>> {
    if !base.exists() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for entry in fs::read_dir(base)? {
        let entry = entry?;
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let max_brightness = read_sysfs_u64(&dir.join("max_brightness")).unwrap_or(0);
        if max_brightness == 0 {
            continue;
        }
        let brightness = read_sysfs_u64(&dir.join("brightness")).unwrap_or(0);
        let actual_brightness =
            read_sysfs_u64(&dir.join("actual_brightness")).unwrap_or(brightness);
        let device_type = read_sysfs_string(&dir.join("type"));

        out.push(BacklightDevice {
            name: entry.file_name().to_string_lossy().into_owned(),
            path: dir,
            brightness,
            actual_brightness,
            max_brightness,
            device_type,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// Resolves a percentage (`0.0..=100.0`) against `device_name`'s `max_brightness`.
///
/// # Blocking
/// Reads `/sys/class/backlight` synchronously.
pub fn backlight_percent_to_raw(device_name: &str, percent: f32) -> Result<u64> {
    let devs = read_backlights()?;
    let target = devs
        .into_iter()
        .find(|d| d.name == device_name)
        .ok_or_else(|| {
            WaywiError::provider_unavailable(format!("backlight device `{device_name}` not found"))
        })?;
    let clamped = percent.clamp(0.0, 100.0);
    let raw = ((f64::from(clamped) / 100.0) * target.max_brightness as f64).round() as u64;
    Ok(raw.min(target.max_brightness))
}

/// Writes a raw backlight value directly to `/sys/class/backlight/<device>/brightness`.
///
/// # Blocking
/// Writes to `/sys/class/backlight` synchronously.
pub fn write_backlight_sysfs_raw(device_name: &str, value: u64) -> Result<()> {
    let path = Path::new("/sys/class/backlight")
        .join(device_name)
        .join("brightness");
    fs::write(path, format!("{value}\n")).map_err(WaywiError::io)
}

/// Sets laptop backlight brightness as a percentage (`0.0..=100.0`) directly via sysfs.
///
/// For automatic `systemd-logind` fallback when sysfs is not writable by an unprivileged user,
/// use `EffectCtx::set_backlight_percent` in the runtime layer.
///
/// # Blocking
/// Performs synchronous `/sys/class/backlight` read and write I/O.
pub fn set_backlight_percent(device_name: &str, percent: f32) -> Result<()> {
    let raw = backlight_percent_to_raw(device_name, percent)?;
    write_backlight_sysfs_raw(device_name, raw)
}

/// Writes an explicit raw hardware value to backlight `device_name` directly via sysfs.
///
/// # Blocking
/// Writes to `/sys/class/backlight` synchronously.
pub fn set_backlight_raw(device_name: &str, value: u64) -> Result<()> {
    write_backlight_sysfs_raw(device_name, value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_backlight_sysfs_and_computes_percent() {
        let base = std::env::temp_dir().join(format!("waywi-bl-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let bl = base.join("intel_backlight");
        fs::create_dir_all(&bl).unwrap();
        fs::write(bl.join("max_brightness"), "1000\n").unwrap();
        fs::write(bl.join("brightness"), "350\n").unwrap();
        fs::write(bl.join("actual_brightness"), "350\n").unwrap();
        fs::write(bl.join("type"), "raw\n").unwrap();

        let devs = read_backlights_from(&base).unwrap();
        assert_eq!(devs.len(), 1);
        assert_eq!(devs[0].name, "intel_backlight");
        assert_eq!(devs[0].device_type.as_deref(), Some("raw"));
        assert!((devs[0].percent() - 35.0).abs() < 0.01);

        let _ = fs::remove_dir_all(&base);
    }
}

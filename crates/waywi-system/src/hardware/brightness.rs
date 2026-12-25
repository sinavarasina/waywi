//! Laptop backlight sysfs control and background DDC/CI external monitor luminance worker
//! (`/dev/i2c-*`, VCP `0x10`).

pub mod backlight;
pub mod ddc;
pub mod worker;

use std::path::PathBuf;

pub use self::backlight::{
    backlight_percent_to_raw, read_backlights, read_backlights_from, set_backlight_percent,
    set_backlight_raw, write_backlight_sysfs_raw,
};
pub use self::ddc::{
    VCP_LUMINANCE, decode_ddc_vcp_reply, discover_ddc_candidate_buses_from, encode_ddc_get_vcp,
    encode_ddc_set_vcp,
};
pub use self::worker::DdcWorker;

/// Internal panel backlight exposed via `/sys/class/backlight/*`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BacklightDevice {
    pub name: String,
    pub path: PathBuf,
    pub brightness: u64,
    pub actual_brightness: u64,
    pub max_brightness: u64,
    pub device_type: Option<String>,
}

impl BacklightDevice {
    /// Current brightness as a normalized percentage (`0.0..=100.0`).
    #[must_use]
    pub fn percent(&self) -> f32 {
        if self.max_brightness == 0 {
            return 0.0;
        }
        ((self.actual_brightness as f64 / self.max_brightness as f64) * 100.0).clamp(0.0, 100.0)
            as f32
    }
}

/// External monitor DDC/CI luminance snapshot discovered over `/dev/i2c-*`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DdcMonitorInfo {
    pub i2c_bus: u32,
    pub device_path: PathBuf,
    pub current_luminance: u16,
    pub max_luminance: u16,
}

impl DdcMonitorInfo {
    /// Current monitor luminance as a normalized percentage (`0.0..=100.0`).
    #[must_use]
    pub fn percent(&self) -> f32 {
        if self.max_luminance == 0 {
            return 0.0;
        }
        ((f32::from(self.current_luminance) / f32::from(self.max_luminance)) * 100.0)
            .clamp(0.0, 100.0)
    }
}

/// Combined brightness telemetry across internal backlights and external DDC/CI monitors.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BrightnessSnapshot {
    pub backlights: Vec<BacklightDevice>,
    pub external_monitors: Vec<DdcMonitorInfo>,
}

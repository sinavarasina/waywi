//! Linux `/sys/class/power_supply` battery and charger telemetry following the kernel
//! `Documentation/ABI/testing/sysfs-class-power` ABI.

use std::path::Path;

use crate::error::Result;
use crate::system::sysfs::{read_sysfs_i64, read_sysfs_stack, read_sysfs_u64};

/// Charging/discharging status reported by `/sys/class/power_supply`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PowerStatus {
    Charging,
    Discharging,
    Full,
    NotCharging,
    #[default]
    Unknown,
}

/// Battery or power supply state read from `/sys/class/power_supply/*`.
///
/// Raw energy (`*_uwh`, `power_now_uw`) and charge (`*_uah`, `current_now_ua`, `voltage_now_uv`)
/// fields reflect the exact files exposed by the kernel driver without fabrication. Use the
/// `effective_*` helper methods to obtain unified energy/power metrics across both ACPI
/// energy-reporting laptops and coulomb-counter fuel gauges (ARM/tablet/dock batteries).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BatteryInfo {
    pub name: String,
    pub status: PowerStatus,
    pub capacity_percent: Option<u8>,
    /// Instantaneous power draw/charge reported directly by `power_now` (µW).
    pub power_now_uw: Option<u64>,
    /// Remaining energy reported directly by `energy_now` (µWh).
    pub energy_now_uwh: Option<u64>,
    /// Last full-charge energy reported directly by `energy_full` (µWh).
    pub energy_full_uwh: Option<u64>,
    /// Factory design energy reported directly by `energy_full_design` (µWh).
    pub energy_full_design_uwh: Option<u64>,
    /// Remaining electric charge reported by fuel-gauge drivers (`charge_now`, µAh).
    pub charge_now_uah: Option<u64>,
    /// Last full-charge capacity reported by fuel-gauge drivers (`charge_full`, µAh).
    pub charge_full_uah: Option<u64>,
    /// Factory design charge reported by fuel-gauge drivers (`charge_full_design`, µAh).
    pub charge_full_design_uah: Option<u64>,
    /// Magnitude of instantaneous current reported by `current_now` (µA).
    pub current_now_ua: Option<u64>,
    /// Instantaneous terminal voltage reported by `voltage_now` (µV).
    pub voltage_now_uv: Option<u64>,
    /// Completed full charge cycles reported by `cycle_count` (`None` when `<= 0` or unsupported).
    pub cycle_count: Option<u32>,
    /// Read-only charge start threshold (`charge_control_start_threshold`, `0..=100`).
    pub charge_start_threshold: Option<u8>,
    /// Read-only charge end threshold (`charge_control_end_threshold`, `0..=100`).
    pub charge_end_threshold: Option<u8>,
}

impl BatteryInfo {
    /// Returns remaining energy in µWh: prefers raw `energy_now_uwh`, falling back to
    /// `charge_now_uah * voltage_now_uv / 1_000_000`.
    #[must_use]
    pub fn effective_energy_now_uwh(&self) -> Option<u64> {
        self.energy_now_uwh
            .or_else(|| mul_micro(self.charge_now_uah?, self.voltage_now_uv?))
    }

    /// Returns full-charge energy in µWh: prefers raw `energy_full_uwh`, falling back to
    /// `charge_full_uah * voltage_now_uv / 1_000_000`.
    #[must_use]
    pub fn effective_energy_full_uwh(&self) -> Option<u64> {
        self.energy_full_uwh
            .or_else(|| mul_micro(self.charge_full_uah?, self.voltage_now_uv?))
    }

    /// Returns factory design energy in µWh: prefers raw `energy_full_design_uwh`, falling back
    /// to `charge_full_design_uah * voltage_now_uv / 1_000_000`.
    #[must_use]
    pub fn effective_energy_full_design_uwh(&self) -> Option<u64> {
        self.energy_full_design_uwh
            .or_else(|| mul_micro(self.charge_full_design_uah?, self.voltage_now_uv?))
    }

    /// Returns instantaneous power in µW: prefers raw `power_now_uw`, falling back to
    /// `current_now_ua * voltage_now_uv / 1_000_000`.
    #[must_use]
    pub fn effective_power_now_uw(&self) -> Option<u64> {
        self.power_now_uw
            .or_else(|| mul_micro(self.current_now_ua?, self.voltage_now_uv?))
    }

    /// Computes battery health percentage (`full / design * 100.0`) from either energy or charge
    /// counters without requiring voltage when charge counters are present.
    #[must_use]
    pub fn health_percent(&self) -> Option<f32> {
        if let (Some(full), Some(design)) = (self.energy_full_uwh, self.energy_full_design_uwh)
            && design > 0
        {
            return Some(((full as f64 / design as f64) * 100.0).clamp(0.0, 100.0) as f32);
        }
        if let (Some(full), Some(design)) = (self.charge_full_uah, self.charge_full_design_uah)
            && design > 0
        {
            return Some(((full as f64 / design as f64) * 100.0).clamp(0.0, 100.0) as f32);
        }
        None
    }
}

/// Aggregated multi-battery summary computed by [`summarize_batteries`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BatterySummary {
    /// Number of batteries aggregated (`0` on desktop systems without batteries).
    pub battery_count: usize,
    /// Composite charging/discharging state across all batteries.
    pub status: PowerStatus,
    /// Capacity percentage (`0..=100`), weighted by effective energy/charge when available or
    /// averaged across reported percentages otherwise.
    pub capacity_percent: Option<u8>,
    /// Combined instantaneous power draw/charge in µW across batteries reporting power/current.
    pub total_power_now_uw: Option<u64>,
    /// Combined remaining energy in µWh across batteries reporting energy/charge+voltage.
    pub total_energy_now_uwh: Option<u64>,
    /// Combined full-charge energy in µWh across batteries reporting energy/charge+voltage.
    pub total_energy_full_uwh: Option<u64>,
    /// Estimated seconds until empty when discharging with non-zero power draw.
    pub estimated_time_to_empty_secs: Option<u64>,
    /// Estimated seconds until full when charging with non-zero power input.
    pub estimated_time_to_full_secs: Option<u64>,
}

/// Aggregates one or more [`BatteryInfo`] readings (e.g. dual-battery laptops or tablet +
/// keyboard dock) into a single [`BatterySummary`].
#[must_use]
pub fn summarize_batteries(batteries: &[BatteryInfo]) -> BatterySummary {
    if batteries.is_empty() {
        return BatterySummary::default();
    }

    let status = if batteries.iter().any(|b| b.status == PowerStatus::Charging) {
        PowerStatus::Charging
    } else if batteries
        .iter()
        .any(|b| b.status == PowerStatus::Discharging)
    {
        PowerStatus::Discharging
    } else if batteries.iter().all(|b| b.status == PowerStatus::Full) {
        PowerStatus::Full
    } else if batteries
        .iter()
        .any(|b| b.status == PowerStatus::NotCharging || b.status == PowerStatus::Full)
    {
        PowerStatus::NotCharging
    } else {
        PowerStatus::Unknown
    };

    let mut energy_now_sum: u128 = 0;
    let mut energy_full_sum: u128 = 0;
    let mut energy_count: usize = 0;

    let mut charge_now_sum: u128 = 0;
    let mut charge_full_sum: u128 = 0;
    let mut charge_count: usize = 0;

    let mut power_sum: u128 = 0;
    let mut power_count: usize = 0;

    let mut pct_sum: u32 = 0;
    let mut pct_count: u32 = 0;

    for b in batteries {
        if let (Some(now), Some(full)) =
            (b.effective_energy_now_uwh(), b.effective_energy_full_uwh())
            && full > 0
        {
            energy_now_sum += u128::from(now);
            energy_full_sum += u128::from(full);
            energy_count += 1;
        }
        if let (Some(now), Some(full)) = (b.charge_now_uah, b.charge_full_uah)
            && full > 0
        {
            charge_now_sum += u128::from(now);
            charge_full_sum += u128::from(full);
            charge_count += 1;
        }
        if let Some(p) = b.effective_power_now_uw() {
            power_sum += u128::from(p);
            power_count += 1;
        }
        if let Some(pct) = b.capacity_percent {
            pct_sum += u32::from(pct);
            pct_count += 1;
        }
    }

    let capacity_percent = if energy_count == batteries.len() && energy_full_sum > 0 {
        let pct = ((energy_now_sum * 100) + (energy_full_sum / 2)) / energy_full_sum;
        Some(pct.min(100) as u8)
    } else if charge_count == batteries.len() && charge_full_sum > 0 {
        let pct = ((charge_now_sum * 100) + (charge_full_sum / 2)) / charge_full_sum;
        Some(pct.min(100) as u8)
    } else {
        (pct_sum + (pct_count / 2))
            .checked_div(pct_count)
            .map(|v| v.min(100) as u8)
    };

    let total_power_now_uw =
        (power_count > 0).then(|| u64::try_from(power_sum).unwrap_or(u64::MAX));
    let total_energy_now_uwh =
        (energy_count > 0).then(|| u64::try_from(energy_now_sum).unwrap_or(u64::MAX));
    let total_energy_full_uwh =
        (energy_count > 0).then(|| u64::try_from(energy_full_sum).unwrap_or(u64::MAX));

    let estimated_time_to_empty_secs =
        if status == PowerStatus::Discharging && power_sum > 0 && energy_count > 0 {
            u64::try_from((energy_now_sum * 3600) / power_sum).ok()
        } else {
            None
        };
    let estimated_time_to_full_secs =
        if status == PowerStatus::Charging && power_sum > 0 && energy_count > 0 {
            let remaining = energy_full_sum.saturating_sub(energy_now_sum);
            u64::try_from((remaining * 3600) / power_sum).ok()
        } else {
            None
        };

    BatterySummary {
        battery_count: batteries.len(),
        status,
        capacity_percent,
        total_power_now_uw,
        total_energy_now_uwh,
        total_energy_full_uwh,
        estimated_time_to_empty_secs,
        estimated_time_to_full_secs,
    }
}

/// Snapshot of battery devices read from `/sys/class/power_supply`.
pub type BatterySnapshot = Vec<BatteryInfo>;

/// Enumerates battery devices under `/sys/class/power_supply`.
pub fn read_batteries() -> Result<Vec<BatteryInfo>> {
    read_batteries_from(Path::new("/sys/class/power_supply"))
}

pub fn read_batteries_from(base: &Path) -> Result<Vec<BatteryInfo>> {
    if !base.exists() {
        return Ok(Vec::new());
    }
    let mut batteries = Vec::new();
    for entry in std::fs::read_dir(base)? {
        let entry = entry?;
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let mut buf = [0u8; 64];
        if read_sysfs_stack(&dir.join("type"), &mut buf) != Some("Battery") {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let status = match read_sysfs_stack(&dir.join("status"), &mut buf).unwrap_or("") {
            "Charging" => PowerStatus::Charging,
            "Discharging" => PowerStatus::Discharging,
            "Full" => PowerStatus::Full,
            "Not charging" => PowerStatus::NotCharging,
            _ => PowerStatus::Unknown,
        };
        let capacity_percent = read_sysfs_u64(&dir.join("capacity")).map(|v| v.min(100) as u8);
        let current_now_ua = read_sysfs_i64(&dir.join("current_now")).map(i64::unsigned_abs);
        let cycle_count = read_sysfs_i64(&dir.join("cycle_count"))
            .filter(|&c| c > 0)
            .and_then(|c| u32::try_from(c).ok());
        let charge_start_threshold =
            read_sysfs_u64(&dir.join("charge_control_start_threshold")).map(|v| v.min(100) as u8);
        let charge_end_threshold =
            read_sysfs_u64(&dir.join("charge_control_end_threshold")).map(|v| v.min(100) as u8);

        batteries.push(BatteryInfo {
            name,
            status,
            capacity_percent,
            power_now_uw: read_sysfs_u64(&dir.join("power_now")),
            energy_now_uwh: read_sysfs_u64(&dir.join("energy_now")),
            energy_full_uwh: read_sysfs_u64(&dir.join("energy_full")),
            energy_full_design_uwh: read_sysfs_u64(&dir.join("energy_full_design")),
            charge_now_uah: read_sysfs_u64(&dir.join("charge_now")),
            charge_full_uah: read_sysfs_u64(&dir.join("charge_full")),
            charge_full_design_uah: read_sysfs_u64(&dir.join("charge_full_design")),
            current_now_ua,
            voltage_now_uv: read_sysfs_u64(&dir.join("voltage_now")),
            cycle_count,
            charge_start_threshold,
            charge_end_threshold,
        });
    }
    batteries.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(batteries)
}

fn mul_micro(a: u64, b: u64) -> Option<u64> {
    let prod = (u128::from(a) * u128::from(b)) / 1_000_000;
    u64::try_from(prod).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_charge_fuel_gauge_and_summarizes_dual_batteries() {
        let dir = std::env::temp_dir().join(format!(
            "waywi-power-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let bat0 = dir.join("BAT0");
        let bat1 = dir.join("BAT1");
        std::fs::create_dir_all(&bat0).unwrap();
        std::fs::create_dir_all(&bat1).unwrap();

        // BAT0: standard ACPI energy-reporting battery (25 Wh / 50 Wh, 10 W discharging)
        std::fs::write(bat0.join("type"), "Battery\n").unwrap();
        std::fs::write(bat0.join("status"), "Discharging\n").unwrap();
        std::fs::write(bat0.join("capacity"), "50\n").unwrap();
        std::fs::write(bat0.join("energy_now"), "25000000\n").unwrap();
        std::fs::write(bat0.join("energy_full"), "50000000\n").unwrap();
        std::fs::write(bat0.join("energy_full_design"), "56000000\n").unwrap();
        std::fs::write(bat0.join("power_now"), "10000000\n").unwrap();
        std::fs::write(bat0.join("cycle_count"), "120\n").unwrap();
        std::fs::write(bat0.join("charge_control_start_threshold"), "75\n").unwrap();
        std::fs::write(bat0.join("charge_control_end_threshold"), "80\n").unwrap();

        // BAT1: dock/tablet coulomb-counter battery (2 Ah / 2 Ah @ 10 V = 20 Wh, -0.5 A)
        std::fs::write(bat1.join("type"), "Battery\n").unwrap();
        std::fs::write(bat1.join("status"), "Full\n").unwrap();
        std::fs::write(bat1.join("capacity"), "100\n").unwrap();
        std::fs::write(bat1.join("charge_now"), "2000000\n").unwrap();
        std::fs::write(bat1.join("charge_full"), "2000000\n").unwrap();
        std::fs::write(bat1.join("charge_full_design"), "2500000\n").unwrap();
        std::fs::write(bat1.join("current_now"), "-500000\n").unwrap();
        std::fs::write(bat1.join("voltage_now"), "10000000\n").unwrap();
        std::fs::write(bat1.join("cycle_count"), "0\n").unwrap();

        let bats = read_batteries_from(&dir).unwrap();
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(bats.len(), 2);
        assert_eq!(bats[0].name, "BAT0");
        assert_eq!(bats[0].cycle_count, Some(120));
        assert_eq!(bats[0].charge_start_threshold, Some(75));
        assert_eq!(bats[0].charge_end_threshold, Some(80));
        assert!(
            bats[0]
                .health_percent()
                .is_some_and(|h| (h - 89.28).abs() < 0.2)
        );

        assert_eq!(bats[1].name, "BAT1");
        assert_eq!(bats[1].energy_now_uwh, None); // raw field never fabricated
        assert_eq!(bats[1].effective_energy_now_uwh(), Some(20_000_000));
        assert_eq!(bats[1].effective_energy_full_uwh(), Some(20_000_000));
        assert_eq!(bats[1].effective_power_now_uw(), Some(5_000_000));
        assert_eq!(bats[1].current_now_ua, Some(500_000));
        assert_eq!(bats[1].cycle_count, None);
        assert!(
            bats[1]
                .health_percent()
                .is_some_and(|h| (h - 80.0).abs() < 0.1)
        );

        // Combined: 45 Wh / 70 Wh = 64.29% -> 64%, total power = 15 W -> 45/15 * 3600 = 10800s
        let summary = summarize_batteries(&bats);
        assert_eq!(summary.battery_count, 2);
        assert_eq!(summary.status, PowerStatus::Discharging);
        assert_eq!(summary.capacity_percent, Some(64));
        assert_eq!(summary.total_energy_now_uwh, Some(45_000_000));
        assert_eq!(summary.total_energy_full_uwh, Some(70_000_000));
        assert_eq!(summary.total_power_now_uw, Some(15_000_000));
        assert_eq!(summary.estimated_time_to_empty_secs, Some(10_800));
        assert_eq!(summary.estimated_time_to_full_secs, None);
    }
}

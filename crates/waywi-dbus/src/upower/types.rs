//! Domain types and property-map parsers for `org.freedesktop.UPower`,
//! `org.freedesktop.UPower.Device` (including UPower 1.91+ charge thresholds), and
//! `org.freedesktop.UPower.KbdBacklight`.

use std::collections::HashMap;

use bitflags::bitflags;
use zbus::zvariant::OwnedValue;

use super::super::zvariant_helpers::{dict_bool, dict_f64, dict_i32, dict_i64, dict_str, dict_u32};

/// UPower device type (`UpDeviceKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum UPowerDeviceKind {
    #[default]
    Unknown,
    LinePower,
    Battery,
    Ups,
    Monitor,
    Mouse,
    Keyboard,
    Pda,
    Phone,
    MediaPlayer,
    Tablet,
    Computer,
    GamingInput,
    Pen,
    Touchpad,
    Modem,
    Network,
    Headset,
    Speakers,
    Headphones,
    Video,
    OtherAudio,
    RemoteControl,
    Printer,
    Scanner,
    Camera,
    Wearable,
    Toy,
    BluetoothGeneric,
    Other(u32),
}

impl UPowerDeviceKind {
    /// Decodes the UPower `Type` numeric constant.
    #[must_use]
    pub fn from_u32(val: u32) -> Self {
        match val {
            0 => Self::Unknown,
            1 => Self::LinePower,
            2 => Self::Battery,
            3 => Self::Ups,
            4 => Self::Monitor,
            5 => Self::Mouse,
            6 => Self::Keyboard,
            7 => Self::Pda,
            8 => Self::Phone,
            9 => Self::MediaPlayer,
            10 => Self::Tablet,
            11 => Self::Computer,
            12 => Self::GamingInput,
            13 => Self::Pen,
            14 => Self::Touchpad,
            15 => Self::Modem,
            16 => Self::Network,
            17 => Self::Headset,
            18 => Self::Speakers,
            19 => Self::Headphones,
            20 => Self::Video,
            21 => Self::OtherAudio,
            22 => Self::RemoteControl,
            23 => Self::Printer,
            24 => Self::Scanner,
            25 => Self::Camera,
            26 => Self::Wearable,
            27 => Self::Toy,
            28 => Self::BluetoothGeneric,
            other => Self::Other(other),
        }
    }
}

/// UPower charging/discharging state (`UpDeviceState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum UPowerDeviceState {
    #[default]
    Unknown,
    Charging,
    Discharging,
    Empty,
    FullyCharged,
    PendingCharge,
    PendingDischarge,
}

impl UPowerDeviceState {
    /// Decodes the UPower `State` numeric constant.
    #[must_use]
    pub fn from_u32(val: u32) -> Self {
        match val {
            1 => Self::Charging,
            2 => Self::Discharging,
            3 => Self::Empty,
            4 => Self::FullyCharged,
            5 => Self::PendingCharge,
            6 => Self::PendingDischarge,
            _ => Self::Unknown,
        }
    }
}

/// UPower battery warning level (`UpDeviceWarningLevel`).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum UPowerWarningLevel {
    #[default]
    Unknown,
    None,
    Discharging,
    Low,
    Critical,
    Action,
    Other(u32),
}

impl UPowerWarningLevel {
    /// Decodes the UPower `WarningLevel` numeric constant.
    #[must_use]
    pub fn from_u32(val: u32) -> Self {
        match val {
            0 => Self::Unknown,
            1 => Self::None,
            2 => Self::Discharging,
            3 => Self::Low,
            4 => Self::Critical,
            5 => Self::Action,
            other => Self::Other(other),
        }
    }
}

/// Coarse battery level reported by peripherals that do not expose an exact percentage
/// (`UpDeviceLevel` — common on Bluetooth keyboards, mice, and styluses).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum UPowerBatteryLevel {
    #[default]
    Unknown,
    None,
    Low,
    Normal,
    High,
    Full,
    Other(u32),
}

impl UPowerBatteryLevel {
    /// Decodes the UPower `BatteryLevel` numeric constant.
    #[must_use]
    pub fn from_u32(val: u32) -> Self {
        match val {
            0 => Self::Unknown,
            1 => Self::None,
            3 => Self::Low,
            4 => Self::Normal,
            6 => Self::High,
            8 => Self::Full,
            other => Self::Other(other),
        }
    }
}

bitflags! {
    /// Bitmask of battery charge-threshold features supported by hardware/driver
    /// (`org.freedesktop.UPower.Device.ChargeThresholdSettingsSupported`, UPower 1.91+).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub struct UPowerChargeThresholdSettings: u32 {
        /// Hardware supports configuring a charge start threshold (`charge_control_start_threshold`).
        const START = 1 << 0;
        /// Hardware supports configuring a charge end threshold (`charge_control_end_threshold`).
        const END = 1 << 1;
        /// Hardware supports firmware-managed charge type / optimized charging behavior.
        const CHARGE_TYPE = 1 << 2;
    }
}

/// Keyboard backlight brightness state reported by `org.freedesktop.UPower.KbdBacklight`.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct UPowerKbdBacklight {
    pub brightness: i32,
    pub max_brightness: i32,
}

impl UPowerKbdBacklight {
    /// Returns the keyboard backlight level normalized to `0.0..=100.0`.
    #[must_use]
    pub fn percent(&self) -> f32 {
        if self.max_brightness <= 0 {
            return 0.0;
        }
        ((self.brightness.max(0) as f32 / self.max_brightness as f32) * 100.0).clamp(0.0, 100.0)
    }
}

/// Battery or power-source device reported by `org.freedesktop.UPower.Device`.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Default)]
pub struct UPowerDevice {
    pub object_path: String,
    pub native_path: String,
    pub vendor: String,
    pub model: String,
    pub serial: String,
    pub kind: UPowerDeviceKind,
    pub state: UPowerDeviceState,
    pub percentage: f64,
    pub is_present: bool,
    pub is_rechargeable: bool,
    pub power_supply: bool,
    pub is_display_device: bool,
    /// Whether an AC adapter (`LinePower`) is currently online / plugged in (`Online`).
    pub online: bool,
    /// Current stored energy in Wh (`Energy`).
    pub energy_wh: f64,
    /// Full-charge energy capacity in Wh (`EnergyFull`).
    pub energy_full_wh: f64,
    /// Factory design energy capacity in Wh (`EnergyFullDesign`).
    pub energy_full_design_wh: f64,
    /// Battery health percentage relative to design capacity (`Capacity`, `0.0..=100.0`).
    pub capacity_health_percent: f64,
    /// Completed full charge cycles when reported by hardware (`ChargeCycles`, `None` if `< 0`).
    pub charge_cycles: Option<u32>,
    /// Current terminal voltage in Volts (`Voltage`).
    pub voltage_v: f64,
    pub energy_rate_w: f64,
    pub time_to_empty_secs: i64,
    pub time_to_full_secs: i64,
    pub temperature_c: Option<f64>,
    pub warning_level: UPowerWarningLevel,
    pub battery_level: UPowerBatteryLevel,
    /// Whether UPower 1.91+ battery charge thresholds are supported by this battery.
    pub charge_threshold_supported: bool,
    /// Whether battery charge thresholds are currently enabled on this battery.
    pub charge_threshold_enabled: bool,
    /// Bitmask of supported threshold controls (`ChargeThresholdSettingsSupported`).
    pub charge_threshold_settings_supported: UPowerChargeThresholdSettings,
    /// Percentage below which charging resumes when thresholds are active (`ChargeStartThreshold`).
    pub charge_start_threshold: u32,
    /// Percentage at which charging stops when thresholds are active (`ChargeEndThreshold`).
    pub charge_end_threshold: u32,
    pub icon_name: Option<String>,
}

/// Aggregate snapshot of UPower AC/lid flags, battery/peripheral devices, and optional keyboard
/// backlight brightness.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Default)]
pub struct UPowerSnapshot {
    pub daemon_version: String,
    pub on_battery: bool,
    pub lid_is_closed: bool,
    pub lid_is_present: bool,
    pub devices: Vec<UPowerDevice>,
    /// Keyboard backlight state from `org.freedesktop.UPower.KbdBacklight` when present.
    pub kbd_backlight: Option<UPowerKbdBacklight>,
}

impl UPowerSnapshot {
    /// Returns the composite system `DisplayDevice` battery when exposed by UPower.
    #[must_use]
    pub fn display_device(&self) -> Option<&UPowerDevice> {
        self.devices.iter().find(|d| d.is_display_device)
    }

    /// Returns physical system power-supply batteries (`BAT0`, `BAT1`, dock battery, etc.),
    /// excluding the synthetic `DisplayDevice` and peripheral batteries.
    pub fn system_batteries(&self) -> impl Iterator<Item = &UPowerDevice> {
        self.devices.iter().filter(|d| {
            !d.is_display_device && d.power_supply && d.kind == UPowerDeviceKind::Battery
        })
    }

    /// Returns wireless/USB peripheral devices (mice, keyboards, headsets, styluses, phones, etc.).
    pub fn peripherals(&self) -> impl Iterator<Item = &UPowerDevice> {
        self.devices.iter().filter(|d| {
            !d.is_display_device && !d.power_supply && d.kind != UPowerDeviceKind::LinePower
        })
    }
}

pub(super) fn assemble_upower_snapshot(
    root: &HashMap<String, OwnedValue>,
    devices: Vec<UPowerDevice>,
    kbd_backlight: Option<UPowerKbdBacklight>,
) -> UPowerSnapshot {
    UPowerSnapshot {
        daemon_version: dict_str(root, "DaemonVersion").unwrap_or_default(),
        on_battery: dict_bool(root, "OnBattery").unwrap_or(false),
        lid_is_closed: dict_bool(root, "LidIsClosed").unwrap_or(false),
        lid_is_present: dict_bool(root, "LidIsPresent").unwrap_or(false),
        devices,
        kbd_backlight,
    }
}

pub(crate) fn parse_upower_device(
    object_path: &str,
    props: &HashMap<String, OwnedValue>,
    is_display_device: bool,
) -> UPowerDevice {
    let charge_cycles = dict_i32(props, "ChargeCycles")
        .filter(|&c| c > 0)
        .and_then(|c| u32::try_from(c).ok());
    UPowerDevice {
        object_path: object_path.to_owned(),
        native_path: dict_str(props, "NativePath").unwrap_or_default(),
        vendor: dict_str(props, "Vendor").unwrap_or_default(),
        model: dict_str(props, "Model").unwrap_or_default(),
        serial: dict_str(props, "Serial").unwrap_or_default(),
        kind: UPowerDeviceKind::from_u32(dict_u32(props, "Type").unwrap_or(0)),
        state: UPowerDeviceState::from_u32(dict_u32(props, "State").unwrap_or(0)),
        percentage: dict_f64(props, "Percentage").unwrap_or(0.0),
        is_present: dict_bool(props, "IsPresent").unwrap_or(false),
        is_rechargeable: dict_bool(props, "IsRechargeable").unwrap_or(false),
        power_supply: dict_bool(props, "PowerSupply").unwrap_or(false),
        is_display_device,
        online: dict_bool(props, "Online").unwrap_or(false),
        energy_wh: dict_f64(props, "Energy").unwrap_or(0.0),
        energy_full_wh: dict_f64(props, "EnergyFull").unwrap_or(0.0),
        energy_full_design_wh: dict_f64(props, "EnergyFullDesign").unwrap_or(0.0),
        capacity_health_percent: dict_f64(props, "Capacity").unwrap_or(0.0),
        charge_cycles,
        voltage_v: dict_f64(props, "Voltage").unwrap_or(0.0),
        energy_rate_w: dict_f64(props, "EnergyRate").unwrap_or(0.0),
        time_to_empty_secs: dict_i64(props, "TimeToEmpty").unwrap_or(0),
        time_to_full_secs: dict_i64(props, "TimeToFull").unwrap_or(0),
        temperature_c: dict_f64(props, "Temperature").filter(|t| *t > -273.0),
        warning_level: UPowerWarningLevel::from_u32(dict_u32(props, "WarningLevel").unwrap_or(0)),
        battery_level: UPowerBatteryLevel::from_u32(dict_u32(props, "BatteryLevel").unwrap_or(0)),
        charge_threshold_supported: dict_bool(props, "ChargeThresholdSupported").unwrap_or(false),
        charge_threshold_enabled: dict_bool(props, "ChargeThresholdEnabled").unwrap_or(false),
        charge_threshold_settings_supported: UPowerChargeThresholdSettings::from_bits_truncate(
            dict_u32(props, "ChargeThresholdSettingsSupported").unwrap_or(0),
        ),
        charge_start_threshold: dict_u32(props, "ChargeStartThreshold").unwrap_or(0),
        charge_end_threshold: dict_u32(props, "ChargeEndThreshold").unwrap_or(0),
        icon_name: dict_str(props, "IconName").filter(|s| !s.is_empty()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::zvariant::Value;

    #[test]
    fn parses_dual_battery_thresholds_peripheral_levels_and_kbd_backlight() {
        let mut bat0_props: HashMap<String, OwnedValue> = HashMap::new();
        bat0_props.insert(
            "NativePath".into(),
            OwnedValue::try_from(Value::from("BAT0")).unwrap(),
        );
        bat0_props.insert(
            "Type".into(),
            OwnedValue::try_from(Value::from(2u32)).unwrap(),
        );
        bat0_props.insert(
            "State".into(),
            OwnedValue::try_from(Value::from(1u32)).unwrap(),
        );
        bat0_props.insert(
            "Percentage".into(),
            OwnedValue::try_from(Value::from(76.0f64)).unwrap(),
        );
        bat0_props.insert(
            "IsPresent".into(),
            OwnedValue::try_from(Value::from(true)).unwrap(),
        );
        bat0_props.insert(
            "PowerSupply".into(),
            OwnedValue::try_from(Value::from(true)).unwrap(),
        );
        bat0_props.insert(
            "Energy".into(),
            OwnedValue::try_from(Value::from(38.0f64)).unwrap(),
        );
        bat0_props.insert(
            "EnergyFull".into(),
            OwnedValue::try_from(Value::from(50.0f64)).unwrap(),
        );
        bat0_props.insert(
            "EnergyFullDesign".into(),
            OwnedValue::try_from(Value::from(56.0f64)).unwrap(),
        );
        bat0_props.insert(
            "Capacity".into(),
            OwnedValue::try_from(Value::from(89.3f64)).unwrap(),
        );
        bat0_props.insert(
            "ChargeCycles".into(),
            OwnedValue::try_from(Value::from(142i32)).unwrap(),
        );
        bat0_props.insert(
            "Voltage".into(),
            OwnedValue::try_from(Value::from(12.4f64)).unwrap(),
        );
        bat0_props.insert(
            "WarningLevel".into(),
            OwnedValue::try_from(Value::from(1u32)).unwrap(),
        );
        bat0_props.insert(
            "ChargeThresholdSupported".into(),
            OwnedValue::try_from(Value::from(true)).unwrap(),
        );
        bat0_props.insert(
            "ChargeThresholdEnabled".into(),
            OwnedValue::try_from(Value::from(true)).unwrap(),
        );
        bat0_props.insert(
            "ChargeThresholdSettingsSupported".into(),
            OwnedValue::try_from(Value::from(3u32)).unwrap(),
        );
        bat0_props.insert(
            "ChargeStartThreshold".into(),
            OwnedValue::try_from(Value::from(75u32)).unwrap(),
        );
        bat0_props.insert(
            "ChargeEndThreshold".into(),
            OwnedValue::try_from(Value::from(80u32)).unwrap(),
        );

        let bat0 = parse_upower_device(
            "/org/freedesktop/UPower/devices/battery_BAT0",
            &bat0_props,
            false,
        );
        assert_eq!(bat0.kind, UPowerDeviceKind::Battery);
        assert!(bat0.power_supply);
        assert_eq!(bat0.charge_cycles, Some(142));
        assert!(bat0.charge_threshold_supported);
        assert!(bat0.charge_threshold_enabled);
        assert_eq!(
            bat0.charge_threshold_settings_supported,
            UPowerChargeThresholdSettings::START | UPowerChargeThresholdSettings::END
        );
        assert_eq!(bat0.charge_start_threshold, 75);
        assert_eq!(bat0.charge_end_threshold, 80);
        assert_eq!(bat0.warning_level, UPowerWarningLevel::None);

        let mut kb_props: HashMap<String, OwnedValue> = HashMap::new();
        kb_props.insert(
            "Model".into(),
            OwnedValue::try_from(Value::from("Detachable Keyboard")).unwrap(),
        );
        kb_props.insert(
            "Type".into(),
            OwnedValue::try_from(Value::from(6u32)).unwrap(),
        );
        kb_props.insert(
            "State".into(),
            OwnedValue::try_from(Value::from(2u32)).unwrap(),
        );
        kb_props.insert(
            "PowerSupply".into(),
            OwnedValue::try_from(Value::from(false)).unwrap(),
        );
        kb_props.insert(
            "BatteryLevel".into(),
            OwnedValue::try_from(Value::from(6u32)).unwrap(),
        );
        kb_props.insert(
            "ChargeCycles".into(),
            OwnedValue::try_from(Value::from(-1i32)).unwrap(),
        );
        let kb = parse_upower_device(
            "/org/freedesktop/UPower/devices/keyboard_hid",
            &kb_props,
            false,
        );
        assert_eq!(kb.kind, UPowerDeviceKind::Keyboard);
        assert_eq!(kb.battery_level, UPowerBatteryLevel::High);
        assert_eq!(kb.charge_cycles, None);

        let display = UPowerDevice {
            object_path: "/org/freedesktop/UPower/devices/DisplayDevice".into(),
            kind: UPowerDeviceKind::Battery,
            power_supply: true,
            is_display_device: true,
            ..Default::default()
        };

        let kbd = UPowerKbdBacklight {
            brightness: 2,
            max_brightness: 4,
        };
        assert!((kbd.percent() - 50.0).abs() < 0.01);

        let snap = UPowerSnapshot {
            on_battery: false,
            devices: vec![display, bat0, kb],
            kbd_backlight: Some(kbd),
            ..Default::default()
        };
        assert!(snap.display_device().is_some());
        assert_eq!(snap.system_batteries().count(), 1);
        assert_eq!(snap.peripherals().count(), 1);
    }
}

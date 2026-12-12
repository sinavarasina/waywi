//! Domain types and property-map parsers for `systemd-logind` (`org.freedesktop.login1`).

use std::collections::HashMap;

use zbus::zvariant::{OwnedFd, OwnedValue, Value};

use super::super::zvariant_helpers::{dict_bool, dict_str, dict_str_vec, dict_u64, unwrap_value};

/// System power transition action executed via [`super::LogindClient::power`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PowerAction {
    Suspend,
    Hibernate,
    HybridSleep,
    SuspendThenHibernate,
    Reboot,
    RebootToFirmwareSetup,
    SoftReboot,
    PowerOff,
    Halt,
}

impl PowerAction {
    pub(super) const fn method_name(self) -> &'static str {
        match self {
            Self::Suspend => "Suspend",
            Self::Hibernate => "Hibernate",
            Self::HybridSleep => "HybridSleep",
            Self::SuspendThenHibernate => "SuspendThenHibernate",
            Self::Reboot => "Reboot",
            Self::RebootToFirmwareSetup => "RebootToFirmwareSetup",
            Self::SoftReboot => "SoftReboot",
            Self::PowerOff => "PowerOff",
            Self::Halt => "Halt",
        }
    }
}

/// Action kind for [`super::LogindClient::schedule_shutdown`] and [`ScheduledShutdownInfo`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScheduledShutdownAction {
    /// Power off the system (`"poweroff"`).
    PowerOff,
    /// Simulated power off without executing the power transition (`"dry-poweroff"`).
    DryPowerOff,
    /// Reboot the system (`"reboot"`).
    Reboot,
    /// Simulated reboot without executing the power transition (`"dry-reboot"`).
    DryReboot,
    /// Halt the system (`"halt"`).
    Halt,
    /// Simulated halt without executing the power transition (`"dry-halt"`).
    DryHalt,
}

impl ScheduledShutdownAction {
    /// Returns the wire string accepted by `org.freedesktop.login1.Manager.ScheduleShutdown`.
    #[must_use]
    pub const fn as_logind_str(self) -> &'static str {
        match self {
            Self::PowerOff => "poweroff",
            Self::DryPowerOff => "dry-poweroff",
            Self::Reboot => "reboot",
            Self::DryReboot => "dry-reboot",
            Self::Halt => "halt",
            Self::DryHalt => "dry-halt",
        }
    }

    /// Parses a `systemd-logind` scheduled shutdown action string.
    #[must_use]
    pub fn from_logind_str(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("poweroff") {
            Some(Self::PowerOff)
        } else if trimmed.eq_ignore_ascii_case("dry-poweroff") {
            Some(Self::DryPowerOff)
        } else if trimmed.eq_ignore_ascii_case("reboot") {
            Some(Self::Reboot)
        } else if trimmed.eq_ignore_ascii_case("dry-reboot") {
            Some(Self::DryReboot)
        } else if trimmed.eq_ignore_ascii_case("halt") {
            Some(Self::Halt)
        } else if trimmed.eq_ignore_ascii_case("dry-halt") {
            Some(Self::DryHalt)
        } else {
            None
        }
    }

    /// Returns `true` for `"dry-*"` simulation actions that do not execute a real power transition.
    #[must_use]
    pub const fn is_dry_run(self) -> bool {
        matches!(self, Self::DryPowerOff | Self::DryReboot | Self::DryHalt)
    }
}

/// Pending shutdown scheduled via `org.freedesktop.login1.Manager.ScheduleShutdown`.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledShutdownInfo {
    /// Parsed action variant when `raw_action` matches a standard `systemd-logind` shutdown kind.
    pub action: Option<ScheduledShutdownAction>,
    /// Raw shutdown action string reported by `org.freedesktop.login1.Manager.ScheduledShutdown`.
    pub raw_action: String,
    /// Target timestamp in microseconds since the UNIX epoch (`CLOCK_REALTIME`).
    pub scheduled_at_unix_us: u64,
}

/// RAII sleep/idle/shutdown inhibitor guard returned by [`super::LogindClient::inhibit_blocking`].
///
/// Releasing or dropping this value closes the logind file descriptor lock automatically.
#[derive(Debug)]
pub struct LogindInhibitor {
    pub(super) _fd: OwnedFd,
}

/// Availability and authorization status returned by `org.freedesktop.login1.Manager.Can*`
/// queries (`"yes"`, `"challenge"`, `"inhibited"`, `"inhibitor-blocked"`,
/// `"challenge-inhibitor-blocked"`, `"no"`, `"na"`).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PowerActionSupport {
    /// Supported and authorized without interactive authentication (`"yes"`).
    Yes,
    /// Supported, but requires interactive Polkit authentication (`"challenge"`).
    Challenge,
    /// Normally allowed without authentication, currently inhibited; only allowed if inhibitors
    /// are ignored and authorized (`"inhibited"`).
    Inhibited,
    /// Normally allowed without authentication, currently disallowed while an active inhibitor is
    /// held (`"inhibitor-blocked"`).
    InhibitorBlocked,
    /// Normally allowed after authorization, currently disallowed while an active inhibitor is
    /// held (`"challenge-inhibitor-blocked"`).
    ChallengeInhibitorBlocked,
    /// Disallowed by Polkit policy (`"no"`).
    No,
    /// Not supported by the hardware, kernel, boot loader, swap configuration, or login1 daemon
    /// (`"na"`).
    #[default]
    NotAvailable,
}

impl PowerActionSupport {
    /// Parses a `systemd-logind` / `elogind` `Can*` reply string.
    #[must_use]
    pub fn from_logind_str(raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("yes") {
            Self::Yes
        } else if trimmed.eq_ignore_ascii_case("challenge") {
            Self::Challenge
        } else if trimmed.eq_ignore_ascii_case("inhibited") {
            Self::Inhibited
        } else if trimmed.eq_ignore_ascii_case("inhibitor-blocked") {
            Self::InhibitorBlocked
        } else if trimmed.eq_ignore_ascii_case("challenge-inhibitor-blocked") {
            Self::ChallengeInhibitorBlocked
        } else if trimmed.eq_ignore_ascii_case("no") {
            Self::No
        } else {
            Self::NotAvailable
        }
    }

    /// Returns `true` when the caller can currently invoke the action (`Yes`, `Challenge`, or
    /// `Inhibited`).
    #[must_use]
    pub const fn is_supported(self) -> bool {
        matches!(self, Self::Yes | Self::Challenge | Self::Inhibited)
    }

    /// Returns `true` when invoking the action requires interactive Polkit authorization.
    #[must_use]
    pub const fn needs_auth(self) -> bool {
        matches!(
            self,
            Self::Challenge | Self::Inhibited | Self::ChallengeInhibitorBlocked
        )
    }

    /// Returns `true` when an active inhibitor is affecting this action (`Inhibited`,
    /// `InhibitorBlocked`, or `ChallengeInhibitorBlocked`).
    #[must_use]
    pub const fn is_inhibited(self) -> bool {
        matches!(
            self,
            Self::Inhibited | Self::InhibitorBlocked | Self::ChallengeInhibitorBlocked
        )
    }
}

/// Real-time hardware, kernel, boot loader, and Polkit capability summary queried from
/// `org.freedesktop.login1.Manager.Can*`.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct LogindPowerCapabilities {
    pub power_off: PowerActionSupport,
    pub reboot: PowerActionSupport,
    pub reboot_to_firmware_setup: PowerActionSupport,
    pub reboot_to_boot_loader_entry: PowerActionSupport,
    pub reboot_to_boot_loader_menu: PowerActionSupport,
    pub reboot_parameter: PowerActionSupport,
    pub suspend: PowerActionSupport,
    pub hibernate: PowerActionSupport,
    pub hybrid_sleep: PowerActionSupport,
    pub suspend_then_hibernate: PowerActionSupport,
    pub soft_reboot: PowerActionSupport,
    pub halt: PowerActionSupport,
}

/// Snapshot of the active `systemd-logind` session, power capabilities, boot-target settings,
/// and scheduled shutdown state.
///
/// Note on live updates via [`super::super::Dbus::logind`]: `systemd-logind` emits
/// `PropertiesChanged` for `ScheduledShutdown`, `LidClosed`, `BlockInhibited`, and session hints,
/// whereas `Docked`, `OnExternalPower`, `RebootToFirmwareSetup`, `RebootToBootLoaderEntry`,
/// `RebootToBootLoaderMenu`, and `RebootParameter` are marked without `EmitsChangedSignal` in
/// `org.freedesktop.login1(5)`. Call [`super::LogindClient::snapshot_blocking`] to re-read those
/// properties on demand after external changes.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LogindSnapshot {
    pub session_id: String,
    pub session_path: String,
    pub locked_hint: bool,
    pub idle_hint: bool,
    pub idle_since_monotonic_us: u64,
    pub preparing_for_sleep: bool,
    pub preparing_for_shutdown: bool,
    pub block_inhibited: String,
    /// Whether the machine is connected to a docking station (`org.freedesktop.login1.Manager.Docked`).
    pub docked: bool,
    /// Whether the laptop display lid is physically closed (`org.freedesktop.login1.Manager.LidClosed`).
    pub lid_closed: bool,
    /// Whether the machine is running on external AC power (`org.freedesktop.login1.Manager.OnExternalPower`).
    pub on_external_power: bool,
    /// Availability of system power and boot-target transitions reported by `Can*`.
    pub power_capabilities: LogindPowerCapabilities,
    /// Boot loader entry IDs reported by `org.freedesktop.login1.Manager.BootLoaderEntries`
    /// (empty when the boot loader does not implement the UAPI Boot Loader Interface).
    pub boot_loader_entries: Vec<String>,
    /// One-shot boot loader entry currently armed for the next reboot (`None` when unset).
    pub reboot_to_boot_loader_entry: Option<String>,
    /// One-shot boot loader menu timeout in microseconds (`Some(0)` = menu without timeout,
    /// `None` when unset / `u64::MAX`).
    pub reboot_to_boot_loader_menu_timeout_us: Option<u64>,
    /// Whether rebooting into UEFI/BIOS firmware setup is currently armed.
    pub reboot_to_firmware_setup: bool,
    /// Kernel/firmware reboot parameter armed via `SetRebootParameter` (`None` when unset).
    pub reboot_parameter: Option<String>,
    /// Currently scheduled shutdown/reboot/halt (`None` when no shutdown is scheduled).
    pub scheduled_shutdown: Option<ScheduledShutdownInfo>,
}

/// Discrete event emitted by [`super::super::Dbus::logind`].
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogindEvent {
    Snapshot(Box<LogindSnapshot>),
    PreparingForSleep(bool),
    PreparingForShutdown(bool),
    LockRequested,
    UnlockRequested,
}

pub(crate) fn assemble_logind_snapshot(
    session_path: String,
    mgr: &HashMap<String, OwnedValue>,
    sess: &HashMap<String, OwnedValue>,
    power_capabilities: LogindPowerCapabilities,
) -> LogindSnapshot {
    LogindSnapshot {
        session_id: dict_str(sess, "Id").unwrap_or_default(),
        session_path,
        locked_hint: dict_bool(sess, "LockedHint").unwrap_or(false),
        idle_hint: dict_bool(sess, "IdleHint").unwrap_or(false),
        idle_since_monotonic_us: dict_u64(sess, "IdleSinceHintMonotonic").unwrap_or(0),
        preparing_for_sleep: dict_bool(mgr, "PreparingForSleep").unwrap_or(false),
        preparing_for_shutdown: dict_bool(mgr, "PreparingForShutdown").unwrap_or(false),
        block_inhibited: dict_str(mgr, "BlockInhibited").unwrap_or_default(),
        docked: dict_bool(mgr, "Docked").unwrap_or(false),
        lid_closed: dict_bool(mgr, "LidClosed").unwrap_or(false),
        on_external_power: dict_bool(mgr, "OnExternalPower").unwrap_or(false),
        power_capabilities,
        boot_loader_entries: dict_str_vec(mgr, "BootLoaderEntries"),
        reboot_to_boot_loader_entry: non_empty_str(mgr, "RebootToBootLoaderEntry"),
        reboot_to_boot_loader_menu_timeout_us: dict_u64(mgr, "RebootToBootLoaderMenu")
            .filter(|&v| v != u64::MAX),
        reboot_to_firmware_setup: dict_bool(mgr, "RebootToFirmwareSetup").unwrap_or(false),
        reboot_parameter: non_empty_str(mgr, "RebootParameter"),
        scheduled_shutdown: parse_scheduled_shutdown(mgr),
    }
}

fn non_empty_str(props: &HashMap<String, OwnedValue>, key: &str) -> Option<String> {
    dict_str(props, key).filter(|s| !s.is_empty())
}

fn parse_scheduled_shutdown(props: &HashMap<String, OwnedValue>) -> Option<ScheduledShutdownInfo> {
    let Value::Structure(structure) = props.get("ScheduledShutdown").map(|v| unwrap_value(v))?
    else {
        return None;
    };
    let fields = structure.fields();
    if fields.len() < 2 {
        return None;
    }
    let Value::Str(kind) = unwrap_value(&fields[0]) else {
        return None;
    };
    let raw_action = kind.trim();
    if raw_action.is_empty() {
        return None;
    }
    let scheduled_at_unix_us = match unwrap_value(&fields[1]) {
        Value::U64(v) => *v,
        Value::U32(v) => u64::from(*v),
        Value::I64(v) if *v >= 0 => *v as u64,
        _ => return None,
    };
    Some(ScheduledShutdownInfo {
        action: ScheduledShutdownAction::from_logind_str(raw_action),
        raw_action: raw_action.to_owned(),
        scheduled_at_unix_us,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::zvariant::Structure;

    #[test]
    fn assembles_logind_snapshot_with_boot_and_scheduled_shutdown_fields() {
        let mut mgr = HashMap::new();
        mgr.insert(
            "PreparingForSleep".into(),
            OwnedValue::try_from(Value::from(true)).unwrap(),
        );
        mgr.insert(
            "BlockInhibited".into(),
            OwnedValue::try_from(Value::from("sleep:idle")).unwrap(),
        );
        mgr.insert(
            "Docked".into(),
            OwnedValue::try_from(Value::from(true)).unwrap(),
        );
        mgr.insert(
            "LidClosed".into(),
            OwnedValue::try_from(Value::from(true)).unwrap(),
        );
        mgr.insert(
            "OnExternalPower".into(),
            OwnedValue::try_from(Value::from(true)).unwrap(),
        );
        mgr.insert(
            "BootLoaderEntries".into(),
            OwnedValue::try_from(Value::from(vec![
                "arch-zen.conf".to_owned(),
                "auto-windows".to_owned(),
            ]))
            .unwrap(),
        );
        mgr.insert(
            "RebootToBootLoaderEntry".into(),
            OwnedValue::try_from(Value::from("auto-windows")).unwrap(),
        );
        mgr.insert(
            "RebootToBootLoaderMenu".into(),
            OwnedValue::try_from(Value::from(5_000_000u64)).unwrap(),
        );
        mgr.insert(
            "RebootToFirmwareSetup".into(),
            OwnedValue::try_from(Value::from(true)).unwrap(),
        );
        mgr.insert(
            "RebootParameter".into(),
            OwnedValue::try_from(Value::from("recovery")).unwrap(),
        );
        let sched_struct: Structure<'_> = ("reboot", 1_765_000_000_000_000u64).into();
        mgr.insert(
            "ScheduledShutdown".into(),
            OwnedValue::try_from(Value::Structure(sched_struct)).unwrap(),
        );

        let mut sess = HashMap::new();
        sess.insert(
            "Id".into(),
            OwnedValue::try_from(Value::from("42")).unwrap(),
        );
        sess.insert(
            "LockedHint".into(),
            OwnedValue::try_from(Value::from(true)).unwrap(),
        );
        sess.insert(
            "IdleHint".into(),
            OwnedValue::try_from(Value::from(false)).unwrap(),
        );

        let caps = LogindPowerCapabilities {
            power_off: PowerActionSupport::Yes,
            reboot: PowerActionSupport::Challenge,
            reboot_to_boot_loader_entry: PowerActionSupport::Yes,
            reboot_to_boot_loader_menu: PowerActionSupport::Challenge,
            reboot_parameter: PowerActionSupport::Inhibited,
            hibernate: PowerActionSupport::NotAvailable,
            ..LogindPowerCapabilities::default()
        };
        let snap = assemble_logind_snapshot(
            "/org/freedesktop/login1/session/_342".into(),
            &mgr,
            &sess,
            caps,
        );
        assert_eq!(snap.session_id, "42");
        assert!(snap.locked_hint);
        assert!(snap.preparing_for_sleep);
        assert_eq!(snap.block_inhibited, "sleep:idle");
        assert!(snap.docked);
        assert!(snap.lid_closed);
        assert!(snap.on_external_power);
        assert_eq!(snap.power_capabilities.power_off, PowerActionSupport::Yes);
        assert_eq!(
            snap.power_capabilities.reboot,
            PowerActionSupport::Challenge
        );
        assert_eq!(
            snap.power_capabilities.reboot_to_boot_loader_entry,
            PowerActionSupport::Yes
        );
        assert_eq!(
            snap.power_capabilities.reboot_to_boot_loader_menu,
            PowerActionSupport::Challenge
        );
        assert_eq!(
            snap.power_capabilities.reboot_parameter,
            PowerActionSupport::Inhibited
        );
        assert_eq!(
            snap.power_capabilities.hibernate,
            PowerActionSupport::NotAvailable
        );
        assert_eq!(
            snap.boot_loader_entries,
            vec!["arch-zen.conf".to_owned(), "auto-windows".to_owned()]
        );
        assert_eq!(
            snap.reboot_to_boot_loader_entry.as_deref(),
            Some("auto-windows")
        );
        assert_eq!(snap.reboot_to_boot_loader_menu_timeout_us, Some(5_000_000));
        assert!(snap.reboot_to_firmware_setup);
        assert_eq!(snap.reboot_parameter.as_deref(), Some("recovery"));
        assert_eq!(
            snap.scheduled_shutdown,
            Some(ScheduledShutdownInfo {
                action: Some(ScheduledShutdownAction::Reboot),
                raw_action: "reboot".to_owned(),
                scheduled_at_unix_us: 1_765_000_000_000_000,
            })
        );
    }

    #[test]
    fn unset_boot_sentinels_parse_as_none() {
        let mut mgr = HashMap::new();
        mgr.insert(
            "RebootToBootLoaderEntry".into(),
            OwnedValue::try_from(Value::from("")).unwrap(),
        );
        mgr.insert(
            "RebootToBootLoaderMenu".into(),
            OwnedValue::try_from(Value::from(u64::MAX)).unwrap(),
        );
        mgr.insert(
            "RebootParameter".into(),
            OwnedValue::try_from(Value::from("")).unwrap(),
        );
        let empty_sched: Structure<'_> = ("", u64::MAX).into();
        mgr.insert(
            "ScheduledShutdown".into(),
            OwnedValue::try_from(Value::Structure(empty_sched)).unwrap(),
        );

        let snap = assemble_logind_snapshot(
            "/org/freedesktop/login1/session/auto".into(),
            &mgr,
            &HashMap::new(),
            LogindPowerCapabilities::default(),
        );
        assert!(snap.boot_loader_entries.is_empty());
        assert_eq!(snap.reboot_to_boot_loader_entry, None);
        assert_eq!(snap.reboot_to_boot_loader_menu_timeout_us, None);
        assert!(!snap.reboot_to_firmware_setup);
        assert_eq!(snap.reboot_parameter, None);
        assert_eq!(snap.scheduled_shutdown, None);
    }

    #[test]
    fn zero_boot_loader_menu_timeout_is_preserved_as_some_zero() {
        let mut mgr = HashMap::new();
        mgr.insert(
            "RebootToBootLoaderMenu".into(),
            OwnedValue::try_from(Value::from(0u64)).unwrap(),
        );
        let snap = assemble_logind_snapshot(
            "/org/freedesktop/login1/session/auto".into(),
            &mgr,
            &HashMap::new(),
            LogindPowerCapabilities::default(),
        );
        assert_eq!(snap.reboot_to_boot_loader_menu_timeout_us, Some(0));
    }

    #[test]
    fn parses_all_seven_logind_can_values_and_helpers() {
        assert_eq!(
            PowerActionSupport::from_logind_str("yes"),
            PowerActionSupport::Yes
        );
        assert!(PowerActionSupport::Yes.is_supported());
        assert!(!PowerActionSupport::Yes.needs_auth());
        assert!(!PowerActionSupport::Yes.is_inhibited());

        assert_eq!(
            PowerActionSupport::from_logind_str("challenge"),
            PowerActionSupport::Challenge
        );
        assert!(PowerActionSupport::Challenge.is_supported());
        assert!(PowerActionSupport::Challenge.needs_auth());
        assert!(!PowerActionSupport::Challenge.is_inhibited());

        assert_eq!(
            PowerActionSupport::from_logind_str("inhibited"),
            PowerActionSupport::Inhibited
        );
        assert!(PowerActionSupport::Inhibited.is_supported());
        assert!(PowerActionSupport::Inhibited.needs_auth());
        assert!(PowerActionSupport::Inhibited.is_inhibited());

        assert_eq!(
            PowerActionSupport::from_logind_str("inhibitor-blocked"),
            PowerActionSupport::InhibitorBlocked
        );
        assert!(!PowerActionSupport::InhibitorBlocked.is_supported());
        assert!(!PowerActionSupport::InhibitorBlocked.needs_auth());
        assert!(PowerActionSupport::InhibitorBlocked.is_inhibited());

        assert_eq!(
            PowerActionSupport::from_logind_str("challenge-inhibitor-blocked"),
            PowerActionSupport::ChallengeInhibitorBlocked
        );
        assert!(!PowerActionSupport::ChallengeInhibitorBlocked.is_supported());
        assert!(PowerActionSupport::ChallengeInhibitorBlocked.needs_auth());
        assert!(PowerActionSupport::ChallengeInhibitorBlocked.is_inhibited());

        assert_eq!(
            PowerActionSupport::from_logind_str("no"),
            PowerActionSupport::No
        );
        assert!(!PowerActionSupport::No.is_supported());
        assert!(!PowerActionSupport::No.needs_auth());
        assert!(!PowerActionSupport::No.is_inhibited());

        assert_eq!(
            PowerActionSupport::from_logind_str("na"),
            PowerActionSupport::NotAvailable
        );
        assert_eq!(
            PowerActionSupport::from_logind_str(""),
            PowerActionSupport::NotAvailable
        );
        assert!(!PowerActionSupport::NotAvailable.is_supported());

        assert_eq!(
            PowerAction::RebootToFirmwareSetup.method_name(),
            "RebootToFirmwareSetup"
        );
    }

    #[test]
    fn parses_scheduled_shutdown_action_variants() {
        let cases = [
            ("poweroff", ScheduledShutdownAction::PowerOff, false),
            ("dry-poweroff", ScheduledShutdownAction::DryPowerOff, true),
            ("reboot", ScheduledShutdownAction::Reboot, false),
            ("dry-reboot", ScheduledShutdownAction::DryReboot, true),
            ("halt", ScheduledShutdownAction::Halt, false),
            ("dry-halt", ScheduledShutdownAction::DryHalt, true),
        ];
        for (wire, expected, dry) in cases {
            assert_eq!(
                ScheduledShutdownAction::from_logind_str(wire),
                Some(expected)
            );
            assert_eq!(expected.as_logind_str(), wire);
            assert_eq!(expected.is_dry_run(), dry);
        }
        assert_eq!(ScheduledShutdownAction::from_logind_str("unknown"), None);
    }
}

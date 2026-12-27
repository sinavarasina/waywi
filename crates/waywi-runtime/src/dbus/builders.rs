//! Declarative D-Bus subscription constructors (`impl Dbus`).

use std::any::TypeId;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use waywi_dbus::{
    AccountsSnapshot, BluetoothAgentEvent, BluetoothSnapshot, ColordSnapshot, CupsEvent,
    DbusActionResult, DbusBus, DbusNameOwnerEvent, DbusPropertiesEvent, DbusSignalEvent,
    DbusSignalFilter, FprintEnrollEvent, FprintEnrollOptions, FprintEvent, FprintFinger,
    FprintVerifyOptions, FwupdSnapshot, GameModeSnapshot, GeoClueSnapshot, HostnameSnapshot,
    IwdAgentEvent, IwdSnapshot, KdeConnectSnapshot, LocaleSnapshot, LogindEvent, LowMemoryEvent,
    ModemSnapshot, MprisEvent, NetworkManagerSnapshot, NetworkdSnapshot, NmSecretAgentEvent,
    NotificationCapabilities, NotificationEvent, PolkitAgentEvent, PolkitAgentOptions,
    PolkitAuthoritySnapshot, PortalSettingsSnapshot, PowerProfileSnapshot, ScreenSaverServerEvent,
    ScreenSaverSnapshot, SensorProxySnapshot, SystemdUnitsSnapshot, TimedateSnapshot, TrayEvent,
    UDisksSnapshot, UPowerSnapshot,
};
#[cfg(feature = "global-shortcuts")]
use waywi_dbus::{GlobalShortcutDescriptor, GlobalShortcutEvent};

use crate::arena::FrameSharedFn;
use crate::subscription::{Subscription, SubscriptionKey, SubscriptionSpec};

/// D-Bus subscription constructors.
#[derive(Debug, Clone, Copy, Default)]
pub struct Dbus;

// --- from accounts.rs ---
impl Dbus {
    /// Subscribes to `org.freedesktop.Accounts` user profile changes on the system bus.
    pub fn accounts<M: 'static>(map: impl Fn(AccountsSnapshot) -> M + 'static) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusAccounts {
                map: FrameSharedFn::new(map),
            },
        }
    }
}

// --- from bluetooth.rs ---
impl Dbus {
    /// Subscribes to BlueZ Bluetooth adapter, device, and battery updates.
    pub fn bluetooth<M: 'static>(
        map: impl Fn(BluetoothSnapshot) -> M + 'static,
    ) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusBluetooth {
                map: FrameSharedFn::new(map),
            },
        }
    }

    /// Registers a BlueZ pairing and authorization agent (`org.bluez.Agent1`) on the system D-Bus
    /// and streams incoming pairing/connection requests (`RequestConfirmation`, `AuthorizeService`,
    /// `RequestPasskey`, `RequestPinCode`, etc.).
    pub fn bluetooth_agent<M: 'static>(
        map: impl Fn(BluetoothAgentEvent) -> M + 'static,
    ) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusBluetoothAgent {
                map: FrameSharedFn::new(map),
            },
        }
    }
}

// --- from client.rs ---
impl Dbus {
    /// Subscribes to asynchronous completion and error outcomes ([`DbusActionResult`]) from all
    /// non-blocking [`waywi_dbus::DbusClient`] action lanes.
    pub fn action_results<M: 'static>(
        map: impl Fn(DbusActionResult) -> M + 'static,
    ) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusActionResults {
                map: FrameSharedFn::new(map),
            },
        }
    }
}

// --- from fprint.rs ---
impl Dbus {
    /// Claims the default `fprintd` device for `username` (pass `""` for the calling user),
    /// starts `VerifyStart("any")`, streams [`FprintEvent`]s zero-polling (including live sensor
    /// hints), and stops/releases the device automatically on drop.
    pub fn fprint_verify<M: 'static>(
        username: impl Into<String>,
        map: impl Fn(FprintEvent) -> M + 'static,
    ) -> Subscription<M> {
        Self::fprint_verify_with(FprintVerifyOptions::new(username), map)
    }

    /// Starts fingerprint verification with explicit [`FprintVerifyOptions`] (device path and
    /// target finger selection).
    pub fn fprint_verify_with<M: 'static>(
        options: FprintVerifyOptions,
        map: impl Fn(FprintEvent) -> M + 'static,
    ) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusFprintVerify(Box::new(
                crate::subscription::spec::DbusFprintVerifySpec {
                    options,
                    map: FrameSharedFn::new(map),
                },
            )),
        }
    }

    /// Claims the default `fprintd` device for `username` (`""` = calling user) and runs
    /// `EnrollStart(finger)`, streaming [`FprintEnrollEvent`]s across stages until completion or
    /// unsubscribe (automatically calling `EnrollStop` + `Release`).
    pub fn fprint_enroll<M: 'static>(
        username: impl Into<String>,
        finger: FprintFinger,
        map: impl Fn(FprintEnrollEvent) -> M + 'static,
    ) -> Subscription<M> {
        Self::fprint_enroll_with(FprintEnrollOptions::new(username, finger), map)
    }

    /// Runs fingerprint enrollment with explicit [`FprintEnrollOptions`].
    pub fn fprint_enroll_with<M: 'static>(
        options: FprintEnrollOptions,
        map: impl Fn(FprintEnrollEvent) -> M + 'static,
    ) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusFprintEnroll(Box::new(
                crate::subscription::spec::DbusFprintEnrollSpec {
                    options,
                    map: FrameSharedFn::new(map),
                },
            )),
        }
    }
}

// --- from gamemode.rs ---
impl Dbus {
    /// Subscribes to `com.feralinteractive.GameMode` active client changes on the session bus.
    pub fn gamemode<M: 'static>(map: impl Fn(GameModeSnapshot) -> M + 'static) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusGameMode {
                map: FrameSharedFn::new(map),
            },
        }
    }
}

// --- from global_shortcuts.rs ---
#[cfg(feature = "global-shortcuts")]
impl Dbus {
    /// Opens an `org.freedesktop.portal.GlobalShortcuts` session, binds `shortcuts`, and streams
    /// compositor shortcut activations cleanly without global X11 grabs.
    pub fn global_shortcuts<M: 'static>(
        app_id: impl Into<String>,
        shortcuts: Vec<GlobalShortcutDescriptor>,
        map: impl Fn(GlobalShortcutEvent) -> M + 'static,
    ) -> Subscription<M> {
        let app_id = app_id.into();
        let key = waywi_dbus::global_shortcuts::hash_global_shortcuts_key(&app_id, &shortcuts);
        Subscription {
            spec: SubscriptionSpec::GlobalShortcuts(Box::new(
                crate::subscription::spec::GlobalShortcutsSpec {
                    key,
                    app_id,
                    shortcuts,
                    map: FrameSharedFn::new(map),
                },
            )),
        }
    }
}

// --- from idle_privacy.rs ---
impl Dbus {
    /// Subscribes to `org.freedesktop.ScreenSaver` activation changes on the session bus.
    pub fn screensaver<M: 'static>(
        map: impl Fn(ScreenSaverSnapshot) -> M + 'static,
    ) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusScreenSaver {
                map: FrameSharedFn::new(map),
            },
        }
    }

    /// Hosts an `org.freedesktop.ScreenSaver` D-Bus service on the session bus (at both
    /// `/org/freedesktop/ScreenSaver` and `/ScreenSaver`), streaming lock requests, activity
    /// notifications, and client inhibit lifecycles.
    pub fn screensaver_server<M: 'static>(
        map: impl Fn(ScreenSaverServerEvent) -> M + 'static,
    ) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusScreenSaverServer {
                map: FrameSharedFn::new(map),
            },
        }
    }

    /// Subscribes to `org.freedesktop.GeoClue2.Manager.InUse` location indicator changes.
    pub fn geoclue<M: 'static>(map: impl Fn(GeoClueSnapshot) -> M + 'static) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusGeoClue {
                map: FrameSharedFn::new(map),
            },
        }
    }
}

// --- from logind.rs ---
impl Dbus {
    /// Subscribes to `systemd-logind` session lock/idle and sleep/shutdown events.
    pub fn logind<M: 'static>(map: impl Fn(LogindEvent) -> M + 'static) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusLogind {
                map: FrameSharedFn::new(map),
            },
        }
    }
}

// --- from modem.rs ---
impl Dbus {
    /// Subscribes to `ModemManager1` cellular modem state updates.
    pub fn modem<M: 'static>(map: impl Fn(ModemSnapshot) -> M + 'static) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusModem {
                map: FrameSharedFn::new(map),
            },
        }
    }
}

// --- from mpris.rs ---
impl Dbus {
    /// Subscribes to session MPRIS media player additions, removals, property updates, and seek events.
    pub fn mpris<M: 'static>(map: impl Fn(MprisEvent) -> M + 'static) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusMpris {
                map: FrameSharedFn::new(map),
            },
        }
    }
}

// --- from network/iwd.rs ---
impl Dbus {
    /// Subscribes to standalone `iwd` (`net.connman.iwd`) adapter, station, visible network,
    /// known network, and SoftAP updates on the system D-Bus.
    pub fn iwd<M: 'static>(map: impl Fn(IwdSnapshot) -> M + 'static) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusIwd {
                map: FrameSharedFn::new(map),
            },
        }
    }

    /// Registers an interactive `net.connman.iwd.Agent` with `net.connman.iwd.AgentManager` to
    /// answer passphrase and 802.1X credential requests via [`waywi_dbus::IwdClient::reply_agent`].
    pub fn iwd_agent<M: 'static>(map: impl Fn(IwdAgentEvent) -> M + 'static) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusIwdAgent {
                map: FrameSharedFn::new(map),
            },
        }
    }
}

// --- from network/networkd.rs ---
impl Dbus {
    /// Subscribes to `systemd-networkd` (`org.freedesktop.network1`) global and per-link state
    /// updates on the system D-Bus.
    pub fn networkd<M: 'static>(map: impl Fn(NetworkdSnapshot) -> M + 'static) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusNetworkd {
                map: FrameSharedFn::new(map),
            },
        }
    }
}

// --- from network/nm.rs ---
impl Dbus {
    /// Subscribes to NetworkManager state, device, and Wi-Fi access-point changes on the system D-Bus.
    pub fn network_manager<M: 'static>(
        map: impl Fn(NetworkManagerSnapshot) -> M + 'static,
    ) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusNetworkManager {
                map: FrameSharedFn::new(map),
            },
        }
    }

    /// Registers an interactive `org.freedesktop.NetworkManager.SecretAgent` on the system bus
    /// (`AgentManager.Register("waywi")`) so the app can fulfill dynamic Wi-Fi / VPN secret
    /// prompts via [`waywi_dbus::NetworkManagerClient::reply_secret_agent`].
    pub fn nm_secret_agent<M: 'static>(
        map: impl Fn(NmSecretAgentEvent) -> M + 'static,
    ) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusNmSecretAgent {
                map: FrameSharedFn::new(map),
            },
        }
    }
}

// --- from notifications.rs ---
impl Dbus {
    /// Registers an `org.freedesktop.Notifications` server on the session D-Bus and streams
    /// incoming desktop notifications.
    pub fn notifications<M: 'static>(
        map: impl Fn(NotificationEvent) -> M + 'static,
    ) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusNotifications {
                capabilities: None,
                map: FrameSharedFn::new(map),
            },
        }
    }

    /// Registers an `org.freedesktop.Notifications` server advertising explicit XDG v1.2
    /// [`NotificationCapabilities`] via `GetCapabilities`.
    pub fn notifications_with_capabilities<M: 'static>(
        capabilities: NotificationCapabilities,
        map: impl Fn(NotificationEvent) -> M + 'static,
    ) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusNotifications {
                capabilities: Some(capabilities),
                map: FrameSharedFn::new(map),
            },
        }
    }
}

// --- from polkit.rs ---
impl Dbus {
    /// Registers an `org.freedesktop.PolicyKit1.AuthenticationAgent` on the system bus for the
    /// current session with default options and streams incoming authentication challenges.
    pub fn polkit_agent<M: 'static>(
        map: impl Fn(PolkitAgentEvent) -> M + 'static,
    ) -> Subscription<M> {
        Self::polkit_agent_with(PolkitAgentOptions::default(), map)
    }

    /// Registers an `org.freedesktop.PolicyKit1.AuthenticationAgent` on the system bus with
    /// explicit [`PolkitAgentOptions`] (such as `fallback: true`, custom locale, object path, or
    /// subject) and streams incoming authentication challenges.
    pub fn polkit_agent_with<M: 'static>(
        options: PolkitAgentOptions,
        map: impl Fn(PolkitAgentEvent) -> M + 'static,
    ) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusPolkitAgent(Box::new(
                crate::subscription::spec::DbusPolkitAgentSpec {
                    options,
                    map: FrameSharedFn::new(map),
                },
            )),
        }
    }

    /// Subscribes to `org.freedesktop.PolicyKit1.Authority` (`Changed` signal and backend
    /// metadata / temporary authorization snapshots for the current session).
    pub fn polkit_authority<M: 'static>(
        map: impl Fn(PolkitAuthoritySnapshot) -> M + 'static,
    ) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusPolkitAuthority {
                map: FrameSharedFn::new(map),
            },
        }
    }
}

// --- from portal/memory_monitor.rs ---
impl Dbus {
    /// Subscribes to low-memory pressure warnings (`LowMemoryWarning(level: u8)`).
    ///
    /// Probes `org.freedesktop.portal.MemoryMonitor` on the session bus first (sandbox-safe) and
    /// falls back automatically to `org.freedesktop.LowMemoryMonitor` on the system bus when no
    /// portal memory monitor is exported. Pair with [`EffectCtx::trim_memory`](crate::EffectCtx::trim_memory)
    /// to reclaim idle caches under system memory pressure.
    pub fn memory_monitor<M: 'static>(
        map: impl Fn(LowMemoryEvent) -> M + 'static,
    ) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusMemoryMonitor {
                map: FrameSharedFn::new(map),
            },
        }
    }
}

// --- from portal/settings.rs ---
impl Dbus {
    /// Subscribes to `org.freedesktop.portal.Settings` (`org.freedesktop.appearance`) changes on
    /// the session bus, emitting an initial snapshot followed by zero-polling signal updates.
    pub fn portal_settings<M: 'static>(
        map: impl Fn(PortalSettingsSnapshot) -> M + 'static,
    ) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusPortalSettings {
                map: FrameSharedFn::new(map),
            },
        }
    }
}

// --- from power_profiles.rs ---
impl Dbus {
    /// Subscribes to system power profile changes on the system D-Bus.
    pub fn power_profiles<M: 'static>(
        map: impl Fn(PowerProfileSnapshot) -> M + 'static,
    ) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusPowerProfiles {
                map: FrameSharedFn::new(map),
            },
        }
    }
}

// --- from sensors.rs ---
impl Dbus {
    /// Subscribes to `net.hadess.SensorProxy` accelerometer, ambient light, and proximity
    /// changes on the system bus. Claims available sensors while active and releases them
    /// cleanly when unsubscribed.
    pub fn sensors<M: 'static>(
        map: impl Fn(SensorProxySnapshot) -> M + 'static,
    ) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusSensors {
                map: FrameSharedFn::new(map),
            },
        }
    }
}

// --- from services.rs ---
impl Dbus {
    /// Subscribes to CUPS printing signals (`org.cups.cupsd.Notifier`) on the system bus.
    pub fn cups<M: 'static>(map: impl Fn(CupsEvent) -> M + 'static) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusCups {
                map: FrameSharedFn::new(map),
            },
        }
    }

    /// Subscribes to KDE Connect device & battery updates (`org.kde.kdeconnect`) on the session bus.
    pub fn kdeconnect<M: 'static>(
        map: impl Fn(KdeConnectSnapshot) -> M + 'static,
    ) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusKdeConnect {
                map: FrameSharedFn::new(map),
            },
        }
    }

    /// Subscribes to `org.freedesktop.ColorManager` device/profile updates on the system bus.
    pub fn colord<M: 'static>(map: impl Fn(ColordSnapshot) -> M + 'static) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusColord {
                map: FrameSharedFn::new(map),
            },
        }
    }
}

// --- from systemd.rs ---
impl Dbus {
    /// Subscribes to systemd unit changes on `bus` (`DbusBus::Session` for user units,
    /// `DbusBus::System` for system units) via `Manager.Subscribe()` and unit/job signals.
    pub fn systemd_units<M: 'static>(
        bus: DbusBus,
        map: impl Fn(SystemdUnitsSnapshot) -> M + 'static,
    ) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusSystemdUnits {
                bus,
                map: FrameSharedFn::new(map),
            },
        }
    }

    /// Subscribes to `org.freedesktop.timedate1` timezone and NTP changes on the system bus.
    pub fn timedate<M: 'static>(map: impl Fn(TimedateSnapshot) -> M + 'static) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusTimedate {
                map: FrameSharedFn::new(map),
            },
        }
    }

    /// Subscribes to `org.freedesktop.hostname1` hostname and hardware metadata changes on the
    /// system bus.
    pub fn hostname<M: 'static>(map: impl Fn(HostnameSnapshot) -> M + 'static) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusHostname {
                map: FrameSharedFn::new(map),
            },
        }
    }

    /// Subscribes to `org.freedesktop.locale1` locale and keyboard mapping changes on the system
    /// bus.
    pub fn locale<M: 'static>(map: impl Fn(LocaleSnapshot) -> M + 'static) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusLocale {
                map: FrameSharedFn::new(map),
            },
        }
    }
}

// --- from tray.rs ---
impl Dbus {
    /// Registers a `StatusNotifierWatcher` (or attaches as a `StatusNotifierHost` if one is
    /// already active) on the session bus and streams typed tray item updates.
    pub fn tray<M: 'static>(map: impl Fn(TrayEvent) -> M + 'static) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusTray {
                map: FrameSharedFn::new(map),
            },
        }
    }
}

// --- from types.rs ---
impl Dbus {
    /// Subscribes to a D-Bus signal on the session or system bus.
    pub fn subscribe_signal<M: 'static>(
        bus: DbusBus,
        interface: impl Into<String>,
        member: impl Into<String>,
        path: Option<String>,
        map: impl Fn(DbusSignalEvent) -> M + 'static,
    ) -> Subscription<M> {
        let mut filter = DbusSignalFilter::new(bus)
            .interface(interface)
            .member(member);
        if let Some(p) = path {
            filter = filter.path(p);
        }
        Self::subscribe_signal_filtered(filter, map)
    }

    /// Subscribes to D-Bus signals matching a server-side [`DbusSignalFilter`].
    pub fn subscribe_signal_filtered<M: 'static>(
        filter: DbusSignalFilter,
        map: impl Fn(DbusSignalEvent) -> M + 'static,
    ) -> Subscription<M> {
        let mut hasher = DefaultHasher::new();
        TypeId::of::<DbusSignalFilter>().hash(&mut hasher);
        filter.hash(&mut hasher);
        let key = SubscriptionKey(hasher.finish());
        Subscription {
            spec: SubscriptionSpec::DbusSignal(Box::new(
                crate::subscription::spec::DbusSignalSpec {
                    key,
                    filter,
                    map: FrameSharedFn::new(map),
                },
            )),
        }
    }

    /// Watches a well-known D-Bus service name via `org.freedesktop.DBus.NameOwnerChanged`.
    ///
    /// Emits an initial [`DbusNameOwnerEvent`] reflecting the current owner (or `new_owner: None`
    /// if absent), followed by server-filtered owner transitions.
    pub fn watch_name<M: 'static>(
        bus: DbusBus,
        well_known_name: impl Into<String>,
        map: impl Fn(DbusNameOwnerEvent) -> M + 'static,
    ) -> Subscription<M> {
        let name = well_known_name.into();
        let mut hasher = DefaultHasher::new();
        TypeId::of::<DbusNameOwnerEvent>().hash(&mut hasher);
        bus.hash(&mut hasher);
        name.hash(&mut hasher);
        let key = SubscriptionKey(hasher.finish());
        Subscription {
            spec: SubscriptionSpec::DbusWatchName(Box::new(
                crate::subscription::spec::DbusWatchNameSpec {
                    key,
                    bus,
                    name,
                    map: FrameSharedFn::new(map),
                },
            )),
        }
    }

    /// Watches `org.freedesktop.DBus.Properties.PropertiesChanged` for `(destination, path, interface)`.
    ///
    /// Emits an initial snapshot fetched via `Properties.GetAll` when the target is active,
    /// followed by coalesced property change deltas.
    pub fn watch_properties<M: 'static>(
        bus: DbusBus,
        destination: impl Into<String>,
        path: impl Into<String>,
        interface: impl Into<String>,
        map: impl Fn(DbusPropertiesEvent) -> M + 'static,
    ) -> Subscription<M> {
        let destination = destination.into();
        let path = path.into();
        let interface = interface.into();
        let mut hasher = DefaultHasher::new();
        TypeId::of::<DbusPropertiesEvent>().hash(&mut hasher);
        bus.hash(&mut hasher);
        destination.hash(&mut hasher);
        path.hash(&mut hasher);
        interface.hash(&mut hasher);
        let key = SubscriptionKey(hasher.finish());
        Subscription {
            spec: SubscriptionSpec::DbusWatchProperties(Box::new(
                crate::subscription::spec::DbusWatchPropertiesSpec {
                    key,
                    bus,
                    destination,
                    path,
                    interface,
                    map: FrameSharedFn::new(map),
                },
            )),
        }
    }
}

// --- from udisks.rs ---
impl Dbus {
    /// Subscribes to `org.freedesktop.UDisks2` hotplug, mount/unmount, and encryption state
    /// changes.
    pub fn udisks<M: 'static>(map: impl Fn(UDisksSnapshot) -> M + 'static) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusUDisks {
                map: FrameSharedFn::new(map),
            },
        }
    }
}

// --- from updates.rs ---
impl Dbus {
    /// Subscribes to `org.freedesktop.fwupd` device and firmware update changes on the system bus.
    pub fn fwupd<M: 'static>(map: impl Fn(FwupdSnapshot) -> M + 'static) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusFwupd {
                map: FrameSharedFn::new(map),
            },
        }
    }
}

// --- from upower.rs ---
impl Dbus {
    /// Subscribes to UPower battery, dual-battery, peripheral, AC, lid, and keyboard-backlight
    /// state changes.
    pub fn upower<M: 'static>(map: impl Fn(UPowerSnapshot) -> M + 'static) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusUPower {
                map: FrameSharedFn::new(map),
            },
        }
    }
}

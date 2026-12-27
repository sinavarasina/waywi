//! D-Bus integration: client/signal workers, desktop service modules, and [`Dbus`] subscription
//! builders.

mod builders;

pub use builders::Dbus;
#[cfg(feature = "global-shortcuts")]
pub use waywi_dbus::global_shortcuts;
pub use waywi_dbus::{
    accounts, bluetooth, client, file_manager, fprint, gamemode, geoclue, idle_privacy, logind,
    modem, mpris, network, notifications, polkit, portal, power_profiles, screensaver_server,
    secrets, sensors, services, systemd, tray, types, udisks, updates, upower, worker,
};

pub use waywi_dbus::{
    AccountType, AccountsClient, AccountsSnapshot, ApplicationClient, AvahiClient,
    AvahiServiceEntry, AvahiSnapshot, BluetoothAdapter, BluetoothAgentEvent, BluetoothAgentReply,
    BluetoothAgentRequest, BluetoothAgentWorker, BluetoothClient, BluetoothDevice,
    BluetoothSnapshot, BluetoothTransportFilter, ColordClient, ColordDevice, ColordProfile,
    ColordSnapshot, CupsEvent, CupsWorker, DbusActionLane, DbusActionReply, DbusActionResult,
    DbusActionResultWorker, DbusBus, DbusClient, DbusNameOwnerEvent, DbusNameWatchWorker,
    DbusPropertiesEvent, DbusPropertiesWatchWorker, DbusSharedBus, DbusSignalEvent,
    DbusSignalFilter, DbusSignalWorker, DbusValue, DesktopNotification, DetectedNetworkStack,
    FileManagerClient, FprintClient, FprintDeviceInfo, FprintEnrollEvent, FprintEnrollOptions,
    FprintEnrollResult, FprintEnrollWorker, FprintEvent, FprintFinger, FprintVerifyFinger,
    FprintVerifyOptions, FprintVerifyResult, FprintVerifyWorker, FwupdClient, FwupdDevice,
    FwupdSnapshot, FwupdUpdate, GameModeClient, GameModeSnapshot, GeoClueClient,
    GeoCluePrivacyMonitor, GeoClueSnapshot, HostnameClient, HostnameSnapshot, HotspotOptions,
    IwdAccessPointState, IwdAdapter, IwdAgentEvent, IwdAgentReply, IwdAgentRequest, IwdAgentWorker,
    IwdClient, IwdDevice, IwdDeviceMode, IwdKnownNetwork, IwdNetwork, IwdSecurity, IwdSnapshot,
    IwdStationState, IwdWorker, KdeConnectClient, KdeConnectDevice, KdeConnectSnapshot,
    LightLevelUnit, LocaleClient, LocaleSnapshot, LogindClient, LogindEvent, LogindInhibitor,
    LogindPowerCapabilities, LogindSnapshot, LogindWorker, LowMemoryEvent, LowMemorySeverity,
    LowMemorySource, MemoryMonitorWorker, ModemAccessTech, ModemClient, ModemInfo,
    ModemRegistrationState, ModemSnapshot, ModemState, MprisClient, MprisEvent, MprisLoopStatus,
    MprisPlaybackStatus, MprisSnapshot, MprisWorker, NetworkManagerClient, NetworkManagerSnapshot,
    NetworkManagerWorker, NetworkdAddressState, NetworkdAdminState, NetworkdCarrierState,
    NetworkdClient, NetworkdLink, NetworkdOnlineState, NetworkdOperationalState, NetworkdSnapshot,
    NmAccessPoint, NmActiveConnection, NmConnectivity, NmDeviceInfo, NmDeviceType, NmMetered,
    NmSavedConnection, NmSecretAgentEvent, NmSecretAgentReply, NmSecretAgentRequest,
    NmSecretAgentWorker, NmState, NmVpnState, NmWifiSecurity, NotificationCapabilities,
    NotificationCloseReason, NotificationEvent, NotificationImageData, NotificationServerWorker,
    NotificationUrgency, NotificationsClient, OutgoingNotification, PackageKitClient,
    PackageKitSnapshot, PackageKitUpdate, PolkitActionDescription, PolkitAgentEvent,
    PolkitAgentOptions, PolkitAgentReply, PolkitAgentWorker, PolkitAuthRequest, PolkitAuthResult,
    PolkitAuthorityFeatures, PolkitAuthoritySnapshot, PolkitCheckFlags, PolkitClient,
    PolkitIdentity, PolkitIdentityKind, PolkitImplicitAuthorization, PolkitSubject,
    PolkitTemporaryAuthorization, PortalAccentColor, PortalAccountOptions, PortalBackgroundOptions,
    PortalBackgroundResult, PortalClient, PortalColorScheme, PortalContrast, PortalFileChoice,
    PortalFileChooserOptions, PortalFileChooserResult, PortalFileFilter, PortalInhibitFlags,
    PortalOpenUriOptions, PortalPersistMode, PortalReducedMotion, PortalReply, PortalRestoreToken,
    PortalSaveFilesOptions, PortalScreenCastCapabilities, PortalScreenCastCursorMode,
    PortalScreenCastOptions, PortalScreenCastResult, PortalScreenCastSourceType,
    PortalScreenCastStream, PortalScreenshotOptions, PortalSettingsSnapshot, PortalUserInfo,
    PortalWallpaperOptions, PortalWallpaperTarget, PowerAction, PowerActionSupport,
    PowerProfileHold, PowerProfileKind, PowerProfileSnapshot, PowerProfilesClient,
    PowerProfilesWorker, PrimaryLinkBackend, PrimaryWifiBackend, ScheduledShutdownAction,
    ScheduledShutdownInfo, ScreenSaverClient, ScreenSaverInhibitor, ScreenSaverServerEvent,
    ScreenSaverServerWorker, ScreenSaverSnapshot, SecretItemInfo, SecretsClient, SensorOrientation,
    SensorProxySnapshot, SensorsClient, SensorsWorker, ServiceWatchWorker, SystemdClient,
    SystemdUnitInfo, SystemdUnitsSnapshot, SystemdUnitsWorker, TimedateClient, TimedateSnapshot,
    TrayCategory, TrayClient, TrayEvent, TrayIconPixmap, TrayItemSnapshot, TrayMenuItem,
    TrayMenuLayout, TrayStatus, TrayToolTip, TrayWorker, UDisksBlockDevice, UDisksClient,
    UDisksDrive, UDisksFormatOptions, UDisksMountOptions, UDisksSmartHealth, UDisksSnapshot,
    UPowerBatteryLevel, UPowerChargeThresholdSettings, UPowerClient, UPowerDevice,
    UPowerDeviceKind, UPowerDeviceState, UPowerKbdBacklight, UPowerSnapshot, UPowerWarningLevel,
    UserAccount, WifiConnectOptions, WifiEnterpriseOptions, spawn_accounts_worker,
    spawn_bluetooth_worker, spawn_colord_worker, spawn_fwupd_worker, spawn_gamemode_worker,
    spawn_geoclue_worker, spawn_hostname_worker, spawn_kdeconnect_worker, spawn_locale_worker,
    spawn_modem_worker, spawn_networkd_worker, spawn_polkit_authority_worker,
    spawn_portal_settings_worker, spawn_screensaver_worker, spawn_timedate_worker,
    spawn_udisks_worker, spawn_upower_worker,
};
#[cfg(feature = "global-shortcuts")]
pub use waywi_dbus::{
    BoundGlobalShortcut, GlobalShortcutDescriptor, GlobalShortcutEvent, GlobalShortcutsWorker,
};

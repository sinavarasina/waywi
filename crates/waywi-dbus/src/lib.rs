//! D-Bus integration: shared client and signal workers, desktop service modules, interactive
//! system agents, XDG Portals, and GeoClue2 privacy monitoring.
//!
//! Standalone D-Bus crate with no Wayland, desktop, system-telemetry, or audio dependencies.

pub mod accounts;
pub mod bluetooth;
pub mod client;
pub mod file_manager;
pub mod fprint;
pub mod gamemode;
pub mod geoclue;
#[cfg(feature = "global-shortcuts")]
pub mod global_shortcuts;
pub mod idle_privacy;
pub mod logind;
pub mod modem;
pub mod mpris;
pub mod network;
pub mod notifications;
pub mod polkit;
pub mod portal;
pub mod power_profiles;
pub mod screensaver_server;
pub mod secrets;
pub mod sensors;
pub mod services;
pub mod systemd;
pub mod tray;
pub mod types;
pub mod udisks;
pub mod updates;
pub mod upower;
pub mod worker;
pub(crate) mod zvariant_helpers;

pub use self::accounts::{
    AccountType, AccountsClient, AccountsSnapshot, UserAccount, spawn_accounts_worker,
};
pub use self::bluetooth::{
    BluetoothAdapter, BluetoothAgentEvent, BluetoothAgentReply, BluetoothAgentRequest,
    BluetoothAgentWorker, BluetoothClient, BluetoothDevice, BluetoothSnapshot,
    BluetoothTransportFilter, spawn_bluetooth_worker,
};
pub use self::client::{
    DbusActionLane, DbusActionReply, DbusActionResult, DbusActionResultWorker, DbusClient,
    DbusSharedBus,
};
pub use self::file_manager::{ApplicationClient, FileManagerClient};
pub use self::fprint::{
    FprintClient, FprintDeviceInfo, FprintEnrollEvent, FprintEnrollOptions, FprintEnrollResult,
    FprintEnrollWorker, FprintEvent, FprintFinger, FprintVerifyFinger, FprintVerifyOptions,
    FprintVerifyResult, FprintVerifyWorker,
};
pub use self::gamemode::{GameModeClient, GameModeSnapshot, spawn_gamemode_worker};
pub use self::geoclue::GeoCluePrivacyMonitor;
#[cfg(feature = "global-shortcuts")]
pub use self::global_shortcuts::{
    BoundGlobalShortcut, GlobalShortcutDescriptor, GlobalShortcutEvent, GlobalShortcutsWorker,
};
pub use self::idle_privacy::{
    GeoClueClient, GeoClueSnapshot, ScreenSaverClient, ScreenSaverSnapshot, spawn_geoclue_worker,
    spawn_screensaver_worker,
};
pub use self::logind::{
    LogindClient, LogindEvent, LogindInhibitor, LogindPowerCapabilities, LogindSnapshot,
    LogindWorker, PowerAction, PowerActionSupport, ScheduledShutdownAction, ScheduledShutdownInfo,
};
pub use self::modem::{
    ModemAccessTech, ModemClient, ModemInfo, ModemRegistrationState, ModemSnapshot, ModemState,
    spawn_modem_worker,
};
pub use self::mpris::{
    MprisClient, MprisEvent, MprisLoopStatus, MprisPlaybackStatus, MprisSnapshot, MprisWorker,
};
pub use self::network::{
    DetectedNetworkStack, HotspotOptions, IwdAccessPointState, IwdAdapter, IwdAgentEvent,
    IwdAgentReply, IwdAgentRequest, IwdAgentWorker, IwdClient, IwdDevice, IwdDeviceMode,
    IwdKnownNetwork, IwdNetwork, IwdSecurity, IwdSnapshot, IwdStationState, IwdWorker,
    NetworkManagerClient, NetworkManagerSnapshot, NetworkManagerWorker, NetworkdAddressState,
    NetworkdAdminState, NetworkdCarrierState, NetworkdClient, NetworkdLink, NetworkdOnlineState,
    NetworkdOperationalState, NetworkdSnapshot, NmAccessPoint, NmActiveConnection, NmConnectivity,
    NmDeviceInfo, NmDeviceType, NmMetered, NmSavedConnection, NmSecretAgentEvent,
    NmSecretAgentReply, NmSecretAgentRequest, NmSecretAgentWorker, NmState, NmVpnState,
    NmWifiSecurity, PrimaryLinkBackend, PrimaryWifiBackend, WifiConnectOptions,
    WifiEnterpriseOptions, spawn_networkd_worker,
};
pub use self::notifications::{
    DesktopNotification, NotificationCapabilities, NotificationCloseReason, NotificationEvent,
    NotificationImageData, NotificationServerWorker, NotificationUrgency, NotificationsClient,
    OutgoingNotification,
};
pub use self::polkit::{
    PolkitActionDescription, PolkitAgentEvent, PolkitAgentOptions, PolkitAgentReply,
    PolkitAgentWorker, PolkitAuthRequest, PolkitAuthResult, PolkitAuthorityFeatures,
    PolkitAuthoritySnapshot, PolkitCheckFlags, PolkitClient, PolkitIdentity, PolkitIdentityKind,
    PolkitImplicitAuthorization, PolkitSubject, PolkitTemporaryAuthorization,
    spawn_polkit_authority_worker,
};
pub use self::portal::{
    LowMemoryEvent, LowMemorySeverity, LowMemorySource, MemoryMonitorWorker, PortalAccentColor,
    PortalAccountOptions, PortalBackgroundOptions, PortalBackgroundResult, PortalClient,
    PortalColorScheme, PortalContrast, PortalFileChoice, PortalFileChooserOptions,
    PortalFileChooserResult, PortalFileFilter, PortalInhibitFlags, PortalOpenUriOptions,
    PortalPersistMode, PortalReducedMotion, PortalReply, PortalRestoreToken,
    PortalSaveFilesOptions, PortalScreenCastCapabilities, PortalScreenCastCursorMode,
    PortalScreenCastOptions, PortalScreenCastResult, PortalScreenCastSourceType,
    PortalScreenCastStream, PortalScreenshotOptions, PortalSettingsSnapshot, PortalUserInfo,
    PortalWallpaperOptions, PortalWallpaperTarget, spawn_portal_settings_worker,
};
pub use self::power_profiles::{
    PowerProfileHold, PowerProfileKind, PowerProfileSnapshot, PowerProfilesClient,
    PowerProfilesWorker,
};
pub use self::screensaver_server::{
    ScreenSaverInhibitor, ScreenSaverServerEvent, ScreenSaverServerWorker,
};
pub use self::secrets::{SecretItemInfo, SecretsClient};
pub use self::sensors::{
    LightLevelUnit, SensorOrientation, SensorProxySnapshot, SensorsClient, SensorsWorker,
};
pub use self::services::{
    AvahiClient, AvahiServiceEntry, AvahiSnapshot, ColordClient, ColordDevice, ColordProfile,
    ColordSnapshot, CupsEvent, CupsWorker, KdeConnectClient, KdeConnectDevice, KdeConnectSnapshot,
    spawn_colord_worker, spawn_kdeconnect_worker,
};
pub use self::systemd::{
    HostnameClient, HostnameSnapshot, LocaleClient, LocaleSnapshot, SystemdClient, SystemdUnitInfo,
    SystemdUnitsSnapshot, SystemdUnitsWorker, TimedateClient, TimedateSnapshot,
    spawn_hostname_worker, spawn_locale_worker, spawn_timedate_worker,
};
pub use self::tray::{
    TrayCategory, TrayClient, TrayEvent, TrayIconPixmap, TrayItemSnapshot, TrayMenuItem,
    TrayMenuLayout, TrayStatus, TrayToolTip, TrayWorker,
};
pub use self::types::{
    DbusBus, DbusNameOwnerEvent, DbusPropertiesEvent, DbusSignalEvent, DbusSignalFilter, DbusValue,
};
pub use self::udisks::{
    UDisksBlockDevice, UDisksClient, UDisksDrive, UDisksFormatOptions, UDisksMountOptions,
    UDisksSmartHealth, UDisksSnapshot, spawn_udisks_worker,
};
pub use self::updates::{
    FwupdClient, FwupdDevice, FwupdSnapshot, FwupdUpdate, PackageKitClient, PackageKitSnapshot,
    PackageKitUpdate, spawn_fwupd_worker,
};
pub use self::upower::{
    UPowerBatteryLevel, UPowerChargeThresholdSettings, UPowerClient, UPowerDevice,
    UPowerDeviceKind, UPowerDeviceState, UPowerKbdBacklight, UPowerSnapshot, UPowerWarningLevel,
    spawn_upower_worker,
};
pub use self::worker::{
    DbusNameWatchWorker, DbusPropertiesWatchWorker, DbusSignalWorker, ServiceWatchWorker,
};

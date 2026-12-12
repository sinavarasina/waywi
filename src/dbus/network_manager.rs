//! System NetworkManager inspection, Wi-Fi management, and connection control (`org.freedesktop.NetworkManager`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

use crate::arena::FrameSharedFn;
use crate::error::{Result, WaywiError};
use crate::subscription::{Subscription, SubscriptionSpec};

use super::client::{
    DBUS_SLOW_TIMEOUT, DbusActionLane, DbusActionReply, DbusClient, DbusSharedBus, LaneActionSpec,
    connect_shared_bus, validate_object_path,
};
use super::types::{Dbus, DbusBus};
use super::worker::{AsyncReplySlot, AsyncStopSignal, DbusWorkerHandle};
use super::zvariant_helpers::{
    dict_bool, dict_bytes, dict_object_path, dict_str, dict_str_vec, dict_u8, dict_u32, get_all,
    unwrap_value,
};

const NM_DEST: &str = "org.freedesktop.NetworkManager";
const NM_PATH: &str = "/org/freedesktop/NetworkManager";
const NM_SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";
const NM_AGENT_MGR_PATH: &str = "/org/freedesktop/NetworkManager/AgentManager";
const NM_SECRET_AGENT_PATH: &str = "/org/freedesktop/NetworkManager/SecretAgent";
const NM_IFACE: &str = "org.freedesktop.NetworkManager";
const NM_SETTINGS_IFACE: &str = "org.freedesktop.NetworkManager.Settings";
const NM_SETTINGS_CONN_IFACE: &str = "org.freedesktop.NetworkManager.Settings.Connection";
const NM_AGENT_MGR_IFACE: &str = "org.freedesktop.NetworkManager.AgentManager";
const NM_DEVICE_IFACE: &str = "org.freedesktop.NetworkManager.Device";
const NM_WIRELESS_IFACE: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const NM_AP_IFACE: &str = "org.freedesktop.NetworkManager.AccessPoint";
const NM_ACTIVE_IFACE: &str = "org.freedesktop.NetworkManager.Connection.Active";
const NM_VPN_IFACE: &str = "org.freedesktop.NetworkManager.VPN.Connection";
const NM_IP4_IFACE: &str = "org.freedesktop.NetworkManager.IP4Config";

/// Minimum interval between expensive Wi-Fi AP / Settings refreshes on `PropertiesChanged` bursts.
const NM_WIFI_REFRESH_COOLDOWN: Duration = Duration::from_secs(2);

/// Global NetworkManager connection state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum NmState {
    #[default]
    Unknown = 0,
    Asleep = 10,
    Disconnected = 20,
    Disconnecting = 30,
    Connecting = 40,
    ConnectedLocal = 50,
    ConnectedSite = 60,
    ConnectedGlobal = 70,
}

impl NmState {
    /// Decodes NetworkManager numeric `NM_STATE_*` enum values.
    #[must_use]
    pub fn from_u32(val: u32) -> Self {
        match val {
            10 => Self::Asleep,
            20 => Self::Disconnected,
            30 => Self::Disconnecting,
            40 => Self::Connecting,
            50 => Self::ConnectedLocal,
            60 => Self::ConnectedSite,
            70 => Self::ConnectedGlobal,
            _ => Self::Unknown,
        }
    }
}

/// NetworkManager captive-portal / internet connectivity state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum NmConnectivity {
    #[default]
    Unknown = 0,
    None = 1,
    Portal = 2,
    Limited = 3,
    Full = 4,
}

impl NmConnectivity {
    /// Decodes NetworkManager numeric `NM_CONNECTIVITY_*` enum values.
    #[must_use]
    pub fn from_u32(val: u32) -> Self {
        match val {
            1 => Self::None,
            2 => Self::Portal,
            3 => Self::Limited,
            4 => Self::Full,
            _ => Self::Unknown,
        }
    }
}

/// NetworkManager device kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum NmDeviceType {
    #[default]
    Unknown,
    Ethernet,
    Wifi,
    Modem,
    Bluetooth,
    Bridge,
    Tun,
    WireGuard,
    Other(u32),
}

impl NmDeviceType {
    /// Decodes NetworkManager numeric `NM_DEVICE_TYPE_*` constants.
    #[must_use]
    pub fn from_u32(val: u32) -> Self {
        match val {
            0 => Self::Unknown,
            1 => Self::Ethernet,
            2 => Self::Wifi,
            5 => Self::Bluetooth,
            8 => Self::Modem,
            13 => Self::Bridge,
            16 => Self::Tun,
            29 => Self::WireGuard,
            other => Self::Other(other),
        }
    }
}

/// Wi-Fi access point security classification decoded from `Flags`, `WpaFlags`, and `RsnFlags`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum NmWifiSecurity {
    #[default]
    Open,
    Wep,
    WpaPsk,
    WpaEap,
    Wpa3Sae,
    Owe,
}

/// NetworkManager VPN connection state (`NMVpnConnectionState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum NmVpnState {
    #[default]
    Unknown = 0,
    Prepare = 1,
    NeedAuth = 2,
    Connect = 3,
    IpConfigGet = 4,
    Activated = 5,
    Failed = 6,
    Disconnected = 7,
}

impl NmVpnState {
    #[must_use]
    pub fn from_u32(val: u32) -> Self {
        match val {
            1 => Self::Prepare,
            2 => Self::NeedAuth,
            3 => Self::Connect,
            4 => Self::IpConfigGet,
            5 => Self::Activated,
            6 => Self::Failed,
            7 => Self::Disconnected,
            _ => Self::Unknown,
        }
    }
}

/// WPA-Enterprise (`802-1x`) authentication parameters for [`WifiConnectOptions::enterprise`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WifiEnterpriseOptions {
    /// EAP method (e.g. `"peap"`, `"ttls"`, `"tls"`, `"pwd"`).
    pub eap: String,
    pub identity: String,
    pub password: Option<String>,
    pub anonymous_identity: Option<String>,
    /// Phase-2 inner authentication (e.g. `"mschapv2"`, `"pap"`, `"gtc"`).
    pub phase2_auth: Option<String>,
    /// Optional CA certificate file path (encoded as `file://...` byte array per NM spec).
    pub ca_cert_path: Option<String>,
    pub domain_suffix_match: Option<String>,
    pub client_cert_path: Option<String>,
    pub private_key_path: Option<String>,
    pub private_key_password: Option<String>,
}

impl WifiEnterpriseOptions {
    #[must_use]
    pub fn new(eap: impl Into<String>, identity: impl Into<String>) -> Self {
        Self {
            eap: eap.into(),
            identity: identity.into(),
            ..Self::default()
        }
    }

    #[must_use]
    pub fn password(mut self, password: impl Into<String>) -> Self {
        self.password = Some(password.into());
        self
    }

    #[must_use]
    pub fn anonymous_identity(mut self, anon: impl Into<String>) -> Self {
        self.anonymous_identity = Some(anon.into());
        self
    }

    #[must_use]
    pub fn phase2_auth(mut self, phase2: impl Into<String>) -> Self {
        self.phase2_auth = Some(phase2.into());
        self
    }

    #[must_use]
    pub fn ca_cert_path(mut self, path: impl Into<String>) -> Self {
        self.ca_cert_path = Some(path.into());
        self
    }

    #[must_use]
    pub fn domain_suffix_match(mut self, domain: impl Into<String>) -> Self {
        self.domain_suffix_match = Some(domain.into());
        self
    }

    #[must_use]
    pub fn client_cert_path(mut self, path: impl Into<String>) -> Self {
        self.client_cert_path = Some(path.into());
        self
    }

    #[must_use]
    pub fn private_key_path(mut self, path: impl Into<String>) -> Self {
        self.private_key_path = Some(path.into());
        self
    }

    #[must_use]
    pub fn private_key_password(mut self, password: impl Into<String>) -> Self {
        self.private_key_password = Some(password.into());
        self
    }
}

/// Options for [`NetworkManagerClient::start_hotspot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotspotOptions {
    pub ssid: String,
    pub password: Option<String>,
    /// Frequency band (`"bg"` for 2.4 GHz or `"a"` for 5 GHz).
    pub band: Option<String>,
    pub channel: Option<u32>,
    pub device_path: Option<String>,
}

impl HotspotOptions {
    #[must_use]
    pub fn new(ssid: impl Into<String>) -> Self {
        Self {
            ssid: ssid.into(),
            password: None,
            band: Some("bg".to_owned()),
            channel: None,
            device_path: None,
        }
    }

    #[must_use]
    pub fn password(mut self, password: impl Into<String>) -> Self {
        self.password = Some(password.into());
        self
    }

    #[must_use]
    pub fn band(mut self, band: impl Into<String>) -> Self {
        self.band = Some(band.into());
        self
    }

    #[must_use]
    pub fn channel(mut self, channel: u32) -> Self {
        self.channel = Some(channel);
        self
    }

    #[must_use]
    pub fn device_path(mut self, path: impl Into<String>) -> Self {
        self.device_path = Some(path.into());
        self
    }
}

/// Options for [`NetworkManagerClient::connect_wifi`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WifiConnectOptions {
    pub device_path: Option<String>,
    pub password: Option<String>,
    pub security: Option<NmWifiSecurity>,
    pub hidden: bool,
    pub lock_bssid: bool,
    pub enterprise: Option<WifiEnterpriseOptions>,
}

impl WifiConnectOptions {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Initializes options pre-populated with device and security metadata from a discovered AP.
    #[must_use]
    pub fn for_access_point(ap: &NmAccessPoint) -> Self {
        Self {
            device_path: (!ap.device_path.is_empty()).then(|| ap.device_path.clone()),
            password: None,
            security: Some(ap.security),
            hidden: false,
            lock_bssid: false,
            enterprise: None,
        }
    }

    #[must_use]
    pub fn device_path(mut self, path: impl Into<String>) -> Self {
        self.device_path = Some(path.into());
        self
    }

    #[must_use]
    pub fn password(mut self, password: impl Into<String>) -> Self {
        self.password = Some(password.into());
        self
    }

    #[must_use]
    pub fn security(mut self, security: NmWifiSecurity) -> Self {
        self.security = Some(security);
        self
    }

    #[must_use]
    pub fn hidden(mut self, hidden: bool) -> Self {
        self.hidden = hidden;
        self
    }

    #[must_use]
    pub fn lock_bssid(mut self, lock_bssid: bool) -> Self {
        self.lock_bssid = lock_bssid;
        self
    }

    /// Configures WPA-Enterprise (`802-1x`) settings and sets `security` to [`NmWifiSecurity::WpaEap`].
    #[must_use]
    pub fn enterprise(mut self, enterprise: WifiEnterpriseOptions) -> Self {
        self.security = Some(NmWifiSecurity::WpaEap);
        self.enterprise = Some(enterprise);
        self
    }
}

/// Visible Wi-Fi access point entry reported by NetworkManager.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NmAccessPoint {
    pub ssid: String,
    pub strength: u8,
    pub frequency_mhz: u32,
    pub max_bitrate_kbps: u32,
    pub secured: bool,
    pub security: NmWifiSecurity,
    pub active: bool,
    pub known: bool,
    pub saved_connection_path: Option<String>,
    pub device_path: String,
    pub hw_address: String,
    pub object_path: String,
}

/// Saved NetworkManager connection profile (`org.freedesktop.NetworkManager.Settings.Connection`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NmSavedConnection {
    pub object_path: String,
    pub id: String,
    pub uuid: String,
    pub conn_type: String,
    pub ssid: Option<String>,
    pub autoconnect: bool,
    pub timestamp: u64,
}

/// Summary of a NetworkManager device interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NmDeviceInfo {
    pub object_path: String,
    pub interface: String,
    pub device_type: NmDeviceType,
    pub state: u32,
    pub ip4_address: Option<String>,
    pub active_ssid: Option<String>,
    pub strength: Option<u8>,
    pub bitrate_kbps: Option<u32>,
}

/// Active NetworkManager connection entry.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NmActiveConnection {
    pub object_path: String,
    pub connection_path: Option<String>,
    pub id: String,
    pub uuid: String,
    pub conn_type: String,
    pub state: u32,
    pub devices: Vec<String>,
    pub default_v4: bool,
    pub default_v6: bool,
    pub vpn: bool,
    pub vpn_state: Option<NmVpnState>,
}

/// Snapshot of system NetworkManager connectivity, radios, devices, active connections, and Wi-Fi access points.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NetworkManagerSnapshot {
    pub state: NmState,
    pub connectivity: NmConnectivity,
    pub networking_enabled: bool,
    pub wireless_enabled: bool,
    pub wireless_hardware_enabled: bool,
    pub primary_connection_type: Option<String>,
    pub primary_connection_id: Option<String>,
    pub devices: Vec<NmDeviceInfo>,
    pub active_connections: Vec<NmActiveConnection>,
    pub access_points: Vec<NmAccessPoint>,
    pub saved_connections: Vec<NmSavedConnection>,
}

impl NetworkManagerSnapshot {
    /// Iterates over currently active VPN connections (including WireGuard tunnels).
    pub fn active_vpns(&self) -> impl Iterator<Item = &NmActiveConnection> {
        self.active_connections
            .iter()
            .filter(|c| c.vpn || c.conn_type == "vpn" || c.conn_type == "wireguard")
    }

    /// Iterates over saved VPN / WireGuard connection profiles.
    pub fn saved_vpns(&self) -> impl Iterator<Item = &NmSavedConnection> {
        self.saved_connections
            .iter()
            .filter(|c| c.conn_type == "vpn" || c.conn_type == "wireguard")
    }
}

/// Incoming secret prompt from NetworkManager (`org.freedesktop.NetworkManager.SecretAgent.GetSecrets`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NmSecretAgentRequest {
    pub request_id: u64,
    pub connection_path: String,
    pub connection_id: String,
    pub connection_type: String,
    pub setting_name: String,
    pub hints: Vec<String>,
    pub flags: u32,
}

/// Application reply to a pending [`NmSecretAgentRequest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NmSecretAgentReply {
    /// Supply secret key-value pairs for the requested `setting_name` (e.g. `("psk", "...")`).
    Secrets(HashMap<String, String>),
    /// User cancelled the secret prompt.
    Cancelled,
}

/// Events emitted by [`Dbus::nm_secret_agent`].
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NmSecretAgentEvent {
    Ready,
    GetSecrets(NmSecretAgentRequest),
    CancelGetSecrets {
        connection_path: String,
        setting_name: String,
    },
    Error(String),
}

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
    /// prompts via [`NetworkManagerClient::reply_secret_agent`].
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

/// Zero-cost domain handle for NetworkManager queries and network/Wi-Fi control.
#[derive(Clone, Copy)]
pub struct NetworkManagerClient<'a>(pub(super) &'a DbusClient);

impl NetworkManagerClient<'_> {
    /// Returns the latest cached [`NetworkManagerSnapshot`] from an active
    /// [`Dbus::network_manager`] subscription without issuing any D-Bus calls (0 ms).
    #[must_use]
    pub fn cached_snapshot(&self) -> Option<NetworkManagerSnapshot> {
        self.0
            .cache
            .network_manager
            .read()
            .ok()
            .and_then(|g| g.clone())
    }

    /// Queries the system bus synchronously for a complete [`NetworkManagerSnapshot`].
    pub fn snapshot_blocking(&self) -> Result<NetworkManagerSnapshot> {
        let conn = self.0.async_connection(DbusBus::System)?;
        self.0.block_on_fast("NetworkManager.Snapshot", async move {
            let mut cache = NmWorkerCache::default();
            read_nm_snapshot_cached(&conn, &mut cache, true, true).await
        })
    }

    /// Enables or disables all NetworkManager networking via `org.freedesktop.NetworkManager.Enable`
    /// on the NetworkManager lane.
    pub fn set_networking(&self, enabled: bool) -> Result<()> {
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::NetworkManager,
                DbusBus::System,
                "NetworkManager.Enable",
                NM_PATH,
            ),
            move |conn| async move {
                conn.call_method(
                    Some(NM_DEST),
                    NM_PATH,
                    Some(NM_IFACE),
                    "Enable",
                    &(enabled,),
                )
                .await
                .map_err(|e| WaywiError::DbusError(format!("NetworkManager.Enable failed: {e}")))?;
                Ok(())
            },
        )
    }

    /// Enables or disables Wi-Fi radios via `org.freedesktop.NetworkManager.WirelessEnabled`.
    pub fn set_wireless(&self, enabled: bool) -> Result<()> {
        self.0.set_property_zvariant(
            DbusBus::System,
            NM_DEST,
            NM_PATH,
            NM_IFACE,
            "WirelessEnabled",
            Value::from(enabled),
        )
    }

    /// Triggers an asynchronous Wi-Fi access-point scan on `device_path` (or all wireless devices
    /// when `device_path` is `None`) on the NetworkManager lane.
    pub fn scan_wifi(&self, device_path: Option<&str>) -> Result<()> {
        let explicit_dev = match device_path.filter(|p| !p.trim().is_empty()) {
            Some(p) => Some(validate_object_path(p, "Wi-Fi device path")?),
            None => None,
        };
        let target = explicit_dev.clone().unwrap_or_else(|| NM_PATH.to_owned());
        let dedup = match explicit_dev {
            Some(ref p) => format!("nm:scan-wifi:{p}"),
            None => "nm:scan-wifi".to_owned(),
        };
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::NetworkManager,
                DbusBus::System,
                "Wireless.RequestScan",
                target,
            )
            .with_dedup(dedup),
            move |conn| async move {
                if let Some(dev_path) = explicit_dev {
                    let empty_opts: HashMap<&str, Value<'_>> = HashMap::new();
                    conn.call_method(
                        Some(NM_DEST),
                        dev_path.as_str(),
                        Some(NM_WIRELESS_IFACE),
                        "RequestScan",
                        &(empty_opts,),
                    )
                    .await
                    .map_err(|e| WaywiError::DbusError(format!("RequestScan failed: {e}")))?;
                    return Ok(());
                }

                let root_props = get_all(&conn, NM_DEST, NM_PATH, NM_IFACE).await?;
                let device_paths = dict_str_vec(&root_props, "Devices");
                let mut last_err = None;
                for path in device_paths.into_iter().take(32) {
                    if let Ok(dev_props) = get_all(&conn, NM_DEST, &path, NM_DEVICE_IFACE).await
                        && dict_u32(&dev_props, "DeviceType") == Some(2)
                    {
                        let opts: HashMap<&str, Value<'_>> = HashMap::new();
                        if let Err(e) = conn
                            .call_method(
                                Some(NM_DEST),
                                path.as_str(),
                                Some(NM_WIRELESS_IFACE),
                                "RequestScan",
                                &(opts,),
                            )
                            .await
                        {
                            last_err =
                                Some(WaywiError::DbusError(format!("RequestScan failed: {e}")));
                        }
                    }
                }
                if let Some(err) = last_err {
                    return Err(err);
                }
                Ok(())
            },
        )
    }

    /// Connects to a visible or hidden Wi-Fi network on the NetworkManager lane.
    ///
    /// - When `options.password` is `None` and `!options.hidden`, reuses an existing saved profile
    ///   matching `ssid` via `ActivateConnection` if available.
    /// - Otherwise creates and activates a new connection profile via `AddAndActivateConnection`.
    /// - Emits `DbusActionReply::ObjectPath(active_connection_path)` on [`Dbus::action_results`].
    pub fn connect_wifi(&self, ssid: &str, options: &WifiConnectOptions) -> Result<()> {
        if ssid.is_empty() {
            return Err(WaywiError::DbusError("Wi-Fi SSID cannot be empty".into()));
        }
        let dev_hint = match options.device_path.as_deref().filter(|s| !s.is_empty()) {
            Some(p) => Some(validate_object_path(p, "Wi-Fi device path")?),
            None => None,
        };
        let ssid_owned = ssid.to_owned();
        let target = ssid_owned.clone();
        let pw_owned = options.password.clone();
        let enterprise_owned = options.enterprise.clone();
        let security = options.security.unwrap_or_else(|| {
            if enterprise_owned.is_some() {
                NmWifiSecurity::WpaEap
            } else if pw_owned.as_deref().is_some_and(|p| !p.is_empty()) {
                NmWifiSecurity::WpaPsk
            } else {
                NmWifiSecurity::Open
            }
        });
        let hidden = options.hidden;
        let lock_bssid = options.lock_bssid;
        let dedup = format!("nm:connect:{ssid_owned}");

        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::NetworkManager,
                DbusBus::System,
                "NetworkManager.AddAndActivateConnection",
                target,
            )
            .with_dedup(dedup)
            .with_timeout(DBUS_SLOW_TIMEOUT),
            move |conn| async move {
                let dev_path = match dev_hint {
                    Some(p) => p,
                    None => find_first_wifi_device(&conn).await.ok_or_else(|| {
                        WaywiError::DbusError("no Wi-Fi device managed by NetworkManager".into())
                    })?,
                };
                let specific_ap = if lock_bssid && !hidden {
                    find_best_ap_for_ssid(&conn, &dev_path, &ssid_owned)
                        .await
                        .unwrap_or_else(|| "/".to_owned())
                } else {
                    "/".to_owned()
                };
                let dev_obj = OwnedObjectPath::try_from(dev_path)
                    .map_err(|e| WaywiError::DbusError(e.to_string()))?;
                let ap_obj = OwnedObjectPath::try_from(specific_ap)
                    .map_err(|e| WaywiError::DbusError(e.to_string()))?;

                if pw_owned.is_none()
                    && enterprise_owned.is_none()
                    && !hidden
                    && let Ok(saved) = list_saved_connections(&conn).await
                    && let Some(existing) = saved
                        .iter()
                        .find(|c| c.ssid.as_deref() == Some(ssid_owned.as_str()))
                {
                    let conn_obj = OwnedObjectPath::try_from(existing.object_path.clone())
                        .map_err(|e| WaywiError::DbusError(e.to_string()))?;
                    let reply = conn
                        .call_method(
                            Some(NM_DEST),
                            NM_PATH,
                            Some(NM_IFACE),
                            "ActivateConnection",
                            &(&conn_obj, &dev_obj, &ap_obj),
                        )
                        .await
                        .map_err(|e| {
                            WaywiError::DbusError(format!(
                                "ActivateConnection for `{ssid_owned}` failed: {e}"
                            ))
                        })?;
                    let active_path: OwnedObjectPath = reply
                        .body()
                        .deserialize()
                        .map_err(|e| WaywiError::DbusError(e.to_string()))?;
                    return Ok(DbusActionReply::ObjectPath(active_path.to_string()));
                }

                let settings = build_wifi_connection_settings_with_enterprise(
                    &ssid_owned,
                    security,
                    pw_owned.as_deref(),
                    hidden,
                    enterprise_owned.as_ref(),
                );
                let reply = conn
                    .call_method(
                        Some(NM_DEST),
                        NM_PATH,
                        Some(NM_IFACE),
                        "AddAndActivateConnection",
                        &(settings, &dev_obj, &ap_obj),
                    )
                    .await
                    .map_err(|e| {
                        WaywiError::DbusError(format!(
                            "AddAndActivateConnection for `{ssid_owned}` failed: {e}"
                        ))
                    })?;
                let (_profile_path, active_path): (OwnedObjectPath, OwnedObjectPath) = reply
                    .body()
                    .deserialize()
                    .map_err(|e| WaywiError::DbusError(e.to_string()))?;
                Ok(DbusActionReply::ObjectPath(active_path.to_string()))
            },
        )
    }

    /// Activates an existing saved NetworkManager connection profile (`ActivateConnection`) on the
    /// NetworkManager lane.
    ///
    /// Pass `None` for `device_path` to let NetworkManager choose the appropriate device (`"/"`).
    pub fn activate_connection(
        &self,
        connection_path: &str,
        device_path: Option<&str>,
    ) -> Result<()> {
        let conn_obj = OwnedObjectPath::try_from(connection_path.to_owned())
            .map_err(|e| WaywiError::DbusError(e.to_string()))?;
        let dev_hint = match device_path.filter(|s| !s.is_empty()) {
            Some(p) => Some(validate_object_path(p, "NetworkManager device path")?),
            None => None,
        };
        let target = connection_path.to_owned();
        let dedup = format!("nm:activate:{connection_path}");

        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::NetworkManager,
                DbusBus::System,
                "NetworkManager.ActivateConnection",
                target,
            )
            .with_dedup(dedup)
            .with_timeout(DBUS_SLOW_TIMEOUT),
            move |conn| async move {
                let resolved_dev = dev_hint.unwrap_or_else(|| "/".to_owned());
                let dev_obj = ObjectPath::try_from(resolved_dev.as_str())
                    .map_err(|e| WaywiError::DbusError(e.to_string()))?;
                let spec_obj = ObjectPath::from_static_str("/")
                    .map_err(|e| WaywiError::DbusError(e.to_string()))?;
                let reply = conn
                    .call_method(
                        Some(NM_DEST),
                        NM_PATH,
                        Some(NM_IFACE),
                        "ActivateConnection",
                        &(conn_obj, dev_obj, spec_obj),
                    )
                    .await
                    .map_err(|e| {
                        WaywiError::DbusError(format!(
                            "NetworkManager.ActivateConnection failed: {e}"
                        ))
                    })?;
                let active_path: OwnedObjectPath = reply
                    .body()
                    .deserialize()
                    .map_err(|e| WaywiError::DbusError(e.to_string()))?;
                Ok(DbusActionReply::ObjectPath(active_path.to_string()))
            },
        )
    }

    /// Deactivates an active connection by its `ActiveConnection` object path (`DeactivateConnection`)
    /// on the NetworkManager lane.
    pub fn deactivate_connection(&self, active_connection_path: &str) -> Result<()> {
        let obj = OwnedObjectPath::try_from(active_connection_path.to_owned())
            .map_err(|e| WaywiError::DbusError(e.to_string()))?;
        let target = active_connection_path.to_owned();
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::NetworkManager,
                DbusBus::System,
                "NetworkManager.DeactivateConnection",
                target,
            ),
            move |conn| async move {
                conn.call_method(
                    Some(NM_DEST),
                    NM_PATH,
                    Some(NM_IFACE),
                    "DeactivateConnection",
                    &(obj,),
                )
                .await
                .map_err(|e| {
                    WaywiError::DbusError(format!(
                        "NetworkManager.DeactivateConnection failed: {e}"
                    ))
                })?;
                Ok(())
            },
        )
    }

    /// Disconnects a specific NetworkManager device (`org.freedesktop.NetworkManager.Device.Disconnect`)
    /// on the NetworkManager lane.
    pub fn disconnect_device(&self, device_path: &str) -> Result<()> {
        self.0.call_lane_method_unit(
            DbusActionLane::NetworkManager,
            DbusBus::System,
            NM_DEST,
            device_path,
            NM_DEVICE_IFACE,
            "Disconnect",
        )
    }

    /// Deletes/forgets a saved connection profile by its settings object path
    /// (`org.freedesktop.NetworkManager.Settings.Connection.Delete`) on the NetworkManager lane.
    pub fn forget_connection(&self, connection_path: &str) -> Result<()> {
        self.0.call_lane_method_unit(
            DbusActionLane::NetworkManager,
            DbusBus::System,
            NM_DEST,
            connection_path,
            NM_SETTINGS_CONN_IFACE,
            "Delete",
        )
    }

    /// Deletes/forgets all saved Wi-Fi connection profiles matching `ssid` on the NetworkManager
    /// lane, emitting `DbusActionReply::Count(deleted)` on completion.
    pub fn forget_wifi_ssid(&self, ssid: &str) -> Result<()> {
        if ssid.is_empty() {
            return Err(WaywiError::DbusError("Wi-Fi SSID cannot be empty".into()));
        }
        let target_ssid = ssid.to_owned();
        let target = target_ssid.clone();
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::NetworkManager,
                DbusBus::System,
                "Settings.ForgetWifiSsid",
                target,
            ),
            move |conn| async move {
                let saved = list_saved_connections(&conn).await.unwrap_or_default();
                let mut deleted = 0usize;
                for item in saved {
                    if item.ssid.as_deref() == Some(target_ssid.as_str()) {
                        conn.call_method(
                            Some(NM_DEST),
                            item.object_path.as_str(),
                            Some(NM_SETTINGS_CONN_IFACE),
                            "Delete",
                            &(),
                        )
                        .await
                        .map_err(|e| {
                            WaywiError::DbusError(format!(
                                "Settings.Connection.Delete failed for `{}`: {e}",
                                item.object_path
                            ))
                        })?;
                        deleted += 1;
                    }
                }
                Ok(DbusActionReply::Count(deleted))
            },
        )
    }

    /// Starts a Wi-Fi AP hotspot (`mode = "ap"`, `ipv4.method = "shared"`) via
    /// `AddAndActivateConnection`, emitting `DbusActionReply::ObjectPath(active_connection_path)`.
    pub fn start_hotspot(&self, options: &HotspotOptions) -> Result<()> {
        if options.ssid.is_empty() {
            return Err(WaywiError::DbusError("Hotspot SSID cannot be empty".into()));
        }
        let dev_hint = match options.device_path.as_deref().filter(|s| !s.is_empty()) {
            Some(p) => Some(validate_object_path(p, "Hotspot Wi-Fi device path")?),
            None => None,
        };
        let opts = options.clone();
        let target = opts.ssid.clone();
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::NetworkManager,
                DbusBus::System,
                "NetworkManager.StartHotspot",
                target,
            )
            .with_dedup(format!("nm:hotspot:{}", opts.ssid))
            .with_timeout(DBUS_SLOW_TIMEOUT),
            move |conn| async move {
                let dev_path = match dev_hint {
                    Some(p) => p,
                    None => find_first_wifi_device(&conn).await.ok_or_else(|| {
                        WaywiError::DbusError("no Wi-Fi device managed by NetworkManager".into())
                    })?,
                };
                let dev_obj = OwnedObjectPath::try_from(dev_path)
                    .map_err(|e| WaywiError::DbusError(e.to_string()))?;
                let root_obj = OwnedObjectPath::try_from("/")
                    .map_err(|e| WaywiError::DbusError(e.to_string()))?;
                let settings = build_hotspot_settings(&opts);
                let reply = conn
                    .call_method(
                        Some(NM_DEST),
                        NM_PATH,
                        Some(NM_IFACE),
                        "AddAndActivateConnection",
                        &(settings, &dev_obj, &root_obj),
                    )
                    .await
                    .map_err(|e| WaywiError::DbusError(format!("StartHotspot failed: {e}")))?;
                let (_profile_path, active_path): (OwnedObjectPath, OwnedObjectPath) = reply
                    .body()
                    .deserialize()
                    .map_err(|e| WaywiError::DbusError(e.to_string()))?;
                Ok(DbusActionReply::ObjectPath(active_path.to_string()))
            },
        )
    }

    /// Activates a saved VPN or WireGuard connection profile (`ActivateConnection` with `"/"`).
    pub fn activate_vpn(&self, connection_path: &str) -> Result<()> {
        self.activate_connection(connection_path, None)
    }

    /// Deactivates an active VPN or WireGuard connection (`DeactivateConnection`).
    pub fn deactivate_vpn(&self, active_connection_path: &str) -> Result<()> {
        self.deactivate_connection(active_connection_path)
    }

    /// Replies to a pending [`NmSecretAgentRequest`] emitted by [`Dbus::nm_secret_agent`].
    pub fn reply_secret_agent(&self, request_id: u64, reply: NmSecretAgentReply) -> Result<()> {
        let slot = self
            .0
            .nm_secret_agent_pending
            .lock()
            .map_err(|_| WaywiError::DbusError("NM secret agent pending lock poisoned".into()))?
            .remove(&request_id)
            .ok_or_else(|| {
                WaywiError::DbusError(format!(
                    "no pending NetworkManager secret agent request with id {request_id}"
                ))
            })?;
        slot.resolve(reply);
        Ok(())
    }
}

pub(crate) fn build_hotspot_settings(
    opts: &HotspotOptions,
) -> HashMap<&'static str, HashMap<&'static str, Value<'_>>> {
    let mut conn_sec: HashMap<&'static str, Value<'_>> = HashMap::new();
    conn_sec.insert("id", Value::from(opts.ssid.as_str()));
    conn_sec.insert("type", Value::from("802-11-wireless"));
    conn_sec.insert("autoconnect", Value::from(false));

    let mut wifi_sec: HashMap<&'static str, Value<'_>> = HashMap::new();
    wifi_sec.insert("ssid", Value::from(opts.ssid.as_bytes().to_vec()));
    wifi_sec.insert("mode", Value::from("ap"));
    if let Some(ref band) = opts.band
        && !band.is_empty()
    {
        wifi_sec.insert("band", Value::from(band.as_str()));
    }
    if let Some(ch) = opts.channel {
        wifi_sec.insert("channel", Value::from(ch));
    }

    let mut ipv4: HashMap<&'static str, Value<'_>> = HashMap::new();
    ipv4.insert("method", Value::from("shared"));

    let mut ipv6: HashMap<&'static str, Value<'_>> = HashMap::new();
    ipv6.insert("method", Value::from("ignore"));

    let mut top: HashMap<&'static str, HashMap<&'static str, Value<'_>>> = HashMap::new();
    top.insert("connection", conn_sec);
    top.insert("802-11-wireless", wifi_sec);
    top.insert("ipv4", ipv4);
    top.insert("ipv6", ipv6);

    if let Some(pw) = opts.password.as_deref().filter(|p| !p.is_empty()) {
        let mut sec: HashMap<&'static str, Value<'_>> = HashMap::new();
        sec.insert("key-mgmt", Value::from("wpa-psk"));
        sec.insert("proto", Value::from(vec!["rsn"]));
        sec.insert("pairwise", Value::from(vec!["ccmp"]));
        sec.insert("group", Value::from(vec!["ccmp"]));
        sec.insert("psk", Value::from(pw));
        top.insert("802-11-wireless-security", sec);
    }

    top
}

#[cfg(test)]
pub(crate) fn build_wifi_connection_settings<'a>(
    ssid: &'a str,
    security: NmWifiSecurity,
    password: Option<&'a str>,
    hidden: bool,
) -> HashMap<&'static str, HashMap<&'static str, Value<'a>>> {
    build_wifi_connection_settings_with_enterprise(ssid, security, password, hidden, None)
}

fn encode_nm_cert_path(path: &str) -> Vec<u8> {
    let mut bytes = if path.starts_with("file://") {
        path.as_bytes().to_vec()
    } else {
        format!("file://{path}").into_bytes()
    };
    bytes.push(0);
    bytes
}

pub(crate) fn build_wifi_connection_settings_with_enterprise<'a>(
    ssid: &'a str,
    security: NmWifiSecurity,
    password: Option<&'a str>,
    hidden: bool,
    enterprise: Option<&'a WifiEnterpriseOptions>,
) -> HashMap<&'static str, HashMap<&'static str, Value<'a>>> {
    let mut conn_sec: HashMap<&'static str, Value<'a>> = HashMap::new();
    conn_sec.insert("id", Value::from(ssid));
    conn_sec.insert("type", Value::from("802-11-wireless"));
    conn_sec.insert("autoconnect", Value::from(true));

    let mut wifi_sec: HashMap<&'static str, Value<'a>> = HashMap::new();
    wifi_sec.insert("ssid", Value::from(ssid.as_bytes().to_vec()));
    wifi_sec.insert("mode", Value::from("infrastructure"));
    if hidden {
        wifi_sec.insert("hidden", Value::from(true));
    }

    let mut top: HashMap<&'static str, HashMap<&'static str, Value<'a>>> = HashMap::new();
    top.insert("connection", conn_sec);
    top.insert("802-11-wireless", wifi_sec);

    if let Some(ent) = enterprise {
        let mut sec: HashMap<&'static str, Value<'a>> = HashMap::new();
        sec.insert("key-mgmt", Value::from("wpa-eap"));
        top.insert("802-11-wireless-security", sec);

        let mut eap_sec: HashMap<&'static str, Value<'a>> = HashMap::new();
        let method = if ent.eap.is_empty() {
            "peap"
        } else {
            ent.eap.as_str()
        };
        eap_sec.insert("eap", Value::from(vec![method]));
        if !ent.identity.is_empty() {
            eap_sec.insert("identity", Value::from(ent.identity.as_str()));
        }
        if let Some(pw) = ent
            .password
            .as_deref()
            .or(password)
            .filter(|p| !p.is_empty())
        {
            eap_sec.insert("password", Value::from(pw));
        }
        if let Some(ref anon) = ent.anonymous_identity {
            eap_sec.insert("anonymous-identity", Value::from(anon.as_str()));
        }
        if let Some(ref p2) = ent.phase2_auth {
            eap_sec.insert("phase2-auth", Value::from(p2.as_str()));
        }
        if let Some(ref ca) = ent.ca_cert_path {
            eap_sec.insert("ca-cert", Value::from(encode_nm_cert_path(ca)));
        }
        if let Some(ref dom) = ent.domain_suffix_match {
            eap_sec.insert("domain-suffix-match", Value::from(dom.as_str()));
        }
        if let Some(ref cc) = ent.client_cert_path {
            eap_sec.insert("client-cert", Value::from(encode_nm_cert_path(cc)));
        }
        if let Some(ref pk) = ent.private_key_path {
            eap_sec.insert("private-key", Value::from(encode_nm_cert_path(pk)));
        }
        if let Some(ref pkpw) = ent.private_key_password {
            eap_sec.insert("private-key-password", Value::from(pkpw.as_str()));
        }
        top.insert("802-1x", eap_sec);
        return top;
    }

    let clean_pw = password.filter(|p| !p.is_empty());
    match (security, clean_pw) {
        (NmWifiSecurity::Owe, _) => {
            let mut sec: HashMap<&'static str, Value<'a>> = HashMap::new();
            sec.insert("key-mgmt", Value::from("owe"));
            top.insert("802-11-wireless-security", sec);
        }
        (NmWifiSecurity::Wpa3Sae, Some(psk)) => {
            let mut sec: HashMap<&'static str, Value<'a>> = HashMap::new();
            sec.insert("key-mgmt", Value::from("sae"));
            sec.insert("psk", Value::from(psk));
            top.insert("802-11-wireless-security", sec);
        }
        (NmWifiSecurity::Wep, Some(key)) => {
            let mut sec: HashMap<&'static str, Value<'a>> = HashMap::new();
            sec.insert("key-mgmt", Value::from("none"));
            sec.insert("wep-key0", Value::from(key));
            top.insert("802-11-wireless-security", sec);
        }
        (_, Some(psk)) => {
            let mut sec: HashMap<&'static str, Value<'a>> = HashMap::new();
            sec.insert("key-mgmt", Value::from("wpa-psk"));
            sec.insert("psk", Value::from(psk));
            top.insert("802-11-wireless-security", sec);
        }
        _ => {}
    }

    top
}

async fn find_first_wifi_device(conn: &zbus::Connection) -> Option<String> {
    let root_props = get_all(conn, NM_DEST, NM_PATH, NM_IFACE).await.ok()?;
    for dev_path in dict_str_vec(&root_props, "Devices").into_iter().take(32) {
        if let Ok(dev_props) = get_all(conn, NM_DEST, &dev_path, NM_DEVICE_IFACE).await
            && dict_u32(&dev_props, "DeviceType") == Some(2)
        {
            return Some(dev_path);
        }
    }
    None
}

async fn find_best_ap_for_ssid(
    conn: &zbus::Connection,
    dev_path: &str,
    target_ssid: &str,
) -> Option<String> {
    let wifi_props = get_all(conn, NM_DEST, dev_path, NM_WIRELESS_IFACE)
        .await
        .ok()?;
    let mut best: Option<(u8, String)> = None;
    for ap_path in dict_str_vec(&wifi_props, "AccessPoints")
        .into_iter()
        .take(128)
    {
        let Ok(ap_props) = get_all(conn, NM_DEST, &ap_path, NM_AP_IFACE).await else {
            continue;
        };
        let ssid = dict_bytes(&ap_props, "Ssid")
            .map(|b| parse_ssid_bytes(&b))
            .unwrap_or_default();
        if ssid != target_ssid {
            continue;
        }
        let strength = dict_u8(&ap_props, "Strength").unwrap_or(0);
        if best.as_ref().is_none_or(|(prev, _)| strength > *prev) {
            best = Some((strength, ap_path));
        }
    }
    best.map(|(_, p)| p)
}

async fn list_saved_connections(conn: &zbus::Connection) -> Result<Vec<NmSavedConnection>> {
    let settings_props = get_all(conn, NM_DEST, NM_SETTINGS_PATH, NM_SETTINGS_IFACE).await?;
    let paths = dict_str_vec(&settings_props, "Connections");
    let mut out = Vec::new();
    for path in paths.into_iter().take(256) {
        let Ok(reply) = conn
            .call_method(
                Some(NM_DEST),
                path.as_str(),
                Some(NM_SETTINGS_CONN_IFACE),
                "GetSettings",
                &(),
            )
            .await
        else {
            continue;
        };
        let Ok(settings) = reply
            .body()
            .deserialize::<HashMap<String, HashMap<String, OwnedValue>>>()
        else {
            continue;
        };
        if let Some(parsed) = parse_saved_connection(path, &settings) {
            out.push(parsed);
        }
    }
    out.sort_by(|a, b| b.timestamp.cmp(&a.timestamp).then_with(|| a.id.cmp(&b.id)));
    Ok(out)
}

pub(crate) fn parse_saved_connection(
    object_path: String,
    settings: &HashMap<String, HashMap<String, OwnedValue>>,
) -> Option<NmSavedConnection> {
    let conn_sec = settings.get("connection")?;
    let id = dict_str(conn_sec, "id").unwrap_or_default();
    if id.is_empty() {
        return None;
    }
    let uuid = dict_str(conn_sec, "uuid").unwrap_or_default();
    let conn_type = dict_str(conn_sec, "type").unwrap_or_default();
    let autoconnect = dict_bool(conn_sec, "autoconnect").unwrap_or(true);
    let timestamp = match conn_sec.get("timestamp").map(|v| unwrap_value(v)) {
        Some(Value::U64(v)) => *v,
        Some(Value::U32(v)) => u64::from(*v),
        _ => 0,
    };
    let ssid = settings
        .get("802-11-wireless")
        .and_then(|w| dict_bytes(w, "ssid"))
        .map(|b| parse_ssid_bytes(&b))
        .filter(|s| !s.is_empty());

    Some(NmSavedConnection {
        object_path,
        id,
        uuid,
        conn_type,
        ssid,
        autoconnect,
        timestamp,
    })
}

struct WifiDeviceApSource {
    dev_path: String,
    active_ap: Option<String>,
    ap_paths: Vec<String>,
}

async fn collect_wifi_access_points(
    conn: &zbus::Connection,
    wifi_devices: &[WifiDeviceApSource],
    saved_connections: &[NmSavedConnection],
) -> Vec<NmAccessPoint> {
    let mut by_ssid: HashMap<String, NmAccessPoint> = HashMap::new();

    for wifi in wifi_devices.iter().take(32) {
        let ap_paths: Vec<String> = wifi.ap_paths.iter().take(128).cloned().collect();
        let fetched = super::worker::map_bounded_concurrent(ap_paths, 8, |ap_path| async move {
            let props = get_all(conn, NM_DEST, &ap_path, NM_AP_IFACE).await.ok()?;
            Some((ap_path, props))
        })
        .await;

        for (ap_path, ap_props) in fetched.into_iter().flatten() {
            if let Some(candidate) = build_access_point_entry(
                &wifi.dev_path,
                ap_path,
                &ap_props,
                wifi.active_ap.as_deref(),
                saved_connections,
            ) {
                merge_access_point_candidate(&mut by_ssid, candidate);
            }
        }
    }

    finalize_access_points(by_ssid)
}

pub(crate) fn build_access_point_entry(
    dev_path: &str,
    ap_path: String,
    ap_props: &HashMap<String, OwnedValue>,
    active_ap: Option<&str>,
    saved_connections: &[NmSavedConnection],
) -> Option<NmAccessPoint> {
    let ssid = dict_bytes(ap_props, "Ssid")
        .map(|b| parse_ssid_bytes(&b))
        .unwrap_or_default();
    if ssid.is_empty() {
        return None;
    }
    let strength = dict_u8(ap_props, "Strength").unwrap_or(0);
    let frequency_mhz = dict_u32(ap_props, "Frequency").unwrap_or(0);
    let max_bitrate_kbps = dict_u32(ap_props, "MaxBitrate").unwrap_or(0);
    let flags = dict_u32(ap_props, "Flags").unwrap_or(0);
    let wpa_flags = dict_u32(ap_props, "WpaFlags").unwrap_or(0);
    let rsn_flags = dict_u32(ap_props, "RsnFlags").unwrap_or(0);
    let hw_address = dict_str(ap_props, "HwAddress").unwrap_or_default();
    let active = active_ap == Some(ap_path.as_str());
    let security = classify_ap_security(flags, wpa_flags, rsn_flags);
    let saved_connection_path = saved_connections
        .iter()
        .find(|c| c.ssid.as_deref() == Some(ssid.as_str()))
        .map(|c| c.object_path.clone());

    Some(NmAccessPoint {
        ssid,
        strength,
        frequency_mhz,
        max_bitrate_kbps,
        secured: is_ap_secured(flags, wpa_flags, rsn_flags),
        security,
        active,
        known: saved_connection_path.is_some(),
        saved_connection_path,
        device_path: dev_path.to_owned(),
        hw_address,
        object_path: ap_path,
    })
}

fn merge_access_point_candidate(
    by_ssid: &mut HashMap<String, NmAccessPoint>,
    candidate: NmAccessPoint,
) {
    match by_ssid.get(&candidate.ssid) {
        Some(prev) if !candidate.active && (prev.active || prev.strength >= candidate.strength) => {
        }
        _ => {
            by_ssid.insert(candidate.ssid.clone(), candidate);
        }
    }
}

fn finalize_access_points(by_ssid: HashMap<String, NmAccessPoint>) -> Vec<NmAccessPoint> {
    let mut aps: Vec<NmAccessPoint> = by_ssid.into_values().collect();
    aps.sort_by(|a, b| {
        b.active
            .cmp(&a.active)
            .then_with(|| b.known.cmp(&a.known))
            .then_with(|| b.strength.cmp(&a.strength))
            .then_with(|| a.ssid.cmp(&b.ssid))
    });
    aps
}

fn parse_active_connection(
    object_path: String,
    ap: &HashMap<String, OwnedValue>,
    vpn_state: Option<NmVpnState>,
) -> NmActiveConnection {
    NmActiveConnection {
        object_path,
        connection_path: dict_object_path(ap, "Connection"),
        id: dict_str(ap, "Id").unwrap_or_default(),
        uuid: dict_str(ap, "Uuid").unwrap_or_default(),
        conn_type: dict_str(ap, "Type").unwrap_or_default(),
        state: dict_u32(ap, "State").unwrap_or(0),
        devices: dict_str_vec(ap, "Devices"),
        default_v4: dict_bool(ap, "Default").unwrap_or(false),
        default_v6: dict_bool(ap, "Default6").unwrap_or(false),
        vpn: dict_bool(ap, "Vpn").unwrap_or(false),
        vpn_state,
    }
}

fn parse_wifi_metrics(
    wifi: &HashMap<String, OwnedValue>,
    ap_info: Option<&HashMap<String, OwnedValue>>,
) -> (Option<String>, Option<u8>, Option<u32>) {
    let bitrate = dict_u32(wifi, "Bitrate");
    let ssid = ap_info
        .and_then(|ap| dict_bytes(ap, "Ssid"))
        .map(|b| parse_ssid_bytes(&b))
        .filter(|s| !s.is_empty());
    let strength = ap_info.and_then(|ap| dict_u8(ap, "Strength"));
    (ssid, strength, bitrate)
}

fn parse_device_info(
    object_path: String,
    dev: &HashMap<String, OwnedValue>,
    ip4_address: Option<String>,
    wifi_metrics: (Option<String>, Option<u8>, Option<u32>),
) -> NmDeviceInfo {
    let (active_ssid, strength, bitrate_kbps) = wifi_metrics;
    NmDeviceInfo {
        object_path,
        interface: dict_str(dev, "Interface").unwrap_or_default(),
        device_type: NmDeviceType::from_u32(dict_u32(dev, "DeviceType").unwrap_or(0)),
        state: dict_u32(dev, "State").unwrap_or(0),
        ip4_address,
        active_ssid,
        strength,
        bitrate_kbps,
    }
}

fn build_nm_snapshot(
    root: &HashMap<String, OwnedValue>,
    primary_id: Option<String>,
    active_connections: Vec<NmActiveConnection>,
    devices: Vec<NmDeviceInfo>,
    access_points: Vec<NmAccessPoint>,
    saved_connections: Vec<NmSavedConnection>,
) -> NetworkManagerSnapshot {
    NetworkManagerSnapshot {
        state: NmState::from_u32(dict_u32(root, "State").unwrap_or(0)),
        connectivity: NmConnectivity::from_u32(dict_u32(root, "Connectivity").unwrap_or(0)),
        networking_enabled: dict_bool(root, "NetworkingEnabled").unwrap_or(false),
        wireless_enabled: dict_bool(root, "WirelessEnabled").unwrap_or(false),
        wireless_hardware_enabled: dict_bool(root, "WirelessHardwareEnabled").unwrap_or(false),
        primary_connection_type: dict_str(root, "PrimaryConnectionType").filter(|s| !s.is_empty()),
        primary_connection_id: primary_id,
        devices,
        active_connections,
        access_points,
        saved_connections,
    }
}

#[derive(Default)]
struct NmWorkerCache {
    saved_connections: Vec<NmSavedConnection>,
    access_points: Vec<NmAccessPoint>,
    last_settings_fetch: Option<Instant>,
    last_ap_fetch: Option<Instant>,
}

async fn read_nm_snapshot_cached(
    conn: &zbus::Connection,
    cache: &mut NmWorkerCache,
    refresh_settings: bool,
    refresh_aps: bool,
) -> Result<NetworkManagerSnapshot> {
    let root = get_all(conn, NM_DEST, NM_PATH, NM_IFACE).await?;
    let primary_path = dict_object_path(&root, "PrimaryConnection");

    let active_paths: Vec<String> = dict_str_vec(&root, "ActiveConnections")
        .into_iter()
        .take(64)
        .collect();
    let active_results =
        super::worker::map_bounded_concurrent(active_paths, 8, |path| async move {
            let active_conn = get_all(conn, NM_DEST, &path, NM_ACTIVE_IFACE).await.ok()?;
            let is_vpn = dict_bool(&active_conn, "Vpn").unwrap_or(false);
            let vpn_state = if is_vpn {
                get_all(conn, NM_DEST, &path, NM_VPN_IFACE)
                    .await
                    .ok()
                    .and_then(|vp| dict_u32(&vp, "VpnState"))
                    .map(NmVpnState::from_u32)
            } else {
                None
            };
            let conn_info = parse_active_connection(path.clone(), &active_conn, vpn_state);
            Some((path, conn_info))
        })
        .await;

    let mut primary_id = None;
    let mut active_connections = Vec::with_capacity(active_results.len());
    for (path, conn_info) in active_results.into_iter().flatten() {
        if primary_path.as_deref() == Some(path.as_str()) && !conn_info.id.is_empty() {
            primary_id = Some(conn_info.id.clone());
        }
        active_connections.push(conn_info);
    }

    let device_paths: Vec<String> = dict_str_vec(&root, "Devices")
        .into_iter()
        .take(64)
        .collect();
    let device_results =
        super::worker::map_bounded_concurrent(device_paths, 8, |dev_path| async move {
            let dev = get_all(conn, NM_DEST, &dev_path, NM_DEVICE_IFACE)
                .await
                .ok()?;
            let device_type = NmDeviceType::from_u32(dict_u32(&dev, "DeviceType").unwrap_or(0));
            let ip4_fut = async {
                if let Some(ip_path) = dict_object_path(&dev, "Ip4Config") {
                    get_all(conn, NM_DEST, &ip_path, NM_IP4_IFACE)
                        .await
                        .ok()
                        .and_then(|ip_props| extract_first_ipv4(ip_props.get("AddressData")))
                } else {
                    None
                }
            };
            let wifi_fut = async {
                if device_type == NmDeviceType::Wifi {
                    if let Ok(wifi) = get_all(conn, NM_DEST, &dev_path, NM_WIRELESS_IFACE).await {
                        let active_ap = dict_object_path(&wifi, "ActiveAccessPoint");
                        let ap_paths = dict_str_vec(&wifi, "AccessPoints");
                        let ap_info = if let Some(ref ap_path) = active_ap {
                            get_all(conn, NM_DEST, ap_path, NM_AP_IFACE).await.ok()
                        } else {
                            None
                        };
                        let metrics = parse_wifi_metrics(&wifi, ap_info.as_ref());
                        let ap_source = WifiDeviceApSource {
                            dev_path: dev_path.clone(),
                            active_ap,
                            ap_paths,
                        };
                        (metrics, Some(ap_source))
                    } else {
                        ((None, None, None), None)
                    }
                } else {
                    ((None, None, None), None)
                }
            };
            let (ip4_address, (wifi_metrics, ap_source)) =
                futures_lite::future::zip(ip4_fut, wifi_fut).await;
            let info = parse_device_info(dev_path, &dev, ip4_address, wifi_metrics);
            Some((info, ap_source))
        })
        .await;

    let mut devices = Vec::with_capacity(device_results.len());
    let mut wifi_ap_sources = Vec::new();
    for (info, ap_source) in device_results.into_iter().flatten() {
        devices.push(info);
        if let Some(src) = ap_source {
            wifi_ap_sources.push(src);
        }
    }

    let now = Instant::now();
    if refresh_settings || cache.last_settings_fetch.is_none() {
        cache.saved_connections = list_saved_connections(conn).await.unwrap_or_default();
        cache.last_settings_fetch = Some(now);
    }

    let wireless_enabled = dict_bool(&root, "WirelessEnabled").unwrap_or(false);
    if !wireless_enabled {
        cache.access_points.clear();
    } else if refresh_aps || cache.last_ap_fetch.is_none() {
        cache.access_points =
            collect_wifi_access_points(conn, &wifi_ap_sources, &cache.saved_connections).await;
        cache.last_ap_fetch = Some(now);
    }

    Ok(build_nm_snapshot(
        &root,
        primary_id,
        active_connections,
        devices,
        cache.access_points.clone(),
        cache.saved_connections.clone(),
    ))
}

pub(crate) fn parse_ssid_bytes(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

pub(crate) fn is_ap_secured(flags: u32, wpa_flags: u32, rsn_flags: u32) -> bool {
    (flags & 0x1) != 0 || wpa_flags != 0 || rsn_flags != 0
}

pub(crate) fn classify_ap_security(flags: u32, wpa_flags: u32, rsn_flags: u32) -> NmWifiSecurity {
    // NM_802_11_AP_SEC_KEY_MGMT_OWE = 0x800, NM_802_11_AP_SEC_KEY_MGMT_SAE = 0x400,
    // NM_802_11_AP_SEC_KEY_MGMT_802_1X = 0x200, NM_802_11_AP_SEC_KEY_MGMT_PSK = 0x100
    let combined = wpa_flags | rsn_flags;
    if (combined & 0x800) != 0 {
        NmWifiSecurity::Owe
    } else if (combined & 0x400) != 0 {
        NmWifiSecurity::Wpa3Sae
    } else if (combined & 0x200) != 0 {
        NmWifiSecurity::WpaEap
    } else if (combined & 0x100) != 0 || combined != 0 {
        NmWifiSecurity::WpaPsk
    } else if (flags & 0x1) != 0 {
        NmWifiSecurity::Wep
    } else {
        NmWifiSecurity::Open
    }
}

fn extract_first_ipv4(val: Option<&OwnedValue>) -> Option<String> {
    let entries = Vec::<HashMap<String, OwnedValue>>::try_from(val?.clone()).ok()?;
    for entry in entries {
        if let Some(addr) = dict_str(&entry, "address")
            && !addr.is_empty()
        {
            return Some(addr);
        }
    }
    None
}

pub(crate) struct NetworkManagerWorker(#[allow(dead_code)] DbusWorkerHandle);

impl NetworkManagerWorker {
    pub(crate) fn spawn(
        sender: calloop::channel::Sender<NetworkManagerSnapshot>,
        shared: DbusSharedBus,
    ) -> Self {
        Self(DbusWorkerHandle::spawn("waywi-dbus-nm", move |stop_sig| {
            let Ok(conn) = connect_shared_bus(DbusBus::System, &shared) else {
                return;
            };
            futures_lite::future::block_on(async move {
                let mut cache = NmWorkerCache::default();
                let mut last_snap = read_nm_snapshot_cached(&conn, &mut cache, true, true)
                    .await
                    .ok();
                if let Some(ref snap) = last_snap {
                    let _ = sender.send(snap.clone());
                }
                let Ok(rule) = zbus::MatchRule::builder()
                    .msg_type(zbus::message::Type::Signal)
                    .sender(NM_DEST)
                else {
                    return;
                };
                let Ok(mut stream) =
                    zbus::MessageStream::for_match_rule(rule.build(), &conn, Some(64)).await
                else {
                    return;
                };
                use futures_lite::StreamExt;
                while !stop_sig.is_stopped() {
                    let next_msg =
                        futures_lite::future::or(async { Some(stream.next().await) }, async {
                            stop_sig.wait_stopped().await;
                            None
                        })
                        .await;
                    let Some(Some(Ok(msg))) = next_msg else {
                        break;
                    };
                    let (mut refresh_settings, mut refresh_aps) =
                        classify_nm_signal_refresh(&msg, &cache);

                    // Drain any queued signals that arrived in the same burst so we only query
                    // NetworkManager once per burst instead of triggering a D-Bus call storm.
                    while let Some(Some(Ok(extra))) =
                        futures_lite::future::poll_once(stream.next()).await
                    {
                        let (rs, ra) = classify_nm_signal_refresh(&extra, &cache);
                        refresh_settings |= rs;
                        refresh_aps |= ra;
                    }

                    if let Ok(snap) =
                        read_nm_snapshot_cached(&conn, &mut cache, refresh_settings, refresh_aps)
                            .await
                        && last_snap.as_ref() != Some(&snap)
                    {
                        last_snap = Some(snap.clone());
                        let _ = sender.send(snap);
                    }
                }
            });
        }))
    }
}

fn classify_nm_signal_refresh(msg: &zbus::Message, cache: &NmWorkerCache) -> (bool, bool) {
    let header = msg.header();
    let path = header.path().map(|p| p.as_str()).unwrap_or("");
    let member = header.member().map(|m| m.as_str()).unwrap_or("");
    let iface = header.interface().map(|i| i.as_str()).unwrap_or("");

    let refresh_settings = path.starts_with(NM_SETTINGS_PATH)
        || iface == NM_SETTINGS_IFACE
        || iface == NM_SETTINGS_CONN_IFACE
        || matches!(member, "NewConnection" | "ConnectionRemoved" | "Updated");

    let ap_cooldown_elapsed = cache
        .last_ap_fetch
        .is_none_or(|t| t.elapsed() >= NM_WIFI_REFRESH_COOLDOWN);

    let refresh_aps = refresh_settings
        || matches!(member, "AccessPointAdded" | "AccessPointRemoved")
        || ((path.contains("/AccessPoint/") || iface == NM_WIRELESS_IFACE) && ap_cooldown_elapsed);

    (refresh_settings, refresh_aps)
}

pub(crate) type NmSecretReplySlot = AsyncReplySlot<NmSecretAgentReply>;
pub(crate) type PendingNmSecretMap = Arc<Mutex<HashMap<u64, Arc<NmSecretReplySlot>>>>;

fn cancel_all_nm_secrets(pending: &PendingNmSecretMap) {
    let slots: Vec<Arc<NmSecretReplySlot>> = match pending.lock() {
        Ok(mut map) => map.drain().map(|(_, s)| s).collect(),
        Err(poisoned) => poisoned.into_inner().drain().map(|(_, s)| s).collect(),
    };
    for slot in slots {
        slot.resolve(NmSecretAgentReply::Cancelled);
    }
}

struct NmSecretAgentIface {
    next_id: AtomicU64,
    sender: calloop::channel::Sender<NmSecretAgentEvent>,
    pending: PendingNmSecretMap,
    stop: AsyncStopSignal,
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.SecretAgent")]
impl NmSecretAgentIface {
    async fn get_secrets(
        &self,
        connection: HashMap<String, HashMap<String, OwnedValue>>,
        connection_path: ObjectPath<'_>,
        setting_name: &str,
        hints: Vec<String>,
        flags: u32,
    ) -> zbus::fdo::Result<HashMap<String, HashMap<String, OwnedValue>>> {
        let conn_sec = connection.get("connection");
        let connection_id = conn_sec.and_then(|c| dict_str(c, "id")).unwrap_or_default();
        let connection_type = conn_sec
            .and_then(|c| dict_str(c, "type"))
            .unwrap_or_default();
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let slot = NmSecretReplySlot::new();
        if let Ok(mut map) = self.pending.lock() {
            map.insert(id, Arc::clone(&slot));
        }
        let _ = self
            .sender
            .send(NmSecretAgentEvent::GetSecrets(NmSecretAgentRequest {
                request_id: id,
                connection_path: connection_path.to_string(),
                connection_id,
                connection_type,
                setting_name: setting_name.to_owned(),
                hints,
                flags,
            }));

        let reply = futures_lite::future::or(slot.wait(), async {
            self.stop.wait_stopped().await;
            None
        })
        .await
        .unwrap_or(NmSecretAgentReply::Cancelled);

        if let Ok(mut map) = self.pending.lock() {
            map.remove(&id);
        }

        match reply {
            NmSecretAgentReply::Secrets(kv) => {
                let mut inner: HashMap<String, OwnedValue> = HashMap::with_capacity(kv.len());
                for (k, v) in kv {
                    if let Ok(ov) = OwnedValue::try_from(Value::from(v)) {
                        inner.insert(k, ov);
                    }
                }
                let mut out = HashMap::new();
                out.insert(setting_name.to_owned(), inner);
                Ok(out)
            }
            NmSecretAgentReply::Cancelled => Err(zbus::fdo::Error::Failed(
                "org.freedesktop.NetworkManager.SecretAgent.UserCanceled".into(),
            )),
        }
    }

    async fn cancel_get_secrets(
        &self,
        connection_path: ObjectPath<'_>,
        setting_name: &str,
    ) -> zbus::fdo::Result<()> {
        let _ = self.sender.send(NmSecretAgentEvent::CancelGetSecrets {
            connection_path: connection_path.to_string(),
            setting_name: setting_name.to_owned(),
        });
        Ok(())
    }

    async fn save_secrets(
        &self,
        _connection: HashMap<String, HashMap<String, OwnedValue>>,
        _connection_path: ObjectPath<'_>,
    ) -> zbus::fdo::Result<()> {
        Ok(())
    }

    async fn delete_secrets(
        &self,
        _connection: HashMap<String, HashMap<String, OwnedValue>>,
        _connection_path: ObjectPath<'_>,
    ) -> zbus::fdo::Result<()> {
        Ok(())
    }
}

pub(crate) struct NmSecretAgentWorker {
    pending: PendingNmSecretMap,
    handle: DbusWorkerHandle,
}

impl NmSecretAgentWorker {
    pub(crate) fn spawn(
        sender: calloop::channel::Sender<NmSecretAgentEvent>,
        pending: PendingNmSecretMap,
    ) -> Self {
        let pending_thread = Arc::clone(&pending);
        let handle = DbusWorkerHandle::spawn("waywi-dbus-nm-agent", move |stop_sig| {
            futures_lite::future::block_on(async move {
                let iface = NmSecretAgentIface {
                    next_id: AtomicU64::new(1),
                    sender: sender.clone(),
                    pending: Arc::clone(&pending_thread),
                    stop: stop_sig.clone(),
                };
                let conn_res = match zbus::connection::Builder::system() {
                    Ok(b) => match b.serve_at(NM_SECRET_AGENT_PATH, iface) {
                        Ok(b2) => b2.build().await,
                        Err(e) => Err(e),
                    },
                    Err(e) => Err(e),
                };
                let conn = match conn_res {
                    Ok(c) => c,
                    Err(e) => {
                        let _ = sender.send(NmSecretAgentEvent::Error(format!(
                            "failed to initialize NM SecretAgent server: {e}"
                        )));
                        return;
                    }
                };
                if let Err(e) = conn
                    .call_method(
                        Some(NM_DEST),
                        NM_AGENT_MGR_PATH,
                        Some(NM_AGENT_MGR_IFACE),
                        "Register",
                        &("waywi",),
                    )
                    .await
                {
                    let _ = sender.send(NmSecretAgentEvent::Error(format!(
                        "AgentManager.Register failed: {e}"
                    )));
                    return;
                }
                let _ = sender.send(NmSecretAgentEvent::Ready);

                // Intercept incoming CancelGetSecrets calls directly on the raw stream so an
                // in-flight GetSecrets `.await` wakes immediately even while zbus serializes
                // ObjectServer method dispatch.
                let mut raw_stream = zbus::MessageStream::from(&conn);
                use futures_lite::StreamExt;
                while !stop_sig.is_stopped() {
                    let next =
                        futures_lite::future::or(async { Some(raw_stream.next().await) }, async {
                            stop_sig.wait_stopped().await;
                            None
                        })
                        .await;
                    let Some(Some(Ok(msg))) = next else {
                        break;
                    };
                    let header = msg.header();
                    if header.message_type() == zbus::message::Type::MethodCall
                        && header.path().map(|p| p.as_str()) == Some(NM_SECRET_AGENT_PATH)
                        && header.interface().map(|i| i.as_str())
                            == Some("org.freedesktop.NetworkManager.SecretAgent")
                        && header.member().map(|m| m.as_str()) == Some("CancelGetSecrets")
                    {
                        cancel_all_nm_secrets(&pending_thread);
                    }
                }
                cancel_all_nm_secrets(&pending_thread);
                let _ = conn
                    .call_method(
                        Some(NM_DEST),
                        NM_AGENT_MGR_PATH,
                        Some(NM_AGENT_MGR_IFACE),
                        "Unregister",
                        &(),
                    )
                    .await;
            });
        });
        Self { pending, handle }
    }
}

impl Drop for NmSecretAgentWorker {
    fn drop(&mut self) {
        self.handle.trigger_stop();
        cancel_all_nm_secrets(&self.pending);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_nm_enums_ssid_and_security() {
        assert_eq!(NmState::from_u32(70), NmState::ConnectedGlobal);
        assert_eq!(NmConnectivity::from_u32(4), NmConnectivity::Full);
        assert_eq!(NmDeviceType::from_u32(2), NmDeviceType::Wifi);
        assert_eq!(parse_ssid_bytes(b"HomeWiFi_5G"), "HomeWiFi_5G");
        assert!(!is_ap_secured(0, 0, 0));
        assert!(is_ap_secured(0, 0x100, 0));
        assert_eq!(classify_ap_security(0, 0, 0), NmWifiSecurity::Open);
        assert_eq!(classify_ap_security(1, 0, 0), NmWifiSecurity::Wep);
        assert_eq!(classify_ap_security(1, 0x100, 0), NmWifiSecurity::WpaPsk);
        assert_eq!(classify_ap_security(1, 0, 0x400), NmWifiSecurity::Wpa3Sae);
        assert_eq!(classify_ap_security(0, 0, 0x800), NmWifiSecurity::Owe);
    }

    #[test]
    fn wifi_connect_options_builders_and_settings() {
        let opts = WifiConnectOptions::new()
            .device_path("/org/freedesktop/NetworkManager/Devices/2")
            .password("secret123")
            .security(NmWifiSecurity::Wpa3Sae)
            .hidden(true)
            .lock_bssid(true);
        assert_eq!(
            opts.device_path.as_deref(),
            Some("/org/freedesktop/NetworkManager/Devices/2")
        );
        assert_eq!(opts.password.as_deref(), Some("secret123"));
        assert_eq!(opts.security, Some(NmWifiSecurity::Wpa3Sae));
        assert!(opts.hidden);
        assert!(opts.lock_bssid);

        let wpa = build_wifi_connection_settings(
            "Corp_Staff",
            NmWifiSecurity::WpaPsk,
            Some("secret123"),
            false,
        );
        assert!(wpa.contains_key("connection"));
        assert!(wpa.contains_key("802-11-wireless"));
        assert_eq!(
            wpa["802-11-wireless-security"].get("key-mgmt"),
            Some(&Value::from("wpa-psk"))
        );

        let sae = build_wifi_connection_settings(
            "Home_WiFi6",
            NmWifiSecurity::Wpa3Sae,
            Some("secret_sae"),
            false,
        );
        assert_eq!(
            sae["802-11-wireless-security"].get("key-mgmt"),
            Some(&Value::from("sae"))
        );

        let owe = build_wifi_connection_settings("Public_OWE", NmWifiSecurity::Owe, None, false);
        assert_eq!(
            owe["802-11-wireless-security"].get("key-mgmt"),
            Some(&Value::from("owe"))
        );

        let open = build_wifi_connection_settings("Guest_Open", NmWifiSecurity::Open, None, true);
        assert!(!open.contains_key("802-11-wireless-security"));

        let mut raw_settings: HashMap<String, HashMap<String, OwnedValue>> = HashMap::new();
        let mut conn_sec = HashMap::new();
        conn_sec.insert(
            "id".into(),
            OwnedValue::try_from(Value::from("Corp_Staff")).unwrap(),
        );
        conn_sec.insert(
            "uuid".into(),
            OwnedValue::try_from(Value::from("1234-5678")).unwrap(),
        );
        conn_sec.insert(
            "type".into(),
            OwnedValue::try_from(Value::from("802-11-wireless")).unwrap(),
        );
        conn_sec.insert(
            "timestamp".into(),
            OwnedValue::try_from(Value::from(1_700_000_000u64)).unwrap(),
        );
        let mut wifi_sec = HashMap::new();
        wifi_sec.insert(
            "ssid".into(),
            OwnedValue::try_from(Value::from(b"Corp_Staff".to_vec())).unwrap(),
        );
        raw_settings.insert("connection".into(), conn_sec);
        raw_settings.insert("802-11-wireless".into(), wifi_sec);

        let saved = parse_saved_connection(
            "/org/freedesktop/NetworkManager/Settings/3".into(),
            &raw_settings,
        )
        .expect("saved profile parsed");
        assert_eq!(saved.id, "Corp_Staff");
        assert_eq!(saved.ssid.as_deref(), Some("Corp_Staff"));
        assert_eq!(saved.timestamp, 1_700_000_000);
    }

    #[test]
    fn builds_wpa_enterprise_and_hotspot_settings_and_filters_vpns() {
        let ent = WifiEnterpriseOptions::new("peap", "alice@corp.example")
            .password("hunter2")
            .phase2_auth("mschapv2")
            .ca_cert_path("/etc/ssl/certs/corp.pem")
            .domain_suffix_match("corp.example");
        let ent_settings = build_wifi_connection_settings_with_enterprise(
            "Eduroam",
            NmWifiSecurity::WpaEap,
            None,
            false,
            Some(&ent),
        );
        assert_eq!(
            ent_settings["802-11-wireless-security"].get("key-mgmt"),
            Some(&Value::from("wpa-eap"))
        );
        assert_eq!(
            ent_settings["802-1x"].get("identity"),
            Some(&Value::from("alice@corp.example"))
        );
        assert_eq!(
            ent_settings["802-1x"].get("phase2-auth"),
            Some(&Value::from("mschapv2"))
        );

        let hs = HotspotOptions::new("WayWi-AP")
            .password("hotspot-pass")
            .band("bg")
            .channel(6);
        let hs_settings = build_hotspot_settings(&hs);
        assert_eq!(
            hs_settings["802-11-wireless"].get("mode"),
            Some(&Value::from("ap"))
        );
        assert_eq!(
            hs_settings["ipv4"].get("method"),
            Some(&Value::from("shared"))
        );
        assert_eq!(
            hs_settings["802-11-wireless-security"].get("psk"),
            Some(&Value::from("hotspot-pass"))
        );

        let snap = NetworkManagerSnapshot {
            active_connections: vec![
                NmActiveConnection {
                    id: "wg0".into(),
                    conn_type: "wireguard".into(),
                    vpn: false,
                    ..Default::default()
                },
                NmActiveConnection {
                    id: "corp-vpn".into(),
                    conn_type: "vpn".into(),
                    vpn: true,
                    vpn_state: Some(NmVpnState::Activated),
                    ..Default::default()
                },
                NmActiveConnection {
                    id: "home-wifi".into(),
                    conn_type: "802-11-wireless".into(),
                    ..Default::default()
                },
            ],
            saved_connections: vec![NmSavedConnection {
                id: "corp-vpn".into(),
                conn_type: "vpn".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(snap.active_vpns().count(), 2);
        assert_eq!(snap.saved_vpns().count(), 1);
    }
}

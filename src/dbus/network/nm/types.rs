use std::collections::HashMap;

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

/// NetworkManager metered connection classification (`org.freedesktop.NetworkManager.Metered`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum NmMetered {
    #[default]
    Unknown = 0,
    Yes = 1,
    No = 2,
    GuessYes = 3,
    GuessNo = 4,
}

impl NmMetered {
    /// Decodes `NM_METERED_*` numeric values (`0..=4`).
    #[must_use]
    pub const fn from_u32(val: u32) -> Self {
        match val {
            1 => Self::Yes,
            2 => Self::No,
            3 => Self::GuessYes,
            4 => Self::GuessNo,
            _ => Self::Unknown,
        }
    }

    /// Returns `true` when the active uplink is explicitly or heuristically metered
    /// (`Yes` or `GuessYes`), matching upstream NetworkManager guidance.
    #[inline]
    #[must_use]
    pub const fn is_metered(self) -> bool {
        matches!(self, Self::Yes | Self::GuessYes)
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

/// Options for [`NetworkManagerClient::start_hotspot`](super::NetworkManagerClient::start_hotspot).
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

/// Options for [`NetworkManagerClient::connect_wifi`](super::NetworkManagerClient::connect_wifi).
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
    pub metered: NmMetered,
    pub networking_enabled: bool,
    pub wireless_enabled: bool,
    pub wireless_hardware_enabled: bool,
    pub wwan_enabled: bool,
    pub wwan_hardware_enabled: bool,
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

/// Events emitted by [`Dbus::nm_secret_agent`](crate::dbus::Dbus::nm_secret_agent).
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

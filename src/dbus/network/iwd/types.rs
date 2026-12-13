//! Data types for standalone `iwd` (`net.connman.iwd`) snapshots and interactive agents.

/// Operational mode of a `net.connman.iwd.Device` (`"station"`, `"ap"`, `"ad-hoc"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum IwdDeviceMode {
    #[default]
    Station,
    Ap,
    AdHoc,
}

impl IwdDeviceMode {
    #[must_use]
    pub fn from_iwd_str(s: &str) -> Self {
        match s {
            "ap" => Self::Ap,
            "ad-hoc" => Self::AdHoc,
            _ => Self::Station,
        }
    }

    #[inline]
    #[must_use]
    pub const fn as_iwd_str(self) -> &'static str {
        match self {
            Self::Station => "station",
            Self::Ap => "ap",
            Self::AdHoc => "ad-hoc",
        }
    }
}

/// Connection state of a `net.connman.iwd.Station`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum IwdStationState {
    #[default]
    Disconnected,
    Connecting,
    ConnectingAuto,
    Connected,
    Disconnecting,
    Roaming,
}

impl IwdStationState {
    #[must_use]
    pub fn from_iwd_str(s: &str) -> Self {
        match s {
            "connected" => Self::Connected,
            "connecting" => Self::Connecting,
            "connecting (auto)" => Self::ConnectingAuto,
            "disconnecting" => Self::Disconnecting,
            "roaming" => Self::Roaming,
            _ => Self::Disconnected,
        }
    }
}

/// Security type reported by `net.connman.iwd.Network` / `net.connman.iwd.KnownNetwork`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum IwdSecurity {
    #[default]
    Open,
    Psk,
    Eap,
    Wep,
}

impl IwdSecurity {
    #[must_use]
    pub fn from_iwd_str(s: &str) -> Self {
        match s {
            "psk" => Self::Psk,
            "8021x" => Self::Eap,
            "wep" => Self::Wep,
            _ => Self::Open,
        }
    }
}

/// Physical wireless adapter (`net.connman.iwd.Adapter`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IwdAdapter {
    pub path: String,
    pub name: String,
    pub powered: bool,
    pub vendor: Option<String>,
    pub model: Option<String>,
    pub supported_modes: Vec<String>,
}

/// SoftAP state attached to an [`IwdDevice`] when `net.connman.iwd.AccessPoint` is present.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IwdAccessPointState {
    pub started: bool,
    pub name: Option<String>,
    pub frequency_mhz: Option<u32>,
    pub has_clients: bool,
}

/// Wireless interface (`net.connman.iwd.Device` + optional `Station` / `AccessPoint` state).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IwdDevice {
    pub path: String,
    pub adapter_path: String,
    pub name: String,
    pub address: String,
    pub powered: bool,
    pub mode: IwdDeviceMode,
    pub station_state: Option<IwdStationState>,
    pub scanning: bool,
    pub connected_network_path: Option<String>,
    pub access_point: Option<IwdAccessPointState>,
}

/// Visible wireless network (`net.connman.iwd.Network` enriched with `Station.GetOrderedNetworks` RSSI).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IwdNetwork {
    pub path: String,
    pub device_path: String,
    pub ssid: String,
    pub security: IwdSecurity,
    pub connected: bool,
    /// Signal strength in whole dBm (`raw_hundredths_dbm / 100`), when reported by `GetOrderedNetworks`.
    pub signal_dbm: Option<i16>,
    pub known_network_path: Option<String>,
}

/// Saved wireless network profile (`net.connman.iwd.KnownNetwork`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IwdKnownNetwork {
    pub path: String,
    pub ssid: String,
    pub security: IwdSecurity,
    pub hidden: bool,
    pub auto_connect: bool,
    pub last_connected_time: Option<String>,
}

/// Complete `net.connman.iwd` object-graph snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IwdSnapshot {
    pub adapters: Vec<IwdAdapter>,
    pub devices: Vec<IwdDevice>,
    pub networks: Vec<IwdNetwork>,
    pub known_networks: Vec<IwdKnownNetwork>,
}

/// Interactive credential prompt received on `net.connman.iwd.Agent`.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IwdAgentRequest {
    /// Passphrase requested for PSK network `network_path`.
    Passphrase {
        request_id: u64,
        network_path: String,
    },
    /// Private key passphrase requested for 802.1X network `network_path`.
    PrivateKeyPassphrase {
        request_id: u64,
        network_path: String,
    },
    /// Username and password requested for 802.1X network `network_path`.
    UserNameAndPassword {
        request_id: u64,
        network_path: String,
    },
    /// Password for an existing 802.1X `user_name` on `network_path`.
    UserPassword {
        request_id: u64,
        network_path: String,
        user_name: String,
    },
}

/// Application response sent via [`IwdClient::reply_agent`](super::IwdClient::reply_agent).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IwdAgentReply {
    Passphrase(String),
    UserNameAndPassword { username: String, password: String },
    Cancelled,
}

/// Lifecycle and credential events emitted by [`Dbus::iwd_agent`](super::super::super::Dbus::iwd_agent).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IwdAgentEvent {
    Registered,
    Request(IwdAgentRequest),
    Cancelled { reason: String },
    Released,
    Error(String),
}

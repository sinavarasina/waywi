//! System D-Bus networking integrations: NetworkManager (`nm`), standalone `iwd` (`iwd`),
//! `systemd-networkd` (`networkd`), and single-roundtrip active stack detection.
//!
//! Each daemon retains its faithful protocol-specific client (`dbus.nm()`, `dbus.iwd()`,
//! `dbus.networkd()`), while [`DbusClient::detect_network_stack_blocking`] lets portable UIs
//! determine which control daemon is active without triggering D-Bus auto-activation or colliding
//! with NetworkManager's `wifi.backend=iwd` mode.

pub mod iwd;
pub mod networkd;
pub mod nm;

use waywi_core::error::{Result, WaywiError};

use super::client::DbusClient;
use super::types::DbusBus;

pub(crate) use iwd::PendingIwdAgentMap;
pub use iwd::{
    IwdAccessPointState, IwdAdapter, IwdAgentEvent, IwdAgentReply, IwdAgentRequest, IwdClient,
    IwdDevice, IwdDeviceMode, IwdKnownNetwork, IwdNetwork, IwdSecurity, IwdSnapshot,
    IwdStationState,
};
pub use iwd::{IwdAgentWorker, IwdWorker};
pub use networkd::spawn_networkd_worker;
pub use networkd::{
    NetworkdAddressState, NetworkdAdminState, NetworkdCarrierState, NetworkdClient, NetworkdLink,
    NetworkdOnlineState, NetworkdOperationalState, NetworkdSnapshot,
};
pub(crate) use nm::PendingNmSecretMap;
pub use nm::{
    HotspotOptions, NetworkManagerClient, NetworkManagerSnapshot, NmAccessPoint,
    NmActiveConnection, NmConnectivity, NmDeviceInfo, NmDeviceType, NmMetered, NmSavedConnection,
    NmSecretAgentEvent, NmSecretAgentReply, NmSecretAgentRequest, NmState, NmVpnState,
    NmWifiSecurity, WifiConnectOptions, WifiEnterpriseOptions,
};
pub use nm::{NetworkManagerWorker, NmSecretAgentWorker};

/// Recommended Wi-Fi control backend detected on the system bus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PrimaryWifiBackend {
    /// Control Wi-Fi through [`DbusClient::nm`] (`org.freedesktop.NetworkManager`).
    NetworkManager,
    /// Control Wi-Fi through [`DbusClient::iwd`] (`net.connman.iwd`).
    Iwd,
    /// Neither NetworkManager nor `iwd` is active on the system bus.
    #[default]
    None,
}

/// Recommended link/IP/routing control backend detected on the system bus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PrimaryLinkBackend {
    /// Control links through [`DbusClient::nm`] (`org.freedesktop.NetworkManager`).
    NetworkManager,
    /// Control links through [`DbusClient::networkd`] (`org.freedesktop.network1`).
    Networkd,
    /// Neither NetworkManager nor `systemd-networkd` is active on the system bus.
    #[default]
    None,
}

/// Active networking daemons observed on the system D-Bus via `org.freedesktop.DBus.ListNames`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct DetectedNetworkStack {
    pub nm_running: bool,
    pub iwd_running: bool,
    pub networkd_running: bool,
}

impl DetectedNetworkStack {
    /// Classifies active daemons from a `ListNames` response.
    #[must_use]
    pub fn from_bus_names<S: AsRef<str>>(names: &[S]) -> Self {
        let mut stack = Self::default();
        for name in names {
            match name.as_ref() {
                "org.freedesktop.NetworkManager" => stack.nm_running = true,
                "net.connman.iwd" => stack.iwd_running = true,
                "org.freedesktop.network1" => stack.networkd_running = true,
                _ => {}
            }
        }
        stack
    }

    /// Selects the safe primary Wi-Fi control backend.
    ///
    /// Always prioritizes [`PrimaryWifiBackend::NetworkManager`] when both NetworkManager and
    /// `iwd` are active simultaneously (for example `wifi.backend=iwd`), preventing state
    /// conflicts between the two daemons.
    #[inline]
    #[must_use]
    pub const fn primary_wifi(self) -> PrimaryWifiBackend {
        if self.nm_running {
            PrimaryWifiBackend::NetworkManager
        } else if self.iwd_running {
            PrimaryWifiBackend::Iwd
        } else {
            PrimaryWifiBackend::None
        }
    }

    /// Selects the primary link/IP/DNS control backend.
    #[inline]
    #[must_use]
    pub const fn primary_link(self) -> PrimaryLinkBackend {
        if self.nm_running {
            PrimaryLinkBackend::NetworkManager
        } else if self.networkd_running {
            PrimaryLinkBackend::Networkd
        } else {
            PrimaryLinkBackend::None
        }
    }
}

impl DbusClient {
    /// Detects which system networking daemons (`NetworkManager`, `iwd`, `systemd-networkd`) are
    /// currently running using a single `org.freedesktop.DBus.ListNames` call without triggering
    /// D-Bus auto-activation.
    pub fn detect_network_stack_blocking(&self) -> Result<DetectedNetworkStack> {
        let conn = self.async_connection(DbusBus::System)?;
        self.block_on_fast("DBus.ListNames(network-stack)", async move {
            let reply = conn
                .call_method(
                    Some("org.freedesktop.DBus"),
                    "/org/freedesktop/DBus",
                    Some("org.freedesktop.DBus"),
                    "ListNames",
                    &(),
                )
                .await
                .map_err(|e| WaywiError::dbus(format!("DBus.ListNames failed: {e}")))?;
            let names: Vec<String> = reply
                .body()
                .deserialize()
                .map_err(|e| WaywiError::dbus(e.to_string()))?;
            Ok(DetectedNetworkStack::from_bus_names(&names))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prioritizes_nm_over_iwd_when_both_run_simultaneously() {
        let nm_with_iwd = DetectedNetworkStack::from_bus_names(&[
            "org.freedesktop.NetworkManager",
            "net.connman.iwd",
            "org.freedesktop.network1",
        ]);
        assert!(nm_with_iwd.nm_running);
        assert!(nm_with_iwd.iwd_running);
        assert!(nm_with_iwd.networkd_running);
        assert_eq!(
            nm_with_iwd.primary_wifi(),
            PrimaryWifiBackend::NetworkManager
        );
        assert_eq!(
            nm_with_iwd.primary_link(),
            PrimaryLinkBackend::NetworkManager
        );

        let standalone =
            DetectedNetworkStack::from_bus_names(&["net.connman.iwd", "org.freedesktop.network1"]);
        assert_eq!(standalone.primary_wifi(), PrimaryWifiBackend::Iwd);
        assert_eq!(standalone.primary_link(), PrimaryLinkBackend::Networkd);

        let empty = DetectedNetworkStack::from_bus_names(&["org.freedesktop.DBus"]);
        assert_eq!(empty.primary_wifi(), PrimaryWifiBackend::None);
        assert_eq!(empty.primary_link(), PrimaryLinkBackend::None);
    }
}

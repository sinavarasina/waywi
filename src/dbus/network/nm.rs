//! System NetworkManager inspection, Wi-Fi management, and connection control
//! (`org.freedesktop.NetworkManager`).

mod agent;
mod snapshot;
mod types;

use std::collections::HashMap;
use std::time::Duration;

use zbus::zvariant::{ObjectPath, OwnedObjectPath, Value};

use crate::arena::FrameSharedFn;
use crate::error::{Result, WaywiError};
use crate::subscription::{Subscription, SubscriptionSpec};

use super::super::client::{
    DBUS_SLOW_TIMEOUT, DbusActionLane, DbusActionReply, DbusClient, LaneActionSpec,
    validate_object_path,
};
use super::super::types::{Dbus, DbusBus};
use super::super::zvariant_helpers::{dict_bytes, dict_str_vec, dict_u8, dict_u32, get_all};

pub(crate) use agent::{NmSecretAgentWorker, PendingNmSecretMap};
pub(crate) use snapshot::NetworkManagerWorker;
use snapshot::{NmWorkerCache, list_saved_connections, parse_ssid_bytes, read_nm_snapshot_cached};
#[cfg(test)]
use snapshot::{classify_ap_security, is_ap_secured, parse_saved_connection};
pub use types::{
    HotspotOptions, NetworkManagerSnapshot, NmAccessPoint, NmActiveConnection, NmConnectivity,
    NmDeviceInfo, NmDeviceType, NmMetered, NmSavedConnection, NmSecretAgentEvent,
    NmSecretAgentReply, NmSecretAgentRequest, NmState, NmVpnState, NmWifiSecurity,
    WifiConnectOptions, WifiEnterpriseOptions,
};

pub(super) const NM_DEST: &str = "org.freedesktop.NetworkManager";
pub(super) const NM_PATH: &str = "/org/freedesktop/NetworkManager";
pub(super) const NM_SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";
pub(super) const NM_AGENT_MGR_PATH: &str = "/org/freedesktop/NetworkManager/AgentManager";
pub(super) const NM_SECRET_AGENT_PATH: &str = "/org/freedesktop/NetworkManager/SecretAgent";
pub(super) const NM_IFACE: &str = "org.freedesktop.NetworkManager";
pub(super) const NM_SETTINGS_IFACE: &str = "org.freedesktop.NetworkManager.Settings";
pub(super) const NM_SETTINGS_CONN_IFACE: &str =
    "org.freedesktop.NetworkManager.Settings.Connection";
pub(super) const NM_AGENT_MGR_IFACE: &str = "org.freedesktop.NetworkManager.AgentManager";
pub(super) const NM_DEVICE_IFACE: &str = "org.freedesktop.NetworkManager.Device";
pub(super) const NM_WIRELESS_IFACE: &str = "org.freedesktop.NetworkManager.Device.Wireless";
pub(super) const NM_AP_IFACE: &str = "org.freedesktop.NetworkManager.AccessPoint";
pub(super) const NM_ACTIVE_IFACE: &str = "org.freedesktop.NetworkManager.Connection.Active";
pub(super) const NM_VPN_IFACE: &str = "org.freedesktop.NetworkManager.VPN.Connection";
pub(super) const NM_IP4_IFACE: &str = "org.freedesktop.NetworkManager.IP4Config";
pub(super) const NM_WIFI_REFRESH_COOLDOWN: Duration = Duration::from_secs(2);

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
pub struct NetworkManagerClient<'a>(pub(crate) &'a DbusClient);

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

    /// Enables or disables mobile broadband (WWAN/cellular) radios via
    /// `org.freedesktop.NetworkManager.WwanEnabled`.
    pub fn set_wwan(&self, enabled: bool) -> Result<()> {
        self.0.set_property_zvariant(
            DbusBus::System,
            NM_DEST,
            NM_PATH,
            NM_IFACE,
            "WwanEnabled",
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
        slot.resolve(agent::PendingNmSecretReply::User(reply));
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

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::zvariant::OwnedValue;

    #[test]
    fn decodes_nm_enums_ssid_and_security() {
        assert_eq!(NmState::from_u32(70), NmState::ConnectedGlobal);
        assert_eq!(NmConnectivity::from_u32(4), NmConnectivity::Full);
        assert_eq!(NmMetered::from_u32(1), NmMetered::Yes);
        assert!(NmMetered::Yes.is_metered());
        assert!(NmMetered::GuessYes.is_metered());
        assert!(!NmMetered::No.is_metered());
        assert!(!NmMetered::GuessNo.is_metered());
        assert!(!NmMetered::Unknown.is_metered());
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

        // Verify exact official libnm NMSecretAgentError wire names.
        let user_c = agent::NmSecretAgentDbusError::UserCanceled("user".into());
        let agent_c = agent::NmSecretAgentDbusError::AgentCanceled("daemon".into());
        assert_eq!(
            zbus::DBusError::name(&user_c).as_str(),
            "org.freedesktop.NetworkManager.SecretAgent.UserCanceled"
        );
        assert_eq!(
            zbus::DBusError::name(&agent_c).as_str(),
            "org.freedesktop.NetworkManager.SecretAgent.AgentCanceled"
        );
    }
}

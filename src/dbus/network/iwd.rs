//! Standalone `iwd` (`net.connman.iwd`) wireless inspection, control, SoftAP, and interactive
//! passphrase agent over the system D-Bus.

mod agent;
mod types;

use std::collections::HashMap;

use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use crate::arena::FrameSharedFn;
use crate::error::{Result, WaywiError};
use crate::subscription::{Subscription, SubscriptionSpec};

use super::super::client::{
    DBUS_INTERACTIVE_TIMEOUT, DBUS_SLOW_TIMEOUT, DbusActionLane, DbusClient, DbusSharedBus,
    LaneActionSpec, connect_shared_bus, validate_object_path,
};
use super::super::types::{Dbus, DbusBus};
use super::super::worker::{DbusWorkerHandle, drain_ready_signals, map_bounded_concurrent};
use super::super::zvariant_helpers::{
    dict_bool, dict_object_path, dict_str, dict_str_vec, dict_u32,
};

pub(crate) use agent::{IwdAgentWorker, PendingIwdAgentMap};
pub use types::{
    IwdAccessPointState, IwdAdapter, IwdAgentEvent, IwdAgentReply, IwdAgentRequest, IwdDevice,
    IwdDeviceMode, IwdKnownNetwork, IwdNetwork, IwdSecurity, IwdSnapshot, IwdStationState,
};

pub(super) const IWD_DEST: &str = "net.connman.iwd";
pub(super) const IWD_AGENT_MGR_PATH: &str = "/net/connman/iwd";
pub(super) const IWD_AGENT_MGR_IFACE: &str = "net.connman.iwd.AgentManager";
pub(super) const IWD_AGENT_PATH: &str = "/org/waywi/IwdAgent";
const IWD_ADAPTER_IFACE: &str = "net.connman.iwd.Adapter";
const IWD_DEVICE_IFACE: &str = "net.connman.iwd.Device";
const IWD_STATION_IFACE: &str = "net.connman.iwd.Station";
const IWD_NETWORK_IFACE: &str = "net.connman.iwd.Network";
const IWD_KNOWN_NETWORK_IFACE: &str = "net.connman.iwd.KnownNetwork";
const IWD_AP_IFACE: &str = "net.connman.iwd.AccessPoint";

type ManagedObjects = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>>;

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
    /// answer passphrase and 802.1X credential requests via [`IwdClient::reply_agent`].
    pub fn iwd_agent<M: 'static>(map: impl Fn(IwdAgentEvent) -> M + 'static) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusIwdAgent {
                map: FrameSharedFn::new(map),
            },
        }
    }
}

/// Zero-cost domain handle for standalone `net.connman.iwd` operations.
#[derive(Clone, Copy)]
pub struct IwdClient<'a>(pub(crate) &'a DbusClient);

impl IwdClient<'_> {
    /// Returns the latest cached [`IwdSnapshot`] from an active [`Dbus::iwd`] subscription without
    /// issuing any D-Bus calls.
    #[must_use]
    pub fn cached_snapshot(&self) -> Option<IwdSnapshot> {
        self.0.cache.iwd.read().ok().and_then(|g| g.clone())
    }

    /// Queries `net.connman.iwd` synchronously for the current [`IwdSnapshot`].
    pub fn snapshot_blocking(&self) -> Result<IwdSnapshot> {
        let conn = self.0.async_connection(DbusBus::System)?;
        self.0.block_on_fast(
            "iwd.Snapshot",
            async move { read_iwd_snapshot(&conn).await },
        )
    }

    /// Powers a physical `net.connman.iwd.Adapter` on or off.
    pub fn set_adapter_powered(&self, adapter_path: &str, powered: bool) -> Result<()> {
        let path = validate_object_path(adapter_path, "iwd adapter path")?;
        self.set_iwd_property(path, IWD_ADAPTER_IFACE, "Powered", Value::from(powered))
    }

    /// Powers a `net.connman.iwd.Device` on or off.
    pub fn set_device_powered(&self, device_path: &str, powered: bool) -> Result<()> {
        let path = validate_object_path(device_path, "iwd device path")?;
        self.set_iwd_property(path, IWD_DEVICE_IFACE, "Powered", Value::from(powered))
    }

    /// Switches `net.connman.iwd.Device.Mode` (`station`, `ap`, or `ad-hoc`).
    pub fn set_device_mode(&self, device_path: &str, mode: IwdDeviceMode) -> Result<()> {
        let path = validate_object_path(device_path, "iwd device path")?;
        self.set_iwd_property(
            path,
            IWD_DEVICE_IFACE,
            "Mode",
            Value::from(mode.as_iwd_str()),
        )
    }

    /// Triggers a Wi-Fi scan via `net.connman.iwd.Station.Scan`.
    pub fn scan(&self, device_path: &str) -> Result<()> {
        let path = validate_object_path(device_path, "iwd station path")?;
        let dedup = format!("iwd:scan:{path}");
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::Iwd,
                DbusBus::System,
                "iwd.Station.Scan",
                path.clone(),
            )
            .with_dedup(dedup)
            .with_timeout(DBUS_SLOW_TIMEOUT),
            move |conn| async move {
                conn.call_method(
                    Some(IWD_DEST),
                    path.as_str(),
                    Some(IWD_STATION_IFACE),
                    "Scan",
                    &(),
                )
                .await
                .map_err(|e| WaywiError::DbusError(format!("iwd Station.Scan failed: {e}")))?;
                Ok(())
            },
        )
    }

    /// Connects to a visible `net.connman.iwd.Network` (`Network.Connect`).
    ///
    /// For secured networks without a saved profile, `iwd` will invoke the registered
    /// [`Dbus::iwd_agent`] to obtain the passphrase.
    pub fn connect_network(&self, network_path: &str) -> Result<()> {
        let path = validate_object_path(network_path, "iwd network path")?;
        let dedup = format!("iwd:connect:{path}");
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::Iwd,
                DbusBus::System,
                "iwd.Network.Connect",
                path.clone(),
            )
            .with_dedup(dedup)
            .with_timeout(DBUS_INTERACTIVE_TIMEOUT),
            move |conn| async move {
                conn.call_method(
                    Some(IWD_DEST),
                    path.as_str(),
                    Some(IWD_NETWORK_IFACE),
                    "Connect",
                    &(),
                )
                .await
                .map_err(|e| WaywiError::DbusError(format!("iwd Network.Connect failed: {e}")))?;
                Ok(())
            },
        )
    }

    /// Connects to a hidden SSID on `device_path` (`Station.ConnectHiddenNetwork`).
    pub fn connect_hidden_network(&self, device_path: &str, ssid: &str) -> Result<()> {
        let path = validate_object_path(device_path, "iwd station path")?;
        if ssid.trim().is_empty() {
            return Err(WaywiError::DbusError(
                "iwd Station.ConnectHiddenNetwork requires a non-empty SSID".into(),
            ));
        }
        let ssid_owned = ssid.to_owned();
        let target = format!("{path}#{ssid_owned}");
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::Iwd,
                DbusBus::System,
                "iwd.Station.ConnectHiddenNetwork",
                target,
            )
            .with_timeout(DBUS_INTERACTIVE_TIMEOUT),
            move |conn| async move {
                conn.call_method(
                    Some(IWD_DEST),
                    path.as_str(),
                    Some(IWD_STATION_IFACE),
                    "ConnectHiddenNetwork",
                    &(ssid_owned.as_str(),),
                )
                .await
                .map_err(|e| {
                    WaywiError::DbusError(format!("iwd Station.ConnectHiddenNetwork failed: {e}"))
                })?;
                Ok(())
            },
        )
    }

    /// Disconnects the active Wi-Fi association on `device_path` (`Station.Disconnect`).
    pub fn disconnect(&self, device_path: &str) -> Result<()> {
        let path = validate_object_path(device_path, "iwd station path")?;
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::Iwd,
                DbusBus::System,
                "iwd.Station.Disconnect",
                path.clone(),
            ),
            move |conn| async move {
                conn.call_method(
                    Some(IWD_DEST),
                    path.as_str(),
                    Some(IWD_STATION_IFACE),
                    "Disconnect",
                    &(),
                )
                .await
                .map_err(|e| {
                    WaywiError::DbusError(format!("iwd Station.Disconnect failed: {e}"))
                })?;
                Ok(())
            },
        )
    }

    /// Deletes a saved profile (`net.connman.iwd.KnownNetwork.Forget`).
    pub fn forget_known_network(&self, known_network_path: &str) -> Result<()> {
        let path = validate_object_path(known_network_path, "iwd known network path")?;
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::Iwd,
                DbusBus::System,
                "iwd.KnownNetwork.Forget",
                path.clone(),
            ),
            move |conn| async move {
                conn.call_method(
                    Some(IWD_DEST),
                    path.as_str(),
                    Some(IWD_KNOWN_NETWORK_IFACE),
                    "Forget",
                    &(),
                )
                .await
                .map_err(|e| {
                    WaywiError::DbusError(format!("iwd KnownNetwork.Forget failed: {e}"))
                })?;
                Ok(())
            },
        )
    }

    /// Updates `net.connman.iwd.KnownNetwork.AutoConnect`.
    pub fn set_known_auto_connect(&self, known_network_path: &str, enabled: bool) -> Result<()> {
        let path = validate_object_path(known_network_path, "iwd known network path")?;
        self.set_iwd_property(
            path,
            IWD_KNOWN_NETWORK_IFACE,
            "AutoConnect",
            Value::from(enabled),
        )
    }

    /// Starts a SoftAP hotspot (`net.connman.iwd.AccessPoint.Start(ssid, passphrase)`).
    pub fn start_ap(&self, device_path: &str, ssid: &str, passphrase: &str) -> Result<()> {
        let path = validate_object_path(device_path, "iwd access point path")?;
        if ssid.trim().is_empty() {
            return Err(WaywiError::DbusError(
                "iwd AccessPoint.Start requires a non-empty SSID".into(),
            ));
        }
        let ssid_owned = ssid.to_owned();
        let pass_owned = passphrase.to_owned();
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::Iwd,
                DbusBus::System,
                "iwd.AccessPoint.Start",
                path.clone(),
            )
            .with_timeout(DBUS_SLOW_TIMEOUT),
            move |conn| async move {
                conn.call_method(
                    Some(IWD_DEST),
                    path.as_str(),
                    Some(IWD_AP_IFACE),
                    "Start",
                    &(ssid_owned.as_str(), pass_owned.as_str()),
                )
                .await
                .map_err(|e| WaywiError::DbusError(format!("iwd AccessPoint.Start failed: {e}")))?;
                Ok(())
            },
        )
    }

    /// Stops an active SoftAP hotspot (`net.connman.iwd.AccessPoint.Stop`).
    pub fn stop_ap(&self, device_path: &str) -> Result<()> {
        let path = validate_object_path(device_path, "iwd access point path")?;
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::Iwd,
                DbusBus::System,
                "iwd.AccessPoint.Stop",
                path.clone(),
            ),
            move |conn| async move {
                conn.call_method(
                    Some(IWD_DEST),
                    path.as_str(),
                    Some(IWD_AP_IFACE),
                    "Stop",
                    &(),
                )
                .await
                .map_err(|e| WaywiError::DbusError(format!("iwd AccessPoint.Stop failed: {e}")))?;
                Ok(())
            },
        )
    }

    /// Replies to a pending [`IwdAgentRequest`] emitted by [`Dbus::iwd_agent`].
    pub fn reply_agent(&self, request_id: u64, reply: IwdAgentReply) -> Result<()> {
        let slot = self
            .0
            .iwd_agent_pending
            .lock()
            .map_err(|_| WaywiError::DbusError("iwd agent pending lock poisoned".into()))?
            .remove(&request_id)
            .ok_or_else(|| {
                WaywiError::DbusError(format!("no pending iwd agent request with id {request_id}"))
            })?;
        slot.resolve(reply);
        Ok(())
    }

    fn set_iwd_property(
        &self,
        path: String,
        interface: &'static str,
        property: &'static str,
        value: Value<'static>,
    ) -> Result<()> {
        let coalesce = format!("iwd:{path}:{interface}:{property}");
        let op = format!("{interface}.{property}");
        self.0.submit_lane_action(
            LaneActionSpec::fast(DbusActionLane::Iwd, DbusBus::System, op, path.clone())
                .with_coalesce(coalesce),
            move |conn| async move {
                conn.call_method(
                    Some(IWD_DEST),
                    path.as_str(),
                    Some("org.freedesktop.DBus.Properties"),
                    "Set",
                    &(interface, property, value),
                )
                .await
                .map_err(|e| {
                    WaywiError::DbusError(format!("{interface}.{property} Set failed: {e}"))
                })?;
                Ok(())
            },
        )
    }
}

pub(crate) async fn read_iwd_snapshot(conn: &zbus::Connection) -> Result<IwdSnapshot> {
    let reply = conn
        .call_method(
            Some(IWD_DEST),
            "/",
            Some("org.freedesktop.DBus.ObjectManager"),
            "GetManagedObjects",
            &(),
        )
        .await
        .map_err(|e| WaywiError::DbusError(format!("iwd GetManagedObjects failed: {e}")))?;
    let objects: ManagedObjects = reply
        .body()
        .deserialize()
        .map_err(|e| WaywiError::DbusError(e.to_string()))?;

    let station_paths: Vec<String> = objects
        .iter()
        .filter(|(_, ifaces)| ifaces.contains_key(IWD_STATION_IFACE))
        .map(|(path, _)| path.to_string())
        .collect();

    let ordered_lists = map_bounded_concurrent(station_paths, 8, |station_path| {
        let c = conn.clone();
        async move {
            let reply = c
                .call_method(
                    Some(IWD_DEST),
                    station_path.as_str(),
                    Some(IWD_STATION_IFACE),
                    "GetOrderedNetworks",
                    &(),
                )
                .await
                .ok()?;
            reply
                .body()
                .deserialize::<Vec<(OwnedObjectPath, i16)>>()
                .ok()
        }
    })
    .await;

    let mut rssi_map: HashMap<String, i16> = HashMap::new();
    for entries in ordered_lists.into_iter().flatten() {
        for (net_path, raw_hundredths_dbm) in entries {
            rssi_map.insert(net_path.to_string(), raw_hundredths_dbm / 100);
        }
    }

    Ok(parse_iwd_objects(&objects, &rssi_map))
}

pub(crate) fn parse_iwd_objects(
    objects: &ManagedObjects,
    rssi_dbm_by_network: &HashMap<String, i16>,
) -> IwdSnapshot {
    let mut adapters = Vec::new();
    let mut devices = Vec::new();
    let mut networks = Vec::new();
    let mut known_networks = Vec::new();

    for (obj_path, ifaces) in objects {
        let path = obj_path.to_string();

        if let Some(props) = ifaces.get(IWD_ADAPTER_IFACE) {
            adapters.push(IwdAdapter {
                path: path.clone(),
                name: dict_str(props, "Name").unwrap_or_default(),
                powered: dict_bool(props, "Powered").unwrap_or(false),
                vendor: dict_str(props, "Vendor").filter(|s| !s.is_empty()),
                model: dict_str(props, "Model").filter(|s| !s.is_empty()),
                supported_modes: dict_str_vec(props, "SupportedModes"),
            });
        }

        if let Some(dev_props) = ifaces.get(IWD_DEVICE_IFACE) {
            let station = ifaces.get(IWD_STATION_IFACE);
            let ap = ifaces
                .get(IWD_AP_IFACE)
                .map(|ap_props| IwdAccessPointState {
                    started: dict_bool(ap_props, "Started").unwrap_or(false),
                    name: dict_str(ap_props, "Name").filter(|s| !s.is_empty()),
                    frequency_mhz: dict_u32(ap_props, "Frequency"),
                    has_clients: dict_bool(ap_props, "HasClients").unwrap_or(false),
                });
            devices.push(IwdDevice {
                path: path.clone(),
                adapter_path: dict_object_path(dev_props, "Adapter").unwrap_or_default(),
                name: dict_str(dev_props, "Name").unwrap_or_default(),
                address: dict_str(dev_props, "Address").unwrap_or_default(),
                powered: dict_bool(dev_props, "Powered").unwrap_or(false),
                mode: IwdDeviceMode::from_iwd_str(
                    dict_str(dev_props, "Mode").as_deref().unwrap_or("station"),
                ),
                station_state: station.map(|st| {
                    IwdStationState::from_iwd_str(
                        dict_str(st, "State").as_deref().unwrap_or("disconnected"),
                    )
                }),
                scanning: station
                    .and_then(|st| dict_bool(st, "Scanning"))
                    .unwrap_or(false),
                connected_network_path: station
                    .and_then(|st| dict_object_path(st, "ConnectedNetwork")),
                access_point: ap,
            });
        }

        if let Some(net_props) = ifaces.get(IWD_NETWORK_IFACE) {
            networks.push(IwdNetwork {
                path: path.clone(),
                device_path: dict_object_path(net_props, "Device").unwrap_or_default(),
                ssid: dict_str(net_props, "Name").unwrap_or_default(),
                security: IwdSecurity::from_iwd_str(
                    dict_str(net_props, "Type").as_deref().unwrap_or("open"),
                ),
                connected: dict_bool(net_props, "Connected").unwrap_or(false),
                signal_dbm: rssi_dbm_by_network.get(&path).copied(),
                known_network_path: dict_object_path(net_props, "KnownNetwork"),
            });
        }

        if let Some(known_props) = ifaces.get(IWD_KNOWN_NETWORK_IFACE) {
            known_networks.push(IwdKnownNetwork {
                path,
                ssid: dict_str(known_props, "Name").unwrap_or_default(),
                security: IwdSecurity::from_iwd_str(
                    dict_str(known_props, "Type").as_deref().unwrap_or("open"),
                ),
                hidden: dict_bool(known_props, "Hidden").unwrap_or(false),
                auto_connect: dict_bool(known_props, "AutoConnect").unwrap_or(true),
                last_connected_time: dict_str(known_props, "LastConnectedTime")
                    .filter(|s| !s.is_empty()),
            });
        }
    }

    adapters.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.path.cmp(&b.path)));
    devices.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.path.cmp(&b.path)));
    networks.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then_with(|| {
                b.signal_dbm
                    .unwrap_or(i16::MIN)
                    .cmp(&a.signal_dbm.unwrap_or(i16::MIN))
            })
            .then_with(|| a.ssid.cmp(&b.ssid))
    });
    known_networks.sort_by(|a, b| a.ssid.cmp(&b.ssid).then_with(|| a.path.cmp(&b.path)));

    IwdSnapshot {
        adapters,
        devices,
        networks,
        known_networks,
    }
}

pub(crate) struct IwdWorker(#[allow(dead_code)] DbusWorkerHandle);

impl IwdWorker {
    pub(crate) fn spawn(
        sender: calloop::channel::Sender<IwdSnapshot>,
        shared: DbusSharedBus,
    ) -> Self {
        Self(DbusWorkerHandle::spawn("waywi-dbus-iwd", move |stop_sig| {
            let Ok(conn) = connect_shared_bus(DbusBus::System, &shared) else {
                return;
            };
            futures_lite::future::block_on(async move {
                let mut last: Option<IwdSnapshot> = None;
                if let Ok(snap) = read_iwd_snapshot(&conn).await {
                    last = Some(snap.clone());
                    let _ = sender.send(snap);
                }

                let Ok(rule) = zbus::MatchRule::builder()
                    .msg_type(zbus::message::Type::Signal)
                    .sender(IWD_DEST)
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
                    let Some(Some(Ok(_))) = next_msg else {
                        break;
                    };
                    let stream_closed = drain_ready_signals(&mut stream).await;
                    if stop_sig.is_stopped() {
                        break;
                    }
                    if let Ok(snap) = read_iwd_snapshot(&conn).await
                        && last.as_ref() != Some(&snap)
                    {
                        last = Some(snap.clone());
                        let _ = sender.send(snap);
                    }
                    if stream_closed {
                        break;
                    }
                }
            });
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::zvariant::ObjectPath;

    #[test]
    fn parses_iwd_object_graph_signal_dbm_and_agent_slot_cancellation() {
        let mut objects: ManagedObjects = HashMap::new();

        let adapter_path = OwnedObjectPath::try_from("/net/connman/iwd/0").unwrap();
        let mut adapter_props = HashMap::new();
        adapter_props.insert(
            "Name".to_owned(),
            OwnedValue::try_from(Value::from("phy0")).unwrap(),
        );
        adapter_props.insert("Powered".to_owned(), OwnedValue::from(true));
        let mut adapter_ifaces = HashMap::new();
        adapter_ifaces.insert(IWD_ADAPTER_IFACE.to_owned(), adapter_props);
        objects.insert(adapter_path.clone(), adapter_ifaces);

        let dev_path = OwnedObjectPath::try_from("/net/connman/iwd/0/4").unwrap();
        let mut dev_props = HashMap::new();
        dev_props.insert(
            "Adapter".to_owned(),
            OwnedValue::try_from(Value::from(ObjectPath::from_str_unchecked(
                "/net/connman/iwd/0",
            )))
            .unwrap(),
        );
        dev_props.insert(
            "Name".to_owned(),
            OwnedValue::try_from(Value::from("wlan0")).unwrap(),
        );
        dev_props.insert("Powered".to_owned(), OwnedValue::from(true));
        dev_props.insert(
            "Mode".to_owned(),
            OwnedValue::try_from(Value::from("station")).unwrap(),
        );
        let mut st_props = HashMap::new();
        st_props.insert(
            "State".to_owned(),
            OwnedValue::try_from(Value::from("connected")).unwrap(),
        );
        st_props.insert("Scanning".to_owned(), OwnedValue::from(false));
        let mut dev_ifaces = HashMap::new();
        dev_ifaces.insert(IWD_DEVICE_IFACE.to_owned(), dev_props);
        dev_ifaces.insert(IWD_STATION_IFACE.to_owned(), st_props);
        objects.insert(dev_path, dev_ifaces);

        let net_path = OwnedObjectPath::try_from("/net/connman/iwd/0/4/686f6d65_psk").unwrap();
        let mut net_props = HashMap::new();
        net_props.insert(
            "Name".to_owned(),
            OwnedValue::try_from(Value::from("HomeWiFi")).unwrap(),
        );
        net_props.insert(
            "Type".to_owned(),
            OwnedValue::try_from(Value::from("psk")).unwrap(),
        );
        net_props.insert("Connected".to_owned(), OwnedValue::from(true));
        let mut net_ifaces = HashMap::new();
        net_ifaces.insert(IWD_NETWORK_IFACE.to_owned(), net_props);
        objects.insert(net_path, net_ifaces);

        let mut rssi = HashMap::new();
        rssi.insert("/net/connman/iwd/0/4/686f6d65_psk".to_owned(), -54i16);

        let snap = parse_iwd_objects(&objects, &rssi);
        assert_eq!(snap.adapters.len(), 1);
        assert_eq!(snap.adapters[0].name, "phy0");
        assert_eq!(snap.devices.len(), 1);
        assert_eq!(
            snap.devices[0].station_state,
            Some(IwdStationState::Connected)
        );
        assert_eq!(snap.networks.len(), 1);
        assert_eq!(snap.networks[0].ssid, "HomeWiFi");
        assert_eq!(snap.networks[0].security, IwdSecurity::Psk);
        assert_eq!(snap.networks[0].signal_dbm, Some(-54));

        // Verify agent cancel_all resolves pending slots without blocking.
        let pending: PendingIwdAgentMap =
            std::sync::Arc::new(std::sync::Mutex::new(HashMap::new()));
        let slot = std::sync::Arc::new(super::super::super::worker::AsyncReplySlot::new());
        pending
            .lock()
            .unwrap()
            .insert(42, std::sync::Arc::clone(&slot));
        agent::cancel_all_iwd_agent_slots(&pending);
        assert_eq!(
            futures_lite::future::block_on(slot.wait()),
            Some(IwdAgentReply::Cancelled)
        );

        // Verify exact official iwd wire error name (`net.connman.iwd.Agent.Error.Canceled`).
        let cancel_err = agent::IwdAgentDbusError::Canceled("Canceled by user".into());
        assert_eq!(
            zbus::DBusError::name(&cancel_err).as_str(),
            "net.connman.iwd.Agent.Error.Canceled"
        );
    }
}

//! `systemd-networkd` (`org.freedesktop.network1`) link state observation and control on the
//! system D-Bus.

use std::collections::HashMap;

use zbus::zvariant::{OwnedObjectPath, OwnedValue};

use crate::arena::FrameSharedFn;
use crate::error::{Result, WaywiError};
use crate::subscription::{Subscription, SubscriptionSpec};

use super::super::client::{
    DBUS_SLOW_TIMEOUT, DbusActionLane, DbusClient, DbusSharedBus, LaneActionSpec,
};
use super::super::types::{Dbus, DbusBus};
use super::super::worker::{ServiceWatchWorker, map_bounded_concurrent};
use super::super::zvariant_helpers::{dict_str, get_all};

const NETWORKD_DEST: &str = "org.freedesktop.network1";
const NETWORKD_PATH: &str = "/org/freedesktop/network1";
const NETWORKD_MGR_IFACE: &str = "org.freedesktop.network1.Manager";
const NETWORKD_LINK_IFACE: &str = "org.freedesktop.network1.Link";

/// Global or per-link `OnlineState` reported by `org.freedesktop.network1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum NetworkdOnlineState {
    #[default]
    Unknown,
    Offline,
    Partial,
    Online,
}

impl NetworkdOnlineState {
    #[must_use]
    pub fn from_networkd_str(s: &str) -> Self {
        match s {
            "offline" => Self::Offline,
            "partial" => Self::Partial,
            "online" => Self::Online,
            _ => Self::Unknown,
        }
    }
}

/// `OperationalState` reported by `org.freedesktop.network1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum NetworkdOperationalState {
    #[default]
    Unknown,
    Missing,
    Off,
    NoCarrier,
    Dormant,
    DegradedCarrier,
    Carrier,
    Degraded,
    Enslaved,
    Routable,
}

impl NetworkdOperationalState {
    #[must_use]
    pub fn from_networkd_str(s: &str) -> Self {
        match s {
            "missing" => Self::Missing,
            "off" => Self::Off,
            "no-carrier" => Self::NoCarrier,
            "dormant" => Self::Dormant,
            "degraded-carrier" => Self::DegradedCarrier,
            "carrier" => Self::Carrier,
            "degraded" => Self::Degraded,
            "enslaved" => Self::Enslaved,
            "routable" => Self::Routable,
            _ => Self::Unknown,
        }
    }
}

/// `CarrierState` reported by `org.freedesktop.network1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum NetworkdCarrierState {
    #[default]
    Unknown,
    Off,
    NoCarrier,
    Dormant,
    DegradedCarrier,
    Carrier,
    Enslaved,
}

impl NetworkdCarrierState {
    #[must_use]
    pub fn from_networkd_str(s: &str) -> Self {
        match s {
            "off" => Self::Off,
            "no-carrier" => Self::NoCarrier,
            "dormant" => Self::Dormant,
            "degraded-carrier" => Self::DegradedCarrier,
            "carrier" => Self::Carrier,
            "enslaved" => Self::Enslaved,
            _ => Self::Unknown,
        }
    }
}

/// `AddressState` / `IPv4AddressState` / `IPv6AddressState` reported by `org.freedesktop.network1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum NetworkdAddressState {
    #[default]
    Unknown,
    Off,
    Degraded,
    Routable,
}

impl NetworkdAddressState {
    #[must_use]
    pub fn from_networkd_str(s: &str) -> Self {
        match s {
            "off" => Self::Off,
            "degraded" => Self::Degraded,
            "routable" => Self::Routable,
            _ => Self::Unknown,
        }
    }
}

/// Per-link `AdministrativeState` reported by `org.freedesktop.network1.Link`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum NetworkdAdminState {
    #[default]
    Unknown,
    Pending,
    Failed,
    Configuring,
    Configured,
    Unmanaged,
    Lingering,
    Initialized,
}

impl NetworkdAdminState {
    #[must_use]
    pub fn from_networkd_str(s: &str) -> Self {
        match s {
            "pending" => Self::Pending,
            "failed" => Self::Failed,
            "configuring" => Self::Configuring,
            "configured" => Self::Configured,
            "unmanaged" => Self::Unmanaged,
            "lingering" => Self::Lingering,
            "initialized" => Self::Initialized,
            _ => Self::Unknown,
        }
    }
}

/// Snapshot of a single network link managed or observed by `systemd-networkd`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NetworkdLink {
    pub ifindex: i32,
    pub name: String,
    pub path: String,
    pub operational_state: NetworkdOperationalState,
    pub carrier_state: NetworkdCarrierState,
    pub address_state: NetworkdAddressState,
    pub ipv4_address_state: NetworkdAddressState,
    pub ipv6_address_state: NetworkdAddressState,
    pub online_state: NetworkdOnlineState,
    pub administrative_state: NetworkdAdminState,
}

/// Global and per-link state snapshot from `org.freedesktop.network1`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NetworkdSnapshot {
    pub operational_state: NetworkdOperationalState,
    pub carrier_state: NetworkdCarrierState,
    pub address_state: NetworkdAddressState,
    pub ipv4_address_state: NetworkdAddressState,
    pub ipv6_address_state: NetworkdAddressState,
    pub online_state: NetworkdOnlineState,
    pub links: Vec<NetworkdLink>,
}

impl NetworkdSnapshot {
    /// Looks up a link by interface name (e.g. `"eth0"` or `"wlan0"`).
    #[must_use]
    pub fn link_by_name(&self, name: &str) -> Option<&NetworkdLink> {
        self.links.iter().find(|l| l.name == name)
    }
}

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

/// Zero-cost domain handle for `systemd-networkd` (`org.freedesktop.network1`) queries and actions.
#[derive(Clone, Copy)]
pub struct NetworkdClient<'a>(pub(crate) &'a DbusClient);

impl NetworkdClient<'_> {
    /// Returns the latest cached [`NetworkdSnapshot`] from an active [`Dbus::networkd`]
    /// subscription without issuing any D-Bus calls.
    #[must_use]
    pub fn cached_snapshot(&self) -> Option<NetworkdSnapshot> {
        self.0.cache.networkd.read().ok().and_then(|g| g.clone())
    }

    /// Queries `org.freedesktop.network1` synchronously for the current [`NetworkdSnapshot`].
    pub fn snapshot_blocking(&self) -> Result<NetworkdSnapshot> {
        let conn = self.0.async_connection(DbusBus::System)?;
        self.0.block_on_fast("network1.Snapshot", async move {
            read_networkd_snapshot(&conn).await
        })
    }

    /// Reloads `.network` and `.netdev` configuration files (`Manager.Reload`).
    pub fn reload(&self) -> Result<()> {
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::System,
                DbusBus::System,
                "network1.Manager.Reload",
                NETWORKD_PATH,
            )
            .with_dedup("network1:reload")
            .with_timeout(DBUS_SLOW_TIMEOUT),
            move |conn| async move {
                conn.call_method(
                    Some(NETWORKD_DEST),
                    NETWORKD_PATH,
                    Some(NETWORKD_MGR_IFACE),
                    "Reload",
                    &(),
                )
                .await
                .map_err(|e| WaywiError::DbusError(format!("network1.Reload failed: {e}")))?;
                Ok(())
            },
        )
    }

    /// Reconfigures a specific interface (`Manager.ReconfigureLink(ifindex)`).
    pub fn reconfigure_link(&self, ifindex: i32) -> Result<()> {
        self.call_link_method("ReconfigureLink", ifindex)
    }

    /// Renews dynamic DHCP/RA leases on `ifindex` (`Manager.RenewLink(ifindex)`).
    pub fn renew_link(&self, ifindex: i32) -> Result<()> {
        self.call_link_method("RenewLink", ifindex)
    }

    /// Forces DHCP/RA lease renewal on `ifindex` (`Manager.ForceRenewLink(ifindex)`).
    pub fn force_renew_link(&self, ifindex: i32) -> Result<()> {
        self.call_link_method("ForceRenewLink", ifindex)
    }

    /// Reverts runtime DNS overrides on `ifindex` (`Manager.RevertLinkDNS(ifindex)`).
    pub fn revert_link_dns(&self, ifindex: i32) -> Result<()> {
        self.call_link_method("RevertLinkDNS", ifindex)
    }

    /// Reverts runtime NTP overrides on `ifindex` (`Manager.RevertLinkNTP(ifindex)`).
    pub fn revert_link_ntp(&self, ifindex: i32) -> Result<()> {
        self.call_link_method("RevertLinkNTP", ifindex)
    }

    fn call_link_method(&self, method: &'static str, ifindex: i32) -> Result<()> {
        if ifindex <= 0 {
            return Err(WaywiError::DbusError(format!(
                "network1.{method} requires a positive interface index, got {ifindex}"
            )));
        }
        let op = format!("network1.Manager.{method}");
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::System,
                DbusBus::System,
                op,
                ifindex.to_string(),
            )
            .with_timeout(DBUS_SLOW_TIMEOUT),
            move |conn| async move {
                conn.call_method(
                    Some(NETWORKD_DEST),
                    NETWORKD_PATH,
                    Some(NETWORKD_MGR_IFACE),
                    method,
                    &(ifindex,),
                )
                .await
                .map_err(|e| {
                    WaywiError::DbusError(format!("network1.{method}({ifindex}) failed: {e}"))
                })?;
                Ok(())
            },
        )
    }
}

pub(crate) fn spawn_networkd_worker(
    sender: calloop::channel::Sender<NetworkdSnapshot>,
    shared: DbusSharedBus,
) -> ServiceWatchWorker {
    ServiceWatchWorker::spawn(
        DbusBus::System,
        "waywi-dbus-networkd",
        Some(NETWORKD_DEST),
        None,
        sender,
        shared,
        |conn| async move { read_networkd_snapshot(&conn).await.ok() },
    )
}

async fn read_networkd_snapshot(conn: &zbus::Connection) -> Result<NetworkdSnapshot> {
    let mgr_props = get_all(conn, NETWORKD_DEST, NETWORKD_PATH, NETWORKD_MGR_IFACE).await?;
    let links_reply = conn
        .call_method(
            Some(NETWORKD_DEST),
            NETWORKD_PATH,
            Some(NETWORKD_MGR_IFACE),
            "ListLinks",
            &(),
        )
        .await
        .map_err(|e| WaywiError::DbusError(format!("network1.ListLinks failed: {e}")))?;
    let raw_links: Vec<(i32, String, OwnedObjectPath)> = links_reply
        .body()
        .deserialize()
        .map_err(|e| WaywiError::DbusError(e.to_string()))?;

    let mut links = map_bounded_concurrent(raw_links, 8, |(ifindex, name, path)| {
        let c = conn.clone();
        async move {
            let path_str = path.to_string();
            let props = get_all(&c, NETWORKD_DEST, &path_str, NETWORKD_LINK_IFACE)
                .await
                .unwrap_or_default();
            parse_networkd_link(ifindex, name, path_str, &props)
        }
    })
    .await;
    links.sort_by_key(|l| l.ifindex);

    Ok(parse_networkd_manager(&mgr_props, links))
}

fn parse_networkd_manager(
    props: &HashMap<String, OwnedValue>,
    links: Vec<NetworkdLink>,
) -> NetworkdSnapshot {
    NetworkdSnapshot {
        operational_state: NetworkdOperationalState::from_networkd_str(
            dict_str(props, "OperationalState").as_deref().unwrap_or(""),
        ),
        carrier_state: NetworkdCarrierState::from_networkd_str(
            dict_str(props, "CarrierState").as_deref().unwrap_or(""),
        ),
        address_state: NetworkdAddressState::from_networkd_str(
            dict_str(props, "AddressState").as_deref().unwrap_or(""),
        ),
        ipv4_address_state: NetworkdAddressState::from_networkd_str(
            dict_str(props, "IPv4AddressState").as_deref().unwrap_or(""),
        ),
        ipv6_address_state: NetworkdAddressState::from_networkd_str(
            dict_str(props, "IPv6AddressState").as_deref().unwrap_or(""),
        ),
        online_state: NetworkdOnlineState::from_networkd_str(
            dict_str(props, "OnlineState").as_deref().unwrap_or(""),
        ),
        links,
    }
}

fn parse_networkd_link(
    ifindex: i32,
    name: String,
    path: String,
    props: &HashMap<String, OwnedValue>,
) -> NetworkdLink {
    NetworkdLink {
        ifindex,
        name,
        path,
        operational_state: NetworkdOperationalState::from_networkd_str(
            dict_str(props, "OperationalState").as_deref().unwrap_or(""),
        ),
        carrier_state: NetworkdCarrierState::from_networkd_str(
            dict_str(props, "CarrierState").as_deref().unwrap_or(""),
        ),
        address_state: NetworkdAddressState::from_networkd_str(
            dict_str(props, "AddressState").as_deref().unwrap_or(""),
        ),
        ipv4_address_state: NetworkdAddressState::from_networkd_str(
            dict_str(props, "IPv4AddressState").as_deref().unwrap_or(""),
        ),
        ipv6_address_state: NetworkdAddressState::from_networkd_str(
            dict_str(props, "IPv6AddressState").as_deref().unwrap_or(""),
        ),
        online_state: NetworkdOnlineState::from_networkd_str(
            dict_str(props, "OnlineState").as_deref().unwrap_or(""),
        ),
        administrative_state: NetworkdAdminState::from_networkd_str(
            dict_str(props, "AdministrativeState")
                .as_deref()
                .unwrap_or(""),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::zvariant::Value;

    #[test]
    fn parses_networkd_manager_and_link_states() {
        let mut link_props = HashMap::new();
        link_props.insert(
            "OperationalState".to_owned(),
            OwnedValue::try_from(Value::from("routable")).unwrap(),
        );
        link_props.insert(
            "CarrierState".to_owned(),
            OwnedValue::try_from(Value::from("carrier")).unwrap(),
        );
        link_props.insert(
            "AddressState".to_owned(),
            OwnedValue::try_from(Value::from("routable")).unwrap(),
        );
        link_props.insert(
            "OnlineState".to_owned(),
            OwnedValue::try_from(Value::from("online")).unwrap(),
        );
        link_props.insert(
            "AdministrativeState".to_owned(),
            OwnedValue::try_from(Value::from("configured")).unwrap(),
        );

        let link = parse_networkd_link(
            2,
            "eth0".to_owned(),
            "/org/freedesktop/network1/link/_2".to_owned(),
            &link_props,
        );
        assert_eq!(link.operational_state, NetworkdOperationalState::Routable);
        assert_eq!(link.carrier_state, NetworkdCarrierState::Carrier);
        assert_eq!(link.administrative_state, NetworkdAdminState::Configured);

        let mut mgr_props = HashMap::new();
        mgr_props.insert(
            "OnlineState".to_owned(),
            OwnedValue::try_from(Value::from("partial")).unwrap(),
        );
        mgr_props.insert(
            "OperationalState".to_owned(),
            OwnedValue::try_from(Value::from("degraded")).unwrap(),
        );
        let snap = parse_networkd_manager(&mgr_props, vec![link]);
        assert_eq!(snap.online_state, NetworkdOnlineState::Partial);
        assert_eq!(snap.operational_state, NetworkdOperationalState::Degraded);
        assert_eq!(snap.link_by_name("eth0").map(|l| l.ifindex), Some(2));
    }
}

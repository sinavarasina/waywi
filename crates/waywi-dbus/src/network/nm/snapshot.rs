use std::collections::HashMap;
use std::time::Instant;

use zbus::zvariant::{OwnedValue, Value};

use waywi_core::error::Result;

use super::super::super::client::{DbusSharedBus, connect_shared_bus};
use super::super::super::types::DbusBus;
use super::super::super::worker::{DbusWorkerHandle, map_bounded_concurrent};
use super::super::super::zvariant_helpers::{
    dict_bool, dict_bytes, dict_object_path, dict_str, dict_str_vec, dict_u8, dict_u32, get_all,
    unwrap_value,
};
use super::types::{
    NetworkManagerSnapshot, NmAccessPoint, NmActiveConnection, NmConnectivity, NmDeviceInfo,
    NmDeviceType, NmMetered, NmSavedConnection, NmState, NmVpnState, NmWifiSecurity,
};
use super::{
    NM_ACTIVE_IFACE, NM_AP_IFACE, NM_DEST, NM_DEVICE_IFACE, NM_IFACE, NM_IP4_IFACE, NM_PATH,
    NM_SETTINGS_CONN_IFACE, NM_SETTINGS_IFACE, NM_SETTINGS_PATH, NM_VPN_IFACE,
    NM_WIFI_REFRESH_COOLDOWN, NM_WIRELESS_IFACE,
};

pub(super) async fn list_saved_connections(
    conn: &zbus::Connection,
) -> Result<Vec<NmSavedConnection>> {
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
        let fetched = map_bounded_concurrent(ap_paths, 8, |ap_path| async move {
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
        metered: NmMetered::from_u32(dict_u32(root, "Metered").unwrap_or(0)),
        networking_enabled: dict_bool(root, "NetworkingEnabled").unwrap_or(false),
        wireless_enabled: dict_bool(root, "WirelessEnabled").unwrap_or(false),
        wireless_hardware_enabled: dict_bool(root, "WirelessHardwareEnabled").unwrap_or(false),
        wwan_enabled: dict_bool(root, "WwanEnabled").unwrap_or(false),
        wwan_hardware_enabled: dict_bool(root, "WwanHardwareEnabled").unwrap_or(false),
        primary_connection_type: dict_str(root, "PrimaryConnectionType").filter(|s| !s.is_empty()),
        primary_connection_id: primary_id,
        devices,
        active_connections,
        access_points,
        saved_connections,
    }
}

#[derive(Default)]
pub(super) struct NmWorkerCache {
    saved_connections: Vec<NmSavedConnection>,
    access_points: Vec<NmAccessPoint>,
    last_settings_fetch: Option<Instant>,
    last_ap_fetch: Option<Instant>,
}

pub(super) async fn read_nm_snapshot_cached(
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
    let active_results = map_bounded_concurrent(active_paths, 8, |path| async move {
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
    let device_results = map_bounded_concurrent(device_paths, 8, |dev_path| async move {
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

pub struct NetworkManagerWorker {
    _handle: DbusWorkerHandle,
}

impl NetworkManagerWorker {
    pub fn spawn(
        sender: calloop::channel::Sender<NetworkManagerSnapshot>,
        shared: DbusSharedBus,
    ) -> Self {
        Self {
            _handle: DbusWorkerHandle::spawn("waywi-dbus-nm", move |stop_sig| {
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

                        if let Ok(snap) = read_nm_snapshot_cached(
                            &conn,
                            &mut cache,
                            refresh_settings,
                            refresh_aps,
                        )
                        .await
                            && last_snap.as_ref() != Some(&snap)
                        {
                            last_snap = Some(snap.clone());
                            let _ = sender.send(snap);
                        }
                    }
                });
            }),
        }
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

impl std::fmt::Debug for NetworkManagerWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetworkManagerWorker")
            .finish_non_exhaustive()
    }
}

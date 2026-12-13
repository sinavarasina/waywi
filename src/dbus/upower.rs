//! UPower battery, dual-battery, charge-threshold (UPower 1.91+), peripheral, AC line,
//! lid-switch, and keyboard backlight integration (`org.freedesktop.UPower`).

pub mod types;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use zbus::zvariant::OwnedObjectPath;

use crate::arena::FrameSharedFn;
use crate::error::{Result, WaywiError};
use crate::subscription::{Subscription, SubscriptionSpec};

use super::client::{
    DbusActionLane, DbusClient, DbusSharedBus, LaneActionSpec, validate_object_path,
};
use super::types::{Dbus, DbusBus};
use super::worker::ServiceWatchWorker;
use super::zvariant_helpers::get_all;

use types::assemble_upower_snapshot;
pub(crate) use types::parse_upower_device;
pub use types::{
    UPowerBatteryLevel, UPowerChargeThresholdSettings, UPowerDevice, UPowerDeviceKind,
    UPowerDeviceState, UPowerKbdBacklight, UPowerSnapshot, UPowerWarningLevel,
};

const UPOWER_DEST: &str = "org.freedesktop.UPower";
const UPOWER_PATH: &str = "/org/freedesktop/UPower";
const UPOWER_IFACE: &str = "org.freedesktop.UPower";
const UPOWER_DEVICE_IFACE: &str = "org.freedesktop.UPower.Device";
const UPOWER_DISPLAY_DEVICE_PATH: &str = "/org/freedesktop/UPower/devices/DisplayDevice";
const UPOWER_KBD_BACKLIGHT_PATH: &str = "/org/freedesktop/UPower/KbdBacklight";
const UPOWER_KBD_BACKLIGHT_IFACE: &str = "org.freedesktop.UPower.KbdBacklight";

impl Dbus {
    /// Subscribes to UPower battery, dual-battery, peripheral, AC, lid, and keyboard-backlight
    /// state changes.
    pub fn upower<M: 'static>(map: impl Fn(UPowerSnapshot) -> M + 'static) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusUPower {
                map: FrameSharedFn::new(map),
            },
        }
    }
}

/// Zero-cost domain handle for UPower battery, charge-threshold, peripheral, and keyboard
/// backlight queries and actions.
#[derive(Clone, Copy)]
pub struct UPowerClient<'a>(pub(super) &'a DbusClient);

impl UPowerClient<'_> {
    /// Returns the latest cached [`UPowerSnapshot`] from an active [`Dbus::upower`] subscription
    /// without issuing any D-Bus calls (0 ms).
    #[must_use]
    pub fn cached_snapshot(&self) -> Option<UPowerSnapshot> {
        self.0.cache.upower.read().ok().and_then(|g| g.clone())
    }

    /// Queries the system bus synchronously for the current [`UPowerSnapshot`].
    pub fn snapshot_blocking(&self) -> Result<UPowerSnapshot> {
        let conn = self.0.async_connection(DbusBus::System)?;
        self.0
            .block_on_fast("UPower.Snapshot", read_upower_snapshot(&conn, None))
    }

    /// Queries `org.freedesktop.UPower.KbdBacklight` synchronously (`Ok(None)` when the hardware
    /// or daemon does not expose a keyboard backlight).
    pub fn kbd_backlight_blocking(&self) -> Result<Option<UPowerKbdBacklight>> {
        let conn = self.0.async_connection(DbusBus::System)?;
        self.0.block_on_fast("UPower.KbdBacklight", async move {
            Ok(read_kbd_backlight(&conn, None).await)
        })
    }

    /// Enables or disables hardware battery charge thresholds on a UPower battery device via
    /// `org.freedesktop.UPower.Device.EnableChargeThreshold` (UPower 1.91+).
    ///
    /// `device_path` must be a valid UPower device object path (such as
    /// [`UPowerDevice::object_path`]). Executed asynchronously on [`DbusActionLane::System`].
    pub fn enable_charge_threshold(&self, device_path: &str, enabled: bool) -> Result<()> {
        let path = validate_object_path(device_path, "UPower device path")?;
        let coalesce = format!("upower:charge_threshold:{path}");
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::System,
                DbusBus::System,
                "Device.EnableChargeThreshold",
                path.clone(),
            )
            .with_coalesce(coalesce),
            move |conn| async move {
                conn.call_method(
                    Some(UPOWER_DEST),
                    path.as_str(),
                    Some(UPOWER_DEVICE_IFACE),
                    "EnableChargeThreshold",
                    &(enabled,),
                )
                .await
                .map_err(|e| {
                    WaywiError::DbusError(format!(
                        "UPower.Device.EnableChargeThreshold({path}) failed: {e}"
                    ))
                })?;
                Ok(())
            },
        )
    }

    /// Sets laptop/convertible keyboard backlight brightness via
    /// `org.freedesktop.UPower.KbdBacklight.SetBrightness` without root.
    ///
    /// Valid values are `0..=max_brightness` (from [`UPowerKbdBacklight::max_brightness`]).
    /// Executed asynchronously on [`DbusActionLane::Desktop`].
    pub fn set_kbd_backlight(&self, brightness: i32) -> Result<()> {
        if brightness < 0 {
            return Err(WaywiError::DbusError(
                "UPower.KbdBacklight brightness must be >= 0".into(),
            ));
        }
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::Desktop,
                DbusBus::System,
                "KbdBacklight.SetBrightness",
                UPOWER_KBD_BACKLIGHT_PATH,
            )
            .with_coalesce("upower:kbd_backlight"),
            move |conn| async move {
                conn.call_method(
                    Some(UPOWER_DEST),
                    UPOWER_KBD_BACKLIGHT_PATH,
                    Some(UPOWER_KBD_BACKLIGHT_IFACE),
                    "SetBrightness",
                    &(brightness,),
                )
                .await
                .map_err(|e| {
                    WaywiError::DbusError(format!("UPower.KbdBacklight.SetBrightness failed: {e}"))
                })?;
                Ok(())
            },
        )
    }
}

pub(crate) fn spawn_upower_worker(
    sender: calloop::channel::Sender<UPowerSnapshot>,
    shared: DbusSharedBus,
) -> ServiceWatchWorker {
    let kbd_backlight_available = Arc::new(AtomicBool::new(true));
    ServiceWatchWorker::spawn(
        DbusBus::System,
        "waywi-dbus-upower",
        Some(UPOWER_DEST),
        None,
        sender,
        shared,
        move |conn| {
            let kbd_flag = Arc::clone(&kbd_backlight_available);
            async move { read_upower_snapshot(&conn, Some(&kbd_flag)).await.ok() }
        },
    )
}

async fn read_upower_snapshot(
    conn: &zbus::Connection,
    kbd_backlight_available: Option<&AtomicBool>,
) -> Result<UPowerSnapshot> {
    let (root_and_paths, (display_opt, kbd_backlight)) = futures_lite::future::zip(
        async {
            let root = get_all(conn, UPOWER_DEST, UPOWER_PATH, UPOWER_IFACE).await?;
            let reply = conn
                .call_method(
                    Some(UPOWER_DEST),
                    UPOWER_PATH,
                    Some(UPOWER_IFACE),
                    "EnumerateDevices",
                    &(),
                )
                .await
                .map_err(|e| {
                    WaywiError::DbusError(format!("UPower.EnumerateDevices failed: {e}"))
                })?;
            let paths: Vec<OwnedObjectPath> = reply
                .body()
                .deserialize()
                .map_err(|e| WaywiError::DbusError(e.to_string()))?;
            Ok::<_, WaywiError>((root, paths))
        },
        futures_lite::future::zip(
            async {
                get_all(
                    conn,
                    UPOWER_DEST,
                    UPOWER_DISPLAY_DEVICE_PATH,
                    UPOWER_DEVICE_IFACE,
                )
                .await
                .ok()
            },
            read_kbd_backlight(conn, kbd_backlight_available),
        ),
    )
    .await;
    let (root, paths) = root_and_paths?;

    let mut devices = Vec::with_capacity(paths.len() + 1);
    if let Some(display) = display_opt {
        devices.push(parse_upower_device(
            UPOWER_DISPLAY_DEVICE_PATH,
            &display,
            true,
        ));
    }
    for path in paths.into_iter().take(64) {
        let p = path.as_str();
        if p == UPOWER_DISPLAY_DEVICE_PATH {
            continue;
        }
        if let Ok(props) = get_all(conn, UPOWER_DEST, p, UPOWER_DEVICE_IFACE).await {
            devices.push(parse_upower_device(p, &props, false));
        }
    }
    Ok(assemble_upower_snapshot(&root, devices, kbd_backlight))
}

async fn read_kbd_backlight(
    conn: &zbus::Connection,
    available_hint: Option<&AtomicBool>,
) -> Option<UPowerKbdBacklight> {
    if let Some(hint) = available_hint
        && !hint.load(Ordering::Relaxed)
    {
        return None;
    }
    let (cur_res, max_res) = futures_lite::future::zip(
        conn.call_method(
            Some(UPOWER_DEST),
            UPOWER_KBD_BACKLIGHT_PATH,
            Some(UPOWER_KBD_BACKLIGHT_IFACE),
            "GetBrightness",
            &(),
        ),
        conn.call_method(
            Some(UPOWER_DEST),
            UPOWER_KBD_BACKLIGHT_PATH,
            Some(UPOWER_KBD_BACKLIGHT_IFACE),
            "GetMaxBrightness",
            &(),
        ),
    )
    .await;

    let (cur_msg, max_msg) = match (cur_res, max_res) {
        (Ok(c), Ok(m)) => (c, m),
        (Err(e), _) | (_, Err(e)) => {
            if let Some(hint) = available_hint
                && is_missing_kbd_backlight_error(&e)
            {
                hint.store(false, Ordering::Relaxed);
            }
            return None;
        }
    };
    let brightness: i32 = cur_msg.body().deserialize().ok()?;
    let max_brightness: i32 = max_msg.body().deserialize().ok()?;
    (max_brightness > 0).then_some(UPowerKbdBacklight {
        brightness,
        max_brightness,
    })
}

fn is_missing_kbd_backlight_error(err: &zbus::Error) -> bool {
    matches!(
        err,
        zbus::Error::MethodError(name, _, _)
            if matches!(
                name.as_str(),
                "org.freedesktop.DBus.Error.UnknownObject"
                    | "org.freedesktop.DBus.Error.UnknownInterface"
                    | "org.freedesktop.DBus.Error.UnknownMethod"
                    | "org.freedesktop.DBus.Error.ServiceUnknown"
            )
    )
}

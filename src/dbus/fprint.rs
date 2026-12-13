//! Fingerprint reader integration (`net.reactivated.Fprint.Manager` & `Device`).
//!
//! Supports listing readers/enrolled fingers, live fingerprint verification
//! ([`Dbus::fprint_verify`] / [`Dbus::fprint_verify_with`]), multi-stage enrollment
//! ([`Dbus::fprint_enroll`] / [`Dbus::fprint_enroll_with`]), and Polkit-aware deletion
//! ([`FprintClient::delete_enrolled_finger`], [`FprintClient::delete_all_enrolled_fingers`]) with
//! RAII `Release` cleanup and live `finger-present`/`finger-needed` sensor hints.

mod types;

use std::collections::HashMap;

use futures_lite::StreamExt;
use zbus::proxy::CacheProperties;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

use crate::arena::FrameSharedFn;
use crate::error::{Result, WaywiError};
use crate::subscription::{Subscription, SubscriptionSpec};

use super::client::{
    DBUS_SLOW_TIMEOUT, DbusActionLane, DbusClient, DbusSharedBus, LaneActionSpec,
    connect_shared_bus, validate_object_path,
};
use super::types::{Dbus, DbusBus};
use super::worker::{DbusDropCallGuard, DbusWorkerHandle};
use super::zvariant_helpers::{dict_bool, dict_i32, dict_str, get_all};

pub use types::{
    FprintDeviceInfo, FprintEnrollEvent, FprintEnrollOptions, FprintEnrollResult, FprintEvent,
    FprintFinger, FprintVerifyFinger, FprintVerifyOptions, FprintVerifyResult,
};

const FPRINT_DEST: &str = "net.reactivated.Fprint";
const FPRINT_MGR_PATH: &str = "/net/reactivated/Fprint/Manager";
const FPRINT_MGR_IFACE: &str = "net.reactivated.Fprint.Manager";
const FPRINT_DEV_IFACE: &str = "net.reactivated.Fprint.Device";

impl Dbus {
    /// Claims the default `fprintd` device for `username` (pass `""` for the calling user),
    /// starts `VerifyStart("any")`, streams [`FprintEvent`]s zero-polling (including live sensor
    /// hints), and stops/releases the device automatically on drop.
    pub fn fprint_verify<M: 'static>(
        username: impl Into<String>,
        map: impl Fn(FprintEvent) -> M + 'static,
    ) -> Subscription<M> {
        Self::fprint_verify_with(FprintVerifyOptions::new(username), map)
    }

    /// Starts fingerprint verification with explicit [`FprintVerifyOptions`] (device path and
    /// target finger selection).
    pub fn fprint_verify_with<M: 'static>(
        options: FprintVerifyOptions,
        map: impl Fn(FprintEvent) -> M + 'static,
    ) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusFprintVerify(Box::new(
                crate::subscription::spec::DbusFprintVerifySpec {
                    options,
                    map: FrameSharedFn::new(map),
                },
            )),
        }
    }

    /// Claims the default `fprintd` device for `username` (`""` = calling user) and runs
    /// `EnrollStart(finger)`, streaming [`FprintEnrollEvent`]s across stages until completion or
    /// unsubscribe (automatically calling `EnrollStop` + `Release`).
    pub fn fprint_enroll<M: 'static>(
        username: impl Into<String>,
        finger: FprintFinger,
        map: impl Fn(FprintEnrollEvent) -> M + 'static,
    ) -> Subscription<M> {
        Self::fprint_enroll_with(FprintEnrollOptions::new(username, finger), map)
    }

    /// Runs fingerprint enrollment with explicit [`FprintEnrollOptions`].
    pub fn fprint_enroll_with<M: 'static>(
        options: FprintEnrollOptions,
        map: impl Fn(FprintEnrollEvent) -> M + 'static,
    ) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusFprintEnroll(Box::new(
                crate::subscription::spec::DbusFprintEnrollSpec {
                    options,
                    map: FrameSharedFn::new(map),
                },
            )),
        }
    }
}

/// Zero-cost domain handle for `net.reactivated.Fprint` queries and enrollment management.
#[derive(Clone, Copy)]
pub struct FprintClient<'a>(pub(super) &'a DbusClient);

impl FprintClient<'_> {
    /// Lists available fingerprint reader devices synchronously.
    pub fn devices_blocking(&self) -> Result<Vec<FprintDeviceInfo>> {
        let conn = self.0.async_connection(DbusBus::System)?;
        self.0.block_on_fast("Fprint.GetDevices", async move {
            let reply = conn
                .call_method(
                    Some(FPRINT_DEST),
                    FPRINT_MGR_PATH,
                    Some(FPRINT_MGR_IFACE),
                    "GetDevices",
                    &(),
                )
                .await
                .map_err(|e| WaywiError::DbusError(format!("Fprint.GetDevices failed: {e}")))?;
            let paths: Vec<OwnedObjectPath> = reply
                .body()
                .deserialize()
                .map_err(|e| WaywiError::DbusError(e.to_string()))?;
            let mut out = Vec::new();
            for path in paths.into_iter().take(16) {
                if let Ok(props) =
                    get_all(&conn, FPRINT_DEST, path.as_str(), FPRINT_DEV_IFACE).await
                {
                    out.push(parse_fprint_device_info(path.to_string(), &props));
                }
            }
            Ok(out)
        })
    }

    /// Lists enrolled finger names for `username` on `device_path` synchronously.
    pub fn list_enrolled_fingers_blocking(
        &self,
        device_path: &str,
        username: &str,
    ) -> Result<Vec<String>> {
        let path = validate_object_path(device_path, "fprint device path")?;
        let user = username.to_owned();
        let conn = self.0.async_connection(DbusBus::System)?;
        self.0
            .block_on_fast("Fprint.ListEnrolledFingers", async move {
                let reply = conn
                    .call_method(
                        Some(FPRINT_DEST),
                        path.as_str(),
                        Some(FPRINT_DEV_IFACE),
                        "ListEnrolledFingers",
                        &(user.as_str(),),
                    )
                    .await
                    .map_err(|e| {
                        WaywiError::DbusError(format!("Fprint.ListEnrolledFingers failed: {e}"))
                    })?;
                reply
                    .body()
                    .deserialize()
                    .map_err(|e| WaywiError::DbusError(e.to_string()))
            })
    }

    /// Deletes a single enrolled finger (`Claim` → `DeleteEnrolledFinger(finger)` → `Release`)
    /// asynchronously on [`DbusActionLane::System`] with Polkit `AllowInteractiveAuth`.
    pub fn delete_enrolled_finger(
        &self,
        device_path: Option<&str>,
        username: &str,
        finger: FprintFinger,
    ) -> Result<()> {
        let explicit = match device_path.filter(|p| !p.trim().is_empty()) {
            Some(p) => Some(validate_object_path(p, "fprint device path")?),
            None => None,
        };
        let user = username.to_owned();
        let finger_str = finger.as_fprint_str();
        let target = format!("{}:{finger_str}", explicit.as_deref().unwrap_or("default"));
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::System,
                DbusBus::System,
                "Fprint.DeleteEnrolledFinger",
                target,
            )
            .with_timeout(DBUS_SLOW_TIMEOUT),
            move |conn| async move {
                let dev_path = resolve_device_path(&conn, explicit.as_deref()).await?;
                call_device_interactive(&conn, &dev_path, "Claim", &(user.as_str(),)).await?;
                let release_guard = DbusDropCallGuard::arm_unit(
                    &conn,
                    FPRINT_DEST,
                    dev_path.clone(),
                    FPRINT_DEV_IFACE,
                    "Release",
                );
                let res = call_device_interactive(
                    &conn,
                    &dev_path,
                    "DeleteEnrolledFinger",
                    &(finger_str,),
                )
                .await;
                release_guard.run_now().await;
                res
            },
        )
    }

    /// Deletes all enrolled fingers for `username` (`Claim` → `DeleteEnrolledFingers2()` →
    /// `Release`) asynchronously on [`DbusActionLane::System`] with Polkit `AllowInteractiveAuth`.
    pub fn delete_all_enrolled_fingers(
        &self,
        device_path: Option<&str>,
        username: &str,
    ) -> Result<()> {
        let explicit = match device_path.filter(|p| !p.trim().is_empty()) {
            Some(p) => Some(validate_object_path(p, "fprint device path")?),
            None => None,
        };
        let user = username.to_owned();
        let target = explicit.clone().unwrap_or_else(|| "default".to_owned());
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::System,
                DbusBus::System,
                "Fprint.DeleteEnrolledFingers2",
                target,
            )
            .with_timeout(DBUS_SLOW_TIMEOUT),
            move |conn| async move {
                let dev_path = resolve_device_path(&conn, explicit.as_deref()).await?;
                call_device_interactive(&conn, &dev_path, "Claim", &(user.as_str(),)).await?;
                let release_guard = DbusDropCallGuard::arm_unit(
                    &conn,
                    FPRINT_DEST,
                    dev_path.clone(),
                    FPRINT_DEV_IFACE,
                    "Release",
                );
                let res =
                    call_device_interactive(&conn, &dev_path, "DeleteEnrolledFingers2", &()).await;
                release_guard.run_now().await;
                res
            },
        )
    }
}

fn parse_fprint_device_info(
    object_path: String,
    props: &HashMap<String, OwnedValue>,
) -> FprintDeviceInfo {
    FprintDeviceInfo {
        object_path,
        name: dict_str(props, "name").unwrap_or_default(),
        num_enroll_stages: dict_i32(props, "num-enroll-stages").unwrap_or(0),
        scan_type: dict_str(props, "scan-type").unwrap_or_default(),
        finger_present: dict_bool(props, "finger-present").unwrap_or(false),
        finger_needed: dict_bool(props, "finger-needed").unwrap_or(false),
    }
}

async fn resolve_device_path(conn: &zbus::Connection, explicit: Option<&str>) -> Result<String> {
    if let Some(path) = explicit {
        return validate_object_path(path, "fprint device path");
    }
    let reply = conn
        .call_method(
            Some(FPRINT_DEST),
            FPRINT_MGR_PATH,
            Some(FPRINT_MGR_IFACE),
            "GetDefaultDevice",
            &(),
        )
        .await
        .map_err(|e| WaywiError::DbusError(format!("Fprint.GetDefaultDevice failed: {e}")))?;
    let path: OwnedObjectPath = reply
        .body()
        .deserialize()
        .map_err(|e| WaywiError::DbusError(e.to_string()))?;
    Ok(path.to_string())
}

async fn call_device_interactive<B: serde::Serialize + zbus::zvariant::DynamicType>(
    conn: &zbus::Connection,
    dev_path: &str,
    method: &str,
    body: &B,
) -> Result<()> {
    let proxy = zbus::proxy::Builder::<zbus::Proxy<'_>>::new(conn)
        .destination(FPRINT_DEST)
        .and_then(|b| b.path(dev_path))
        .and_then(|b| b.interface(FPRINT_DEV_IFACE))
        .map_err(|e| WaywiError::DbusError(e.to_string()))?
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .map_err(|e| WaywiError::DbusError(e.to_string()))?;
    let _: Option<()> = proxy
        .call_with_flags(
            method,
            zbus::proxy::MethodFlags::AllowInteractiveAuth.into(),
            body,
        )
        .await
        .map_err(|e| WaywiError::DbusError(format!("Fprint.{method} failed: {e}")))?;
    Ok(())
}

fn apply_sensor_props_changed(
    msg: &zbus::Message,
    finger_present: &mut bool,
    finger_needed: &mut bool,
) -> bool {
    let Ok((iface, changed, _)) = msg
        .body()
        .deserialize::<(String, HashMap<String, OwnedValue>, Vec<String>)>()
    else {
        return false;
    };
    if iface != FPRINT_DEV_IFACE {
        return false;
    }
    let mut updated = false;
    if let Some(p) = dict_bool(&changed, "finger-present")
        && p != *finger_present
    {
        *finger_present = p;
        updated = true;
    }
    if let Some(n) = dict_bool(&changed, "finger-needed")
        && n != *finger_needed
    {
        *finger_needed = n;
        updated = true;
    }
    updated
}

pub(crate) struct FprintVerifyWorker(#[allow(dead_code)] DbusWorkerHandle);

impl FprintVerifyWorker {
    pub(crate) fn spawn(
        options: FprintVerifyOptions,
        sender: calloop::channel::Sender<FprintEvent>,
        shared: DbusSharedBus,
    ) -> Self {
        Self(DbusWorkerHandle::spawn("waywi-dbus-fprint", move |stop| {
            let Ok(conn) = connect_shared_bus(DbusBus::System, &shared) else {
                let _ = sender.send(FprintEvent::Error("system D-Bus unavailable".into()));
                return;
            };
            futures_lite::future::block_on(async move {
                let dev_path =
                    match resolve_device_path(&conn, options.device_path.as_deref()).await {
                        Ok(p) => p,
                        Err(e) => {
                            let _ = sender.send(FprintEvent::Error(e.to_string()));
                            return;
                        }
                    };

                let rule = match zbus::MatchRule::builder()
                    .msg_type(zbus::message::Type::Signal)
                    .sender(FPRINT_DEST)
                    .and_then(|b| b.path(dev_path.as_str()))
                {
                    Ok(r) => r.build(),
                    Err(_) => return,
                };
                let Ok(mut stream) =
                    zbus::MessageStream::for_match_rule(rule, &conn, Some(32)).await
                else {
                    return;
                };

                let (mut finger_present, mut finger_needed) =
                    match get_all(&conn, FPRINT_DEST, &dev_path, FPRINT_DEV_IFACE).await {
                        Ok(props) => (
                            dict_bool(&props, "finger-present").unwrap_or(false),
                            dict_bool(&props, "finger-needed").unwrap_or(false),
                        ),
                        Err(_) => (false, false),
                    };

                if let Err(e) = call_device_interactive(
                    &conn,
                    &dev_path,
                    "Claim",
                    &(options.username.as_str(),),
                )
                .await
                {
                    let _ = sender.send(FprintEvent::Error(e.to_string()));
                    return;
                }

                if let Err(e) = call_device_interactive(
                    &conn,
                    &dev_path,
                    "VerifyStart",
                    &(options.finger.as_fprint_str(),),
                )
                .await
                {
                    let _ = conn
                        .call_method(
                            Some(FPRINT_DEST),
                            dev_path.as_str(),
                            Some(FPRINT_DEV_IFACE),
                            "Release",
                            &(),
                        )
                        .await;
                    let _ = sender.send(FprintEvent::Error(e.to_string()));
                    return;
                }

                let _ = sender.send(FprintEvent::Ready {
                    device_path: dev_path.clone(),
                });

                while !stop.is_stopped() {
                    let next =
                        futures_lite::future::or(async { Some(stream.next().await) }, async {
                            stop.wait_stopped().await;
                            None
                        })
                        .await;
                    let Some(Some(Ok(msg))) = next else {
                        break;
                    };
                    let header = msg.header();
                    let iface = header.interface().map(|i| i.as_str());
                    let member = header.member().map(|m| m.as_str());
                    match (iface, member) {
                        (Some(FPRINT_DEV_IFACE), Some("VerifyFingerSelected")) => {
                            if let Ok(finger) = msg.body().deserialize::<String>() {
                                let _ = sender.send(FprintEvent::FingerSelected { finger });
                            }
                        }
                        (Some(FPRINT_DEV_IFACE), Some("VerifyStatus")) => {
                            if let Ok((res_str, done)) = msg.body().deserialize::<(String, bool)>()
                            {
                                let _ = sender.send(FprintEvent::VerifyStatus {
                                    result: FprintVerifyResult::from_fprint_str(&res_str),
                                    done,
                                });
                                if done {
                                    break;
                                }
                            }
                        }
                        (Some("org.freedesktop.DBus.Properties"), Some("PropertiesChanged"))
                            if apply_sensor_props_changed(
                                &msg,
                                &mut finger_present,
                                &mut finger_needed,
                            ) =>
                        {
                            let _ = sender.send(FprintEvent::SensorState {
                                finger_present,
                                finger_needed,
                            });
                        }
                        _ => {}
                    }
                }

                let _ = conn
                    .call_method(
                        Some(FPRINT_DEST),
                        dev_path.as_str(),
                        Some(FPRINT_DEV_IFACE),
                        "VerifyStop",
                        &(),
                    )
                    .await;
                let _ = conn
                    .call_method(
                        Some(FPRINT_DEST),
                        dev_path.as_str(),
                        Some(FPRINT_DEV_IFACE),
                        "Release",
                        &(),
                    )
                    .await;
            });
        }))
    }
}

pub(crate) struct FprintEnrollWorker(#[allow(dead_code)] DbusWorkerHandle);

impl FprintEnrollWorker {
    pub(crate) fn spawn(
        options: FprintEnrollOptions,
        sender: calloop::channel::Sender<FprintEnrollEvent>,
        shared: DbusSharedBus,
    ) -> Self {
        Self(DbusWorkerHandle::spawn(
            "waywi-dbus-fprint-enroll",
            move |stop| {
                let Ok(conn) = connect_shared_bus(DbusBus::System, &shared) else {
                    let _ =
                        sender.send(FprintEnrollEvent::Error("system D-Bus unavailable".into()));
                    return;
                };
                futures_lite::future::block_on(async move {
                    let dev_path =
                        match resolve_device_path(&conn, options.device_path.as_deref()).await {
                            Ok(p) => p,
                            Err(e) => {
                                let _ = sender.send(FprintEnrollEvent::Error(e.to_string()));
                                return;
                            }
                        };

                    let rule = match zbus::MatchRule::builder()
                        .msg_type(zbus::message::Type::Signal)
                        .sender(FPRINT_DEST)
                        .and_then(|b| b.path(dev_path.as_str()))
                    {
                        Ok(r) => r.build(),
                        Err(_) => return,
                    };
                    let Ok(mut stream) =
                        zbus::MessageStream::for_match_rule(rule, &conn, Some(32)).await
                    else {
                        return;
                    };

                    let (num_stages, mut finger_present, mut finger_needed) =
                        match get_all(&conn, FPRINT_DEST, &dev_path, FPRINT_DEV_IFACE).await {
                            Ok(props) => (
                                u32::try_from(dict_i32(&props, "num-enroll-stages").unwrap_or(0))
                                    .unwrap_or(0),
                                dict_bool(&props, "finger-present").unwrap_or(false),
                                dict_bool(&props, "finger-needed").unwrap_or(false),
                            ),
                            Err(_) => (0, false, false),
                        };

                    if let Err(e) = call_device_interactive(
                        &conn,
                        &dev_path,
                        "Claim",
                        &(options.username.as_str(),),
                    )
                    .await
                    {
                        let _ = sender.send(FprintEnrollEvent::Error(e.to_string()));
                        return;
                    }

                    if let Err(e) = call_device_interactive(
                        &conn,
                        &dev_path,
                        "EnrollStart",
                        &(options.finger.as_fprint_str(),),
                    )
                    .await
                    {
                        let _ = conn
                            .call_method(
                                Some(FPRINT_DEST),
                                dev_path.as_str(),
                                Some(FPRINT_DEV_IFACE),
                                "Release",
                                &(),
                            )
                            .await;
                        let _ = sender.send(FprintEnrollEvent::Error(e.to_string()));
                        return;
                    }

                    let _ = sender.send(FprintEnrollEvent::Ready {
                        device_path: dev_path.clone(),
                        finger: options.finger,
                        num_stages,
                    });

                    let mut stages_completed: u32 = 0;
                    let mut enroll_finished = false;

                    while !stop.is_stopped() {
                        let next =
                            futures_lite::future::or(async { Some(stream.next().await) }, async {
                                stop.wait_stopped().await;
                                None
                            })
                            .await;
                        let Some(Some(Ok(msg))) = next else {
                            break;
                        };
                        let header = msg.header();
                        let iface = header.interface().map(|i| i.as_str());
                        let member = header.member().map(|m| m.as_str());
                        match (iface, member) {
                            (Some(FPRINT_DEV_IFACE), Some("EnrollStatus")) => {
                                if let Ok((res_str, done)) =
                                    msg.body().deserialize::<(String, bool)>()
                                {
                                    let result = FprintEnrollResult::from_fprint_str(&res_str);
                                    if matches!(
                                        result,
                                        FprintEnrollResult::StagePassed
                                            | FprintEnrollResult::Completed
                                    ) {
                                        stages_completed = stages_completed.saturating_add(1);
                                        if num_stages > 0 {
                                            stages_completed = stages_completed.min(num_stages);
                                        }
                                    }
                                    let _ = sender.send(FprintEnrollEvent::Progress {
                                        result,
                                        stages_completed,
                                        num_stages,
                                        done,
                                    });
                                    if done {
                                        enroll_finished = true;
                                        break;
                                    }
                                }
                            }
                            (
                                Some("org.freedesktop.DBus.Properties"),
                                Some("PropertiesChanged"),
                            ) if apply_sensor_props_changed(
                                &msg,
                                &mut finger_present,
                                &mut finger_needed,
                            ) =>
                            {
                                let _ = sender.send(FprintEnrollEvent::SensorState {
                                    finger_present,
                                    finger_needed,
                                });
                            }
                            _ => {}
                        }
                    }

                    if !enroll_finished {
                        let _ = conn
                            .call_method(
                                Some(FPRINT_DEST),
                                dev_path.as_str(),
                                Some(FPRINT_DEV_IFACE),
                                "EnrollStop",
                                &(),
                            )
                            .await;
                    }
                    let _ = conn
                        .call_method(
                            Some(FPRINT_DEST),
                            dev_path.as_str(),
                            Some(FPRINT_DEV_IFACE),
                            "Release",
                            &(),
                        )
                        .await;
                });
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::zvariant::Value;

    #[test]
    fn decodes_fprint_fingers_verify_and_enroll_statuses() {
        for finger in FprintFinger::ALL {
            assert_eq!(
                FprintFinger::from_fprint_str(finger.as_fprint_str()),
                Some(finger)
            );
        }
        assert_eq!(FprintFinger::LeftThumb.as_fprint_str(), "left-thumb");
        assert_eq!(
            FprintFinger::RightIndexFinger.as_fprint_str(),
            "right-index-finger"
        );
        assert_eq!(FprintVerifyFinger::Any.as_fprint_str(), "any");
        assert_eq!(
            FprintVerifyFinger::Specific(FprintFinger::RightThumb).as_fprint_str(),
            "right-thumb"
        );

        assert_eq!(
            FprintVerifyResult::from_fprint_str("verify-match"),
            FprintVerifyResult::Match
        );
        assert_eq!(
            FprintVerifyResult::from_fprint_str("verify-finger-not-centered"),
            FprintVerifyResult::FingerNotCentered
        );
        assert_eq!(
            FprintVerifyResult::from_fprint_str("verify-custom"),
            FprintVerifyResult::Other("verify-custom".into())
        );

        assert_eq!(
            FprintEnrollResult::from_fprint_str("enroll-stage-passed"),
            FprintEnrollResult::StagePassed
        );
        assert_eq!(
            FprintEnrollResult::from_fprint_str("enroll-completed"),
            FprintEnrollResult::Completed
        );
        assert_eq!(
            FprintEnrollResult::from_fprint_str("enroll-duplicate"),
            FprintEnrollResult::Duplicate
        );
        assert_eq!(
            FprintEnrollResult::from_fprint_str("enroll-data-full"),
            FprintEnrollResult::DataFull
        );
    }

    #[test]
    fn parses_fprint_device_info_including_sensor_properties() {
        let mut props = HashMap::new();
        props.insert(
            "name".to_owned(),
            OwnedValue::try_from(Value::from("Goodix Fingerprint")).unwrap(),
        );
        props.insert("num-enroll-stages".to_owned(), OwnedValue::from(5i32));
        props.insert(
            "scan-type".to_owned(),
            OwnedValue::try_from(Value::from("press")).unwrap(),
        );
        props.insert("finger-present".to_owned(), OwnedValue::from(true));
        props.insert("finger-needed".to_owned(), OwnedValue::from(true));

        let info = parse_fprint_device_info("/net/reactivated/Fprint/Device/0".into(), &props);
        assert_eq!(info.name, "Goodix Fingerprint");
        assert_eq!(info.num_enroll_stages, 5);
        assert_eq!(info.scan_type, "press");
        assert!(info.finger_present);
        assert!(info.finger_needed);
    }
}

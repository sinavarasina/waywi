//! systemd-logind session lock/idle state, backlight brightness, inhibitors, power transitions,
//! boot-loader target selection, and scheduled shutdowns (`org.freedesktop.login1`).

pub mod types;

use std::env;
use std::time::Duration;

use zbus::zvariant::{OwnedFd, OwnedObjectPath};

use waywi_core::error::{Result, WaywiError};

use super::client::{
    DBUS_FAST_TIMEOUT, DbusActionLane, DbusClient, DbusSharedBus, LaneActionSpec,
    connect_shared_bus, dbus_interactive_timeout, validate_object_path,
};
use super::types::DbusBus;
use super::worker::DbusWorkerHandle;
use super::zvariant_helpers::get_all;

pub(crate) use types::assemble_logind_snapshot;
pub use types::{
    LogindEvent, LogindInhibitor, LogindPowerCapabilities, LogindSnapshot, PowerAction,
    PowerActionSupport, ScheduledShutdownAction, ScheduledShutdownInfo,
};

const LOGIN1_DEST: &str = "org.freedesktop.login1";
const LOGIN1_MANAGER_PATH: &str = "/org/freedesktop/login1";
const LOGIN1_MANAGER_IFACE: &str = "org.freedesktop.login1.Manager";
const LOGIN1_SESSION_IFACE: &str = "org.freedesktop.login1.Session";
const LOGIN1_SESSION_AUTO: &str = "/org/freedesktop/login1/session/auto";

/// Zero-cost domain handle for `systemd-logind` session, brightness, inhibitor, power,
/// boot-loader target, and scheduled-shutdown actions.
#[derive(Debug, Clone, Copy)]
pub struct LogindClient<'a>(pub(super) &'a DbusClient);

impl LogindClient<'_> {
    /// Returns the latest cached [`LogindSnapshot`] from an active `Dbus::logind` subscription
    /// without issuing any D-Bus calls (0 ms).
    #[must_use]
    pub fn cached_snapshot(&self) -> Option<LogindSnapshot> {
        self.0.cache.logind.read().ok().and_then(|g| g.clone())
    }

    /// Queries the system bus synchronously for the active user session [`LogindSnapshot`].
    pub fn snapshot_blocking(&self) -> Result<LogindSnapshot> {
        let conn = self.0.async_connection(DbusBus::System)?;
        self.0.block_on_fast("logind.Snapshot", async move {
            let caps = read_power_capabilities(&conn).await;
            read_logind_snapshot(&conn, caps).await
        })
    }

    /// Queries the system bus synchronously for real-time [`LogindPowerCapabilities`].
    pub fn power_capabilities_blocking(&self) -> Result<LogindPowerCapabilities> {
        let conn = self.0.async_connection(DbusBus::System)?;
        self.0
            .block_on_fast("logind.PowerCapabilities", async move {
                Ok(read_power_capabilities(&conn).await)
            })
    }

    /// Executes a system power transition (`Suspend`, `Hibernate`, `Reboot`, `PowerOff`,
    /// `RebootToFirmwareSetup`, etc.) via `org.freedesktop.login1.Manager`.
    ///
    /// For [`PowerAction::RebootToFirmwareSetup`], calls `SetRebootToFirmwareSetup(true)` (with
    /// `ALLOW_INTERACTIVE_AUTHORIZATION` when `interactive` is `true`) before `Reboot(interactive)`
    /// and aborts cleanly if firmware setup is unsupported or denied.
    pub fn power(&self, action: PowerAction, interactive: bool) -> Result<()> {
        let method = action.method_name();
        let timeout = interactive_timeout(interactive);
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::System,
                DbusBus::System,
                format!("Manager.{method}"),
                LOGIN1_MANAGER_PATH,
            )
            .with_dedup(format!("logind:{method}"))
            .with_timeout(timeout),
            move |conn| async move {
                if matches!(action, PowerAction::RebootToFirmwareSetup) {
                    call_manager_unit(&conn, "SetRebootToFirmwareSetup", &(true,), interactive)
                        .await?;
                    call_manager_reboot(&conn, interactive).await?;
                } else {
                    conn.call_method(
                        Some(LOGIN1_DEST),
                        LOGIN1_MANAGER_PATH,
                        Some(LOGIN1_MANAGER_IFACE),
                        method,
                        &(interactive,),
                    )
                    .await
                    .map_err(|e| WaywiError::dbus(format!("Manager.{method} failed: {e}")))?;
                }
                Ok(())
            },
        )
    }

    /// Arms or clears the one-shot boot loader entry for the next reboot via
    /// `org.freedesktop.login1.Manager.SetRebootToBootLoaderEntry`.
    ///
    /// Pass `Some(entry_id)` (an entry from [`LogindSnapshot::boot_loader_entries`]) to arm it,
    /// or `None` to clear any previously armed one-shot entry.
    ///
    /// Note: `systemd-logind` does not emit `PropertiesChanged` for `RebootToBootLoaderEntry`;
    /// observe completion via `Dbus::action_results` or call [`Self::snapshot_blocking`] to
    /// re-read.
    pub fn set_reboot_to_boot_loader_entry(
        &self,
        entry: Option<&str>,
        interactive: bool,
    ) -> Result<()> {
        let wire_entry = match entry {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err(WaywiError::dbus(
                        "empty boot loader entry (pass None to clear)",
                    ));
                }
                trimmed.to_owned()
            }
            None => String::new(),
        };
        let timeout = interactive_timeout(interactive);
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::System,
                DbusBus::System,
                "Manager.SetRebootToBootLoaderEntry",
                LOGIN1_MANAGER_PATH,
            )
            .with_coalesce("logind:SetRebootToBootLoaderEntry")
            .with_timeout(timeout),
            move |conn| async move {
                call_manager_unit(
                    &conn,
                    "SetRebootToBootLoaderEntry",
                    &(wire_entry.as_str(),),
                    interactive,
                )
                .await
            },
        )
    }

    /// Arms a one-shot boot loader entry and immediately reboots via
    /// `SetRebootToBootLoaderEntry(entry)` followed by `Reboot(interactive)`.
    ///
    /// Aborts cleanly before rebooting if setting the entry is unsupported, invalid, or denied by
    /// Polkit.
    pub fn reboot_to_boot_loader_entry(&self, entry: &str, interactive: bool) -> Result<()> {
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            return Err(WaywiError::dbus("empty boot loader entry"));
        }
        let owned = trimmed.to_owned();
        let timeout = interactive_timeout(interactive);
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::System,
                DbusBus::System,
                "Manager.RebootToBootLoaderEntry",
                LOGIN1_MANAGER_PATH,
            )
            .with_dedup("logind:RebootToBootLoaderEntry")
            .with_timeout(timeout),
            move |conn| async move {
                call_manager_unit(
                    &conn,
                    "SetRebootToBootLoaderEntry",
                    &(owned.as_str(),),
                    interactive,
                )
                .await?;
                call_manager_reboot(&conn, interactive).await
            },
        )
    }

    /// Arms or clears forcing the boot loader menu on the next reboot via
    /// `org.freedesktop.login1.Manager.SetRebootToBootLoaderMenu`.
    ///
    /// Pass `Some(0)` to show the boot loader menu without an automatic timeout, `Some(timeout_us)`
    /// for a menu timeout in microseconds, or `None` (wire `u64::MAX`) to clear the setting.
    pub fn set_reboot_to_boot_loader_menu(
        &self,
        timeout_us: Option<u64>,
        interactive: bool,
    ) -> Result<()> {
        let wire_timeout = match timeout_us {
            Some(u64::MAX) => {
                return Err(WaywiError::dbus(
                    "timeout_us cannot be u64::MAX (pass None to clear)",
                ));
            }
            Some(us) => us,
            None => u64::MAX,
        };
        let timeout = interactive_timeout(interactive);
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::System,
                DbusBus::System,
                "Manager.SetRebootToBootLoaderMenu",
                LOGIN1_MANAGER_PATH,
            )
            .with_coalesce("logind:SetRebootToBootLoaderMenu")
            .with_timeout(timeout),
            move |conn| async move {
                call_manager_unit(
                    &conn,
                    "SetRebootToBootLoaderMenu",
                    &(wire_timeout,),
                    interactive,
                )
                .await
            },
        )
    }

    /// Arms the boot loader menu (`timeout_us`, where `0` disables the automatic menu timeout)
    /// and immediately reboots via `SetRebootToBootLoaderMenu` followed by `Reboot(interactive)`.
    ///
    /// Aborts cleanly before rebooting if setting the menu flag is unsupported or denied.
    pub fn reboot_to_boot_loader_menu(&self, timeout_us: u64, interactive: bool) -> Result<()> {
        if timeout_us == u64::MAX {
            return Err(WaywiError::dbus(
                "timeout_us cannot be u64::MAX when rebooting to boot loader menu",
            ));
        }
        let timeout = interactive_timeout(interactive);
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::System,
                DbusBus::System,
                "Manager.RebootToBootLoaderMenu",
                LOGIN1_MANAGER_PATH,
            )
            .with_dedup("logind:RebootToBootLoaderMenu")
            .with_timeout(timeout),
            move |conn| async move {
                call_manager_unit(
                    &conn,
                    "SetRebootToBootLoaderMenu",
                    &(timeout_us,),
                    interactive,
                )
                .await?;
                call_manager_reboot(&conn, interactive).await
            },
        )
    }

    /// Arms or clears entering UEFI/BIOS firmware setup on the next reboot via
    /// `org.freedesktop.login1.Manager.SetRebootToFirmwareSetup` without rebooting immediately.
    pub fn set_reboot_to_firmware_setup(&self, enabled: bool, interactive: bool) -> Result<()> {
        let timeout = interactive_timeout(interactive);
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::System,
                DbusBus::System,
                "Manager.SetRebootToFirmwareSetup",
                LOGIN1_MANAGER_PATH,
            )
            .with_coalesce("logind:SetRebootToFirmwareSetup")
            .with_timeout(timeout),
            move |conn| async move {
                call_manager_unit(&conn, "SetRebootToFirmwareSetup", &(enabled,), interactive).await
            },
        )
    }

    /// Sets or clears the optional kernel/firmware reboot parameter passed to `reboot(2)` via
    /// `org.freedesktop.login1.Manager.SetRebootParameter`.
    ///
    /// Pass `Some(param)` (for example `"recovery"` or `"bootloader"`) or `None` to clear.
    pub fn set_reboot_parameter(&self, parameter: Option<&str>, interactive: bool) -> Result<()> {
        let wire_param = match parameter {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err(WaywiError::dbus(
                        "empty reboot parameter (pass None to clear)",
                    ));
                }
                trimmed.to_owned()
            }
            None => String::new(),
        };
        let timeout = interactive_timeout(interactive);
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::System,
                DbusBus::System,
                "Manager.SetRebootParameter",
                LOGIN1_MANAGER_PATH,
            )
            .with_coalesce("logind:SetRebootParameter")
            .with_timeout(timeout),
            move |conn| async move {
                call_manager_unit(
                    &conn,
                    "SetRebootParameter",
                    &(wire_param.as_str(),),
                    interactive,
                )
                .await
            },
        )
    }

    /// Schedules a delayed power transition via `org.freedesktop.login1.Manager.ScheduleShutdown`.
    ///
    /// `at_unix_us` is a `CLOCK_REALTIME` timestamp in microseconds since the UNIX epoch. Passing
    /// `None` sends `u64::MAX`, instructing `systemd-logind` to use the next configured
    /// maintenance window.
    pub fn schedule_shutdown(
        &self,
        action: ScheduledShutdownAction,
        at_unix_us: Option<u64>,
        interactive: bool,
    ) -> Result<()> {
        let wire_action = action.as_logind_str();
        let wire_usec = at_unix_us.unwrap_or(u64::MAX);
        let timeout = interactive_timeout(interactive);
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::System,
                DbusBus::System,
                "Manager.ScheduleShutdown",
                LOGIN1_MANAGER_PATH,
            )
            .with_dedup("logind:ScheduleShutdown")
            .with_timeout(timeout),
            move |conn| async move {
                call_manager_unit(
                    &conn,
                    "ScheduleShutdown",
                    &(wire_action, wire_usec),
                    interactive,
                )
                .await
            },
        )
    }

    /// Cancels a pending scheduled shutdown via
    /// `org.freedesktop.login1.Manager.CancelScheduledShutdown`.
    ///
    /// Delivers [`super::DbusActionReply::Bool`] (`true` when a scheduled shutdown was active and
    /// cancelled, `false` when none was scheduled) through `Dbus::action_results`.
    pub fn cancel_scheduled_shutdown(&self, interactive: bool) -> Result<()> {
        let timeout = interactive_timeout(interactive);
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::System,
                DbusBus::System,
                "Manager.CancelScheduledShutdown",
                LOGIN1_MANAGER_PATH,
            )
            .with_dedup("logind:CancelScheduledShutdown")
            .with_timeout(timeout),
            move |conn| async move {
                call_manager_reply::<_, bool>(&conn, "CancelScheduledShutdown", &(), interactive)
                    .await
            },
        )
    }

    /// Requests locking a logind session (`None` targets the active session).
    pub fn lock_session(&self, session_id: Option<&str>) -> Result<()> {
        self.call_session_action(session_id, "Lock", "lock")
    }

    /// Requests unlocking a logind session (`None` targets the active session).
    pub fn unlock_session(&self, session_id: Option<&str>) -> Result<()> {
        self.call_session_action(session_id, "Unlock", "unlock")
    }

    /// Requests terminating (logging out) a logind session (`None` targets the active session).
    pub fn terminate_session(&self, session_id: Option<&str>) -> Result<()> {
        self.call_session_action(session_id, "Terminate", "terminate")
    }

    /// Updates `org.freedesktop.login1.Session.LockedHint` (`None` targets the active session).
    ///
    /// Uses latest-wins coalescing on [`DbusActionLane::Desktop`] so rapid lock/unlock
    /// transitions always deliver the most recent state to `systemd-logind`.
    pub fn set_locked_hint(&self, session_id: Option<&str>, locked: bool) -> Result<()> {
        self.call_session_bool_hint(session_id, "SetLockedHint", "locked_hint", locked)
    }

    /// Updates `org.freedesktop.login1.Session.IdleHint` (`None` targets the active session).
    ///
    /// Uses latest-wins coalescing on [`DbusActionLane::Desktop`] so rapid idle/resume
    /// transitions always deliver the most recent state to `systemd-logind`.
    pub fn set_idle_hint(&self, session_id: Option<&str>, idle: bool) -> Result<()> {
        self.call_session_bool_hint(session_id, "SetIdleHint", "idle_hint", idle)
    }

    /// Sets device brightness via `org.freedesktop.login1.Session.SetBrightness` without root.
    pub fn set_brightness(&self, subsystem: &str, name: &str, brightness: u32) -> Result<()> {
        let sub = subsystem.to_owned();
        let dev = name.to_owned();
        let target = format!("{sub}:{dev}");
        let coalesce = format!("logind:brightness:{target}");
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::Desktop,
                DbusBus::System,
                "Session.SetBrightness",
                target,
            )
            .with_coalesce(coalesce),
            move |conn| async move {
                let session_path = resolve_session_path(&conn, None)
                    .await
                    .unwrap_or_else(|_| LOGIN1_SESSION_AUTO.to_owned());
                conn.call_method(
                    Some(LOGIN1_DEST),
                    session_path.as_str(),
                    Some(LOGIN1_SESSION_IFACE),
                    "SetBrightness",
                    &(sub.as_str(), dev.as_str(), brightness),
                )
                .await
                .map_err(|e| WaywiError::dbus(format!("Session.SetBrightness failed: {e}")))?;
                Ok(())
            },
        )
    }

    /// Acquires a sleep/idle/handle-power-key inhibitor lock synchronously from `systemd-logind`.
    ///
    /// Example `what`: `"sleep:idle"`, `mode`: `"block"` or `"delay"`.
    pub fn inhibit_blocking(
        &self,
        what: &str,
        who: &str,
        why: &str,
        mode: &str,
    ) -> Result<LogindInhibitor> {
        let conn = self.0.async_connection(DbusBus::System)?;
        let what = what.to_owned();
        let who = who.to_owned();
        let why = why.to_owned();
        let mode = mode.to_owned();
        self.0.block_on_fast("logind.Inhibit", async move {
            let reply = conn
                .call_method(
                    Some(LOGIN1_DEST),
                    LOGIN1_MANAGER_PATH,
                    Some(LOGIN1_MANAGER_IFACE),
                    "Inhibit",
                    &(what.as_str(), who.as_str(), why.as_str(), mode.as_str()),
                )
                .await
                .map_err(|e| WaywiError::dbus(format!("Manager.Inhibit failed: {e}")))?;
            let fd: OwnedFd = reply
                .body()
                .deserialize()
                .map_err(|e| WaywiError::dbus(e.to_string()))?;
            Ok(LogindInhibitor { _fd: fd })
        })
    }

    fn call_session_action(
        self,
        session_id: Option<&str>,
        method: &'static str,
        dedup_tag: &'static str,
    ) -> Result<()> {
        let explicit = parse_optional_session_id(session_id)?;
        let target = explicit
            .clone()
            .unwrap_or_else(|| LOGIN1_SESSION_AUTO.to_owned());
        let dedup = format!("logind:{dedup_tag}:{target}");
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::Desktop,
                DbusBus::System,
                format!("Session.{method}"),
                target,
            )
            .with_dedup(dedup),
            move |conn| async move {
                let path = match explicit.as_deref() {
                    Some(sid) => resolve_session_path(&conn, Some(sid)).await?,
                    None => resolve_session_path(&conn, None)
                        .await
                        .unwrap_or_else(|_| LOGIN1_SESSION_AUTO.to_owned()),
                };
                conn.call_method(
                    Some(LOGIN1_DEST),
                    path.as_str(),
                    Some(LOGIN1_SESSION_IFACE),
                    method,
                    &(),
                )
                .await
                .map_err(|e| WaywiError::dbus(format!("Session.{method} failed: {e}")))?;
                Ok(())
            },
        )
    }

    fn call_session_bool_hint(
        self,
        session_id: Option<&str>,
        method: &'static str,
        coalesce_tag: &'static str,
        value: bool,
    ) -> Result<()> {
        let explicit = parse_optional_session_id(session_id)?;
        let target = explicit
            .clone()
            .unwrap_or_else(|| LOGIN1_SESSION_AUTO.to_owned());
        let coalesce = format!("logind:{coalesce_tag}:{target}");
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::Desktop,
                DbusBus::System,
                format!("Session.{method}"),
                target,
            )
            .with_coalesce(coalesce),
            move |conn| async move {
                let path = match explicit.as_deref() {
                    Some(sid) => resolve_session_path(&conn, Some(sid)).await?,
                    None => resolve_session_path(&conn, None)
                        .await
                        .unwrap_or_else(|_| LOGIN1_SESSION_AUTO.to_owned()),
                };
                conn.call_method(
                    Some(LOGIN1_DEST),
                    path.as_str(),
                    Some(LOGIN1_SESSION_IFACE),
                    method,
                    &(value,),
                )
                .await
                .map_err(|e| WaywiError::dbus(format!("Session.{method} failed: {e}")))?;
                Ok(())
            },
        )
    }
}

fn parse_optional_session_id(session_id: Option<&str>) -> Result<Option<String>> {
    match session_id {
        Some(sid) => {
            let trimmed = sid.trim();
            if trimmed.is_empty() {
                return Err(WaywiError::dbus("empty logind session_id"));
            }
            if trimmed.starts_with('/') {
                Ok(Some(validate_object_path(trimmed, "logind session path")?))
            } else {
                Ok(Some(trimmed.to_owned()))
            }
        }
        None => Ok(None),
    }
}

const fn interactive_timeout(interactive: bool) -> Duration {
    dbus_interactive_timeout(interactive, DBUS_FAST_TIMEOUT)
}

async fn call_manager_reboot(conn: &zbus::Connection, interactive: bool) -> Result<()> {
    conn.call_method(
        Some(LOGIN1_DEST),
        LOGIN1_MANAGER_PATH,
        Some(LOGIN1_MANAGER_IFACE),
        "Reboot",
        &(interactive,),
    )
    .await
    .map_err(|e| WaywiError::dbus(format!("Manager.Reboot failed: {e}")))?;
    Ok(())
}

async fn call_manager_unit<B>(
    conn: &zbus::Connection,
    method: &'static str,
    body: &B,
    interactive: bool,
) -> Result<()>
where
    B: serde::ser::Serialize + zbus::zvariant::DynamicType,
{
    if interactive {
        let proxy = build_manager_proxy(conn).await?;
        let _: Option<()> = proxy
            .call_with_flags(
                method,
                zbus::proxy::MethodFlags::AllowInteractiveAuth.into(),
                body,
            )
            .await
            .map_err(|e| WaywiError::dbus(format!("Manager.{method} failed: {e}")))?;
    } else {
        conn.call_method(
            Some(LOGIN1_DEST),
            LOGIN1_MANAGER_PATH,
            Some(LOGIN1_MANAGER_IFACE),
            method,
            body,
        )
        .await
        .map_err(|e| WaywiError::dbus(format!("Manager.{method} failed: {e}")))?;
    }
    Ok(())
}

async fn call_manager_reply<B, R>(
    conn: &zbus::Connection,
    method: &'static str,
    body: &B,
    interactive: bool,
) -> Result<R>
where
    B: serde::ser::Serialize + zbus::zvariant::DynamicType,
    R: for<'d> zbus::zvariant::DynamicDeserialize<'d>
        + serde::de::DeserializeOwned
        + zbus::zvariant::Type,
{
    if interactive {
        let proxy = build_manager_proxy(conn).await?;
        let reply: Option<R> = proxy
            .call_with_flags(
                method,
                zbus::proxy::MethodFlags::AllowInteractiveAuth.into(),
                body,
            )
            .await
            .map_err(|e| WaywiError::dbus(format!("Manager.{method} failed: {e}")))?;
        reply.ok_or_else(|| WaywiError::dbus(format!("Manager.{method} returned empty reply")))
    } else {
        let reply = conn
            .call_method(
                Some(LOGIN1_DEST),
                LOGIN1_MANAGER_PATH,
                Some(LOGIN1_MANAGER_IFACE),
                method,
                body,
            )
            .await
            .map_err(|e| WaywiError::dbus(format!("Manager.{method} failed: {e}")))?;
        reply
            .body()
            .deserialize()
            .map_err(|e| WaywiError::dbus(e.to_string()))
    }
}

async fn build_manager_proxy(conn: &zbus::Connection) -> Result<zbus::Proxy<'static>> {
    zbus::proxy::Builder::<zbus::Proxy<'static>>::new(conn)
        .cache_properties(zbus::proxy::CacheProperties::No)
        .destination(LOGIN1_DEST)
        .and_then(|b| b.path(LOGIN1_MANAGER_PATH))
        .and_then(|b| b.interface(LOGIN1_MANAGER_IFACE))
        .map_err(|e| WaywiError::dbus(format!("logind manager proxy config failed: {e}")))?
        .build()
        .await
        .map_err(|e| WaywiError::dbus(format!("logind manager proxy build failed: {e}")))
}

pub struct LogindWorker {
    _handle: DbusWorkerHandle,
}

impl LogindWorker {
    pub fn spawn(sender: calloop::channel::Sender<LogindEvent>, shared: DbusSharedBus) -> Self {
        Self {
            _handle: DbusWorkerHandle::spawn("waywi-dbus-logind", move |stop_sig| {
                let Ok(conn) = connect_shared_bus(DbusBus::System, &shared) else {
                    return;
                };
                futures_lite::future::block_on(async move {
                    let mut cached_caps = read_power_capabilities(&conn).await;
                    let mut last_snap = read_logind_snapshot(&conn, cached_caps).await.ok();
                    if let Some(ref s) = last_snap {
                        let _ = sender.send(LogindEvent::Snapshot(Box::new(s.clone())));
                    }

                    let Ok(rule) = zbus::MatchRule::builder()
                        .msg_type(zbus::message::Type::Signal)
                        .sender(LOGIN1_DEST)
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
                        dispatch_logind_signal(&msg, &sender);

                        // Process any additional queued signals immediately so we preserve every
                        // discrete signal while refreshing the snapshot once per burst.
                        let mut stream_closed = false;
                        while let Some(item) = futures_lite::future::poll_once(stream.next()).await
                        {
                            match item {
                                Some(Ok(extra)) => dispatch_logind_signal(&extra, &sender),
                                Some(Err(_)) | None => {
                                    stream_closed = true;
                                    break;
                                }
                            }
                        }

                        if let Ok(mut snap) = read_logind_snapshot(&conn, cached_caps).await {
                            let inhibitors_changed = last_snap
                                .as_ref()
                                .is_none_or(|prev| prev.block_inhibited != snap.block_inhibited);
                            if inhibitors_changed {
                                cached_caps = read_power_capabilities(&conn).await;
                                snap.power_capabilities = cached_caps;
                            }
                            if last_snap.as_ref() != Some(&snap) {
                                last_snap = Some(snap.clone());
                                let _ = sender.send(LogindEvent::Snapshot(Box::new(snap)));
                            }
                        }
                        if stream_closed {
                            break;
                        }
                    }
                });
            }),
        }
    }
}

fn dispatch_logind_signal(msg: &zbus::Message, sender: &calloop::channel::Sender<LogindEvent>) {
    match msg.header().member().map(|m| m.as_str()) {
        Some("PreparingForSleep") => {
            if let Ok(v) = msg.body().deserialize::<bool>() {
                let _ = sender.send(LogindEvent::PreparingForSleep(v));
            }
        }
        Some("PreparingForShutdown") => {
            if let Ok(v) = msg.body().deserialize::<bool>() {
                let _ = sender.send(LogindEvent::PreparingForShutdown(v));
            }
        }
        Some("Lock") => {
            let _ = sender.send(LogindEvent::LockRequested);
        }
        Some("Unlock") => {
            let _ = sender.send(LogindEvent::UnlockRequested);
        }
        _ => {}
    }
}

async fn resolve_session_path(
    conn: &zbus::Connection,
    explicit_session_id: Option<&str>,
) -> Result<String> {
    if let Some(sid) = explicit_session_id {
        if sid.starts_with('/') {
            return Ok(sid.to_owned());
        }
        let reply = conn
            .call_method(
                Some(LOGIN1_DEST),
                LOGIN1_MANAGER_PATH,
                Some(LOGIN1_MANAGER_IFACE),
                "GetSession",
                &(sid,),
            )
            .await
            .map_err(|e| WaywiError::dbus(format!("Manager.GetSession({sid}) failed: {e}")))?;
        let p: OwnedObjectPath = reply
            .body()
            .deserialize()
            .map_err(|e| WaywiError::dbus(e.to_string()))?;
        return Ok(p.to_string());
    }

    if let Ok(sid) = env::var("XDG_SESSION_ID")
        && !sid.trim().is_empty()
        && let Ok(reply) = conn
            .call_method(
                Some(LOGIN1_DEST),
                LOGIN1_MANAGER_PATH,
                Some(LOGIN1_MANAGER_IFACE),
                "GetSession",
                &(sid.trim(),),
            )
            .await
        && let Ok(p) = reply.body().deserialize::<OwnedObjectPath>()
    {
        return Ok(p.to_string());
    }
    if let Ok(reply) = conn
        .call_method(
            Some(LOGIN1_DEST),
            LOGIN1_MANAGER_PATH,
            Some(LOGIN1_MANAGER_IFACE),
            "GetSessionByPID",
            &(std::process::id(),),
        )
        .await
        && let Ok(p) = reply.body().deserialize::<OwnedObjectPath>()
    {
        return Ok(p.to_string());
    }
    if let Some((_, display_path)) = super::polkit::resolve_user_display_session(conn).await {
        return Ok(display_path);
    }
    Err(WaywiError::dbus(
        "failed to resolve active logind session path via GetSessionByPID or User.Display",
    ))
}

async fn query_can(conn: &zbus::Connection, method: &'static str) -> PowerActionSupport {
    let Ok(reply) = conn
        .call_method(
            Some(LOGIN1_DEST),
            LOGIN1_MANAGER_PATH,
            Some(LOGIN1_MANAGER_IFACE),
            method,
            &(),
        )
        .await
    else {
        return PowerActionSupport::NotAvailable;
    };
    reply
        .body()
        .deserialize::<String>()
        .map(|s| PowerActionSupport::from_logind_str(&s))
        .unwrap_or(PowerActionSupport::NotAvailable)
}

async fn read_power_capabilities(conn: &zbus::Connection) -> LogindPowerCapabilities {
    use futures_lite::future::zip;
    let (
        (
            ((power_off, reboot), (reboot_to_firmware_setup, reboot_to_boot_loader_entry)),
            ((reboot_to_boot_loader_menu, reboot_parameter), (suspend, hibernate)),
        ),
        ((hybrid_sleep, suspend_then_hibernate), (soft_reboot, halt)),
    ) = zip(
        zip(
            zip(
                zip(query_can(conn, "CanPowerOff"), query_can(conn, "CanReboot")),
                zip(
                    query_can(conn, "CanRebootToFirmwareSetup"),
                    query_can(conn, "CanRebootToBootLoaderEntry"),
                ),
            ),
            zip(
                zip(
                    query_can(conn, "CanRebootToBootLoaderMenu"),
                    query_can(conn, "CanRebootParameter"),
                ),
                zip(
                    query_can(conn, "CanSuspend"),
                    query_can(conn, "CanHibernate"),
                ),
            ),
        ),
        zip(
            zip(
                query_can(conn, "CanHybridSleep"),
                query_can(conn, "CanSuspendThenHibernate"),
            ),
            zip(query_can(conn, "CanSoftReboot"), query_can(conn, "CanHalt")),
        ),
    )
    .await;
    LogindPowerCapabilities {
        power_off,
        reboot,
        reboot_to_firmware_setup,
        reboot_to_boot_loader_entry,
        reboot_to_boot_loader_menu,
        reboot_parameter,
        suspend,
        hibernate,
        hybrid_sleep,
        suspend_then_hibernate,
        soft_reboot,
        halt,
    }
}

async fn read_logind_snapshot(
    conn: &zbus::Connection,
    power_capabilities: LogindPowerCapabilities,
) -> Result<LogindSnapshot> {
    let mgr = get_all(conn, LOGIN1_DEST, LOGIN1_MANAGER_PATH, LOGIN1_MANAGER_IFACE).await?;
    let session_path = resolve_session_path(conn, None)
        .await
        .unwrap_or_else(|_| LOGIN1_SESSION_AUTO.to_owned());
    let sess = get_all(conn, LOGIN1_DEST, &session_path, LOGIN1_SESSION_IFACE)
        .await
        .unwrap_or_default();
    Ok(assemble_logind_snapshot(
        session_path,
        &mgr,
        &sess,
        power_capabilities,
    ))
}

impl std::fmt::Debug for LogindWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LogindWorker").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_optional_session_id_for_hints_and_session_actions() {
        assert_eq!(parse_optional_session_id(None).unwrap(), None);
        assert_eq!(
            parse_optional_session_id(Some("  c2  ")).unwrap(),
            Some("c2".to_owned())
        );
        assert_eq!(
            parse_optional_session_id(Some("/org/freedesktop/login1/session/_32")).unwrap(),
            Some("/org/freedesktop/login1/session/_32".to_owned())
        );
        assert!(parse_optional_session_id(Some("")).is_err());
        assert!(parse_optional_session_id(Some("   ")).is_err());
        assert!(parse_optional_session_id(Some("/invalid/path//double")).is_err());
    }
}

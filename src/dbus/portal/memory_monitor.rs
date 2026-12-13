use crate::arena::FrameSharedFn;
use crate::subscription::{Subscription, SubscriptionSpec};

use super::super::client::{DbusSharedBus, connect_shared_bus_async};
use super::super::types::{Dbus, DbusBus};
use super::super::worker::DbusWorkerHandle;
use super::types::{LowMemoryEvent, LowMemorySource};
use super::{PORTAL_DEST, PORTAL_MEMORY_MONITOR_IFACE, PORTAL_PATH};

const SYSTEM_LOW_MEMORY_DEST: &str = "org.freedesktop.LowMemoryMonitor";
const SYSTEM_LOW_MEMORY_PATH: &str = "/org/freedesktop/LowMemoryMonitor";
const SYSTEM_LOW_MEMORY_IFACE: &str = "org.freedesktop.LowMemoryMonitor";

impl Dbus {
    /// Subscribes to low-memory pressure warnings (`LowMemoryWarning(level: u8)`).
    ///
    /// Probes `org.freedesktop.portal.MemoryMonitor` on the session bus first (sandbox-safe) and
    /// falls back automatically to `org.freedesktop.LowMemoryMonitor` on the system bus when no
    /// portal memory monitor is exported. Pair with [`EffectCtx::trim_memory`](crate::EffectCtx::trim_memory)
    /// to reclaim idle caches under system memory pressure.
    pub fn memory_monitor<M: 'static>(
        map: impl Fn(LowMemoryEvent) -> M + 'static,
    ) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusMemoryMonitor {
                map: FrameSharedFn::new(map),
            },
        }
    }
}

/// Dedicated listener thread for `org.freedesktop.portal.MemoryMonitor` with automatic fallback
/// to `org.freedesktop.LowMemoryMonitor`.
pub(crate) struct MemoryMonitorWorker(#[allow(dead_code)] DbusWorkerHandle);

impl MemoryMonitorWorker {
    pub(crate) fn spawn(
        sender: calloop::channel::Sender<LowMemoryEvent>,
        session_shared: DbusSharedBus,
        system_shared: DbusSharedBus,
    ) -> Self {
        Self(DbusWorkerHandle::spawn(
            "waywi-dbus-mem-monitor",
            move |stop_sig| {
                futures_lite::future::block_on(async move {
                    let portal_conn = if let Ok(conn) =
                        connect_shared_bus_async(DbusBus::Session, &session_shared).await
                    {
                        let has_portal = conn
                            .call_method(
                                Some(PORTAL_DEST),
                                PORTAL_PATH,
                                Some("org.freedesktop.DBus.Properties"),
                                "Get",
                                &(PORTAL_MEMORY_MONITOR_IFACE, "version"),
                            )
                            .await
                            .is_ok();
                        has_portal.then_some(conn)
                    } else {
                        None
                    };

                    let (conn, source, rule) = if let Some(conn) = portal_conn {
                        let Ok(rule) = zbus::MatchRule::builder()
                            .msg_type(zbus::message::Type::Signal)
                            .sender(PORTAL_DEST)
                            .and_then(|b| b.interface(PORTAL_MEMORY_MONITOR_IFACE))
                            .and_then(|b| b.member("LowMemoryWarning"))
                            .and_then(|b| b.path(PORTAL_PATH))
                        else {
                            return;
                        };
                        (conn, LowMemorySource::Portal, rule.build())
                    } else {
                        let Ok(conn) =
                            connect_shared_bus_async(DbusBus::System, &system_shared).await
                        else {
                            return;
                        };
                        let Ok(rule) = zbus::MatchRule::builder()
                            .msg_type(zbus::message::Type::Signal)
                            .sender(SYSTEM_LOW_MEMORY_DEST)
                            .and_then(|b| b.interface(SYSTEM_LOW_MEMORY_IFACE))
                            .and_then(|b| b.member("LowMemoryWarning"))
                            .and_then(|b| b.path(SYSTEM_LOW_MEMORY_PATH))
                        else {
                            return;
                        };
                        (conn, LowMemorySource::System, rule.build())
                    };

                    let Ok(mut stream) =
                        zbus::MessageStream::for_match_rule(rule, &conn, Some(32)).await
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
                        let Some(item) = next_msg else {
                            break;
                        };
                        match item {
                            Some(Ok(msg)) => {
                                if let Ok(level) = msg.body().deserialize::<u8>() {
                                    let _ = sender.send(LowMemoryEvent { level, source });
                                }
                            }
                            Some(Err(_)) | None => break,
                        }
                    }
                });
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::super::types::{LowMemoryEvent, LowMemorySeverity, LowMemorySource};

    #[test]
    fn classifies_low_memory_warning_levels() {
        assert_eq!(
            LowMemoryEvent {
                level: 50,
                source: LowMemorySource::Portal,
            }
            .severity(),
            LowMemorySeverity::Low
        );
        assert_eq!(
            LowMemoryEvent {
                level: 100,
                source: LowMemorySource::System,
            }
            .severity(),
            LowMemorySeverity::Medium
        );
        assert_eq!(
            LowMemoryEvent {
                level: 255,
                source: LowMemorySource::Portal,
            }
            .severity(),
            LowMemorySeverity::Critical
        );
    }
}

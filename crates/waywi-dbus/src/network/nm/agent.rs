use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use zbus::zvariant::{ObjectPath, OwnedValue, Value};

use super::super::super::worker::{
    AsyncReplySlot, AsyncStopSignal, DaemonOwnerAction, DaemonOwnerTracker, DbusWorkerHandle,
    parse_name_owner_changed, query_name_owner, race_stop, send_no_reply,
    subscribe_name_owner_changed,
};
use super::super::super::zvariant_helpers::dict_str;
use super::types::{NmSecretAgentEvent, NmSecretAgentReply, NmSecretAgentRequest};
use super::{NM_AGENT_MGR_IFACE, NM_AGENT_MGR_PATH, NM_DEST, NM_SECRET_AGENT_PATH};

const NM_SECRET_AGENT_IFACE: &str = "org.freedesktop.NetworkManager.SecretAgent";

/// Official `org.freedesktop.NetworkManager.SecretAgent.*` D-Bus error responses verified against
/// `libnm`'s `NMSecretAgentError` domain.
#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.NetworkManager.SecretAgent")]
pub(super) enum NmSecretAgentDbusError {
    #[zbus(error)]
    ZBus(zbus::Error),
    UserCanceled(String),
    AgentCanceled(String),
}

/// Internal pending reply distinguishing explicit user cancellation (`UserCanceled`) from
/// daemon-initiated `CancelGetSecrets` / service loss (`AgentCanceled`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PendingNmSecretReply {
    User(NmSecretAgentReply),
    DaemonCancelled,
}

pub(crate) type NmSecretReplySlot = AsyncReplySlot<PendingNmSecretReply>;
pub(crate) type PendingNmSecretMap = Arc<Mutex<HashMap<u64, Arc<NmSecretReplySlot>>>>;

fn cancel_all_nm_secrets(pending: &PendingNmSecretMap) {
    let slots: Vec<Arc<NmSecretReplySlot>> = match pending.lock() {
        Ok(mut map) => map.drain().map(|(_, s)| s).collect(),
        Err(poisoned) => poisoned.into_inner().drain().map(|(_, s)| s).collect(),
    };
    for slot in slots {
        slot.resolve(PendingNmSecretReply::DaemonCancelled);
    }
}

struct NmSecretAgentIface {
    next_id: AtomicU64,
    sender: calloop::channel::Sender<NmSecretAgentEvent>,
    pending: PendingNmSecretMap,
    stop: AsyncStopSignal,
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.SecretAgent")]
impl NmSecretAgentIface {
    async fn get_secrets(
        &self,
        connection: HashMap<String, HashMap<String, OwnedValue>>,
        connection_path: ObjectPath<'_>,
        setting_name: &str,
        hints: Vec<String>,
        flags: u32,
    ) -> std::result::Result<HashMap<String, HashMap<String, OwnedValue>>, NmSecretAgentDbusError>
    {
        let conn_sec = connection.get("connection");
        let connection_id = conn_sec.and_then(|c| dict_str(c, "id")).unwrap_or_default();
        let connection_type = conn_sec
            .and_then(|c| dict_str(c, "type"))
            .unwrap_or_default();
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let slot = NmSecretReplySlot::new();
        if let Ok(mut map) = self.pending.lock() {
            map.insert(id, Arc::clone(&slot));
        }
        let _ = self
            .sender
            .send(NmSecretAgentEvent::GetSecrets(NmSecretAgentRequest {
                request_id: id,
                connection_path: connection_path.to_string(),
                connection_id,
                connection_type,
                setting_name: setting_name.to_owned(),
                hints,
                flags,
            }));

        let reply = futures_lite::future::or(slot.wait(), async {
            self.stop.wait_stopped().await;
            None
        })
        .await
        .unwrap_or(PendingNmSecretReply::DaemonCancelled);

        if let Ok(mut map) = self.pending.lock() {
            map.remove(&id);
        }

        match reply {
            PendingNmSecretReply::User(NmSecretAgentReply::Secrets(kv)) => {
                let mut inner: HashMap<String, OwnedValue> = HashMap::with_capacity(kv.len());
                for (k, v) in kv {
                    if let Ok(ov) = OwnedValue::try_from(Value::from(v)) {
                        inner.insert(k, ov);
                    }
                }
                let mut out = HashMap::new();
                out.insert(setting_name.to_owned(), inner);
                Ok(out)
            }
            PendingNmSecretReply::User(NmSecretAgentReply::Cancelled) => Err(
                NmSecretAgentDbusError::UserCanceled("User canceled secret request".into()),
            ),
            PendingNmSecretReply::DaemonCancelled => Err(NmSecretAgentDbusError::AgentCanceled(
                "Secret request canceled by NetworkManager".into(),
            )),
        }
    }

    async fn cancel_get_secrets(
        &self,
        connection_path: ObjectPath<'_>,
        setting_name: &str,
    ) -> zbus::fdo::Result<()> {
        let _ = self.sender.send(NmSecretAgentEvent::CancelGetSecrets {
            connection_path: connection_path.to_string(),
            setting_name: setting_name.to_owned(),
        });
        Ok(())
    }

    async fn save_secrets(
        &self,
        _connection: HashMap<String, HashMap<String, OwnedValue>>,
        _connection_path: ObjectPath<'_>,
    ) -> zbus::fdo::Result<()> {
        Ok(())
    }

    async fn delete_secrets(
        &self,
        _connection: HashMap<String, HashMap<String, OwnedValue>>,
        _connection_path: ObjectPath<'_>,
    ) -> zbus::fdo::Result<()> {
        Ok(())
    }
}

async fn register_nm_secret_agent(conn: &zbus::Connection) -> std::result::Result<(), zbus::Error> {
    conn.call_method(
        Some(NM_DEST),
        NM_AGENT_MGR_PATH,
        Some(NM_AGENT_MGR_IFACE),
        "Register",
        &("waywi",),
    )
    .await?;
    Ok(())
}

pub struct NmSecretAgentWorker {
    pending: PendingNmSecretMap,
    handle: DbusWorkerHandle,
}

impl NmSecretAgentWorker {
    pub(crate) fn spawn(
        sender: calloop::channel::Sender<NmSecretAgentEvent>,
        pending: PendingNmSecretMap,
    ) -> Self {
        let pending_thread = Arc::clone(&pending);
        let handle = DbusWorkerHandle::spawn("waywi-dbus-nm-agent", move |stop_sig| {
            futures_lite::future::block_on(async move {
                let iface = NmSecretAgentIface {
                    next_id: AtomicU64::new(1),
                    sender: sender.clone(),
                    pending: Arc::clone(&pending_thread),
                    stop: stop_sig.clone(),
                };
                let Some(conn_res) = race_stop(&stop_sig, async {
                    match zbus::connection::Builder::system() {
                        Ok(b) => match b.serve_at(NM_SECRET_AGENT_PATH, iface) {
                            Ok(b2) => b2.build().await,
                            Err(e) => Err(e),
                        },
                        Err(e) => Err(e),
                    }
                })
                .await
                else {
                    return;
                };
                let conn = match conn_res {
                    Ok(c) => c,
                    Err(e) => {
                        let _ = sender.send(NmSecretAgentEvent::Error(format!(
                            "failed to initialize NM SecretAgent server: {e}"
                        )));
                        return;
                    }
                };

                if !subscribe_name_owner_changed(&conn, &stop_sig, NM_DEST).await {
                    return;
                }
                let mut tracker = DaemonOwnerTracker::default();
                let initial_owner = query_name_owner(&conn, &stop_sig, NM_DEST).await;
                if stop_sig.is_stopped() {
                    return;
                }
                if let Some(reg_res) = race_stop(&stop_sig, register_nm_secret_agent(&conn)).await {
                    match reg_res {
                        Ok(()) => {
                            tracker.mark_registered(initial_owner);
                            let _ = sender.send(NmSecretAgentEvent::Ready);
                        }
                        Err(e) => {
                            let _ = sender.send(NmSecretAgentEvent::Error(format!(
                                "AgentManager.Register failed: {e}"
                            )));
                        }
                    }
                } else {
                    return;
                }

                // Intercept incoming CancelGetSecrets calls directly on the raw stream so an
                // in-flight GetSecrets `.await` wakes immediately even while zbus serializes
                // ObjectServer method dispatch, and watch NameOwnerChanged for NM restarts.
                let mut raw_stream = zbus::MessageStream::from(&conn);
                use futures_lite::StreamExt;
                while !stop_sig.is_stopped() {
                    let Some(Some(Ok(msg))) = race_stop(&stop_sig, raw_stream.next()).await else {
                        break;
                    };
                    let header = msg.header();
                    if header.message_type() == zbus::message::Type::MethodCall
                        && header.path().map(|p| p.as_str()) == Some(NM_SECRET_AGENT_PATH)
                        && header.interface().map(|i| i.as_str()) == Some(NM_SECRET_AGENT_IFACE)
                        && header.member().map(|m| m.as_str()) == Some("CancelGetSecrets")
                    {
                        cancel_all_nm_secrets(&pending_thread);
                    } else if let Some(new_owner) = parse_name_owner_changed(&msg, NM_DEST) {
                        match tracker.on_owner_changed(new_owner) {
                            DaemonOwnerAction::Ignore => {}
                            DaemonOwnerAction::Lost => {
                                cancel_all_nm_secrets(&pending_thread);
                            }
                            DaemonOwnerAction::Reacquire(owner) => {
                                cancel_all_nm_secrets(&pending_thread);
                                match race_stop(&stop_sig, register_nm_secret_agent(&conn)).await {
                                    Some(Ok(())) => {
                                        tracker.mark_registered(Some(owner));
                                        let _ = sender.send(NmSecretAgentEvent::Ready);
                                    }
                                    Some(Err(e)) => {
                                        let _ = sender.send(NmSecretAgentEvent::Error(format!(
                                            "AgentManager.Register re-register failed: {e}"
                                        )));
                                    }
                                    None => break,
                                }
                            }
                        }
                    }
                }
                cancel_all_nm_secrets(&pending_thread);
                send_no_reply(
                    &conn,
                    NM_DEST,
                    NM_AGENT_MGR_PATH,
                    NM_AGENT_MGR_IFACE,
                    "Unregister",
                    &(),
                )
                .await;
            });
        });
        Self { pending, handle }
    }
}

impl Drop for NmSecretAgentWorker {
    fn drop(&mut self) {
        self.handle.trigger_stop();
        cancel_all_nm_secrets(&self.pending);
    }
}

impl std::fmt::Debug for NmSecretAgentWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NmSecretAgentWorker")
            .finish_non_exhaustive()
    }
}

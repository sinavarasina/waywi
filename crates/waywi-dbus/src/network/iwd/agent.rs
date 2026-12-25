use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use zbus::zvariant::ObjectPath;

use super::super::super::worker::{
    AsyncReplySlot, AsyncStopSignal, DaemonOwnerAction, DaemonOwnerTracker, DbusWorkerHandle,
    parse_name_owner_changed, query_name_owner, race_stop, send_no_reply,
    subscribe_name_owner_changed,
};
use super::types::{IwdAgentEvent, IwdAgentReply, IwdAgentRequest};
use super::{IWD_AGENT_MGR_IFACE, IWD_AGENT_MGR_PATH, IWD_AGENT_PATH, IWD_DEST};

const IWD_AGENT_IFACE: &str = "net.connman.iwd.Agent";

/// Official `net.connman.iwd.Agent.Error.*` D-Bus error responses returned by `net.connman.iwd.Agent`.
#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "net.connman.iwd.Agent.Error")]
pub(super) enum IwdAgentDbusError {
    #[zbus(error)]
    ZBus(zbus::Error),
    Canceled(String),
}

pub(crate) type IwdAgentReplySlot = AsyncReplySlot<IwdAgentReply>;
pub(crate) type PendingIwdAgentMap = Arc<Mutex<HashMap<u64, Arc<IwdAgentReplySlot>>>>;

pub(crate) fn cancel_all_iwd_agent_slots(pending: &PendingIwdAgentMap) {
    let slots: Vec<Arc<IwdAgentReplySlot>> = match pending.lock() {
        Ok(mut map) => map.drain().map(|(_, s)| s).collect(),
        Err(poisoned) => poisoned.into_inner().drain().map(|(_, s)| s).collect(),
    };
    for slot in slots {
        slot.resolve(IwdAgentReply::Cancelled);
    }
}

struct IwdAgentIface {
    next_id: AtomicU64,
    sender: calloop::channel::Sender<IwdAgentEvent>,
    pending: PendingIwdAgentMap,
    stop: AsyncStopSignal,
}

impl IwdAgentIface {
    async fn await_reply(&self, request: IwdAgentRequest, id: u64) -> IwdAgentReply {
        let slot = Arc::new(AsyncReplySlot::new());
        if let Ok(mut map) = self.pending.lock() {
            map.insert(id, Arc::clone(&slot));
        }
        let _ = self.sender.send(IwdAgentEvent::Request(request));

        let reply = futures_lite::future::or(slot.wait(), async {
            self.stop.wait_stopped().await;
            Some(IwdAgentReply::Cancelled)
        })
        .await
        .unwrap_or(IwdAgentReply::Cancelled);

        if let Ok(mut map) = self.pending.lock() {
            map.remove(&id);
        }
        reply
    }
}

#[zbus::interface(name = "net.connman.iwd.Agent")]
impl IwdAgentIface {
    async fn release(&self) {
        cancel_all_iwd_agent_slots(&self.pending);
        let _ = self.sender.send(IwdAgentEvent::Released);
    }

    async fn request_passphrase(
        &self,
        network: ObjectPath<'_>,
    ) -> std::result::Result<String, IwdAgentDbusError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        match self
            .await_reply(
                IwdAgentRequest::Passphrase {
                    request_id: id,
                    network_path: network.to_string(),
                },
                id,
            )
            .await
        {
            IwdAgentReply::Passphrase(secret) => Ok(secret),
            _ => Err(IwdAgentDbusError::Canceled("Canceled by user".into())),
        }
    }

    async fn request_private_key_passphrase(
        &self,
        network: ObjectPath<'_>,
    ) -> std::result::Result<String, IwdAgentDbusError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        match self
            .await_reply(
                IwdAgentRequest::PrivateKeyPassphrase {
                    request_id: id,
                    network_path: network.to_string(),
                },
                id,
            )
            .await
        {
            IwdAgentReply::Passphrase(secret) => Ok(secret),
            _ => Err(IwdAgentDbusError::Canceled("Canceled by user".into())),
        }
    }

    async fn request_user_name_and_password(
        &self,
        network: ObjectPath<'_>,
    ) -> std::result::Result<(String, String), IwdAgentDbusError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        match self
            .await_reply(
                IwdAgentRequest::UserNameAndPassword {
                    request_id: id,
                    network_path: network.to_string(),
                },
                id,
            )
            .await
        {
            IwdAgentReply::UserNameAndPassword { username, password } => Ok((username, password)),
            _ => Err(IwdAgentDbusError::Canceled("Canceled by user".into())),
        }
    }

    async fn request_user_password(
        &self,
        network: ObjectPath<'_>,
        user_name: &str,
    ) -> std::result::Result<String, IwdAgentDbusError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        match self
            .await_reply(
                IwdAgentRequest::UserPassword {
                    request_id: id,
                    network_path: network.to_string(),
                    user_name: user_name.to_owned(),
                },
                id,
            )
            .await
        {
            IwdAgentReply::Passphrase(secret) => Ok(secret),
            _ => Err(IwdAgentDbusError::Canceled("Canceled by user".into())),
        }
    }

    async fn cancel(&self, reason: &str) {
        cancel_all_iwd_agent_slots(&self.pending);
        let _ = self.sender.send(IwdAgentEvent::Cancelled {
            reason: reason.to_owned(),
        });
    }
}

async fn register_iwd_agent(
    conn: &zbus::Connection,
    agent_obj: &ObjectPath<'_>,
) -> std::result::Result<(), zbus::Error> {
    conn.call_method(
        Some(IWD_DEST),
        IWD_AGENT_MGR_PATH,
        Some(IWD_AGENT_MGR_IFACE),
        "RegisterAgent",
        &(agent_obj,),
    )
    .await?;
    Ok(())
}

/// Dedicated background worker registering `net.connman.iwd.Agent` with `AgentManager`,
/// automatically re-registering across `iwd.service` restarts and intercepting `Cancel`/`Release`
/// directly on the connection stream so in-flight prompts wake immediately.
pub struct IwdAgentWorker {
    pending: PendingIwdAgentMap,
    handle: DbusWorkerHandle,
}

impl IwdAgentWorker {
    pub(crate) fn spawn(
        sender: calloop::channel::Sender<IwdAgentEvent>,
        pending: PendingIwdAgentMap,
    ) -> Self {
        let pending_cl = Arc::clone(&pending);
        let handle = DbusWorkerHandle::spawn("waywi-dbus-iwd-agent", move |stop_sig| {
            futures_lite::future::block_on(async move {
                let iface = IwdAgentIface {
                    next_id: AtomicU64::new(1),
                    sender: sender.clone(),
                    pending: Arc::clone(&pending_cl),
                    stop: stop_sig.clone(),
                };
                let Some(conn_res) = race_stop(&stop_sig, async {
                    match zbus::connection::Builder::system() {
                        Ok(b) => match b.serve_at(IWD_AGENT_PATH, iface) {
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
                        let _ = sender.send(IwdAgentEvent::Error(format!(
                            "failed to initialize iwd Agent server: {e}"
                        )));
                        return;
                    }
                };
                let Ok(agent_obj) = ObjectPath::try_from(IWD_AGENT_PATH) else {
                    return;
                };

                if !subscribe_name_owner_changed(&conn, &stop_sig, IWD_DEST).await {
                    return;
                }
                let mut tracker = DaemonOwnerTracker::default();
                let initial_owner = query_name_owner(&conn, &stop_sig, IWD_DEST).await;
                if stop_sig.is_stopped() {
                    return;
                }
                if let Some(reg_res) =
                    race_stop(&stop_sig, register_iwd_agent(&conn, &agent_obj)).await
                {
                    match reg_res {
                        Ok(()) => {
                            tracker.mark_registered(initial_owner);
                            let _ = sender.send(IwdAgentEvent::Registered);
                        }
                        Err(e) => {
                            let _ = sender.send(IwdAgentEvent::Error(format!(
                                "iwd AgentManager.RegisterAgent failed: {e}"
                            )));
                        }
                    }
                } else {
                    return;
                }

                // Intercept incoming `Cancel`/`Release` calls directly on the raw stream so an
                // in-flight `Request*` `.await` wakes immediately even while `zbus` serializes
                // `ObjectServer` method dispatch, and watch `NameOwnerChanged` for `iwd` restarts.
                let mut raw_stream = zbus::MessageStream::from(&conn);
                use futures_lite::StreamExt;
                while !stop_sig.is_stopped() {
                    let Some(Some(Ok(msg))) = race_stop(&stop_sig, raw_stream.next()).await else {
                        break;
                    };
                    let header = msg.header();
                    if header.message_type() == zbus::message::Type::MethodCall
                        && header.path().map(|p| p.as_str()) == Some(IWD_AGENT_PATH)
                        && header.interface().map(|i| i.as_str()) == Some(IWD_AGENT_IFACE)
                        && let Some("Cancel" | "Release") = header.member().map(|m| m.as_str())
                    {
                        cancel_all_iwd_agent_slots(&pending_cl);
                    } else if let Some(new_owner) = parse_name_owner_changed(&msg, IWD_DEST) {
                        match tracker.on_owner_changed(new_owner) {
                            DaemonOwnerAction::Ignore => {}
                            DaemonOwnerAction::Lost => {
                                cancel_all_iwd_agent_slots(&pending_cl);
                            }
                            DaemonOwnerAction::Reacquire(owner) => {
                                cancel_all_iwd_agent_slots(&pending_cl);
                                match race_stop(&stop_sig, register_iwd_agent(&conn, &agent_obj))
                                    .await
                                {
                                    Some(Ok(())) => {
                                        tracker.mark_registered(Some(owner));
                                        let _ = sender.send(IwdAgentEvent::Registered);
                                    }
                                    Some(Err(e)) => {
                                        let _ = sender.send(IwdAgentEvent::Error(format!(
                                            "iwd AgentManager.RegisterAgent re-register failed: {e}"
                                        )));
                                    }
                                    None => break,
                                }
                            }
                        }
                    }
                }

                cancel_all_iwd_agent_slots(&pending_cl);
                send_no_reply(
                    &conn,
                    IWD_DEST,
                    IWD_AGENT_MGR_PATH,
                    IWD_AGENT_MGR_IFACE,
                    "UnregisterAgent",
                    &(agent_obj,),
                )
                .await;
            });
        });
        Self { pending, handle }
    }
}

impl Drop for IwdAgentWorker {
    fn drop(&mut self) {
        self.handle.trigger_stop();
        cancel_all_iwd_agent_slots(&self.pending);
    }
}

impl std::fmt::Debug for IwdAgentWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IwdAgentWorker").finish_non_exhaustive()
    }
}

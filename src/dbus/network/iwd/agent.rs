use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use zbus::zvariant::ObjectPath;

use super::super::super::client::{DbusSharedBus, connect_shared_bus};
use super::super::super::types::DbusBus;
use super::super::super::worker::{AsyncReplySlot, AsyncStopSignal, DbusWorkerHandle};
use super::types::{IwdAgentEvent, IwdAgentReply, IwdAgentRequest};
use super::{IWD_AGENT_MGR_IFACE, IWD_AGENT_MGR_PATH, IWD_AGENT_PATH, IWD_DEST};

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

    async fn request_passphrase(&self, network: ObjectPath<'_>) -> zbus::fdo::Result<String> {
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
            _ => Err(zbus::fdo::Error::Failed(
                "net.connman.iwd.Error.Canceled".into(),
            )),
        }
    }

    async fn request_private_key_passphrase(
        &self,
        network: ObjectPath<'_>,
    ) -> zbus::fdo::Result<String> {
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
            _ => Err(zbus::fdo::Error::Failed(
                "net.connman.iwd.Error.Canceled".into(),
            )),
        }
    }

    async fn request_user_name_and_password(
        &self,
        network: ObjectPath<'_>,
    ) -> zbus::fdo::Result<(String, String)> {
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
            _ => Err(zbus::fdo::Error::Failed(
                "net.connman.iwd.Error.Canceled".into(),
            )),
        }
    }

    async fn request_user_password(
        &self,
        network: ObjectPath<'_>,
        user_name: &str,
    ) -> zbus::fdo::Result<String> {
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
            _ => Err(zbus::fdo::Error::Failed(
                "net.connman.iwd.Error.Canceled".into(),
            )),
        }
    }

    async fn cancel(&self, reason: &str) {
        cancel_all_iwd_agent_slots(&self.pending);
        let _ = self.sender.send(IwdAgentEvent::Cancelled {
            reason: reason.to_owned(),
        });
    }
}

/// Dedicated background worker registering `net.connman.iwd.Agent` with `AgentManager`.
pub(crate) struct IwdAgentWorker {
    pending: PendingIwdAgentMap,
    handle: DbusWorkerHandle,
}

impl IwdAgentWorker {
    pub(crate) fn spawn(
        sender: calloop::channel::Sender<IwdAgentEvent>,
        pending: PendingIwdAgentMap,
        shared: DbusSharedBus,
    ) -> Self {
        let pending_cl = Arc::clone(&pending);
        let handle = DbusWorkerHandle::spawn("waywi-dbus-iwd-agent", move |stop_sig| {
            let Ok(conn) = connect_shared_bus(DbusBus::System, &shared) else {
                let _ = sender.send(IwdAgentEvent::Error(
                    "failed to connect to system D-Bus for iwd agent".into(),
                ));
                return;
            };
            let iface = IwdAgentIface {
                next_id: AtomicU64::new(1),
                sender: sender.clone(),
                pending: Arc::clone(&pending_cl),
                stop: stop_sig.clone(),
            };
            futures_lite::future::block_on(async move {
                if let Err(e) = conn.object_server().at(IWD_AGENT_PATH, iface).await {
                    let _ = sender.send(IwdAgentEvent::Error(format!(
                        "iwd agent serve_at failed: {e}"
                    )));
                    return;
                }
                let Ok(agent_obj) = ObjectPath::try_from(IWD_AGENT_PATH) else {
                    return;
                };
                if let Err(e) = conn
                    .call_method(
                        Some(IWD_DEST),
                        IWD_AGENT_MGR_PATH,
                        Some(IWD_AGENT_MGR_IFACE),
                        "RegisterAgent",
                        &(agent_obj.clone(),),
                    )
                    .await
                {
                    let _ = sender.send(IwdAgentEvent::Error(format!(
                        "iwd AgentManager.RegisterAgent failed: {e}"
                    )));
                    let _ = conn
                        .object_server()
                        .remove::<IwdAgentIface, _>(IWD_AGENT_PATH)
                        .await;
                    return;
                }
                let _ = sender.send(IwdAgentEvent::Registered);

                stop_sig.wait_stopped().await;

                cancel_all_iwd_agent_slots(&pending_cl);
                let _ = conn
                    .call_method(
                        Some(IWD_DEST),
                        IWD_AGENT_MGR_PATH,
                        Some(IWD_AGENT_MGR_IFACE),
                        "UnregisterAgent",
                        &(agent_obj,),
                    )
                    .await;
                let _ = conn
                    .object_server()
                    .remove::<IwdAgentIface, _>(IWD_AGENT_PATH)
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

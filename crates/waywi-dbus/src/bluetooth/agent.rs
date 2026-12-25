use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use zbus::interface;
use zbus::zvariant::{ObjectPath, OwnedObjectPath};

use super::super::worker::{
    AsyncReplySlot, AsyncStopSignal, DaemonOwnerAction, DaemonOwnerTracker, DbusWorkerHandle,
    parse_name_owner_changed, query_name_owner, race_stop, send_no_reply,
    subscribe_name_owner_changed,
};
use super::{
    BLUEZ_AGENT_MGR_IFACE, BLUEZ_AGENT_OBJECT_PATH, BLUEZ_BUS_PATH, BLUEZ_DEST,
    BluetoothAgentEvent, BluetoothAgentReply, BluetoothAgentRequest,
};

const BLUEZ_AGENT_IFACE: &str = "org.bluez.Agent1";

/// Official `org.bluez.Error.*` D-Bus error responses returned by `org.bluez.Agent1`.
#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.bluez.Error")]
pub(super) enum BluezAgentDbusError {
    #[zbus(error)]
    ZBus(zbus::Error),
    Rejected(String),
    Canceled(String),
}

pub(crate) type AgentReplySlot = AsyncReplySlot<BluetoothAgentReply>;
pub(crate) type PendingAgentMap = Arc<Mutex<HashMap<u64, Arc<AgentReplySlot>>>>;

pub(crate) fn cancel_all_pending_slots(pending: &PendingAgentMap) {
    let slots: Vec<Arc<AgentReplySlot>> = match pending.lock() {
        Ok(mut guard) => guard.drain().map(|(_, s)| s).collect(),
        Err(poisoned) => poisoned.into_inner().drain().map(|(_, s)| s).collect(),
    };
    for slot in slots {
        slot.resolve(BluetoothAgentReply::Cancel);
    }
}

async fn register_bluez_agent(
    conn: &zbus::Connection,
    agent_path: &ObjectPath<'_>,
    sender: &calloop::channel::Sender<BluetoothAgentEvent>,
) -> std::result::Result<bool, zbus::Error> {
    conn.call_method(
        Some(BLUEZ_DEST),
        BLUEZ_BUS_PATH,
        Some(BLUEZ_AGENT_MGR_IFACE),
        "RegisterAgent",
        &(agent_path, "KeyboardDisplay"),
    )
    .await?;

    let is_default_agent = match conn
        .call_method(
            Some(BLUEZ_DEST),
            BLUEZ_BUS_PATH,
            Some(BLUEZ_AGENT_MGR_IFACE),
            "RequestDefaultAgent",
            &(agent_path,),
        )
        .await
    {
        Ok(_) => true,
        Err(e) => {
            let _ = sender.send(BluetoothAgentEvent::Error(format!(
                "AgentManager1.RequestDefaultAgent failed: {e}"
            )));
            false
        }
    };
    Ok(is_default_agent)
}

pub struct BluetoothAgentWorker {
    pending: PendingAgentMap,
    handle: DbusWorkerHandle,
}

impl BluetoothAgentWorker {
    pub(crate) fn spawn(
        sender: calloop::channel::Sender<BluetoothAgentEvent>,
        pending: PendingAgentMap,
    ) -> Self {
        let pending_for_thread = Arc::clone(&pending);
        let handle = DbusWorkerHandle::spawn("waywi-dbus-bt-agent", move |stop_sig| {
            futures_lite::future::block_on(run_bluetooth_agent_worker(
                sender,
                pending_for_thread,
                stop_sig,
            ));
        });
        Self { pending, handle }
    }
}

impl Drop for BluetoothAgentWorker {
    fn drop(&mut self) {
        self.handle.trigger_stop();
        cancel_all_pending_slots(&self.pending);
    }
}

async fn run_bluetooth_agent_worker(
    sender: calloop::channel::Sender<BluetoothAgentEvent>,
    pending: PendingAgentMap,
    stop_sig: AsyncStopSignal,
) {
    let iface = BluezAgentIface {
        next_id: AtomicU64::new(1),
        sender: sender.clone(),
        pending: Arc::clone(&pending),
        stop: stop_sig.clone(),
    };

    let Some(conn_res) = race_stop(&stop_sig, async {
        match zbus::connection::Builder::system() {
            Ok(b) => match b.serve_at(BLUEZ_AGENT_OBJECT_PATH, iface) {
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
            let _ = sender.send(BluetoothAgentEvent::Error(format!(
                "failed to initialize BlueZ Agent1 server: {e}"
            )));
            return;
        }
    };

    let Ok(agent_path) = ObjectPath::try_from(BLUEZ_AGENT_OBJECT_PATH) else {
        return;
    };

    if !subscribe_name_owner_changed(&conn, &stop_sig, BLUEZ_DEST).await {
        return;
    }
    let mut tracker = DaemonOwnerTracker::default();
    let initial_owner = query_name_owner(&conn, &stop_sig, BLUEZ_DEST).await;
    if stop_sig.is_stopped() {
        return;
    }

    if let Some(reg_res) =
        race_stop(&stop_sig, register_bluez_agent(&conn, &agent_path, &sender)).await
    {
        match reg_res {
            Ok(is_default_agent) => {
                tracker.mark_registered(initial_owner);
                let _ = sender.send(BluetoothAgentEvent::Registered { is_default_agent });
            }
            Err(e) => {
                let _ = sender.send(BluetoothAgentEvent::Error(format!(
                    "AgentManager1.RegisterAgent failed: {e}"
                )));
            }
        }
    } else {
        return;
    }

    // Intercept incoming org.bluez.Agent1.Cancel / Release method calls directly on the
    // connection stream so an in-flight `.await` inside `BluezAgentIface` is woken immediately
    // even while zbus's ObjectServer serializes interface method dispatch, and watch
    // `NameOwnerChanged` for `bluetoothd` restarts.
    let mut raw_stream = zbus::MessageStream::from(&conn);
    use futures_lite::StreamExt;
    while !stop_sig.is_stopped() {
        let Some(Some(Ok(msg))) = race_stop(&stop_sig, raw_stream.next()).await else {
            break;
        };
        let header = msg.header();
        if header.message_type() == zbus::message::Type::MethodCall
            && header.path().map(|p| p.as_str()) == Some(BLUEZ_AGENT_OBJECT_PATH)
            && header.interface().map(|i| i.as_str()) == Some(BLUEZ_AGENT_IFACE)
            && let Some("Cancel" | "Release") = header.member().map(|m| m.as_str())
        {
            cancel_all_pending_slots(&pending);
        } else if let Some(new_owner) = parse_name_owner_changed(&msg, BLUEZ_DEST) {
            match tracker.on_owner_changed(new_owner) {
                DaemonOwnerAction::Ignore => {}
                DaemonOwnerAction::Lost => {
                    cancel_all_pending_slots(&pending);
                }
                DaemonOwnerAction::Reacquire(owner) => {
                    cancel_all_pending_slots(&pending);
                    match race_stop(&stop_sig, register_bluez_agent(&conn, &agent_path, &sender))
                        .await
                    {
                        Some(Ok(is_default_agent)) => {
                            tracker.mark_registered(Some(owner));
                            let _ =
                                sender.send(BluetoothAgentEvent::Registered { is_default_agent });
                        }
                        Some(Err(e)) => {
                            let _ = sender.send(BluetoothAgentEvent::Error(format!(
                                "AgentManager1.RegisterAgent re-register failed: {e}"
                            )));
                        }
                        None => break,
                    }
                }
            }
        }
    }

    cancel_all_pending_slots(&pending);
    send_no_reply(
        &conn,
        BLUEZ_DEST,
        BLUEZ_BUS_PATH,
        BLUEZ_AGENT_MGR_IFACE,
        "UnregisterAgent",
        &(&agent_path,),
    )
    .await;
}

struct BluezAgentIface {
    next_id: AtomicU64,
    sender: calloop::channel::Sender<BluetoothAgentEvent>,
    pending: PendingAgentMap,
    stop: AsyncStopSignal,
}

impl BluezAgentIface {
    async fn await_user_reply(
        &self,
        make_req: impl FnOnce(u64) -> BluetoothAgentRequest,
    ) -> std::result::Result<BluetoothAgentReply, BluezAgentDbusError> {
        let request_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let slot = AgentReplySlot::new();
        if let Ok(mut guard) = self.pending.lock() {
            guard.insert(request_id, Arc::clone(&slot));
        }
        let _ = self
            .sender
            .send(BluetoothAgentEvent::Request(make_req(request_id)));

        let reply = futures_lite::future::or(slot.wait(), async {
            self.stop.wait_stopped().await;
            None
        })
        .await;

        if let Ok(mut guard) = self.pending.lock() {
            guard.remove(&request_id);
        }
        match reply {
            Some(BluetoothAgentReply::Reject) => Err(BluezAgentDbusError::Rejected(
                "Pairing or authorization rejected by user".into(),
            )),
            Some(BluetoothAgentReply::Cancel) | None => Err(BluezAgentDbusError::Canceled(
                "Pairing or authorization canceled".into(),
            )),
            Some(other) => Ok(other),
        }
    }
}

#[interface(name = "org.bluez.Agent1")]
impl BluezAgentIface {
    async fn release(&self) {
        cancel_all_pending_slots(&self.pending);
        let _ = self.sender.send(BluetoothAgentEvent::Released);
    }

    async fn request_pin_code(
        &self,
        device: OwnedObjectPath,
    ) -> std::result::Result<String, BluezAgentDbusError> {
        let dev = device.to_string();
        match self
            .await_user_reply(|request_id| BluetoothAgentRequest::RequestPinCode {
                request_id,
                device_path: dev,
            })
            .await?
        {
            BluetoothAgentReply::PinCode(pin) => Ok(pin),
            _ => Err(BluezAgentDbusError::Rejected(
                "Invalid PIN code reply".into(),
            )),
        }
    }

    async fn display_pin_code(&self, device: OwnedObjectPath, pincode: String) {
        let _ = self.sender.send(BluetoothAgentEvent::Request(
            BluetoothAgentRequest::DisplayPinCode {
                device_path: device.to_string(),
                pincode,
            },
        ));
    }

    async fn request_passkey(
        &self,
        device: OwnedObjectPath,
    ) -> std::result::Result<u32, BluezAgentDbusError> {
        let dev = device.to_string();
        match self
            .await_user_reply(|request_id| BluetoothAgentRequest::RequestPasskey {
                request_id,
                device_path: dev,
            })
            .await?
        {
            BluetoothAgentReply::Passkey(pk) => Ok(pk),
            _ => Err(BluezAgentDbusError::Rejected(
                "Invalid passkey reply".into(),
            )),
        }
    }

    async fn display_passkey(&self, device: OwnedObjectPath, passkey: u32, entered: u16) {
        let _ = self.sender.send(BluetoothAgentEvent::Request(
            BluetoothAgentRequest::DisplayPasskey {
                device_path: device.to_string(),
                passkey,
                entered,
            },
        ));
    }

    async fn request_confirmation(
        &self,
        device: OwnedObjectPath,
        passkey: u32,
    ) -> std::result::Result<(), BluezAgentDbusError> {
        let dev = device.to_string();
        match self
            .await_user_reply(|request_id| BluetoothAgentRequest::RequestConfirmation {
                request_id,
                device_path: dev,
                passkey,
            })
            .await?
        {
            BluetoothAgentReply::Accept | BluetoothAgentReply::Passkey(_) => Ok(()),
            _ => Err(BluezAgentDbusError::Rejected(
                "Passkey confirmation rejected".into(),
            )),
        }
    }

    async fn request_authorization(
        &self,
        device: OwnedObjectPath,
    ) -> std::result::Result<(), BluezAgentDbusError> {
        let dev = device.to_string();
        match self
            .await_user_reply(|request_id| BluetoothAgentRequest::RequestAuthorization {
                request_id,
                device_path: dev,
            })
            .await?
        {
            BluetoothAgentReply::Accept => Ok(()),
            _ => Err(BluezAgentDbusError::Rejected(
                "Device authorization rejected".into(),
            )),
        }
    }

    async fn authorize_service(
        &self,
        device: OwnedObjectPath,
        uuid: String,
    ) -> std::result::Result<(), BluezAgentDbusError> {
        let dev = device.to_string();
        match self
            .await_user_reply(|request_id| BluetoothAgentRequest::AuthorizeService {
                request_id,
                device_path: dev,
                uuid,
            })
            .await?
        {
            BluetoothAgentReply::Accept => Ok(()),
            _ => Err(BluezAgentDbusError::Rejected(
                "Service authorization rejected".into(),
            )),
        }
    }

    async fn cancel(&self) {
        cancel_all_pending_slots(&self.pending);
        let _ = self.sender.send(BluetoothAgentEvent::Cancelled);
    }
}

impl std::fmt::Debug for BluetoothAgentWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BluetoothAgentWorker")
            .finish_non_exhaustive()
    }
}

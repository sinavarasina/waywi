//! `org.freedesktop.PolicyKit1.AuthenticationAgent` server implementation, registration,
//! `polkitd` restart re-registration, and interactive retry lifecycle.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use zbus::zvariant::Value;

use crate::worker::{
    AsyncReplySlot, AsyncStopSignal, DaemonOwnerAction, DaemonOwnerTracker, DbusWorkerHandle,
    parse_name_owner_changed, query_name_owner, race_stop, send_no_reply,
    subscribe_name_owner_changed,
};
use waywi_core::SecretString;
use waywi_core::error::{Result, WaywiError};

use super::helper::{
    ActivePolkitHelpers, HelperOutcome, HelperResponseChannel, HelperResponseMap, HelperRunCtx,
    kill_all_polkit_helpers, kill_polkit_helper_for_cookie, run_polkit_helper,
};
use super::types::{
    DEFAULT_POLKIT_AGENT_PATH, POLKIT_AGENT_IFACE, POLKIT_AUTHORITY_IFACE, POLKIT_AUTHORITY_PATH,
    POLKIT_DEST, PolkitAgentEvent, PolkitAgentOptions, PolkitAgentReply, PolkitAuthRequest,
    PolkitSubject, RawIdentity, parse_polkit_identities, resolve_default_subject,
};

pub(crate) type PolkitReplySlot = AsyncReplySlot<PolkitAgentReply>;
type HelperJoins = Arc<Mutex<Vec<std::thread::JoinHandle<()>>>>;

/// Official `org.freedesktop.PolicyKit1.Error.*` D-Bus error responses returned by
/// `AuthenticationAgent.BeginAuthentication`.
#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.PolicyKit1.Error")]
pub(super) enum PolkitDbusError {
    #[zbus(error)]
    ZBus(zbus::Error),
    Cancelled(String),
}

/// Shared state linking [`PolkitClient`](super::PolkitClient) methods on the app thread with the
/// background `org.freedesktop.PolicyKit1.AuthenticationAgent` server thread.
#[derive(Default)]
pub(crate) struct PolkitAgentSharedState {
    pending: Mutex<HashMap<String, Arc<PolkitReplySlot>>>,
    responses: HelperResponseMap,
    active_helpers: ActivePolkitHelpers,
    cancels: Mutex<HashMap<String, AsyncStopSignal>>,
}

impl PolkitAgentSharedState {
    pub(crate) fn reply(&self, cookie: &str, reply: PolkitAgentReply) -> Result<()> {
        if matches!(reply, PolkitAgentReply::Cancel) {
            return self.cancel(cookie);
        }
        let slot = self
            .pending
            .lock()
            .map_err(|_| WaywiError::dbus("polkit agent pending lock poisoned"))?
            .remove(cookie)
            .ok_or_else(|| {
                WaywiError::dbus(format!("no pending Polkit request for cookie `{cookie}`"))
            })?;
        slot.resolve(reply);
        Ok(())
    }

    pub(crate) fn submit_response(&self, cookie: &str, response: String) -> Result<()> {
        let secret = SecretString::new(response);
        let ch = self
            .responses
            .lock()
            .map_err(|_| WaywiError::dbus("polkit helper response lock poisoned"))?
            .get(cookie)
            .cloned()
            .ok_or_else(|| {
                WaywiError::dbus(format!(
                    "no active Polkit PAM helper session for cookie `{cookie}`"
                ))
            })?;
        if !ch.send(secret) {
            return Err(WaywiError::dbus(format!(
                "Polkit PAM helper session for cookie `{cookie}` already closed"
            )));
        }
        Ok(())
    }

    pub(crate) fn cancel(&self, cookie: &str) -> Result<()> {
        let mut acted = false;
        if let Ok(map) = self.cancels.lock()
            && let Some(sig) = map.get(cookie)
        {
            sig.trigger();
            acted = true;
        }
        if let Ok(mut map) = self.pending.lock()
            && let Some(slot) = map.remove(cookie)
        {
            slot.resolve(PolkitAgentReply::Cancel);
            acted = true;
        }
        kill_polkit_helper_for_cookie(&self.active_helpers, &self.responses, cookie);
        if acted {
            Ok(())
        } else {
            Err(WaywiError::dbus(format!(
                "no active Polkit request for cookie `{cookie}`"
            )))
        }
    }

    pub(crate) fn cancel_cookie_from_daemon(&self, cookie: &str) {
        if let Ok(map) = self.cancels.lock()
            && let Some(sig) = map.get(cookie)
        {
            sig.trigger();
        }
        if let Ok(mut map) = self.pending.lock()
            && let Some(slot) = map.remove(cookie)
        {
            slot.resolve(PolkitAgentReply::Cancel);
        }
        kill_polkit_helper_for_cookie(&self.active_helpers, &self.responses, cookie);
    }

    pub(crate) fn cancel_all(&self) {
        let cancels: Vec<AsyncStopSignal> = match self.cancels.lock() {
            Ok(mut map) => map.drain().map(|(_, s)| s).collect(),
            Err(poisoned) => poisoned.into_inner().drain().map(|(_, s)| s).collect(),
        };
        for sig in cancels {
            sig.trigger();
        }
        let slots: Vec<Arc<PolkitReplySlot>> = match self.pending.lock() {
            Ok(mut map) => map.drain().map(|(_, s)| s).collect(),
            Err(poisoned) => poisoned.into_inner().drain().map(|(_, s)| s).collect(),
        };
        for slot in slots {
            slot.resolve(PolkitAgentReply::Cancel);
        }
        kill_all_polkit_helpers(&self.active_helpers, &self.responses);
    }
}

fn join_polkit_helpers(joins: &HelperJoins) {
    let handles: Vec<std::thread::JoinHandle<()>> = match joins.lock() {
        Ok(mut list) => list.drain(..).collect(),
        Err(poisoned) => poisoned.into_inner().drain(..).collect(),
    };
    for h in handles {
        let _ = h.join();
    }
}

struct PolkitAgentIface {
    sender: calloop::channel::Sender<PolkitAgentEvent>,
    shared: Arc<PolkitAgentSharedState>,
    helper_joins: HelperJoins,
    stop: AsyncStopSignal,
}

#[zbus::interface(name = "org.freedesktop.PolicyKit1.AuthenticationAgent")]
impl PolkitAgentIface {
    async fn begin_authentication(
        &self,
        action_id: String,
        message: String,
        icon_name: String,
        details: HashMap<String, String>,
        cookie: String,
        identities: Vec<RawIdentity>,
    ) -> std::result::Result<(), PolkitDbusError> {
        let parsed_ids = parse_polkit_identities(&identities);
        let cancel_sig = AsyncStopSignal::new();
        if let Ok(mut map) = self.shared.cancels.lock() {
            map.insert(cookie.clone(), cancel_sig.clone());
        }

        // Emit the initial challenge once; retries keep the same cookie alive until success or
        // explicit cancellation.
        let mut first_slot = Some(PolkitReplySlot::new());
        if let Some(ref slot) = first_slot
            && let Ok(mut map) = self.shared.pending.lock()
        {
            map.insert(cookie.clone(), Arc::clone(slot));
        }
        let _ = self
            .sender
            .send(PolkitAgentEvent::BeginAuthentication(Box::new(
                PolkitAuthRequest {
                    cookie: cookie.clone(),
                    action_id,
                    message,
                    icon_name,
                    details,
                    identities: parsed_ids,
                },
            )));

        let result = loop {
            if self.stop.is_stopped() || cancel_sig.is_stopped() {
                break Err(PolkitDbusError::Cancelled(
                    "Polkit authentication cancelled".into(),
                ));
            }
            let slot = match first_slot.take() {
                Some(s) => s,
                None => {
                    let s = PolkitReplySlot::new();
                    if let Ok(mut map) = self.shared.pending.lock() {
                        map.insert(cookie.clone(), Arc::clone(&s));
                    }
                    s
                }
            };

            let reply = futures_lite::future::or(slot.wait(), async {
                futures_lite::future::or(self.stop.wait_stopped(), cancel_sig.wait_stopped()).await;
                None
            })
            .await
            .unwrap_or(PolkitAgentReply::Cancel);

            if let Ok(mut map) = self.shared.pending.lock() {
                map.remove(&cookie);
            }

            match reply {
                PolkitAgentReply::Complete => {
                    let _ = self.sender.send(PolkitAgentEvent::Completed {
                        cookie: cookie.clone(),
                        authorized: true,
                    });
                    break Ok(());
                }
                PolkitAgentReply::Cancel => {
                    let _ = self.sender.send(PolkitAgentEvent::Completed {
                        cookie: cookie.clone(),
                        authorized: false,
                    });
                    break Err(PolkitDbusError::Cancelled(
                        "Polkit authentication cancelled".into(),
                    ));
                }
                PolkitAgentReply::StartSession { user } => {
                    match self
                        .run_helper_attempt(&user, &cookie, None, &cancel_sig)
                        .await
                    {
                        HelperOutcome::Success => {
                            let _ = self.sender.send(PolkitAgentEvent::Completed {
                                cookie: cookie.clone(),
                                authorized: true,
                            });
                            break Ok(());
                        }
                        HelperOutcome::Cancelled => {
                            let _ = self.sender.send(PolkitAgentEvent::Completed {
                                cookie: cookie.clone(),
                                authorized: false,
                            });
                            break Err(PolkitDbusError::Cancelled(
                                "Polkit authentication cancelled".into(),
                            ));
                        }
                        HelperOutcome::Failure => {
                            let _ = self.sender.send(PolkitAgentEvent::AttemptFailed {
                                cookie: cookie.clone(),
                            });
                        }
                    }
                }
                PolkitAgentReply::Authenticate { user, response } => {
                    match self
                        .run_helper_attempt(
                            &user,
                            &cookie,
                            Some(SecretString::new(response)),
                            &cancel_sig,
                        )
                        .await
                    {
                        HelperOutcome::Success => {
                            let _ = self.sender.send(PolkitAgentEvent::Completed {
                                cookie: cookie.clone(),
                                authorized: true,
                            });
                            break Ok(());
                        }
                        HelperOutcome::Cancelled => {
                            let _ = self.sender.send(PolkitAgentEvent::Completed {
                                cookie: cookie.clone(),
                                authorized: false,
                            });
                            break Err(PolkitDbusError::Cancelled(
                                "Polkit authentication cancelled".into(),
                            ));
                        }
                        HelperOutcome::Failure => {
                            let _ = self.sender.send(PolkitAgentEvent::AttemptFailed {
                                cookie: cookie.clone(),
                            });
                        }
                    }
                }
            }
        };

        if let Ok(mut map) = self.shared.pending.lock() {
            map.remove(&cookie);
        }
        if let Ok(mut map) = self.shared.cancels.lock() {
            map.remove(&cookie);
        }
        kill_polkit_helper_for_cookie(&self.shared.active_helpers, &self.shared.responses, &cookie);
        result
    }

    async fn cancel_authentication(&self, cookie: String) -> zbus::fdo::Result<()> {
        self.shared.cancel_cookie_from_daemon(&cookie);
        let _ = self
            .sender
            .send(PolkitAgentEvent::CancelAuthentication { cookie });
        Ok(())
    }
}

impl PolkitAgentIface {
    async fn run_helper_attempt(
        &self,
        user: &str,
        cookie: &str,
        initial_response: Option<SecretString>,
        cancel_sig: &AsyncStopSignal,
    ) -> HelperOutcome {
        let done_slot = AsyncReplySlot::<HelperOutcome>::new();
        let done_tx = Arc::clone(&done_slot);
        let sender_clone = self.sender.clone();
        let user_owned = user.to_owned();
        let cookie_clone = cookie.to_owned();
        let shared_clone = Arc::clone(&self.shared);
        let cancel_clone = cancel_sig.clone();
        let stop_clone = self.stop.clone();
        let response_channel = HelperResponseChannel::new(initial_response);

        let spawn_res = std::thread::Builder::new()
            .name("waywi-polkit-helper".into())
            .spawn(move || {
                let outcome = run_polkit_helper(HelperRunCtx {
                    user: &user_owned,
                    cookie: &cookie_clone,
                    response_channel,
                    sender: &sender_clone,
                    active_helpers: &shared_clone.active_helpers,
                    responses: &shared_clone.responses,
                    cancel: &cancel_clone,
                    stop: &stop_clone,
                });
                done_tx.resolve(outcome);
            });
        let spawned = if let Ok(handle) = spawn_res {
            if let Ok(mut list) = self.helper_joins.lock() {
                list.retain(|h| !h.is_finished());
                list.push(handle);
            }
            true
        } else {
            false
        };
        if !spawned {
            return HelperOutcome::Failure;
        }

        let outcome = futures_lite::future::or(done_slot.wait(), async {
            futures_lite::future::or(self.stop.wait_stopped(), cancel_sig.wait_stopped()).await;
            None
        })
        .await
        .unwrap_or(HelperOutcome::Cancelled);

        if self.stop.is_stopped() || cancel_sig.is_stopped() {
            kill_polkit_helper_for_cookie(
                &self.shared.active_helpers,
                &self.shared.responses,
                cookie,
            );
            return HelperOutcome::Cancelled;
        }
        outcome
    }
}

async fn register_agent(
    conn: &zbus::Connection,
    subject: &PolkitSubject,
    locale: &str,
    object_path: &str,
    fallback: bool,
) -> std::result::Result<(), zbus::Error> {
    let wire_subject = subject.to_wire();
    if fallback {
        let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
        opts.insert("fallback", Value::from(true));
        if conn
            .call_method(
                Some(POLKIT_DEST),
                POLKIT_AUTHORITY_PATH,
                Some(POLKIT_AUTHORITY_IFACE),
                "RegisterAuthenticationAgentWithOptions",
                &(&wire_subject, locale, object_path, opts),
            )
            .await
            .is_ok()
        {
            return Ok(());
        }
    }
    conn.call_method(
        Some(POLKIT_DEST),
        POLKIT_AUTHORITY_PATH,
        Some(POLKIT_AUTHORITY_IFACE),
        "RegisterAuthenticationAgent",
        &(wire_subject, locale, object_path),
    )
    .await?;
    Ok(())
}

pub struct PolkitAgentWorker {
    shared: Arc<PolkitAgentSharedState>,
    helper_joins: HelperJoins,
    handle: DbusWorkerHandle,
}

impl PolkitAgentWorker {
    pub(crate) fn spawn(
        options: PolkitAgentOptions,
        sender: calloop::channel::Sender<PolkitAgentEvent>,
        shared: Arc<PolkitAgentSharedState>,
    ) -> Self {
        let shared_thread = Arc::clone(&shared);
        let helper_joins: HelperJoins = Arc::new(Mutex::new(Vec::new()));
        let helper_joins_thread = Arc::clone(&helper_joins);
        let handle = DbusWorkerHandle::spawn("waywi-dbus-polkit", move |stop| {
            futures_lite::future::block_on(async move {
                let object_path = options
                    .object_path
                    .as_deref()
                    .filter(|p| !p.trim().is_empty())
                    .unwrap_or(DEFAULT_POLKIT_AGENT_PATH)
                    .to_owned();
                let iface = PolkitAgentIface {
                    sender: sender.clone(),
                    shared: Arc::clone(&shared_thread),
                    helper_joins: Arc::clone(&helper_joins_thread),
                    stop: stop.clone(),
                };
                let conn_opt = race_stop(&stop, async {
                    match zbus::connection::Builder::system() {
                        Ok(b) => match b.serve_at(object_path.as_str(), iface) {
                            Ok(b2) => b2.build().await,
                            Err(e) => Err(e),
                        },
                        Err(e) => Err(e),
                    }
                })
                .await;
                let Some(conn_res) = conn_opt else {
                    return;
                };
                let conn = match conn_res {
                    Ok(c) => c,
                    Err(e) => {
                        let _ = sender.send(PolkitAgentEvent::Error(format!(
                            "failed to initialize Polkit agent server: {e}"
                        )));
                        return;
                    }
                };

                let subject = match options.subject {
                    Some(s) => s,
                    None => {
                        let Some(s) = race_stop(&stop, resolve_default_subject(&conn)).await else {
                            return;
                        };
                        s
                    }
                };
                let locale = options
                    .locale
                    .or_else(|| std::env::var("LANG").ok())
                    .filter(|l| !l.trim().is_empty())
                    .unwrap_or_else(|| "en_US.UTF-8".to_owned());

                // Subscribe to `NameOwnerChanged` for `org.freedesktop.PolicyKit1` before initial
                // registration so if `polkitd` starts late or restarts mid-session we re-register
                // automatically without duplicate-registration races.
                if !subscribe_name_owner_changed(&conn, &stop, POLKIT_DEST).await {
                    return;
                }
                let mut tracker = DaemonOwnerTracker::default();
                let initial_owner = query_name_owner(&conn, &stop, POLKIT_DEST).await;
                if stop.is_stopped() {
                    return;
                }
                let Some(reg_res) = race_stop(
                    &stop,
                    register_agent(&conn, &subject, &locale, &object_path, options.fallback),
                )
                .await
                else {
                    return;
                };
                match reg_res {
                    Ok(()) => {
                        tracker.mark_registered(initial_owner);
                        let _ = sender.send(PolkitAgentEvent::Ready);
                    }
                    Err(e) => {
                        let _ = sender.send(PolkitAgentEvent::Error(format!(
                            "Polkit RegisterAuthenticationAgent failed: {e}"
                        )));
                    }
                }

                // Intercept incoming CancelAuthentication calls directly on the raw stream so
                // an in-flight BeginAuthentication `.await` wakes immediately even while zbus
                // serializes ObjectServer method dispatch, and watch for polkitd restarts.
                let mut raw_stream = zbus::MessageStream::from(&conn);
                use futures_lite::StreamExt;
                while !stop.is_stopped() {
                    let Some(Some(Ok(msg))) = race_stop(&stop, raw_stream.next()).await else {
                        break;
                    };
                    let header = msg.header();
                    if header.message_type() == zbus::message::Type::MethodCall
                        && header.path().map(|p| p.as_str()) == Some(object_path.as_str())
                        && header.interface().map(|i| i.as_str()) == Some(POLKIT_AGENT_IFACE)
                        && header.member().map(|m| m.as_str()) == Some("CancelAuthentication")
                        && let Ok(cookie) = msg.body().deserialize::<String>()
                    {
                        shared_thread.cancel_cookie_from_daemon(&cookie);
                    } else if let Some(new_owner) = parse_name_owner_changed(&msg, POLKIT_DEST) {
                        match tracker.on_owner_changed(new_owner) {
                            DaemonOwnerAction::Ignore => {}
                            DaemonOwnerAction::Lost => {
                                shared_thread.cancel_all();
                            }
                            DaemonOwnerAction::Reacquire(owner) => {
                                shared_thread.cancel_all();
                                match race_stop(
                                    &stop,
                                    register_agent(
                                        &conn,
                                        &subject,
                                        &locale,
                                        &object_path,
                                        options.fallback,
                                    ),
                                )
                                .await
                                {
                                    Some(Ok(())) => {
                                        tracker.mark_registered(Some(owner));
                                        let _ = sender.send(PolkitAgentEvent::Ready);
                                    }
                                    Some(Err(e)) => {
                                        let _ = sender.send(PolkitAgentEvent::Error(format!(
                                            "Polkit RegisterAuthenticationAgent re-register failed: {e}"
                                        )));
                                    }
                                    None => break,
                                }
                            }
                        }
                    }
                }

                shared_thread.cancel_all();

                let wire_subject = subject.to_wire();
                send_no_reply(
                    &conn,
                    POLKIT_DEST,
                    POLKIT_AUTHORITY_PATH,
                    POLKIT_AUTHORITY_IFACE,
                    "UnregisterAuthenticationAgent",
                    &(wire_subject, object_path.as_str()),
                )
                .await;
                join_polkit_helpers(&helper_joins_thread);
            });
        });
        Self {
            shared,
            helper_joins,
            handle,
        }
    }
}

impl Drop for PolkitAgentWorker {
    fn drop(&mut self) {
        self.handle.trigger_stop();
        self.shared.cancel_all();
        join_polkit_helpers(&self.helper_joins);
    }
}

impl std::fmt::Debug for PolkitAgentWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PolkitAgentWorker").finish_non_exhaustive()
    }
}

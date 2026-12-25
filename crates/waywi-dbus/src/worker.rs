use std::collections::HashMap;
use std::thread::JoinHandle;

use zbus::zvariant::OwnedValue;

pub(crate) use waywi_core::sync::{AsyncReplySlot, AsyncStopSignal};

use super::client::{DbusSharedBus, connect_shared_bus, decode_message_body, owned_value_to_dbus};
use super::types::{
    DbusBus, DbusNameOwnerEvent, DbusPropertiesEvent, DbusSignalEvent, DbusSignalFilter, DbusValue,
};

/// Reusable RAII thread handle for background D-Bus workers.
///
/// Triggers [`AsyncStopSignal`] and joins the worker thread cleanly on drop.
pub(crate) struct DbusWorkerHandle {
    stop: AsyncStopSignal,
    join: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for DbusWorkerHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DbusWorkerHandle").finish_non_exhaustive()
    }
}

impl DbusWorkerHandle {
    pub(crate) fn spawn<F>(name: &'static str, f: F) -> Self
    where
        F: FnOnce(AsyncStopSignal) + Send + 'static,
    {
        let stop = AsyncStopSignal::new();
        let stop_sig = stop.clone();
        let join = std::thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || f(stop_sig))
            .ok();
        Self { stop, join }
    }

    pub(crate) fn trigger_stop(&self) {
        self.stop.trigger();
    }
}

impl Drop for DbusWorkerHandle {
    fn drop(&mut self) {
        self.stop.trigger();
        if let Some(j) = self.join.take() {
            waywi_core::sync::retire_thread(j);
        }
    }
}

/// Reusable RAII cleanup guard for a remote D-Bus object or in-flight operation.
///
/// When dropped while still armed (for example on lane timeout or runtime shutdown), schedules a
/// best-effort non-blocking cleanup call on `zbus`'s internal connection executor without spawning
/// a new thread or blocking the dropping thread.
pub(crate) struct DbusDropCallGuard {
    conn: zbus::Connection,
    destination: &'static str,
    interface: &'static str,
    method: &'static str,
    path: Option<String>,
    arg_str: Option<String>,
}

impl DbusDropCallGuard {
    /// Arms a zero-argument cleanup method call (`Close`, `Cancel`, `Free`, etc.).
    pub(crate) fn arm_unit(
        conn: &zbus::Connection,
        destination: &'static str,
        path: String,
        interface: &'static str,
        method: &'static str,
    ) -> Self {
        Self {
            conn: conn.clone(),
            destination,
            interface,
            method,
            path: Some(path),
            arg_str: None,
        }
    }

    /// Arms a single-`&str`-argument cleanup method call (e.g. `CancelCheckAuthorization(id)`).
    pub(crate) fn arm_str_arg(
        conn: &zbus::Connection,
        destination: &'static str,
        path: String,
        interface: &'static str,
        method: &'static str,
        arg: String,
    ) -> Self {
        Self {
            conn: conn.clone(),
            destination,
            interface,
            method,
            path: Some(path),
            arg_str: Some(arg),
        }
    }

    pub(crate) fn update_path(&mut self, path: String) {
        if self.path.is_some() {
            self.path = Some(path);
        }
    }

    pub(crate) fn disarm(&mut self) {
        self.path = None;
        self.arg_str = None;
    }

    /// Explicitly awaits the cleanup call and disarms the guard (used on normal cancel paths).
    pub(crate) async fn run_now(mut self) {
        let Some(path) = self.path.take() else {
            return;
        };
        let arg = self.arg_str.take();
        dispatch_drop_call(
            &self.conn,
            self.destination,
            path.as_str(),
            self.interface,
            self.method,
            arg.as_deref(),
        )
        .await;
    }
}

impl Drop for DbusDropCallGuard {
    fn drop(&mut self) {
        let Some(path) = self.path.take() else {
            return;
        };
        let arg = self.arg_str.take();
        let conn = self.conn.clone();
        let destination = self.destination;
        let interface = self.interface;
        let method = self.method;
        self.conn
            .executor()
            .spawn(
                async move {
                    dispatch_drop_call(
                        &conn,
                        destination,
                        path.as_str(),
                        interface,
                        method,
                        arg.as_deref(),
                    )
                    .await;
                },
                "waywi-dbus-cleanup",
            )
            .detach();
    }
}

async fn dispatch_drop_call(
    conn: &zbus::Connection,
    destination: &str,
    path: &str,
    interface: &str,
    method: &str,
    arg_str: Option<&str>,
) {
    let _ = match arg_str {
        Some(arg) => {
            conn.call_method(Some(destination), path, Some(interface), method, &(arg,))
                .await
        }
        None => {
            conn.call_method(Some(destination), path, Some(interface), method, &())
                .await
        }
    };
}

/// Builds a server-side `zbus::MatchRule` from a [`DbusSignalFilter`].
pub(crate) fn build_signal_match_rule(filter: &DbusSignalFilter) -> Option<zbus::MatchRule<'_>> {
    let mut rule = zbus::MatchRule::builder().msg_type(zbus::message::Type::Signal);
    if let Some(ref sender) = filter.sender {
        rule = rule.sender(sender.as_str()).ok()?;
    }
    if let Some(ref iface) = filter.interface {
        rule = rule.interface(iface.as_str()).ok()?;
    }
    if let Some(ref member) = filter.member {
        rule = rule.member(member.as_str()).ok()?;
    }
    if let Some(ref path) = filter.path {
        rule = rule.path(path.as_str()).ok()?;
    }
    if let Some(ref ns) = filter.path_namespace {
        rule = rule.path_namespace(ns.as_str()).ok()?;
    }
    if let Some(ref arg0) = filter.arg0 {
        rule = rule.arg(0, arg0.as_str()).ok()?;
    }
    Some(rule.build())
}

/// Dedicated lightweight D-Bus signal listener thread using `zbus` + `futures_lite` (zero `tokio`).
pub struct DbusSignalWorker {
    _handle: DbusWorkerHandle,
}

impl DbusSignalWorker {
    pub fn spawn(
        filter: DbusSignalFilter,
        sender: calloop::channel::Sender<DbusSignalEvent>,
        shared: DbusSharedBus,
    ) -> Self {
        Self {
            _handle: DbusWorkerHandle::spawn("waywi-dbus-signal", move |stop_sig| {
                let Ok(conn) = connect_shared_bus(filter.bus, &shared) else {
                    return;
                };
                futures_lite::future::block_on(async move {
                    let Some(rule) = build_signal_match_rule(&filter) else {
                        return;
                    };
                    let Ok(mut stream) =
                        zbus::MessageStream::for_match_rule(rule, &conn, Some(64)).await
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
                                let header = msg.header();
                                let ev = DbusSignalEvent {
                                    sender: header.sender().map(|s| s.to_string()),
                                    path: header.path().map(|p| p.to_string()),
                                    interface: header.interface().map_or_else(
                                        || filter.interface.clone().unwrap_or_default(),
                                        |i| i.to_string(),
                                    ),
                                    member: header.member().map_or_else(
                                        || filter.member.clone().unwrap_or_default(),
                                        |m| m.to_string(),
                                    ),
                                    args: decode_message_body(&msg),
                                };
                                let _ = sender.send(ev);
                            }
                            Some(Err(_)) | None => break,
                        }
                    }
                });
            }),
        }
    }
}

/// Watches `org.freedesktop.DBus.NameOwnerChanged` for a single well-known name.
pub struct DbusNameWatchWorker {
    _handle: DbusWorkerHandle,
}

impl DbusNameWatchWorker {
    pub fn spawn(
        bus: DbusBus,
        name: String,
        sender: calloop::channel::Sender<DbusNameOwnerEvent>,
        shared: DbusSharedBus,
    ) -> Self {
        Self {
            _handle: DbusWorkerHandle::spawn("waywi-dbus-name-watch", move |stop_sig| {
                let Ok(conn) = connect_shared_bus(bus, &shared) else {
                    return;
                };
                futures_lite::future::block_on(async move {
                    let Ok(rule) = zbus::MatchRule::builder()
                        .msg_type(zbus::message::Type::Signal)
                        .sender("org.freedesktop.DBus")
                        .and_then(|b| b.interface("org.freedesktop.DBus"))
                        .and_then(|b| b.member("NameOwnerChanged"))
                        .and_then(|b| b.arg(0, name.as_str()))
                    else {
                        return;
                    };
                    let Ok(mut stream) =
                        zbus::MessageStream::for_match_rule(rule.build(), &conn, Some(32)).await
                    else {
                        return;
                    };

                    let initial_owner = conn
                        .call_method(
                            Some("org.freedesktop.DBus"),
                            "/org/freedesktop/DBus",
                            Some("org.freedesktop.DBus"),
                            "GetNameOwner",
                            &(name.as_str(),),
                        )
                        .await
                        .ok()
                        .and_then(|reply| reply.body().deserialize::<String>().ok())
                        .filter(|s| !s.is_empty());
                    let _ = sender.send(DbusNameOwnerEvent {
                        name: name.clone(),
                        old_owner: None,
                        new_owner: initial_owner,
                    });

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
                                if let Ok((sig_name, old_owner, new_owner)) =
                                    msg.body().deserialize::<(String, String, String)>()
                                {
                                    let _ = sender.send(DbusNameOwnerEvent {
                                        name: sig_name,
                                        old_owner: (!old_owner.is_empty()).then_some(old_owner),
                                        new_owner: (!new_owner.is_empty()).then_some(new_owner),
                                    });
                                }
                            }
                            Some(Err(_)) | None => break,
                        }
                    }
                });
            }),
        }
    }
}

fn merge_properties_delta(
    changed_acc: &mut HashMap<String, DbusValue>,
    invalidated_acc: &mut Vec<String>,
    changed: HashMap<String, OwnedValue>,
    invalidated: Vec<String>,
) {
    for (k, v) in changed {
        invalidated_acc.retain(|inv| inv != &k);
        changed_acc.insert(k, owned_value_to_dbus(&v));
    }
    for inv in invalidated {
        changed_acc.remove(&inv);
        if !invalidated_acc.iter().any(|existing| existing == &inv) {
            invalidated_acc.push(inv);
        }
    }
}

/// Watches `org.freedesktop.DBus.Properties.PropertiesChanged` for `(destination, path, interface)`.
pub struct DbusPropertiesWatchWorker {
    _handle: DbusWorkerHandle,
}

impl DbusPropertiesWatchWorker {
    pub fn spawn(
        bus: DbusBus,
        destination: String,
        path: String,
        interface: String,
        sender: calloop::channel::Sender<DbusPropertiesEvent>,
        shared: DbusSharedBus,
    ) -> Self {
        Self {
            _handle: DbusWorkerHandle::spawn("waywi-dbus-prop-watch", move |stop_sig| {
                let Ok(conn) = connect_shared_bus(bus, &shared) else {
                    return;
                };
                futures_lite::future::block_on(async move {
                    let Ok(rule) = zbus::MatchRule::builder()
                        .msg_type(zbus::message::Type::Signal)
                        .sender(destination.as_str())
                        .and_then(|b| b.interface("org.freedesktop.DBus.Properties"))
                        .and_then(|b| b.member("PropertiesChanged"))
                        .and_then(|b| b.path(path.as_str()))
                        .and_then(|b| b.arg(0, interface.as_str()))
                    else {
                        return;
                    };
                    let Ok(mut stream) =
                        zbus::MessageStream::for_match_rule(rule.build(), &conn, Some(64)).await
                    else {
                        return;
                    };

                    if let Ok(reply) = conn
                        .call_method(
                            Some(destination.as_str()),
                            path.as_str(),
                            Some("org.freedesktop.DBus.Properties"),
                            "GetAll",
                            &(interface.as_str(),),
                        )
                        .await
                        && let Ok(props) = reply.body().deserialize::<HashMap<String, OwnedValue>>()
                    {
                        let changed = props
                            .into_iter()
                            .map(|(k, v)| (k, owned_value_to_dbus(&v)))
                            .collect();
                        let _ = sender.send(DbusPropertiesEvent {
                            destination: destination.clone(),
                            path: path.clone(),
                            interface: interface.clone(),
                            changed,
                            invalidated: Vec::new(),
                        });
                    }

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
                        let Some(Ok(first_msg)) = item else {
                            break;
                        };

                        let mut changed_acc = HashMap::new();
                        let mut invalidated_acc = Vec::new();
                        if let Ok((iface, changed, invalidated)) =
                            first_msg
                                .body()
                                .deserialize::<(String, HashMap<String, OwnedValue>, Vec<String>)>()
                            && iface == interface
                        {
                            merge_properties_delta(
                                &mut changed_acc,
                                &mut invalidated_acc,
                                changed,
                                invalidated,
                            );
                        }

                        // Coalesce immediately-ready burst updates without dropping property deltas.
                        let mut stream_closed = false;
                        while let Some(ready) = futures_lite::future::poll_once(stream.next()).await
                        {
                            match ready {
                                Some(Ok(msg)) => {
                                    if let Ok((iface, changed, invalidated)) = msg.body().deserialize::<(
                                        String,
                                        HashMap<String, OwnedValue>,
                                        Vec<String>,
                                    )>()
                                        && iface == interface
                                    {
                                        merge_properties_delta(
                                            &mut changed_acc,
                                            &mut invalidated_acc,
                                            changed,
                                            invalidated,
                                        );
                                    }
                                }
                                Some(Err(_)) | None => {
                                    stream_closed = true;
                                    break;
                                }
                            }
                        }

                        if !changed_acc.is_empty() || !invalidated_acc.is_empty() {
                            let _ = sender.send(DbusPropertiesEvent {
                                destination: destination.clone(),
                                path: path.clone(),
                                interface: interface.clone(),
                                changed: changed_acc,
                                invalidated: invalidated_acc,
                            });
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

/// Drains all immediately-ready buffered messages from a `zbus::MessageStream` so signal bursts
/// coalesce into a single refresh. Returns `true` if the stream terminated or errored (`EOF`).
pub(crate) async fn drain_ready_signals(stream: &mut zbus::MessageStream) -> bool {
    use futures_lite::StreamExt;
    while let Some(item) = futures_lite::future::poll_once(stream.next()).await {
        match item {
            Some(Ok(_)) => {}
            Some(Err(_)) | None => return true,
        }
    }
    false
}

/// Reusable async D-Bus watcher thread that emits initial snapshots and updates on matching signals.
pub struct ServiceWatchWorker {
    _handle: DbusWorkerHandle,
}

impl ServiceWatchWorker {
    pub fn spawn<T, F, Fut>(
        bus: DbusBus,
        thread_name: &'static str,
        sender_name: Option<&'static str>,
        interface: Option<&'static str>,
        sender: calloop::channel::Sender<T>,
        shared: DbusSharedBus,
        mut fetch: F,
    ) -> Self
    where
        T: Clone + PartialEq + Send + 'static,
        F: FnMut(zbus::Connection) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Option<T>>,
    {
        Self {
            _handle: DbusWorkerHandle::spawn(thread_name, move |stop_sig| {
                let Ok(conn) = connect_shared_bus(bus, &shared) else {
                    return;
                };
                futures_lite::future::block_on(async move {
                    let mut last: Option<T> = None;
                    if let Some(snap) = fetch(conn.clone()).await {
                        last = Some(snap.clone());
                        let _ = sender.send(snap);
                    }

                    let mut rule_builder =
                        zbus::MatchRule::builder().msg_type(zbus::message::Type::Signal);
                    if let Some(s) = sender_name {
                        let Ok(r) = rule_builder.sender(s) else {
                            return;
                        };
                        rule_builder = r;
                    }
                    if let Some(i) = interface {
                        let Ok(r) = rule_builder.interface(i) else {
                            return;
                        };
                        rule_builder = r;
                    }
                    let Ok(mut stream) =
                        zbus::MessageStream::for_match_rule(rule_builder.build(), &conn, Some(64))
                            .await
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
                        let Some(Some(Ok(_))) = next_msg else {
                            break;
                        };
                        // Drain all immediately-ready buffered signals so BLE discovery or UDisks
                        // signal bursts trigger a single refresh instead of hammering the bus.
                        let stream_closed = drain_ready_signals(&mut stream).await;
                        if stop_sig.is_stopped() {
                            break;
                        }
                        if let Some(snap) = fetch(conn.clone()).await
                            && last.as_ref() != Some(&snap)
                        {
                            last = Some(snap.clone());
                            let _ = sender.send(snap);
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

/// Evaluates async tasks over `items` with at most `concurrency` futures in flight at once,
/// preserving input order without spawning extra OS threads or requiring a runtime crate.
pub(super) async fn map_bounded_concurrent<I, T, Fut, F>(
    items: Vec<I>,
    concurrency: usize,
    mut make_fut: F,
) -> Vec<T>
where
    F: FnMut(I) -> Fut,
    Fut: std::future::Future<Output = T>,
{
    let total = items.len();
    if total == 0 {
        return Vec::new();
    }
    let limit = concurrency.max(1).min(total);
    let mut iter = items.into_iter().enumerate();
    let mut in_flight: Vec<(usize, std::pin::Pin<Box<Fut>>)> = Vec::with_capacity(limit);
    let mut results: Vec<Option<T>> = (0..total).map(|_| None).collect();

    for _ in 0..limit {
        if let Some((idx, item)) = iter.next() {
            in_flight.push((idx, Box::pin(make_fut(item))));
        }
    }

    std::future::poll_fn(|cx| {
        let mut i = 0;
        while i < in_flight.len() {
            match in_flight[i].1.as_mut().poll(cx) {
                std::task::Poll::Ready(val) => {
                    let (idx, _) = in_flight.swap_remove(i);
                    results[idx] = Some(val);
                    if let Some((next_idx, next_item)) = iter.next() {
                        in_flight.push((next_idx, Box::pin(make_fut(next_item))));
                    }
                }
                std::task::Poll::Pending => {
                    i += 1;
                }
            }
        }
        if in_flight.is_empty() {
            std::task::Poll::Ready(())
        } else {
            std::task::Poll::Pending
        }
    })
    .await;

    results.into_iter().flatten().collect()
}

/// Races `fut` against `stop`, returning `None` immediately when the worker stop signal fires.
pub(crate) async fn race_stop<T, Fut: std::future::Future<Output = T>>(
    stop: &AsyncStopSignal,
    fut: Fut,
) -> Option<T> {
    if stop.is_stopped() {
        return None;
    }
    futures_lite::future::or(async { Some(fut.await) }, async {
        stop.wait_stopped().await;
        None
    })
    .await
}

/// Sends a fire-and-forget D-Bus method call (`Flags::NoReplyExpected`) for worker teardown
/// (`UnregisterAgent`, `Session.Close`, `VerifyStop`, `EnrollStop`, `Release`) so stopping a
/// subscription worker never holds the background thread or socket for up to D-Bus's 25-second
/// reply timeout if a daemon is slow or restarting.
pub(crate) async fn send_no_reply<B: serde::Serialize + zbus::zvariant::DynamicType>(
    conn: &zbus::Connection,
    destination: &str,
    path: &str,
    interface: &str,
    member: &str,
    body: &B,
) {
    if let Ok(builder) = zbus::Message::method_call(path, member)
        && let Ok(builder) = builder.destination(destination)
        && let Ok(builder) = builder.interface(interface)
        && let Ok(msg) = builder
            .with_flags(zbus::message::Flags::NoReplyExpected)
            .and_then(|b| b.build(body))
    {
        let _ = conn.send(&msg).await;
    }
}

/// Installs a server-side `NameOwnerChanged` match rule for `well_known_name` on `conn`.
pub(crate) async fn subscribe_name_owner_changed(
    conn: &zbus::Connection,
    stop: &AsyncStopSignal,
    well_known_name: &str,
) -> bool {
    let rule = format!(
        "type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0='{well_known_name}'"
    );
    race_stop(
        stop,
        conn.call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "AddMatch",
            &(rule.as_str(),),
        ),
    )
    .await
    .is_some()
}

/// Queries the current unique bus owner of `well_known_name`, returning `None` if stopped or if
/// the service is not currently running.
pub(crate) async fn query_name_owner(
    conn: &zbus::Connection,
    stop: &AsyncStopSignal,
    well_known_name: &str,
) -> Option<String> {
    let reply = race_stop(
        stop,
        conn.call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "GetNameOwner",
            &(well_known_name,),
        ),
    )
    .await?
    .ok()?;
    reply
        .body()
        .deserialize::<String>()
        .ok()
        .filter(|s| !s.is_empty())
}

/// Parses an incoming `org.freedesktop.DBus.NameOwnerChanged` signal targeting `well_known_name`.
///
/// Returns:
/// - `None` if `msg` is not a matching `NameOwnerChanged` signal,
/// - `Some(None)` if the daemon disappeared (`new_owner` is empty),
/// - `Some(Some(new_owner))` if a daemon instance acquired `well_known_name`.
pub(crate) fn parse_name_owner_changed(
    msg: &zbus::Message,
    well_known_name: &str,
) -> Option<Option<String>> {
    let header = msg.header();
    if header.message_type() != zbus::message::Type::Signal
        || header.interface().map(|i| i.as_str()) != Some("org.freedesktop.DBus")
        || header.member().map(|m| m.as_str()) != Some("NameOwnerChanged")
    {
        return None;
    }
    let (name, _old_owner, new_owner) =
        msg.body().deserialize::<(String, String, String)>().ok()?;
    if name != well_known_name {
        return None;
    }
    if new_owner.is_empty() {
        Some(None)
    } else {
        Some(Some(new_owner))
    }
}

/// Action to take in a D-Bus agent worker when `NameOwnerChanged` reports a daemon transition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DaemonOwnerAction {
    /// No state change (duplicate signal for the already-registered daemon owner).
    Ignore,
    /// The daemon left the bus; clear any pending prompts from the old instance.
    Lost,
    /// A new daemon instance claimed the well-known name; clear stale prompts and re-register.
    Reacquire(String),
}

/// Tracks the currently registered daemon unique bus name so agent workers avoid duplicate
/// `RegisterAgent` (`AlreadyExists`) races at startup while reliably re-registering after any
/// daemon restart or late boot.
#[derive(Debug, Default)]
pub(crate) struct DaemonOwnerTracker {
    registered_owner: Option<String>,
}

impl DaemonOwnerTracker {
    pub(crate) fn mark_registered(&mut self, owner: Option<String>) {
        self.registered_owner = owner.filter(|s| !s.is_empty());
    }

    pub(crate) fn on_owner_changed(&mut self, new_owner: Option<String>) -> DaemonOwnerAction {
        match new_owner.filter(|s| !s.is_empty()) {
            None => {
                self.registered_owner = None;
                DaemonOwnerAction::Lost
            }
            Some(owner) => {
                if self.registered_owner.as_deref() == Some(owner.as_str()) {
                    DaemonOwnerAction::Ignore
                } else {
                    self.registered_owner = None;
                    DaemonOwnerAction::Reacquire(owner)
                }
            }
        }
    }
}

impl std::fmt::Debug for DbusSignalWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DbusSignalWorker").finish_non_exhaustive()
    }
}

impl std::fmt::Debug for DbusNameWatchWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DbusNameWatchWorker")
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for DbusPropertiesWatchWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DbusPropertiesWatchWorker")
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for ServiceWatchWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServiceWatchWorker").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_server_side_match_rule_from_signal_filter() {
        let filter = DbusSignalFilter::new(DbusBus::Session)
            .sender("org.freedesktop.portal.Desktop")
            .interface("org.freedesktop.portal.Settings")
            .member("SettingChanged")
            .path("/org/freedesktop/portal/desktop")
            .arg0("org.freedesktop.appearance");
        let rule = build_signal_match_rule(&filter).expect("valid match rule");
        let rendered = rule.to_string();
        assert!(rendered.contains("type='signal'"));
        assert!(rendered.contains("sender='org.freedesktop.portal.Desktop'"));
        assert!(rendered.contains("interface='org.freedesktop.portal.Settings'"));
        assert!(rendered.contains("member='SettingChanged'"));
        assert!(rendered.contains("path='/org/freedesktop/portal/desktop'"));
        assert!(rendered.contains("arg0='org.freedesktop.appearance'"));

        let bad_path = DbusSignalFilter::new(DbusBus::System).path("not-a-valid-path");
        assert!(build_signal_match_rule(&bad_path).is_none());
    }

    #[test]
    fn merges_property_deltas_and_invalidations_deterministically() {
        let mut changed = HashMap::new();
        let mut invalidated = Vec::new();

        let mut d1 = HashMap::new();
        d1.insert("Volume".to_owned(), OwnedValue::from(0.5f64));
        d1.insert("Muted".to_owned(), OwnedValue::from(false));
        merge_properties_delta(&mut changed, &mut invalidated, d1, vec!["Track".to_owned()]);
        assert_eq!(changed.get("Volume"), Some(&DbusValue::F64(0.5)));
        assert_eq!(invalidated, vec!["Track".to_owned()]);

        let mut d2 = HashMap::new();
        d2.insert("Volume".to_owned(), OwnedValue::from(0.8f64));
        d2.insert(
            "Track".to_owned(),
            OwnedValue::try_from(zbus::zvariant::Value::from("abc")).unwrap(),
        );
        merge_properties_delta(&mut changed, &mut invalidated, d2, vec!["Muted".to_owned()]);
        assert_eq!(changed.get("Volume"), Some(&DbusValue::F64(0.8)));
        assert_eq!(
            changed.get("Track"),
            Some(&DbusValue::String("abc".to_owned()))
        );
        assert!(!changed.contains_key("Muted"));
        assert_eq!(invalidated, vec!["Muted".to_owned()]);
    }

    #[test]
    fn name_owner_event_presence_handles_empty_and_active_owners() {
        let absent = DbusNameOwnerEvent {
            name: "org.example.Svc".to_owned(),
            old_owner: Some(":1.4".to_owned()),
            new_owner: None,
        };
        assert!(!absent.is_present());
        let empty = DbusNameOwnerEvent {
            name: "org.example.Svc".to_owned(),
            old_owner: None,
            new_owner: Some(String::new()),
        };
        assert!(!empty.is_present());
        let present = DbusNameOwnerEvent {
            name: "org.example.Svc".to_owned(),
            old_owner: None,
            new_owner: Some(":1.9".to_owned()),
        };
        assert!(present.is_present());
    }

    #[test]
    fn daemon_owner_tracker_handles_startup_restart_and_dedup() {
        let mut tracker = DaemonOwnerTracker::default();
        tracker.mark_registered(Some(":1.10".into()));
        // Duplicate NameOwnerChanged for the already-registered owner is ignored.
        assert_eq!(
            tracker.on_owner_changed(Some(":1.10".into())),
            DaemonOwnerAction::Ignore
        );
        // Daemon exits -> Lost.
        assert_eq!(tracker.on_owner_changed(None), DaemonOwnerAction::Lost);
        assert_eq!(
            tracker.on_owner_changed(Some(String::new())),
            DaemonOwnerAction::Lost
        );
        // New daemon claims well-known name -> Reacquire.
        assert_eq!(
            tracker.on_owner_changed(Some(":1.25".into())),
            DaemonOwnerAction::Reacquire(":1.25".into())
        );
        tracker.mark_registered(Some(":1.25".into()));
        assert_eq!(
            tracker.on_owner_changed(Some(":1.25".into())),
            DaemonOwnerAction::Ignore
        );
        // Direct handoff to another owner without empty gap -> Reacquire.
        assert_eq!(
            tracker.on_owner_changed(Some(":1.30".into())),
            DaemonOwnerAction::Reacquire(":1.30".into())
        );
    }

    #[test]
    fn interactive_timeout_helper_selects_120s_when_interactive() {
        use super::super::client::{
            DBUS_FAST_TIMEOUT, DBUS_INTERACTIVE_TIMEOUT, DBUS_SLOW_TIMEOUT,
            dbus_interactive_timeout,
        };
        assert_eq!(
            dbus_interactive_timeout(true, DBUS_SLOW_TIMEOUT),
            DBUS_INTERACTIVE_TIMEOUT
        );
        assert_eq!(
            dbus_interactive_timeout(false, DBUS_SLOW_TIMEOUT),
            DBUS_SLOW_TIMEOUT
        );
        assert_eq!(
            dbus_interactive_timeout(false, DBUS_FAST_TIMEOUT),
            DBUS_FAST_TIMEOUT
        );
    }
}

use std::thread::JoinHandle;

pub(crate) use crate::sync::{AsyncReplySlot, AsyncStopSignal};

use super::client::{DbusSharedBus, connect_shared_bus, decode_message_body};
use super::types::{DbusBus, DbusSignalEvent};

/// Reusable RAII thread handle for background D-Bus workers.
///
/// Triggers [`AsyncStopSignal`] and joins the worker thread cleanly on drop.
pub(crate) struct DbusWorkerHandle {
    stop: AsyncStopSignal,
    join: Option<JoinHandle<()>>,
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
            crate::sync::retire_thread(j);
        }
    }
}

/// Dedicated lightweight D-Bus signal listener thread using `zbus` + `futures_lite` (zero `tokio`).
pub(crate) struct DbusSignalWorker(#[allow(dead_code)] DbusWorkerHandle);

impl DbusSignalWorker {
    pub(crate) fn spawn(
        bus: DbusBus,
        interface: String,
        member: String,
        path: Option<String>,
        sender: calloop::channel::Sender<DbusSignalEvent>,
        shared: DbusSharedBus,
    ) -> Self {
        Self(DbusWorkerHandle::spawn(
            "waywi-dbus-signal",
            move |stop_sig| {
                let Ok(conn) = connect_shared_bus(bus, &shared) else {
                    return;
                };
                futures_lite::future::block_on(async move {
                    let Ok(rule) = zbus::MatchRule::builder()
                        .msg_type(zbus::message::Type::Signal)
                        .interface(interface.as_str())
                        .and_then(|b| b.member(member.as_str()))
                    else {
                        return;
                    };
                    let rule = if let Some(ref p) = path {
                        let Ok(r2) = rule.path(p.as_str()) else {
                            return;
                        };
                        r2
                    } else {
                        rule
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
                        let Some(item) = next_msg else {
                            break;
                        };
                        match item {
                            Some(Ok(msg)) => {
                                let header = msg.header();
                                let ev = DbusSignalEvent {
                                    sender: header.sender().map(|s| s.to_string()),
                                    path: header.path().map(|p| p.to_string()),
                                    interface: header
                                        .interface()
                                        .map_or_else(|| interface.clone(), |i| i.to_string()),
                                    member: header
                                        .member()
                                        .map_or_else(|| member.clone(), |m| m.to_string()),
                                    args: decode_message_body(&msg),
                                };
                                let _ = sender.send(ev);
                            }
                            Some(Err(_)) | None => break,
                        }
                    }
                });
            },
        ))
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
pub(crate) struct ServiceWatchWorker(#[allow(dead_code)] DbusWorkerHandle);

impl ServiceWatchWorker {
    pub(crate) fn spawn<T, F, Fut>(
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
        Self(DbusWorkerHandle::spawn(thread_name, move |stop_sig| {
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
        }))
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

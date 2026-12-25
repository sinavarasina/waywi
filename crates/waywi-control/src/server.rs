//! Single-instance local Unix control socket listener registered on `calloop` with bounded
//! pending-client and slow-writer pools.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use calloop::channel as calloop_channel;
use calloop::generic::Generic;
use calloop::timer::{TimeoutAction, Timer};
use calloop::{Interest, LoopHandle, Mode, PostAction, RegistrationToken};
use rustix::process::geteuid;
use waywi_core::error::{Error as WaywiError, Result};

use crate::protocol::{
    CONTROL_CLIENT_DEADLINE, LineAccumulator, MAX_PENDING_CONTROL_CLIENTS, MAX_REPLY_WRITERS,
    ReadStatus, peer_is_same_user, read_nonblocking,
};
use crate::request::{
    ControlRequest, PendingReply, ReplyWriterPayload, ReplyWriterSender, shutdown_write_logged,
};

fn remove_socket_file_logged(path: &Path) {
    if let Err(err) = std::fs::remove_file(path)
        && err.kind() != ErrorKind::NotFound
    {
        tracing::debug!(path = %path.display(), error = %err, "failed removing control socket file");
    }
}

/// Binds a non-blocking local control listener, safely replacing stale unowned socket files.
///
/// Replacement only happens after a failed connect probe returned `ECONNREFUSED` and the socket
/// file is proven to be owned by this user.
pub fn bind_control_listener(path: &Path) -> Result<UnixListener> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match UnixListener::bind(path) {
        Ok(listener) => return finish_bind(listener),
        Err(e) if e.kind() == ErrorKind::AddrInUse => {}
        Err(e) => return Err(e.into()),
    }
    match UnixStream::connect(path) {
        Ok(_) => {
            return Err(WaywiError::ipc(format!(
                "control socket {} already active in another instance",
                path.display()
            )));
        }
        Err(e) if e.kind() == ErrorKind::ConnectionRefused => {}
        Err(e) => {
            return Err(WaywiError::ipc(format!(
                "control socket {} is not connectable ({e})",
                path.display()
            )));
        }
    }
    match std::fs::metadata(path) {
        Ok(meta) if meta.uid() != geteuid().as_raw() => {
            return Err(WaywiError::ipc(format!(
                "refusing to replace control socket {} owned by another user",
                path.display()
            )));
        }
        Ok(_) | Err(_) => {}
    }
    remove_socket_file_logged(path);
    let listener = UnixListener::bind(path)?;
    finish_bind(listener)
}

fn finish_bind(listener: UnixListener) -> Result<UnixListener> {
    listener.set_nonblocking(true)?;
    Ok(listener)
}

struct PendingControlClient {
    token: RegistrationToken,
    acc: LineAccumulator,
    deadline: Instant,
}

struct PendingReplyWriter {
    token: RegistrationToken,
    deadline: Instant,
}

#[derive(Default)]
struct PendingControlPool {
    next_id: u64,
    next_req_id: u64,
    next_writer_id: u64,
    clients: HashMap<u64, PendingControlClient>,
    reply_writers: HashMap<u64, PendingReplyWriter>,
    timer_token: Option<RegistrationToken>,
}

impl PendingControlPool {
    fn earliest_deadline(&self) -> Option<Instant> {
        let client_min = self.clients.values().map(|c| c.deadline).min();
        let writer_min = self.reply_writers.values().map(|w| w.deadline).min();
        match (client_min, writer_min) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    fn is_idle(&self) -> bool {
        self.clients.is_empty() && self.reply_writers.is_empty()
    }
}

/// Active `calloop` registration managing the control `UnixListener`, bounded non-blocking
/// client streams, slow-client reply writers, and an on-demand expiration timer.
pub struct ControlSocketRegistration {
    path: PathBuf,
    listener_token: RegistrationToken,
    reply_channel_token: RegistrationToken,
    pool: Rc<RefCell<PendingControlPool>>,
    #[cfg(test)]
    reply_writer_tx: ReplyWriterSender,
}

impl fmt::Debug for ControlSocketRegistration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let pool = self.pool.borrow();
        f.debug_struct("ControlSocketRegistration")
            .field("path", &self.path)
            .field("pending_clients", &pool.clients.len())
            .field("reply_writers", &pool.reply_writers.len())
            .field("has_active_timer", &pool.timer_token.is_some())
            .finish_non_exhaustive()
    }
}

impl ControlSocketRegistration {
    /// Returns the number of currently pending client connections.
    #[must_use]
    pub fn pending_count(&self) -> usize {
        self.pool.borrow().clients.len()
    }

    /// Returns `true` when an expiration timer is armed for pending clients or reply writers.
    #[must_use]
    pub fn has_active_timer(&self) -> bool {
        self.pool.borrow().timer_token.is_some()
    }

    /// Returns the number of active slow-client non-blocking reply writers.
    #[must_use]
    pub fn active_reply_writer_count(&self) -> usize {
        self.pool.borrow().reply_writers.len()
    }

    /// Binds `path` and registers the control socket listener on `loop_handle` using default
    /// pending-client limits and deadlines.
    pub fn bind_and_insert<D: 'static, F>(
        path: PathBuf,
        loop_handle: &LoopHandle<'static, D>,
        on_requests: F,
    ) -> Result<Self>
    where
        F: Fn(Vec<ControlRequest>) + 'static,
    {
        Self::bind_and_insert_with_limits(
            path,
            loop_handle,
            MAX_PENDING_CONTROL_CLIENTS,
            CONTROL_CLIENT_DEADLINE,
            on_requests,
        )
    }

    /// Binds `path` and registers the control socket listener with explicit pending-client cap and
    /// idle expiration deadline.
    pub fn bind_and_insert_with_limits<D: 'static, F>(
        path: PathBuf,
        loop_handle: &LoopHandle<'static, D>,
        max_pending: usize,
        client_deadline: Duration,
        on_requests: F,
    ) -> Result<Self>
    where
        F: Fn(Vec<ControlRequest>) + 'static,
    {
        let listener = bind_control_listener(&path)?;
        let pool = Rc::new(RefCell::new(PendingControlPool::default()));
        let on_reqs: Rc<dyn Fn(Vec<ControlRequest>)> = Rc::new(on_requests);

        let (reply_writer_tx, reply_writer_rx) = calloop_channel::channel::<ReplyWriterPayload>();
        let lh_writer = loop_handle.clone();
        let pool_writer = Rc::clone(&pool);
        let reply_channel_token = loop_handle
            .insert_source(reply_writer_rx, move |evt, _, _| {
                if let calloop_channel::Event::Msg((stream, remaining)) = evt {
                    insert_reply_writer(
                        &lh_writer,
                        &pool_writer,
                        stream,
                        remaining,
                        client_deadline,
                    );
                }
            })
            .map_err(|e| {
                remove_socket_file_logged(&path);
                WaywiError::ipc(format!(
                    "failed to register control reply writer channel {}: {e}",
                    path.display()
                ))
            })?;

        let pool_cb = Rc::clone(&pool);
        let lh_cb = loop_handle.clone();
        let on_reqs_cb = Rc::clone(&on_reqs);
        #[cfg(test)]
        let test_writer_tx = reply_writer_tx.clone();

        let src = Generic::new(listener, Interest::READ, Mode::Level);
        let listener_token = match loop_handle.insert_source(src, move |_, fd, _| {
            accept_pending_clients(
                fd,
                &lh_cb,
                &pool_cb,
                &on_reqs_cb,
                &reply_writer_tx,
                max_pending,
                client_deadline,
            );
            Ok(PostAction::Continue)
        }) {
            Ok(tok) => tok,
            Err(e) => {
                loop_handle.remove(reply_channel_token);
                remove_socket_file_logged(&path);
                return Err(WaywiError::ipc(format!(
                    "failed to register control socket {}: {e}",
                    path.display()
                )));
            }
        };

        Ok(Self {
            path,
            listener_token,
            reply_channel_token,
            pool,
            #[cfg(test)]
            reply_writer_tx: test_writer_tx,
        })
    }

    /// Unregisters the listener, reply-writer channel, all pending client streams, all active
    /// slow-client reply writers, and any active timer, and unlinks the socket file.
    pub fn remove<D>(self, loop_handle: &LoopHandle<'static, D>) {
        loop_handle.remove(self.listener_token);
        loop_handle.remove(self.reply_channel_token);
        remove_socket_file_logged(&self.path);
        let mut pool = self.pool.borrow_mut();
        for (_, client) in pool.clients.drain() {
            loop_handle.remove(client.token);
        }
        for (_, writer) in pool.reply_writers.drain() {
            loop_handle.remove(writer.token);
        }
        if let Some(timer_tok) = pool.timer_token.take() {
            loop_handle.remove(timer_tok);
        }
    }
}

fn insert_reply_writer<D: 'static>(
    loop_handle: &LoopHandle<'static, D>,
    pool: &Rc<RefCell<PendingControlPool>>,
    stream: UnixStream,
    remaining: Vec<u8>,
    deadline_dur: Duration,
) {
    let now = Instant::now();
    if pool.borrow().reply_writers.len() >= MAX_REPLY_WRITERS {
        evict_expired_clients(loop_handle, pool, now, false);
    }
    if pool.borrow().reply_writers.len() >= MAX_REPLY_WRITERS {
        let oldest_tok = {
            let mut p = pool.borrow_mut();
            p.reply_writers
                .keys()
                .copied()
                .min()
                .and_then(|id| p.reply_writers.remove(&id))
                .map(|w| w.token)
        };
        if let Some(tok) = oldest_tok {
            loop_handle.remove(tok);
        }
    }

    let writer_id = {
        let mut p = pool.borrow_mut();
        let id = p.next_writer_id;
        p.next_writer_id = p.next_writer_id.wrapping_add(1);
        id
    };
    let mut pos = 0usize;
    let deadline = now + deadline_dur;
    let pool_cb = Rc::clone(pool);
    let lh_cb = loop_handle.clone();
    let writer_src = Generic::new(stream, Interest::WRITE, Mode::Level);
    if let Ok(token) = loop_handle.insert_source(writer_src, move |_, fd, _| {
        let finish = |pool_cb: &Rc<RefCell<PendingControlPool>>, lh_cb: &LoopHandle<'static, D>| {
            let timer_to_remove = {
                let mut p = pool_cb.borrow_mut();
                p.reply_writers.remove(&writer_id);
                if p.is_idle() {
                    p.timer_token.take()
                } else {
                    None
                }
            };
            if let Some(t) = timer_to_remove {
                lh_cb.remove(t);
            }
        };
        if Instant::now() >= deadline {
            finish(&pool_cb, &lh_cb);
            return Ok(PostAction::Remove);
        }
        let mut s_ref: &UnixStream = fd;
        while pos < remaining.len() {
            match s_ref.write(&remaining[pos..]) {
                Ok(0) => {
                    finish(&pool_cb, &lh_cb);
                    return Ok(PostAction::Remove);
                }
                Ok(n) => pos += n,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == ErrorKind::WouldBlock => return Ok(PostAction::Continue),
                Err(_) => {
                    finish(&pool_cb, &lh_cb);
                    return Ok(PostAction::Remove);
                }
            }
        }
        shutdown_write_logged(fd);
        finish(&pool_cb, &lh_cb);
        Ok(PostAction::Remove)
    }) {
        let need_timer = {
            let mut p = pool.borrow_mut();
            p.reply_writers
                .insert(writer_id, PendingReplyWriter { token, deadline });
            p.timer_token.is_none()
        };
        if need_timer {
            arm_deadline_timer(loop_handle, pool, deadline);
        }
    }
}

fn build_control_requests(
    cmds: Vec<String>,
    stream: &UnixStream,
    pool: &Rc<RefCell<PendingControlPool>>,
    reply_writer_tx: &ReplyWriterSender,
) -> Vec<ControlRequest> {
    let mut out = Vec::with_capacity(cmds.len());
    let shared_reply = stream.try_clone().ok().map(|dup| {
        Arc::new(Mutex::new(Some(PendingReply::new(
            dup,
            reply_writer_tx.clone(),
        ))))
    });

    let mut p = pool.borrow_mut();
    for command in cmds {
        let id = p.next_req_id;
        p.next_req_id = p.next_req_id.wrapping_add(1);
        out.push(ControlRequest {
            id,
            command,
            reply: shared_reply.as_ref().map(Arc::clone),
        });
    }
    out
}

fn accept_pending_clients<D: 'static>(
    listener: &UnixListener,
    loop_handle: &LoopHandle<'static, D>,
    pool: &Rc<RefCell<PendingControlPool>>,
    on_reqs: &Rc<dyn Fn(Vec<ControlRequest>)>,
    reply_writer_tx: &ReplyWriterSender,
    max_pending: usize,
    client_deadline: Duration,
) {
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                if !peer_is_same_user(&stream) || stream.set_nonblocking(true).is_err() {
                    continue;
                }
                let mut acc = LineAccumulator::default();
                let mut cmds = Vec::new();
                let status = read_nonblocking(&stream, &mut acc, &mut cmds);
                if !cmds.is_empty() {
                    let reqs = build_control_requests(cmds, &stream, pool, reply_writer_tx);
                    on_reqs(reqs);
                }
                if status != ReadStatus::Pending {
                    continue;
                }

                if max_pending == 0 {
                    continue;
                }

                let now = Instant::now();
                let mut at_cap = pool.borrow().clients.len() >= max_pending;
                if at_cap {
                    evict_expired_clients(loop_handle, pool, now, false);
                    at_cap = pool.borrow().clients.len() >= max_pending;
                }
                if at_cap {
                    evict_oldest_client(loop_handle, pool);
                }

                let (client_id, deadline) = {
                    let mut p = pool.borrow_mut();
                    let id = p.next_id;
                    p.next_id = p.next_id.wrapping_add(1);
                    (id, now + client_deadline)
                };

                let pool_client = Rc::clone(pool);
                let lh_client = loop_handle.clone();
                let on_reqs_client = Rc::clone(on_reqs);
                let tx_client = reply_writer_tx.clone();
                let client_src = Generic::new(stream, Interest::READ, Mode::Level);
                let Ok(client_token) = loop_handle.insert_source(client_src, move |_, fd, _| {
                    handle_client_readable(
                        fd,
                        client_id,
                        &lh_client,
                        &pool_client,
                        &on_reqs_client,
                        &tx_client,
                    )
                }) else {
                    continue;
                };

                let need_timer = {
                    let mut p = pool.borrow_mut();
                    p.clients.insert(
                        client_id,
                        PendingControlClient {
                            token: client_token,
                            acc,
                            deadline,
                        },
                    );
                    p.timer_token.is_none()
                };

                if need_timer {
                    arm_deadline_timer(loop_handle, pool, deadline);
                }
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == ErrorKind::WouldBlock => break,
            Err(_) => break,
        }
    }
}

fn handle_client_readable<D: 'static>(
    stream: &UnixStream,
    client_id: u64,
    loop_handle: &LoopHandle<'static, D>,
    pool: &Rc<RefCell<PendingControlPool>>,
    on_reqs: &Rc<dyn Fn(Vec<ControlRequest>)>,
    reply_writer_tx: &ReplyWriterSender,
) -> std::io::Result<PostAction> {
    let mut cmds = Vec::new();
    let status = {
        let mut p = pool.borrow_mut();
        let Some(client) = p.clients.get_mut(&client_id) else {
            return Ok(PostAction::Remove);
        };
        read_nonblocking(stream, &mut client.acc, &mut cmds)
    };
    if !cmds.is_empty() {
        let reqs = build_control_requests(cmds, stream, pool, reply_writer_tx);
        on_reqs(reqs);
    }
    match status {
        ReadStatus::Pending => Ok(PostAction::Continue),
        ReadStatus::Done | ReadStatus::Error => {
            let timer_to_remove = {
                let mut p = pool.borrow_mut();
                p.clients.remove(&client_id);
                if p.is_idle() {
                    p.timer_token.take()
                } else {
                    None
                }
            };
            if let Some(t) = timer_to_remove {
                loop_handle.remove(t);
            }
            Ok(PostAction::Remove)
        }
    }
}

fn evict_oldest_client<D>(
    loop_handle: &LoopHandle<'static, D>,
    pool: &Rc<RefCell<PendingControlPool>>,
) {
    let oldest_token = {
        let mut p = pool.borrow_mut();
        p.clients
            .keys()
            .copied()
            .min()
            .and_then(|id| p.clients.remove(&id))
            .map(|c| c.token)
    };
    if let Some(tok) = oldest_token {
        loop_handle.remove(tok);
    }
}

fn evict_expired_clients<D>(
    loop_handle: &LoopHandle<'static, D>,
    pool: &Rc<RefCell<PendingControlPool>>,
    now: Instant,
    from_timer: bool,
) -> Option<Instant> {
    let (expired_tokens, next_deadline, timer_to_remove) = {
        let mut p = pool.borrow_mut();
        let expired_ids: Vec<u64> = p
            .clients
            .iter()
            .filter_map(|(&id, c)| (c.deadline <= now).then_some(id))
            .collect();
        let expired_writers: Vec<u64> = p
            .reply_writers
            .iter()
            .filter_map(|(&id, w)| (w.deadline <= now).then_some(id))
            .collect();
        let mut tokens = Vec::with_capacity(expired_ids.len() + expired_writers.len());
        for id in expired_ids {
            if let Some(c) = p.clients.remove(&id) {
                tokens.push(c.token);
            }
        }
        for id in expired_writers {
            if let Some(w) = p.reply_writers.remove(&id) {
                tokens.push(w.token);
            }
        }
        let next = p.earliest_deadline();
        let timer_to_remove = if next.is_none() {
            let tok = p.timer_token.take();
            if from_timer { None } else { tok }
        } else {
            None
        };
        (tokens, next, timer_to_remove)
    };
    for tok in expired_tokens {
        loop_handle.remove(tok);
    }
    if let Some(t) = timer_to_remove {
        loop_handle.remove(t);
    }
    next_deadline
}

fn arm_deadline_timer<D: 'static>(
    loop_handle: &LoopHandle<'static, D>,
    pool: &Rc<RefCell<PendingControlPool>>,
    deadline: Instant,
) {
    let pool_timer = Rc::clone(pool);
    let lh_timer = loop_handle.clone();
    if let Ok(timer_token) =
        loop_handle.insert_source(Timer::from_deadline(deadline), move |_, _, _| {
            match evict_expired_clients(&lh_timer, &pool_timer, Instant::now(), true) {
                Some(next) => TimeoutAction::ToInstant(next),
                None => TimeoutAction::Drop,
            }
        })
    {
        pool.borrow_mut().timer_token = Some(timer_token);
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::net::Shutdown;

    use crate::client::{send_command, send_command_with_reply};

    use super::*;

    fn temp_socket_dir(test: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("waywi-sockctl-{}-{test}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp control socket dir");
        dir
    }

    #[test]
    fn event_loop_handles_split_write_eof_without_newline_and_silent_or_trickle_clients() {
        let dir = temp_socket_dir("async-loop");
        let path = dir.join("ctrl.sock");
        let mut el: calloop::EventLoop<'static, ()> = calloop::EventLoop::try_new().unwrap();
        let lh = el.handle();

        let received: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let rec_cb = Rc::clone(&received);
        let reg = ControlSocketRegistration::bind_and_insert_with_limits(
            path.clone(),
            &lh,
            MAX_PENDING_CONTROL_CLIENTS,
            Duration::from_secs(5),
            move |reqs| {
                rec_cb
                    .borrow_mut()
                    .extend(reqs.into_iter().map(ControlRequest::into_command));
            },
        )
        .unwrap();

        let _silent = UnixStream::connect(&path).unwrap();
        let start = Instant::now();
        el.dispatch(Some(Duration::from_millis(5)), &mut ())
            .unwrap();
        assert!(start.elapsed() < Duration::from_millis(40));
        assert_eq!(reg.pending_count(), 1);
        assert!(reg.has_active_timer());

        let mut split = UnixStream::connect(&path).unwrap();
        split.write_all(b"tog").unwrap();
        el.dispatch(Some(Duration::from_millis(5)), &mut ())
            .unwrap();
        assert_eq!(reg.pending_count(), 2);

        let mut trickle = UnixStream::connect(&path).unwrap();
        for &b in b"tr" {
            trickle.write_all(&[b]).unwrap();
            let t0 = Instant::now();
            el.dispatch(Some(Duration::from_millis(5)), &mut ())
                .unwrap();
            assert!(t0.elapsed() < Duration::from_millis(40));
        }

        split.write_all(b"gle\nbeep\n").unwrap();
        let d1 = Instant::now() + Duration::from_millis(200);
        while received.borrow().len() < 2 && Instant::now() < d1 {
            el.dispatch(Some(Duration::from_millis(5)), &mut ())
                .unwrap();
        }
        assert_eq!(
            *received.borrow(),
            vec!["toggle".to_owned(), "beep".to_owned()]
        );

        // Connection stays open across loop dispatches; sending another command later works.
        el.dispatch(Some(Duration::ZERO), &mut ()).unwrap();
        split.write_all(b"second\n").unwrap();
        let eof_client = UnixStream::connect(&path).unwrap();
        (&eof_client).write_all(b"eof-cmd").unwrap();
        eof_client.shutdown(Shutdown::Write).unwrap();

        let deadline = Instant::now() + Duration::from_millis(300);
        while received.borrow().len() < 4 && Instant::now() < deadline {
            el.dispatch(Some(Duration::from_millis(5)), &mut ())
                .unwrap();
        }
        assert_eq!(
            *received.borrow(),
            vec![
                "toggle".to_owned(),
                "beep".to_owned(),
                "second".to_owned(),
                "eof-cmd".to_owned(),
            ]
        );

        drop(_silent);
        drop(trickle);
        reg.remove(&lh);
        let _removed = std::fs::remove_dir(&dir);
    }

    #[test]
    fn event_loop_evicts_oldest_at_cap_and_expires_idle_clients_with_eof() {
        let dir = temp_socket_dir("cap-deadline");
        let path = dir.join("cap.sock");
        let mut el: calloop::EventLoop<'static, ()> = calloop::EventLoop::try_new().unwrap();
        let lh = el.handle();

        let received: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let rec_cb = Rc::clone(&received);
        let reg = ControlSocketRegistration::bind_and_insert_with_limits(
            path.clone(),
            &lh,
            MAX_PENDING_CONTROL_CLIENTS,
            Duration::from_millis(60),
            move |reqs| {
                rec_cb
                    .borrow_mut()
                    .extend(reqs.into_iter().map(ControlRequest::into_command));
            },
        )
        .unwrap();

        let mut silent_clients: Vec<UnixStream> = Vec::with_capacity(20);
        for _ in 0..20 {
            silent_clients.push(UnixStream::connect(&path).unwrap());
            el.dispatch(Some(Duration::from_millis(10)), &mut ())
                .unwrap();
        }
        el.dispatch(Some(Duration::ZERO), &mut ()).unwrap();
        assert_eq!(reg.pending_count(), MAX_PENDING_CONTROL_CLIENTS);
        assert!(reg.has_active_timer());

        for (idx, old) in silent_clients[..4].iter_mut().enumerate() {
            old.set_read_timeout(Some(Duration::from_millis(250)))
                .unwrap();
            let mut b = [0u8; 1];
            let res = old.read(&mut b);
            assert!(
                matches!(res, Ok(0)),
                "evicted silent client {idx} expected Ok(0), got {res:?}"
            );
        }

        let mut split17 = UnixStream::connect(&path).unwrap();
        el.dispatch(Some(Duration::from_millis(10)), &mut ())
            .unwrap();
        split17.write_all(b"while-full\n").unwrap();
        drop(split17);
        let full_end = Instant::now() + Duration::from_millis(100);
        while received.borrow().is_empty() && Instant::now() < full_end {
            el.dispatch(Some(Duration::from_millis(5)), &mut ())
                .unwrap();
        }
        assert_eq!(*received.borrow(), vec!["while-full".to_owned()]);
        received.borrow_mut().clear();

        // Dispatch calloop timer until all idle entries expire deterministically (zero thread::sleep).
        let wait_end = Instant::now() + Duration::from_millis(500);
        while (reg.pending_count() > 0 || reg.has_active_timer()) && Instant::now() < wait_end {
            el.dispatch(Some(Duration::from_millis(20)), &mut ())
                .unwrap();
        }
        assert_eq!(reg.pending_count(), 0);
        assert!(!reg.has_active_timer());

        for s in &mut silent_clients {
            s.set_nonblocking(true).unwrap();
            let mut b = [0u8; 1];
            assert!(matches!(s.read(&mut b), Ok(0) | Err(_)));
        }

        send_command(&path, "after-cap").unwrap();
        let cmd_end = Instant::now() + Duration::from_millis(200);
        while received.borrow().is_empty() && Instant::now() < cmd_end {
            el.dispatch(Some(Duration::from_millis(5)), &mut ())
                .unwrap();
        }
        assert_eq!(*received.borrow(), vec!["after-cap".to_owned()]);
        assert_eq!(reg.pending_count(), 0);
        assert!(!reg.has_active_timer());

        reg.remove(&lh);
        let _removed = std::fs::remove_dir(&dir);
    }

    #[test]
    fn event_loop_supports_request_reply_cross_thread_and_auto_eof_on_drop() {
        let dir = temp_socket_dir("req-reply");
        let path = dir.join("reply.sock");
        let mut el: calloop::EventLoop<'static, ()> = calloop::EventLoop::try_new().unwrap();
        let lh = el.handle();

        let pending_reqs: Rc<RefCell<Vec<ControlRequest>>> = Rc::new(RefCell::new(Vec::new()));
        let req_cb = Rc::clone(&pending_reqs);
        let reg = ControlSocketRegistration::bind_and_insert_with_limits(
            path.clone(),
            &lh,
            MAX_PENDING_CONTROL_CLIENTS,
            Duration::from_secs(2),
            move |reqs| {
                req_cb.borrow_mut().extend(reqs);
            },
        )
        .unwrap();

        let path_status = path.clone();
        let t_status = std::thread::spawn(move || {
            send_command_with_reply(&path_status, "status", Duration::from_secs(1))
        });
        let end = Instant::now() + Duration::from_millis(200);
        while pending_reqs.borrow().is_empty() && Instant::now() < end {
            el.dispatch(Some(Duration::from_millis(5)), &mut ())
                .unwrap();
        }
        let req = pending_reqs.borrow_mut().remove(0);
        assert_eq!(req.command(), "status");
        assert!(req.can_reply());

        let req_clone = req.clone();
        let replied = std::thread::spawn(move || req_clone.reply("{\"visible\":true}\n"))
            .join()
            .unwrap();
        assert!(replied);
        assert!(!req.reply(b"second\n"));
        assert!(!req.can_reply());
        assert_eq!(
            t_status.join().unwrap().unwrap(),
            "{\"visible\":true}\n".to_owned()
        );

        let path_ignored = path;
        let t_ignored = std::thread::spawn(move || {
            send_command_with_reply(&path_ignored, "ignored", Duration::from_secs(1))
        });
        let end2 = Instant::now() + Duration::from_millis(200);
        while pending_reqs.borrow().is_empty() && Instant::now() < end2 {
            el.dispatch(Some(Duration::from_millis(5)), &mut ())
                .unwrap();
        }
        let req_ignored = pending_reqs.borrow_mut().remove(0);
        drop(req_ignored);
        let t0 = Instant::now();
        assert_eq!(t_ignored.join().unwrap().unwrap(), "");
        assert!(t0.elapsed() < Duration::from_millis(200));

        reg.remove(&lh);
        let _removed = std::fs::remove_dir(&dir);
    }

    #[test]
    fn slow_client_reply_writers_are_tracked_completed_and_cleaned_up_on_remove() {
        let dir = temp_socket_dir("slow-writer");
        let path = dir.join("slow.sock");
        let mut el: calloop::EventLoop<'static, ()> = calloop::EventLoop::try_new().unwrap();
        let lh = el.handle();

        let reg = ControlSocketRegistration::bind_and_insert_with_limits(
            path,
            &lh,
            MAX_PENDING_CONTROL_CLIENTS,
            Duration::from_secs(2),
            |_| {},
        )
        .unwrap();

        fn fill_until_would_block(stream: &mut UnixStream) -> usize {
            let filler = [b'x'; 4096];
            let mut total = 0usize;
            for chunk in [&filler[..], b"x"] {
                loop {
                    match stream.write(chunk) {
                        Ok(0) => return total,
                        Ok(n) => total += n,
                        Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                        Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                        Err(e) => panic!("unexpected fill error: {e}"),
                    }
                }
            }
            total
        }

        let (mut server_side, mut client_side) = UnixStream::pair().unwrap();
        server_side.set_nonblocking(true).unwrap();
        client_side.set_nonblocking(true).unwrap();
        let filled_bytes = fill_until_would_block(&mut server_side);
        assert!(filled_bytes > 0);

        let req = ControlRequest {
            id: 1,
            command: "big".to_owned(),
            reply: Some(Arc::new(Mutex::new(Some(PendingReply::new(
                server_side,
                reg.reply_writer_tx.clone(),
            ))))),
        };
        assert!(
            std::thread::spawn(move || req.reply(b"TAIL\n"))
                .join()
                .unwrap()
        );

        el.dispatch(Some(Duration::from_millis(20)), &mut ())
            .unwrap();
        assert_eq!(reg.active_reply_writer_count(), 1);

        let mut drained = Vec::new();
        let mut buf = [0u8; 8192];
        let deadline = Instant::now() + Duration::from_secs(1);
        let mut got_eof = false;
        while !got_eof && Instant::now() < deadline {
            loop {
                match client_side.read(&mut buf) {
                    Ok(0) => {
                        got_eof = true;
                        break;
                    }
                    Ok(n) => drained.extend_from_slice(&buf[..n]),
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(e) => panic!("unexpected read error: {e}"),
                }
            }
            if !got_eof {
                el.dispatch(Some(Duration::from_millis(5)), &mut ())
                    .unwrap();
            }
        }
        assert!(got_eof);
        assert!(drained.ends_with(b"TAIL\n"));
        assert_eq!(reg.active_reply_writer_count(), 0);

        let (mut server_side2, _stalled_client2) = UnixStream::pair().unwrap();
        server_side2.set_nonblocking(true).unwrap();
        assert!(fill_until_would_block(&mut server_side2) > 0);
        let req2 = ControlRequest {
            id: 2,
            command: "stalled".to_owned(),
            reply: Some(Arc::new(Mutex::new(Some(PendingReply::new(
                server_side2,
                reg.reply_writer_tx.clone(),
            ))))),
        };
        assert!(req2.reply(b"STALLED\n"));
        el.dispatch(Some(Duration::from_millis(20)), &mut ())
            .unwrap();
        assert_eq!(reg.active_reply_writer_count(), 1);

        reg.remove(&lh);
        let _removed = std::fs::remove_dir(&dir);
    }

    #[test]
    fn bind_replaces_stale_socket_but_reports_live_instance() {
        let dir = temp_socket_dir("stale");
        let path = dir.join("stale.sock");

        {
            let live = UnixListener::bind(&path).unwrap();
            let err = bind_control_listener(&path).unwrap_err();
            assert!(err.to_string().contains("already active"));
            drop(live);
        }
        assert!(UnixStream::connect(&path).is_err());

        let rebound = bind_control_listener(&path).unwrap();
        assert!(UnixStream::connect(&path).is_ok());
        drop(rebound);

        let _removed_sock = std::fs::remove_file(&path);
        let _removed_dir = std::fs::remove_dir(&dir);
    }
}

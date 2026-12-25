//! Shared non-blocking `calloop` pipe I/O state machine and MIME sanitization for Wayland
//! data-transfer protocols (clipboard and drag-and-drop).

use std::collections::HashMap;
use std::os::fd::{AsFd, OwnedFd};
use std::sync::Arc;
use std::time::Duration;

use calloop::generic::Generic;
use calloop::timer::{TimeoutAction, Timer};
use calloop::{Interest, LoopHandle, Mode, PostAction, RegistrationToken};

use crate::connection::WaylandState;

/// Strips control characters (`\0`, `\r`, `\n`) forbidden in Wayland MIME offer strings.
#[must_use]
pub(crate) fn sanitize_mime(mime: &str) -> String {
    mime.chars()
        .filter(|&c| c != '\0' && c != '\n' && c != '\r')
        .collect()
}

/// Behavior when an incoming pipe transfer exceeds its configured byte limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OverflowPolicy {
    /// Complete cleanly with the truncated prefix up to `max_bytes` (clipboard behavior).
    #[cfg(feature = "clipboard")]
    Truncate,
    /// Abort with [`PipeReadOutcome::Overflow`] without completing the transfer (DnD v3 behavior).
    Error,
}

/// Terminal outcome of an asynchronous Wayland pipe read.
pub(crate) enum PipeReadOutcome {
    Complete(Vec<u8>),
    Overflow,
    IoError(String),
    TimedOut,
}

struct PendingPipeRead<M> {
    meta: M,
    buf: Vec<u8>,
    fd_token: Option<RegistrationToken>,
    timer_token: Option<RegistrationToken>,
}

struct PendingPipeWrite {
    payload: Arc<[u8]>,
    offset: usize,
    fd_token: Option<RegistrationToken>,
    timer_token: Option<RegistrationToken>,
}

/// Single-threaded non-blocking pipe reader/writer registry backed by `calloop::Generic` + `Timer`.
pub(crate) struct PipeIoTracker<M> {
    loop_handle: Option<LoopHandle<'static, WaylandState>>,
    next_io_id: u64,
    pending_reads: HashMap<u64, PendingPipeRead<M>>,
    pending_writes: HashMap<u64, PendingPipeWrite>,
}

impl<M> Default for PipeIoTracker<M> {
    fn default() -> Self {
        Self {
            loop_handle: None,
            next_io_id: 1,
            pending_reads: HashMap::new(),
            pending_writes: HashMap::new(),
        }
    }
}

/// Bounded non-blocking pipe read configuration passed to [`PipeIoTracker::start_read`].
pub(crate) struct PipeReadSpec<M> {
    pub(crate) read_fd: OwnedFd,
    pub(crate) meta: M,
    pub(crate) max_bytes: usize,
    pub(crate) overflow: OverflowPolicy,
    pub(crate) timeout: Duration,
}

impl<M: 'static> PipeIoTracker<M> {
    pub(crate) fn set_loop_handle(&mut self, handle: LoopHandle<'static, WaylandState>) {
        self.loop_handle = Some(handle);
    }

    fn alloc_io_id(&mut self) -> u64 {
        let id = self.next_io_id;
        self.next_io_id = self.next_io_id.wrapping_add(1).max(1);
        id
    }

    /// Cancels all in-flight pipe reads, unregistering their FD and timer sources and returning
    /// their caller metadata for protocol cleanup (e.g. destroying incomplete `WlDataOffer`s).
    #[cfg(feature = "clipboard")]
    pub(crate) fn cancel_all_reads(&mut self) -> Vec<M> {
        let mut orphaned = Vec::with_capacity(self.pending_reads.len());
        for (_, mut read) in self.pending_reads.drain() {
            if let Some(ref h) = self.loop_handle {
                if let Some(tok) = read.fd_token.take() {
                    h.remove(tok);
                }
                if let Some(tok) = read.timer_token.take() {
                    h.remove(tok);
                }
            }
            orphaned.push(read.meta);
        }
        orphaned
    }

    /// Cancels in-flight pipe reads whose metadata matches `pred`, returning their metadata.
    pub(crate) fn cancel_reads_where(&mut self, pred: impl Fn(&M) -> bool) -> Vec<M> {
        let matching: Vec<u64> = self
            .pending_reads
            .iter()
            .filter(|(_, r)| pred(&r.meta))
            .map(|(&id, _)| id)
            .collect();
        let mut orphaned = Vec::with_capacity(matching.len());
        for id in matching {
            if let Some(mut read) = self.pending_reads.remove(&id) {
                if let Some(ref h) = self.loop_handle {
                    if let Some(tok) = read.fd_token.take() {
                        h.remove(tok);
                    }
                    if let Some(tok) = read.timer_token.take() {
                        h.remove(tok);
                    }
                }
                orphaned.push(read.meta);
            }
        }
        orphaned
    }

    /// Unregisters all in-flight pipe read and write sources/timers and detaches the loop handle.
    pub(crate) fn cleanup(&mut self) -> Vec<M> {
        let handle = self.loop_handle.take();
        let mut orphaned = Vec::with_capacity(self.pending_reads.len());
        for (_, mut read) in self.pending_reads.drain() {
            if let Some(ref h) = handle {
                if let Some(tok) = read.fd_token.take() {
                    h.remove(tok);
                }
                if let Some(tok) = read.timer_token.take() {
                    h.remove(tok);
                }
            }
            orphaned.push(read.meta);
        }
        for (_, mut write) in self.pending_writes.drain() {
            if let Some(ref h) = handle {
                if let Some(tok) = write.fd_token.take() {
                    h.remove(tok);
                }
                if let Some(tok) = write.timer_token.take() {
                    h.remove(tok);
                }
            }
        }
        orphaned
    }

    fn finish_read_entry(&mut self, io_id: u64) -> Option<(M, Vec<u8>)> {
        let mut entry = self.pending_reads.remove(&io_id)?;
        if let Some(ref h) = self.loop_handle
            && let Some(tok) = entry.timer_token.take()
        {
            h.remove(tok);
        }
        Some((entry.meta, entry.buf))
    }

    fn finish_write_entry(&mut self, io_id: u64) {
        if let Some(mut entry) = self.pending_writes.remove(&io_id)
            && let Some(ref h) = self.loop_handle
            && let Some(tok) = entry.timer_token.take()
        {
            h.remove(tok);
        }
    }

    /// Registers a non-blocking pipe reader with bounded byte limit, overflow policy, and timeout.
    ///
    /// Returns `Err((meta, reason))` if the event loop handle is unavailable or registration fails.
    pub(crate) fn start_read<FGet, FDone>(
        state: &mut WaylandState,
        get_tracker: FGet,
        spec: PipeReadSpec<M>,
        on_done: FDone,
    ) -> std::result::Result<(), (M, String)>
    where
        FGet: Fn(&mut WaylandState) -> &mut PipeIoTracker<M> + Copy + 'static,
        FDone: Fn(&mut WaylandState, M, PipeReadOutcome) + Copy + 'static,
    {
        let PipeReadSpec {
            read_fd,
            meta,
            max_bytes,
            overflow,
            timeout,
        } = spec;
        if let Err(err) = rustix::fs::fcntl_setfl(&read_fd, rustix::fs::OFlags::NONBLOCK) {
            tracing::debug!(error = %err, "failed to mark Wayland pipe read fd non-blocking");
        }
        let Some(handle) = get_tracker(state).loop_handle.clone() else {
            return Err((meta, "event loop handle unavailable".to_owned()));
        };

        let io_id = get_tracker(state).alloc_io_id();
        let file = std::fs::File::from(read_fd);
        let fd_source = Generic::new(file, Interest::READ, Mode::Level);
        let fd_tok = match handle.insert_source(fd_source, move |_, file_ref, wl| {
            let mut chunk = [0u8; 8192];
            loop {
                match rustix::io::read(file_ref.as_fd(), &mut chunk) {
                    Ok(0) => {
                        if let Some((meta, buf)) = get_tracker(wl).finish_read_entry(io_id) {
                            on_done(wl, meta, PipeReadOutcome::Complete(buf));
                        }
                        return Ok(PostAction::Remove);
                    }
                    Ok(n) => {
                        let Some(entry) = get_tracker(wl).pending_reads.get_mut(&io_id) else {
                            return Ok(PostAction::Remove);
                        };
                        match overflow {
                            #[cfg(feature = "clipboard")]
                            OverflowPolicy::Truncate => {
                                let remaining = max_bytes.saturating_sub(entry.buf.len());
                                if remaining == 0 {
                                    if let Some((meta, buf)) =
                                        get_tracker(wl).finish_read_entry(io_id)
                                    {
                                        on_done(wl, meta, PipeReadOutcome::Complete(buf));
                                    }
                                    return Ok(PostAction::Remove);
                                }
                                let take = n.min(remaining);
                                entry.buf.extend_from_slice(&chunk[..take]);
                                if take < n {
                                    if let Some((meta, buf)) =
                                        get_tracker(wl).finish_read_entry(io_id)
                                    {
                                        on_done(wl, meta, PipeReadOutcome::Complete(buf));
                                    }
                                    return Ok(PostAction::Remove);
                                }
                            }
                            OverflowPolicy::Error => {
                                if entry.buf.len().saturating_add(n) > max_bytes {
                                    if let Some((meta, _)) =
                                        get_tracker(wl).finish_read_entry(io_id)
                                    {
                                        on_done(wl, meta, PipeReadOutcome::Overflow);
                                    }
                                    return Ok(PostAction::Remove);
                                }
                                entry.buf.extend_from_slice(&chunk[..n]);
                            }
                        }
                    }
                    Err(rustix::io::Errno::AGAIN) => return Ok(PostAction::Continue),
                    Err(rustix::io::Errno::INTR) => continue,
                    Err(e) => {
                        if let Some((meta, _)) = get_tracker(wl).finish_read_entry(io_id) {
                            on_done(wl, meta, PipeReadOutcome::IoError(e.to_string()));
                        }
                        return Ok(PostAction::Remove);
                    }
                }
            }
        }) {
            Ok(tok) => tok,
            Err(e) => {
                return Err((meta, format!("source registration failed: {e}")));
            }
        };

        let timer_tok = handle
            .insert_source(Timer::from_duration(timeout), move |_, _, wl| {
                let removed = {
                    let tracker = get_tracker(wl);
                    if let Some(mut entry) = tracker.pending_reads.remove(&io_id) {
                        if let Some(ref h) = tracker.loop_handle
                            && let Some(ftok) = entry.fd_token.take()
                        {
                            h.remove(ftok);
                        }
                        Some(entry.meta)
                    } else {
                        None
                    }
                };
                if let Some(meta) = removed {
                    on_done(wl, meta, PipeReadOutcome::TimedOut);
                }
                TimeoutAction::Drop
            })
            .ok();

        get_tracker(state).pending_reads.insert(
            io_id,
            PendingPipeRead {
                meta,
                buf: Vec::new(),
                fd_token: Some(fd_tok),
                timer_token: timer_tok,
            },
        );
        Ok(())
    }

    /// Writes `payload` to `fd` non-blockingly, completing synchronously when the payload fits in
    /// the kernel pipe buffer and falling back to a `calloop` WRITE source + timeout otherwise.
    pub(crate) fn start_write<FGet>(
        state: &mut WaylandState,
        get_tracker: FGet,
        fd: OwnedFd,
        payload: Arc<[u8]>,
        timeout: Duration,
    ) where
        FGet: Fn(&mut WaylandState) -> &mut PipeIoTracker<M> + Copy + 'static,
    {
        if let Err(err) = rustix::fs::fcntl_setfl(&fd, rustix::fs::OFlags::NONBLOCK) {
            tracing::debug!(error = %err, "failed to mark Wayland pipe write fd non-blocking");
        }
        let mut offset = 0usize;

        while offset < payload.len() {
            match rustix::io::write(fd.as_fd(), &payload[offset..]) {
                Ok(0) => return,
                Ok(n) => offset += n,
                Err(rustix::io::Errno::INTR) => continue,
                Err(rustix::io::Errno::AGAIN) => break,
                Err(_) => return,
            }
        }
        if offset >= payload.len() {
            return;
        }

        let Some(handle) = get_tracker(state).loop_handle.clone() else {
            return;
        };

        let io_id = get_tracker(state).alloc_io_id();
        let file = std::fs::File::from(fd);
        let fd_source = Generic::new(file, Interest::WRITE, Mode::Level);
        let Ok(fd_tok) = handle.insert_source(fd_source, move |_, file_ref, wl| {
            loop {
                let Some(entry) = get_tracker(wl).pending_writes.get_mut(&io_id) else {
                    return Ok(PostAction::Remove);
                };
                if entry.offset >= entry.payload.len() {
                    get_tracker(wl).finish_write_entry(io_id);
                    return Ok(PostAction::Remove);
                }
                match rustix::io::write(file_ref.as_fd(), &entry.payload[entry.offset..]) {
                    Ok(0) => {
                        get_tracker(wl).finish_write_entry(io_id);
                        return Ok(PostAction::Remove);
                    }
                    Ok(n) => {
                        entry.offset += n;
                        if entry.offset >= entry.payload.len() {
                            get_tracker(wl).finish_write_entry(io_id);
                            return Ok(PostAction::Remove);
                        }
                    }
                    Err(rustix::io::Errno::AGAIN) => return Ok(PostAction::Continue),
                    Err(rustix::io::Errno::INTR) => continue,
                    Err(_) => {
                        get_tracker(wl).finish_write_entry(io_id);
                        return Ok(PostAction::Remove);
                    }
                }
            }
        }) else {
            return;
        };

        let timer_tok = handle
            .insert_source(Timer::from_duration(timeout), move |_, _, wl| {
                let tracker = get_tracker(wl);
                if let Some(mut entry) = tracker.pending_writes.remove(&io_id)
                    && let Some(ref h) = tracker.loop_handle
                    && let Some(ftok) = entry.fd_token.take()
                {
                    h.remove(ftok);
                }
                TimeoutAction::Drop
            })
            .ok();

        get_tracker(state).pending_writes.insert(
            io_id,
            PendingPipeWrite {
                payload,
                offset,
                fd_token: Some(fd_tok),
                timer_token: timer_tok,
            },
        );
    }
}

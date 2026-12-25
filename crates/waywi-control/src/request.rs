//! Thread-safe one-shot [`ControlRequest`] and non-blocking reply dispatch.

use std::fmt;
use std::io::{ErrorKind, Write};
use std::net::Shutdown;
use std::ops::Deref;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};

use calloop::channel as calloop_channel;
use waywi_core::sync::lock_recover;

use crate::protocol::MAX_CONTROL_REPLY_BYTES;

pub(crate) type ReplyWriterPayload = (UnixStream, Vec<u8>);
pub(crate) type ReplyWriterSender = calloop_channel::Sender<ReplyWriterPayload>;

pub(crate) struct PendingReply {
    stream: Option<UnixStream>,
    reply_writer_tx: Option<ReplyWriterSender>,
}

impl PendingReply {
    pub(crate) fn new(stream: UnixStream, reply_writer_tx: ReplyWriterSender) -> Self {
        Self {
            stream: Some(stream),
            reply_writer_tx: Some(reply_writer_tx),
        }
    }

    fn send(&mut self, bytes: &[u8]) -> bool {
        let Some(stream) = self.stream.take() else {
            return false;
        };
        let reply_writer_tx = self.reply_writer_tx.take();
        let capped = &bytes[..bytes.len().min(MAX_CONTROL_REPLY_BYTES)];
        let mut written = 0usize;
        let mut s_ref = &stream;

        while written < capped.len() {
            match s_ref.write(&capped[written..]) {
                Ok(0) => {
                    shutdown_write_logged(&stream);
                    return false;
                }
                Ok(n) => written += n,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    if let Some(tx) = reply_writer_tx
                        && tx.send((stream, capped[written..].to_vec())).is_ok()
                    {
                        return true;
                    }
                    return false;
                }
                Err(_) => {
                    shutdown_write_logged(&stream);
                    return false;
                }
            }
        }
        shutdown_write_logged(&stream);
        true
    }
}

impl Drop for PendingReply {
    fn drop(&mut self) {
        if let Some(stream) = self.stream.take() {
            shutdown_write_logged(&stream);
        }
    }
}

pub(crate) fn shutdown_write_logged(stream: &UnixStream) {
    if let Err(err) = stream.shutdown(Shutdown::Write) {
        tracing::debug!(error = %err, "control socket shutdown(Write) returned error");
    }
}

/// Incoming command line from a local control socket, paired with a thread-safe (`Send + Sync`)
/// one-shot reply handle.
///
/// Implements [`Deref<Target = str>`] and [`AsRef<str>`] for direct string matching, and
/// automatically shuts down the reply write-half on [`Drop`] if [`ControlRequest::reply`] was not
/// invoked so [`send_command_with_reply`](crate::send_command_with_reply) callers receive EOF
/// immediately.
#[derive(Clone)]
pub struct ControlRequest {
    pub(crate) id: u64,
    pub(crate) command: String,
    pub(crate) reply: Option<Arc<Mutex<Option<PendingReply>>>>,
}

impl PartialEq for ControlRequest {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id && self.command == other.command
    }
}

impl Eq for ControlRequest {}

impl AsRef<str> for ControlRequest {
    #[inline]
    fn as_ref(&self) -> &str {
        &self.command
    }
}

impl Deref for ControlRequest {
    type Target = str;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.command
    }
}

impl fmt::Display for ControlRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.command)
    }
}

impl fmt::Debug for ControlRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ControlRequest")
            .field("id", &self.id)
            .field("command", &self.command)
            .field("can_reply", &self.can_reply())
            .finish()
    }
}

impl ControlRequest {
    /// Returns the trimmed command line sent by the peer.
    #[inline]
    #[must_use]
    pub fn command(&self) -> &str {
        &self.command
    }

    /// Consumes this request and returns the trimmed command string.
    #[must_use]
    pub fn into_command(self) -> String {
        self.command
    }

    /// Returns `true` when this request still holds an unsent one-shot reply slot.
    #[must_use]
    pub fn can_reply(&self) -> bool {
        self.reply
            .as_ref()
            .is_some_and(|slot| lock_recover(slot).is_some())
    }

    /// Writes a bounded reply back to the requesting peer and closes the reply half cleanly.
    ///
    /// Returns `true` if the reply was dispatched (written immediately or queued for non-blocking
    /// completion on the event loop), or `false` if this request has no active reply channel, was
    /// already answered, or writing failed.
    pub fn reply(&self, body: impl AsRef<[u8]>) -> bool {
        let Some(ref slot) = self.reply else {
            return false;
        };
        let pending = lock_recover(slot).take();
        let Some(mut pending) = pending else {
            return false;
        };
        pending.send(body.as_ref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_request_is_clone_send_sync_and_derefs_to_str() {
        fn assert_traits<T: Clone + Send + Sync + AsRef<str> + Deref<Target = str>>() {}
        assert_traits::<ControlRequest>();

        let req = ControlRequest {
            id: 42,
            command: "toggle-osd".to_owned(),
            reply: None,
        };
        assert_eq!(req.command(), "toggle-osd");
        assert_eq!(req.as_ref(), "toggle-osd");
        assert_eq!(&*req, "toggle-osd");
        assert!(req.starts_with("toggle"));
        assert_eq!(req.to_string(), "toggle-osd");
        assert!(!req.can_reply());
        assert!(!req.reply("ignored"));
    }
}

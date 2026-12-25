//! Control-socket path resolution, `SO_PEERCRED` same-user verification, bounded line
//! accumulation, and non-blocking stream draining.

#![deny(clippy::indexing_slicing)]

use std::io::{ErrorKind, Read};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rustix::net::sockopt::socket_peercred;
use rustix::process::geteuid;

/// Maximum bytes accepted from a single control client connection.
pub const MAX_CONTROL_CMD_BYTES: usize = 4096;
/// Maximum bytes transmitted in a single control reply.
pub const MAX_CONTROL_REPLY_BYTES: usize = 64 * 1024;
/// Maximum concurrent pending control client connections.
pub const MAX_PENDING_CONTROL_CLIENTS: usize = 16;
/// Maximum concurrent slow-client non-blocking reply writers.
pub const MAX_REPLY_WRITERS: usize = 16;
/// Default expiration deadline for idle pending clients and slow reply writers.
pub const CONTROL_CLIENT_DEADLINE: Duration = Duration::from_secs(2);

/// Resolves a socket name (e.g. `"my-launcher"`) into `$XDG_RUNTIME_DIR/my-launcher.sock`,
/// falling back to the user-private `/run/user/<euid>/` (never to a world-writable directory),
/// and preserving explicit absolute/relative paths containing `/`.
#[must_use]
pub fn resolve_socket_path(name_or_path: &Path) -> PathBuf {
    if name_or_path.components().count() > 1 || name_or_path.is_absolute() {
        return name_or_path.to_path_buf();
    }
    let runtime_dir = match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(dir) if Path::new(&dir).is_absolute() => PathBuf::from(dir),
        _ => PathBuf::from(format!("/run/user/{}", geteuid().as_raw())),
    };
    let mut name = name_or_path.as_os_str().to_os_string();
    if name_or_path.extension().is_none() {
        name.push(".sock");
    }
    runtime_dir.join(name)
}

/// Returns `true` when the connected peer runs as the same (effective) user as this process.
pub(crate) fn peer_is_same_user(stream: &UnixStream) -> bool {
    match socket_peercred(stream) {
        Ok(cred) => cred.uid == geteuid(),
        Err(_) => false,
    }
}

/// Accumulates partial raw bytes from a non-blocking control client up to
/// [`MAX_CONTROL_CMD_BYTES`] and emits trimmed, non-empty lines cleanly.
#[derive(Debug, Default)]
pub(crate) struct LineAccumulator {
    buf: Vec<u8>,
    total_bytes: usize,
}

impl LineAccumulator {
    /// Returns `true` when this connection has reached the per-connection byte cap.
    #[inline]
    #[must_use]
    pub(crate) fn is_full(&self) -> bool {
        self.total_bytes >= MAX_CONTROL_CMD_BYTES
    }

    /// Returns `true` when incomplete bytes for a line without a terminating `\n` remain buffered.
    #[cfg(test)]
    #[inline]
    #[must_use]
    pub(crate) fn has_partial_bytes(&self) -> bool {
        !self.buf.is_empty()
    }

    /// Feeds raw bytes into the accumulator, pushing any complete newline-terminated commands to `out`.
    pub(crate) fn feed(&mut self, bytes: &[u8], out: &mut Vec<String>) {
        let remaining = MAX_CONTROL_CMD_BYTES.saturating_sub(self.total_bytes);
        let take = bytes.len().min(remaining);
        let Some(capped) = bytes.get(..take) else {
            return;
        };
        self.total_bytes = self.total_bytes.saturating_add(capped.len());

        let mut start = 0usize;
        for (idx, &b) in capped.iter().enumerate() {
            if b == b'\n' {
                if let Some(seg) = capped.get(start..idx) {
                    if self.buf.is_empty() {
                        push_trimmed_line(seg, out);
                    } else {
                        self.buf.extend_from_slice(seg);
                        push_trimmed_line(&self.buf, out);
                        self.buf.clear();
                    }
                }
                start = idx.saturating_add(1);
            }
        }
        if let Some(tail) = capped.get(start..)
            && !tail.is_empty()
        {
            self.buf.extend_from_slice(tail);
        }
    }

    /// Flushes any trailing buffered line on EOF or buffer limit without requiring a trailing `\n`.
    pub(crate) fn finish(&mut self, out: &mut Vec<String>) {
        if !self.buf.is_empty() {
            push_trimmed_line(&self.buf, out);
            self.buf.clear();
        }
    }
}

fn push_trimmed_line(raw: &[u8], out: &mut Vec<String>) {
    let text = String::from_utf8_lossy(raw);
    let trimmed = text.trim();
    if !trimmed.is_empty() {
        out.push(trimmed.to_owned());
    }
}

/// Outcome of draining a non-blocking control client stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReadStatus {
    Done,
    Pending,
    Error,
}

/// Reads from a non-blocking `UnixStream` until `WouldBlock`, `EOF`, or [`MAX_CONTROL_CMD_BYTES`].
///
/// Any complete `\n`-terminated lines are pushed into `out` immediately even while the connection
/// remains open waiting for further lines or `EOF`.
pub(crate) fn read_nonblocking(
    mut stream: &UnixStream,
    acc: &mut LineAccumulator,
    out: &mut Vec<String>,
) -> ReadStatus {
    let mut chunk = [0u8; 512];
    loop {
        if acc.is_full() {
            acc.finish(out);
            return ReadStatus::Done;
        }
        match stream.read(&mut chunk) {
            Ok(0) => {
                acc.finish(out);
                return ReadStatus::Done;
            }
            Ok(n) => {
                if let Some(slice) = chunk.get(..n) {
                    acc.feed(slice, out);
                }
                if acc.is_full() {
                    acc.finish(out);
                    return ReadStatus::Done;
                }
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == ErrorKind::WouldBlock => return ReadStatus::Pending,
            Err(_) => return ReadStatus::Error,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_accumulator_handles_split_multiple_blank_utf8_and_max_bytes() {
        let mut acc = LineAccumulator::default();
        let mut out = Vec::new();

        acc.feed(b"tog", &mut out);
        assert!(out.is_empty());
        assert!(acc.has_partial_bytes());

        acc.feed(b"gle\n   \n\r\n  be\r\ne\xE6\x97\xA5 \n", &mut out);
        acc.feed(&[0xE6, 0x97], &mut out);
        acc.feed(&[0xA5, b'\n'], &mut out);
        acc.feed(&[0xFF, b'x', b'\n'], &mut out);

        assert_eq!(
            out,
            vec![
                "toggle".to_owned(),
                "be".to_owned(),
                "e日".to_owned(),
                "日".to_owned(),
                "\u{FFFD}x".to_owned(),
            ]
        );
        assert!(!acc.has_partial_bytes());

        let mut big = LineAccumulator::default();
        let mut big_out = Vec::new();
        let payload = vec![b'a'; MAX_CONTROL_CMD_BYTES + 256];
        big.feed(&payload, &mut big_out);
        assert!(big.is_full());
        big.finish(&mut big_out);
        assert_eq!(big_out.len(), 1);
        assert_eq!(big_out[0].len(), MAX_CONTROL_CMD_BYTES);
    }
}

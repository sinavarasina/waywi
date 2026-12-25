//! Synchronous CLI client helpers for sending commands to a running WayWi control socket.

use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use waywi_core::error::{Error as WaywiError, Result};

use crate::protocol::{MAX_CONTROL_CMD_BYTES, MAX_CONTROL_REPLY_BYTES, resolve_socket_path};
use crate::request::shutdown_write_logged;

/// Sends a single bounded command line to an already-running WayWi control socket.
///
/// Secondary CLI invocations (e.g. `my-app --toggle`) can call this and exit immediately without
/// opening a second Wayland connection.
///
/// # Blocking
///
/// Performs synchronous Unix domain socket connect and write I/O (bounded by a 1-second write
/// timeout).
pub fn send_command(socket_name_or_path: impl AsRef<Path>, command: &str) -> Result<()> {
    if command.len() > MAX_CONTROL_CMD_BYTES {
        return Err(WaywiError::ipc(
            "control command exceeds 4096 byte limit".to_owned(),
        ));
    }
    let path = resolve_socket_path(socket_name_or_path.as_ref());
    let mut stream = UnixStream::connect(&path)
        .map_err(|e| WaywiError::ipc(format!("failed to connect {}: {e}", path.display())))?;
    stream.set_write_timeout(Some(Duration::from_secs(1)))?;
    stream.write_all(command.trim_end_matches('\n').as_bytes())?;
    stream.write_all(b"\n")?;
    stream.flush()?;
    Ok(())
}

/// Sends a single bounded command line to an active WayWi control socket and waits up to `timeout`
/// for the server response (one request and one bounded response per connection).
///
/// # Blocking
///
/// Performs synchronous Unix domain socket connect, write, and bounded read I/O up to `timeout`.
pub fn send_command_with_reply(
    socket_name_or_path: impl AsRef<Path>,
    command: &str,
    timeout: Duration,
) -> Result<String> {
    if command.len() > MAX_CONTROL_CMD_BYTES {
        return Err(WaywiError::ipc(
            "control command exceeds 4096 byte limit".to_owned(),
        ));
    }
    let path = resolve_socket_path(socket_name_or_path.as_ref());
    let mut stream = UnixStream::connect(&path)
        .map_err(|e| WaywiError::ipc(format!("failed to connect {}: {e}", path.display())))?;
    stream.set_write_timeout(Some(timeout))?;
    stream.set_read_timeout(Some(timeout))?;
    stream.write_all(command.trim_end_matches('\n').as_bytes())?;
    stream.write_all(b"\n")?;
    stream.flush()?;
    shutdown_write_logged(&stream);

    let mut reply_buf = Vec::new();
    let mut chunk = [0u8; 512];
    loop {
        if reply_buf.len() >= MAX_CONTROL_REPLY_BYTES {
            break;
        }
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                let take = n.min(MAX_CONTROL_REPLY_BYTES - reply_buf.len());
                reply_buf.extend_from_slice(&chunk[..take]);
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::TimedOut => {
                return Err(WaywiError::timeout(format!(
                    "timed out waiting for control reply from {}",
                    path.display()
                )));
            }
            Err(e) => {
                return Err(WaywiError::ipc(format!(
                    "failed reading control reply from {}: {e}",
                    path.display()
                )));
            }
        }
    }
    Ok(String::from_utf8_lossy(&reply_buf).into_owned())
}

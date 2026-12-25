//! External control IPC: POSIX signal types and single-instance local Unix control sockets
//! with `SO_PEERCRED` peer-UID authentication and non-blocking `calloop` dispatch.

pub mod client;
pub mod protocol;
pub mod request;
pub mod server;

pub use self::client::{send_command, send_command_with_reply};
pub use self::protocol::{
    CONTROL_CLIENT_DEADLINE, MAX_CONTROL_CMD_BYTES, MAX_CONTROL_REPLY_BYTES,
    MAX_PENDING_CONTROL_CLIENTS, MAX_REPLY_WRITERS, resolve_socket_path,
};
pub use self::request::ControlRequest;
pub use self::server::ControlSocketRegistration;

/// Supported POSIX signals for lightweight external compositor-keybind triggers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Signal {
    Usr1,
    Usr2,
}

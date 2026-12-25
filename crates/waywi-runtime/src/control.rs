//! External control IPC domain: POSIX signals and single-instance local Unix sockets.

pub mod types;

pub use types::Control;
pub(crate) use waywi_control::ControlSocketRegistration;
pub use waywi_control::{
    ControlRequest, Signal, resolve_socket_path, send_command, send_command_with_reply,
};

//! Wayland `ext-idle-notify-v1` user-idle event types.

use std::time::Duration;

/// Wayland seat user-idle notification event (`ext-idle-notify-v1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IdleEvent {
    /// The seat has been inactive for at least the configured timeout duration.
    Idled(Duration),
    /// User activity resumed after an idle period.
    Resumed(Duration),
}

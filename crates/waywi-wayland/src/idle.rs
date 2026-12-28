//! Wayland `ext-idle-notify-v1` user-idle event types.

use std::time::Duration;

/// Wayland user-idle notification event (`ext-idle-notify-v1`).
///
/// On multi-seat sessions, idle watches are aggregated across all active seats: [`Self::Idled`]
/// is emitted only once every active seat is idle, and [`Self::Resumed`] is emitted immediately
/// when any seat reports activity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IdleEvent {
    /// All active seats have been inactive for at least the configured timeout duration.
    Idled(Duration),
    /// User activity resumed on at least one seat after an idle period.
    Resumed(Duration),
}

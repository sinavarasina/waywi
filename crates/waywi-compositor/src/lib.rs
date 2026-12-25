//! Compositor-specific IPC integrations (Hyprland, Sway/i3) and the unified neutral
//! [`CompositorWorkspace`] / [`CompositorEvent`] / `CompositorClient` adapter.

pub mod adapter;
#[cfg(feature = "hyprland-ipc")]
pub mod hyprland;
#[cfg(any(feature = "hyprland-ipc", feature = "sway-ipc"))]
pub(crate) mod stream_worker;
#[cfg(feature = "sway-ipc")]
pub mod sway;

#[cfg(any(feature = "hyprland-ipc", feature = "sway-ipc"))]
pub use self::adapter::CompositorClient;
pub use self::adapter::{CompositorEvent, CompositorWorkspace, WorkspaceTarget};

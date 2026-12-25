//! Neutral compositor IPC facade and compositor-specific backends (`hyprland`, `sway`).

#[cfg(any(feature = "hyprland-ipc", feature = "sway-ipc"))]
pub mod adapter {
    pub use waywi_compositor::adapter::{
        CompositorClient, CompositorEvent, CompositorWorkspace, WorkspaceTarget,
    };

    /// Neutral compositor event subscription helper (`Compositor::subscribe(...)`).
    #[derive(Debug, Clone, Copy, Default)]
    pub struct Compositor;

    impl Compositor {
        /// Subscribes to neutral workspace, monitor, window, keyboard-layout, and connection events
        /// from whichever compositor IPC backend (Hyprland or Sway) is active.
        pub fn subscribe<M: 'static>(
            map: impl Fn(CompositorEvent) -> M + 'static,
        ) -> crate::subscription::Subscription<M> {
            crate::subscription::Subscription {
                spec: crate::subscription::SubscriptionSpec::CompositorEvent {
                    map: crate::arena::FrameSharedFn::new(map),
                },
            }
        }
    }
}

#[cfg(feature = "hyprland-ipc")]
pub mod hyprland {
    pub(crate) use waywi_compositor::hyprland::HyprlandListenerHandle;
    pub use waywi_compositor::hyprland::{
        ClientInfo, CursorPos, HyprlandClient, HyprlandDevices, HyprlandEvent, HyprlandKeyboard,
        HyprlandLayout, HyprlandMouse, HyprlandOption, HyprlandOptionValue, HyprlandSockets,
        HyprlandVersion, HyprlandWorkspaceRef, KeyboardLayoutSwitch, MonitorInfo, WorkspaceId,
        WorkspaceInfo, WorkspaceRuleInfo, WorkspaceType, apply_workspace_event, client, dispatch,
        events, models, stream, types,
    };

    /// Hyprland IPC subscription helper (`Hyprland::subscribe(...)`).
    #[derive(Debug, Clone, Copy, Default)]
    pub struct Hyprland;

    impl Hyprland {
        /// Subscribes to real-time Hyprland `.socket2.sock` compositor events.
        pub fn subscribe<M: 'static>(
            map: impl Fn(HyprlandEvent) -> M + 'static,
        ) -> crate::subscription::Subscription<M> {
            crate::subscription::Subscription {
                spec: crate::subscription::SubscriptionSpec::HyprlandEvent {
                    map: crate::arena::FrameSharedFn::new(map),
                },
            }
        }
    }
}

#[cfg(feature = "sway-ipc")]
pub mod sway {
    pub(crate) use waywi_compositor::sway::SwayListenerHandle;
    pub use waywi_compositor::sway::{
        SwayClient, SwayEvent, SwayOutput, SwayVersion, SwayWorkspace, client, stream, types,
    };

    /// Sway / i3 IPC subscription helper (`Sway::subscribe(...)`).
    #[derive(Debug, Clone, Copy, Default)]
    pub struct Sway;

    impl Sway {
        /// Subscribes to real-time Sway/i3 IPC compositor events.
        pub fn subscribe<M: 'static>(
            map: impl Fn(SwayEvent) -> M + 'static,
        ) -> crate::subscription::Subscription<M> {
            crate::subscription::Subscription {
                spec: crate::subscription::SubscriptionSpec::SwayEvent {
                    map: crate::arena::FrameSharedFn::new(map),
                },
            }
        }
    }
}

#[cfg(any(feature = "hyprland-ipc", feature = "sway-ipc"))]
pub use adapter::{
    Compositor, CompositorClient, CompositorEvent, CompositorWorkspace, WorkspaceTarget,
};

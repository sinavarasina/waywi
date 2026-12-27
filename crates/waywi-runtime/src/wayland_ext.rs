//! Cross-compositor Wayland desktop extension types and subscription factories.

#[cfg(any(
    feature = "session-lock",
    feature = "foreign-toplevel",
    feature = "ext-workspace",
    feature = "output-power",
    feature = "input-method"
))]
use crate::arena::FrameSharedFn;
#[cfg(any(
    feature = "session-lock",
    feature = "foreign-toplevel",
    feature = "ext-workspace",
    feature = "output-power",
    feature = "input-method"
))]
use crate::subscription::{Subscription, SubscriptionSpec};

#[cfg(feature = "session-lock")]
pub use waywi_wayland::ext::SessionLockEvent;
#[cfg(feature = "ext-workspace")]
pub use waywi_wayland::ext::{
    ExtWorkspaceCapabilities, ExtWorkspaceGroupId, ExtWorkspaceGroupInfo, ExtWorkspaceId,
    ExtWorkspaceInfo, ExtWorkspaceSnapshot, ExtWorkspaceState,
};
#[cfg(feature = "foreign-toplevel")]
pub use waywi_wayland::ext::{
    ForeignToplevelId, ForeignToplevelInfo, ForeignToplevelSnapshot, ForeignToplevelState,
};
#[cfg(feature = "gamma-control")]
pub use waywi_wayland::ext::{GammaRamp, kelvin_to_rgb_multipliers};
#[cfg(feature = "input-method")]
pub use waywi_wayland::ext::{
    InputMethodEvent, InputMethodState, InputMethodTextChangeCause, InputMethodUpdate,
};
#[cfg(feature = "output-power")]
pub use waywi_wayland::ext::{OutputPowerEvent, OutputPowerMode};
#[cfg(feature = "screencopy")]
pub use waywi_wayland::ext::{ScreencopyFrame, ScreencopyTarget};

/// Subscription factory for `ext_session_lock_v1` lock lifecycle events.
#[cfg(feature = "session-lock")]
#[derive(Debug, Clone, Copy, Default)]
pub struct SessionLock;

#[cfg(feature = "session-lock")]
impl SessionLock {
    /// Subscribes to [`SessionLockEvent`] notifications (`Locked` / `Finished`).
    pub fn subscribe<M: 'static>(map: impl Fn(SessionLockEvent) -> M + 'static) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::SessionLock {
                map: FrameSharedFn::new(map),
            },
        }
    }
}

/// Subscription factory for cross-compositor foreign toplevel window tracking.
#[cfg(feature = "foreign-toplevel")]
#[derive(Debug, Clone, Copy, Default)]
pub struct ForeignToplevel;

#[cfg(feature = "foreign-toplevel")]
impl ForeignToplevel {
    /// Subscribes to atomic [`ForeignToplevelSnapshot`] updates whenever windows open, change
    /// title/app_id/state, or close.
    pub fn subscribe<M: 'static>(
        map: impl Fn(ForeignToplevelSnapshot) -> M + 'static,
    ) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::ForeignToplevel {
                map: FrameSharedFn::new(map),
            },
        }
    }
}

/// Subscription factory for the cross-compositor `ext_workspace_v1` protocol.
#[cfg(feature = "ext-workspace")]
#[derive(Debug, Clone, Copy, Default)]
pub struct ExtWorkspace;

#[cfg(feature = "ext-workspace")]
impl ExtWorkspace {
    /// Subscribes to atomic [`ExtWorkspaceSnapshot`] updates emitted on `done`.
    pub fn subscribe<M: 'static>(
        map: impl Fn(ExtWorkspaceSnapshot) -> M + 'static,
    ) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::ExtWorkspace {
                map: FrameSharedFn::new(map),
            },
        }
    }
}

/// Subscription factory for `zwlr_output_power_management_v1` display DPMS state changes.
#[cfg(feature = "output-power")]
#[derive(Debug, Clone, Copy, Default)]
pub struct OutputPower;

#[cfg(feature = "output-power")]
impl OutputPower {
    /// Subscribes to per-output [`OutputPowerEvent`] notifications (`ModeChanged` / `Failed`).
    pub fn subscribe<M: 'static>(map: impl Fn(OutputPowerEvent) -> M + 'static) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::OutputPower {
                map: FrameSharedFn::new(map),
            },
        }
    }
}

/// Subscription factory for Wayland `zwp_input_method_v2` on-screen keyboard / IME providers.
#[cfg(feature = "input-method")]
#[derive(Debug, Clone, Copy, Default)]
pub struct InputMethod;

#[cfg(feature = "input-method")]
impl InputMethod {
    /// Subscribes to `zwp_input_method_v2` activation, text-context, and availability events.
    pub fn subscribe<M: 'static>(map: impl Fn(InputMethodEvent) -> M + 'static) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::InputMethod {
                map: FrameSharedFn::new(map),
            },
        }
    }
}

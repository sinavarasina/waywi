//! VSync animation subscription factory synchronized with Wayland `wl_surface.frame`.

use std::time::Instant;

use crate::arena::FrameSharedFn;
use crate::subscription::{IntoSubscriptionKey, Subscription, SubscriptionSpec};

/// VSync animation subscription factory synchronized with Wayland `wl_surface.frame`.
#[derive(Debug, Clone, Copy, Default)]
pub struct Animation;

impl Animation {
    /// Subscribes to monitor-synchronized VSync frame ticks (`Instant`) while included in
    /// `Application::subscriptions(state)`.
    ///
    /// Remove this subscription from `subscriptions(state)` once your animation settles to return
    /// immediately to 0% idle CPU/GPU usage and 0 wakeups.
    pub fn frames<M: 'static>(
        key: impl IntoSubscriptionKey,
        map: impl Fn(Instant) -> M + 'static,
    ) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::AnimationFrame {
                key: key.into_subscription_key(),
                map: FrameSharedFn::new(map),
            },
        }
    }
}

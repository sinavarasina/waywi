//! Wayland seat XKB keyboard layout subscription builder.

use crate::arena::FrameSharedFn;
use crate::subscription::{Subscription, SubscriptionSpec};

pub use waywi_ui::input::keyboard_layout::{KeyboardLayoutInfo, short_label_from_name};

/// Subscription builder for Wayland seat XKB keyboard layout state changes.
#[derive(Debug, Clone, Copy, Default)]
pub struct KeyboardLayout;

impl KeyboardLayout {
    /// Subscribes to XKB keymap layout names and active group index updates on the Wayland seat.
    pub fn subscribe<M: 'static, F>(map: F) -> Subscription<M>
    where
        F: Fn(KeyboardLayoutInfo) -> M + 'static,
    {
        Subscription {
            spec: SubscriptionSpec::KeyboardLayout {
                map: FrameSharedFn::new(map),
            },
        }
    }
}

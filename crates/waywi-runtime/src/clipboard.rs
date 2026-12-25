//! Wayland clipboard and primary-selection types, privacy classification, and subscription builder.

use crate::arena::FrameSharedFn;
use crate::subscription::{IntoSubscriptionKey, Subscription, SubscriptionSpec};

pub use waywi_wayland::clipboard::{
    ClipboardEvent, ClipboardPrivacyHint, ClipboardSelection, ClipboardSensitivePolicy,
    ClipboardSnapshot, ClipboardWatchOptions, MIME_AUTO_GENERATED_TYPE,
    MIME_CAN_INCLUDE_IN_HISTORY, MIME_CONCEALED_TYPE, MIME_EXCLUDE_FROM_MONITOR,
    MIME_KDE_PASSWORD_MANAGER_HINT, MIME_TRANSIENT_TYPE, classify_clipboard_privacy,
    is_metadata_mime, is_sensitive_clipboard_offer, select_preferred_mime,
    with_secret_privacy_hints,
};

/// Wayland clipboard and primary-selection subscription builder.
#[derive(Debug, Clone, Copy, Default)]
pub struct Clipboard;

impl Clipboard {
    /// Subscribes to both standard clipboard and primary-selection changes using the safe default
    /// [`ClipboardSensitivePolicy::MetadataOnly`] policy.
    pub fn subscribe<M: 'static>(map: impl Fn(ClipboardEvent) -> M + 'static) -> Subscription<M> {
        Self::subscribe_with(ClipboardWatchOptions::new(), map)
    }

    /// Subscribes only to changes for a specific [`ClipboardSelection`] buffer using the safe
    /// default [`ClipboardSensitivePolicy::MetadataOnly`] policy.
    pub fn subscribe_selection<M: 'static>(
        selection: ClipboardSelection,
        map: impl Fn(ClipboardEvent) -> M + 'static,
    ) -> Subscription<M> {
        Self::subscribe_with(ClipboardWatchOptions::new().selection(selection), map)
    }

    /// Subscribes to clipboard changes with explicit selection and privacy policy options.
    pub fn subscribe_with<M: 'static>(
        options: ClipboardWatchOptions,
        map: impl Fn(ClipboardEvent) -> M + 'static,
    ) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::Clipboard {
                key: (
                    "wayland:clipboard",
                    options.selection,
                    options.sensitive_policy,
                )
                    .into_subscription_key(),
                selection: options.selection,
                sensitive_policy: options.sensitive_policy,
                map: FrameSharedFn::new(map),
            },
        }
    }
}

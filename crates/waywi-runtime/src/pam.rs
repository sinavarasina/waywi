//! Neutral Linux-PAM authentication integration and [`Pam`] subscription builder.

use crate::arena::FrameSharedFn;
use crate::subscription::{Subscription, SubscriptionSpec};

pub use waywi_core::{SecretBytes, SecretString};
pub use waywi_pam::{
    PamAuthOptions, PamAuthOutcome, PamAuthWorker, PamClient, PamEvent, PamStatus,
    authenticate_blocking, is_pam_available, pam_service_exists, pam_service_exists_in,
    validate_service_name,
};

/// Declarative subscription builder for interactive multi-step Linux-PAM authentication.
#[derive(Debug, Clone, Copy, Default)]
pub struct Pam;

impl Pam {
    /// Starts an interactive PAM conversation for `options` on a lazy background thread and
    /// streams [`PamEvent`] prompts, messages, and completion outcomes.
    ///
    /// Answer [`PamEvent::Prompt`] messages via `EffectCtx::pam()?.submit_response(...)` or
    /// cancel with `EffectCtx::pam()?.cancel()`.
    pub fn authenticate<M: 'static>(
        options: PamAuthOptions,
        map: impl Fn(PamEvent) -> M + 'static,
    ) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::PamAuth(Box::new(crate::subscription::spec::PamAuthSpec {
                options,
                initial_response: None,
                map: FrameSharedFn::new(map),
            })),
        }
    }

    /// Starts an interactive PAM conversation with an upfront secret `initial_response`
    /// (password/PIN) queued for the first `echo = false` prompt, while still supporting any
    /// follow-up prompts (such as 2FA/OTP) via `EffectCtx::pam()?.submit_response(...)`.
    pub fn authenticate_with_response<M: 'static>(
        options: PamAuthOptions,
        initial_response: impl Into<SecretString>,
        map: impl Fn(PamEvent) -> M + 'static,
    ) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::PamAuth(Box::new(crate::subscription::spec::PamAuthSpec {
                options,
                initial_response: Some(initial_response.into()),
                map: FrameSharedFn::new(map),
            })),
        }
    }
}

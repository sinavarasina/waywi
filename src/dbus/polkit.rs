//! Polkit (`org.freedesktop.PolicyKit1`) authentication agent and full authority client.
//!
//! Modular layout:
//! - `types`: value types, bitflags, subjects, identities, and wire conversions.
//! - `authority`: `org.freedesktop.PolicyKit1.Authority` methods, properties, and `Changed` watcher.
//! - `helper`: interactive multi-step `polkit-agent-helper-1` PAM conversation runner.
//! - `agent`: `org.freedesktop.PolicyKit1.AuthenticationAgent` server and lifecycle worker.

mod agent;
mod authority;
mod helper;
mod types;

use std::collections::HashMap;

use crate::arena::FrameSharedFn;
use crate::error::{Result, WaywiError};
use crate::subscription::{Subscription, SubscriptionSpec};

use super::client::{
    DBUS_FAST_TIMEOUT, DBUS_PORTAL_INTERACTIVE_TIMEOUT, DbusActionLane, DbusClient, LaneActionSpec,
};
use super::types::{Dbus, DbusBus};

pub(crate) use agent::{PolkitAgentSharedState, PolkitAgentWorker};
pub(crate) use authority::spawn_polkit_authority_worker;
pub use types::{
    PolkitActionDescription, PolkitAgentEvent, PolkitAgentOptions, PolkitAgentReply,
    PolkitAuthRequest, PolkitAuthResult, PolkitAuthorityFeatures, PolkitAuthoritySnapshot,
    PolkitCheckFlags, PolkitIdentity, PolkitIdentityKind, PolkitImplicitAuthorization,
    PolkitSubject, PolkitTemporaryAuthorization,
};

impl Dbus {
    /// Registers an `org.freedesktop.PolicyKit1.AuthenticationAgent` on the system bus for the
    /// current session with default options and streams incoming authentication challenges.
    pub fn polkit_agent<M: 'static>(
        map: impl Fn(PolkitAgentEvent) -> M + 'static,
    ) -> Subscription<M> {
        Self::polkit_agent_with(PolkitAgentOptions::default(), map)
    }

    /// Registers an `org.freedesktop.PolicyKit1.AuthenticationAgent` on the system bus with
    /// explicit [`PolkitAgentOptions`] (such as `fallback: true`, custom locale, object path, or
    /// subject) and streams incoming authentication challenges.
    pub fn polkit_agent_with<M: 'static>(
        options: PolkitAgentOptions,
        map: impl Fn(PolkitAgentEvent) -> M + 'static,
    ) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusPolkitAgent(Box::new(
                crate::subscription::spec::DbusPolkitAgentSpec {
                    options,
                    map: FrameSharedFn::new(map),
                },
            )),
        }
    }

    /// Subscribes to `org.freedesktop.PolicyKit1.Authority` (`Changed` signal and backend
    /// metadata / temporary authorization snapshots for the current session).
    pub fn polkit_authority<M: 'static>(
        map: impl Fn(PolkitAuthoritySnapshot) -> M + 'static,
    ) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusPolkitAuthority {
                map: FrameSharedFn::new(map),
            },
        }
    }
}

/// Zero-cost domain handle for Polkit agent interaction and full
/// `org.freedesktop.PolicyKit1.Authority` operations.
#[derive(Clone, Copy)]
pub struct PolkitClient<'a>(pub(super) &'a DbusClient);

impl PolkitClient<'_> {
    // ---- AuthenticationAgent interactive replies ----

    /// Responds to a pending [`PolkitAuthRequest`] identified by `cookie`.
    pub fn reply(&self, cookie: &str, reply: PolkitAgentReply) -> Result<()> {
        self.0.polkit_agent_state.reply(cookie, reply)
    }

    /// Starts an interactive `polkit-agent-helper-1` PAM conversation for `user` on `cookie`.
    /// Deliver answers to subsequent [`PolkitAgentEvent::HelperPrompt`] events via
    /// [`Self::submit_response`].
    pub fn start_session(&self, cookie: &str, user: impl Into<String>) -> Result<()> {
        self.reply(cookie, PolkitAgentReply::StartSession { user: user.into() })
    }

    /// Starts `polkit-agent-helper-1` for `user` on `cookie` with an upfront `response`
    /// (password/PIN). Any additional PAM prompts (e.g. OTP/2FA) can be answered via
    /// [`Self::submit_response`].
    pub fn authenticate(
        &self,
        cookie: &str,
        user: impl Into<String>,
        response: impl Into<String>,
    ) -> Result<()> {
        self.reply(
            cookie,
            PolkitAgentReply::Authenticate {
                user: user.into(),
                response: response.into(),
            },
        )
    }

    /// Sends a user response (password/OTP/PIN) to an active `polkit-agent-helper-1` PAM prompt
    /// for `cookie`.
    pub fn submit_response(&self, cookie: &str, response: impl Into<String>) -> Result<()> {
        self.0
            .polkit_agent_state
            .submit_response(cookie, response.into())
    }

    /// Cancels an active or pending Polkit authentication challenge identified by `cookie`,
    /// terminating any running `polkit-agent-helper-1` immediately and returning
    /// `org.freedesktop.PolicyKit1.Error.Cancelled` to `polkitd`.
    pub fn cancel(&self, cookie: &str) -> Result<()> {
        self.0.polkit_agent_state.cancel(cookie)
    }

    // ---- Authority snapshots & queries ----

    /// Returns the latest cached [`PolkitAuthoritySnapshot`] if [`Dbus::polkit_authority`] is
    /// active and snapshot caching is enabled.
    #[must_use]
    pub fn cached_authority(&self) -> Option<PolkitAuthoritySnapshot> {
        self.0
            .cache
            .polkit_authority
            .read()
            .ok()
            .and_then(|g| g.clone())
    }

    /// Fetches `BackendName`, `BackendVersion`, `BackendFeatures`, and active temporary
    /// authorizations for the current session/process.
    pub fn authority_snapshot_blocking(&self) -> Result<PolkitAuthoritySnapshot> {
        let conn = self.0.async_connection(DbusBus::System)?;
        self.0
            .block_on_with_timeout(DBUS_FAST_TIMEOUT, "Polkit.AuthoritySnapshot", async move {
                authority::read_authority_snapshot(&conn, None).await
            })
    }

    /// Lists all registered Polkit actions localized for `locale` (empty string uses default
    /// English descriptions) via `org.freedesktop.PolicyKit1.Authority.EnumerateActions`.
    pub fn enumerate_actions_blocking(&self, locale: &str) -> Result<Vec<PolkitActionDescription>> {
        let conn = self.0.async_connection(DbusBus::System)?;
        let locale_owned = locale.to_owned();
        self.0
            .block_on_with_timeout(DBUS_FAST_TIMEOUT, "Polkit.EnumerateActions", async move {
                authority::enumerate_actions(&conn, &locale_owned).await
            })
    }

    /// Checks whether the current process is authorized for `action_id` via
    /// `org.freedesktop.PolicyKit1.Authority.CheckAuthorization`.
    ///
    /// # Blocking
    /// When `allow_user_interaction` is `true`, this call may wait up to 120s for a Polkit
    /// authentication dialog. Do not call it on the UI thread or inside the shared single-threaded
    /// [`EffectCtx::spawn_blocking`](crate::effect::EffectCtx::spawn_blocking) worker (which would
    /// stall unrelated background tasks); spawn a dedicated thread for interactive checks.
    pub fn check_authorization_blocking(
        &self,
        action_id: &str,
        allow_user_interaction: bool,
    ) -> Result<PolkitAuthResult> {
        let flags = if allow_user_interaction {
            PolkitCheckFlags::ALLOW_USER_INTERACTION
        } else {
            PolkitCheckFlags::empty()
        };
        let subject = PolkitSubject::current_process();
        self.check_authorization_with_blocking(&subject, action_id, &HashMap::new(), flags, "")
    }

    /// Full `org.freedesktop.PolicyKit1.Authority.CheckAuthorization` call accepting an explicit
    /// [`PolkitSubject`], policy `details`, [`PolkitCheckFlags`], and optional `cancellation_id`.
    ///
    /// # Blocking
    /// When `flags` includes [`PolkitCheckFlags::ALLOW_USER_INTERACTION`], this call may wait up
    /// to 120s for a user authentication dialog. Avoid calling it on the UI thread or inside the
    /// shared single-threaded [`EffectCtx::spawn_blocking`](crate::effect::EffectCtx::spawn_blocking)
    /// worker; use a dedicated thread for interactive authorization checks.
    pub fn check_authorization_with_blocking(
        &self,
        subject: &PolkitSubject,
        action_id: &str,
        details: &HashMap<String, String>,
        flags: PolkitCheckFlags,
        cancellation_id: &str,
    ) -> Result<PolkitAuthResult> {
        if action_id.trim().is_empty() {
            return Err(WaywiError::DbusError(
                "Polkit action_id cannot be empty".into(),
            ));
        }
        let conn = self.0.async_connection(DbusBus::System)?;
        let subject_owned = subject.clone();
        let action_owned = action_id.to_owned();
        let details_owned = details.clone();
        let cancel_owned = cancellation_id.to_owned();
        let timeout = if flags.contains(PolkitCheckFlags::ALLOW_USER_INTERACTION) {
            DBUS_PORTAL_INTERACTIVE_TIMEOUT
        } else {
            DBUS_FAST_TIMEOUT
        };
        self.0
            .block_on_with_timeout(timeout, "Polkit.CheckAuthorization", async move {
                authority::check_authorization(
                    &conn,
                    &subject_owned,
                    &action_owned,
                    &details_owned,
                    flags,
                    &cancel_owned,
                )
                .await
            })
    }

    /// Cancels an in-flight `CheckAuthorization` call identified by `cancellation_id`
    /// non-blockingly on `DbusActionLane::Desktop`.
    pub fn cancel_check_authorization(&self, cancellation_id: &str) -> Result<()> {
        if cancellation_id.trim().is_empty() {
            return Err(WaywiError::DbusError(
                "Polkit cancellation_id cannot be empty".into(),
            ));
        }
        let id = cancellation_id.to_owned();
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::Desktop,
                DbusBus::System,
                "Authority.CancelCheckAuthorization",
                id.clone(),
            ),
            move |conn| async move { authority::cancel_check_authorization(&conn, &id).await },
        )
    }

    /// Lists active temporary authorizations for `subject` via
    /// `org.freedesktop.PolicyKit1.Authority.EnumerateTemporaryAuthorizations`.
    pub fn enumerate_temporary_authorizations_blocking(
        &self,
        subject: &PolkitSubject,
    ) -> Result<Vec<PolkitTemporaryAuthorization>> {
        let conn = self.0.async_connection(DbusBus::System)?;
        let subject_owned = subject.clone();
        self.0.block_on_with_timeout(
            DBUS_FAST_TIMEOUT,
            "Polkit.EnumerateTemporaryAuthorizations",
            async move { authority::enumerate_temporary_authorizations(&conn, &subject_owned).await },
        )
    }

    /// Revokes all temporary authorizations for `subject` non-blockingly via
    /// `org.freedesktop.PolicyKit1.Authority.RevokeTemporaryAuthorizations`.
    pub fn revoke_temporary_authorizations(&self, subject: &PolkitSubject) -> Result<()> {
        let subject_owned = subject.clone();
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::Desktop,
                DbusBus::System,
                "Authority.RevokeTemporaryAuthorizations",
                format!("{subject_owned:?}"),
            ),
            move |conn| async move {
                authority::revoke_temporary_authorizations(&conn, &subject_owned).await
            },
        )
    }

    /// Revokes a single temporary authorization by `id` non-blockingly via
    /// `org.freedesktop.PolicyKit1.Authority.RevokeTemporaryAuthorizationById`.
    pub fn revoke_temporary_authorization_by_id(&self, id: &str) -> Result<()> {
        if id.trim().is_empty() {
            return Err(WaywiError::DbusError(
                "Polkit temporary authorization id cannot be empty".into(),
            ));
        }
        let id_owned = id.to_owned();
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::Desktop,
                DbusBus::System,
                "Authority.RevokeTemporaryAuthorizationById",
                id_owned.clone(),
            ),
            move |conn| async move {
                authority::revoke_temporary_authorization_by_id(&conn, &id_owned).await
            },
        )
    }
}

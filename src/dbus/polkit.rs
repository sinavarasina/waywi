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
use std::sync::atomic::{AtomicU64, Ordering};

use crate::arena::FrameSharedFn;
use crate::error::{Result, WaywiError};
use crate::subscription::{Subscription, SubscriptionSpec};

use super::client::{
    DBUS_FAST_TIMEOUT, DbusActionLane, DbusClient, LaneActionSpec, dbus_interactive_timeout,
};
use super::types::{Dbus, DbusBus};
use super::worker::DbusDropCallGuard;

static NEXT_POLKIT_CANCEL_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) fn resolve_polkit_cancellation_id(explicit: &str) -> String {
    let trimmed = explicit.trim();
    if !trimmed.is_empty() {
        return trimmed.to_owned();
    }
    let seq = NEXT_POLKIT_CANCEL_ID.fetch_add(1, Ordering::Relaxed);
    format!("waywi-polkit-{}-{seq}", std::process::id())
}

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

    /// Checks whether the current process is authorized for `action_id` asynchronously on
    /// [`DbusActionLane::System`] via `org.freedesktop.PolicyKit1.Authority.CheckAuthorization`.
    ///
    /// Subscribe to [`Dbus::action_results`] to receive
    /// [`DbusActionReply::PolkitAuth`](super::DbusActionReply::PolkitAuth) containing
    /// [`PolkitAuthResult`]. Interactive checks (`allow_user_interaction = true`) may remain
    /// open up to 120s and automatically call `CancelCheckAuthorization` if timed out or dropped.
    pub fn check_authorization(&self, action_id: &str, allow_user_interaction: bool) -> Result<()> {
        let flags = if allow_user_interaction {
            PolkitCheckFlags::ALLOW_USER_INTERACTION
        } else {
            PolkitCheckFlags::empty()
        };
        let subject = PolkitSubject::current_process();
        self.check_authorization_with(&subject, action_id, &HashMap::new(), flags, "")
    }

    /// Full `org.freedesktop.PolicyKit1.Authority.CheckAuthorization` call dispatched
    /// asynchronously on [`DbusActionLane::System`], accepting an explicit [`PolkitSubject`],
    /// policy `details`, [`PolkitCheckFlags`], and optional `cancellation_id`.
    ///
    /// Subscribe to [`Dbus::action_results`] to receive
    /// [`DbusActionReply::PolkitAuth`](super::DbusActionReply::PolkitAuth). When
    /// `cancellation_id` is empty, an internal cancellation ID is generated automatically so
    /// timeouts and shutdowns cancel any open Polkit prompt cleanly via
    /// `CancelCheckAuthorization`. Passing an explicit `cancellation_id` additionally allows
    /// cancelling the in-flight request via [`Self::cancel_check_authorization`] (which runs on
    /// [`DbusActionLane::Desktop`] and is never blocked by [`DbusActionLane::System`]).
    pub fn check_authorization_with(
        &self,
        subject: &PolkitSubject,
        action_id: &str,
        details: &HashMap<String, String>,
        flags: PolkitCheckFlags,
        cancellation_id: &str,
    ) -> Result<()> {
        if action_id.trim().is_empty() {
            return Err(WaywiError::DbusError(
                "Polkit action_id cannot be empty".into(),
            ));
        }
        let subject_owned = subject.clone();
        let action_owned = action_id.to_owned();
        let details_owned = details.clone();
        let cancel_owned = resolve_polkit_cancellation_id(cancellation_id);
        let timeout = dbus_interactive_timeout(
            flags.contains(PolkitCheckFlags::ALLOW_USER_INTERACTION),
            DBUS_FAST_TIMEOUT,
        );
        let target = action_owned.clone();
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::System,
                DbusBus::System,
                "Authority.CheckAuthorization",
                target,
            )
            .with_timeout(timeout),
            move |conn| async move {
                let mut cancel_guard = DbusDropCallGuard::arm_str_arg(
                    &conn,
                    types::POLKIT_DEST,
                    types::POLKIT_AUTHORITY_PATH.to_owned(),
                    types::POLKIT_AUTHORITY_IFACE,
                    "CancelCheckAuthorization",
                    cancel_owned.clone(),
                );
                let result = authority::check_authorization(
                    &conn,
                    &subject_owned,
                    &action_owned,
                    &details_owned,
                    flags,
                    &cancel_owned,
                )
                .await;
                cancel_guard.disarm();
                result
            },
        )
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
                DbusActionLane::System,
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
                DbusActionLane::System,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polkit_cancellation_id_preserves_explicit_and_generates_unique_defaults() {
        assert_eq!(
            resolve_polkit_cancellation_id("my-cancel-id"),
            "my-cancel-id"
        );
        assert_eq!(resolve_polkit_cancellation_id("  trimmed  "), "trimmed");
        let a = resolve_polkit_cancellation_id("");
        let b = resolve_polkit_cancellation_id("   ");
        assert!(a.starts_with("waywi-polkit-"));
        assert!(b.starts_with("waywi-polkit-"));
        assert_ne!(a, b);

        let err = agent::PolkitDbusError::Cancelled("cancelled".into());
        assert_eq!(
            zbus::DBusError::name(&err).as_str(),
            "org.freedesktop.PolicyKit1.Error.Cancelled"
        );
    }
}

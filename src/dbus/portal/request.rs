use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use futures_lite::StreamExt;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

use crate::error::{Result, WaywiError};

use super::{PORTAL_DEST, PORTAL_PATH, PORTAL_REQUEST_IFACE, PORTAL_SESSION_IFACE};

static NEXT_PORTAL_TOKEN: AtomicU64 = AtomicU64::new(1);

pub(super) fn next_portal_token(prefix: &str) -> String {
    let seq = NEXT_PORTAL_TOKEN.fetch_add(1, Ordering::Relaxed);
    format!("waywi_{prefix}_{}_{}", std::process::id(), seq)
}

pub(super) fn portal_request_path(conn: &zbus::Connection, token: &str) -> Result<String> {
    let unique = conn
        .unique_name()
        .ok_or_else(|| WaywiError::DbusError("session bus has no unique name".into()))?;
    let clean = unique.as_str().trim_start_matches(':').replace('.', "_");
    Ok(format!(
        "/org/freedesktop/portal/desktop/request/{clean}/{token}"
    ))
}

/// RAII cleanup guard for an active `org.freedesktop.portal.Request` or
/// `org.freedesktop.portal.Session` object.
///
/// When the owning future is dropped early (for example, on lane timeout or runtime shutdown),
/// `Drop` schedules a best-effort non-blocking `Close` call on `zbus`'s internal connection
/// executor without spawning a new thread or blocking the dropping thread.
pub(super) struct PortalObjectCloseGuard {
    conn: zbus::Connection,
    interface: &'static str,
    path: Option<String>,
}

impl PortalObjectCloseGuard {
    pub(super) fn arm(conn: &zbus::Connection, interface: &'static str, path: String) -> Self {
        Self {
            conn: conn.clone(),
            interface,
            path: Some(path),
        }
    }

    pub(super) fn update_path(&mut self, path: String) {
        if self.path.is_some() {
            self.path = Some(path);
        }
    }

    pub(super) fn disarm(&mut self) {
        self.path = None;
    }

    /// Explicitly awaits `Close` and disarms the guard (used on normal cancellation paths).
    pub(super) async fn close_now(mut self) {
        if let Some(path) = self.path.take() {
            let _ = self
                .conn
                .call_method(
                    Some(PORTAL_DEST),
                    path.as_str(),
                    Some(self.interface),
                    "Close",
                    &(),
                )
                .await;
        }
    }
}

impl Drop for PortalObjectCloseGuard {
    fn drop(&mut self) {
        let Some(path) = self.path.take() else {
            return;
        };
        let conn = self.conn.clone();
        let iface = self.interface;
        self.conn
            .executor()
            .spawn(
                async move {
                    let _ = conn
                        .call_method(Some(PORTAL_DEST), path.as_str(), Some(iface), "Close", &())
                        .await;
                },
                "waywi-portal-close",
            )
            .detach();
    }
}

pub(super) fn arm_session_guard(
    conn: &zbus::Connection,
    session_handle: &str,
) -> PortalObjectCloseGuard {
    PortalObjectCloseGuard::arm(conn, PORTAL_SESSION_IFACE, session_handle.to_owned())
}

/// Executes a standard XDG Desktop Portal `Request` method, pre-subscribing to
/// `org.freedesktop.portal.Request.Response` before invoking the method to eliminate races.
///
/// Arms a [`PortalObjectCloseGuard`] so dropping the future mid-flight (e.g. on timeout or
/// shutdown) schedules a best-effort non-blocking `org.freedesktop.portal.Request.Close`.
///
/// Returns `Ok(Some(results))` on `response == 0`, `Ok(None)` on user cancellation (`1`), or
/// `Err` on portal failure (`>= 2`).
pub(super) async fn call_portal_request<B, F>(
    conn: &zbus::Connection,
    interface: &str,
    method: &str,
    build_body: F,
) -> Result<Option<HashMap<String, OwnedValue>>>
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
    F: FnOnce(String) -> B,
{
    let token = next_portal_token("req");
    let expected_path = portal_request_path(conn, &token)?;
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(PORTAL_DEST)
        .and_then(|b| b.interface(PORTAL_REQUEST_IFACE))
        .and_then(|b| b.member("Response"))
        .and_then(|b| b.path(expected_path.as_str()))
        .map_err(|e| WaywiError::DbusError(e.to_string()))?
        .build();
    let mut stream = zbus::MessageStream::for_match_rule(rule, conn, Some(4))
        .await
        .map_err(|e| WaywiError::DbusError(e.to_string()))?;

    let mut req_guard = PortalObjectCloseGuard::arm(conn, PORTAL_REQUEST_IFACE, expected_path);
    let body = build_body(token);
    let reply = match conn
        .call_method(
            Some(PORTAL_DEST),
            PORTAL_PATH,
            Some(interface),
            method,
            &body,
        )
        .await
    {
        Ok(reply) => reply,
        Err(e) => {
            // The portal rejected the call before creating a Request object.
            req_guard.disarm();
            return Err(WaywiError::DbusError(format!(
                "portal {interface}.{method} failed: {e}"
            )));
        }
    };
    let actual_path: OwnedObjectPath = reply
        .body()
        .deserialize()
        .map_err(|e| WaywiError::DbusError(e.to_string()))?;
    req_guard.update_path(actual_path.to_string());

    let Some(Ok(msg)) = stream.next().await else {
        return Err(WaywiError::DbusError(format!(
            "portal {interface}.{method} response stream closed"
        )));
    };
    // Response received: portal has already closed the Request object.
    req_guard.disarm();

    let (code, results): (u32, HashMap<String, OwnedValue>) = msg
        .body()
        .deserialize()
        .map_err(|e| WaywiError::DbusError(e.to_string()))?;
    match code {
        0 => Ok(Some(results)),
        1 => Ok(None),
        other => Err(WaywiError::DbusError(format!(
            "portal {interface}.{method} failed with response code {other}"
        ))),
    }
}

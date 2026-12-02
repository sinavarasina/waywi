//! `org.freedesktop.PolicyKit1.Authority` client queries, mutations, and change watcher.

use std::collections::HashMap;

use crate::dbus::client::DbusSharedBus;
use crate::dbus::types::DbusBus;
use crate::dbus::worker::ServiceWatchWorker;
use crate::dbus::zvariant_helpers::{dict_str, dict_u32, get_all};
use crate::error::{Result, WaywiError};

use super::types::{
    POLKIT_AUTHORITY_IFACE, POLKIT_AUTHORITY_PATH, POLKIT_DEST, PolkitActionDescription,
    PolkitAuthResult, PolkitAuthorityFeatures, PolkitAuthoritySnapshot, PolkitCheckFlags,
    PolkitImplicitAuthorization, PolkitSubject, PolkitTemporaryAuthorization, RawSubject,
    resolve_default_subject,
};

type RawActionDescription = (
    String,
    String,
    String,
    String,
    String,
    String,
    u32,
    u32,
    u32,
    HashMap<String, String>,
);

type RawTemporaryAuthorization = (String, String, RawSubject, u64, u64);

pub(crate) async fn enumerate_actions(
    conn: &zbus::Connection,
    locale: &str,
) -> Result<Vec<PolkitActionDescription>> {
    let reply = conn
        .call_method(
            Some(POLKIT_DEST),
            POLKIT_AUTHORITY_PATH,
            Some(POLKIT_AUTHORITY_IFACE),
            "EnumerateActions",
            &(locale,),
        )
        .await
        .map_err(|e| WaywiError::DbusError(format!("Polkit EnumerateActions failed: {e}")))?;
    let raw: Vec<RawActionDescription> = reply
        .body()
        .deserialize()
        .map_err(|e| WaywiError::DbusError(e.to_string()))?;
    Ok(raw
        .into_iter()
        .map(
            |(
                action_id,
                description,
                message,
                vendor_name,
                vendor_url,
                icon_name,
                implicit_any,
                implicit_inactive,
                implicit_active,
                annotations,
            )| PolkitActionDescription {
                action_id,
                description,
                message,
                vendor_name,
                vendor_url,
                icon_name,
                implicit_any: PolkitImplicitAuthorization::from_wire(implicit_any),
                implicit_inactive: PolkitImplicitAuthorization::from_wire(implicit_inactive),
                implicit_active: PolkitImplicitAuthorization::from_wire(implicit_active),
                annotations,
            },
        )
        .collect())
}

pub(crate) async fn check_authorization(
    conn: &zbus::Connection,
    subject: &PolkitSubject,
    action_id: &str,
    details: &HashMap<String, String>,
    flags: PolkitCheckFlags,
    cancellation_id: &str,
) -> Result<PolkitAuthResult> {
    let wire_subject = subject.to_wire();
    let reply = conn
        .call_method(
            Some(POLKIT_DEST),
            POLKIT_AUTHORITY_PATH,
            Some(POLKIT_AUTHORITY_IFACE),
            "CheckAuthorization",
            &(
                wire_subject,
                action_id,
                details,
                flags.bits(),
                cancellation_id,
            ),
        )
        .await
        .map_err(|e| WaywiError::DbusError(format!("Polkit CheckAuthorization failed: {e}")))?;
    let (is_authorized, is_challenge, res_details): (bool, bool, HashMap<String, String>) = reply
        .body()
        .deserialize()
        .map_err(|e| WaywiError::DbusError(e.to_string()))?;
    Ok(PolkitAuthResult {
        is_authorized,
        is_challenge,
        details: res_details,
    })
}

pub(crate) async fn cancel_check_authorization(
    conn: &zbus::Connection,
    cancellation_id: &str,
) -> Result<()> {
    conn.call_method(
        Some(POLKIT_DEST),
        POLKIT_AUTHORITY_PATH,
        Some(POLKIT_AUTHORITY_IFACE),
        "CancelCheckAuthorization",
        &(cancellation_id,),
    )
    .await
    .map_err(|e| WaywiError::DbusError(format!("Polkit CancelCheckAuthorization failed: {e}")))?;
    Ok(())
}

pub(crate) async fn enumerate_temporary_authorizations(
    conn: &zbus::Connection,
    subject: &PolkitSubject,
) -> Result<Vec<PolkitTemporaryAuthorization>> {
    let wire_subject = subject.to_wire();
    let reply = conn
        .call_method(
            Some(POLKIT_DEST),
            POLKIT_AUTHORITY_PATH,
            Some(POLKIT_AUTHORITY_IFACE),
            "EnumerateTemporaryAuthorizations",
            &(wire_subject,),
        )
        .await
        .map_err(|e| {
            WaywiError::DbusError(format!(
                "Polkit EnumerateTemporaryAuthorizations failed: {e}"
            ))
        })?;
    let raw: Vec<RawTemporaryAuthorization> = reply
        .body()
        .deserialize()
        .map_err(|e| WaywiError::DbusError(e.to_string()))?;
    Ok(raw
        .into_iter()
        .map(
            |(id, action_id, subj, time_obtained, time_expires)| PolkitTemporaryAuthorization {
                id,
                action_id,
                subject: PolkitSubject::from_wire(subj),
                time_obtained,
                time_expires,
            },
        )
        .collect())
}

pub(crate) async fn revoke_temporary_authorizations(
    conn: &zbus::Connection,
    subject: &PolkitSubject,
) -> Result<()> {
    let wire_subject = subject.to_wire();
    conn.call_method(
        Some(POLKIT_DEST),
        POLKIT_AUTHORITY_PATH,
        Some(POLKIT_AUTHORITY_IFACE),
        "RevokeTemporaryAuthorizations",
        &(wire_subject,),
    )
    .await
    .map_err(|e| {
        WaywiError::DbusError(format!("Polkit RevokeTemporaryAuthorizations failed: {e}"))
    })?;
    Ok(())
}

pub(crate) async fn revoke_temporary_authorization_by_id(
    conn: &zbus::Connection,
    id: &str,
) -> Result<()> {
    conn.call_method(
        Some(POLKIT_DEST),
        POLKIT_AUTHORITY_PATH,
        Some(POLKIT_AUTHORITY_IFACE),
        "RevokeTemporaryAuthorizationById",
        &(id,),
    )
    .await
    .map_err(|e| {
        WaywiError::DbusError(format!(
            "Polkit RevokeTemporaryAuthorizationById failed: {e}"
        ))
    })?;
    Ok(())
}

pub(crate) async fn read_authority_snapshot(
    conn: &zbus::Connection,
    subject_override: Option<&PolkitSubject>,
) -> Result<PolkitAuthoritySnapshot> {
    let props = get_all(
        conn,
        POLKIT_DEST,
        POLKIT_AUTHORITY_PATH,
        POLKIT_AUTHORITY_IFACE,
    )
    .await?;
    let backend_name = dict_str(&props, "BackendName").unwrap_or_default();
    let backend_version = dict_str(&props, "BackendVersion").unwrap_or_default();
    let backend_features = PolkitAuthorityFeatures::from_bits_truncate(
        dict_u32(&props, "BackendFeatures").unwrap_or(0),
    );

    let temporary_authorizations =
        if backend_features.contains(PolkitAuthorityFeatures::TEMPORARY_AUTHORIZATION) {
            let resolved;
            let subj = match subject_override {
                Some(s) => s,
                None => {
                    resolved = resolve_default_subject(conn).await;
                    &resolved
                }
            };
            enumerate_temporary_authorizations(conn, subj)
                .await
                .unwrap_or_default()
        } else {
            Vec::new()
        };

    Ok(PolkitAuthoritySnapshot {
        backend_name,
        backend_version,
        backend_features,
        temporary_authorizations,
    })
}

pub(crate) fn spawn_polkit_authority_worker(
    sender: calloop::channel::Sender<PolkitAuthoritySnapshot>,
    shared: DbusSharedBus,
) -> ServiceWatchWorker {
    ServiceWatchWorker::spawn(
        DbusBus::System,
        "waywi-dbus-polkit-authority",
        Some(POLKIT_DEST),
        Some(POLKIT_AUTHORITY_PATH),
        sender,
        shared,
        |conn| async move { read_authority_snapshot(&conn, None).await.ok() },
    )
}

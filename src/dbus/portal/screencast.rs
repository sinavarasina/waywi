use std::collections::HashMap;
use std::os::fd::OwnedFd as StdOwnedFd;

use zbus::zvariant::{OwnedFd as ZbusOwnedFd, OwnedObjectPath, OwnedValue, Value};

use crate::error::{Result, WaywiError};

use super::super::client::{
    DBUS_FAST_TIMEOUT, DBUS_PORTAL_INTERACTIVE_TIMEOUT, DbusActionLane, LaneActionSpec,
    validate_object_path,
};
use super::super::types::DbusBus;
use super::super::zvariant_helpers::{dict_str, dict_u32, unwrap_value};
use super::request::{arm_session_guard, call_portal_request, next_portal_token};
use super::settings::value_as_u32;
use super::types::{
    PortalPersistMode, PortalReply, PortalRestoreToken, PortalScreenCastCapabilities,
    PortalScreenCastCursorMode, PortalScreenCastOptions, PortalScreenCastResult,
    PortalScreenCastSourceType, PortalScreenCastStream,
};
use super::{PORTAL_DEST, PORTAL_PATH, PORTAL_SCREENCAST_IFACE, PortalClient};

const DBUS_PROPERTIES_IFACE: &str = "org.freedesktop.DBus.Properties";

/// Pure negotiated options sent to `org.freedesktop.portal.ScreenCast.SelectSources`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NegotiatedScreenCastOptions {
    pub(crate) types: PortalScreenCastSourceType,
    pub(crate) multiple: bool,
    pub(crate) cursor_mode: Option<PortalScreenCastCursorMode>,
    pub(crate) persist_mode: Option<PortalPersistMode>,
    pub(crate) restore_token: Option<String>,
}

impl PortalClient<'_> {
    /// Queries `org.freedesktop.portal.ScreenCast` properties (`version`, `AvailableSourceTypes`,
    /// `AvailableCursorModes`) synchronously in a single `Properties.GetAll` roundtrip.
    pub fn screencast_capabilities_blocking(&self) -> Result<PortalScreenCastCapabilities> {
        let conn = self.0.async_connection(DbusBus::Session)?;
        self.0
            .block_on_with_timeout(DBUS_FAST_TIMEOUT, "portal.ScreenCast.GetAll", async move {
                read_screencast_capabilities(&conn).await
            })
    }

    /// Runs the full `org.freedesktop.portal.ScreenCast` handshake (`GetAll` -> `CreateSession` ->
    /// `SelectSources` -> `Start`) asynchronously on [`DbusActionLane::Portal`].
    ///
    /// Subscribe to [`Dbus::action_results`](super::super::Dbus::action_results) to receive
    /// [`DbusActionReply::Portal`](super::super::DbusActionReply::Portal) containing
    /// [`PortalReply::ScreenCast`] (`Some(result)` on approval, `None` if cancelled). Concurrent
    /// duplicate calls while a ScreenCast dialog is already active are deduplicated silently.
    ///
    /// Requested `types`, `cursor_mode`, `persist_mode`, and `restore_token` are negotiated
    /// automatically against the portal's advertised capabilities. If the request times out or is
    /// cancelled mid-handshake, active portal `Request` and `Session` handles are closed
    /// best-effort off-thread; once `Start` succeeds, callers must close the returned
    /// `session_handle` via [`Self::close_session`].
    pub fn screencast_start(&self, options: &PortalScreenCastOptions) -> Result<()> {
        let opts = options.clone();
        let target = opts.parent_window.clone();
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::Portal,
                DbusBus::Session,
                "portal.ScreenCast.Start",
                target,
            )
            .with_dedup("portal.ScreenCast.Start")
            .with_timeout(DBUS_PORTAL_INTERACTIVE_TIMEOUT),
            move |conn| async move {
                let caps = read_screencast_capabilities(&conn)
                    .await
                    .unwrap_or_default();
                let negotiated = negotiate_screencast_options(&opts, &caps);

                let session_tok = next_portal_token("sc_sess");
                let Some(create_res) =
                    call_portal_request(&conn, PORTAL_SCREENCAST_IFACE, "CreateSession", |token| {
                        let mut m: HashMap<&str, Value<'_>> = HashMap::new();
                        m.insert("handle_token", Value::from(token));
                        m.insert("session_handle_token", Value::from(session_tok.as_str()));
                        (m,)
                    })
                    .await?
                else {
                    return Ok(PortalReply::ScreenCast(None));
                };
                let Some(session_handle) = dict_str(&create_res, "session_handle") else {
                    return Err(WaywiError::DbusError(
                        "portal ScreenCast.CreateSession omitted session_handle".into(),
                    ));
                };
                let sess_obj = OwnedObjectPath::try_from(session_handle.clone())
                    .map_err(|e| WaywiError::DbusError(e.to_string()))?;
                let mut session_guard = arm_session_guard(&conn, &session_handle);

                let sel =
                    call_portal_request(&conn, PORTAL_SCREENCAST_IFACE, "SelectSources", |token| {
                        let mut m: HashMap<&str, Value<'_>> = HashMap::new();
                        m.insert("handle_token", Value::from(token));
                        if !negotiated.types.is_empty() {
                            m.insert("types", Value::from(negotiated.types.bits()));
                        }
                        m.insert("multiple", Value::from(negotiated.multiple));
                        if let Some(cm) = negotiated.cursor_mode {
                            m.insert("cursor_mode", Value::from(cm as u32));
                        }
                        if let Some(pm) = negotiated.persist_mode {
                            m.insert("persist_mode", Value::from(pm as u32));
                        }
                        if let Some(ref rt) = negotiated.restore_token {
                            m.insert("restore_token", Value::from(rt.as_str()));
                        }
                        (&sess_obj, m)
                    })
                    .await?;
                if sel.is_none() {
                    session_guard.close_now().await;
                    return Ok(PortalReply::ScreenCast(None));
                }

                let Some(start_res) =
                    call_portal_request(&conn, PORTAL_SCREENCAST_IFACE, "Start", |token| {
                        let mut m: HashMap<&str, Value<'_>> = HashMap::new();
                        m.insert("handle_token", Value::from(token));
                        (&sess_obj, opts.parent_window.as_str(), m)
                    })
                    .await?
                else {
                    session_guard.close_now().await;
                    return Ok(PortalReply::ScreenCast(None));
                };

                // Handshake succeeded: hand session ownership over to the caller.
                session_guard.disarm();
                let streams = parse_screencast_streams(start_res.get("streams"));
                let restore_token = dict_str(&start_res, "restore_token")
                    .filter(|s| !s.is_empty())
                    .map(PortalRestoreToken::new);
                Ok(PortalReply::ScreenCast(Some(PortalScreenCastResult {
                    session_handle,
                    streams,
                    restore_token,
                })))
            },
        )
    }

    /// Opens a PipeWire remote file descriptor for an active ScreenCast session via
    /// `org.freedesktop.portal.ScreenCast.OpenPipeWireRemote`.
    ///
    /// Pass the returned [`std::os::fd::OwnedFd`] to your PipeWire client (for example
    /// `pw_context_connect_fd`). The file descriptor closes automatically when dropped.
    pub fn screencast_open_pipewire_remote_blocking(
        &self,
        session_handle: &str,
    ) -> Result<StdOwnedFd> {
        let path = validate_object_path(session_handle, "portal session handle")?;
        let sess_obj =
            OwnedObjectPath::try_from(path).map_err(|e| WaywiError::DbusError(e.to_string()))?;
        let conn = self.0.async_connection(DbusBus::Session)?;
        self.0.block_on_with_timeout(
            DBUS_FAST_TIMEOUT,
            "portal.ScreenCast.OpenPipeWireRemote",
            async move {
                let empty_opts: HashMap<&str, Value<'_>> = HashMap::new();
                let reply = conn
                    .call_method(
                        Some(PORTAL_DEST),
                        PORTAL_PATH,
                        Some(PORTAL_SCREENCAST_IFACE),
                        "OpenPipeWireRemote",
                        &(&sess_obj, empty_opts),
                    )
                    .await
                    .map_err(|e| {
                        WaywiError::DbusError(format!(
                            "portal ScreenCast.OpenPipeWireRemote failed: {e}"
                        ))
                    })?;
                let zfd: ZbusOwnedFd = reply
                    .body()
                    .deserialize()
                    .map_err(|e| WaywiError::DbusError(e.to_string()))?;
                Ok(StdOwnedFd::from(zfd))
            },
        )
    }
}

async fn read_screencast_capabilities(
    conn: &zbus::Connection,
) -> Result<PortalScreenCastCapabilities> {
    let reply = conn
        .call_method(
            Some(PORTAL_DEST),
            PORTAL_PATH,
            Some(DBUS_PROPERTIES_IFACE),
            "GetAll",
            &(PORTAL_SCREENCAST_IFACE,),
        )
        .await
        .map_err(|e| {
            WaywiError::DbusError(format!("portal ScreenCast Properties.GetAll failed: {e}"))
        })?;
    let props: HashMap<String, OwnedValue> = reply
        .body()
        .deserialize()
        .map_err(|e| WaywiError::DbusError(e.to_string()))?;
    Ok(parse_screencast_capabilities(&props))
}

pub(crate) fn parse_screencast_capabilities(
    props: &HashMap<String, OwnedValue>,
) -> PortalScreenCastCapabilities {
    let version = dict_u32(props, "version").unwrap_or(0);
    let source_types = dict_u32(props, "AvailableSourceTypes")
        .map(PortalScreenCastSourceType::from_bits_truncate)
        .unwrap_or_default();
    let cursor_modes = dict_u32(props, "AvailableCursorModes").unwrap_or(0);
    PortalScreenCastCapabilities {
        version,
        source_types,
        cursor_modes,
    }
}

/// Clamps requested ScreenCast options to the portal's advertised capabilities so unsupported
/// flags or version-gated options never cause `SelectSources` to fail.
pub(crate) fn negotiate_screencast_options(
    opts: &PortalScreenCastOptions,
    caps: &PortalScreenCastCapabilities,
) -> NegotiatedScreenCastOptions {
    let types = if caps.source_types.is_empty() {
        opts.types
    } else {
        let clamped = opts.types & caps.source_types;
        if clamped.is_empty() {
            caps.source_types
        } else {
            clamped
        }
    };

    let cursor_mode = if caps.cursor_modes != 0 {
        if caps.supports_cursor_mode(opts.cursor_mode) {
            Some(opts.cursor_mode)
        } else if caps.supports_cursor_mode(PortalScreenCastCursorMode::Embedded) {
            Some(PortalScreenCastCursorMode::Embedded)
        } else if caps.supports_cursor_mode(PortalScreenCastCursorMode::Hidden) {
            Some(PortalScreenCastCursorMode::Hidden)
        } else {
            None
        }
    } else if caps.version == 1 {
        // Cursor modes were introduced in ScreenCast v2.
        None
    } else {
        Some(opts.cursor_mode)
    };

    let (persist_mode, restore_token) = if caps.supports_persistence() {
        let token = opts
            .restore_token
            .as_ref()
            .filter(|t| !t.is_empty())
            .map(|t| t.as_str().to_owned());
        (Some(opts.persist_mode), token)
    } else {
        (None, None)
    };

    NegotiatedScreenCastOptions {
        types,
        multiple: opts.multiple,
        cursor_mode,
        persist_mode,
        restore_token,
    }
}

pub(crate) fn parse_screencast_streams(val: Option<&OwnedValue>) -> Vec<PortalScreenCastStream> {
    let Some(Value::Array(arr)) = val.map(|v| unwrap_value(v)) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr.iter() {
        let Value::Structure(st) = unwrap_value(item) else {
            continue;
        };
        let fields = st.fields();
        if fields.len() < 2 {
            continue;
        }
        let Some(node_id) = value_as_u32(&fields[0]) else {
            continue;
        };
        let mut stream = PortalScreenCastStream {
            node_id,
            ..Default::default()
        };
        if let Value::Dict(dict) = unwrap_value(&fields[1]) {
            let mut map: HashMap<String, OwnedValue> = HashMap::new();
            for (k, v) in dict.iter() {
                if let Value::Str(ks) = unwrap_value(k)
                    && let Ok(ov) = OwnedValue::try_from(v.clone())
                {
                    map.insert(ks.to_string(), ov);
                }
            }
            stream.id = dict_str(&map, "id").filter(|s| !s.is_empty());
            stream.source_type = dict_u32(&map, "source_type");
            if let Some(Value::Structure(sz)) = map.get("size").map(|v| unwrap_value(v))
                && sz.fields().len() == 2
                && let (Value::I32(w), Value::I32(h)) =
                    (unwrap_value(&sz.fields()[0]), unwrap_value(&sz.fields()[1]))
            {
                stream.size = Some((*w, *h));
            }
            if let Some(Value::Structure(pos)) = map.get("position").map(|v| unwrap_value(v))
                && pos.fields().len() == 2
                && let (Value::I32(x), Value::I32(y)) = (
                    unwrap_value(&pos.fields()[0]),
                    unwrap_value(&pos.fields()[1]),
                )
            {
                stream.position = Some((*x, *y));
            }
            stream.mapping_id = dict_str(&map, "mapping_id").filter(|s| !s.is_empty());
        }
        out.push(stream);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_screencast_streams_including_v3_id_and_v5_mapping_id() {
        let mut props: HashMap<String, Value<'_>> = HashMap::new();
        props.insert("id".into(), Value::from("stream-0"));
        props.insert("source_type".into(), Value::from(1u32));
        props.insert("mapping_id".into(), Value::from("ei-region-1"));
        let sz = zbus::zvariant::StructureBuilder::new()
            .add_field(1920i32)
            .add_field(1080i32)
            .build()
            .unwrap();
        props.insert("size".into(), Value::from(sz));
        let pos = zbus::zvariant::StructureBuilder::new()
            .add_field(0i32)
            .add_field(0i32)
            .build()
            .unwrap();
        props.insert("position".into(), Value::from(pos));
        let entry = zbus::zvariant::StructureBuilder::new()
            .add_field(42u32)
            .add_field(props)
            .build()
            .unwrap();
        let mut arr = zbus::zvariant::Array::new(entry.signature());
        arr.append(Value::from(entry)).unwrap();
        let ov = OwnedValue::try_from(Value::Array(arr)).unwrap();

        let streams = parse_screencast_streams(Some(&ov));
        assert_eq!(streams.len(), 1);
        assert_eq!(streams[0].node_id, 42);
        assert_eq!(streams[0].id.as_deref(), Some("stream-0"));
        assert_eq!(streams[0].source_type, Some(1));
        assert_eq!(streams[0].size, Some((1920, 1080)));
        assert_eq!(streams[0].position, Some((0, 0)));
        assert_eq!(streams[0].mapping_id.as_deref(), Some("ei-region-1"));
    }

    #[test]
    fn parses_capabilities_and_negotiates_options_across_portal_versions() {
        let mut props: HashMap<String, OwnedValue> = HashMap::new();
        props.insert("version".into(), OwnedValue::from(5u32));
        props.insert("AvailableSourceTypes".into(), OwnedValue::from(3u32)); // MONITOR | WINDOW
        props.insert("AvailableCursorModes".into(), OwnedValue::from(3u32)); // Hidden | Embedded

        let caps = parse_screencast_capabilities(&props);
        assert_eq!(caps.version, 5);
        assert_eq!(
            caps.source_types,
            PortalScreenCastSourceType::MONITOR | PortalScreenCastSourceType::WINDOW
        );
        assert!(caps.supports_cursor_mode(PortalScreenCastCursorMode::Hidden));
        assert!(caps.supports_cursor_mode(PortalScreenCastCursorMode::Embedded));
        assert!(!caps.supports_cursor_mode(PortalScreenCastCursorMode::Metadata));
        assert!(caps.supports_persistence());

        // Requested VIRTUAL + Metadata clamps to available source types and falls back to Embedded.
        let opts = PortalScreenCastOptions::new()
            .types(PortalScreenCastSourceType::VIRTUAL)
            .cursor_mode(PortalScreenCastCursorMode::Metadata)
            .persist_mode(PortalPersistMode::UntilRevoked)
            .restore_token("secret-token-123");
        let negotiated = negotiate_screencast_options(&opts, &caps);
        assert_eq!(negotiated.types, caps.source_types);
        assert_eq!(
            negotiated.cursor_mode,
            Some(PortalScreenCastCursorMode::Embedded)
        );
        assert_eq!(
            negotiated.persist_mode,
            Some(PortalPersistMode::UntilRevoked)
        );
        assert_eq!(
            negotiated.restore_token.as_deref(),
            Some("secret-token-123")
        );

        // Older v3 portal omits persist_mode and restore_token, and v1 omits cursor_mode.
        let caps_v3 = PortalScreenCastCapabilities {
            version: 3,
            source_types: PortalScreenCastSourceType::MONITOR,
            cursor_modes: PortalScreenCastCursorMode::Hidden.bit(),
        };
        let neg_v3 = negotiate_screencast_options(&opts, &caps_v3);
        assert_eq!(neg_v3.types, PortalScreenCastSourceType::MONITOR);
        assert_eq!(neg_v3.cursor_mode, Some(PortalScreenCastCursorMode::Hidden));
        assert_eq!(neg_v3.persist_mode, None);
        assert_eq!(neg_v3.restore_token, None);

        let caps_v1 = PortalScreenCastCapabilities {
            version: 1,
            source_types: PortalScreenCastSourceType::MONITOR,
            cursor_modes: 0,
        };
        let neg_v1 = negotiate_screencast_options(&opts, &caps_v1);
        assert_eq!(neg_v1.cursor_mode, None);
        assert_eq!(neg_v1.persist_mode, None);
    }

    #[test]
    fn restore_token_is_redacted_in_debug_output() {
        let tok = PortalRestoreToken::new("super-secret-restore-token");
        let dbg_tok = format!("{tok:?}");
        assert!(!dbg_tok.contains("super-secret"));
        assert_eq!(dbg_tok, "PortalRestoreToken(<redacted>)");
        assert_eq!(tok.as_str(), "super-secret-restore-token");

        let res = PortalScreenCastResult {
            session_handle: "/org/freedesktop/portal/desktop/session/1/sc".into(),
            streams: Vec::new(),
            restore_token: Some(tok),
        };
        let dbg_res = format!("{res:?}");
        assert!(!dbg_res.contains("super-secret"));
        assert!(dbg_res.contains("<redacted>"));
    }
}

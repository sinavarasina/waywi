//! Hyprland IPC dispatchers, Hyprlua config fallback, input validation, and workspace state transitions.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;

use waywi_core::error::{Error as WaywiError, Result};

use super::client::{HyprlandClient, MAX_IPC_RESPONSE_BYTES};
use super::events::HyprlandEvent;
use super::types::{WorkspaceId, WorkspaceInfo, WorkspaceType};

impl HyprlandClient {
    /// Sends a validated Hyprland `dispatch <dispatcher> <arg>` IPC command directly over
    /// `.socket.sock` (no shell execution).
    ///
    /// # Blocking
    /// Performs synchronous Unix socket I/O; offload via `EffectCtx::spawn_blocking` in UI handlers.
    pub fn dispatch(&self, dispatcher: &str, arg: &str) -> Result<()> {
        validate_token("dispatcher", dispatcher)?;
        validate_arg(arg)?;
        let cmd = if arg.is_empty() {
            format!("dispatch {dispatcher}")
        } else {
            format!("dispatch {dispatcher} {arg}")
        };
        self.send_ok_command(&cmd, dispatcher)
    }

    pub(super) fn send_ok_command(&self, cmd: &str, label: &str) -> Result<()> {
        let resp = self.request(cmd)?;
        let trimmed = resp.trim();
        if trimmed == "ok" || trimmed.is_empty() {
            Ok(())
        } else {
            Err(WaywiError::ipc(format!(
                "Hyprland `{label}` returned: {trimmed}"
            )))
        }
    }

    /// Low-level raw IPC request without shell execution.
    ///
    /// # Blocking
    /// Performs synchronous Unix socket I/O; offload via `EffectCtx::spawn_blocking` in UI handlers.
    ///
    /// # Trust boundary
    /// Callers must validate untrusted strings before passing them to `raw_command`.
    pub fn raw_command(&self, command: &str) -> Result<String> {
        self.request(command)
    }

    pub(super) fn request(&self, payload: &str) -> Result<String> {
        if payload.contains('\0') {
            return Err(WaywiError::ipc(
                "IPC request must not contain NUL bytes".to_owned(),
            ));
        }
        let mut stream = UnixStream::connect(&self.sockets.command_socket).map_err(|e| {
            WaywiError::ipc(format!(
                "failed to connect to Hyprland socket {}: {e}",
                self.sockets.command_socket.display()
            ))
        })?;
        stream.set_read_timeout(Some(self.timeout))?;
        stream.set_write_timeout(Some(self.timeout))?;
        stream.write_all(payload.as_bytes())?;
        stream.flush()?;

        let mut buf = Vec::with_capacity(1024);
        let mut limited = stream.take((MAX_IPC_RESPONSE_BYTES + 1) as u64);
        limited.read_to_end(&mut buf)?;
        if buf.len() > MAX_IPC_RESPONSE_BYTES {
            return Err(WaywiError::ipc(
                "Hyprland IPC response exceeded 4 MiB safety limit".to_owned(),
            ));
        }
        String::from_utf8(buf)
            .map_err(|e| WaywiError::ipc(format!("invalid UTF-8 from Hyprland IPC: {e}")))
    }
}

pub(super) fn validate_token(field: &str, value: &str) -> Result<()> {
    if value.is_empty()
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':'))
    {
        return Err(WaywiError::ipc(format!(
            "invalid Hyprland {field} token `{value}`"
        )));
    }
    Ok(())
}

pub(super) fn validate_monitor_selector(value: &str) -> Result<()> {
    if value.is_empty()
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'+' | b'.' | b':'))
    {
        return Err(WaywiError::ipc(format!(
            "invalid Hyprland monitor selector `{value}`"
        )));
    }
    Ok(())
}

pub(super) fn validate_arg(arg: &str) -> Result<()> {
    if arg.bytes().any(|b| b == 0 || b == b'\n' || b == b'\r') {
        return Err(WaywiError::ipc(
            "Hyprland argument must not contain control characters".to_owned(),
        ));
    }
    Ok(())
}

pub(super) fn normalize_window_selector(selector: &str) -> Result<String> {
    validate_arg(selector)?;
    let trimmed = selector.trim();
    if trimmed.is_empty() {
        return Err(WaywiError::ipc(
            "Hyprland window selector must not be empty".to_owned(),
        ));
    }
    if trimmed.starts_with("0x") || trimmed.starts_with("0X") {
        Ok(format!("address:{trimmed}"))
    } else {
        Ok(trimmed.to_owned())
    }
}

pub(super) fn escape_lua_string(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            other => out.push(other),
        }
    }
    out
}

pub(super) fn is_hyprlua_dispatch_error(msg: &str) -> bool {
    msg.contains("hl.dispatch") || msg.contains("syntax might need to be updated")
}

/// Returns `true` when `j/systeminfo` text output reports `configProvider: lua`.
pub(super) fn systeminfo_says_lua(info: &str) -> bool {
    info.lines()
        .filter_map(|line| line.split_once(':'))
        .any(|(key, value)| {
            key.trim().eq_ignore_ascii_case("configProvider")
                && value.trim().eq_ignore_ascii_case("lua")
        })
}

pub(super) fn is_hyprlua_keyword_error(msg: &str) -> bool {
    msg.contains("non-legacy")
        || msg.contains("Use eval")
        || msg.contains("hl.config")
        || is_hyprlua_dispatch_error(msg)
}

pub(super) fn format_lua_config_eval(key: &str, value: &str) -> Result<String> {
    let segments: Vec<&str> = key.split(':').collect();
    if segments.is_empty() || segments.iter().any(|s| s.is_empty()) {
        return Err(WaywiError::ipc(format!(
            "invalid Hyprland option path `{key}`"
        )));
    }
    let mut out = String::with_capacity(key.len() + value.len() + 32);
    out.push_str("eval hl.config(");
    for seg in &segments {
        out.push_str("{ ");
        if is_lua_identifier(seg) {
            out.push_str(seg);
        } else {
            out.push_str("[\"");
            out.push_str(&escape_lua_string(seg));
            out.push_str("\"]");
        }
        out.push_str(" = ");
    }
    out.push_str(&format_lua_literal(value));
    for _ in &segments {
        out.push_str(" }");
    }
    out.push(')');
    Ok(out)
}

fn is_lua_identifier(seg: &str) -> bool {
    let mut bytes = seg.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return false;
    }
    if !bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return false;
    }
    !matches!(
        seg,
        "and"
            | "break"
            | "do"
            | "else"
            | "elseif"
            | "end"
            | "false"
            | "for"
            | "function"
            | "goto"
            | "if"
            | "in"
            | "local"
            | "nil"
            | "not"
            | "or"
            | "repeat"
            | "return"
            | "then"
            | "true"
            | "until"
            | "while"
    )
}

fn format_lua_literal(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed == "true" || trimmed == "false" {
        return trimmed.to_owned();
    }
    if trimmed.parse::<i64>().is_ok() {
        return trimmed.to_owned();
    }
    if trimmed
        .parse::<f64>()
        .is_ok_and(|f| f.is_finite() && !trimmed.eq_ignore_ascii_case("nan"))
    {
        return trimmed.to_owned();
    }
    format!("\"{}\"", escape_lua_string(trimmed))
}

pub(super) fn sort_workspaces(list: &mut [WorkspaceInfo]) {
    list.sort_by(|a, b| {
        a.is_special()
            .cmp(&b.is_special())
            .then_with(|| a.id.cmp(&b.id))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.address.cmp(&b.address))
    });
}

fn new_workspace_from_event(id: WorkspaceId, name: &str, focused: bool) -> WorkspaceInfo {
    let address = if !name.is_empty() {
        name.to_owned()
    } else if id.0 != 0 {
        id.0.to_string()
    } else {
        String::new()
    };
    WorkspaceInfo {
        id,
        address,
        workspace_type: WorkspaceType::from_hyprland(None, id.0, name),
        name: name.to_owned(),
        focused,
        ..WorkspaceInfo::default()
    }
}

/// Updates a `Vec<WorkspaceInfo>` incrementally from a `HyprlandEvent` with zero extra socket
/// roundtrips. Returns `true` if the list changed.
pub fn apply_workspace_event(workspaces: &mut Vec<WorkspaceInfo>, event: &HyprlandEvent) -> bool {
    match event {
        HyprlandEvent::Workspace { name } => {
            let id = name
                .parse::<i32>()
                .map(WorkspaceId)
                .unwrap_or(WorkspaceId(0));
            let mut found = false;
            for ws in workspaces.iter_mut() {
                let matched = ws.matches_ref(id, name);
                ws.focused = matched;
                if matched {
                    found = true;
                }
            }
            if !found && !name.is_empty() {
                workspaces.push(new_workspace_from_event(id, name, true));
                sort_workspaces(workspaces);
            }
            true
        }
        HyprlandEvent::WorkspaceV2 { id, name } => {
            let mut found = false;
            for ws in workspaces.iter_mut() {
                let matched = ws.matches_ref(*id, name);
                ws.focused = matched;
                if matched {
                    found = true;
                }
            }
            if !found {
                workspaces.push(new_workspace_from_event(*id, name, true));
                sort_workspaces(workspaces);
            }
            true
        }
        HyprlandEvent::FocusedMonitor { workspace_name, .. } => {
            if workspace_name.is_empty() {
                return false;
            }
            let id = workspace_name
                .parse::<i32>()
                .map(WorkspaceId)
                .unwrap_or(WorkspaceId(0));
            let mut changed = false;
            for ws in workspaces.iter_mut() {
                let next = ws.matches_ref(id, workspace_name);
                if ws.focused != next {
                    ws.focused = next;
                    changed = true;
                }
            }
            changed
        }
        HyprlandEvent::FocusedMonitorV2 { workspace_id, .. } => {
            if workspace_id.0 == 0 {
                return false;
            }
            let mut changed = false;
            for ws in workspaces.iter_mut() {
                let next = ws.id == *workspace_id;
                if ws.focused != next {
                    ws.focused = next;
                    changed = true;
                }
            }
            changed
        }
        HyprlandEvent::CreateWorkspace { name } => {
            if name.is_empty() {
                return false;
            }
            let id = name
                .parse::<i32>()
                .map(WorkspaceId)
                .unwrap_or(WorkspaceId(0));
            if workspaces.iter().any(|w| w.matches_ref(id, name)) {
                return false;
            }
            workspaces.push(new_workspace_from_event(id, name, false));
            sort_workspaces(workspaces);
            true
        }
        HyprlandEvent::CreateWorkspaceV2 { id, name } => {
            if workspaces.iter().any(|w| w.matches_ref(*id, name)) {
                return false;
            }
            workspaces.push(new_workspace_from_event(*id, name, false));
            sort_workspaces(workspaces);
            true
        }
        HyprlandEvent::DestroyWorkspace { name } => {
            let id = name
                .parse::<i32>()
                .map(WorkspaceId)
                .unwrap_or(WorkspaceId(0));
            let before = workspaces.len();
            workspaces.retain(|w| !w.matches_ref(id, name));
            workspaces.len() != before
        }
        HyprlandEvent::DestroyWorkspaceV2 { id, name } => {
            let before = workspaces.len();
            workspaces.retain(|w| !w.matches_ref(*id, name));
            workspaces.len() != before
        }
        HyprlandEvent::MoveWorkspaceV2 { id, name, monitor } => {
            if let Some(ws) = workspaces.iter_mut().find(|w| w.matches_ref(*id, name)) {
                ws.name = name.clone();
                ws.monitor = monitor.clone();
                true
            } else {
                false
            }
        }
        HyprlandEvent::RenameWorkspace { id, name } => {
            if id.0 != 0
                && let Some(ws) = workspaces.iter_mut().find(|w| w.id == *id)
                && ws.name != *name
            {
                ws.name = name.clone();
                return true;
            }
            false
        }
        _ => false,
    }
}

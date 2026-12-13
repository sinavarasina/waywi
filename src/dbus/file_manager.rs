//! Freedesktop FileManager1 (`org.freedesktop.FileManager1`) and D-Bus Application Activation
//! (`org.freedesktop.Application`) session-bus clients.

use std::collections::HashMap;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use zbus::zvariant::{OwnedValue, Value};

use crate::desktop::DesktopEntry;
use crate::error::{Result, WaywiError};

use super::client::{
    DbusActionLane, DbusClient, LaneActionSpec, validate_bus_name, validate_object_path,
};
use super::types::DbusBus;

const FILE_MANAGER_DEST: &str = "org.freedesktop.FileManager1";
const FILE_MANAGER_PATH: &str = "/org/freedesktop/FileManager1";
const FILE_MANAGER_IFACE: &str = "org.freedesktop.FileManager1";
const APPLICATION_IFACE: &str = "org.freedesktop.Application";

/// Zero-cost domain handle for `org.freedesktop.FileManager1` (`ShowFolders`, `ShowItems`,
/// `ShowItemProperties`) on the session bus.
#[derive(Clone, Copy)]
pub struct FileManagerClient<'a>(pub(super) &'a DbusClient);

impl FileManagerClient<'_> {
    /// Opens folders in the user's file manager (`org.freedesktop.FileManager1.ShowFolders`).
    ///
    /// Pass a Wayland `xdg_activation_v1` token (or `""`) in `startup_id` so the file manager
    /// window can safely receive focus.
    pub fn show_folders(&self, uris: &[&str], startup_id: &str) -> Result<()> {
        self.call_uri_method("ShowFolders", uris, startup_id)
    }

    /// Opens parent folders and selects/highlights each item (`org.freedesktop.FileManager1.ShowItems`).
    pub fn show_items(&self, uris: &[&str], startup_id: &str) -> Result<()> {
        self.call_uri_method("ShowItems", uris, startup_id)
    }

    /// Converts absolute local paths to RFC 8089 `file://` URIs and invokes [`Self::show_items`].
    pub fn show_item_paths(&self, paths: &[&Path], startup_id: &str) -> Result<()> {
        let uris: Vec<String> = paths
            .iter()
            .map(|p| path_to_file_uri(p))
            .collect::<Result<_>>()?;
        let refs: Vec<&str> = uris.iter().map(String::as_str).collect();
        self.show_items(&refs, startup_id)
    }

    /// Opens the file properties dialog for `uris` (`org.freedesktop.FileManager1.ShowItemProperties`).
    pub fn show_item_properties(&self, uris: &[&str], startup_id: &str) -> Result<()> {
        self.call_uri_method("ShowItemProperties", uris, startup_id)
    }

    fn call_uri_method(&self, method: &'static str, uris: &[&str], startup_id: &str) -> Result<()> {
        if uris.is_empty() {
            return Err(WaywiError::DbusError(format!(
                "FileManager1.{method} requires at least one URI"
            )));
        }
        let owned_uris: Vec<String> = uris.iter().map(|s| (*s).to_owned()).collect();
        let target = owned_uris[0].clone();
        let startup = startup_id.to_owned();
        let operation = format!("FileManager1.{method}");
        self.0.submit_lane_action(
            LaneActionSpec::fast(DbusActionLane::Desktop, DbusBus::Session, operation, target),
            move |conn| async move {
                let uri_refs: Vec<&str> = owned_uris.iter().map(String::as_str).collect();
                conn.call_method(
                    Some(FILE_MANAGER_DEST),
                    FILE_MANAGER_PATH,
                    Some(FILE_MANAGER_IFACE),
                    method,
                    &(uri_refs, startup.as_str()),
                )
                .await
                .map_err(|e| WaywiError::DbusError(format!("FileManager1.{method} failed: {e}")))?;
                Ok(())
            },
        )
    }
}

/// Zero-cost domain handle for freedesktop `org.freedesktop.Application` D-Bus activation
/// (`Activate`, `Open`, `ActivateAction`) on the session bus.
#[derive(Clone, Copy)]
pub struct ApplicationClient<'a>(pub(super) &'a DbusClient);

impl ApplicationClient<'_> {
    /// Calls `org.freedesktop.Application.Activate(platform_data)` on `(service_name, object_path)`.
    pub fn activate(
        &self,
        service_name: &str,
        object_path: &str,
        activation_token: Option<&str>,
    ) -> Result<()> {
        let dest = validate_bus_name(service_name, "application service")?;
        let path = validate_object_path(object_path, "application path")?;
        let token = activation_token.map(str::to_owned);
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::Desktop,
                DbusBus::Session,
                "Application.Activate",
                dest.clone(),
            ),
            move |conn| async move {
                let platform_data = build_platform_data(token.as_deref());
                conn.call_method(
                    Some(dest.as_str()),
                    path.as_str(),
                    Some(APPLICATION_IFACE),
                    "Activate",
                    &(platform_data,),
                )
                .await
                .map_err(|e| {
                    WaywiError::DbusError(format!("Application.Activate({dest}) failed: {e}"))
                })?;
                Ok(())
            },
        )
    }

    /// Calls `org.freedesktop.Application.Open(uris, platform_data)` on `(service_name, object_path)`.
    pub fn open(
        &self,
        service_name: &str,
        object_path: &str,
        uris: &[&str],
        activation_token: Option<&str>,
    ) -> Result<()> {
        let dest = validate_bus_name(service_name, "application service")?;
        let path = validate_object_path(object_path, "application path")?;
        let owned_uris: Vec<String> = uris.iter().map(|s| (*s).to_owned()).collect();
        let token = activation_token.map(str::to_owned);
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::Desktop,
                DbusBus::Session,
                "Application.Open",
                dest.clone(),
            ),
            move |conn| async move {
                let uri_refs: Vec<&str> = owned_uris.iter().map(String::as_str).collect();
                let platform_data = build_platform_data(token.as_deref());
                conn.call_method(
                    Some(dest.as_str()),
                    path.as_str(),
                    Some(APPLICATION_IFACE),
                    "Open",
                    &(uri_refs, platform_data),
                )
                .await
                .map_err(|e| {
                    WaywiError::DbusError(format!("Application.Open({dest}) failed: {e}"))
                })?;
                Ok(())
            },
        )
    }

    /// Calls `org.freedesktop.Application.ActivateAction(action_name, [], platform_data)`.
    pub fn activate_action(
        &self,
        service_name: &str,
        object_path: &str,
        action_name: &str,
        activation_token: Option<&str>,
    ) -> Result<()> {
        let dest = validate_bus_name(service_name, "application service")?;
        let path = validate_object_path(object_path, "application path")?;
        if action_name.trim().is_empty() {
            return Err(WaywiError::DbusError(
                "Application.ActivateAction called with empty action name".into(),
            ));
        }
        let action = action_name.to_owned();
        let token = activation_token.map(str::to_owned);
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::Desktop,
                DbusBus::Session,
                "Application.ActivateAction",
                format!("{dest}#{action}"),
            ),
            move |conn| async move {
                let params: Vec<OwnedValue> = Vec::new();
                let platform_data = build_platform_data(token.as_deref());
                conn.call_method(
                    Some(dest.as_str()),
                    path.as_str(),
                    Some(APPLICATION_IFACE),
                    "ActivateAction",
                    &(action.as_str(), params, platform_data),
                )
                .await
                .map_err(|e| {
                    WaywiError::DbusError(format!(
                        "Application.ActivateAction({dest}, {action}) failed: {e}"
                    ))
                })?;
                Ok(())
            },
        )
    }

    /// Activates a `DBusActivatable=true` [`DesktopEntry`] via `org.freedesktop.Application.Activate`.
    pub fn activate_entry(
        &self,
        entry: &DesktopEntry,
        activation_token: Option<&str>,
    ) -> Result<()> {
        let (dest, path) = entry_dbus_coords(entry)?;
        self.activate(dest, &path, activation_token)
    }

    /// Opens `uris` in a `DBusActivatable=true` [`DesktopEntry`] via `org.freedesktop.Application.Open`.
    pub fn open_entry(
        &self,
        entry: &DesktopEntry,
        uris: &[&str],
        activation_token: Option<&str>,
    ) -> Result<()> {
        let (dest, path) = entry_dbus_coords(entry)?;
        self.open(dest, &path, uris, activation_token)
    }

    /// Invokes a `[Desktop Action <action_name>]` on a `DBusActivatable=true` [`DesktopEntry`].
    pub fn activate_entry_action(
        &self,
        entry: &DesktopEntry,
        action_name: &str,
        activation_token: Option<&str>,
    ) -> Result<()> {
        let (dest, path) = entry_dbus_coords(entry)?;
        self.activate_action(dest, &path, action_name, activation_token)
    }
}

fn entry_dbus_coords(entry: &DesktopEntry) -> Result<(&str, String)> {
    let dest = entry.dbus_service_name().ok_or_else(|| {
        WaywiError::DbusError(format!(
            "desktop entry `{}` is not DBusActivatable with a valid bus name",
            entry.id
        ))
    })?;
    let path = entry.dbus_object_path().ok_or_else(|| {
        WaywiError::DbusError(format!(
            "desktop entry `{}` cannot derive an org.freedesktop.Application path",
            entry.id
        ))
    })?;
    Ok((dest, path))
}

fn build_platform_data(activation_token: Option<&str>) -> HashMap<&'static str, Value<'_>> {
    let mut map: HashMap<&'static str, Value<'_>> = HashMap::new();
    if let Some(tok) = activation_token.filter(|t| !t.trim().is_empty()) {
        // Freedesktop Desktop Entry Spec v1.5 recommends `activation-token` for Wayland while
        // `desktop-startup-id` preserves compatibility with older GLib/Qt listeners.
        map.insert("activation-token", Value::from(tok));
        map.insert("desktop-startup-id", Value::from(tok));
    }
    map
}

/// Percent-encodes an absolute POSIX path as an RFC 8089 `file://` URI.
pub(crate) fn path_to_file_uri(path: &Path) -> Result<String> {
    if !path.is_absolute() {
        return Err(WaywiError::DbusError(format!(
            "file URI requires an absolute path, got `{}`",
            path.display()
        )));
    }
    let bytes = path.as_os_str().as_bytes();
    let mut out = String::with_capacity("file://".len() + bytes.len());
    out.push_str("file://");
    for &b in bytes {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::parse_desktop_entry;

    #[test]
    fn encodes_absolute_paths_to_file_uris_and_rejects_relative() {
        assert_eq!(
            path_to_file_uri(Path::new("/home/user/My Docs/report 100%.pdf")).unwrap(),
            "file:///home/user/My%20Docs/report%20100%25.pdf"
        );
        assert!(path_to_file_uri(Path::new("relative/file.txt")).is_err());
    }

    #[test]
    fn builds_wayland_platform_data_and_validates_desktop_entries() {
        let empty = build_platform_data(Some("   "));
        assert!(empty.is_empty());

        let populated = build_platform_data(Some("tok-123"));
        assert_eq!(
            populated.get("activation-token"),
            Some(&Value::from("tok-123"))
        );
        assert_eq!(
            populated.get("desktop-startup-id"),
            Some(&Value::from("tok-123"))
        );

        let entry = parse_desktop_entry(
            "[Desktop Entry]\nType=Application\nName=Editor\nExec=ed\nDBusActivatable=true\n",
            "org.example.Text-Editor.desktop",
            Path::new("/usr/share/applications/org.example.Text-Editor.desktop"),
        )
        .unwrap();
        let (dest, path) = entry_dbus_coords(&entry).unwrap();
        assert_eq!(dest, "org.example.Text-Editor");
        assert_eq!(path, "/org/example/Text_Editor");

        let non_dbus = parse_desktop_entry(
            "[Desktop Entry]\nType=Application\nName=Term\nExec=term\n",
            "term.desktop",
            Path::new("/usr/share/applications/term.desktop"),
        )
        .unwrap();
        assert!(entry_dbus_coords(&non_dbus).is_err());
    }
}

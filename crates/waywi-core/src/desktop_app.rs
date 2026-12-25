//! Minimal trait enabling `waywi-desktop::DesktopEntry` activation via
//! `waywi-dbus::ApplicationClient` without coupling those crates directly.

/// Metadata required to activate a freedesktop `DBusActivatable=true` application over
/// `org.freedesktop.Application`.
pub trait DbusActivatableApp {
    /// Returns the reverse-DNS D-Bus well-known name (e.g., `"org.gnome.Files"`), if activatable.
    fn dbus_service_name(&self) -> Option<&str>;

    /// Returns the derived D-Bus object path (e.g., `"/org/gnome/Files"`), if activatable.
    fn dbus_object_path(&self) -> Option<String>;
}

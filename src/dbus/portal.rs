//! XDG Desktop Portal (`org.freedesktop.portal.*`) client and appearance subscription.
//!
//! Exposes desktop appearance preferences (`org.freedesktop.portal.Settings`) and standard
//! desktop portal services (`OpenURI`, `Screenshot`, `FileChooser`, `Inhibit`, `Trash`,
//! `Background`, `ScreenCast`, and `GlobalShortcuts`) as neutral client-side primitives without
//! imposing visual theme, storage, or media-consumption policies on applications.

mod dialogs;
mod memory_monitor;
mod request;
mod screencast;
mod settings;
mod types;

use super::client::DbusClient;

pub(super) const PORTAL_DEST: &str = "org.freedesktop.portal.Desktop";
pub(super) const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
pub(super) const PORTAL_SETTINGS_IFACE: &str = "org.freedesktop.portal.Settings";
pub(super) const PORTAL_OPEN_URI_IFACE: &str = "org.freedesktop.portal.OpenURI";
pub(super) const PORTAL_SCREENSHOT_IFACE: &str = "org.freedesktop.portal.Screenshot";
pub(super) const PORTAL_FILE_CHOOSER_IFACE: &str = "org.freedesktop.portal.FileChooser";
pub(super) const PORTAL_INHIBIT_IFACE: &str = "org.freedesktop.portal.Inhibit";
pub(super) const PORTAL_TRASH_IFACE: &str = "org.freedesktop.portal.Trash";
pub(super) const PORTAL_BACKGROUND_IFACE: &str = "org.freedesktop.portal.Background";
pub(super) const PORTAL_SCREENCAST_IFACE: &str = "org.freedesktop.portal.ScreenCast";
pub(super) const PORTAL_MEMORY_MONITOR_IFACE: &str = "org.freedesktop.portal.MemoryMonitor";
pub(super) const PORTAL_WALLPAPER_IFACE: &str = "org.freedesktop.portal.Wallpaper";
pub(super) const PORTAL_ACCOUNT_IFACE: &str = "org.freedesktop.portal.Account";
pub(super) const PORTAL_REQUEST_IFACE: &str = "org.freedesktop.portal.Request";
pub(super) const PORTAL_SESSION_IFACE: &str = "org.freedesktop.portal.Session";
pub(super) const APPEARANCE_NAMESPACE: &str = "org.freedesktop.appearance";

pub(crate) use memory_monitor::MemoryMonitorWorker;
pub(crate) use settings::spawn_portal_settings_worker;
pub use types::{
    LowMemoryEvent, LowMemorySeverity, LowMemorySource, PortalAccentColor, PortalAccountOptions,
    PortalBackgroundOptions, PortalBackgroundResult, PortalColorScheme, PortalContrast,
    PortalFileChoice, PortalFileChooserOptions, PortalFileChooserResult, PortalFileFilter,
    PortalInhibitFlags, PortalOpenUriOptions, PortalPersistMode, PortalReducedMotion, PortalReply,
    PortalRestoreToken, PortalSaveFilesOptions, PortalScreenCastCapabilities,
    PortalScreenCastCursorMode, PortalScreenCastOptions, PortalScreenCastResult,
    PortalScreenCastSourceType, PortalScreenCastStream, PortalScreenshotOptions,
    PortalSettingsSnapshot, PortalUserInfo, PortalWallpaperOptions, PortalWallpaperTarget,
};

/// Zero-cost domain handle for XDG Desktop Portal services (`Settings`, `OpenURI`, `Screenshot`,
/// `FileChooser`, `Inhibit`, `Trash`, `Background`, `ScreenCast`, and `GlobalShortcuts`).
#[derive(Clone, Copy)]
pub struct PortalClient<'a>(pub(super) &'a DbusClient);

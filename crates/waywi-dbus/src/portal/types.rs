use std::fmt;
use std::path::PathBuf;

use waywi_core::color::Color;
use waywi_core::motion::MotionPreference;
use waywi_core::uri::file_uri_to_path;

/// Desktop color-scheme preference reported by `org.freedesktop.portal.Settings`
/// (`org.freedesktop.appearance` / `color-scheme`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PortalColorScheme {
    /// No explicit preference (or unrecognized portal value per specification).
    #[default]
    NoPreference,
    /// User prefers a dark appearance (`1`).
    PreferDark,
    /// User prefers a light appearance (`2`).
    PreferLight,
}

impl PortalColorScheme {
    /// Decodes the XDG Portal `color-scheme` integer (`0` = no preference, `1` = dark, `2` = light).
    #[inline]
    #[must_use]
    pub const fn from_portal_u32(raw: u32) -> Self {
        match raw {
            1 => Self::PreferDark,
            2 => Self::PreferLight,
            _ => Self::NoPreference,
        }
    }
}

/// Desktop contrast preference reported by `org.freedesktop.portal.Settings`
/// (`org.freedesktop.appearance` / `contrast`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PortalContrast {
    /// Standard contrast (`0`).
    #[default]
    Normal,
    /// Higher contrast requested (`1`).
    High,
}

impl PortalContrast {
    /// Decodes the XDG Portal `contrast` integer (`0` = normal, `1` = high).
    #[inline]
    #[must_use]
    pub const fn from_portal_u32(raw: u32) -> Self {
        match raw {
            1 => Self::High,
            _ => Self::Normal,
        }
    }
}

/// Normalized sRGB accent color (`0.0..=1.0` per channel) reported by
/// `org.freedesktop.portal.Settings` v2 (`org.freedesktop.appearance` / `accent-color`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PortalAccentColor {
    pub r: f64,
    pub g: f64,
    pub b: f64,
}

impl PortalAccentColor {
    /// Constructs a validated accent color, returning `None` if any channel is outside `0.0..=1.0`
    /// or non-finite (which indicates an unset accent color per the XDG Portal specification).
    #[must_use]
    pub fn from_rgb_f64(r: f64, g: f64, b: f64) -> Option<Self> {
        let valid = |v: f64| v.is_finite() && (0.0..=1.0).contains(&v);
        if valid(r) && valid(g) && valid(b) {
            Some(Self { r, g, b })
        } else {
            None
        }
    }

    /// Converts this normalized sRGB accent color to an opaque WayWi [`Color`].
    #[must_use]
    pub fn to_color(self) -> Color {
        let to_u8 = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        Color::rgb(to_u8(self.r), to_u8(self.g), to_u8(self.b))
    }
}

/// Desktop reduced-motion preference reported by `org.freedesktop.portal.Settings`
/// (`org.freedesktop.appearance` / `reduced-motion`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PortalReducedMotion {
    /// No preference — full animations enabled (`0`).
    #[default]
    NoPreference,
    /// User prefers reduced motion (`1`).
    Reduced,
}

impl PortalReducedMotion {
    /// Decodes the XDG Portal `reduced-motion` integer (`0` = no preference, `1` = reduced).
    #[inline]
    #[must_use]
    pub const fn from_portal_u32(raw: u32) -> Self {
        match raw {
            1 => Self::Reduced,
            _ => Self::NoPreference,
        }
    }

    /// Maps this portal preference directly to WayWi's [`MotionPreference`].
    #[inline]
    #[must_use]
    pub const fn to_motion_preference(self) -> MotionPreference {
        match self {
            Self::NoPreference => MotionPreference::Full,
            Self::Reduced => MotionPreference::Reduced,
        }
    }
}

/// Snapshot of desktop appearance preferences from `org.freedesktop.portal.Settings`
/// (`org.freedesktop.appearance`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PortalSettingsSnapshot {
    pub color_scheme: PortalColorScheme,
    pub contrast: PortalContrast,
    pub accent_color: Option<PortalAccentColor>,
    pub reduced_motion: PortalReducedMotion,
}

/// D-Bus source that delivered a [`LowMemoryEvent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LowMemorySource {
    /// `org.freedesktop.portal.MemoryMonitor` on the session bus (sandbox-safe).
    Portal,
    /// `org.freedesktop.LowMemoryMonitor` on the system bus (host fallback).
    System,
}

/// Coarse severity tier derived from a `LowMemoryWarning(level: u8)` signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LowMemorySeverity {
    /// Mild memory pressure (`level < 100`, typically `50`): drop optional caches.
    Low,
    /// Moderate memory pressure (`100..255`, typically `100`): reclaim aggressive caches.
    Medium,
    /// Critical memory pressure (`level == 255`): reclaim everything possible immediately.
    Critical,
}

/// Memory pressure notification emitted by `Dbus::memory_monitor`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LowMemoryEvent {
    /// Raw 0–255 pressure level from `LowMemoryWarning(y)`.
    pub level: u8,
    /// Whether the signal came from the session portal or system `low-memory-monitor`.
    pub source: LowMemorySource,
}

impl LowMemoryEvent {
    /// Classifies [`Self::level`] into standard `low-memory-monitor` severity tiers.
    #[inline]
    #[must_use]
    pub const fn severity(self) -> LowMemorySeverity {
        match self.level {
            255 => LowMemorySeverity::Critical,
            100..=254 => LowMemorySeverity::Medium,
            _ => LowMemorySeverity::Low,
        }
    }
}

/// Target surface for `org.freedesktop.portal.Wallpaper` (`set-on` option).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PortalWallpaperTarget {
    #[default]
    Background,
    Lockscreen,
    Both,
}

impl PortalWallpaperTarget {
    #[inline]
    #[must_use]
    pub const fn as_portal_str(self) -> &'static str {
        match self {
            Self::Background => "background",
            Self::Lockscreen => "lockscreen",
            Self::Both => "both",
        }
    }
}

/// Options for [`PortalClient::set_wallpaper_uri`](super::PortalClient::set_wallpaper_uri) and
/// [`PortalClient::set_wallpaper_file`](super::PortalClient::set_wallpaper_file).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PortalWallpaperOptions {
    pub parent_window: String,
    pub show_preview: bool,
    pub set_on: PortalWallpaperTarget,
}

impl PortalWallpaperOptions {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn parent_window(mut self, window: impl Into<String>) -> Self {
        self.parent_window = window.into();
        self
    }

    #[must_use]
    pub fn show_preview(mut self, show_preview: bool) -> Self {
        self.show_preview = show_preview;
        self
    }

    #[must_use]
    pub fn set_on(mut self, set_on: PortalWallpaperTarget) -> Self {
        self.set_on = set_on;
        self
    }
}

/// Options for [`PortalClient::get_user_information`](super::PortalClient::get_user_information).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PortalAccountOptions {
    pub parent_window: String,
    pub reason: Option<String>,
}

impl PortalAccountOptions {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn parent_window(mut self, window: impl Into<String>) -> Self {
        self.parent_window = window.into();
        self
    }

    #[must_use]
    pub fn reason(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }
}

/// User profile details returned inside [`PortalReply::UserInfo`] for
/// `org.freedesktop.portal.Account.GetUserInformation`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PortalUserInfo {
    /// Login/account ID (e.g. Unix username).
    pub id: String,
    /// Human-readable display / full name.
    pub name: String,
    /// Optional avatar image URI (e.g. `file:///...`).
    pub image_uri: Option<String>,
}

/// Options for [`PortalClient::open_uri`](super::PortalClient::open_uri) /
/// [`PortalClient::open_file_uri`](super::PortalClient::open_file_uri).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PortalOpenUriOptions {
    pub parent_window: String,
    pub writable: bool,
    pub ask: bool,
    pub activation_token: Option<String>,
}

impl PortalOpenUriOptions {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn parent_window(mut self, window: impl Into<String>) -> Self {
        self.parent_window = window.into();
        self
    }

    #[must_use]
    pub fn writable(mut self, writable: bool) -> Self {
        self.writable = writable;
        self
    }

    #[must_use]
    pub fn ask(mut self, ask: bool) -> Self {
        self.ask = ask;
        self
    }

    #[must_use]
    pub fn activation_token(mut self, token: impl Into<String>) -> Self {
        self.activation_token = Some(token.into());
        self
    }
}

/// Options for [`PortalClient::screenshot`](super::PortalClient::screenshot).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalScreenshotOptions {
    pub parent_window: String,
    pub modal: bool,
    pub interactive: bool,
}

impl Default for PortalScreenshotOptions {
    fn default() -> Self {
        Self {
            parent_window: String::new(),
            modal: true,
            interactive: true,
        }
    }
}

impl PortalScreenshotOptions {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn interactive(mut self, interactive: bool) -> Self {
        self.interactive = interactive;
        self
    }

    #[must_use]
    pub fn modal(mut self, modal: bool) -> Self {
        self.modal = modal;
        self
    }

    #[must_use]
    pub fn parent_window(mut self, window: impl Into<String>) -> Self {
        self.parent_window = window.into();
        self
    }
}

/// File filter entry for [`PortalFileChooserOptions`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalFileFilter {
    pub label: String,
    /// `(kind, pattern)` where `kind == 0` is glob (`"*.png"`) and `kind == 1` is MIME (`"image/png"`).
    pub patterns: Vec<(u32, String)>,
}

impl PortalFileFilter {
    #[must_use]
    pub fn new(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            patterns: Vec::new(),
        }
    }

    #[must_use]
    pub fn glob(mut self, pattern: impl Into<String>) -> Self {
        self.patterns.push((0, pattern.into()));
        self
    }

    #[must_use]
    pub fn mime(mut self, mime: impl Into<String>) -> Self {
        self.patterns.push((1, mime.into()));
        self
    }
}

/// Custom checkbox or dropdown control shown inside an `org.freedesktop.portal.FileChooser`
/// dialog (`choices` option, D-Bus signature `a(ssa(ss)s)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalFileChoice {
    pub id: String,
    pub label: String,
    /// `(option_id, option_label)` entries; when empty, rendered by the portal as a checkbox.
    pub options: Vec<(String, String)>,
    pub initial_selection: String,
}

impl PortalFileChoice {
    /// Creates a boolean checkbox choice (`options = []`, `initial = "true" | "false"`).
    #[must_use]
    pub fn checkbox(id: impl Into<String>, label: impl Into<String>, initial: bool) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            options: Vec::new(),
            initial_selection: if initial {
                "true".to_owned()
            } else {
                "false".to_owned()
            },
        }
    }

    /// Creates a combo-box / dropdown choice with `(option_id, option_label)` pairs.
    #[must_use]
    pub fn dropdown(
        id: impl Into<String>,
        label: impl Into<String>,
        options: Vec<(String, String)>,
        initial_selection: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            options,
            initial_selection: initial_selection.into(),
        }
    }
}

/// Options for [`PortalClient::open_file`](super::PortalClient::open_file) and
/// [`PortalClient::save_file`](super::PortalClient::save_file).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PortalFileChooserOptions {
    pub parent_window: String,
    pub title: String,
    pub accept_label: Option<String>,
    pub modal: bool,
    pub multiple: bool,
    pub directory: bool,
    pub current_name: Option<String>,
    pub current_folder: Option<String>,
    /// Pre-selected file path for `SaveFile` (`current_file` option, NUL-terminated `ay`).
    pub current_file: Option<PathBuf>,
    pub filters: Vec<PortalFileFilter>,
    /// Default pre-selected filter (`current_filter` option, `(sa(us))`).
    pub current_filter: Option<PortalFileFilter>,
    /// Extra checkbox/dropdown choices (`choices` option, `a(ssa(ss)s)`).
    pub choices: Vec<PortalFileChoice>,
}

impl PortalFileChooserOptions {
    #[must_use]
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            modal: true,
            ..Self::default()
        }
    }

    #[must_use]
    pub fn parent_window(mut self, window: impl Into<String>) -> Self {
        self.parent_window = window.into();
        self
    }

    #[must_use]
    pub fn accept_label(mut self, label: impl Into<String>) -> Self {
        self.accept_label = Some(label.into());
        self
    }

    #[must_use]
    pub fn modal(mut self, modal: bool) -> Self {
        self.modal = modal;
        self
    }

    #[must_use]
    pub fn multiple(mut self, multiple: bool) -> Self {
        self.multiple = multiple;
        self
    }

    #[must_use]
    pub fn directory(mut self, directory: bool) -> Self {
        self.directory = directory;
        self
    }

    #[must_use]
    pub fn current_name(mut self, name: impl Into<String>) -> Self {
        self.current_name = Some(name.into());
        self
    }

    #[must_use]
    pub fn current_folder(mut self, folder: impl Into<String>) -> Self {
        self.current_folder = Some(folder.into());
        self
    }

    #[must_use]
    pub fn current_file(mut self, file: impl Into<PathBuf>) -> Self {
        self.current_file = Some(file.into());
        self
    }

    #[must_use]
    pub fn filter(mut self, filter: PortalFileFilter) -> Self {
        self.filters.push(filter);
        self
    }

    #[must_use]
    pub fn current_filter(mut self, filter: PortalFileFilter) -> Self {
        self.current_filter = Some(filter);
        self
    }

    #[must_use]
    pub fn choice(mut self, choice: PortalFileChoice) -> Self {
        self.choices.push(choice);
        self
    }
}

/// Options for [`PortalClient::save_files`](super::PortalClient::save_files)
/// (`org.freedesktop.portal.FileChooser.SaveFiles`).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PortalSaveFilesOptions {
    pub parent_window: String,
    pub title: String,
    pub accept_label: Option<String>,
    pub modal: bool,
    pub current_folder: Option<PathBuf>,
    /// Suggested file names to save into the destination folder (`files` option, `aay`).
    pub files: Vec<PathBuf>,
    pub choices: Vec<PortalFileChoice>,
}

impl PortalSaveFilesOptions {
    #[must_use]
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            modal: true,
            ..Self::default()
        }
    }

    #[must_use]
    pub fn parent_window(mut self, window: impl Into<String>) -> Self {
        self.parent_window = window.into();
        self
    }

    #[must_use]
    pub fn accept_label(mut self, label: impl Into<String>) -> Self {
        self.accept_label = Some(label.into());
        self
    }

    #[must_use]
    pub fn modal(mut self, modal: bool) -> Self {
        self.modal = modal;
        self
    }

    #[must_use]
    pub fn current_folder(mut self, folder: impl Into<PathBuf>) -> Self {
        self.current_folder = Some(folder.into());
        self
    }

    #[must_use]
    pub fn file(mut self, name: impl Into<PathBuf>) -> Self {
        self.files.push(name.into());
        self
    }

    #[must_use]
    pub fn files<I, P>(mut self, files: I) -> Self
    where
        I: IntoIterator<Item = P>,
        P: Into<PathBuf>,
    {
        self.files.extend(files.into_iter().map(Into::into));
        self
    }

    #[must_use]
    pub fn choice(mut self, choice: PortalFileChoice) -> Self {
        self.choices.push(choice);
        self
    }
}

/// Complete response from `org.freedesktop.portal.FileChooser.{OpenFile, SaveFile, SaveFiles}`.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PortalFileChooserResult {
    /// Selected URIs (empty when the user cancelled the dialog).
    pub uris: Vec<String>,
    /// Selected `(choice_id, selected_value)` pairs for any requested [`PortalFileChoice`]s.
    pub choices: Vec<(String, String)>,
    /// Active filter selected by the user, if returned by the portal.
    pub current_filter: Option<PortalFileFilter>,
    /// Whether the user requested writable access (`OpenFile` read-only toggle), if reported.
    pub writable: Option<bool>,
}

impl PortalFileChooserResult {
    /// Returns `true` when the dialog was cancelled (no URIs selected).
    #[inline]
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.uris.is_empty()
    }

    /// Decodes every local `file://` URI in [`Self::uris`] into a [`PathBuf`].
    #[must_use]
    pub fn file_paths(&self) -> Vec<PathBuf> {
        self.uris
            .iter()
            .filter_map(|u| file_uri_to_path(u))
            .collect()
    }

    /// Looks up the selected value for a [`PortalFileChoice`] by `id`.
    #[must_use]
    pub fn choice(&self, id: &str) -> Option<&str> {
        self.choices
            .iter()
            .find(|(k, _)| k == id)
            .map(|(_, v)| v.as_str())
    }

    /// Looks up a checkbox [`PortalFileChoice`] value (`"true"` / `"false"`) by `id`.
    #[must_use]
    pub fn choice_bool(&self, id: &str) -> Option<bool> {
        match self.choice(id)? {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        }
    }
}

bitflags::bitflags! {
    /// Bitmask for `org.freedesktop.portal.Inhibit.Inhibit`.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub struct PortalInhibitFlags: u32 {
        const LOGOUT = 1;
        const USER_SWITCH = 2;
        const SUSPEND = 4;
        const IDLE = 8;
    }
}

/// Options for [`PortalClient::request_background`](super::PortalClient::request_background).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PortalBackgroundOptions {
    pub parent_window: String,
    pub reason: Option<String>,
    pub autostart: bool,
    pub commandline: Vec<String>,
    pub dbus_activatable: bool,
}

impl PortalBackgroundOptions {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn reason(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }

    #[must_use]
    pub fn autostart(mut self, autostart: bool) -> Self {
        self.autostart = autostart;
        self
    }

    #[must_use]
    pub fn commandline(mut self, argv: Vec<String>) -> Self {
        self.commandline = argv;
        self
    }

    #[must_use]
    pub fn dbus_activatable(mut self, activatable: bool) -> Self {
        self.dbus_activatable = activatable;
        self
    }
}

/// Result returned inside [`PortalReply::Background`] for
/// [`PortalClient::request_background`](super::PortalClient::request_background).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PortalBackgroundResult {
    pub background: bool,
    pub autostart: bool,
}

bitflags::bitflags! {
    /// Source types for `org.freedesktop.portal.ScreenCast.SelectSources`.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub struct PortalScreenCastSourceType: u32 {
        const MONITOR = 1;
        const WINDOW = 2;
        const VIRTUAL = 4;
    }
}

/// Cursor embedding mode for `org.freedesktop.portal.ScreenCast`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PortalScreenCastCursorMode {
    Hidden = 1,
    #[default]
    Embedded = 2,
    Metadata = 4,
}

impl PortalScreenCastCursorMode {
    #[inline]
    #[must_use]
    pub const fn bit(self) -> u32 {
        self as u32
    }
}

/// Persistence mode for `org.freedesktop.portal.ScreenCast.SelectSources` (portal v4+).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PortalPersistMode {
    /// Do not persist selection (`0`, default).
    #[default]
    DoNot = 0,
    /// Permissions persist while the application is running (`1`).
    WhileRunning = 1,
    /// Permissions persist until explicitly revoked (`2`).
    UntilRevoked = 2,
}

/// Opaque single-use restore token returned by `org.freedesktop.portal.ScreenCast.Start`
/// (portal v4+) when persistence is granted.
///
/// WayWi never stores or persists restore tokens on disk; applications are responsible for
/// storing the token securely and replacing it with the newly issued token returned on each
/// subsequent `Start`.
///
/// Redacted in [`fmt::Debug`] output, zeroized on drop via [`waywi_core::SecretString`], and
/// intentionally does not implement [`fmt::Display`] to prevent accidental credential leakage.
#[derive(Clone, PartialEq, Eq)]
pub struct PortalRestoreToken(waywi_core::SecretString);

impl PortalRestoreToken {
    /// Wraps a restore token string previously issued by the portal.
    #[must_use]
    pub fn new(token: impl Into<String>) -> Self {
        Self(waywi_core::SecretString::new(token))
    }

    /// Returns the raw token string for secure application-side storage.
    #[inline]
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.expose_secret()
    }

    /// Returns `true` if the token string is empty.
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Consumes this wrapper and returns the inner token string.
    #[inline]
    #[must_use]
    pub fn into_inner(self) -> String {
        self.0.expose_secret().to_owned()
    }
}

impl From<String> for PortalRestoreToken {
    fn from(value: String) -> Self {
        Self(waywi_core::SecretString::new(value))
    }
}

impl From<&str> for PortalRestoreToken {
    fn from(value: &str) -> Self {
        Self(waywi_core::SecretString::new(value))
    }
}

impl fmt::Debug for PortalRestoreToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PortalRestoreToken(<redacted>)")
    }
}

/// Capabilities advertised by `org.freedesktop.portal.ScreenCast` properties.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PortalScreenCastCapabilities {
    /// Portal interface version (`1..=5`; `0` if unreported).
    pub version: u32,
    /// Supported capture source types (`AvailableSourceTypes`).
    pub source_types: PortalScreenCastSourceType,
    /// Supported cursor modes bitmask (`AvailableCursorModes`: `1=Hidden`, `2=Embedded`, `4=Metadata`).
    pub cursor_modes: u32,
}

impl PortalScreenCastCapabilities {
    /// Returns `true` when `mode` is advertised in `AvailableCursorModes`.
    #[inline]
    #[must_use]
    pub const fn supports_cursor_mode(&self, mode: PortalScreenCastCursorMode) -> bool {
        (self.cursor_modes & mode.bit()) != 0
    }

    /// Returns `true` when `persist_mode` and `restore_token` are supported (`version >= 4`).
    #[inline]
    #[must_use]
    pub const fn supports_persistence(&self) -> bool {
        self.version >= 4
    }
}

/// Options for [`PortalClient::screencast_start`](super::PortalClient::screencast_start).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalScreenCastOptions {
    pub parent_window: String,
    pub types: PortalScreenCastSourceType,
    pub multiple: bool,
    pub cursor_mode: PortalScreenCastCursorMode,
    /// Persistence mode requested on portal v4+ (ignored automatically on older portals).
    pub persist_mode: PortalPersistMode,
    /// Optional single-use restore token from a previous session (portal v4+).
    pub restore_token: Option<PortalRestoreToken>,
}

impl Default for PortalScreenCastOptions {
    fn default() -> Self {
        Self {
            parent_window: String::new(),
            types: PortalScreenCastSourceType::MONITOR | PortalScreenCastSourceType::WINDOW,
            multiple: false,
            cursor_mode: PortalScreenCastCursorMode::Embedded,
            persist_mode: PortalPersistMode::DoNot,
            restore_token: None,
        }
    }
}

impl PortalScreenCastOptions {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn parent_window(mut self, window: impl Into<String>) -> Self {
        self.parent_window = window.into();
        self
    }

    #[must_use]
    pub fn types(mut self, types: PortalScreenCastSourceType) -> Self {
        self.types = types;
        self
    }

    #[must_use]
    pub fn multiple(mut self, multiple: bool) -> Self {
        self.multiple = multiple;
        self
    }

    #[must_use]
    pub fn cursor_mode(mut self, cursor_mode: PortalScreenCastCursorMode) -> Self {
        self.cursor_mode = cursor_mode;
        self
    }

    #[must_use]
    pub fn persist_mode(mut self, persist_mode: PortalPersistMode) -> Self {
        self.persist_mode = persist_mode;
        self
    }

    #[must_use]
    pub fn restore_token(mut self, token: impl Into<PortalRestoreToken>) -> Self {
        self.restore_token = Some(token.into());
        self
    }
}

/// A single PipeWire video stream granted by `org.freedesktop.portal.ScreenCast`.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PortalScreenCastStream {
    /// PipeWire node ID for the stream.
    pub node_id: u32,
    /// Opaque session-local stream identifier (portal v3+, stable across restored sessions).
    pub id: Option<String>,
    /// Bit value indicating stream source type (`1=MONITOR`, `2=WINDOW`, `4=VIRTUAL`).
    pub source_type: Option<u32>,
    /// Logical stream size `(width, height)` in pixels, if provided by the portal.
    pub size: Option<(i32, i32)>,
    /// Logical stream origin `(x, y)` in compositor coordinates, if provided by the portal.
    pub position: Option<(i32, i32)>,
    /// Optional libei region mapping identifier for RemoteDesktop correlation (portal v5+).
    pub mapping_id: Option<String>,
}

/// Active ScreenCast session descriptor returned inside [`PortalReply::ScreenCast`].
///
/// Applications must call [`PortalClient::close_session`](super::PortalClient::close_session)
/// with [`Self::session_handle`] once screen sharing finishes. When [`Self::restore_token`] is
/// `Some`, replace any previously stored token because portal restore tokens are single-use.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PortalScreenCastResult {
    /// Portal session object path (pass to [`PortalClient::close_session`](super::PortalClient::close_session) when done).
    pub session_handle: String,
    pub streams: Vec<PortalScreenCastStream>,
    /// Single-use restore token issued by portal v4+ when persistence is granted.
    pub restore_token: Option<PortalRestoreToken>,
}

/// Typed asynchronous reply returned inside
/// `DbusActionReply::Portal` on
/// `Dbus::action_results` when a portal `Request` action
/// completes.
///
/// User cancellation is represented as `None` (or an empty `Vec` for file pickers) rather than an
/// error; portal failures and timeouts are reported via
/// `DbusActionResult::error`.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub enum PortalReply {
    /// Outcome of a `Screenshot.Screenshot` request (`None` if cancelled).
    Screenshot(Option<String>),
    /// Outcome of a `Screenshot.PickColor` request (`None` if cancelled).
    Color(Option<PortalAccentColor>),
    /// Outcome of a `FileChooser.{OpenFile, SaveFile, SaveFiles}` request
    /// (`result.is_cancelled()` when cancelled).
    Files(PortalFileChooserResult),
    /// Outcome of a `Background.RequestBackground` request (`None` if cancelled).
    Background(Option<PortalBackgroundResult>),
    /// Outcome of a `ScreenCast` handshake (`None` if cancelled).
    ScreenCast(Option<PortalScreenCastResult>),
    /// Outcome of a `Wallpaper.SetWallpaperURI` / `SetWallpaperFile` request (`false` if cancelled).
    Wallpaper(bool),
    /// Outcome of an `Account.GetUserInformation` request (`None` if cancelled).
    UserInfo(Option<PortalUserInfo>),
}

impl From<PortalReply> for super::super::client::DbusActionReply {
    fn from(reply: PortalReply) -> Self {
        Self::Portal(Box::new(reply))
    }
}

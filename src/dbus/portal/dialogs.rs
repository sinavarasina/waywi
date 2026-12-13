use std::collections::HashMap;
use std::fs::File;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use zbus::zvariant::{Fd, OwnedObjectPath, OwnedValue, Value};

use crate::error::{Result, WaywiError};

use super::super::client::{
    DBUS_FAST_TIMEOUT, DBUS_PORTAL_INTERACTIVE_TIMEOUT, DBUS_SLOW_TIMEOUT, DbusActionLane,
    LaneActionSpec, validate_object_path,
};
use super::super::types::DbusBus;
use super::super::zvariant_helpers::{dict_bool, dict_str, dict_str_vec, unwrap_value};
use super::request::{call_portal_request, next_portal_token};
use super::settings::value_as_accent_color;
use super::types::{
    PortalAccountOptions, PortalBackgroundOptions, PortalBackgroundResult, PortalFileChoice,
    PortalFileChooserOptions, PortalFileChooserResult, PortalFileFilter, PortalInhibitFlags,
    PortalOpenUriOptions, PortalReply, PortalSaveFilesOptions, PortalScreenshotOptions,
    PortalUserInfo, PortalWallpaperOptions,
};
use super::{
    PORTAL_ACCOUNT_IFACE, PORTAL_BACKGROUND_IFACE, PORTAL_DEST, PORTAL_FILE_CHOOSER_IFACE,
    PORTAL_INHIBIT_IFACE, PORTAL_OPEN_URI_IFACE, PORTAL_PATH, PORTAL_REQUEST_IFACE,
    PORTAL_SCREENSHOT_IFACE, PORTAL_SESSION_IFACE, PORTAL_TRASH_IFACE, PORTAL_WALLPAPER_IFACE,
    PortalClient,
};

impl PortalClient<'_> {
    /// Opens an external URI (e.g. `https://...`, `mailto:...`) via
    /// `org.freedesktop.portal.OpenURI.OpenURI` asynchronously on [`DbusActionLane::Portal`].
    ///
    /// Subscribe to [`Dbus::action_results`](super::super::Dbus::action_results) to observe
    /// completion (`DbusActionReply::Unit`) or errors.
    pub fn open_uri(&self, uri: &str, options: &PortalOpenUriOptions) -> Result<()> {
        if uri.trim().is_empty() {
            return Err(WaywiError::DbusError(
                "Portal OpenURI cannot be empty".into(),
            ));
        }
        let uri_owned = uri.to_owned();
        let target = uri_owned.clone();
        let opts = options.clone();
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::Portal,
                DbusBus::Session,
                "portal.OpenURI.OpenURI",
                target,
            )
            .with_timeout(DBUS_SLOW_TIMEOUT),
            move |conn| async move {
                call_portal_request(&conn, PORTAL_OPEN_URI_IFACE, "OpenURI", |token| {
                    let mut m: HashMap<&str, Value<'_>> = HashMap::new();
                    m.insert("handle_token", Value::from(token));
                    if opts.writable {
                        m.insert("writable", Value::from(true));
                    }
                    if opts.ask {
                        m.insert("ask", Value::from(true));
                    }
                    if let Some(ref tok) = opts.activation_token {
                        m.insert("activation_token", Value::from(tok.as_str()));
                    }
                    (opts.parent_window.as_str(), uri_owned.as_str(), m)
                })
                .await?;
                Ok(())
            },
        )
    }

    /// Opens a local file with the user's preferred handler via
    /// `org.freedesktop.portal.OpenURI.OpenFile` (passing an `O_RDONLY` file descriptor)
    /// asynchronously on [`DbusActionLane::Portal`].
    ///
    /// Unlike [`Self::open_file`] (`FileChooser.OpenFile`), this launches the file in an external
    /// handler rather than showing a file-selection dialog.
    pub fn open_file_uri(&self, path: &Path, options: &PortalOpenUriOptions) -> Result<()> {
        let file = File::open(path).map_err(|e| {
            WaywiError::DbusError(format!("OpenFile cannot open `{}`: {e}", path.display()))
        })?;
        let target = path.display().to_string();
        let opts = options.clone();
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::Portal,
                DbusBus::Session,
                "portal.OpenURI.OpenFile",
                target,
            )
            .with_timeout(DBUS_SLOW_TIMEOUT),
            move |conn| async move {
                let fd = Fd::from(&file);
                call_portal_request(&conn, PORTAL_OPEN_URI_IFACE, "OpenFile", |token| {
                    let mut m: HashMap<&str, Value<'_>> = HashMap::new();
                    m.insert("handle_token", Value::from(token));
                    if opts.writable {
                        m.insert("writable", Value::from(true));
                    }
                    if opts.ask {
                        m.insert("ask", Value::from(true));
                    }
                    if let Some(ref tok) = opts.activation_token {
                        m.insert("activation_token", Value::from(tok.as_str()));
                    }
                    (opts.parent_window.as_str(), fd, m)
                })
                .await?;
                Ok(())
            },
        )
    }

    /// Reveals a local file or directory in the user's file manager via
    /// `org.freedesktop.portal.OpenURI.OpenDirectory` asynchronously on [`DbusActionLane::Portal`].
    pub fn open_directory(&self, path: &Path, options: &PortalOpenUriOptions) -> Result<()> {
        let file = File::open(path).map_err(|e| {
            WaywiError::DbusError(format!(
                "OpenDirectory cannot open `{}`: {e}",
                path.display()
            ))
        })?;
        let target = path.display().to_string();
        let opts = options.clone();
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::Portal,
                DbusBus::Session,
                "portal.OpenURI.OpenDirectory",
                target,
            )
            .with_timeout(DBUS_SLOW_TIMEOUT),
            move |conn| async move {
                let fd = Fd::from(&file);
                call_portal_request(&conn, PORTAL_OPEN_URI_IFACE, "OpenDirectory", |token| {
                    let mut m: HashMap<&str, Value<'_>> = HashMap::new();
                    m.insert("handle_token", Value::from(token));
                    if let Some(ref tok) = opts.activation_token {
                        m.insert("activation_token", Value::from(tok.as_str()));
                    }
                    (opts.parent_window.as_str(), fd, m)
                })
                .await?;
                Ok(())
            },
        )
    }

    /// Captures a screenshot via `org.freedesktop.portal.Screenshot.Screenshot` asynchronously on
    /// [`DbusActionLane::Portal`].
    ///
    /// Subscribe to [`Dbus::action_results`](super::super::Dbus::action_results) to receive
    /// [`DbusActionReply::Portal`](super::super::DbusActionReply::Portal) containing
    /// [`PortalReply::Screenshot`] (`Some(uri)` on success, `None` if cancelled). Concurrent
    /// duplicate requests while a screenshot dialog is already active are deduplicated silently.
    pub fn screenshot(&self, options: &PortalScreenshotOptions) -> Result<()> {
        let opts = options.clone();
        let target = opts.parent_window.clone();
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::Portal,
                DbusBus::Session,
                "portal.Screenshot.Screenshot",
                target,
            )
            .with_dedup("portal.Screenshot.Screenshot")
            .with_timeout(DBUS_PORTAL_INTERACTIVE_TIMEOUT),
            move |conn| async move {
                let Some(results) =
                    call_portal_request(&conn, PORTAL_SCREENSHOT_IFACE, "Screenshot", |token| {
                        let mut m: HashMap<&str, Value<'_>> = HashMap::new();
                        m.insert("handle_token", Value::from(token));
                        m.insert("modal", Value::from(opts.modal));
                        m.insert("interactive", Value::from(opts.interactive));
                        (opts.parent_window.as_str(), m)
                    })
                    .await?
                else {
                    return Ok(PortalReply::Screenshot(None));
                };
                Ok(PortalReply::Screenshot(dict_str(&results, "uri")))
            },
        )
    }

    /// Launches the compositor's interactive color picker via
    /// `org.freedesktop.portal.Screenshot.PickColor` asynchronously on [`DbusActionLane::Portal`].
    ///
    /// Subscribe to [`Dbus::action_results`](super::super::Dbus::action_results) to receive
    /// [`PortalReply::Color`] (`None` if cancelled). Concurrent duplicate requests are
    /// deduplicated silently.
    pub fn pick_color(&self, parent_window: &str) -> Result<()> {
        let parent = parent_window.to_owned();
        let target = parent.clone();
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::Portal,
                DbusBus::Session,
                "portal.Screenshot.PickColor",
                target,
            )
            .with_dedup("portal.Screenshot.PickColor")
            .with_timeout(DBUS_PORTAL_INTERACTIVE_TIMEOUT),
            move |conn| async move {
                let Some(results) =
                    call_portal_request(&conn, PORTAL_SCREENSHOT_IFACE, "PickColor", |token| {
                        let mut m: HashMap<&str, Value<'_>> = HashMap::new();
                        m.insert("handle_token", Value::from(token));
                        (parent.as_str(), m)
                    })
                    .await?
                else {
                    return Ok(PortalReply::Color(None));
                };
                Ok(PortalReply::Color(
                    results.get("color").and_then(|v| value_as_accent_color(v)),
                ))
            },
        )
    }

    /// Opens the desktop file picker via `org.freedesktop.portal.FileChooser.OpenFile`
    /// asynchronously on [`DbusActionLane::Portal`].
    ///
    /// Subscribe to [`Dbus::action_results`](super::super::Dbus::action_results) to receive
    /// [`PortalReply::Files`] (empty if cancelled). Concurrent duplicate requests are deduplicated
    /// silently.
    ///
    /// Unlike [`Self::open_file_uri`] (`OpenURI.OpenFile`), this opens an interactive file
    /// selection dialog rather than launching an existing path in an external app.
    pub fn open_file(&self, options: &PortalFileChooserOptions) -> Result<()> {
        self.run_file_chooser("OpenFile", options)
    }

    /// Opens the desktop save-file dialog via `org.freedesktop.portal.FileChooser.SaveFile`
    /// asynchronously on [`DbusActionLane::Portal`].
    ///
    /// Subscribe to [`Dbus::action_results`](super::super::Dbus::action_results) to receive
    /// [`PortalReply::Files`] (`result.is_cancelled()` when cancelled). Concurrent duplicate
    /// requests are deduplicated silently.
    pub fn save_file(&self, options: &PortalFileChooserOptions) -> Result<()> {
        self.run_file_chooser("SaveFile", options)
    }

    /// Opens the desktop multi-file save dialog via `org.freedesktop.portal.FileChooser.SaveFiles`
    /// asynchronously on [`DbusActionLane::Portal`].
    ///
    /// Subscribe to [`Dbus::action_results`](super::super::Dbus::action_results) to receive
    /// [`PortalReply::Files`] (`result.is_cancelled()` when cancelled).
    pub fn save_files(&self, options: &PortalSaveFilesOptions) -> Result<()> {
        let opts = options.clone();
        let target = opts.title.clone();
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::Portal,
                DbusBus::Session,
                "portal.FileChooser.SaveFiles",
                target,
            )
            .with_dedup("portal.FileChooser.SaveFiles")
            .with_timeout(DBUS_PORTAL_INTERACTIVE_TIMEOUT),
            move |conn| async move {
                let Some(results) =
                    call_portal_request(&conn, PORTAL_FILE_CHOOSER_IFACE, "SaveFiles", |token| {
                        let mut m: HashMap<&str, Value<'_>> = HashMap::new();
                        m.insert("handle_token", Value::from(token));
                        m.insert("modal", Value::from(opts.modal));
                        if let Some(ref lbl) = opts.accept_label {
                            m.insert("accept_label", Value::from(lbl.as_str()));
                        }
                        if let Some(ref folder) = opts.current_folder {
                            m.insert(
                                "current_folder",
                                Value::from(encode_nul_path(folder.as_os_str().as_bytes())),
                            );
                        }
                        if !opts.files.is_empty() {
                            let encoded_files: Vec<Vec<u8>> = opts
                                .files
                                .iter()
                                .map(|p| encode_nul_path(p.as_os_str().as_bytes()))
                                .collect();
                            m.insert("files", Value::from(encoded_files));
                        }
                        if !opts.choices.is_empty() {
                            m.insert("choices", Value::from(encode_portal_choices(&opts.choices)));
                        }
                        (opts.parent_window.as_str(), opts.title.as_str(), m)
                    })
                    .await?
                else {
                    return Ok(PortalReply::Files(PortalFileChooserResult::default()));
                };
                Ok(PortalReply::Files(parse_file_chooser_result(&results)))
            },
        )
    }

    fn run_file_chooser(
        &self,
        method: &'static str,
        options: &PortalFileChooserOptions,
    ) -> Result<()> {
        let opts = options.clone();
        let op = format!("portal.FileChooser.{method}");
        let target = opts.title.clone();
        self.0.submit_lane_action(
            LaneActionSpec::fast(DbusActionLane::Portal, DbusBus::Session, op.clone(), target)
                .with_dedup(op)
                .with_timeout(DBUS_PORTAL_INTERACTIVE_TIMEOUT),
            move |conn| async move {
                let Some(results) =
                    call_portal_request(&conn, PORTAL_FILE_CHOOSER_IFACE, method, |token| {
                        let mut m: HashMap<&str, Value<'_>> = HashMap::new();
                        m.insert("handle_token", Value::from(token));
                        m.insert("modal", Value::from(opts.modal));
                        if method == "OpenFile" {
                            m.insert("multiple", Value::from(opts.multiple));
                            m.insert("directory", Value::from(opts.directory));
                        }
                        if let Some(ref lbl) = opts.accept_label {
                            m.insert("accept_label", Value::from(lbl.as_str()));
                        }
                        if let Some(ref name) = opts.current_name {
                            m.insert("current_name", Value::from(name.as_str()));
                        }
                        if let Some(ref folder) = opts.current_folder {
                            m.insert(
                                "current_folder",
                                Value::from(encode_nul_path(folder.as_bytes())),
                            );
                        }
                        if method == "SaveFile"
                            && let Some(ref file) = opts.current_file
                        {
                            m.insert(
                                "current_file",
                                Value::from(encode_nul_path(file.as_os_str().as_bytes())),
                            );
                        }
                        if !opts.filters.is_empty() {
                            let encoded: Vec<(String, Vec<(u32, String)>)> =
                                opts.filters.iter().map(encode_portal_filter).collect();
                            m.insert("filters", Value::from(encoded));
                        }
                        if let Some(ref cur_filter) = opts.current_filter {
                            m.insert(
                                "current_filter",
                                Value::from(encode_portal_filter(cur_filter)),
                            );
                        }
                        if !opts.choices.is_empty() {
                            m.insert("choices", Value::from(encode_portal_choices(&opts.choices)));
                        }
                        (opts.parent_window.as_str(), opts.title.as_str(), m)
                    })
                    .await?
                else {
                    return Ok(PortalReply::Files(PortalFileChooserResult::default()));
                };
                Ok(PortalReply::Files(parse_file_chooser_result(&results)))
            },
        )
    }

    /// Acquires a desktop session inhibitor via `org.freedesktop.portal.Inhibit.Inhibit` and
    /// returns the request handle object path (pass to [`Self::close_request`] to release).
    pub fn inhibit_blocking(
        &self,
        parent_window: &str,
        flags: PortalInhibitFlags,
        reason: &str,
    ) -> Result<String> {
        let conn = self.0.async_connection(DbusBus::Session)?;
        let parent = parent_window.to_owned();
        let reason_owned = reason.to_owned();
        self.0
            .block_on_with_timeout(DBUS_FAST_TIMEOUT, "portal.Inhibit", async move {
                let token = next_portal_token("inhibit");
                let mut m: HashMap<&str, Value<'_>> = HashMap::new();
                m.insert("handle_token", Value::from(token.as_str()));
                if !reason_owned.is_empty() {
                    m.insert("reason", Value::from(reason_owned.as_str()));
                }
                let reply = conn
                    .call_method(
                        Some(PORTAL_DEST),
                        PORTAL_PATH,
                        Some(PORTAL_INHIBIT_IFACE),
                        "Inhibit",
                        &(parent.as_str(), flags.bits(), m),
                    )
                    .await
                    .map_err(|e| WaywiError::DbusError(format!("portal Inhibit failed: {e}")))?;
                let req_path: OwnedObjectPath = reply
                    .body()
                    .deserialize()
                    .map_err(|e| WaywiError::DbusError(e.to_string()))?;
                Ok(req_path.to_string())
            })
    }

    /// Closes an active portal `org.freedesktop.portal.Request` handle (such as an inhibitor from
    /// [`Self::inhibit_blocking`] or an open dialog).
    ///
    /// Dispatched on [`DbusActionLane::Desktop`] so cancellation is never blocked behind an
    /// active interactive dialog on [`DbusActionLane::Portal`].
    pub fn close_request(&self, request_handle: &str) -> Result<()> {
        let path = validate_object_path(request_handle, "portal request handle")?;
        self.0.call_lane_method_unit(
            DbusActionLane::Desktop,
            DbusBus::Session,
            PORTAL_DEST,
            &path,
            PORTAL_REQUEST_IFACE,
            "Close",
        )
    }

    /// Closes an active portal `org.freedesktop.portal.Session` handle (such as a ScreenCast
    /// session returned in [`PortalReply::ScreenCast`]).
    ///
    /// Dispatched on [`DbusActionLane::Desktop`] so session teardown is never blocked behind
    /// [`DbusActionLane::Portal`].
    pub fn close_session(&self, session_handle: &str) -> Result<()> {
        let path = validate_object_path(session_handle, "portal session handle")?;
        self.0.call_lane_method_unit(
            DbusActionLane::Desktop,
            DbusBus::Session,
            PORTAL_DEST,
            &path,
            PORTAL_SESSION_IFACE,
            "Close",
        )
    }

    /// Moves a local file to the user's trash via `org.freedesktop.portal.Trash.TrashFile`,
    /// returning `true` on success (`result == 1`).
    pub fn trash_file_blocking(&self, path: &Path) -> Result<bool> {
        let file = File::open(path).map_err(|e| {
            WaywiError::DbusError(format!("TrashFile cannot open `{}`: {e}", path.display()))
        })?;
        let conn = self.0.async_connection(DbusBus::Session)?;
        self.0
            .block_on_with_timeout(DBUS_FAST_TIMEOUT, "portal.TrashFile", async move {
                let fd = Fd::from(&file);
                let reply = conn
                    .call_method(
                        Some(PORTAL_DEST),
                        PORTAL_PATH,
                        Some(PORTAL_TRASH_IFACE),
                        "TrashFile",
                        &(fd,),
                    )
                    .await
                    .map_err(|e| WaywiError::DbusError(format!("portal TrashFile failed: {e}")))?;
                let status: u32 = reply
                    .body()
                    .deserialize()
                    .map_err(|e| WaywiError::DbusError(e.to_string()))?;
                Ok(status == 1)
            })
    }

    /// Requests background execution / autostart permission via
    /// `org.freedesktop.portal.Background.RequestBackground` asynchronously on
    /// [`DbusActionLane::Portal`].
    ///
    /// Subscribe to [`Dbus::action_results`](super::super::Dbus::action_results) to receive
    /// [`PortalReply::Background`] (`None` if cancelled). Concurrent duplicate requests are
    /// deduplicated silently.
    pub fn request_background(&self, options: &PortalBackgroundOptions) -> Result<()> {
        let opts = options.clone();
        let target = opts.parent_window.clone();
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::Portal,
                DbusBus::Session,
                "portal.Background.RequestBackground",
                target,
            )
            .with_dedup("portal.Background.RequestBackground")
            .with_timeout(DBUS_PORTAL_INTERACTIVE_TIMEOUT),
            move |conn| async move {
                let Some(results) = call_portal_request(
                    &conn,
                    PORTAL_BACKGROUND_IFACE,
                    "RequestBackground",
                    |token| {
                        let mut m: HashMap<&str, Value<'_>> = HashMap::new();
                        m.insert("handle_token", Value::from(token));
                        m.insert("autostart", Value::from(opts.autostart));
                        m.insert("dbus-activatable", Value::from(opts.dbus_activatable));
                        if let Some(ref reason) = opts.reason {
                            m.insert("reason", Value::from(reason.as_str()));
                        }
                        if !opts.commandline.is_empty() {
                            m.insert("commandline", Value::from(opts.commandline));
                        }
                        (opts.parent_window.as_str(), m)
                    },
                )
                .await?
                else {
                    return Ok(PortalReply::Background(None));
                };
                Ok(PortalReply::Background(Some(PortalBackgroundResult {
                    background: dict_bool(&results, "background").unwrap_or(false),
                    autostart: dict_bool(&results, "autostart").unwrap_or(false),
                })))
            },
        )
    }

    /// Requests the desktop environment to set the wallpaper from a URI via
    /// `org.freedesktop.portal.Wallpaper.SetWallpaperURI` asynchronously on
    /// [`DbusActionLane::Portal`].
    ///
    /// Subscribe to [`Dbus::action_results`](super::super::Dbus::action_results) to receive
    /// [`PortalReply::Wallpaper`] (`true` when accepted, `false` when cancelled).
    pub fn set_wallpaper_uri(&self, uri: &str, options: &PortalWallpaperOptions) -> Result<()> {
        if uri.trim().is_empty() {
            return Err(WaywiError::DbusError(
                "portal SetWallpaperURI called with empty URI".into(),
            ));
        }
        let uri_owned = uri.to_owned();
        let opts = options.clone();
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::Portal,
                DbusBus::Session,
                "portal.Wallpaper.SetWallpaperURI",
                uri_owned.clone(),
            )
            .with_dedup("portal.Wallpaper")
            .with_timeout(DBUS_PORTAL_INTERACTIVE_TIMEOUT),
            move |conn| async move {
                let confirmed = call_portal_request(
                    &conn,
                    PORTAL_WALLPAPER_IFACE,
                    "SetWallpaperURI",
                    |token| {
                        let mut m: HashMap<&str, Value<'_>> = HashMap::new();
                        m.insert("handle_token", Value::from(token));
                        m.insert("show-preview", Value::from(opts.show_preview));
                        m.insert("set-on", Value::from(opts.set_on.as_portal_str()));
                        (opts.parent_window.as_str(), uri_owned.as_str(), m)
                    },
                )
                .await?
                .is_some();
                Ok(PortalReply::Wallpaper(confirmed))
            },
        )
    }

    /// Requests the desktop environment to set the wallpaper from a local file path via
    /// `org.freedesktop.portal.Wallpaper.SetWallpaperFile` asynchronously on
    /// [`DbusActionLane::Portal`].
    pub fn set_wallpaper_file(&self, path: &Path, options: &PortalWallpaperOptions) -> Result<()> {
        let path_owned = path.to_path_buf();
        let target = path_owned.display().to_string();
        let opts = options.clone();
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::Portal,
                DbusBus::Session,
                "portal.Wallpaper.SetWallpaperFile",
                target,
            )
            .with_dedup("portal.Wallpaper")
            .with_timeout(DBUS_PORTAL_INTERACTIVE_TIMEOUT),
            move |conn| async move {
                let file = File::open(&path_owned).map_err(|e| {
                    WaywiError::DbusError(format!(
                        "SetWallpaperFile cannot open `{}`: {e}",
                        path_owned.display()
                    ))
                })?;
                let confirmed = call_portal_request(
                    &conn,
                    PORTAL_WALLPAPER_IFACE,
                    "SetWallpaperFile",
                    |token| {
                        let mut m: HashMap<&str, Value<'_>> = HashMap::new();
                        m.insert("handle_token", Value::from(token));
                        m.insert("show-preview", Value::from(opts.show_preview));
                        m.insert("set-on", Value::from(opts.set_on.as_portal_str()));
                        (opts.parent_window.as_str(), Fd::from(&file), m)
                    },
                )
                .await?
                .is_some();
                drop(file);
                Ok(PortalReply::Wallpaper(confirmed))
            },
        )
    }

    /// Queries sandbox-safe user profile details (`id`, `name`, `image`) via
    /// `org.freedesktop.portal.Account.GetUserInformation` asynchronously on
    /// [`DbusActionLane::Portal`].
    ///
    /// Subscribe to [`Dbus::action_results`](super::super::Dbus::action_results) to receive
    /// [`PortalReply::UserInfo`] (`None` if cancelled).
    pub fn get_user_information(&self, options: &PortalAccountOptions) -> Result<()> {
        let opts = options.clone();
        let target = opts.parent_window.clone();
        self.0.submit_lane_action(
            LaneActionSpec::fast(
                DbusActionLane::Portal,
                DbusBus::Session,
                "portal.Account.GetUserInformation",
                target,
            )
            .with_dedup("portal.Account.GetUserInformation")
            .with_timeout(DBUS_PORTAL_INTERACTIVE_TIMEOUT),
            move |conn| async move {
                let Some(results) = call_portal_request(
                    &conn,
                    PORTAL_ACCOUNT_IFACE,
                    "GetUserInformation",
                    |token| {
                        let mut m: HashMap<&str, Value<'_>> = HashMap::new();
                        m.insert("handle_token", Value::from(token));
                        if let Some(ref reason) = opts.reason {
                            m.insert("reason", Value::from(reason.as_str()));
                        }
                        (opts.parent_window.as_str(), m)
                    },
                )
                .await?
                else {
                    return Ok(PortalReply::UserInfo(None));
                };
                Ok(PortalReply::UserInfo(Some(PortalUserInfo {
                    id: dict_str(&results, "id").unwrap_or_default(),
                    name: dict_str(&results, "name").unwrap_or_default(),
                    image_uri: dict_str(&results, "image").filter(|s| !s.is_empty()),
                })))
            },
        )
    }
}

fn encode_nul_path(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len() + 1);
    out.extend_from_slice(raw);
    if out.last() != Some(&0) {
        out.push(0);
    }
    out
}

fn encode_portal_filter(filter: &PortalFileFilter) -> (String, Vec<(u32, String)>) {
    (filter.label.clone(), filter.patterns.clone())
}

type WirePortalChoice = (String, String, Vec<(String, String)>, String);

fn encode_portal_choices(choices: &[PortalFileChoice]) -> Vec<WirePortalChoice> {
    choices
        .iter()
        .map(|c| {
            (
                c.id.clone(),
                c.label.clone(),
                c.options.clone(),
                c.initial_selection.clone(),
            )
        })
        .collect()
}

fn parse_file_chooser_result(results: &HashMap<String, OwnedValue>) -> PortalFileChooserResult {
    let uris = dict_str_vec(results, "uris");
    let writable = dict_bool(results, "writable");
    let choices = results
        .get("choices")
        .map(|v| parse_portal_choices_reply(v))
        .unwrap_or_default();
    let current_filter = results
        .get("current_filter")
        .and_then(|v| parse_portal_filter_reply(v));
    PortalFileChooserResult {
        uris,
        choices,
        current_filter,
        writable,
    }
}

fn parse_portal_choices_reply(val: &Value<'_>) -> Vec<(String, String)> {
    let Value::Array(arr) = unwrap_value(val) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len());
    for elem in arr.iter() {
        let Value::Structure(st) = unwrap_value(elem) else {
            continue;
        };
        let fields = st.fields();
        if fields.len() != 2 {
            continue;
        }
        if let (Value::Str(k), Value::Str(v)) = (unwrap_value(&fields[0]), unwrap_value(&fields[1]))
        {
            out.push((k.to_string(), v.to_string()));
        }
    }
    out
}

fn parse_portal_filter_reply(val: &Value<'_>) -> Option<PortalFileFilter> {
    let Value::Structure(st) = unwrap_value(val) else {
        return None;
    };
    let fields = st.fields();
    if fields.len() != 2 {
        return None;
    }
    let Value::Str(label) = unwrap_value(&fields[0]) else {
        return None;
    };
    let Value::Array(pats) = unwrap_value(&fields[1]) else {
        return None;
    };
    let mut patterns = Vec::with_capacity(pats.len());
    for p in pats.iter() {
        let Value::Structure(pst) = unwrap_value(p) else {
            continue;
        };
        let pfields = pst.fields();
        if pfields.len() != 2 {
            continue;
        }
        if let (Value::U32(kind), Value::Str(pat)) =
            (unwrap_value(&pfields[0]), unwrap_value(&pfields[1]))
        {
            patterns.push((*kind, pat.to_string()));
        }
    }
    Some(PortalFileFilter {
        label: label.to_string(),
        patterns,
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::super::types::{
        PortalAccountOptions, PortalFileChoice, PortalFileChooserOptions, PortalFileFilter,
        PortalSaveFilesOptions, PortalWallpaperOptions, PortalWallpaperTarget,
    };
    use super::*;

    #[test]
    fn filter_and_file_chooser_builders_populate_fields_and_decode_replies() {
        let filter = PortalFileFilter::new("Images")
            .glob("*.png")
            .mime("image/webp");
        assert_eq!(filter.patterns.len(), 2);
        let chooser = PortalFileChooserOptions::new("Save As")
            .multiple(true)
            .current_file("/tmp/out.png")
            .filter(filter.clone())
            .current_filter(filter.clone())
            .choice(PortalFileChoice::checkbox("overwrite", "Overwrite", true))
            .choice(PortalFileChoice::dropdown(
                "encoding",
                "Encoding",
                vec![("utf8".into(), "UTF-8".into())],
                "utf8",
            ));
        assert!(chooser.multiple);
        assert_eq!(chooser.current_file, Some(PathBuf::from("/tmp/out.png")));
        assert_eq!(chooser.filters.len(), 1);
        assert_eq!(chooser.current_filter.as_ref(), Some(&filter));
        assert_eq!(chooser.choices.len(), 2);
        assert_eq!(encode_nul_path(b"/tmp/a"), b"/tmp/a\0");
        assert_eq!(encode_nul_path(b"/tmp/a\0"), b"/tmp/a\0");

        let save_many = PortalSaveFilesOptions::new("Export All")
            .current_folder("/tmp")
            .files(["a.png", "b.png"])
            .choice(PortalFileChoice::checkbox("compress", "Compress", false));
        assert_eq!(save_many.files.len(), 2);
        assert_eq!(save_many.choices.len(), 1);

        let mut raw_results: HashMap<String, OwnedValue> = HashMap::new();
        raw_results.insert(
            "uris".to_owned(),
            OwnedValue::try_from(Value::from(vec!["file:///tmp/my%20doc.png"])).unwrap(),
        );
        raw_results.insert("writable".to_owned(), OwnedValue::from(true));
        raw_results.insert(
            "choices".to_owned(),
            OwnedValue::try_from(Value::from(vec![
                ("overwrite", "true"),
                ("encoding", "utf8"),
            ]))
            .unwrap(),
        );
        raw_results.insert(
            "current_filter".to_owned(),
            OwnedValue::try_from(Value::from(encode_portal_filter(&filter))).unwrap(),
        );
        let decoded = parse_file_chooser_result(&raw_results);
        assert!(!decoded.is_cancelled());
        assert_eq!(decoded.writable, Some(true));
        assert_eq!(decoded.choice("encoding"), Some("utf8"));
        assert_eq!(decoded.choice_bool("overwrite"), Some(true));
        assert_eq!(decoded.current_filter, Some(filter));
        assert_eq!(decoded.file_paths(), vec![PathBuf::from("/tmp/my doc.png")]);
    }

    #[test]
    fn wallpaper_and_account_option_builders_match_portal_spec() {
        let wp = PortalWallpaperOptions::new()
            .parent_window("wayland:abc")
            .show_preview(true)
            .set_on(PortalWallpaperTarget::Both);
        assert_eq!(wp.parent_window, "wayland:abc");
        assert!(wp.show_preview);
        assert_eq!(wp.set_on.as_portal_str(), "both");
        assert_eq!(
            PortalWallpaperTarget::Background.as_portal_str(),
            "background"
        );
        assert_eq!(
            PortalWallpaperTarget::Lockscreen.as_portal_str(),
            "lockscreen"
        );

        let acct = PortalAccountOptions::new()
            .parent_window("wayland:def")
            .reason("Display profile in panel");
        assert_eq!(acct.parent_window, "wayland:def");
        assert_eq!(acct.reason.as_deref(), Some("Display profile in panel"));
    }
}

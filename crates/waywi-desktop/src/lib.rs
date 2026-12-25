//! XDG Base Directories, User Directories, Desktop Entry parser/launcher, Icon Theme resolver,
//! MIME associations, Thumbnails, Trash, and detached process spawning.

pub mod entry;
pub mod icons;
pub mod mime;
pub mod spawn;
pub mod thumbnails;
pub mod trash;
pub mod xdg;

pub use waywi_core::uri;

pub use self::entry::{
    DesktopAction, DesktopEntry, DesktopSearchMatch, LaunchOptions, default_application_dirs,
    filter_launcher_entries, find_desktop_entry, parse_desktop_entry, scan_desktop_entries,
    scan_desktop_entries_in, search_desktop_entries, search_desktop_entries_with_weights,
};
pub use self::icons::{
    IconThemeInfo, XdgIconLookup, default_icon_dirs, detect_active_icon_theme,
    parse_icon_theme_index, resolve_icon_path,
};
pub use self::mime::{MimeApps, MimeGlobs, guess_mime_from_filename};
pub use self::spawn::{SpawnOptions, spawn_detached, spawn_shell, spawn_with};
pub use self::thumbnails::{
    ThumbnailSize, resolve_thumbnail_path, resolve_thumbnail_path_in, thumbnail_cache_path,
    thumbnail_md5_hex,
};
pub use self::trash::{
    TrashItem, delete_trash_item, empty_trash, empty_trash_in, format_trashinfo, home_trash_dir,
    list_trash, list_trash_in, move_to_trash, move_to_trash_in, parse_trashinfo,
    restore_trash_item,
};
pub use self::xdg::{XdgBaseDirs, XdgUserDirs};
pub use waywi_core::desktop_app::DbusActivatableApp;
pub use waywi_core::uri::{
    file_uri_to_path, parse_file_uri_list, parse_uri_list, path_to_file_uri,
};

//! Freedesktop Trash Specification v1.0 (`$XDG_DATA_HOME/Trash`) support.
//!
//! Provides pure `.trashinfo` parsing/formatting plus explicit synchronous (`# Blocking`)
//! filesystem operations (`list_trash`, `move_to_trash`, `restore_trash_item`, `delete_trash_item`,
//! `empty_trash`) designed to be called inside `ctx.spawn_blocking(...)` in interactive UIs.

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use waywi_core::error::{Result, WaywiError};

use super::uri::{percent_decode_bytes, percent_encode_os_str};
use super::xdg::XdgBaseDirs;

/// A single trashed entry parsed from `$XDG_DATA_HOME/Trash/info/<id>.trashinfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrashItem {
    /// Entry basename inside `Trash/files/<id>` (and `Trash/info/<id>.trashinfo`).
    pub id: String,
    /// Original filesystem path recorded in `.trashinfo`.
    pub original_path: PathBuf,
    /// Current path inside `Trash/files/<id>`.
    pub trashed_path: PathBuf,
    /// Metadata file path inside `Trash/info/<id>.trashinfo`.
    pub info_path: PathBuf,
    /// ISO-8601 deletion timestamp (`YYYY-MM-DDThh:mm:ss`) recorded in `.trashinfo`, if present.
    pub deletion_date: Option<String>,
}

/// Returns the user's home XDG Trash directory (`$XDG_DATA_HOME/Trash`), or `None` if neither
/// `$XDG_DATA_HOME` nor `$HOME` is available.
#[must_use]
pub fn home_trash_dir(base: &XdgBaseDirs) -> Option<PathBuf> {
    base.data_home.as_ref().map(|d| d.join("Trash"))
}

fn require_home_trash_dir() -> Result<PathBuf> {
    home_trash_dir(&XdgBaseDirs::from_env()).ok_or_else(|| {
        WaywiError::provider_unavailable(
            "cannot resolve XDG Trash directory: XDG_DATA_HOME and HOME are unset",
        )
    })
}

/// Parses a Freedesktop `.trashinfo` file body into `(original_path, deletion_date)`.
///
/// Relative `Path=` entries are resolved against the parent directory of `trash_dir` per the
/// Freedesktop Trash Specification v1.0.
#[must_use]
pub fn parse_trashinfo(contents: &str, trash_dir: &Path) -> Option<(PathBuf, Option<String>)> {
    let mut in_section = false;
    let mut raw_path: Option<&str> = None;
    let mut deletion_date: Option<String> = None;

    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_section = line == "[Trash Info]";
            continue;
        }
        if !in_section {
            continue;
        }
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "Path" if raw_path.is_none() => raw_path = Some(val.trim()),
            "DeletionDate" if deletion_date.is_none() => {
                let d = val.trim();
                if !d.is_empty() {
                    deletion_date = Some(d.to_owned());
                }
            }
            _ => {}
        }
    }

    let decoded = percent_decode_bytes(raw_path?.as_bytes())?;
    if decoded.is_empty() || decoded.contains(&0) {
        return None;
    }
    let parsed_path = PathBuf::from(OsString::from_vec(decoded));
    let original_path = if parsed_path.is_absolute() {
        parsed_path
    } else if let Some(topdir) = trash_dir.parent() {
        topdir.join(parsed_path)
    } else {
        parsed_path
    };
    Some((original_path, deletion_date))
}

/// Formats a Freedesktop `.trashinfo` file body for `original_path` and ISO-8601 `deletion_date`.
pub fn format_trashinfo(original_path: &Path, deletion_date: &str) -> Result<String> {
    if original_path.as_os_str().is_empty() {
        return Err(WaywiError::invalid_state(
            "trashinfo original path cannot be empty",
        ));
    }
    let encoded_path = percent_encode_os_str(original_path.as_os_str());
    Ok(format!(
        "[Trash Info]\nPath={encoded_path}\nDeletionDate={deletion_date}\n"
    ))
}

/// Lists all valid entries in the user's home XDG Trash directory (`$XDG_DATA_HOME/Trash`).
///
/// # Blocking
/// Performs synchronous filesystem I/O. In interactive UIs, run inside `ctx.spawn_blocking(...)`.
pub fn list_trash() -> Result<Vec<TrashItem>> {
    let dir = require_home_trash_dir()?;
    list_trash_in(&dir)
}

/// Lists all valid entries inside an explicit XDG Trash directory `trash_dir`.
///
/// # Blocking
/// Performs synchronous filesystem I/O. In interactive UIs, run inside `ctx.spawn_blocking(...)`.
pub fn list_trash_in(trash_dir: &Path) -> Result<Vec<TrashItem>> {
    let info_dir = trash_dir.join("info");
    let files_dir = trash_dir.join("files");
    let entries = match fs::read_dir(&info_dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(WaywiError::io(e)),
    };

    let mut out = Vec::new();
    for entry in entries.flatten() {
        let info_path = entry.path();
        let Some(file_name) = info_path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(id) = file_name.strip_suffix(".trashinfo") else {
            continue;
        };
        if id.is_empty() {
            continue;
        }
        let trashed_path = files_dir.join(id);
        if fs::symlink_metadata(&trashed_path).is_err() {
            continue;
        }
        let Ok(contents) = fs::read_to_string(&info_path) else {
            continue;
        };
        let Some((original_path, deletion_date)) = parse_trashinfo(&contents, trash_dir) else {
            continue;
        };
        out.push(TrashItem {
            id: id.to_owned(),
            original_path,
            trashed_path,
            info_path,
            deletion_date,
        });
    }
    out.sort_by(|a, b| {
        b.deletion_date
            .cmp(&a.deletion_date)
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(out)
}

/// Moves `path` into the user's home XDG Trash directory (`$XDG_DATA_HOME/Trash`) following the
/// atomic `.trashinfo` reservation protocol of the Freedesktop Trash Specification v1.0.
///
/// # Blocking
/// Performs synchronous filesystem I/O. In interactive UIs, run inside `ctx.spawn_blocking(...)`.
pub fn move_to_trash(path: &Path) -> Result<TrashItem> {
    let dir = require_home_trash_dir()?;
    move_to_trash_in(path, &dir)
}

/// Moves `path` into an explicit XDG Trash directory `trash_dir`.
///
/// # Blocking
/// Performs synchronous filesystem I/O. In interactive UIs, run inside `ctx.spawn_blocking(...)`.
pub fn move_to_trash_in(path: &Path, trash_dir: &Path) -> Result<TrashItem> {
    let original_path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map_err(WaywiError::io)?.join(path)
    };
    let meta = fs::symlink_metadata(&original_path).map_err(WaywiError::io)?;
    let base_name = original_path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty() && *n != "." && *n != "..")
        .ok_or_else(|| {
            WaywiError::invalid_state(format!(
                "cannot trash path without a valid file name: `{}`",
                original_path.display()
            ))
        })?;

    let info_dir = trash_dir.join("info");
    let files_dir = trash_dir.join("files");
    fs::create_dir_all(&info_dir).map_err(WaywiError::io)?;
    fs::create_dir_all(&files_dir).map_err(WaywiError::io)?;

    let deletion_date = utc_iso8601_now();
    let info_body = format_trashinfo(&original_path, &deletion_date)?;

    // Atomically reserve `<id>.trashinfo` with `O_CREAT | O_EXCL` per Trash Spec v1.0.
    let (id, info_path, mut info_file) = reserve_trashinfo_slot(&info_dir, base_name)?;
    if let Err(e) = info_file
        .write_all(info_body.as_bytes())
        .and_then(|()| info_file.sync_all())
    {
        drop(info_file);
        let _removed = fs::remove_file(&info_path);
        return Err(WaywiError::io(e));
    }
    drop(info_file);

    let trashed_path = files_dir.join(&id);
    if let Err(rename_err) = fs::rename(&original_path, &trashed_path) {
        // Cross-device rename (`EXDEV`) fallback: copy and remove original.
        if rename_err.raw_os_error() == Some(18) {
            if let Err(copy_err) = copy_and_remove(&original_path, &trashed_path, &meta) {
                let _removed = fs::remove_file(&info_path);
                return Err(copy_err);
            }
        } else {
            let _removed = fs::remove_file(&info_path);
            return Err(WaywiError::io(rename_err));
        }
    }

    Ok(TrashItem {
        id,
        original_path,
        trashed_path,
        info_path,
        deletion_date: Some(deletion_date),
    })
}

/// Restores `item` from trash back to [`TrashItem::original_path`].
///
/// When `overwrite` is `false`, returns an error if a file or directory already exists at
/// `item.original_path`.
///
/// # Blocking
/// Performs synchronous filesystem I/O. In interactive UIs, run inside `ctx.spawn_blocking(...)`.
pub fn restore_trash_item(item: &TrashItem, overwrite: bool) -> Result<PathBuf> {
    if !overwrite && fs::symlink_metadata(&item.original_path).is_ok() {
        return Err(WaywiError::invalid_state(format!(
            "destination already exists: `{}`",
            item.original_path.display()
        )));
    }
    if let Some(parent) = item.original_path.parent() {
        fs::create_dir_all(parent).map_err(WaywiError::io)?;
    }
    let meta = fs::symlink_metadata(&item.trashed_path).map_err(WaywiError::io)?;
    if overwrite && let Ok(existing) = fs::symlink_metadata(&item.original_path) {
        if existing.is_dir() && !existing.file_type().is_symlink() {
            fs::remove_dir_all(&item.original_path).map_err(WaywiError::io)?;
        } else {
            fs::remove_file(&item.original_path).map_err(WaywiError::io)?;
        }
    }
    if let Err(rename_err) = fs::rename(&item.trashed_path, &item.original_path) {
        if rename_err.raw_os_error() == Some(18) {
            copy_and_remove(&item.trashed_path, &item.original_path, &meta)?;
        } else {
            return Err(WaywiError::io(rename_err));
        }
    }
    let _removed = fs::remove_file(&item.info_path);
    Ok(item.original_path.clone())
}

/// Permanently deletes a single [`TrashItem`] (both its payload in `files/` and `.trashinfo`).
///
/// # Blocking
/// Performs synchronous filesystem I/O. In interactive UIs, run inside `ctx.spawn_blocking(...)`.
pub fn delete_trash_item(item: &TrashItem) -> Result<()> {
    if let Ok(meta) = fs::symlink_metadata(&item.trashed_path) {
        if meta.is_dir() && !meta.file_type().is_symlink() {
            fs::remove_dir_all(&item.trashed_path).map_err(WaywiError::io)?;
        } else {
            fs::remove_file(&item.trashed_path).map_err(WaywiError::io)?;
        }
    }
    if let Err(e) = fs::remove_file(&item.info_path)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        return Err(WaywiError::io(e));
    }
    Ok(())
}

/// Permanently empties the user's home XDG Trash directory (`$XDG_DATA_HOME/Trash`), returning
/// the number of deleted entries.
///
/// # Blocking
/// Performs synchronous filesystem I/O. In interactive UIs, run inside `ctx.spawn_blocking(...)`.
pub fn empty_trash() -> Result<usize> {
    let dir = require_home_trash_dir()?;
    empty_trash_in(&dir)
}

/// Permanently empties an explicit XDG Trash directory `trash_dir`, returning the number of
/// deleted entries.
///
/// # Blocking
/// Performs synchronous filesystem I/O. In interactive UIs, run inside `ctx.spawn_blocking(...)`.
pub fn empty_trash_in(trash_dir: &Path) -> Result<usize> {
    let items = list_trash_in(trash_dir)?;
    let count = items.len();
    for item in &items {
        delete_trash_item(item)?;
    }
    Ok(count)
}

fn reserve_trashinfo_slot(info_dir: &Path, base_name: &str) -> Result<(String, PathBuf, fs::File)> {
    let stem_ext = split_stem_ext(base_name);
    for attempt in 0u32..10_000 {
        let candidate_id = if attempt == 0 {
            base_name.to_owned()
        } else if let Some((stem, ext)) = stem_ext {
            format!("{stem}.{attempt}.{ext}")
        } else {
            format!("{base_name}.{attempt}")
        };
        let info_path = info_dir.join(format!("{candidate_id}.trashinfo"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&info_path)
        {
            Ok(file) => return Ok((candidate_id, info_path, file)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(WaywiError::io(e)),
        }
    }
    Err(WaywiError::invalid_state(format!(
        "exhausted trashinfo collision slots for `{base_name}`"
    )))
}

fn split_stem_ext(name: &str) -> Option<(&str, &str)> {
    let (stem, ext) = name.rsplit_once('.')?;
    if stem.is_empty() || ext.is_empty() {
        return None;
    }
    Some((stem, ext))
}

fn copy_and_remove(src: &Path, dst: &Path, meta: &fs::Metadata) -> Result<()> {
    if meta.file_type().is_symlink() {
        let target = fs::read_link(src).map_err(WaywiError::io)?;
        std::os::unix::fs::symlink(target, dst).map_err(WaywiError::io)?;
        fs::remove_file(src).map_err(WaywiError::io)?;
    } else if meta.is_dir() {
        copy_dir_recursive(src, dst)?;
        fs::remove_dir_all(src).map_err(WaywiError::io)?;
    } else {
        fs::copy(src, dst).map_err(WaywiError::io)?;
        fs::remove_file(src).map_err(WaywiError::io)?;
    }
    Ok(())
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst).map_err(WaywiError::io)?;
    for entry in fs::read_dir(src).map_err(WaywiError::io)? {
        let entry = entry.map_err(WaywiError::io)?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        let meta = fs::symlink_metadata(&from).map_err(WaywiError::io)?;
        if meta.file_type().is_symlink() {
            let target = fs::read_link(&from).map_err(WaywiError::io)?;
            std::os::unix::fs::symlink(target, &to).map_err(WaywiError::io)?;
        } else if meta.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else {
            fs::copy(&from, &to).map_err(WaywiError::io)?;
        }
    }
    Ok(())
}

/// Formats current UTC timestamp as ISO-8601 `YYYY-MM-DDThh:mm:ss` (pure safe arithmetic, 0 FFI).
fn utc_iso8601_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    format_unix_iso8601(secs)
}

fn format_unix_iso8601(unix_secs: i64) -> String {
    let days = unix_secs.div_euclid(86_400);
    let rem = unix_secs.rem_euclid(86_400);
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;
    let second = rem % 60;

    // Howard Hinnant's civil-from-days algorithm.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(month <= 2);

    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_formats_trashinfo_including_percent_encoding_and_relative_paths() {
        let formatted = format_trashinfo(
            Path::new("/home/u/My Docs/hello 100%.txt"),
            "2026-12-13T15:00:00",
        )
        .unwrap();
        assert_eq!(
            formatted,
            "[Trash Info]\nPath=/home/u/My%20Docs/hello%20100%25.txt\nDeletionDate=2026-12-13T15:00:00\n"
        );
        let (path, date) =
            parse_trashinfo(&formatted, Path::new("/home/u/.local/share/Trash")).unwrap();
        assert_eq!(path, PathBuf::from("/home/u/My Docs/hello 100%.txt"));
        assert_eq!(date.as_deref(), Some("2026-12-13T15:00:00"));

        let rel = "[Trash Info]\nPath=photos/pic%201.png\nDeletionDate=2026-01-02T03:04:05\n";
        let (rel_path, _) = parse_trashinfo(rel, Path::new("/mnt/usb/.Trash-1000")).unwrap();
        assert_eq!(rel_path, PathBuf::from("/mnt/usb/photos/pic 1.png"));
        assert_eq!(format_unix_iso8601(0), "1970-01-01T00:00:00");
        assert_eq!(format_unix_iso8601(1_765_638_000), "2025-12-13T15:00:00");
    }

    #[test]
    fn moves_lists_restores_and_empties_trash_with_collision_safety() {
        let base = std::env::temp_dir().join(format!("waywi-trash-test-{}", std::process::id()));
        let _removed = fs::remove_dir_all(&base);
        let work = base.join("work");
        let trash = base.join("Trash");
        fs::create_dir_all(&work).unwrap();

        let file_a = work.join("note.txt");
        fs::write(&file_a, b"first").unwrap();
        let item1 = move_to_trash_in(&file_a, &trash).unwrap();
        assert!(!file_a.exists());
        assert_eq!(item1.id, "note.txt");

        // Second file with the same name must get a collision-free id.
        fs::write(&file_a, b"second").unwrap();
        let item2 = move_to_trash_in(&file_a, &trash).unwrap();
        assert_eq!(item2.id, "note.1.txt");

        let listed = list_trash_in(&trash).unwrap();
        assert_eq!(listed.len(), 2);

        // Restore first item; second restore without overwrite must fail cleanly.
        restore_trash_item(&item1, false).unwrap();
        assert_eq!(fs::read(&file_a).unwrap(), b"first");
        assert!(restore_trash_item(&item2, false).is_err());

        // Overwrite restore succeeds and removes second item from trash.
        restore_trash_item(&item2, true).unwrap();
        assert_eq!(fs::read(&file_a).unwrap(), b"second");
        assert_eq!(list_trash_in(&trash).unwrap().len(), 0);

        // Re-trash and empty_trash_in cleans everything.
        move_to_trash_in(&file_a, &trash).unwrap();
        assert_eq!(empty_trash_in(&trash).unwrap(), 1);
        assert_eq!(list_trash_in(&trash).unwrap().len(), 0);

        let _removed = fs::remove_dir_all(&base);
    }
}

//! XDG `.desktop` directory scanning, `TryExec` / `OnlyShowIn` filtering, and terminal wrapping.

use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use super::DesktopEntry;
use super::parse::{LocalePreference, parse_desktop_entry_with_locale, split_exec_tokens};

pub fn filter_launcher_entries(entries: &[DesktopEntry]) -> Vec<&DesktopEntry> {
    if entries.is_empty() {
        return Vec::new();
    }
    let mut ctx = LauncherFilterContext::from_env();
    entries
        .iter()
        .filter(|entry| ctx.is_visible(entry))
        .collect()
}

/// Returns standard XDG application directories ordered from highest to lowest priority.
#[must_use]
pub fn default_application_dirs() -> Vec<PathBuf> {
    crate::xdg::XdgBaseDirs::from_env().application_dirs()
}

/// Scans standard XDG application directories and returns deduplicated `Type=Application` entries.
#[must_use]
pub fn scan_desktop_entries() -> Vec<DesktopEntry> {
    scan_desktop_entries_in(&default_application_dirs())
}

pub fn scan_desktop_entries_in(dirs: &[PathBuf]) -> Vec<DesktopEntry> {
    let locale = LocalePreference::from_env();
    let mut seen_ids = HashSet::new();
    let mut entries = Vec::new();
    for base in dirs {
        if !base.is_dir() {
            continue;
        }
        collect_dir_entries(base, base, &locale, &mut seen_ids, &mut entries);
    }
    let mut keyed: Vec<(String, DesktopEntry)> = entries
        .into_iter()
        .map(|entry| (entry.name.to_lowercase(), entry))
        .collect();
    keyed.sort_by(|a, b| a.0.cmp(&b.0));
    keyed.into_iter().map(|(_, entry)| entry).collect()
}

/// Finds a `.desktop` entry matching `id_or_wm_class` by desktop ID, basename, or `StartupWMClass`.
#[must_use]
pub fn find_desktop_entry(id_or_wm_class: &str) -> Option<DesktopEntry> {
    let needle = id_or_wm_class.trim();
    if needle.is_empty() {
        return None;
    }
    let locale = LocalePreference::from_env();
    let needle_with_ext = if needle.ends_with(".desktop") {
        needle.to_owned()
    } else {
        format!("{needle}.desktop")
    };
    let dirs = default_application_dirs();
    // Fast path for direct `<id>.desktop` lookup before walking subdirectories.
    for base in &dirs {
        let direct = base.join(&needle_with_ext);
        if let Ok(text) = fs::read_to_string(&direct)
            && let Some(entry) =
                parse_desktop_entry_with_locale(&text, &needle_with_ext, &direct, &locale)
        {
            return Some(entry);
        }
    }
    let mut seen_ids = HashSet::new();
    let mut wm_fallback: Option<DesktopEntry> = None;
    for base in &dirs {
        if !base.is_dir() {
            continue;
        }
        if let Some(exact) = find_in_dir(
            base,
            base,
            needle,
            &needle_with_ext,
            &locale,
            &mut seen_ids,
            &mut wm_fallback,
        ) {
            return Some(exact);
        }
    }
    wm_fallback
}

fn find_in_dir(
    root: &Path,
    dir: &Path,
    needle: &str,
    needle_with_ext: &str,
    locale: &LocalePreference,
    seen_ids: &mut HashSet<String>,
    wm_fallback: &mut Option<DesktopEntry>,
) -> Option<DesktopEntry> {
    let Ok(rd) = fs::read_dir(dir) else {
        return None;
    };
    for item in rd.flatten() {
        let path = item.path();
        if path.is_dir() {
            if let Some(found) = find_in_dir(
                root,
                &path,
                needle,
                needle_with_ext,
                locale,
                seen_ids,
                wm_fallback,
            ) {
                return Some(found);
            }
            continue;
        }
        if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
            continue;
        }
        let Ok(rel) = path.strip_prefix(root) else {
            continue;
        };
        let id = rel.to_string_lossy().replace('/', "-");
        if !seen_ids.insert(id.clone()) {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let Some(entry) = parse_desktop_entry_with_locale(&text, &id, &path, locale) else {
            continue;
        };
        if entry.id.eq_ignore_ascii_case(needle) || entry.id.eq_ignore_ascii_case(needle_with_ext) {
            return Some(entry);
        }
        if wm_fallback.is_none()
            && entry
                .startup_wm_class
                .as_deref()
                .is_some_and(|wm| wm.eq_ignore_ascii_case(needle))
        {
            *wm_fallback = Some(entry);
        }
    }
    None
}

fn collect_dir_entries(
    root: &Path,
    dir: &Path,
    locale: &LocalePreference,
    seen_ids: &mut HashSet<String>,
    out: &mut Vec<DesktopEntry>,
) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for item in rd.flatten() {
        let path = item.path();
        if path.is_dir() {
            collect_dir_entries(root, &path, locale, seen_ids, out);
            continue;
        }
        if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
            continue;
        }
        let Ok(rel) = path.strip_prefix(root) else {
            continue;
        };
        let id = rel.to_string_lossy().replace('/', "-");
        if !seen_ids.insert(id.clone()) {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        if let Some(entry) = parse_desktop_entry_with_locale(&text, &id, &path, locale) {
            out.push(entry);
        }
    }
}

pub(super) struct LauncherFilterContext {
    pub(super) active_desktops: Vec<String>,
    pub(super) path_dirs: Vec<PathBuf>,
    pub(super) exec_cache: HashMap<String, bool>,
}

impl LauncherFilterContext {
    pub(super) fn from_env() -> Self {
        let current_desktop = env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        let active_desktops = current_desktop
            .split(':')
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        Self {
            active_desktops,
            path_dirs: split_env_path(),
            exec_cache: HashMap::new(),
        }
    }

    pub(super) fn is_visible(&mut self, entry: &DesktopEntry) -> bool {
        if entry.no_display || entry.hidden {
            return false;
        }
        if !entry.only_show_in.is_empty()
            && !entry.only_show_in.iter().any(|d| {
                self.active_desktops
                    .iter()
                    .any(|cur| cur.eq_ignore_ascii_case(d))
            })
        {
            return false;
        }
        if entry.not_show_in.iter().any(|d| {
            self.active_desktops
                .iter()
                .any(|cur| cur.eq_ignore_ascii_case(d))
        }) {
            return false;
        }
        if let Some(ref try_exec) = entry.try_exec {
            let ok = if let Some(&cached) = self.exec_cache.get(try_exec) {
                cached
            } else {
                let found = find_executable_in_paths(try_exec, &self.path_dirs);
                self.exec_cache.insert(try_exec.clone(), found);
                found
            };
            if !ok {
                return false;
            }
        }
        true
    }
}

pub(super) fn split_env_path() -> Vec<PathBuf> {
    env::var_os("PATH")
        .map(|v| {
            env::split_paths(&v)
                .filter(|p| !p.as_os_str().is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && (meta.permissions().mode() & 0o111) != 0)
}

pub(super) fn find_executable_in_paths(program: &str, search_dirs: &[PathBuf]) -> bool {
    let trimmed = program.trim();
    if trimmed.is_empty() {
        return false;
    }
    let tokens = split_exec_tokens(trimmed);
    let Some(bin) = tokens.first() else {
        return false;
    };
    let bin_path = Path::new(bin);
    if bin.contains('/') {
        return is_executable_file(bin_path);
    }
    search_dirs
        .iter()
        .any(|dir| is_executable_file(&dir.join(bin_path)))
}

pub(super) fn detect_terminal_in(
    search_dirs: &[PathBuf],
    env_terminal: Option<&str>,
) -> Option<String> {
    const FALLBACK_TERMINALS: &[&str] = &[
        "footclient",
        "foot",
        "alacritty",
        "kitty",
        "wezterm",
        "ghostty",
        "gnome-terminal",
        "konsole",
        "xterm",
    ];

    if find_executable_in_paths("xdg-terminal-exec", search_dirs) {
        return Some("xdg-terminal-exec".to_owned());
    }
    if let Some(term) = env_terminal.map(str::trim).filter(|s| !s.is_empty())
        && find_executable_in_paths(term, search_dirs)
    {
        return Some(term.to_owned());
    }
    FALLBACK_TERMINALS
        .iter()
        .find(|&&term| find_executable_in_paths(term, search_dirs))
        .map(|&term| term.to_owned())
}

pub(super) fn wrap_terminal_argv(term_spec: &str, app_argv: Vec<String>) -> Option<Vec<String>> {
    let mut term_tokens = split_exec_tokens(term_spec);
    let bin = term_tokens.first()?.clone();
    let basename = Path::new(&bin)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(bin.as_str());

    match basename {
        "xdg-terminal-exec" => {}
        "wezterm" => {
            term_tokens.push("start".to_owned());
            term_tokens.push("--".to_owned());
        }
        "gnome-terminal" | "kgx" => {
            term_tokens.push("--".to_owned());
        }
        _ => {
            term_tokens.push("-e".to_owned());
        }
    }
    term_tokens.extend(app_argv);
    Some(term_tokens)
}

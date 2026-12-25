//! XDG Sound Theme discovery and resolution.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn xdg_sound_dirs_from_env() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(data_home) = std::env::var_os("XDG_DATA_HOME").filter(|s| !s.is_empty()) {
        dirs.push(PathBuf::from(data_home).join("sounds"));
    } else if let Some(home) = std::env::var_os("HOME").filter(|s| !s.is_empty()) {
        dirs.push(PathBuf::from(home).join(".local/share/sounds"));
    }
    let data_dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".to_owned());
    for entry in data_dirs.split(':').filter(|s| !s.is_empty()) {
        let candidate = PathBuf::from(entry).join("sounds");
        if !dirs.contains(&candidate) {
            dirs.push(candidate);
        }
    }
    dirs
}

/// Resolves a freedesktop sound theme name (e.g. `"message-new-instant"`, `"bell"`) into an
/// audio file path using `$XDG_DATA_HOME/sounds` and `$XDG_DATA_DIRS/sounds`.
#[must_use]
pub fn resolve_sound_theme_path(name: &str, theme_override: Option<&str>) -> Option<PathBuf> {
    resolve_sound_theme_path_in(name, theme_override, &default_sound_dirs())
}

/// Returns standard XDG sound theme base directories.
#[must_use]
pub fn default_sound_dirs() -> Vec<PathBuf> {
    xdg_sound_dirs_from_env()
}

/// Searches explicit sound theme directories for a sound name respecting `index.theme` inheritance.
#[must_use]
pub fn resolve_sound_theme_path_in(
    name: &str,
    theme_override: Option<&str>,
    sound_dirs: &[PathBuf],
) -> Option<PathBuf> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }
    let direct = Path::new(trimmed);
    if direct.is_absolute() && direct.is_file() {
        return Some(direct.to_path_buf());
    }

    let primary = theme_override
        .map(str::to_owned)
        .or_else(detect_active_sound_theme)
        .unwrap_or_else(|| "freedesktop".to_owned());
    let themes = build_sound_theme_chain(&primary, sound_dirs);
    let subdirs = ["stereo", "notifications", "actions", "alerts", ""];
    let exts: &[&str] = if cfg!(feature = "audio-playback") {
        &["oga", "ogg", "wav", "flac", "mp3"]
    } else {
        // Without `audio-playback` (`rodio`), only uncompressed WAV can be decoded natively.
        &["wav"]
    };

    let candidate_names = dash_fallback_names(trimmed);

    for cand_name in &candidate_names {
        for theme in &themes {
            for base in sound_dirs {
                let root = base.join(theme);
                if !root.is_dir() {
                    continue;
                }
                for sub in subdirs {
                    let dir = if sub.is_empty() {
                        root.clone()
                    } else {
                        let d = root.join(sub);
                        if !d.is_dir() {
                            continue;
                        }
                        d
                    };
                    for ext in exts {
                        let p = dir.join(format!("{cand_name}.{ext}"));
                        if p.is_file() {
                            return Some(p);
                        }
                    }
                }
            }
        }
    }
    None
}

fn detect_active_sound_theme() -> Option<String> {
    if let Ok(t) = env::var("XDG_SOUND_THEME")
        && !t.trim().is_empty()
    {
        return Some(t.trim().to_owned());
    }
    read_gtk_sound_theme()
}

fn build_sound_theme_chain(primary: &str, dirs: &[PathBuf]) -> Vec<String> {
    walk_theme_chain([primary, "freedesktop"], |name| {
        for base in dirs {
            let idx = base.join(name).join("index.theme");
            if let Ok(text) = fs::read_to_string(idx) {
                return ini_key(&text, "Inherits")
                    .map(|val| parse_csv_list(&val))
                    .unwrap_or_default();
            }
        }
        Vec::new()
    })
}

fn ini_key(text: &str, key_name: &str) -> Option<String> {
    for line in text.lines() {
        if let Some((k, v)) = line.trim().split_once('=')
            && k.trim() == key_name
        {
            let clean = v.trim().trim_matches('"');
            if !clean.is_empty() {
                return Some(clean.to_owned());
            }
        }
    }
    None
}

fn read_gtk_sound_theme() -> Option<String> {
    let cfg = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    for file in ["gtk-4.0/settings.ini", "gtk-3.0/settings.ini"] {
        if let Ok(text) = fs::read_to_string(cfg.join(file))
            && let Some(val) = ini_key(&text, "gtk-sound-theme-name")
        {
            return Some(val);
        }
    }
    None
}

fn parse_csv_list(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn dash_fallback_names(name: &str) -> Vec<String> {
    let mut out = vec![name.to_owned()];
    let mut cur = name;
    while let Some((prefix, _)) = cur.rsplit_once('-') {
        if prefix.is_empty() {
            break;
        }
        out.push(prefix.to_owned());
        cur = prefix;
    }
    out
}

fn walk_theme_chain<'a>(
    seeds: impl IntoIterator<Item = &'a str>,
    mut load_inherits: impl FnMut(&str) -> Vec<String>,
) -> Vec<String> {
    let mut queue: std::collections::VecDeque<String> =
        seeds.into_iter().map(str::to_owned).collect();
    let mut visited = std::collections::HashSet::new();
    let mut chain = Vec::new();
    while let Some(name) = queue.pop_front() {
        if name.is_empty() || !visited.insert(name.clone()) {
            continue;
        }
        for parent in load_inherits(&name) {
            if !visited.contains(&parent) {
                queue.push_back(parent);
            }
        }
        chain.push(name);
    }
    chain
}

//! Freedesktop `.desktop` file parser, locale matching, and `Exec=` field-code expansion.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::env;
use std::path::{Path, PathBuf};

use super::{DesktopAction, DesktopEntry};

pub(super) fn expand_exec_argv(
    raw: &str,
    name: &str,
    icon: Option<&str>,
    desktop_path: &Path,
) -> Option<Vec<String>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let tokens = split_exec_tokens(trimmed);
    let mut argv = Vec::with_capacity(tokens.len());
    for tok in tokens {
        match tok.as_str() {
            "%f" | "%F" | "%u" | "%U" | "%d" | "%D" | "%n" | "%N" | "%v" | "%m" => {}
            "%i" => {
                if let Some(ic) = icon
                    && !ic.is_empty()
                {
                    argv.push("--icon".to_owned());
                    argv.push(ic.to_owned());
                }
            }
            "%c" => argv.push(name.to_owned()),
            "%k" => argv.push(desktop_path.to_string_lossy().into_owned()),
            _ => argv.push(tok.replace("%%", "%")),
        }
    }
    if argv.is_empty() { None } else { Some(argv) }
}

pub(super) fn is_valid_dbus_well_known_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 255 || !name.contains('.') {
        return false;
    }
    name.split('.').all(|seg| {
        let mut bytes = seg.bytes();
        let Some(first) = bytes.next() else {
            return false;
        };
        if first.is_ascii_digit() {
            return false;
        }
        (first.is_ascii_alphabetic() || matches!(first, b'_' | b'-'))
            && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    })
}

pub(super) struct LocalePreference {
    short_locale: String,
    lang_only: String,
}

impl LocalePreference {
    pub(super) fn from_env() -> Self {
        let locale = env::var("LC_MESSAGES")
            .or_else(|_| env::var("LANG"))
            .unwrap_or_default();
        let short_locale = locale
            .split('.')
            .next()
            .unwrap_or("")
            .split('@')
            .next()
            .unwrap_or("")
            .to_owned();
        let lang_only = short_locale.split('_').next().unwrap_or("").to_owned();
        Self {
            short_locale,
            lang_only,
        }
    }
}

/// Parses `[Desktop Entry]` and `[Desktop Action ...]` sections into a [`DesktopEntry`],
/// returning `None` unless `Type=Application` and a non-empty `Name` are present.
#[must_use]
pub fn parse_desktop_entry(contents: &str, id: &str, path: &Path) -> Option<DesktopEntry> {
    let locale = LocalePreference::from_env();
    parse_desktop_entry_with_locale(contents, id, path, &locale)
}

pub(super) fn parse_desktop_entry_with_locale(
    contents: &str,
    id: &str,
    path: &Path,
    locale: &LocalePreference,
) -> Option<DesktopEntry> {
    enum Section {
        Other,
        Main,
        Action(String),
    }

    let mut section = Section::Other;
    let mut fields: HashMap<String, String> = HashMap::new();
    let mut action_fields: HashMap<String, HashMap<String, String>> = HashMap::new();
    let short_locale = locale.short_locale.as_str();
    let lang_only = locale.lang_only.as_str();

    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            if line == "[Desktop Entry]" {
                section = Section::Main;
            } else if let Some(action_id) = line
                .strip_prefix("[Desktop Action ")
                .and_then(|s| s.strip_suffix(']'))
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                section = Section::Action(action_id.to_owned());
            } else {
                section = Section::Other;
            }
            continue;
        }
        let target_map = match section {
            Section::Other => continue,
            Section::Main => &mut fields,
            Section::Action(ref action_id) => action_fields.entry(action_id.clone()).or_default(),
        };
        let Some((raw_key, raw_val)) = line.split_once('=') else {
            continue;
        };
        let key = raw_key.trim();
        let val = unescape_desktop_value(raw_val.trim_start());
        if let Some((base_key, loc)) = key.split_once('[')
            && let Some(loc) = loc.strip_suffix(']')
        {
            let loc_clean = loc.split('@').next().unwrap_or(loc);
            if (!short_locale.is_empty() && loc_clean == short_locale)
                || (!lang_only.is_empty()
                    && loc_clean == lang_only
                    && !target_map.contains_key(base_key))
            {
                target_map.insert(format!("{base_key}#loc"), val);
            }
            continue;
        }
        target_map.insert(key.to_owned(), val);
    }

    if fields.get("Type").map(String::as_str) != Some("Application") {
        return None;
    }

    let get_loc_from = |map: &HashMap<String, String>, k: &str| -> Option<String> {
        map.get(&format!("{k}#loc"))
            .or_else(|| map.get(k))
            .filter(|v| !v.is_empty())
            .cloned()
    };

    let name = get_loc_from(&fields, "Name")?;
    let parse_bool = |k: &str| {
        fields
            .get(k)
            .is_some_and(|v| v.eq_ignore_ascii_case("true"))
    };
    let parse_list = |k: &str| -> Vec<String> {
        fields
            .get(k)
            .map(|v| {
                v.split(';')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    };

    let mut seen_actions = HashSet::new();
    let mut actions = Vec::new();
    for action_id in parse_list("Actions") {
        if !seen_actions.insert(action_id.clone()) {
            continue;
        }
        if let Some(af) = action_fields.get(&action_id)
            && let Some(action_name) = get_loc_from(af, "Name")
        {
            actions.push(DesktopAction {
                id: action_id,
                name: action_name,
                icon: af.get("Icon").filter(|v| !v.is_empty()).cloned(),
                exec: af.get("Exec").filter(|v| !v.is_empty()).cloned(),
            });
        }
    }

    Some(DesktopEntry {
        id: id.to_owned(),
        path: path.to_path_buf(),
        name,
        generic_name: get_loc_from(&fields, "GenericName"),
        comment: get_loc_from(&fields, "Comment"),
        exec: fields.get("Exec").filter(|v| !v.is_empty()).cloned(),
        try_exec: fields.get("TryExec").filter(|v| !v.is_empty()).cloned(),
        working_dir: fields
            .get("Path")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from),
        icon: fields.get("Icon").filter(|v| !v.is_empty()).cloned(),
        categories: parse_list("Categories"),
        keywords: parse_list("Keywords"),
        mime_types: parse_list("MimeType"),
        terminal: parse_bool("Terminal"),
        no_display: parse_bool("NoDisplay"),
        hidden: parse_bool("Hidden"),
        only_show_in: parse_list("OnlyShowIn"),
        not_show_in: parse_list("NotShowIn"),
        startup_wm_class: fields
            .get("StartupWMClass")
            .filter(|v| !v.is_empty())
            .cloned(),
        dbus_activatable: parse_bool("DBusActivatable"),
        actions,
    })
}

fn unescape_desktop_value(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('s') => out.push(' '),
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some('\\') => out.push('\\'),
                Some(';') => out.push(';'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub(super) fn split_exec_tokens(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut in_token = false;
    let mut chars = raw.chars().peekable();

    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '\\' {
                if let Some(next) = chars.next() {
                    cur.push(next);
                }
            } else if c == '"' {
                in_quotes = false;
            } else {
                cur.push(c);
            }
            continue;
        }
        match c {
            '"' => {
                in_quotes = true;
                in_token = true;
            }
            '\\' => {
                in_token = true;
                if let Some(next) = chars.next() {
                    cur.push(next);
                }
            }
            ch if ch.is_whitespace() => {
                if in_token {
                    out.push(std::mem::take(&mut cur));
                    in_token = false;
                }
            }
            ch => {
                in_token = true;
                cur.push(ch);
            }
        }
    }
    if in_token {
        out.push(cur);
    }
    out
}

pub(super) fn first_exec_token(raw: &str) -> Option<Cow<'_, str>> {
    let trimmed = raw.trim_start();
    if trimmed.is_empty() {
        return None;
    }
    let first_word = trimmed.split_whitespace().next()?;
    if !first_word.contains('"') && !first_word.contains('\\') {
        return Some(Cow::Borrowed(first_word));
    }
    split_exec_tokens(trimmed)
        .into_iter()
        .next()
        .map(Cow::Owned)
}

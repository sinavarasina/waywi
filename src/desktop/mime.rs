//! XDG MIME Applications Associations (`mimeapps.list`) and Shared MIME-info (`globs2`) lookup.
//!
//! Pure file-based implementation of the freedesktop MIME Applications Associations Specification
//! v1.0.1 and Shared MIME-info `globs2` matching rules. Works without D-Bus (`--no-default-features`)
//! and performs no hidden filesystem mutations.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use super::entry::DesktopEntry;
use super::xdg::XdgBaseDirs;

/// Resolved XDG `mimeapps.list` database mapping MIME types to desktop entry IDs.
///
/// Precedence follows the XDG MIME Applications Associations Specification v1.0.1:
/// 1. `$XDG_CONFIG_HOME/{$desktop-}mimeapps.list`
/// 2. `$XDG_CONFIG_DIRS/{$desktop-}mimeapps.list`
/// 3. `$XDG_DATA_HOME/applications/{$desktop-}mimeapps.list`
/// 4. `$XDG_DATA_DIRS/applications/{$desktop-}mimeapps.list`
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MimeApps {
    /// Ordered preference list per normalized MIME type from `[Default Applications]`.
    defaults: HashMap<String, Vec<String>>,
    /// Ordered added associations per normalized MIME type from `[Added Associations]`.
    added: HashMap<String, Vec<String>>,
    /// Explicitly removed `(mime -> set of desktop_id)` from `[Removed Associations]`.
    removed: HashMap<String, HashSet<String>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MimeSection {
    Other,
    DefaultApplications,
    AddedAssociations,
    RemovedAssociations,
}

impl MimeApps {
    /// Loads the active user and system `mimeapps.list` cascade using `$XDG_*` and
    /// `$XDG_CURRENT_DESKTOP`.
    #[must_use]
    pub fn load() -> Self {
        let base = XdgBaseDirs::from_env();
        let desktop = std::env::var("XDG_CURRENT_DESKTOP").ok();
        Self::load_with_dirs(&base, desktop.as_deref())
    }

    /// Loads the `mimeapps.list` cascade from explicit [`XdgBaseDirs`] and optional
    /// `XDG_CURRENT_DESKTOP` value (colon-separated desktop names).
    #[must_use]
    pub fn load_with_dirs(base: &XdgBaseDirs, current_desktop: Option<&str>) -> Self {
        let mut apps = Self::default();
        for path in mimeapps_candidate_paths(base, current_desktop) {
            if let Ok(contents) = fs::read_to_string(&path) {
                apps.parse_layer(&contents);
            }
        }
        apps
    }

    /// Parses one `mimeapps.list` layer in descending priority order (call highest-priority files
    /// first so earlier defaults and additions win over lower-priority layers).
    pub fn parse_layer(&mut self, contents: &str) {
        let mut section = MimeSection::Other;
        for raw_line in contents.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                section = match line {
                    "[Default Applications]" => MimeSection::DefaultApplications,
                    "[Added Associations]" => MimeSection::AddedAssociations,
                    "[Removed Associations]" => MimeSection::RemovedAssociations,
                    _ => MimeSection::Other,
                };
                continue;
            }
            if section == MimeSection::Other {
                continue;
            }
            let Some((raw_mime, raw_ids)) = line.split_once('=') else {
                continue;
            };
            let mime = normalize_mime(raw_mime);
            if mime.is_empty() {
                continue;
            }
            let ids = raw_ids.split(';').map(str::trim).filter(|s| !s.is_empty());

            match section {
                MimeSection::DefaultApplications => {
                    let removed = self.removed.get(&mime);
                    let list = self.defaults.entry(mime).or_default();
                    for id in ids {
                        if removed.is_some_and(|set| set.contains(id)) {
                            continue;
                        }
                        if !list.iter().any(|existing| existing == id) {
                            list.push(id.to_owned());
                        }
                    }
                }
                MimeSection::AddedAssociations => {
                    let removed = self.removed.get(&mime);
                    let list = self.added.entry(mime).or_default();
                    for id in ids {
                        if removed.is_some_and(|set| set.contains(id)) {
                            continue;
                        }
                        if !list.iter().any(|existing| existing == id) {
                            list.push(id.to_owned());
                        }
                    }
                }
                MimeSection::RemovedAssociations => {
                    let defaults_already = self.defaults.get(&mime);
                    let added_already = self.added.get(&mime);
                    let set = self.removed.entry(mime).or_default();
                    for id in ids {
                        // A higher-priority layer that explicitly selected or added `id`
                        // overrides a lower-priority removal.
                        if defaults_already.is_some_and(|list| list.iter().any(|a| a == id))
                            || added_already.is_some_and(|list| list.iter().any(|a| a == id))
                        {
                            continue;
                        }
                        set.insert(id.to_owned());
                    }
                }
                MimeSection::Other => {}
            }
        }
    }

    /// Returns `true` when `desktop_id` was blacklisted for `mime` in `[Removed Associations]`.
    #[must_use]
    pub fn is_removed(&self, mime: &str, desktop_id: &str) -> bool {
        let key = normalize_mime(mime);
        self.removed
            .get(&key)
            .is_some_and(|set| set.contains(desktop_id))
    }

    /// Returns the preferred desktop entry ID (e.g. `"org.gnome.TextEditor.desktop"`) for `mime`
    /// from `[Default Applications]`, falling back to the first non-removed `[Added Associations]`
    /// entry if no explicit default is set.
    #[must_use]
    pub fn default_app(&self, mime: &str) -> Option<&str> {
        let key = normalize_mime(mime);
        if let Some(list) = self.defaults.get(&key)
            && let Some(first) = list.first()
        {
            return Some(first.as_str());
        }
        self.added
            .get(&key)
            .and_then(|list| list.first())
            .map(String::as_str)
    }

    /// Returns all ordered desktop entry IDs associated with `mime` across `[Default Applications]`
    /// and `[Added Associations]` (deduplicated, excluding removed entries for added associations).
    #[must_use]
    pub fn associated_apps(&self, mime: &str) -> Vec<&str> {
        let key = normalize_mime(mime);
        let mut out: Vec<&str> = Vec::new();
        if let Some(list) = self.defaults.get(&key) {
            for id in list {
                if !out.contains(&id.as_str()) {
                    out.push(id.as_str());
                }
            }
        }
        if let Some(list) = self.added.get(&key) {
            for id in list {
                if !self.is_removed(&key, id) && !out.contains(&id.as_str()) {
                    out.push(id.as_str());
                }
            }
        }
        out
    }

    /// Looks up the default desktop entry ID for a URI (`"https://example.com"`) or bare scheme
    /// (`"mailto"` / `"https"`) using `x-scheme-handler/<scheme>`.
    #[must_use]
    pub fn default_for_uri_scheme(&self, uri_or_scheme: &str) -> Option<&str> {
        let scheme = extract_uri_scheme(uri_or_scheme)?;
        let mime = format!("x-scheme-handler/{scheme}");
        self.default_app(&mime)
    }

    /// Resolves the highest-priority [`DesktopEntry`] for `mime` from `entries`.
    ///
    /// Checks `[Default Applications]` first, then `[Added Associations]`, and finally falls back
    /// to entries declaring `mime` in [`DesktopEntry::mime_types`] (skipping entries blacklisted in
    /// `[Removed Associations]` or marked `hidden`).
    #[must_use]
    pub fn resolve_default_entry<'a>(
        &self,
        mime: &str,
        entries: &'a [DesktopEntry],
    ) -> Option<&'a DesktopEntry> {
        self.resolve_entries(mime, entries).into_iter().next()
    }

    /// Resolves all matching [`DesktopEntry`] candidates for `mime` in XDG precedence order.
    #[must_use]
    pub fn resolve_entries<'a>(
        &self,
        mime: &str,
        entries: &'a [DesktopEntry],
    ) -> Vec<&'a DesktopEntry> {
        let key = normalize_mime(mime);
        let mut out: Vec<&'a DesktopEntry> = Vec::new();
        let mut seen: HashSet<&str> = HashSet::new();

        let find_entry = |desktop_id: &str| -> Option<&'a DesktopEntry> {
            entries
                .iter()
                .find(|e| !e.hidden && desktop_id_matches(&e.id, desktop_id))
        };

        if let Some(list) = self.defaults.get(&key) {
            for id in list {
                if let Some(entry) = find_entry(id)
                    && seen.insert(entry.id.as_str())
                {
                    out.push(entry);
                }
            }
        }
        if let Some(list) = self.added.get(&key) {
            for id in list {
                if !self.is_removed(&key, id)
                    && let Some(entry) = find_entry(id)
                    && seen.insert(entry.id.as_str())
                {
                    out.push(entry);
                }
            }
        }
        for entry in entries {
            if entry.hidden || seen.contains(entry.id.as_str()) {
                continue;
            }
            if self.is_removed(&key, &entry.id)
                || self.is_removed(&key, &format!("{}.desktop", entry.id))
            {
                continue;
            }
            if entry
                .mime_types
                .iter()
                .any(|m| m.eq_ignore_ascii_case(&key))
                && seen.insert(entry.id.as_str())
            {
                out.push(entry);
            }
        }
        out
    }
}

/// Candidate `mimeapps.list` paths ordered from highest to lowest precedence per XDG Spec v1.0.1.
fn mimeapps_candidate_paths(base: &XdgBaseDirs, current_desktop: Option<&str>) -> Vec<PathBuf> {
    let desktops: Vec<String> = current_desktop
        .unwrap_or("")
        .split(':')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
        .collect();

    let mut paths = Vec::new();
    let mut push_dir = |dir: &Path| {
        for desktop in &desktops {
            paths.push(dir.join(format!("{desktop}-mimeapps.list")));
        }
        paths.push(dir.join("mimeapps.list"));
    };

    for cfg_dir in base.all_config_dirs() {
        push_dir(&cfg_dir);
    }
    for app_dir in base.application_dirs() {
        push_dir(&app_dir);
    }
    paths
}

fn desktop_id_matches(entry_id: &str, candidate: &str) -> bool {
    let a = entry_id.strip_suffix(".desktop").unwrap_or(entry_id);
    let b = candidate.strip_suffix(".desktop").unwrap_or(candidate);
    a == b
}

fn normalize_mime(mime: &str) -> String {
    mime.trim().to_ascii_lowercase()
}

fn extract_uri_scheme(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let raw = trimmed
        .split_once(':')
        .map_or(trimmed, |(scheme, _)| scheme);
    let mut chars = raw.chars();
    let first = chars.next()?;
    if !first.is_ascii_alphabetic() {
        return None;
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')) {
        return None;
    }
    Some(raw.to_ascii_lowercase())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct GlobRule {
    weight: u32,
    mime: String,
    pattern: String,
    case_sensitive: bool,
}

/// Parsed XDG Shared MIME-info `globs2` filename matcher.
///
/// Evaluates pure filename patterns without invoking filesystem `stat()` syscalls.
#[derive(Debug, Clone, Default)]
pub struct MimeGlobs {
    rules: Vec<GlobRule>,
}

impl MimeGlobs {
    /// Loads `mime/globs2` files across [`XdgBaseDirs::all_data_dirs`].
    #[must_use]
    pub fn load() -> Self {
        Self::load_with_dirs(&XdgBaseDirs::from_env())
    }

    /// Loads `mime/globs2` files across explicit [`XdgBaseDirs::all_data_dirs`].
    #[must_use]
    pub fn load_with_dirs(base: &XdgBaseDirs) -> Self {
        let mut globs = Self::default();
        for dir in base.all_data_dirs() {
            let path = dir.join("mime/globs2");
            if let Ok(contents) = fs::read_to_string(&path) {
                globs.parse_layer(&contents);
            }
        }
        globs
    }

    /// Parses one `globs2` file (`weight:mime-type:pattern[:flags]`).
    pub fn parse_layer(&mut self, contents: &str) {
        for raw_line in contents.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut parts = line.splitn(4, ':');
            let Some(weight_str) = parts.next() else {
                continue;
            };
            let Some(mime) = parts.next().filter(|s| !s.is_empty()) else {
                continue;
            };
            let Some(pattern) = parts.next().filter(|s| !s.is_empty()) else {
                continue;
            };
            let flags = parts.next().unwrap_or("");
            let Ok(weight) = weight_str.parse::<u32>() else {
                continue;
            };
            let case_sensitive = flags.split(',').any(|f| f.trim() == "cs");
            self.rules.push(GlobRule {
                weight,
                mime: normalize_mime(mime),
                pattern: pattern.to_owned(),
                case_sensitive,
            });
        }
    }

    /// Guesses the best MIME type for `file_name` (or the basename of a path) using Shared
    /// MIME-info weight and longest-match precedence.
    #[must_use]
    pub fn guess_from_filename(&self, file_name: &str) -> Option<&str> {
        let base = Path::new(file_name)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(file_name);
        if base.is_empty() {
            return None;
        }
        let lower = base.to_ascii_lowercase();

        let mut best: Option<(u32, usize, &str)> = None;
        for rule in &self.rules {
            let matched = if rule.case_sensitive {
                glob_matches(&rule.pattern, base)
            } else {
                glob_matches(&rule.pattern.to_ascii_lowercase(), &lower)
            };
            if !matched {
                continue;
            }
            let specificity = rule.pattern.len();
            let better = match best {
                None => true,
                Some((bw, bl, _)) => rule.weight > bw || (rule.weight == bw && specificity > bl),
            };
            if better {
                best = Some((rule.weight, specificity, rule.mime.as_str()));
            }
        }
        best.map(|(_, _, mime)| mime)
    }
}

/// Convenience helper loading system `globs2` to guess the MIME type for `file_name`.
///
/// For repeated lookups, construct [`MimeGlobs::load`] once and reuse it.
#[must_use]
pub fn guess_mime_from_filename(file_name: &str) -> Option<String> {
    MimeGlobs::load()
        .guess_from_filename(file_name)
        .map(str::to_owned)
}

fn glob_matches(pattern: &str, text: &str) -> bool {
    // Fast path for the ~99% common XDG globs2 patterns: exact literal or `*.ext`.
    if !pattern.contains('*') && !pattern.contains('?') && !pattern.contains('[') {
        return pattern == text;
    }
    if let Some(suffix) = pattern.strip_prefix('*')
        && !suffix.contains('*')
        && !suffix.contains('?')
        && !suffix.contains('[')
    {
        return text.ends_with(suffix);
    }
    if let Some(prefix) = pattern.strip_suffix('*')
        && !prefix.contains('*')
        && !prefix.contains('?')
        && !prefix.contains('[')
    {
        return text.starts_with(prefix);
    }
    wildcard_matches(pattern.as_bytes(), text.as_bytes())
}

fn wildcard_matches(pat: &[u8], txt: &[u8]) -> bool {
    let (mut p, mut t) = (0, 0);
    let mut star_p: Option<usize> = None;
    let mut star_t = 0;

    while t < txt.len() {
        if p < pat.len() && (pat[p] == b'?' || pat[p] == txt[t]) {
            p += 1;
            t += 1;
        } else if p < pat.len() && pat[p] == b'*' {
            star_p = Some(p);
            p += 1;
            star_t = t;
        } else if let Some(sp) = star_p {
            p = sp + 1;
            star_t += 1;
            t = star_t;
        } else {
            return false;
        }
    }
    while p < pat.len() && pat[p] == b'*' {
        p += 1;
    }
    p == pat.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::parse_desktop_entry;

    #[test]
    fn mimeapps_respects_layer_precedence_removed_and_uri_schemes() {
        let mut apps = MimeApps::default();
        // Higher-priority user config layer
        apps.parse_layer(
            r#"
            [Default Applications]
            text/plain=org.helix.Helix.desktop;
            x-scheme-handler/https=firefox.desktop;

            [Added Associations]
            application/pdf=zathura.desktop;

            [Removed Associations]
            text/plain=gedit.desktop;
            "#,
        );
        // Lower-priority system layer
        apps.parse_layer(
            r#"
            [Default Applications]
            text/plain=gedit.desktop;
            image/png=loupe.desktop;

            [Added Associations]
            text/plain=gedit.desktop;code.desktop;
            application/pdf=evince.desktop;

            [Removed Associations]
            application/pdf=zathura.desktop;
            "#,
        );

        assert_eq!(
            apps.default_app("text/plain"),
            Some("org.helix.Helix.desktop")
        );
        assert_eq!(apps.default_app("IMAGE/PNG"), Some("loupe.desktop"));
        assert_eq!(
            apps.default_for_uri_scheme("https://example.org/docs"),
            Some("firefox.desktop")
        );
        assert_eq!(
            apps.default_for_uri_scheme("https"),
            Some("firefox.desktop")
        );
        // Higher-priority Added beats lower-priority Removed.
        assert_eq!(apps.default_app("application/pdf"), Some("zathura.desktop"));
        assert_eq!(
            apps.associated_apps("text/plain"),
            vec!["org.helix.Helix.desktop", "code.desktop"]
        );

        let gedit = parse_desktop_entry(
            "[Desktop Entry]\nType=Application\nName=Gedit\nExec=gedit %F\nMimeType=text/plain;\n",
            "gedit.desktop",
            Path::new("/usr/share/applications/gedit.desktop"),
        )
        .unwrap();
        let kate = parse_desktop_entry(
            "[Desktop Entry]\nType=Application\nName=Kate\nExec=kate %F\nMimeType=text/plain;text/markdown;\n",
            "org.kde.kate.desktop",
            Path::new("/usr/share/applications/org.kde.kate.desktop"),
        )
        .unwrap();
        assert_eq!(kate.mime_types, vec!["text/plain", "text/markdown"]);

        // Helix isn't in `entries`, gedit is removed, so resolution falls back cleanly to kate.
        let entries = [gedit, kate];
        let resolved = apps.resolve_default_entry("text/plain", &entries);
        assert_eq!(
            resolved.map(|e| e.id.as_str()),
            Some("org.kde.kate.desktop")
        );
    }

    #[test]
    fn mime_globs_prefers_higher_weight_then_longer_suffix_and_respects_case_sensitivity() {
        let mut globs = MimeGlobs::default();
        globs.parse_layer(
            r#"
            # Shared MIME-info globs2 sample
            50:application/gzip:*.gz
            50:application/x-compressed-tar:*.tar.gz
            50:text/x-csrc:*.c:cs
            50:text/x-c++src:*.C:cs
            60:application/x-special:*.tar.gz
            50:text/plain:README*
            "#,
        );
        assert_eq!(
            globs.guess_from_filename("/tmp/archive.tar.gz"),
            Some("application/x-special")
        );
        assert_eq!(
            globs.guess_from_filename("notes.gz"),
            Some("application/gzip")
        );
        assert_eq!(globs.guess_from_filename("main.c"), Some("text/x-csrc"));
        assert_eq!(globs.guess_from_filename("main.C"), Some("text/x-c++src"));
        assert_eq!(globs.guess_from_filename("README.md"), Some("text/plain"));
    }
}

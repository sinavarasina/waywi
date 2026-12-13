//! Freedesktop `.desktop` application entry parser, scanner, and process launcher.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use crate::error::{Result, WaywiError};

/// Options controlling how a [`DesktopEntry`] or [`DesktopAction`] is launched.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LaunchOptions {
    pub working_dir: Option<PathBuf>,
    pub activation_token: Option<String>,
    pub env: Vec<(String, String)>,
}

impl LaunchOptions {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn working_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.working_dir = Some(dir.into());
        self
    }

    #[must_use]
    pub fn activation_token(mut self, token: impl Into<String>) -> Self {
        self.activation_token = Some(token.into());
        self
    }

    #[must_use]
    pub fn env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }
}

/// Parsed `[Desktop Action <id>]` sub-action metadata from an XDG `.desktop` file (e.g.,
/// `"New Private Window"`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DesktopAction {
    /// Action identifier from `Actions=` / `[Desktop Action <id>]`.
    pub id: String,
    /// Localized display label (`Name=`).
    pub name: String,
    /// Optional action icon name or path (`Icon=`).
    pub icon: Option<String>,
    /// Optional action command line (`Exec=`).
    pub exec: Option<String>,
}

impl DesktopAction {
    /// Parses this action's `Exec=` into an argument vector compatible with `Command::new`,
    /// expanding `%c` / `%k` / `%i` (falling back to `entry`'s icon when the action omits `Icon=`)
    /// and stripping file/URL field codes.
    #[must_use]
    pub fn exec_argv(&self, entry: &DesktopEntry) -> Option<Vec<String>> {
        let icon = self.icon.as_deref().or(entry.icon.as_deref());
        expand_exec_argv(self.exec.as_deref()?, &self.name, icon, &entry.path)
    }

    /// Spawns this action detached in its own session (reaping on exit), honoring `entry.terminal`
    /// and `entry.working_dir`, and returns the spawned child PID.
    pub fn launch(&self, entry: &DesktopEntry) -> Result<u32> {
        self.launch_with(entry, &LaunchOptions::default())
    }

    /// Spawns this action detached with explicit [`LaunchOptions`], honoring `entry.terminal` and
    /// `entry.working_dir`, and returns the spawned child PID.
    pub fn launch_with(&self, entry: &DesktopEntry, options: &LaunchOptions) -> Result<u32> {
        let path_dirs = split_env_path();
        let env_terminal = env::var("TERMINAL").ok();
        let argv =
            entry.resolve_action_argv_with(self, None, &path_dirs, env_terminal.as_deref())?;
        let spawn_opts = entry.build_spawn_options(options);
        super::spawn_with(&argv[0], &argv[1..], &spawn_opts)
    }
}

/// Parsed `[Desktop Entry]` application metadata from an XDG `.desktop` file.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DesktopEntry {
    pub id: String,
    pub path: PathBuf,
    pub name: String,
    pub generic_name: Option<String>,
    pub comment: Option<String>,
    pub exec: Option<String>,
    pub try_exec: Option<String>,
    pub working_dir: Option<PathBuf>,
    pub icon: Option<String>,
    pub categories: Vec<String>,
    pub keywords: Vec<String>,
    /// MIME types declared in `MimeType=` per the freedesktop Desktop Entry Specification.
    pub mime_types: Vec<String>,
    pub terminal: bool,
    pub no_display: bool,
    pub hidden: bool,
    pub only_show_in: Vec<String>,
    pub not_show_in: Vec<String>,
    pub startup_wm_class: Option<String>,
    /// `true` when `DBusActivatable=true` is declared per freedesktop `org.freedesktop.Application`.
    pub dbus_activatable: bool,
    /// Ordered `[Desktop Action <id>]` sub-actions declared in `Actions=`.
    pub actions: Vec<DesktopAction>,
}

/// Ranked launcher search hit produced by [`search_desktop_entries`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesktopSearchMatch<'a> {
    pub entry: &'a DesktopEntry,
    pub score: u32,
}

impl DesktopEntry {
    /// Parses `Exec=` into an argument vector compatible with `Command::new`, stripping
    /// freedesktop field codes (`%f`, `%F`, `%u`, `%U`, `%d`, `%D`, `%n`, `%N`, `%v`, `%m`)
    /// and expanding `%c` / `%k` / `%i` where present.
    #[must_use]
    pub fn exec_argv(&self) -> Option<Vec<String>> {
        expand_exec_argv(
            self.exec.as_deref()?,
            &self.name,
            self.icon.as_deref(),
            &self.path,
        )
    }

    /// Returns the `org.freedesktop.Application` D-Bus well-known bus name (e.g.
    /// `"org.gnome.TextEditor"`) when `dbus_activatable` is `true` and `self.id` is a valid
    /// reverse-DNS desktop ID.
    #[must_use]
    pub fn dbus_service_name(&self) -> Option<&str> {
        if !self.dbus_activatable {
            return None;
        }
        let base = self.id.strip_suffix(".desktop").unwrap_or(self.id.as_str());
        is_valid_dbus_well_known_name(base).then_some(base)
    }

    /// Returns the `org.freedesktop.Application` D-Bus object path (e.g.
    /// `"/org/gnome/TextEditor"`) derived from [`Self::dbus_service_name`] per the freedesktop
    /// Desktop Entry Specification.
    #[must_use]
    pub fn dbus_object_path(&self) -> Option<String> {
        let name = self.dbus_service_name()?;
        let mut path = String::with_capacity(name.len() + 1);
        path.push('/');
        for ch in name.chars() {
            match ch {
                '.' => path.push('/'),
                '-' => path.push('_'),
                other => path.push(other),
            }
        }
        Some(path)
    }

    /// Looks up a declared `[Desktop Action <id>]` by its action identifier.
    #[must_use]
    pub fn action(&self, action_id: &str) -> Option<&DesktopAction> {
        self.actions.iter().find(|a| a.id == action_id)
    }

    /// Returns `true` when `TryExec=` is absent or resolves to an existing executable file.
    #[must_use]
    pub fn try_exec_available(&self) -> bool {
        let Some(ref try_exec) = self.try_exec else {
            return true;
        };
        let path_dirs = split_env_path();
        find_executable_in_paths(try_exec, &path_dirs)
    }

    /// Returns `true` when this entry should be displayed in standard app launchers on the
    /// current desktop session (`NoDisplay=false`, `Hidden=false`, `TryExec` satisfied, and
    /// `OnlyShowIn`/`NotShowIn` matched against `XDG_CURRENT_DESKTOP`).
    #[must_use]
    pub fn should_show_in_launcher(&self) -> bool {
        LauncherFilterContext::from_env().is_visible(self)
    }

    /// Resolves the command argv to execute, wrapping `exec_argv` inside `terminal` (or the
    /// auto-detected system terminal when `terminal` is `None`) if `self.terminal` is `true`.
    #[must_use]
    pub fn terminal_argv(&self, terminal: Option<&str>) -> Option<Vec<String>> {
        let path_dirs = split_env_path();
        let env_terminal = env::var("TERMINAL").ok();
        self.resolve_argv_with(terminal, &path_dirs, env_terminal.as_deref())
            .ok()
    }

    fn wrap_if_terminal(
        &self,
        app_argv: Vec<String>,
        terminal: Option<&str>,
        path_dirs: &[PathBuf],
        env_terminal: Option<&str>,
    ) -> Result<Vec<String>> {
        if !self.terminal {
            return Ok(app_argv);
        }
        let term_spec = match terminal.map(str::trim).filter(|s| !s.is_empty()) {
            Some(explicit) => explicit.to_owned(),
            None => detect_terminal_in(path_dirs, env_terminal).ok_or_else(|| {
                WaywiError::ProviderUnavailable(format!(
                    "no terminal emulator found to launch `{}`",
                    self.id
                ))
            })?,
        };
        wrap_terminal_argv(&term_spec, app_argv).ok_or_else(|| {
            WaywiError::InvalidState(format!("invalid terminal command `{term_spec}`"))
        })
    }

    fn resolve_argv_with(
        &self,
        terminal: Option<&str>,
        path_dirs: &[PathBuf],
        env_terminal: Option<&str>,
    ) -> Result<Vec<String>> {
        let app_argv = self.exec_argv().ok_or_else(|| {
            WaywiError::InvalidState(format!("desktop entry `{}` has no Exec command", self.id))
        })?;
        self.wrap_if_terminal(app_argv, terminal, path_dirs, env_terminal)
    }

    fn resolve_action_argv_with(
        &self,
        action: &DesktopAction,
        terminal: Option<&str>,
        path_dirs: &[PathBuf],
        env_terminal: Option<&str>,
    ) -> Result<Vec<String>> {
        let app_argv = action.exec_argv(self).ok_or_else(|| {
            WaywiError::InvalidState(format!(
                "desktop action `{}` on `{}` has no Exec command",
                action.id, self.id
            ))
        })?;
        self.wrap_if_terminal(app_argv, terminal, path_dirs, env_terminal)
    }

    fn valid_working_dir(&self) -> Option<&Path> {
        self.working_dir.as_deref().filter(|p| p.is_dir())
    }

    fn build_spawn_options(&self, options: &LaunchOptions) -> super::SpawnOptions {
        let working_dir = options
            .working_dir
            .clone()
            .or_else(|| self.valid_working_dir().map(Path::to_path_buf));
        let mut env = Vec::with_capacity(options.env.len() + 2);
        if let Some(tok) = options
            .activation_token
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
        {
            env.push(("XDG_ACTIVATION_TOKEN".to_owned(), tok.to_owned()));
            env.push(("DESKTOP_STARTUP_ID".to_owned(), tok.to_owned()));
        }
        env.extend(options.env.iter().cloned());
        super::SpawnOptions { working_dir, env }
    }

    /// Spawns this application detached in its own session (reaping on exit) and returns the
    /// spawned child PID.
    ///
    /// Applies `Path=` if it points to an existing directory and wraps `Terminal=true` entries in
    /// the detected system terminal (`xdg-terminal-exec`, `$TERMINAL`, or common Wayland/X11
    /// terminal emulators).
    pub fn launch(&self) -> Result<u32> {
        self.launch_with(&LaunchOptions::default())
    }

    /// Spawns this application detached with explicit [`LaunchOptions`] (optional `working_dir`
    /// override, Wayland `XDG_ACTIVATION_TOKEN`, and child-only environment variables) and returns
    /// the spawned child PID.
    pub fn launch_with(&self, options: &LaunchOptions) -> Result<u32> {
        let path_dirs = split_env_path();
        let env_terminal = env::var("TERMINAL").ok();
        let argv = self.resolve_argv_with(None, &path_dirs, env_terminal.as_deref())?;
        let spawn_opts = self.build_spawn_options(options);
        super::spawn_with(&argv[0], &argv[1..], &spawn_opts)
    }

    /// Launches a declared `[Desktop Action <action_id>]` detached with explicit [`LaunchOptions`],
    /// honoring `self.terminal` and `self.working_dir`, and returns the spawned child PID.
    pub fn launch_action(&self, action_id: &str, options: &LaunchOptions) -> Result<u32> {
        let action = self.action(action_id).ok_or_else(|| {
            WaywiError::InvalidState(format!(
                "desktop entry `{}` has no action `{action_id}`",
                self.id
            ))
        })?;
        action.launch_with(self, options)
    }
}

fn expand_exec_argv(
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

fn is_valid_dbus_well_known_name(name: &str) -> bool {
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

/// Filters `entries` to applications visible in a standard launcher on the current desktop,
/// pre-splitting `PATH` and caching `XDG_CURRENT_DESKTOP` / `TryExec` lookups once outside the
/// entry loop.
#[must_use]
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

/// Searches `entries` for `query` across visible launcher applications and returns matches ordered
/// from highest relevance score to lowest.
///
/// An empty or whitespace-only `query` returns all visible launcher applications in alphabetical
/// order. Whitespace-separated terms act as an AND filter across entry metadata fields.
#[must_use]
pub fn search_desktop_entries<'a>(
    entries: &'a [DesktopEntry],
    query: &str,
) -> Vec<DesktopSearchMatch<'a>> {
    search_desktop_entries_with_weights(entries, query, None)
}

/// Searches `entries` for `query` with optional per-`DesktopEntry::id` launch frequency weights
/// (`launch_counts`) to boost frequently used applications.
#[must_use]
pub fn search_desktop_entries_with_weights<'a>(
    entries: &'a [DesktopEntry],
    query: &str,
    launch_counts: Option<&HashMap<String, u32>>,
) -> Vec<DesktopSearchMatch<'a>> {
    if entries.is_empty() {
        return Vec::new();
    }
    let mut ctx = LauncherFilterContext::from_env();
    search_entries_with_ctx(entries, query, launch_counts, &mut ctx)
}

fn search_entries_with_ctx<'a>(
    entries: &'a [DesktopEntry],
    query: &str,
    launch_counts: Option<&HashMap<String, u32>>,
    ctx: &mut LauncherFilterContext,
) -> Vec<DesktopSearchMatch<'a>> {
    let terms: Vec<String> = query
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|t| !t.is_empty())
        .collect();

    let mut matches: Vec<(DesktopSearchMatch<'a>, String)> = Vec::new();
    for entry in entries {
        if !ctx.is_visible(entry) {
            continue;
        }
        let freq_bonus = launch_counts
            .and_then(|map| map.get(&entry.id))
            .copied()
            .unwrap_or(0)
            .min(100_000)
            .saturating_mul(20);
        let name_lower = entry.name.to_lowercase();

        if terms.is_empty() {
            matches.push((
                DesktopSearchMatch {
                    entry,
                    score: freq_bonus,
                },
                name_lower,
            ));
            continue;
        }

        if let Some(match_score) = score_entry_terms(entry, &name_lower, &terms) {
            matches.push((
                DesktopSearchMatch {
                    entry,
                    score: match_score.saturating_add(freq_bonus),
                },
                name_lower,
            ));
        }
    }

    matches.sort_by(|(a, a_name), (b, b_name)| {
        b.score
            .cmp(&a.score)
            .then_with(|| a_name.cmp(b_name))
            .then_with(|| a.entry.id.cmp(&b.entry.id))
    });
    matches.into_iter().map(|(m, _)| m).collect()
}

/// Returns standard XDG application directories ordered from highest to lowest priority.
#[must_use]
pub fn default_application_dirs() -> Vec<PathBuf> {
    super::xdg::XdgBaseDirs::from_env().application_dirs()
}

/// Scans standard XDG application directories and returns deduplicated `Type=Application` entries.
#[must_use]
pub fn scan_desktop_entries() -> Vec<DesktopEntry> {
    scan_desktop_entries_in(&default_application_dirs())
}

struct LocalePreference {
    short_locale: String,
    lang_only: String,
}

impl LocalePreference {
    fn from_env() -> Self {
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

/// Scans explicit application directories (highest priority first) and returns sorted entries.
#[must_use]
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

/// Parses `[Desktop Entry]` and `[Desktop Action ...]` sections into a [`DesktopEntry`],
/// returning `None` unless `Type=Application` and a non-empty `Name` are present.
#[must_use]
pub fn parse_desktop_entry(contents: &str, id: &str, path: &Path) -> Option<DesktopEntry> {
    let locale = LocalePreference::from_env();
    parse_desktop_entry_with_locale(contents, id, path, &locale)
}

fn parse_desktop_entry_with_locale(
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

fn split_exec_tokens(raw: &str) -> Vec<String> {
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

struct LauncherFilterContext {
    active_desktops: Vec<String>,
    path_dirs: Vec<PathBuf>,
    exec_cache: HashMap<String, bool>,
}

impl LauncherFilterContext {
    fn from_env() -> Self {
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

    fn is_visible(&mut self, entry: &DesktopEntry) -> bool {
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

fn split_env_path() -> Vec<PathBuf> {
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

fn find_executable_in_paths(program: &str, search_dirs: &[PathBuf]) -> bool {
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

fn detect_terminal_in(search_dirs: &[PathBuf], env_terminal: Option<&str>) -> Option<String> {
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

fn wrap_terminal_argv(term_spec: &str, app_argv: Vec<String>) -> Option<Vec<String>> {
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

fn first_exec_token(raw: &str) -> Option<Cow<'_, str>> {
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

#[inline]
fn find_ci(haystack: &str, needle_lower: &str) -> Option<usize> {
    if haystack.is_ascii() && needle_lower.is_ascii() {
        let h = haystack.as_bytes();
        let n = needle_lower.as_bytes();
        if n.is_empty() {
            return Some(0);
        }
        if n.len() > h.len() {
            return None;
        }
        h.windows(n.len()).position(|w| w.eq_ignore_ascii_case(n))
    } else {
        haystack.to_lowercase().find(needle_lower)
    }
}

#[inline]
fn starts_with_ci(haystack: &str, needle_lower: &str) -> bool {
    if haystack.is_ascii() && needle_lower.is_ascii() {
        let h = haystack.as_bytes();
        let n = needle_lower.as_bytes();
        h.len() >= n.len() && h[..n.len()].eq_ignore_ascii_case(n)
    } else {
        haystack.to_lowercase().starts_with(needle_lower)
    }
}

fn score_entry_terms(entry: &DesktopEntry, name_lower: &str, terms: &[String]) -> Option<u32> {
    let mut exec_bin_cache: Option<Option<Cow<'_, str>>> = None;

    let mut total = 0u32;
    for term in terms {
        let t = term.as_str();
        let mut best = score_name(name_lower, t).unwrap_or(0);

        if best < 260
            && let Some(ref g) = entry.generic_name
            && let Some(idx) = find_ci(g, t)
        {
            best = best.max(if idx == 0 { 280 } else { 250 });
        }
        if best < 240 {
            for kw in &entry.keywords {
                if starts_with_ci(kw, t) {
                    best = best.max(240);
                    break;
                } else if find_ci(kw, t).is_some() {
                    best = best.max(210);
                }
            }
        }
        if best < 200 {
            let exec_bin = exec_bin_cache.get_or_insert_with(|| {
                let tok = first_exec_token(entry.exec.as_deref()?)?;
                match tok {
                    Cow::Borrowed(s) => Path::new(s)
                        .file_name()
                        .and_then(|f| f.to_str())
                        .map(Cow::Borrowed),
                    Cow::Owned(s) => Path::new(&s)
                        .file_name()
                        .and_then(|f| f.to_str())
                        .map(|f| Cow::Owned(f.to_owned())),
                }
            });
            let exec_ref = exec_bin.as_deref();
            if exec_ref.is_some_and(|e| starts_with_ci(e, t)) {
                best = best.max(200);
            } else if exec_ref.is_some_and(|e| find_ci(e, t).is_some())
                || find_ci(&entry.id, t).is_some()
            {
                best = best.max(175);
            }
        }
        if best < 140 && entry.categories.iter().any(|c| find_ci(c, t).is_some()) {
            best = best.max(140);
        }
        if best < 110
            && entry
                .comment
                .as_deref()
                .is_some_and(|c| find_ci(c, t).is_some())
        {
            best = best.max(110);
        }

        if best == 0 {
            return None;
        }
        total = total.saturating_add(best);
    }
    Some(total)
}

fn score_name(name_lower: &str, term: &str) -> Option<u32> {
    if name_lower == term {
        return Some(1000);
    }
    if name_lower.starts_with(term) {
        let penalty = (name_lower.len().saturating_sub(term.len())).min(150) as u32;
        return Some(850 - penalty);
    }
    if let Some(pos) = name_lower.find(term) {
        let at_word_start = name_lower[..pos]
            .chars()
            .next_back()
            .is_some_and(|c| matches!(c, ' ' | '-' | '_' | '/' | '.'));
        return Some(if at_word_start { 700 } else { 550 });
    }
    fuzzy_subsequence_score(name_lower, term)
}

fn fuzzy_subsequence_score(haystack: &str, needle: &str) -> Option<u32> {
    let mut n_chars = needle.chars();
    let mut target = n_chars.next()?;
    let mut prev_match_char_idx: Option<usize> = None;
    let mut first_match_char_idx = None;
    let mut consecutive = 0u32;
    let mut word_starts = 0u32;
    let mut prev_ch = ' ';

    for (char_idx, ch) in haystack.chars().enumerate() {
        if ch == target {
            if first_match_char_idx.is_none() {
                first_match_char_idx = Some(char_idx);
            }
            if prev_match_char_idx == Some(char_idx.wrapping_sub(1)) && char_idx > 0 {
                consecutive = consecutive.saturating_add(1);
            }
            if char_idx == 0 || matches!(prev_ch, ' ' | '-' | '_' | '/' | '.') {
                word_starts = word_starts.saturating_add(1);
            }
            prev_match_char_idx = Some(char_idx);
            if let Some(next) = n_chars.next() {
                target = next;
            } else {
                let span = char_idx.saturating_sub(first_match_char_idx.unwrap_or(0)) as u32;
                let score = 340u32
                    .saturating_add(consecutive.saturating_mul(20))
                    .saturating_add(word_starts.saturating_mul(15))
                    .saturating_sub(span.saturating_mul(4));
                return Some(score.clamp(280, 480));
            }
        }
        prev_ch = ch;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_exec_script(dir: &Path, name: &str) -> PathBuf {
        let p = dir.join(name);
        fs::write(&p, "#!/bin/sh\nexit 0\n").unwrap();
        let mut perms = fs::metadata(&p).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&p, perms).unwrap();
        p
    }

    #[test]
    fn parses_desktop_entry_path_and_strips_exec_field_codes() {
        let sample = "\
[Desktop Entry]
Type=Application
Name=WayWi Terminal
GenericName=Terminal Emulator
Exec=\"/usr/bin/my term\" --title %c %U
Path=/tmp/waywi-work
Icon=utilities-terminal
Categories=System;TerminalEmulator;
Keywords=shell;prompt;
StartupWMClass=myterm
Terminal=false
";
        let entry = parse_desktop_entry(
            sample,
            "waywi-term.desktop",
            Path::new("/usr/share/applications/waywi-term.desktop"),
        )
        .expect("valid desktop entry");
        assert_eq!(entry.name, "WayWi Terminal");
        assert_eq!(
            entry.working_dir.as_deref(),
            Some(Path::new("/tmp/waywi-work"))
        );
        assert_eq!(entry.icon.as_deref(), Some("utilities-terminal"));
        assert_eq!(entry.categories, vec!["System", "TerminalEmulator"]);
        assert_eq!(entry.keywords, vec!["shell", "prompt"]);
        assert_eq!(entry.startup_wm_class.as_deref(), Some("myterm"));
        assert_eq!(
            entry.exec_argv().unwrap(),
            vec!["/usr/bin/my term", "--title", "WayWi Terminal"]
        );
    }

    #[test]
    fn launcher_filter_checks_try_exec_permissions_and_desktop_rules() {
        let root = std::env::temp_dir().join(format!("waywi-tryexec-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let _exec_ok = make_exec_script(&root, "good-tool");
        let non_exec = root.join("not-executable");
        fs::write(&non_exec, "plain").unwrap();
        let mut perms = fs::metadata(&non_exec).unwrap().permissions();
        perms.set_mode(0o644);
        fs::set_permissions(&non_exec, perms).unwrap();

        let visible = parse_desktop_entry(
            "[Desktop Entry]\nType=Application\nName=Good\nExec=good-tool\nTryExec=good-tool\nOnlyShowIn=Hyprland;sway;\n",
            "good.desktop",
            Path::new("/usr/share/applications/good.desktop"),
        )
        .unwrap();
        let missing_bin = parse_desktop_entry(
            "[Desktop Entry]\nType=Application\nName=Missing\nExec=nope\nTryExec=definitely-missing-bin\n",
            "missing.desktop",
            Path::new("/usr/share/applications/missing.desktop"),
        )
        .unwrap();
        let not_exec = parse_desktop_entry(
            &format!(
                "[Desktop Entry]\nType=Application\nName=NonExec\nExec=nope\nTryExec={}\n",
                non_exec.display()
            ),
            "nonexec.desktop",
            Path::new("/usr/share/applications/nonexec.desktop"),
        )
        .unwrap();
        let hidden = parse_desktop_entry(
            "[Desktop Entry]\nType=Application\nName=Hidden\nExec=good-tool\nNoDisplay=true\n",
            "hidden.desktop",
            Path::new("/usr/share/applications/hidden.desktop"),
        )
        .unwrap();
        let wrong_de = parse_desktop_entry(
            "[Desktop Entry]\nType=Application\nName=KdeOnly\nExec=good-tool\nNotShowIn=Hyprland;\n",
            "kde.desktop",
            Path::new("/usr/share/applications/kde.desktop"),
        )
        .unwrap();

        let mut ctx = LauncherFilterContext {
            active_desktops: vec!["Hyprland".to_owned()],
            path_dirs: vec![root.clone()],
            exec_cache: HashMap::new(),
        };
        assert!(ctx.is_visible(&visible));
        assert!(!ctx.is_visible(&missing_bin));
        assert!(!ctx.is_visible(&not_exec));
        assert!(!ctx.is_visible(&hidden));
        assert!(!ctx.is_visible(&wrong_de));
        assert_eq!(ctx.exec_cache.get("good-tool"), Some(&true));
        assert_eq!(ctx.exec_cache.get("definitely-missing-bin"), Some(&false));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn terminal_wrapping_detects_terminals_and_uses_correct_flags() {
        let root = std::env::temp_dir().join(format!("waywi-term-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let entry = parse_desktop_entry(
            "[Desktop Entry]\nType=Application\nName=Monitor\nExec=btop --utf-force\nTerminal=true\n",
            "btop.desktop",
            Path::new("/usr/share/applications/btop.desktop"),
        )
        .unwrap();

        // Explicit terminal overrides follow each emulator's flag convention.
        assert_eq!(
            entry.resolve_argv_with(Some("foot"), &[], None).unwrap(),
            vec!["foot", "-e", "btop", "--utf-force"]
        );
        assert_eq!(
            entry.resolve_argv_with(Some("wezterm"), &[], None).unwrap(),
            vec!["wezterm", "start", "--", "btop", "--utf-force"]
        );
        assert_eq!(
            entry
                .resolve_argv_with(Some("gnome-terminal"), &[], None)
                .unwrap(),
            vec!["gnome-terminal", "--", "btop", "--utf-force"]
        );
        assert_eq!(
            entry
                .resolve_argv_with(Some("xdg-terminal-exec"), &[], None)
                .unwrap(),
            vec!["xdg-terminal-exec", "btop", "--utf-force"]
        );

        // Auto-detection error when no terminal is available.
        let err = entry.resolve_argv_with(None, std::slice::from_ref(&root), None);
        assert!(err.is_err());

        // Fallback picks `$TERMINAL` if present in search dirs, and `xdg-terminal-exec` wins priority.
        make_exec_script(&root, "my-term");
        assert_eq!(
            entry
                .resolve_argv_with(None, std::slice::from_ref(&root), Some("my-term"))
                .unwrap(),
            vec!["my-term", "-e", "btop", "--utf-force"]
        );
        make_exec_script(&root, "xdg-terminal-exec");
        assert_eq!(
            entry
                .resolve_argv_with(None, std::slice::from_ref(&root), Some("my-term"))
                .unwrap(),
            vec!["xdg-terminal-exec", "btop", "--utf-force"]
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn search_ranks_prefix_substring_fuzzy_keywords_and_weights() {
        let firefox = parse_desktop_entry(
            "[Desktop Entry]\nType=Application\nName=Firefox\nGenericName=Web Browser\nExec=firefox %u\nKeywords=internet;www;\n",
            "firefox.desktop",
            Path::new("/usr/share/applications/firefox.desktop"),
        )
        .unwrap();
        let firejail = parse_desktop_entry(
            "[Desktop Entry]\nType=Application\nName=Firejail Tools\nExec=firetools\n",
            "firetools.desktop",
            Path::new("/usr/share/applications/firetools.desktop"),
        )
        .unwrap();
        let zen = parse_desktop_entry(
            "[Desktop Entry]\nType=Application\nName=Zen Browser\nGenericName=Web Browser\nExec=zen-browser\nKeywords=firefox-alt;privacy;\n",
            "zen.desktop",
            Path::new("/usr/share/applications/zen.desktop"),
        )
        .unwrap();
        let hidden = parse_desktop_entry(
            "[Desktop Entry]\nType=Application\nName=Firefox Helper\nExec=helper\nNoDisplay=true\n",
            "helper.desktop",
            Path::new("/usr/share/applications/helper.desktop"),
        )
        .unwrap();

        let all = vec![zen.clone(), firejail.clone(), firefox.clone(), hidden];
        let mut ctx = LauncherFilterContext {
            active_desktops: vec![],
            path_dirs: vec![],
            exec_cache: HashMap::new(),
        };

        // Empty query returns visible apps sorted alphabetically.
        let empty = search_entries_with_ctx(&all, "   ", None, &mut ctx);
        let empty_ids: Vec<&str> = empty.iter().map(|m| m.entry.id.as_str()).collect();
        assert_eq!(
            empty_ids,
            vec!["firefox.desktop", "firetools.desktop", "zen.desktop"]
        );

        // Exact/prefix name matches rank above secondary keyword matches, and hidden is excluded.
        let hits = search_entries_with_ctx(&all, "firefox", None, &mut ctx);
        let hit_ids: Vec<&str> = hits.iter().map(|m| m.entry.id.as_str()).collect();
        assert_eq!(hit_ids, vec!["firefox.desktop", "zen.desktop"]);
        assert!(hits[0].score > hits[1].score);

        // Multi-term AND query matches across fields ("web priv" -> Zen Browser).
        let multi = search_entries_with_ctx(&all, "web priv", None, &mut ctx);
        assert_eq!(multi.len(), 1);
        assert_eq!(multi[0].entry.id, "zen.desktop");

        // Subsequence fuzzy match ("fz" or "frf" -> Firefox).
        let fuzzy = search_entries_with_ctx(&all, "frf", None, &mut ctx);
        assert_eq!(
            fuzzy.first().map(|m| m.entry.id.as_str()),
            Some("firefox.desktop")
        );

        // Launch frequency weights lift frequently launched apps on equal/empty queries.
        let mut counts = HashMap::new();
        counts.insert("zen.desktop".to_owned(), 5);
        let weighted = search_entries_with_ctx(&all, "", Some(&counts), &mut ctx);
        assert_eq!(weighted[0].entry.id, "zen.desktop");
    }

    #[test]
    fn parses_desktop_actions_and_dbus_activatable_metadata() {
        let src = "\
[Desktop Entry]
Type=Application
Name=Browser
Icon=web-browser
Exec=browser %u
DBusActivatable=true
Actions=new-private-window;new-window;missing-action;

[Desktop Action new-window]
Name=New Window
Exec=browser --new-window %i

[Desktop Action new-private-window]
Name=New Private Window
Icon=view-private
Exec=browser --private-window %c

[Desktop Action undeclared]
Name=Ignored Action
Exec=browser --ignored
";
        let entry = parse_desktop_entry(
            src,
            "org.example.my-browser.desktop",
            Path::new("/usr/share/applications/org.example.my-browser.desktop"),
        )
        .unwrap();
        assert!(entry.dbus_activatable);
        assert_eq!(entry.dbus_service_name(), Some("org.example.my-browser"));
        assert_eq!(
            entry.dbus_object_path().as_deref(),
            Some("/org/example/my_browser")
        );

        // Preserves Actions= declaration order and ignores missing/undeclared sections.
        assert_eq!(entry.actions.len(), 2);
        assert_eq!(entry.actions[0].id, "new-private-window");
        assert_eq!(entry.actions[0].name, "New Private Window");
        assert_eq!(entry.actions[0].icon.as_deref(), Some("view-private"));
        assert_eq!(
            entry.actions[0].exec_argv(&entry),
            Some(vec![
                "browser".to_owned(),
                "--private-window".to_owned(),
                "New Private Window".to_owned(),
            ])
        );
        assert_eq!(entry.actions[1].id, "new-window");
        assert_eq!(
            entry.actions[1].exec_argv(&entry),
            Some(vec![
                "browser".to_owned(),
                "--new-window".to_owned(),
                "--icon".to_owned(),
                "web-browser".to_owned(),
            ])
        );
        assert!(entry.action("undeclared").is_none());
    }

    #[test]
    fn launch_action_honors_entry_terminal_and_launch_options() {
        let src = "\
[Desktop Entry]
Type=Application
Name=Monitor
Exec=btop
Terminal=true
Actions=logs;

[Desktop Action logs]
Name=View Logs
Exec=journalctl -f
";
        let entry = parse_desktop_entry(
            src,
            "monitor.desktop",
            Path::new("/usr/share/applications/monitor.desktop"),
        )
        .unwrap();
        let action = entry.action("logs").unwrap();
        assert_eq!(
            entry
                .resolve_action_argv_with(action, Some("foot"), &[], None)
                .unwrap(),
            vec!["foot", "-e", "journalctl", "-f"]
        );

        let tmp = std::env::temp_dir();
        let opts = LaunchOptions::new()
            .working_dir(&tmp)
            .activation_token("tok-123")
            .env("CUSTOM_KEY", "custom_val");
        let spawn_opts = entry.build_spawn_options(&opts);
        assert_eq!(spawn_opts.working_dir.as_deref(), Some(tmp.as_path()));
        assert_eq!(
            spawn_opts.env,
            vec![
                ("XDG_ACTIVATION_TOKEN".to_owned(), "tok-123".to_owned()),
                ("DESKTOP_STARTUP_ID".to_owned(), "tok-123".to_owned()),
                ("CUSTOM_KEY".to_owned(), "custom_val".to_owned()),
            ]
        );

        let runnable = parse_desktop_entry(
            "[Desktop Entry]\nType=Application\nName=True\nExec=true\nActions=ok;\n\n[Desktop Action ok]\nName=Ok\nExec=true\n",
            "true.desktop",
            Path::new("/usr/share/applications/true.desktop"),
        )
        .unwrap();
        assert!(runnable.launch().unwrap() > 0);
        assert!(runnable.launch_with(&opts).unwrap() > 0);
        assert!(runnable.launch_action("ok", &opts).unwrap() > 0);
        assert!(runnable.launch_action("missing", &opts).is_err());
    }
}

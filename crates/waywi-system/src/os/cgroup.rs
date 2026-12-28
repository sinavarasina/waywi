//! Linux `/proc/<pid>/cgroup` reader, systemd unit extractor, and cgroup hierarchy comparison
//! helpers.

use std::fs;
use std::path::Path;

use waywi_core::error::{Result, WaywiError};

/// Process cgroup membership parsed from `/proc/<pid>/cgroup`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProcessCgroupInfo {
    /// Target process ID.
    pub pid: u32,
    /// Relative cgroup path (preferring the unified cgroup v2 `0::` hierarchy).
    pub cgroup_path: String,
    /// Innermost systemd `.scope` or `.service` unit segment in [`Self::cgroup_path`], if present.
    pub systemd_unit: Option<String>,
    /// `true` when parsed from the unified cgroup v2 (`0::`) hierarchy.
    pub unified_v2: bool,
}

/// Structural cgroup relationship between two processes.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CgroupRelation {
    /// Both processes belong to the exact same cgroup path within the same hierarchy.
    SameCgroup,
    /// The first process belongs to a parent/ancestor cgroup of the second.
    AncestorCgroup,
    /// The first process belongs to a nested descendant cgroup of the second.
    DescendantCgroup,
    /// Different cgroup paths that share the same owning systemd `.scope` or `.service` unit.
    SameSystemdUnit,
    /// Distinct cgroups with no shared systemd unit.
    Different,
    /// Cgroup metadata was unavailable for one or both processes.
    Unavailable,
}

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<ProcessCgroupInfo>();
    assert_send_sync::<CgroupRelation>();
};

impl ProcessCgroupInfo {
    /// Iterates over the non-empty `/`-separated path segments in [`Self::cgroup_path`].
    pub fn cgroup_segments(&self) -> impl Iterator<Item = &str> {
        self.cgroup_path.split('/').filter(|seg| !seg.is_empty())
    }

    /// Returns `true` when both processes share the same cgroup hierarchy (`unified_v2`) and
    /// identical normalized cgroup path.
    #[must_use]
    pub fn same_cgroup_path(&self, other: &Self) -> bool {
        self.unified_v2 == other.unified_v2
            && normalize_cgroup_path(&self.cgroup_path) == normalize_cgroup_path(&other.cgroup_path)
    }

    /// Returns `true` when `self` and `descendant` share the same cgroup hierarchy and
    /// `self.cgroup_path` is equal to or a segment-boundary ancestor of `descendant.cgroup_path`.
    #[must_use]
    pub fn contains_cgroup(&self, descendant: &Self) -> bool {
        self.unified_v2 == descendant.unified_v2
            && cgroup_path_is_ancestor(&self.cgroup_path, &descendant.cgroup_path)
    }

    /// Returns `true` when both processes have a parsed `systemd_unit` with the same name.
    #[must_use]
    pub fn same_systemd_unit(&self, other: &Self) -> bool {
        self.systemd_unit.is_some() && self.systemd_unit == other.systemd_unit
    }

    /// Returns the deepest shared cgroup directory path when both processes use the same cgroup
    /// hierarchy, or `None` if their hierarchies differ or either path is invalid.
    #[must_use]
    pub fn common_cgroup_path(&self, other: &Self) -> Option<String> {
        if self.unified_v2 != other.unified_v2 {
            return None;
        }
        common_cgroup_path(&self.cgroup_path, &other.cgroup_path)
    }

    /// Classifies the cgroup relationship of `self` relative to `other`.
    #[must_use]
    pub fn compare(&self, other: &Self) -> CgroupRelation {
        if self.unified_v2 == other.unified_v2 {
            if self.same_cgroup_path(other) {
                return CgroupRelation::SameCgroup;
            }
            if cgroup_path_is_ancestor(&self.cgroup_path, &other.cgroup_path) {
                return CgroupRelation::AncestorCgroup;
            }
            if cgroup_path_is_ancestor(&other.cgroup_path, &self.cgroup_path) {
                return CgroupRelation::DescendantCgroup;
            }
        }
        if self.same_systemd_unit(other) {
            CgroupRelation::SameSystemdUnit
        } else {
            CgroupRelation::Different
        }
    }
}

/// Returns `true` when `ancestor` is equal to or a segment-boundary parent path of `descendant`.
///
/// Both paths must start with `'/'`. Trailing slashes are ignored, so `"/a/b/"` matches
/// `"/a/b/sandbox"`, whereas `"/a/b"` does **not** match `"/a/bar"`.
#[must_use]
pub fn cgroup_path_is_ancestor(ancestor: &str, descendant: &str) -> bool {
    let Some(anc) = normalize_cgroup_path(ancestor) else {
        return false;
    };
    let Some(desc) = normalize_cgroup_path(descendant) else {
        return false;
    };
    if anc == "/" || anc == desc {
        return true;
    }
    desc.strip_prefix(anc)
        .is_some_and(|rest| rest.starts_with('/'))
}

/// Returns the deepest shared segment-boundary cgroup path between `a` and `b`, or `None` if
/// either input is not an absolute `'/'`-prefixed cgroup path.
#[must_use]
pub fn common_cgroup_path(a: &str, b: &str) -> Option<String> {
    let norm_a = normalize_cgroup_path(a)?;
    let norm_b = normalize_cgroup_path(b)?;
    let mut out = String::new();
    for (seg_a, seg_b) in norm_a
        .split('/')
        .filter(|s| !s.is_empty())
        .zip(norm_b.split('/').filter(|s| !s.is_empty()))
    {
        if seg_a != seg_b {
            break;
        }
        out.push('/');
        out.push_str(seg_a);
    }
    if out.is_empty() {
        out.push('/');
    }
    Some(out)
}

/// Reads and parses `/proc/<pid>/cgroup` on demand.
///
/// # Blocking
/// Performs synchronous filesystem I/O against `/proc`. Offload off the UI dispatch thread in
/// interactive applications.
pub fn read_process_cgroup(pid: u32) -> Result<ProcessCgroupInfo> {
    read_process_cgroup_from(Path::new("/proc"), pid)
}

/// Reads and parses `<proc_root>/<pid>/cgroup` on demand.
///
/// # Blocking
/// Performs synchronous filesystem I/O. Offload off the UI dispatch thread in interactive
/// applications.
pub fn read_process_cgroup_from(proc_root: &Path, pid: u32) -> Result<ProcessCgroupInfo> {
    if pid == 0 {
        return Err(WaywiError::provider_unavailable(
            "invalid process ID 0".to_owned(),
        ));
    }
    let path = proc_root.join(pid.to_string()).join("cgroup");
    let raw = fs::read_to_string(path)?;
    parse_process_cgroup(pid, &raw)
}

/// Parses `/proc/<pid>/cgroup` contents into [`ProcessCgroupInfo`].
///
/// Prefers the unified cgroup v2 line (`0::/...`). On legacy/hybrid systems without a unified v2
/// line, falls back to the `name=systemd` controller entry if present.
pub fn parse_process_cgroup(pid: u32, contents: &str) -> Result<ProcessCgroupInfo> {
    if pid == 0 {
        return Err(WaywiError::provider_unavailable(
            "invalid process ID 0".to_owned(),
        ));
    }

    let mut fallback_systemd: Option<&str> = None;

    for line in contents.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.splitn(3, ':');
        let Some(hierarchy_id) = parts.next() else {
            continue;
        };
        let Some(controllers) = parts.next() else {
            continue;
        };
        let Some(cgroup_path) = parts.next() else {
            continue;
        };
        if cgroup_path.is_empty() {
            continue;
        }
        if hierarchy_id == "0" && controllers.is_empty() {
            return Ok(ProcessCgroupInfo {
                pid,
                cgroup_path: cgroup_path.to_owned(),
                systemd_unit: extract_systemd_unit(cgroup_path),
                unified_v2: true,
            });
        }
        if fallback_systemd.is_none() && controllers.split(',').any(|ctrl| ctrl == "name=systemd") {
            fallback_systemd = Some(cgroup_path);
        }
    }

    if let Some(cgroup_path) = fallback_systemd {
        return Ok(ProcessCgroupInfo {
            pid,
            cgroup_path: cgroup_path.to_owned(),
            systemd_unit: extract_systemd_unit(cgroup_path),
            unified_v2: false,
        });
    }

    Err(WaywiError::provider_unavailable(format!(
        "no unified cgroup v2 or systemd entry found for pid {pid}"
    )))
}

fn normalize_cgroup_path(path: &str) -> Option<&str> {
    if !path.starts_with('/') {
        return None;
    }
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        Some("/")
    } else {
        Some(trimmed)
    }
}

fn extract_systemd_unit(cgroup_path: &str) -> Option<String> {
    cgroup_path
        .rsplit('/')
        .find(|seg| !seg.is_empty() && (seg.ends_with(".scope") || seg.ends_with(".service")))
        .map(ToOwned::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_unified_v2_cgroup_and_systemd_scope() {
        let raw =
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-example-42195.scope\n";
        let info = parse_process_cgroup(42195, raw).expect("valid v2 cgroup");
        assert_eq!(info.pid, 42195);
        assert!(info.unified_v2);
        assert_eq!(
            info.cgroup_path,
            "/user.slice/user-1000.slice/user@1000.service/app.slice/app-example-42195.scope"
        );
        assert_eq!(
            info.systemd_unit.as_deref(),
            Some("app-example-42195.scope")
        );
    }

    #[test]
    fn finds_owning_systemd_unit_from_nested_subcgroup_and_prefers_v2() {
        let hybrid = "\
12:memory:/user.slice/user-1000.slice
1:name=systemd:/user.slice/user-1000.slice/legacy.scope
0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-flatpak-org.app-99.scope/sandbox
";
        let info = parse_process_cgroup(99, hybrid).expect("prefers unified v2");
        assert!(info.unified_v2);
        assert_eq!(
            info.systemd_unit.as_deref(),
            Some("app-flatpak-org.app-99.scope")
        );
    }

    #[test]
    fn falls_back_to_legacy_systemd_and_handles_root_and_invalid_inputs() {
        let legacy = "1:name=systemd:/system.slice/gamemoded.service\n";
        let info = parse_process_cgroup(777, legacy).expect("legacy fallback");
        assert!(!info.unified_v2);
        assert_eq!(info.systemd_unit.as_deref(), Some("gamemoded.service"));

        let root = "0::/\n";
        let root_info = parse_process_cgroup(1, root).expect("root cgroup");
        assert!(root_info.unified_v2);
        assert_eq!(root_info.cgroup_path, "/");
        assert_eq!(root_info.systemd_unit, None);

        assert!(parse_process_cgroup(0, root).is_err());
        assert!(parse_process_cgroup(10, "2:cpu,cpuacct:/foo\n").is_err());
    }

    #[test]
    fn cgroup_hierarchy_comparison_respects_segment_boundaries_and_sibling_scopes() {
        assert!(cgroup_path_is_ancestor("/", "/"));
        assert!(cgroup_path_is_ancestor("/", "/user.slice"));
        assert!(cgroup_path_is_ancestor("/a/b", "/a/b"));
        assert!(cgroup_path_is_ancestor("/a/b/", "/a/b/sandbox/"));
        assert!(!cgroup_path_is_ancestor("/a/b", "/a/bar"));
        assert!(!cgroup_path_is_ancestor("relative/path", "/relative/path"));

        assert_eq!(
            common_cgroup_path(
                "/user.slice/app.scope/worker-1",
                "/user.slice/app.scope/worker-2"
            )
            .as_deref(),
            Some("/user.slice/app.scope")
        );
        assert_eq!(common_cgroup_path("/a", "/b").as_deref(), Some("/"));
        assert_eq!(common_cgroup_path("invalid", "/a"), None);

        let parent =
            parse_process_cgroup(100, "0::/user.slice/app-flatpak-org.app-1.scope\n").unwrap();
        let child_a =
            parse_process_cgroup(101, "0::/user.slice/app-flatpak-org.app-1.scope/worker-a\n")
                .unwrap();
        let child_b =
            parse_process_cgroup(102, "0::/user.slice/app-flatpak-org.app-1.scope/worker-b\n")
                .unwrap();
        let other = parse_process_cgroup(200, "0::/user.slice/app-other-2.scope\n").unwrap();

        assert_eq!(parent.compare(&parent), CgroupRelation::SameCgroup);
        assert_eq!(parent.compare(&child_a), CgroupRelation::AncestorCgroup);
        assert_eq!(child_a.compare(&parent), CgroupRelation::DescendantCgroup);
        assert_eq!(child_a.compare(&child_b), CgroupRelation::SameSystemdUnit);
        assert_eq!(parent.compare(&other), CgroupRelation::Different);
        assert!(parent.contains_cgroup(&child_a));
        assert!(!child_a.contains_cgroup(&parent));
        assert!(child_a.same_systemd_unit(&child_b));
        assert_eq!(
            parent.cgroup_segments().collect::<Vec<_>>(),
            vec!["user.slice", "app-flatpak-org.app-1.scope"]
        );
    }

    #[test]
    fn reads_current_process_cgroup_on_linux() {
        let pid = std::process::id();
        let info = read_process_cgroup(pid).expect("current process /proc/<pid>/cgroup readable");
        assert_eq!(info.pid, pid);
        assert!(info.cgroup_path.starts_with('/'));
    }
}

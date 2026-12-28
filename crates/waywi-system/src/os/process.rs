//! Linux `/proc/<pid>/stat` parser, parent-PID ancestry walker, and process/cgroup lineage
//! comparison helpers.

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use waywi_core::error::{Result, WaywiError};

use super::cgroup::{CgroupRelation, ProcessCgroupInfo, read_process_cgroup_from};

/// Default upper bound on ancestor hops traversed by [`read_process_ancestry`] and
/// [`read_process_lineage`].
pub const DEFAULT_MAX_ANCESTRY_DEPTH: usize = 64;

/// Hard ceiling on ancestry walk depth to prevent unbounded traversal on cyclic or adversarial
/// procfs fixtures.
pub const MAX_ANCESTRY_DEPTH: usize = 256;

/// Process metadata parsed from `/proc/<pid>/stat`.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProcessStatInfo {
    /// Process ID (field 1).
    pub pid: u32,
    /// Process command name inside `(...)` (field 2).
    pub comm: String,
    /// Process state character such as `'R'`, `'S'`, `'D'`, `'Z'`, or `'T'` (field 3).
    pub state: char,
    /// Parent process ID, or `0` when the process has no parent in this namespace (field 4).
    pub ppid: u32,
    /// Process group ID (field 5).
    pub pgrp: u32,
    /// Session ID (field 6).
    pub session: u32,
    /// Process start time in clock ticks since system boot (field 22), when present.
    pub start_time_ticks: Option<u64>,
}

impl ProcessStatInfo {
    /// Returns the parent PID, or `None` when `ppid == 0`.
    #[inline]
    #[must_use]
    pub const fn parent_pid(&self) -> Option<u32> {
        if self.ppid == 0 {
            None
        } else {
            Some(self.ppid)
        }
    }
}

/// Process-tree ancestry relationship between two processes.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AncestryRelation {
    /// Both snapshots refer to the same process ID.
    SameProcess,
    /// The first process is a direct or transitive ancestor of the second (`hops >= 1`).
    Ancestor { hops: usize },
    /// The first process is a direct or transitive descendant of the second (`hops >= 1`).
    Descendant { hops: usize },
    /// Neither process is an ancestor of the other, but their ancestry chains share a nearest
    /// common ancestor PID (which may be PID `1` for unrelated processes).
    SharedAncestor { pid: u32 },
    /// No shared PID was observed within the collected ancestry chains.
    Unrelated,
}

/// Combined process-ancestry and cgroup-scope comparison between two processes.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProcessLineageMatch {
    /// Relationship derived from parent-PID ancestry chains.
    pub ancestry: AncestryRelation,
    /// Relationship derived from cgroup paths and systemd unit segments.
    pub cgroup: CgroupRelation,
    /// Shared systemd `.scope` or `.service` unit name when both processes belong to the same unit.
    pub shared_systemd_unit: Option<String>,
}

impl ProcessLineageMatch {
    /// Returns `true` when both snapshots identify the exact same PID.
    #[inline]
    #[must_use]
    pub const fn is_same_process(&self) -> bool {
        matches!(self.ancestry, AncestryRelation::SameProcess)
    }

    /// Returns `true` when both PIDs are identical or one is a direct/transitive ancestor of the
    /// other.
    #[inline]
    #[must_use]
    pub const fn is_direct_lineage(&self) -> bool {
        matches!(
            self.ancestry,
            AncestryRelation::SameProcess
                | AncestryRelation::Ancestor { .. }
                | AncestryRelation::Descendant { .. }
        )
    }

    /// Returns the nearest shared ancestor PID when it is greater than PID `1` (`init`), or `None`
    /// when the processes are unrelated or only meet at PID `1`.
    #[inline]
    #[must_use]
    pub const fn shared_non_init_ancestor(&self) -> Option<u32> {
        match self.ancestry {
            AncestryRelation::SharedAncestor { pid } if pid > 1 => Some(pid),
            _ => None,
        }
    }

    /// Returns `true` when both processes share the same cgroup, an ancestor/descendant cgroup
    /// hierarchy, or the same systemd unit.
    #[inline]
    #[must_use]
    pub const fn shares_cgroup_scope(&self) -> bool {
        matches!(
            self.cgroup,
            CgroupRelation::SameCgroup
                | CgroupRelation::AncestorCgroup
                | CgroupRelation::DescendantCgroup
                | CgroupRelation::SameSystemdUnit
        )
    }

    /// Returns `true` when both processes resolve to the same systemd `.scope` or `.service` unit.
    #[inline]
    #[must_use]
    pub const fn shares_systemd_unit(&self) -> bool {
        self.shared_systemd_unit.is_some()
    }
}

/// Snapshot of a process's parent-PID ancestry chain, optional `/proc/<pid>/stat` metadata, and
/// optional cgroup membership.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProcessLineage {
    /// Target process ID.
    pub pid: u32,
    /// Ordered PID chain starting with `pid` followed by `ppid`, grandparent, and so on.
    pub ancestry: Vec<u32>,
    /// Parsed `/proc/<pid>/stat` metadata for `pid`, when available.
    pub stat: Option<ProcessStatInfo>,
    /// Parsed `/proc/<pid>/cgroup` metadata for `pid`, when available.
    pub cgroup: Option<ProcessCgroupInfo>,
}

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<ProcessStatInfo>();
    assert_send_sync::<AncestryRelation>();
    assert_send_sync::<ProcessLineageMatch>();
    assert_send_sync::<ProcessLineage>();
};

impl ProcessLineage {
    /// Constructs a [`ProcessLineage`] from pre-parsed components without performing any I/O.
    #[must_use]
    pub fn from_parts(
        pid: u32,
        mut ancestry: Vec<u32>,
        stat: Option<ProcessStatInfo>,
        cgroup: Option<ProcessCgroupInfo>,
    ) -> Self {
        if ancestry.is_empty() && pid != 0 {
            ancestry.push(pid);
        }
        Self {
            pid,
            ancestry,
            stat,
            cgroup,
        }
    }

    /// Returns the immediate parent PID, if known.
    #[inline]
    #[must_use]
    pub fn parent_pid(&self) -> Option<u32> {
        self.ancestry
            .get(1)
            .copied()
            .or_else(|| self.stat.as_ref().and_then(ProcessStatInfo::parent_pid))
    }

    /// Returns the ordered ancestry slice starting with `self.pid`.
    #[inline]
    #[must_use]
    pub fn ancestry(&self) -> &[u32] {
        &self.ancestry
    }

    /// Returns `true` when `ancestor_pid` appears anywhere in [`Self::ancestry`].
    #[inline]
    #[must_use]
    pub fn has_ancestor(&self, ancestor_pid: u32) -> bool {
        self.ancestry.contains(&ancestor_pid)
    }

    /// Returns the hop distance from `self.pid` up to `ancestor_pid` (`0` for `self.pid`, `1` for
    /// immediate parent, etc.), or `None` if not present.
    #[inline]
    #[must_use]
    pub fn distance_to_ancestor(&self, ancestor_pid: u32) -> Option<usize> {
        self.ancestry.iter().position(|&p| p == ancestor_pid)
    }

    /// Returns the nearest common PID shared by `self.ancestry` and `other.ancestry`, if any.
    #[must_use]
    pub fn lowest_common_ancestor(&self, other: &Self) -> Option<u32> {
        self.ancestry
            .iter()
            .copied()
            .find(|&pid| other.ancestry.contains(&pid))
    }

    /// Compares process ancestry and cgroup membership between `self` and `other`.
    #[must_use]
    pub fn compare(&self, other: &Self) -> ProcessLineageMatch {
        let ancestry = if self.pid == other.pid {
            AncestryRelation::SameProcess
        } else if let Some(hops) = other.distance_to_ancestor(self.pid)
            && hops > 0
        {
            AncestryRelation::Ancestor { hops }
        } else if let Some(hops) = self.distance_to_ancestor(other.pid)
            && hops > 0
        {
            AncestryRelation::Descendant { hops }
        } else if let Some(pid) = self.lowest_common_ancestor(other) {
            AncestryRelation::SharedAncestor { pid }
        } else {
            AncestryRelation::Unrelated
        };

        let (cgroup, shared_systemd_unit) = match (&self.cgroup, &other.cgroup) {
            (Some(a), Some(b)) => {
                let rel = a.compare(b);
                let shared_unit = if a.same_systemd_unit(b) {
                    a.systemd_unit.clone()
                } else {
                    None
                };
                (rel, shared_unit)
            }
            _ => (CgroupRelation::Unavailable, None),
        };

        ProcessLineageMatch {
            ancestry,
            cgroup,
            shared_systemd_unit,
        }
    }
}

/// Parses Linux `/proc/<pid>/stat` contents into [`ProcessStatInfo`].
///
/// Safely handles process names (`comm`) containing spaces, newlines, or nested parentheses by
/// splitting on the first `'('` and last `')'`.
pub fn parse_process_stat(contents: &str) -> Result<ProcessStatInfo> {
    let open = contents.find('(').ok_or_else(|| {
        WaywiError::provider_unavailable("missing '(' delimiter in /proc/<pid>/stat".to_owned())
    })?;
    let close = contents.rfind(')').ok_or_else(|| {
        WaywiError::provider_unavailable("missing ')' delimiter in /proc/<pid>/stat".to_owned())
    })?;
    if close <= open {
        return Err(WaywiError::provider_unavailable(
            "malformed comm delimiters in /proc/<pid>/stat".to_owned(),
        ));
    }

    let pid_str = contents
        .get(..open)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            WaywiError::provider_unavailable("missing pid in /proc/<pid>/stat".to_owned())
        })?;
    let pid: u32 = pid_str.parse().map_err(|_| {
        WaywiError::provider_unavailable("invalid pid in /proc/<pid>/stat".to_owned())
    })?;
    if pid == 0 {
        return Err(WaywiError::provider_unavailable(
            "invalid process ID 0".to_owned(),
        ));
    }

    let comm = contents
        .get(open + 1..close)
        .ok_or_else(|| {
            WaywiError::provider_unavailable("invalid comm slice in /proc/<pid>/stat".to_owned())
        })?
        .to_owned();

    let rest = contents.get(close + 1..).unwrap_or("");
    let mut fields = rest.split_ascii_whitespace();

    let state_str = fields.next().ok_or_else(|| {
        WaywiError::provider_unavailable("missing state field in /proc/<pid>/stat".to_owned())
    })?;
    let mut state_chars = state_str.chars();
    let (Some(state), None) = (state_chars.next(), state_chars.next()) else {
        return Err(WaywiError::provider_unavailable(
            "invalid state field in /proc/<pid>/stat".to_owned(),
        ));
    };

    let ppid: u32 = fields.next().and_then(|s| s.parse().ok()).ok_or_else(|| {
        WaywiError::provider_unavailable("invalid ppid field in /proc/<pid>/stat".to_owned())
    })?;
    let pgrp: u32 = fields.next().and_then(|s| s.parse().ok()).ok_or_else(|| {
        WaywiError::provider_unavailable("invalid pgrp field in /proc/<pid>/stat".to_owned())
    })?;
    let session: u32 = fields.next().and_then(|s| s.parse().ok()).ok_or_else(|| {
        WaywiError::provider_unavailable("invalid session field in /proc/<pid>/stat".to_owned())
    })?;

    // Field 22 overall (`starttime`) is index 19 after `)`. We already consumed indices 0..=3,
    // so skip 15 intermediate fields (`4..=18`).
    let start_time_ticks = match fields.nth(15) {
        Some(raw) => Some(raw.parse::<u64>().map_err(|_| {
            WaywiError::provider_unavailable(
                "invalid starttime field in /proc/<pid>/stat".to_owned(),
            )
        })?),
        None => None,
    };

    Ok(ProcessStatInfo {
        pid,
        comm,
        state,
        ppid,
        pgrp,
        session,
        start_time_ticks,
    })
}

/// Parses the parent PID (`ppid`) from `/proc/<pid>/stat` contents (`None` when `ppid == 0`).
pub fn parse_parent_pid(contents: &str) -> Result<Option<u32>> {
    parse_process_stat(contents).map(|stat| stat.parent_pid())
}

/// Resolves a cycle-free, depth-bounded ancestry chain `[pid, ppid, ...]` using a caller-provided
/// parent lookup function (no filesystem I/O).
///
/// Stops when `read_ppid` returns `None`, `Some(0)`, a previously visited PID (cycle guard), or
/// when `max_depth` (clamped to `1..=MAX_ANCESTRY_DEPTH`) entries have been collected.
#[must_use]
pub fn resolve_ancestry_with<F>(pid: u32, max_depth: usize, mut read_ppid: F) -> Vec<u32>
where
    F: FnMut(u32) -> Option<u32>,
{
    if pid == 0 {
        return Vec::new();
    }
    let cap = max_depth.clamp(1, MAX_ANCESTRY_DEPTH);
    let mut chain = Vec::with_capacity(cap.min(16));
    let mut seen = HashSet::with_capacity(cap.min(16));
    chain.push(pid);
    seen.insert(pid);

    let mut current = pid;
    while chain.len() < cap {
        let Some(ppid) = read_ppid(current) else {
            break;
        };
        if ppid == 0 || !seen.insert(ppid) {
            break;
        }
        chain.push(ppid);
        current = ppid;
    }

    chain
}

/// Reads and parses `/proc/<pid>/stat`.
///
/// # Blocking
/// Performs synchronous filesystem I/O against `/proc`. Offload off the UI dispatch thread in
/// interactive applications.
pub fn read_process_stat(pid: u32) -> Result<ProcessStatInfo> {
    read_process_stat_from(Path::new("/proc"), pid)
}

/// Reads and parses `<proc_root>/<pid>/stat`.
///
/// # Blocking
/// Performs synchronous filesystem I/O. Offload off the UI dispatch thread in interactive
/// applications.
pub fn read_process_stat_from(proc_root: &Path, pid: u32) -> Result<ProcessStatInfo> {
    if pid == 0 {
        return Err(WaywiError::provider_unavailable(
            "invalid process ID 0".to_owned(),
        ));
    }
    let path = proc_root.join(pid.to_string()).join("stat");
    let raw = fs::read_to_string(path)?;
    parse_process_stat(&raw)
}

/// Reads the immediate parent PID of `pid` from `/proc/<pid>/stat`.
///
/// # Blocking
/// Performs synchronous filesystem I/O against `/proc`. Offload off the UI dispatch thread in
/// interactive applications.
pub fn read_parent_pid(pid: u32) -> Result<Option<u32>> {
    read_parent_pid_from(Path::new("/proc"), pid)
}

/// Reads the immediate parent PID of `pid` from `<proc_root>/<pid>/stat`.
///
/// # Blocking
/// Performs synchronous filesystem I/O. Offload off the UI dispatch thread in interactive
/// applications.
pub fn read_parent_pid_from(proc_root: &Path, pid: u32) -> Result<Option<u32>> {
    read_process_stat_from(proc_root, pid).map(|stat| stat.parent_pid())
}

/// Walks parent PIDs from `pid` up to [`DEFAULT_MAX_ANCESTRY_DEPTH`] hops against `/proc`.
///
/// Returns an error if `pid` itself cannot be read; unreadable or already-exited ancestors stop
/// the walk gracefully without failing.
///
/// # Blocking
/// Performs synchronous filesystem I/O against `/proc`. Offload off the UI dispatch thread in
/// interactive applications.
pub fn read_process_ancestry(pid: u32) -> Result<Vec<u32>> {
    read_process_ancestry_from(Path::new("/proc"), pid, DEFAULT_MAX_ANCESTRY_DEPTH)
}

/// Walks parent PIDs from `pid` up to `max_depth` (clamped to `1..=MAX_ANCESTRY_DEPTH`) against
/// `proc_root`.
///
/// # Blocking
/// Performs synchronous filesystem I/O. Offload off the UI dispatch thread in interactive
/// applications.
pub fn read_process_ancestry_from(
    proc_root: &Path,
    pid: u32,
    max_depth: usize,
) -> Result<Vec<u32>> {
    let first = read_process_stat_from(proc_root, pid)?;
    let first_ppid = first.parent_pid();
    let chain = resolve_ancestry_with(pid, max_depth, |cur| {
        if cur == pid {
            first_ppid
        } else {
            read_parent_pid_from(proc_root, cur).ok().flatten()
        }
    });
    Ok(chain)
}

/// Reads process metadata, parent-PID ancestry, and optional cgroup membership for `pid` from
/// `/proc`.
///
/// # Blocking
/// Performs synchronous filesystem I/O against `/proc`. Offload off the UI dispatch thread in
/// interactive applications.
pub fn read_process_lineage(pid: u32) -> Result<ProcessLineage> {
    read_process_lineage_from(Path::new("/proc"), pid, DEFAULT_MAX_ANCESTRY_DEPTH)
}

/// Reads process metadata, parent-PID ancestry, and optional cgroup membership for `pid` from
/// `proc_root`.
///
/// Returns an error if `pid`'s own `/proc/<pid>/stat` cannot be read; missing ancestors or
/// unavailable cgroup entries degrade cleanly.
///
/// # Blocking
/// Performs synchronous filesystem I/O. Offload off the UI dispatch thread in interactive
/// applications.
pub fn read_process_lineage_from(
    proc_root: &Path,
    pid: u32,
    max_depth: usize,
) -> Result<ProcessLineage> {
    let stat = read_process_stat_from(proc_root, pid)?;
    let first_ppid = stat.parent_pid();
    let ancestry = resolve_ancestry_with(pid, max_depth, |cur| {
        if cur == pid {
            first_ppid
        } else {
            read_parent_pid_from(proc_root, cur).ok().flatten()
        }
    });
    let cgroup = read_process_cgroup_from(proc_root, pid).ok();
    Ok(ProcessLineage {
        pid,
        ancestry,
        stat: Some(stat),
        cgroup,
    })
}

/// Reads lineage snapshots for `pid_a` and `pid_b` from `/proc` and compares their ancestry and
/// cgroup scopes.
///
/// # Blocking
/// Performs synchronous filesystem I/O against `/proc`. Offload off the UI dispatch thread in
/// interactive applications.
pub fn compare_pids(pid_a: u32, pid_b: u32) -> Result<ProcessLineageMatch> {
    compare_pids_from(Path::new("/proc"), pid_a, pid_b)
}

/// Reads lineage snapshots for `pid_a` and `pid_b` from `proc_root` and compares their ancestry
/// and cgroup scopes.
///
/// # Blocking
/// Performs synchronous filesystem I/O. Offload off the UI dispatch thread in interactive
/// applications.
pub fn compare_pids_from(proc_root: &Path, pid_a: u32, pid_b: u32) -> Result<ProcessLineageMatch> {
    let a = read_process_lineage_from(proc_root, pid_a, DEFAULT_MAX_ANCESTRY_DEPTH)?;
    if pid_a == pid_b {
        return Ok(a.compare(&a));
    }
    let b = read_process_lineage_from(proc_root, pid_b, DEFAULT_MAX_ANCESTRY_DEPTH)?;
    Ok(a.compare(&b))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[test]
    fn parses_proc_stat_with_spaces_nested_parens_newlines_and_starttime() {
        let raw = "42195 (Web Content (isolated)\n1) S 1000 42190 999 0 -1 4194304 100 0 0 0 12 3 0 0 20 0 8 0 987654321 1024000 500\n";
        let stat = parse_process_stat(raw).expect("valid stat");
        assert_eq!(stat.pid, 42195);
        assert_eq!(stat.comm, "Web Content (isolated)\n1");
        assert_eq!(stat.state, 'S');
        assert_eq!(stat.ppid, 1000);
        assert_eq!(stat.pgrp, 42190);
        assert_eq!(stat.session, 999);
        assert_eq!(stat.start_time_ticks, Some(987_654_321));
        assert_eq!(stat.parent_pid(), Some(1000));
        assert_eq!(parse_parent_pid(raw).unwrap(), Some(1000));

        // Short synthetic fixture without field 22 still parses cleanly with start_time_ticks = None.
        let short = "1 (systemd) S 0 1 1\n";
        let init = parse_process_stat(short).expect("valid minimal stat");
        assert_eq!(init.pid, 1);
        assert_eq!(init.parent_pid(), None);
        assert_eq!(init.start_time_ticks, None);

        // Reject invalid inputs cleanly.
        assert!(parse_process_stat("0 (swapper) S 0 0 0").is_err());
        assert!(parse_process_stat("123 no_parens S 1 1 1").is_err());
        assert!(parse_process_stat("123 )backwards( S 1 1 1").is_err());
        assert!(parse_process_stat("123 (app) RUNNING 1 1 1").is_err());
        assert!(parse_process_stat("123 (app) S bad 1 1").is_err());
    }

    #[test]
    fn resolve_ancestry_handles_cycles_self_loops_and_depth_caps() {
        // Normal chain: 300 -> 200 -> 100 -> 1 -> 0.
        let mut parents = HashMap::from([(300, 200), (200, 100), (100, 1), (1, 0)]);
        assert_eq!(
            resolve_ancestry_with(300, 16, |p| parents.get(&p).copied()),
            vec![300, 200, 100, 1]
        );
        assert_eq!(
            resolve_ancestry_with(300, 2, |p| parents.get(&p).copied()),
            vec![300, 200]
        );
        assert_eq!(resolve_ancestry_with(0, 16, |_| Some(1)), Vec::<u32>::new());

        // Self-loop and 2-node cycle terminate deterministically.
        parents.insert(50, 50);
        assert_eq!(
            resolve_ancestry_with(50, 16, |p| parents.get(&p).copied()),
            vec![50]
        );
        parents.insert(60, 61);
        parents.insert(61, 60);
        assert_eq!(
            resolve_ancestry_with(60, 16, |p| parents.get(&p).copied()),
            vec![60, 61]
        );

        // Hard ceiling clamps excessive max_depth cleanly.
        let long_chain = resolve_ancestry_with(10_000, 10_000, |p| Some(p + 1));
        assert_eq!(long_chain.len(), MAX_ANCESTRY_DEPTH);
    }

    #[test]
    fn synthetic_procfs_lineage_comparison_covers_launcher_flatpak_and_hidepid() {
        let root =
            std::env::temp_dir().join(format!("waywi-process-lineage-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);

        let write_proc = |pid: u32, comm: &str, ppid: u32, cg: Option<&str>| {
            let dir = root.join(pid.to_string());
            fs::create_dir_all(&dir).unwrap();
            fs::write(
                dir.join("stat"),
                format!("{pid} ({comm}) S {ppid} {pid} 1\n"),
            )
            .unwrap();
            if let Some(cg_raw) = cg {
                fs::write(dir.join("cgroup"), cg_raw).unwrap();
            }
        };

        // Launcher (100) -> sandbox parent (200) -> audio worker (201) & game child (202).
        // Ancestor PID 1 is intentionally absent to simulate hidepid=2 / restricted procfs.
        write_proc(
            100,
            "launcher",
            1,
            Some("0::/user.slice/app-flatpak-org.game-100.scope\n"),
        );
        write_proc(
            200,
            "bwrap",
            100,
            Some("0::/user.slice/app-flatpak-org.game-100.scope/sandbox\n"),
        );
        write_proc(
            201,
            "wine audio (thread)",
            200,
            Some("0::/user.slice/app-flatpak-org.game-100.scope/sandbox/audio\n"),
        );
        write_proc(
            202,
            "game.exe",
            200,
            Some("0::/user.slice/app-flatpak-org.game-100.scope/sandbox/main\n"),
        );
        write_proc(
            300,
            "unrelated",
            1,
            Some("0::/user.slice/app-editor-300.scope\n"),
        );

        let launcher_vs_audio = compare_pids_from(&root, 100, 201).expect("compare 100 vs 201");
        assert_eq!(
            launcher_vs_audio.ancestry,
            AncestryRelation::Ancestor { hops: 2 }
        );
        assert_eq!(launcher_vs_audio.cgroup, CgroupRelation::AncestorCgroup);
        assert!(launcher_vs_audio.is_direct_lineage());
        assert!(launcher_vs_audio.shares_cgroup_scope());
        assert_eq!(
            launcher_vs_audio.shared_systemd_unit.as_deref(),
            Some("app-flatpak-org.game-100.scope")
        );

        let audio_vs_game = compare_pids_from(&root, 201, 202).expect("compare siblings");
        assert_eq!(
            audio_vs_game.ancestry,
            AncestryRelation::SharedAncestor { pid: 200 }
        );
        assert_eq!(audio_vs_game.shared_non_init_ancestor(), Some(200));
        assert_eq!(audio_vs_game.cgroup, CgroupRelation::SameSystemdUnit);
        assert!(audio_vs_game.shares_cgroup_scope());

        let audio_vs_unrelated = compare_pids_from(&root, 201, 300).expect("compare unrelated");
        assert_eq!(
            audio_vs_unrelated.ancestry,
            AncestryRelation::SharedAncestor { pid: 1 }
        );
        assert_eq!(audio_vs_unrelated.shared_non_init_ancestor(), None);
        assert_eq!(audio_vs_unrelated.cgroup, CgroupRelation::Different);
        assert!(!audio_vs_unrelated.shares_cgroup_scope());

        let self_cmp = compare_pids_from(&root, 201, 201).expect("self compare");
        assert!(self_cmp.is_same_process());
        assert_eq!(self_cmp.cgroup, CgroupRelation::SameCgroup);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn reads_current_process_lineage_on_linux() {
        let pid = std::process::id();
        let lineage = read_process_lineage(pid).expect("current process lineage readable");
        assert_eq!(lineage.pid, pid);
        assert_eq!(lineage.ancestry().first().copied(), Some(pid));
        assert!(lineage.stat.as_ref().is_some_and(|s| s.pid == pid));
        assert!(lineage.has_ancestor(pid));
        assert_eq!(lineage.distance_to_ancestor(pid), Some(0));
    }
}

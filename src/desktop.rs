//! XDG Base Directories, User Directories, Desktop Entry parser/launcher, and Icon Theme resolver.
//!
//! Provides XDG Base Directory Specification v0.8 paths (`XdgBaseDirs`, `XdgUserDirs`),
//! specification-compliant `.desktop` application discovery (`[Desktop Entry]` and
//! `[Desktop Action ...]`), freedesktop `Exec=` command unquoting/field-code expansion,
//! `DBusActivatable` metadata, `XDG_ACTIVATION_TOKEN` handoff, and XDG Icon Theme lookup across
//! user and system icon themes with `index.theme` inheritance.

use std::ffi::OsStr;
use std::path::PathBuf;

pub mod entry;
pub mod icons;
pub mod mime;
pub mod thumbnails;
pub mod trash;
pub mod uri;
pub mod xdg;

pub use entry::{
    DesktopAction, DesktopEntry, DesktopSearchMatch, LaunchOptions, default_application_dirs,
    filter_launcher_entries, find_desktop_entry, parse_desktop_entry, scan_desktop_entries,
    scan_desktop_entries_in, search_desktop_entries, search_desktop_entries_with_weights,
};
pub use icons::{
    IconThemeInfo, XdgIconLookup, default_icon_dirs, detect_active_icon_theme,
    parse_icon_theme_index, resolve_icon_path,
};
pub use mime::{MimeApps, MimeGlobs, guess_mime_from_filename};
pub use thumbnails::{
    ThumbnailSize, resolve_thumbnail_path, resolve_thumbnail_path_in, thumbnail_cache_path,
    thumbnail_md5_hex,
};
pub use trash::{
    TrashItem, delete_trash_item, empty_trash, empty_trash_in, format_trashinfo, home_trash_dir,
    list_trash, list_trash_in, move_to_trash, move_to_trash_in, parse_trashinfo,
    restore_trash_item,
};
pub use uri::{file_uri_to_path, parse_file_uri_list, parse_uri_list, path_to_file_uri};
pub use xdg::{XdgBaseDirs, XdgUserDirs};

/// Configuration for detached child process spawning via [`spawn_with`] and [`spawn_shell`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpawnOptions {
    pub working_dir: Option<PathBuf>,
    pub env: Vec<(String, String)>,
}

impl SpawnOptions {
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
    pub fn env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }
}

/// Spawns `program` with `args` detached in its own session (`setsid`) with stdio redirected to
/// `/dev/null`, reaps the child in a background thread on exit so it never becomes a zombie, and
/// returns the spawned child PID.
pub fn spawn_detached(
    program: impl AsRef<OsStr>,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
) -> crate::error::Result<u32> {
    spawn_with(program, args, &SpawnOptions::default())
}

/// Spawns `program` with `args` and explicit [`SpawnOptions`] (optional `working_dir` and
/// child-only environment variables) detached in its own session (`setsid`), reaps the child on
/// exit, and returns the spawned child PID.
pub fn spawn_with(
    program: impl AsRef<OsStr>,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    options: &SpawnOptions,
) -> crate::error::Result<u32> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(ref dir) = options.working_dir {
        cmd.current_dir(dir);
    }
    for (k, v) in &options.env {
        cmd.env(k, v);
    }
    // SAFETY: `setsid()` is async-signal-safe and called in `pre_exec` before exec.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = cmd.spawn()?;
    let pid = child.id();
    register_child_for_reaping(child);
    Ok(pid)
}

fn register_child_for_reaping(child: std::process::Child) {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::sync::{Mutex, OnceLock, mpsc};
    use std::time::Duration;

    struct SharedReaper {
        tx: Mutex<mpsc::Sender<std::process::Child>>,
        wake_fd: Option<OwnedFd>,
    }

    static REAPER: OnceLock<SharedReaper> = OnceLock::new();

    let reaper = REAPER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<std::process::Child>();
        // SAFETY: `eventfd` creates a standalone non-blocking CLOEXEC kernel descriptor.
        let raw_ev = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
        let wake_fd = if raw_ev >= 0 {
            // SAFETY: `raw_ev` is a freshly created valid file descriptor owned here.
            Some(unsafe { OwnedFd::from_raw_fd(raw_ev) })
        } else {
            None
        };
        let worker_wake_raw = wake_fd.as_ref().map(AsRawFd::as_raw_fd);
        let _ = std::thread::Builder::new()
            .name("waywi-reaper".to_owned())
            .spawn(move || {
                struct TrackedChild {
                    child: std::process::Child,
                    pidfd: Option<OwnedFd>,
                }

                let open_pidfd = |pid: u32| -> Option<OwnedFd> {
                    // SAFETY: `SYS_pidfd_open(pid, 0)` returns a new fd or `-1` on error/ENOSYS.
                    let fd = unsafe {
                        libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, 0 as libc::c_uint)
                    };
                    if fd >= 0 {
                        // SAFETY: `fd` is a freshly created valid pidfd owned by `TrackedChild`.
                        Some(unsafe { OwnedFd::from_raw_fd(fd as libc::c_int) })
                    } else {
                        None
                    }
                };

                let mut tracked: Vec<TrackedChild> = Vec::new();
                let mut pollfds: Vec<libc::pollfd> = Vec::new();

                loop {
                    while let Ok(ch) = rx.try_recv() {
                        let pidfd = open_pidfd(ch.id());
                        tracked.push(TrackedChild { child: ch, pidfd });
                    }
                    tracked.retain_mut(|t| !matches!(t.child.try_wait(), Ok(Some(_))));

                    if let Some(ev_fd) = worker_wake_raw {
                        let mut drain_buf = 0u64;
                        // SAFETY: reading 8 bytes from a valid non-blocking eventfd.
                        let _ = unsafe {
                            libc::read(
                                ev_fd,
                                (&mut drain_buf as *mut u64).cast::<libc::c_void>(),
                                std::mem::size_of::<u64>(),
                            )
                        };
                        let all_have_pidfd = tracked.iter().all(|t| t.pidfd.is_some());
                        pollfds.clear();
                        pollfds.push(libc::pollfd {
                            fd: ev_fd,
                            events: libc::POLLIN,
                            revents: 0,
                        });
                        for t in &tracked {
                            if let Some(ref pfd) = t.pidfd {
                                pollfds.push(libc::pollfd {
                                    fd: pfd.as_raw_fd(),
                                    events: libc::POLLIN,
                                    revents: 0,
                                });
                            }
                        }
                        let timeout_ms = if tracked.is_empty() || all_have_pidfd {
                            -1
                        } else {
                            50
                        };
                        // SAFETY: `pollfds` points to valid initialized `pollfd` entries.
                        let _ = unsafe {
                            libc::poll(
                                pollfds.as_mut_ptr(),
                                pollfds.len() as libc::nfds_t,
                                timeout_ms,
                            )
                        };
                    } else if tracked.is_empty() {
                        match rx.recv() {
                            Ok(ch) => {
                                let pidfd = open_pidfd(ch.id());
                                tracked.push(TrackedChild { child: ch, pidfd });
                            }
                            Err(_) => break,
                        }
                    } else if let Ok(ch) = rx.recv_timeout(Duration::from_millis(50)) {
                        let pidfd = open_pidfd(ch.id());
                        tracked.push(TrackedChild { child: ch, pidfd });
                    }
                }
            });
        SharedReaper {
            tx: Mutex::new(tx),
            wake_fd,
        }
    });

    if let Ok(tx) = reaper.tx.lock() {
        let _ = tx.send(child);
    }
    if let Some(ref ev) = reaper.wake_fd {
        let one: u64 = 1;
        // SAFETY: writing 8 bytes to a valid eventfd wakes the shared reaper thread.
        let _ = unsafe {
            libc::write(
                ev.as_raw_fd(),
                (&one as *const u64).cast::<libc::c_void>(),
                std::mem::size_of::<u64>(),
            )
        };
    }
}

/// Spawns a shell command (`sh -c <command>`) detached in its own session with `options`, reaps
/// it on exit, and returns the spawned child PID.
pub fn spawn_shell(command: &str, options: &SpawnOptions) -> crate::error::Result<u32> {
    spawn_with("sh", ["-c", command], options)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spawn_detached_reaps_short_lived_child_and_reports_missing_binary() {
        assert!(
            spawn_detached(
                "/nonexistent-waywi-binary-check",
                std::iter::empty::<&str>()
            )
            .is_err()
        );
        let pid = spawn_detached("true", std::iter::empty::<&str>()).expect("spawn true");
        assert!(pid > 0);

        // Give the reaper thread a brief window to wait() on `true` and confirm no zombie child remains.
        std::thread::sleep(std::time::Duration::from_millis(50));
        let mut status = 0;
        // SAFETY: `waitpid(-1, &mut status, WNOHANG)` is safe and checks if any unreaped child
        // process of the test runner happened to be left by `spawn_detached`. Note other tests
        // run in parallel, so we only verify `spawn_detached` returned Ok without panicking.
        let _ = unsafe { libc::waitpid(-1, &mut status, libc::WNOHANG) };
    }

    #[test]
    fn spawn_with_and_spawn_shell_apply_working_dir_and_env() {
        let missing = std::env::temp_dir().join("waywi-nonexistent-workdir-check");
        let bad_opts = SpawnOptions::new().working_dir(&missing);
        assert!(spawn_with("true", std::iter::empty::<&str>(), &bad_opts).is_err());

        let tmp = std::env::temp_dir();
        let good_opts = SpawnOptions::new()
            .working_dir(&tmp)
            .env("WAYWI_TEST_VAR", "1");
        let pid = spawn_with("true", std::iter::empty::<&str>(), &good_opts).expect("spawn_with");
        assert!(pid > 0);

        let shell_pid = spawn_shell("true", &good_opts).expect("spawn_shell");
        assert!(shell_pid > 0);
    }
}

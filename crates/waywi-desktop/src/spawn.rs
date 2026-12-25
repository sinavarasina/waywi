//! Detached process spawning (`setsid`) and non-polling background child reaping via `eventfd`
//! and `pidfd_open` using `OwnedFd` / `CLOEXEC`.

use std::ffi::OsStr;
use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::Duration;

use rustix::event::{EventfdFlags, PollFd, PollFlags, Timespec, eventfd, poll};
use waywi_core::error::Result;
use waywi_core::sync::lock_recover;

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
///
/// # Blocking
///
/// Performs synchronous `fork`/`exec` process spawning.
pub fn spawn_detached(
    program: impl AsRef<OsStr>,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
) -> Result<u32> {
    spawn_with(program, args, &SpawnOptions::default())
}

/// Spawns `program` with `args` and explicit [`SpawnOptions`] (optional `working_dir` and
/// child-only environment variables) detached in its own session (`setsid`), reaps the child on
/// exit, and returns the spawned child PID.
///
/// # Blocking
///
/// Performs synchronous `fork`/`exec` process spawning.
pub fn spawn_with(
    program: impl AsRef<OsStr>,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    options: &SpawnOptions,
) -> Result<u32> {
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
    let detach_session = || {
        // SAFETY: `setsid()` is async-signal-safe per POSIX and invoked post-fork before exec.
        if unsafe { libc::setsid() } == -1 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    };
    // SAFETY: `detach_session` only invokes async-signal-safe `setsid()` and `errno` lookup.
    unsafe {
        cmd.pre_exec(detach_session);
    }
    let child = cmd.spawn()?;
    let pid = child.id();
    register_child_for_reaping(child);
    Ok(pid)
}

/// Spawns a shell command (`sh -c <command>`) detached in its own session with `options`, reaps
/// it on exit, and returns the spawned child PID.
///
/// # Blocking
///
/// Performs synchronous `fork`/`exec` process spawning.
pub fn spawn_shell(command: &str, options: &SpawnOptions) -> Result<u32> {
    spawn_with("sh", ["-c", command], options)
}

fn open_pidfd(pid: u32) -> Option<OwnedFd> {
    // SAFETY: `SYS_pidfd_open(pid, 0)` returns a new CLOEXEC pidfd or `-1` on error/ENOSYS.
    let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, 0 as libc::c_uint) };
    if raw >= 0 {
        // SAFETY: `raw` is a freshly created valid pidfd exclusively owned by this `OwnedFd`.
        Some(unsafe { OwnedFd::from_raw_fd(raw as libc::c_int) })
    } else {
        None
    }
}

fn register_child_for_reaping(child: Child) {
    struct SharedReaper {
        tx: Mutex<mpsc::Sender<Child>>,
        wake_fd: Option<Arc<OwnedFd>>,
    }

    static REAPER: OnceLock<SharedReaper> = OnceLock::new();

    let reaper = REAPER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Child>();
        let wake_fd = eventfd(0, EventfdFlags::NONBLOCK | EventfdFlags::CLOEXEC)
            .ok()
            .map(Arc::new);
        let worker_wake = wake_fd.as_ref().map(Arc::clone);

        if let Err(err) = std::thread::Builder::new()
            .name("waywi-reaper".to_owned())
            .spawn(move || {
                struct TrackedChild {
                    child: Child,
                    pidfd: Option<OwnedFd>,
                }

                let mut tracked: Vec<TrackedChild> = Vec::new();
                loop {
                    while let Ok(ch) = rx.try_recv() {
                        let pidfd = open_pidfd(ch.id());
                        tracked.push(TrackedChild { child: ch, pidfd });
                    }
                    tracked.retain_mut(|t| !matches!(t.child.try_wait(), Ok(Some(_))));

                    if let Some(ref ev) = worker_wake {
                        let mut drain_buf = [0u8; 8];
                        let _drained = rustix::io::read(ev.as_fd(), &mut drain_buf);

                        let all_have_pidfd = tracked.iter().all(|t| t.pidfd.is_some());
                        let mut pollfds: Vec<PollFd<'_>> = Vec::with_capacity(1 + tracked.len());
                        pollfds.push(PollFd::new(ev, PollFlags::IN));
                        for t in &tracked {
                            if let Some(ref pfd) = t.pidfd {
                                pollfds.push(PollFd::new(pfd, PollFlags::IN));
                            }
                        }
                        let timeout = if tracked.is_empty() || all_have_pidfd {
                            None
                        } else {
                            Some(Timespec {
                                tv_sec: 0,
                                tv_nsec: 50_000_000,
                            })
                        };
                        let _polled = poll(&mut pollfds, timeout.as_ref());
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
            })
        {
            tracing::warn!(error = %err, "failed to spawn background child reaper thread");
        }

        SharedReaper {
            tx: Mutex::new(tx),
            wake_fd,
        }
    });

    if let Err(err) = lock_recover(&reaper.tx).send(child) {
        tracing::debug!(error = %err, "failed to hand child to reaper thread");
    }
    if let Some(ref ev) = reaper.wake_fd {
        let one = 1u64.to_ne_bytes();
        let _woken = rustix::io::write(ev.as_fd(), &one);
    }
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

        // If `pidfd_open` succeeds before `true` exits, wait deterministically via `poll` (0 sleep).
        if let Some(pfd) = open_pidfd(pid) {
            let mut fds = [PollFd::new(&pfd, PollFlags::IN)];
            let timeout = Timespec {
                tv_sec: 1,
                tv_nsec: 0,
            };
            let _ready = poll(&mut fds, Some(&timeout));
        }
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

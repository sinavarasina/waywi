//! Interactive `polkit-agent-helper-1` PAM conversation runner with multi-step prompts,
//! secret zeroization, PID tracking, and clean `SIGKILL` cancellation.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};

use crate::dbus::worker::AsyncStopSignal;

use super::types::PolkitAgentEvent;

pub(crate) type ActivePolkitHelpers = Arc<Mutex<HashMap<String, u32>>>;
pub(crate) type HelperResponseMap = Arc<Mutex<HashMap<String, Arc<HelperResponseChannel>>>>;

/// Bounded single-conversation stdin response channel for an active `polkit-agent-helper-1`
/// process supporting multi-step PAM prompts (e.g. password + OTP/2FA).
pub(crate) struct HelperResponseChannel {
    state: Mutex<(VecDeque<String>, bool)>,
    cvar: Condvar,
}

impl HelperResponseChannel {
    pub(crate) fn new(initial_response: Option<String>) -> Arc<Self> {
        let mut queue = VecDeque::new();
        if let Some(resp) = initial_response {
            queue.push_back(resp);
        }
        Arc::new(Self {
            state: Mutex::new((queue, false)),
            cvar: Condvar::new(),
        })
    }

    /// Pushes a user response for the next waiting PAM prompt. Returns `false` if already closed.
    pub(crate) fn send(&self, response: String) -> bool {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.1 {
            let mut doomed = response;
            zeroize_string(&mut doomed);
            return false;
        }
        guard.0.push_back(response);
        self.cvar.notify_one();
        true
    }

    /// Waits for the next response string, returning `None` if closed/cancelled.
    fn recv(&self) -> Option<String> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while guard.0.is_empty() && !guard.1 {
            guard = self.cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
        }
        guard.0.pop_front()
    }

    /// Closes the channel, zeroizes any unread secret responses, and wakes any blocked helper.
    pub(crate) fn close(&self) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.1 = true;
        while let Some(mut s) = guard.0.pop_front() {
            zeroize_string(&mut s);
        }
        self.cvar.notify_all();
    }
}

impl Drop for HelperResponseChannel {
    fn drop(&mut self) {
        self.close();
    }
}

/// Terminal outcome of a single `polkit-agent-helper-1` invocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HelperOutcome {
    Success,
    Failure,
    Cancelled,
}

/// Overwrites string buffer bytes with zeros via volatile writes so credentials are not left in
/// freed heap memory.
pub(crate) fn zeroize_string(s: &mut String) {
    // SAFETY: writing zeros (`0u8`, valid ASCII/UTF-8) to the string's owned byte slice preserves
    // UTF-8 validity while preventing dead-store elimination.
    unsafe {
        let bytes = s.as_bytes_mut();
        for b in bytes.iter_mut() {
            std::ptr::write_volatile(b, 0);
        }
    }
    s.clear();
}

pub(crate) fn kill_polkit_helper_pid(pid: u32) {
    if let Ok(raw) = i32::try_from(pid)
        && let Some(p) = rustix::process::Pid::from_raw(raw)
    {
        let _ = rustix::process::kill_process(p, rustix::process::Signal::KILL);
    }
}

pub(crate) fn kill_polkit_helper_for_cookie(
    active: &ActivePolkitHelpers,
    responses: &HelperResponseMap,
    cookie: &str,
) {
    let ch = match responses.lock() {
        Ok(mut map) => map.remove(cookie),
        Err(poisoned) => poisoned.into_inner().remove(cookie),
    };
    if let Some(ch) = ch {
        ch.close();
    }
    let pid = match active.lock() {
        Ok(mut map) => map.remove(cookie),
        Err(poisoned) => poisoned.into_inner().remove(cookie),
    };
    if let Some(pid) = pid {
        kill_polkit_helper_pid(pid);
    }
}

pub(crate) fn kill_all_polkit_helpers(
    active: &ActivePolkitHelpers,
    responses: &HelperResponseMap,
) {
    let channels: Vec<Arc<HelperResponseChannel>> = match responses.lock() {
        Ok(mut map) => map.drain().map(|(_, c)| c).collect(),
        Err(poisoned) => poisoned.into_inner().drain().map(|(_, c)| c).collect(),
    };
    for ch in channels {
        ch.close();
    }
    let pids: Vec<u32> = match active.lock() {
        Ok(mut map) => map.drain().map(|(_, pid)| pid).collect(),
        Err(poisoned) => poisoned.into_inner().drain().map(|(_, pid)| pid).collect(),
    };
    for pid in pids {
        kill_polkit_helper_pid(pid);
    }
}

fn find_polkit_helper() -> Option<PathBuf> {
    if let Ok(override_path) = std::env::var("POLKIT_AGENT_HELPER_PATH") {
        let p = PathBuf::from(override_path);
        if p.is_absolute() && p.exists() {
            return Some(p);
        }
    }
    const CANDIDATES: &[&str] = &[
        "/usr/lib/polkit-1/polkit-agent-helper-1",
        "/usr/libexec/polkit-agent-helper-1",
        "/usr/lib/x86_64-linux-gnu/polkit-1/polkit-agent-helper-1",
        "/usr/lib/aarch64-linux-gnu/polkit-1/polkit-agent-helper-1",
        "/usr/lib64/polkit-1/polkit-agent-helper-1",
    ];
    CANDIDATES
        .iter()
        .find(|p| Path::new(p).exists())
        .map(PathBuf::from)
}

pub(crate) struct HelperRunCtx<'a> {
    pub(crate) user: &'a str,
    pub(crate) cookie: &'a str,
    pub(crate) response_channel: Arc<HelperResponseChannel>,
    pub(crate) sender: &'a calloop::channel::Sender<PolkitAgentEvent>,
    pub(crate) active_helpers: &'a ActivePolkitHelpers,
    pub(crate) responses: &'a HelperResponseMap,
    pub(crate) cancel: &'a AsyncStopSignal,
    pub(crate) stop: &'a AsyncStopSignal,
}

pub(crate) fn run_polkit_helper(ctx: HelperRunCtx<'_>) -> HelperOutcome {
    let Some(helper_path) = find_polkit_helper() else {
        let _ = ctx.sender.send(PolkitAgentEvent::HelperError {
            cookie: ctx.cookie.to_owned(),
            message: "polkit-agent-helper-1 binary not found".into(),
        });
        return HelperOutcome::Failure;
    };
    run_polkit_helper_binary(&helper_path, ctx)
}

fn run_polkit_helper_binary(helper_path: &Path, ctx: HelperRunCtx<'_>) -> HelperOutcome {
    if ctx.stop.is_stopped() || ctx.cancel.is_stopped() {
        return HelperOutcome::Cancelled;
    }

    let Ok(mut child) = Command::new(helper_path)
        .arg(ctx.user)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        let _ = ctx.sender.send(PolkitAgentEvent::HelperError {
            cookie: ctx.cookie.to_owned(),
            message: format!("failed to spawn {}", helper_path.display()),
        });
        return HelperOutcome::Failure;
    };

    if let Ok(mut map) = ctx.active_helpers.lock() {
        map.insert(ctx.cookie.to_owned(), child.id());
    }
    if let Ok(mut map) = ctx.responses.lock() {
        map.insert(ctx.cookie.to_owned(), Arc::clone(&ctx.response_channel));
    }

    let cleanup_registration = || {
        if let Ok(mut map) = ctx.responses.lock() {
            map.remove(ctx.cookie);
        }
        if let Ok(mut map) = ctx.active_helpers.lock() {
            map.remove(ctx.cookie);
        }
        ctx.response_channel.close();
    };

    if ctx.stop.is_stopped() || ctx.cancel.is_stopped() {
        let _ = child.kill();
        let _ = child.wait();
        cleanup_registration();
        return HelperOutcome::Cancelled;
    }

    let Some(mut stdin) = child.stdin.take() else {
        let _ = child.kill();
        let _ = child.wait();
        cleanup_registration();
        return HelperOutcome::Failure;
    };
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        cleanup_registration();
        return HelperOutcome::Failure;
    };

    if writeln!(stdin, "{}", ctx.cookie).is_err() || stdin.flush().is_err() {
        let _ = child.kill();
        let _ = child.wait();
        cleanup_registration();
        return HelperOutcome::Failure;
    }

    let mut outcome = HelperOutcome::Failure;
    let reader = BufReader::new(stdout);
    for line in reader.lines().map_while(std::result::Result::ok) {
        if ctx.stop.is_stopped() || ctx.cancel.is_stopped() {
            outcome = HelperOutcome::Cancelled;
            break;
        }
        let trimmed = line.trim();
        if let Some(prompt) = trimmed.strip_prefix("PAM_PROMPT_ECHO_OFF") {
            let prompt = prompt.strip_prefix(' ').unwrap_or(prompt);
            let _ = ctx.sender.send(PolkitAgentEvent::HelperPrompt {
                cookie: ctx.cookie.to_owned(),
                prompt: prompt.to_owned(),
                echo: false,
            });
            let Some(mut answer) = ctx.response_channel.recv() else {
                outcome = HelperOutcome::Cancelled;
                break;
            };
            let write_ok = writeln!(stdin, "{answer}").is_ok() && stdin.flush().is_ok();
            zeroize_string(&mut answer);
            if !write_ok {
                break;
            }
        } else if let Some(prompt) = trimmed.strip_prefix("PAM_PROMPT_ECHO_ON") {
            let prompt = prompt.strip_prefix(' ').unwrap_or(prompt);
            let _ = ctx.sender.send(PolkitAgentEvent::HelperPrompt {
                cookie: ctx.cookie.to_owned(),
                prompt: prompt.to_owned(),
                echo: true,
            });
            let Some(mut answer) = ctx.response_channel.recv() else {
                outcome = HelperOutcome::Cancelled;
                break;
            };
            let write_ok = writeln!(stdin, "{answer}").is_ok() && stdin.flush().is_ok();
            zeroize_string(&mut answer);
            if !write_ok {
                break;
            }
        } else if let Some(msg) = trimmed.strip_prefix("PAM_TEXT_INFO") {
            let msg = msg.strip_prefix(' ').unwrap_or(msg);
            let _ = ctx.sender.send(PolkitAgentEvent::HelperInfo {
                cookie: ctx.cookie.to_owned(),
                message: msg.to_owned(),
            });
        } else if let Some(msg) = trimmed.strip_prefix("PAM_ERROR_MSG") {
            let msg = msg.strip_prefix(' ').unwrap_or(msg);
            let _ = ctx.sender.send(PolkitAgentEvent::HelperError {
                cookie: ctx.cookie.to_owned(),
                message: msg.to_owned(),
            });
        } else if trimmed == "SUCCESS" {
            outcome = HelperOutcome::Success;
            break;
        } else if trimmed == "FAILURE" {
            outcome = HelperOutcome::Failure;
            break;
        }
    }

    drop(stdin);
    if outcome == HelperOutcome::Cancelled || ctx.stop.is_stopped() || ctx.cancel.is_stopped() {
        let _ = child.kill();
    }
    let _ = child.wait();
    cleanup_registration();

    if ctx.stop.is_stopped() || ctx.cancel.is_stopped() {
        HelperOutcome::Cancelled
    } else {
        outcome
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn multi_step_pam_helper_supports_initial_plus_followup_otp() {
        let dir = std::env::temp_dir().join(format!(
            "waywi-polkit-helper-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("mock-helper.sh");
        std::fs::write(
            &script,
            "#!/bin/sh\nread cookie\necho 'PAM_PROMPT_ECHO_OFF Password:'\nread pw\necho 'PAM_PROMPT_ECHO_ON OTP:'\nread otp\nif [ \"$cookie\" = 'ck-1' ] && [ \"$pw\" = 'secret' ] && [ \"$otp\" = '123456' ]; then\n  echo 'SUCCESS'\nelse\n  echo 'PAM_ERROR_MSG bad credentials'\n  echo 'FAILURE'\nfi\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let (tx, _rx) = calloop::channel::channel();
        let ch = HelperResponseChannel::new(Some("secret".to_owned()));
        let ch_writer = Arc::clone(&ch);
        let active: ActivePolkitHelpers = Arc::new(Mutex::new(HashMap::new()));
        let responses: HelperResponseMap = Arc::new(Mutex::new(HashMap::new()));
        let cancel = AsyncStopSignal::new();
        let stop = AsyncStopSignal::new();

        let feeder = std::thread::spawn(move || {
            ch_writer.send("123456".to_owned());
        });
        let outcome = run_polkit_helper_binary(
            &script,
            HelperRunCtx {
                user: "alice",
                cookie: "ck-1",
                response_channel: ch,
                sender: &tx,
                active_helpers: &active,
                responses: &responses,
                cancel: &cancel,
                stop: &stop,
            },
        );
        let _ = feeder.join();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(outcome, HelperOutcome::Success);
    }
}

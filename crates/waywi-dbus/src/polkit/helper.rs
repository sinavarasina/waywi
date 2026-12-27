//! Interactive Polkit PAM helper conversation runner supporting Polkit 127+ socket activation
//! (`/run/polkit/agent-helper.socket`) with automatic fallback to the legacy setuid
//! `polkit-agent-helper-1` binary, multi-step prompts, secret zeroization, bounded diagnostics,
//! and prompt cancellation across both transports.

use std::collections::{HashMap, VecDeque};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use waywi_core::SecretString;

use crate::worker::AsyncStopSignal;

use super::types::PolkitAgentEvent;

/// Standard systemd socket-activated Polkit agent helper endpoint introduced in Polkit 127.
pub(crate) const DEFAULT_POLKIT_HELPER_SOCKET: &str = "/run/polkit/agent-helper.socket";

/// Maximum wire line payload accepted by `polkit-agent-helper-1`'s `fgets(..., 4098, stdin)`.
const MAX_WIRE_TOKEN_BYTES: usize = 4096;

/// Hard cap on a single line read from the Polkit helper stream to prevent unbounded allocation.
const MAX_HELPER_LINE_BYTES: usize = 8192;

/// Hard cap on captured `stderr` diagnostics from a fallback helper child process.
const MAX_STDERR_BYTES: usize = 4096;

const DEFAULT_HELPER_CANDIDATES: &[&str] = &[
    "/usr/lib/polkit-1/polkit-agent-helper-1",
    "/usr/libexec/polkit-1/polkit-agent-helper-1",
    "/usr/libexec/polkit-agent-helper-1",
    "/usr/lib/x86_64-linux-gnu/polkit-1/polkit-agent-helper-1",
    "/usr/lib/aarch64-linux-gnu/polkit-1/polkit-agent-helper-1",
    "/usr/lib64/polkit-1/polkit-agent-helper-1",
    "/run/wrappers/bin/polkit-agent-helper-1",
];

fn lock_recover<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Active cancellation handle for a running Polkit helper session (socket or child process).
pub(crate) enum ActiveHelperHandle {
    ChildPid(u32),
    Socket(UnixStream),
}

impl ActiveHelperHandle {
    fn abort(&self) {
        match self {
            Self::ChildPid(pid) => kill_polkit_helper_pid(*pid),
            Self::Socket(stream) => {
                // Best-effort socket shutdown unblocks any in-flight read and signals EOF to the
                // socket-activated helper service; the peer may already have disconnected.
                let _ = stream.shutdown(Shutdown::Both);
            }
        }
    }
}

pub(crate) type ActivePolkitHelpers = Arc<Mutex<HashMap<String, ActiveHelperHandle>>>;
pub(crate) type HelperResponseMap = Arc<Mutex<HashMap<String, Arc<HelperResponseChannel>>>>;

/// Bounded single-conversation response channel for an active Polkit PAM helper session
/// supporting multi-step prompts (e.g. password + OTP/2FA) with volatile secret zeroization.
pub(crate) struct HelperResponseChannel {
    state: Mutex<(VecDeque<SecretString>, bool)>,
    cvar: Condvar,
}

impl HelperResponseChannel {
    pub(crate) fn new(initial_response: Option<SecretString>) -> Arc<Self> {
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
    pub(crate) fn send(&self, response: SecretString) -> bool {
        let mut guard = lock_recover(&self.state);
        if guard.1 {
            drop(response);
            return false;
        }
        guard.0.push_back(response);
        self.cvar.notify_one();
        true
    }

    /// Waits for the next secret response, returning `None` if closed/cancelled.
    fn recv(&self) -> Option<SecretString> {
        let mut guard = lock_recover(&self.state);
        while guard.0.is_empty() && !guard.1 {
            guard = self
                .cvar
                .wait(guard)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        guard.0.pop_front()
    }

    /// Closes the channel, drops (volatile-zeroizing) any unread responses, and wakes any waiter.
    pub(crate) fn close(&self) {
        let mut guard = lock_recover(&self.state);
        guard.1 = true;
        guard.0.clear();
        self.cvar.notify_all();
    }
}

impl Drop for HelperResponseChannel {
    fn drop(&mut self) {
        self.close();
    }
}

/// Terminal outcome of a single Polkit helper invocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HelperOutcome {
    Success,
    Failure,
    Cancelled,
}

/// Parsed wire protocol message emitted by `polkit-agent-helper-1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HelperLine<'a> {
    Prompt { prompt: &'a str, echo: bool },
    Info(&'a str),
    Error(&'a str),
    Success,
    Failure,
    Unknown,
}

/// Pure parser for a single line emitted by `polkit-agent-helper-1` (socket or stdout).
#[must_use]
pub(crate) fn parse_helper_line(line: &str) -> HelperLine<'_> {
    let trimmed = line.trim();
    if let Some(rest) = trimmed.strip_prefix("PAM_PROMPT_ECHO_OFF") {
        let prompt = rest.strip_prefix(' ').unwrap_or(rest);
        HelperLine::Prompt {
            prompt,
            echo: false,
        }
    } else if let Some(rest) = trimmed.strip_prefix("PAM_PROMPT_ECHO_ON") {
        let prompt = rest.strip_prefix(' ').unwrap_or(rest);
        HelperLine::Prompt { prompt, echo: true }
    } else if let Some(rest) = trimmed.strip_prefix("PAM_TEXT_INFO") {
        let msg = rest.strip_prefix(' ').unwrap_or(rest);
        HelperLine::Info(msg)
    } else if let Some(rest) = trimmed.strip_prefix("PAM_ERROR_MSG") {
        let msg = rest.strip_prefix(' ').unwrap_or(rest);
        HelperLine::Error(msg)
    } else if trimmed == "SUCCESS" {
        HelperLine::Success
    } else if trimmed == "FAILURE" {
        HelperLine::Failure
    } else {
        HelperLine::Unknown
    }
}

/// Validates a line-delimited wire token sent to `polkit-agent-helper-1` against control-byte
/// injection (`\n`, `\r`, `\0`) and the helper's 4096-byte `fgets` line buffer limit.
pub(crate) fn validate_wire_token(
    label: &str,
    value: &str,
    allow_empty: bool,
) -> Result<(), String> {
    if !allow_empty && value.is_empty() {
        return Err(format!("Polkit helper {label} cannot be empty"));
    }
    if value.len() > MAX_WIRE_TOKEN_BYTES {
        return Err(format!(
            "Polkit helper {label} exceeds {MAX_WIRE_TOKEN_BYTES}-byte protocol limit"
        ));
    }
    if value.bytes().any(|b| b == b'\n' || b == b'\r' || b == 0) {
        return Err(format!(
            "Polkit helper {label} contains forbidden control characters"
        ));
    }
    Ok(())
}

/// Reads a single newline-delimited line up to [`MAX_HELPER_LINE_BYTES`], discarding any overflow
/// bytes through the next newline so subsequent framing remains aligned.
fn read_bounded_line(reader: &mut impl BufRead, buf: &mut Vec<u8>) -> io::Result<Option<String>> {
    buf.clear();
    let n = reader
        .by_ref()
        .take(MAX_HELPER_LINE_BYTES as u64)
        .read_until(b'\n', buf)?;
    if n == 0 {
        return Ok(None);
    }
    if buf.last() != Some(&b'\n') && buf.len() == MAX_HELPER_LINE_BYTES {
        // Drain the remainder of the oversized line up to '\n' or EOF without allocating.
        let mut discard = [0u8; 256];
        loop {
            let chunk = reader.fill_buf()?;
            if chunk.is_empty() {
                break;
            }
            if let Some(pos) = chunk.iter().position(|&b| b == b'\n') {
                reader.consume(pos + 1);
                break;
            }
            let consume_len = chunk.len().min(discard.len());
            discard[..consume_len].copy_from_slice(&chunk[..consume_len]);
            reader.consume(consume_len);
        }
    }
    Ok(Some(String::from_utf8_lossy(buf).into_owned()))
}

pub(crate) fn kill_polkit_helper_pid(pid: u32) {
    if let Ok(raw) = i32::try_from(pid)
        && let Some(p) = rustix::process::Pid::from_raw(raw)
    {
        // Best-effort SIGKILL during cancellation/shutdown; the process may already have exited.
        let _ = rustix::process::kill_process(p, rustix::process::Signal::KILL);
    }
}

pub(crate) fn kill_polkit_helper_for_cookie(
    active: &ActivePolkitHelpers,
    responses: &HelperResponseMap,
    cookie: &str,
) {
    let ch = lock_recover(responses).remove(cookie);
    if let Some(ch) = ch {
        ch.close();
    }
    let handle = lock_recover(active).remove(cookie);
    if let Some(handle) = handle {
        handle.abort();
    }
}

pub(crate) fn kill_all_polkit_helpers(active: &ActivePolkitHelpers, responses: &HelperResponseMap) {
    let channels: Vec<Arc<HelperResponseChannel>> =
        lock_recover(responses).drain().map(|(_, c)| c).collect();
    for ch in channels {
        ch.close();
    }
    let handles: Vec<ActiveHelperHandle> = lock_recover(active).drain().map(|(_, h)| h).collect();
    for handle in handles {
        handle.abort();
    }
}

/// Injectable transport configuration separating runtime discovery from deterministic tests.
pub(crate) struct HelperTransportConfig {
    pub(crate) socket_path: PathBuf,
    pub(crate) explicit_helper_path: Option<PathBuf>,
    pub(crate) helper_candidates: Vec<PathBuf>,
    pub(crate) enforce_suid_check: bool,
}

impl HelperTransportConfig {
    pub(crate) fn from_runtime() -> Self {
        let explicit_helper_path = std::env::var_os("POLKIT_AGENT_HELPER_PATH")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute() && p.exists());
        Self {
            socket_path: PathBuf::from(DEFAULT_POLKIT_HELPER_SOCKET),
            explicit_helper_path,
            helper_candidates: DEFAULT_HELPER_CANDIDATES
                .iter()
                .map(PathBuf::from)
                .collect(),
            enforce_suid_check: true,
        }
    }
}

fn find_helper_in_candidates(candidates: &[PathBuf]) -> Option<PathBuf> {
    candidates.iter().find(|p| p.exists()).cloned()
}

/// Verifies that a fallback `polkit-agent-helper-1` binary can execute with root effective UID.
pub(crate) fn check_helper_permissions(path: &Path, effective_uid: u32) -> Result<(), String> {
    if effective_uid == 0 {
        return Ok(());
    }
    let meta = std::fs::metadata(path).map_err(|e| {
        format!(
            "cannot inspect Polkit helper binary {}: {e}",
            path.display()
        )
    })?;
    let mode = meta.mode() & 0o7777;
    if meta.uid() == 0 && (mode & 0o4000) != 0 {
        Ok(())
    } else {
        Err(format!(
            "fallback binary {} is not setuid root (uid={}, mode={mode:04o})",
            path.display(),
            meta.uid()
        ))
    }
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

fn emit_helper_error(ctx: &HelperRunCtx<'_>, message: String) {
    // Receiver disconnects only during agent teardown; safe to ignore send failure.
    let _ = ctx.sender.send(PolkitAgentEvent::HelperError {
        cookie: ctx.cookie.to_owned(),
        message,
    });
}

pub(crate) fn run_polkit_helper(ctx: HelperRunCtx<'_>) -> HelperOutcome {
    let cfg = HelperTransportConfig::from_runtime();
    run_polkit_helper_with_config(&cfg, ctx)
}

pub(crate) fn run_polkit_helper_with_config(
    cfg: &HelperTransportConfig,
    ctx: HelperRunCtx<'_>,
) -> HelperOutcome {
    if let Err(msg) = validate_wire_token("user", ctx.user, false) {
        emit_helper_error(&ctx, msg);
        return HelperOutcome::Failure;
    }
    if let Err(msg) = validate_wire_token("cookie", ctx.cookie, false) {
        emit_helper_error(&ctx, msg);
        return HelperOutcome::Failure;
    }
    if ctx.stop.is_stopped() || ctx.cancel.is_stopped() {
        return HelperOutcome::Cancelled;
    }

    if let Some(ref explicit_path) = cfg.explicit_helper_path {
        return run_polkit_helper_binary(explicit_path, ctx);
    }

    match UnixStream::connect(&cfg.socket_path) {
        Ok(stream) => run_polkit_helper_socket(stream, ctx),
        Err(socket_err) => {
            let Some(helper_path) = find_helper_in_candidates(&cfg.helper_candidates) else {
                emit_helper_error(
                    &ctx,
                    format!(
                        "Polkit helper socket {} unavailable ({socket_err}) and polkit-agent-helper-1 binary not found",
                        cfg.socket_path.display()
                    ),
                );
                return HelperOutcome::Failure;
            };
            if cfg.enforce_suid_check
                && let Err(perm_err) =
                    check_helper_permissions(&helper_path, rustix::process::geteuid().as_raw())
            {
                emit_helper_error(
                    &ctx,
                    format!(
                        "Polkit helper socket {} unavailable ({socket_err}) and {perm_err}; enable polkit-agent-helper.socket or restore setuid permissions",
                        cfg.socket_path.display()
                    ),
                );
                return HelperOutcome::Failure;
            }
            run_polkit_helper_binary(&helper_path, ctx)
        }
    }
}

struct ConversationReport {
    outcome: HelperOutcome,
    emitted_error: bool,
    io_error: Option<io::Error>,
}

fn run_pam_conversation<R: BufRead, W: Write>(
    mut reader: R,
    mut writer: W,
    ctx: &HelperRunCtx<'_>,
) -> ConversationReport {
    let mut outcome = HelperOutcome::Failure;
    let mut emitted_error = false;
    let mut io_error = None;
    let mut line_buf = Vec::with_capacity(256);

    loop {
        if ctx.stop.is_stopped() || ctx.cancel.is_stopped() {
            outcome = HelperOutcome::Cancelled;
            break;
        }
        let line = match read_bounded_line(&mut reader, &mut line_buf) {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(err) => {
                io_error = Some(err);
                break;
            }
        };
        if ctx.stop.is_stopped() || ctx.cancel.is_stopped() {
            outcome = HelperOutcome::Cancelled;
            break;
        }

        match parse_helper_line(&line) {
            HelperLine::Prompt { prompt, echo } => {
                // Best-effort event delivery; receiver only drops during shutdown.
                let _ = ctx.sender.send(PolkitAgentEvent::HelperPrompt {
                    cookie: ctx.cookie.to_owned(),
                    prompt: prompt.to_owned(),
                    echo,
                });
                let Some(answer) = ctx.response_channel.recv() else {
                    outcome = HelperOutcome::Cancelled;
                    break;
                };
                if let Err(msg) = validate_wire_token("response", answer.expose_secret(), true) {
                    emit_helper_error(ctx, msg);
                    emitted_error = true;
                    break;
                }
                let write_res = writer
                    .write_all(answer.expose_secret().as_bytes())
                    .and_then(|()| writer.write_all(b"\n"))
                    .and_then(|()| writer.flush());
                drop(answer);
                if let Err(err) = write_res {
                    io_error = Some(err);
                    break;
                }
            }
            HelperLine::Info(msg) => {
                // Best-effort event delivery; receiver only drops during shutdown.
                let _ = ctx.sender.send(PolkitAgentEvent::HelperInfo {
                    cookie: ctx.cookie.to_owned(),
                    message: msg.to_owned(),
                });
            }
            HelperLine::Error(msg) => {
                emit_helper_error(ctx, msg.to_owned());
                emitted_error = true;
            }
            HelperLine::Success => {
                outcome = HelperOutcome::Success;
                break;
            }
            HelperLine::Failure => {
                outcome = HelperOutcome::Failure;
                break;
            }
            HelperLine::Unknown => {}
        }
    }

    ConversationReport {
        outcome,
        emitted_error,
        io_error,
    }
}

fn cleanup_helper_registration(ctx: &HelperRunCtx<'_>) {
    lock_recover(ctx.responses).remove(ctx.cookie);
    lock_recover(ctx.active_helpers).remove(ctx.cookie);
    ctx.response_channel.close();
}

fn run_polkit_helper_socket(mut write_stream: UnixStream, ctx: HelperRunCtx<'_>) -> HelperOutcome {
    if ctx.stop.is_stopped() || ctx.cancel.is_stopped() {
        return HelperOutcome::Cancelled;
    }

    let Ok(read_stream) = write_stream.try_clone() else {
        emit_helper_error(&ctx, "failed to clone Polkit helper socket stream".into());
        return HelperOutcome::Failure;
    };
    let Ok(cancel_stream) = write_stream.try_clone() else {
        emit_helper_error(
            &ctx,
            "failed to clone Polkit helper socket cancel handle".into(),
        );
        return HelperOutcome::Failure;
    };

    lock_recover(ctx.active_helpers).insert(
        ctx.cookie.to_owned(),
        ActiveHelperHandle::Socket(cancel_stream),
    );
    lock_recover(ctx.responses).insert(ctx.cookie.to_owned(), Arc::clone(&ctx.response_channel));

    if ctx.stop.is_stopped() || ctx.cancel.is_stopped() {
        // Best-effort shutdown before returning Cancelled.
        let _ = write_stream.shutdown(Shutdown::Both);
        cleanup_helper_registration(&ctx);
        return HelperOutcome::Cancelled;
    }

    // Polkit 127+ `--socket-activated` protocol expects `<user>\n` followed by `<cookie>\n`.
    let handshake = writeln!(write_stream, "{}", ctx.user)
        .and_then(|()| writeln!(write_stream, "{}", ctx.cookie))
        .and_then(|()| write_stream.flush());
    if let Err(err) = handshake {
        // Best-effort shutdown on handshake failure.
        let _ = write_stream.shutdown(Shutdown::Both);
        cleanup_helper_registration(&ctx);
        if ctx.stop.is_stopped() || ctx.cancel.is_stopped() {
            return HelperOutcome::Cancelled;
        }
        emit_helper_error(
            &ctx,
            format!("Polkit helper socket handshake failed: {err}"),
        );
        return HelperOutcome::Failure;
    }

    let report = run_pam_conversation(BufReader::new(read_stream), &mut write_stream, &ctx);

    // Best-effort close notifies the socket-activated service that the conversation has ended.
    let _ = write_stream.shutdown(Shutdown::Both);
    cleanup_helper_registration(&ctx);

    if ctx.stop.is_stopped() || ctx.cancel.is_stopped() {
        return HelperOutcome::Cancelled;
    }
    if report.outcome == HelperOutcome::Failure
        && !report.emitted_error
        && let Some(err) = report.io_error
    {
        emit_helper_error(&ctx, format!("Polkit helper socket I/O error: {err}"));
    }
    report.outcome
}

fn read_bounded_stderr(stderr: Option<std::process::ChildStderr>) -> String {
    let Some(pipe) = stderr else {
        return String::new();
    };
    let mut bytes = Vec::new();
    // Best-effort diagnostic read after the child process has already exited.
    let _ = pipe.take(MAX_STDERR_BYTES as u64).read_to_end(&mut bytes);
    String::from_utf8_lossy(&bytes).trim().to_owned()
}

fn run_polkit_helper_binary(helper_path: &Path, ctx: HelperRunCtx<'_>) -> HelperOutcome {
    if ctx.stop.is_stopped() || ctx.cancel.is_stopped() {
        return HelperOutcome::Cancelled;
    }

    let Ok(mut child) = Command::new(helper_path)
        .arg(ctx.user)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    else {
        emit_helper_error(&ctx, format!("failed to spawn {}", helper_path.display()));
        return HelperOutcome::Failure;
    };

    lock_recover(ctx.active_helpers).insert(
        ctx.cookie.to_owned(),
        ActiveHelperHandle::ChildPid(child.id()),
    );
    lock_recover(ctx.responses).insert(ctx.cookie.to_owned(), Arc::clone(&ctx.response_channel));

    if ctx.stop.is_stopped() || ctx.cancel.is_stopped() {
        // Best-effort teardown on immediate cancellation.
        let _ = child.kill();
        let _ = child.wait();
        cleanup_helper_registration(&ctx);
        return HelperOutcome::Cancelled;
    }

    let Some(mut stdin) = child.stdin.take() else {
        // Best-effort teardown when piped stdin is missing.
        let _ = child.kill();
        let _ = child.wait();
        cleanup_helper_registration(&ctx);
        return HelperOutcome::Failure;
    };
    let Some(stdout) = child.stdout.take() else {
        // Best-effort teardown when piped stdout is missing.
        let _ = child.kill();
        let _ = child.wait();
        cleanup_helper_registration(&ctx);
        return HelperOutcome::Failure;
    };
    let stderr = child.stderr.take();

    if let Err(err) = writeln!(stdin, "{}", ctx.cookie).and_then(|()| stdin.flush()) {
        drop(stdin);
        // Best-effort teardown on cookie write failure.
        let _ = child.kill();
        let _ = child.wait();
        let stderr_msg = read_bounded_stderr(stderr);
        cleanup_helper_registration(&ctx);
        if ctx.stop.is_stopped() || ctx.cancel.is_stopped() {
            return HelperOutcome::Cancelled;
        }
        let msg = if stderr_msg.is_empty() {
            format!("Polkit helper cookie write failed: {err}")
        } else {
            stderr_msg
        };
        emit_helper_error(&ctx, msg);
        return HelperOutcome::Failure;
    }

    let report = run_pam_conversation(BufReader::new(stdout), &mut stdin, &ctx);

    drop(stdin);
    if report.outcome == HelperOutcome::Cancelled
        || ctx.stop.is_stopped()
        || ctx.cancel.is_stopped()
    {
        // Best-effort kill on cancellation.
        let _ = child.kill();
    }
    // Reap child before reading stderr so the write end of stderr is closed and cannot block.
    let _ = child.wait();
    let stderr_msg = read_bounded_stderr(stderr);
    cleanup_helper_registration(&ctx);

    if ctx.stop.is_stopped() || ctx.cancel.is_stopped() {
        return HelperOutcome::Cancelled;
    }
    if report.outcome == HelperOutcome::Failure && !report.emitted_error {
        if !stderr_msg.is_empty() {
            emit_helper_error(&ctx, stderr_msg);
        } else if let Some(err) = report.io_error {
            emit_helper_error(&ctx, format!("Polkit helper I/O error: {err}"));
        }
    }
    report.outcome
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn unique_temp_dir(prefix: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "waywi-{prefix}-{}-{}",
            std::process::id(),
            TEST_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn pure_parser_and_wire_validation_handle_all_messages_and_reject_control_bytes() {
        assert_eq!(
            parse_helper_line("PAM_PROMPT_ECHO_OFF Password: \n"),
            HelperLine::Prompt {
                prompt: "Password:",
                echo: false
            }
        );
        assert_eq!(
            parse_helper_line("PAM_PROMPT_ECHO_ON OTP code:\r\n"),
            HelperLine::Prompt {
                prompt: "OTP code:",
                echo: true
            }
        );
        assert_eq!(
            parse_helper_line("PAM_TEXT_INFO Touch security key"),
            HelperLine::Info("Touch security key")
        );
        assert_eq!(
            parse_helper_line("PAM_ERROR_MSG Account locked"),
            HelperLine::Error("Account locked")
        );
        assert_eq!(parse_helper_line("SUCCESS\n"), HelperLine::Success);
        assert_eq!(parse_helper_line("FAILURE\n"), HelperLine::Failure);
        assert_eq!(parse_helper_line("UNKNOWN_LINE"), HelperLine::Unknown);

        assert!(validate_wire_token("user", "alice", false).is_ok());
        assert!(validate_wire_token("user", "", false).is_err());
        assert!(validate_wire_token("response", "", true).is_ok());
        assert!(validate_wire_token("user", "alice\nbob", false).is_err());
        assert!(validate_wire_token("cookie", "ck\r1", false).is_err());
        assert!(validate_wire_token("response", "pw\0extra", true).is_err());
        let oversized = "a".repeat(MAX_WIRE_TOKEN_BYTES + 1);
        assert!(validate_wire_token("cookie", &oversized, false).is_err());
    }

    #[test]
    fn bounded_line_reader_handles_non_utf8_and_caps_oversized_lines() {
        let mut raw = Vec::new();
        raw.extend_from_slice(b"PAM_ERROR_MSG bad \xff byte\n");
        raw.extend_from_slice(&vec![b'x'; MAX_HELPER_LINE_BYTES + 512]);
        raw.push(b'\n');
        raw.extend_from_slice(b"SUCCESS\n");

        let mut reader = BufReader::new(raw.as_slice());
        let mut buf = Vec::new();

        let line1 = read_bounded_line(&mut reader, &mut buf).unwrap().unwrap();
        assert!(line1.starts_with("PAM_ERROR_MSG bad "));
        let line2 = read_bounded_line(&mut reader, &mut buf).unwrap().unwrap();
        assert_eq!(line2.len(), MAX_HELPER_LINE_BYTES);
        let line3 = read_bounded_line(&mut reader, &mut buf).unwrap().unwrap();
        assert_eq!(parse_helper_line(&line3), HelperLine::Success);
        assert!(read_bounded_line(&mut reader, &mut buf).unwrap().is_none());
    }

    #[test]
    fn socket_transport_sends_user_then_cookie_and_supports_multistep_pam() {
        let dir = unique_temp_dir("polkit-sock");
        let sock_path = dir.join("agent-helper.socket");
        let listener = UnixListener::bind(&sock_path).unwrap();

        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut user = String::new();
            let mut cookie = String::new();
            reader.read_line(&mut user).unwrap();
            reader.read_line(&mut cookie).unwrap();
            assert_eq!(user, "alice\n");
            assert_eq!(cookie, "ck-sock-1\n");

            writeln!(stream, "PAM_PROMPT_ECHO_OFF Password: ").unwrap();
            stream.flush().unwrap();
            let mut pw = String::new();
            reader.read_line(&mut pw).unwrap();
            assert_eq!(pw, "secret\n");

            writeln!(stream, "PAM_PROMPT_ECHO_ON OTP:").unwrap();
            stream.flush().unwrap();
            let mut otp = String::new();
            reader.read_line(&mut otp).unwrap();
            assert_eq!(otp, "654321\n");

            writeln!(stream, "SUCCESS").unwrap();
            stream.flush().unwrap();
        });

        let (tx, _rx) = calloop::channel::channel();
        let ch = HelperResponseChannel::new(Some(SecretString::new("secret")));
        let ch_writer = Arc::clone(&ch);
        let active: ActivePolkitHelpers = Arc::new(Mutex::new(HashMap::new()));
        let responses: HelperResponseMap = Arc::new(Mutex::new(HashMap::new()));
        let cancel = AsyncStopSignal::new();
        let stop = AsyncStopSignal::new();

        let feeder = std::thread::spawn(move || {
            ch_writer.send(SecretString::new("654321"));
        });

        let cfg = HelperTransportConfig {
            socket_path: sock_path,
            explicit_helper_path: None,
            helper_candidates: Vec::new(),
            enforce_suid_check: true,
        };
        let outcome = run_polkit_helper_with_config(
            &cfg,
            HelperRunCtx {
                user: "alice",
                cookie: "ck-sock-1",
                response_channel: ch,
                sender: &tx,
                active_helpers: &active,
                responses: &responses,
                cancel: &cancel,
                stop: &stop,
            },
        );
        feeder.join().unwrap();
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(outcome, HelperOutcome::Success);
    }

    #[test]
    fn socket_cancellation_unblocks_stalled_helper_read() {
        let dir = unique_temp_dir("polkit-sock-cancel");
        let sock_path = dir.join("agent-helper.socket");
        let listener = UnixListener::bind(&sock_path).unwrap();
        let (accepted_tx, accepted_rx) = std::sync::mpsc::channel::<()>();

        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            let _ = reader.read_line(&mut line);
            let _ = reader.read_line(&mut line);
            let _ = accepted_tx.send(());
            // Hold the connection open until the client shuts it down.
            let mut sink = Vec::new();
            let _ = reader.read_to_end(&mut sink);
        });

        let (tx, _rx) = calloop::channel::channel();
        let ch = HelperResponseChannel::new(None);
        let active: ActivePolkitHelpers = Arc::new(Mutex::new(HashMap::new()));
        let responses: HelperResponseMap = Arc::new(Mutex::new(HashMap::new()));
        let cancel = AsyncStopSignal::new();
        let stop = AsyncStopSignal::new();

        let active_c = Arc::clone(&active);
        let responses_c = Arc::clone(&responses);
        let cancel_c = cancel.clone();
        let canceller = std::thread::spawn(move || {
            accepted_rx.recv().unwrap();
            cancel_c.trigger();
            kill_polkit_helper_for_cookie(&active_c, &responses_c, "ck-cancel");
        });

        let cfg = HelperTransportConfig {
            socket_path: sock_path,
            explicit_helper_path: None,
            helper_candidates: Vec::new(),
            enforce_suid_check: true,
        };
        let outcome = run_polkit_helper_with_config(
            &cfg,
            HelperRunCtx {
                user: "alice",
                cookie: "ck-cancel",
                response_channel: ch,
                sender: &tx,
                active_helpers: &active,
                responses: &responses,
                cancel: &cancel,
                stop: &stop,
            },
        );
        canceller.join().unwrap();
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(outcome, HelperOutcome::Cancelled);
    }

    #[test]
    fn socket_missing_falls_back_to_binary_and_reports_non_suid_clearly() {
        let dir = unique_temp_dir("polkit-fallback");
        let missing_sock = dir.join("missing.socket");
        let script = dir.join("mock-helper.sh");
        std::fs::write(
            &script,
            "#!/bin/sh\nread cookie\necho 'PAM_PROMPT_ECHO_OFF Password:'\nread pw\necho 'PAM_PROMPT_ECHO_ON OTP:'\nread otp\nif [ \"$1\" = 'alice' ] && [ \"$cookie\" = 'ck-1' ] && [ \"$pw\" = 'secret' ] && [ \"$otp\" = '123456' ]; then\n  echo 'SUCCESS'\nelse\n  echo 'PAM_ERROR_MSG bad credentials'\n  echo 'FAILURE'\nfi\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        // 1. With enforce_suid_check = true (non-root), missing socket + 0755 binary emits a clear diagnostic.
        if rustix::process::geteuid().as_raw() != 0 {
            let (tx, rx) = calloop::channel::channel();
            let cfg_strict = HelperTransportConfig {
                socket_path: missing_sock.clone(),
                explicit_helper_path: None,
                helper_candidates: vec![script.clone()],
                enforce_suid_check: true,
            };
            let outcome = run_polkit_helper_with_config(
                &cfg_strict,
                HelperRunCtx {
                    user: "alice",
                    cookie: "ck-1",
                    response_channel: HelperResponseChannel::new(Some(SecretString::new("secret"))),
                    sender: &tx,
                    active_helpers: &Arc::new(Mutex::new(HashMap::new())),
                    responses: &Arc::new(Mutex::new(HashMap::new())),
                    cancel: &AsyncStopSignal::new(),
                    stop: &AsyncStopSignal::new(),
                },
            );
            assert_eq!(outcome, HelperOutcome::Failure);
            let mut saw_suid_diag = false;
            while let Ok(ev) = rx.try_recv() {
                if let PolkitAgentEvent::HelperError { message, .. } = ev
                    && message.contains("not setuid root")
                    && message.contains("polkit-agent-helper.socket")
                {
                    saw_suid_diag = true;
                }
            }
            assert!(saw_suid_diag, "expected clear setuid/socket diagnostic");
        }

        // 2. Fallback binary execution succeeds when socket is missing and SUID check is bypassed for mock script.
        let (tx, _rx) = calloop::channel::channel();
        let ch = HelperResponseChannel::new(Some(SecretString::new("secret")));
        let ch_writer = Arc::clone(&ch);
        let active: ActivePolkitHelpers = Arc::new(Mutex::new(HashMap::new()));
        let responses: HelperResponseMap = Arc::new(Mutex::new(HashMap::new()));
        let cancel = AsyncStopSignal::new();
        let stop = AsyncStopSignal::new();

        let feeder = std::thread::spawn(move || {
            ch_writer.send(SecretString::new("123456"));
        });
        let cfg_fallback = HelperTransportConfig {
            socket_path: missing_sock,
            explicit_helper_path: None,
            helper_candidates: vec![script],
            enforce_suid_check: false,
        };
        let outcome = run_polkit_helper_with_config(
            &cfg_fallback,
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
        feeder.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(outcome, HelperOutcome::Success);
    }

    #[test]
    fn fallback_binary_captures_stderr_on_failure() {
        let dir = unique_temp_dir("polkit-stderr");
        let script = dir.join("nosuid-helper.sh");
        std::fs::write(
            &script,
            "#!/bin/sh\necho 'polkit-agent-helper-1: needs to be setuid root' >&2\nexit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let (tx, rx) = calloop::channel::channel();
        let outcome = run_polkit_helper_binary(
            &script,
            HelperRunCtx {
                user: "alice",
                cookie: "ck-stderr",
                response_channel: HelperResponseChannel::new(None),
                sender: &tx,
                active_helpers: &Arc::new(Mutex::new(HashMap::new())),
                responses: &Arc::new(Mutex::new(HashMap::new())),
                cancel: &AsyncStopSignal::new(),
                stop: &AsyncStopSignal::new(),
            },
        );
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(outcome, HelperOutcome::Failure);
        let mut saw_stderr = false;
        while let Ok(ev) = rx.try_recv() {
            if let PolkitAgentEvent::HelperError { message, .. } = ev
                && message.contains("needs to be setuid root")
            {
                saw_stderr = true;
            }
        }
        assert!(saw_stderr, "expected captured stderr in HelperError");
    }
}

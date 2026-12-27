use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::WorkspaceTarget;
use waywi_core::error::{Result, WaywiError};

use super::types::{CommandOutcome, SwayOutput, SwayVersion, SwayWorkspace};

pub(super) const SWAY_MAGIC: &[u8; 6] = b"i3-ipc";
pub(super) const DEFAULT_TIMEOUT: Duration = Duration::from_secs(2);
pub(super) const MAX_PAYLOAD_BYTES: usize = 8 * 1024 * 1024;
const INITIAL_PAYLOAD_CAPACITY: usize = 4096;
const MAX_RELATIVE_STEPS: u32 = 64;

// Sway IPC request types.
const MSG_RUN_COMMAND: u32 = 0;
const MSG_GET_WORKSPACES: u32 = 1;
pub(super) const MSG_SUBSCRIBE: u32 = 2;
const MSG_GET_OUTPUTS: u32 = 3;
const MSG_GET_TREE: u32 = 4;
const MSG_GET_VERSION: u32 = 7;

/// Synchronous Sway IPC client implementing documented `i3-ipc` binary framing over `$SWAYSOCK`.
///
/// Reuses a persistent `UnixStream` connection across queries and automatically reconnects once if
/// the peer closes or resets the socket.
///
/// # Blocking I/O
/// Every query and command method on `SwayClient` performs synchronous Unix socket I/O (bounded by
/// [`Self::with_timeout`], default 2s). In interactive UI callbacks (`init`/`update`), clone the
/// client handle and offload calls to
/// `EffectCtx::spawn_blocking` so the UI thread never
/// stalls waiting on the compositor:
///
/// ```no_run
/// # use waywi_compositor::sway::SwayClient;
/// # fn example(client: &SwayClient) -> waywi_core::Result<()> {
/// let client = client.clone();
/// // ctx.spawn_blocking(move || client.workspaces(), Msg::WorkspacesLoaded);
/// let _ = client.workspaces()?;
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct SwayClient {
    socket_path: PathBuf,
    timeout: Duration,
    conn: Arc<Mutex<Option<UnixStream>>>,
}

impl SwayClient {
    pub fn from_env() -> Result<Self> {
        let raw = std::env::var_os("SWAYSOCK")
            .or_else(|| std::env::var_os("I3SOCK"))
            .ok_or_else(|| WaywiError::provider_unavailable("SWAYSOCK is not set".to_owned()))?;
        let path = PathBuf::from(raw);
        if !path.exists() {
            return Err(WaywiError::provider_unavailable(format!(
                "Sway socket does not exist at {}",
                path.display()
            )));
        }
        Ok(Self {
            socket_path: path,
            timeout: DEFAULT_TIMEOUT,
            conn: Arc::new(Mutex::new(None)),
        })
    }

    #[must_use]
    pub fn with_socket(socket_path: impl AsRef<Path>) -> Self {
        Self {
            socket_path: socket_path.as_ref().to_path_buf(),
            timeout: DEFAULT_TIMEOUT,
            conn: Arc::new(Mutex::new(None)),
        }
    }

    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout.max(Duration::from_millis(50));
        self.conn = Arc::new(Mutex::new(None));
        self
    }

    #[must_use]
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Queries all Sway workspaces (`GET_WORKSPACES`).
    ///
    /// # Blocking
    /// Performs synchronous Unix socket I/O; offload via `EffectCtx::spawn_blocking` in UI handlers.
    pub fn workspaces(&self) -> Result<Vec<SwayWorkspace>> {
        let (_, json) = self.request(MSG_GET_WORKSPACES, b"")?;
        serde_json::from_slice(&json)
            .map_err(|e| WaywiError::ipc(format!("failed to parse Sway workspaces: {e}")))
    }

    /// Queries all Sway outputs (`GET_OUTPUTS`).
    ///
    /// # Blocking
    /// Performs synchronous Unix socket I/O; offload via `EffectCtx::spawn_blocking` in UI handlers.
    pub fn outputs(&self) -> Result<Vec<SwayOutput>> {
        let (_, json) = self.request(MSG_GET_OUTPUTS, b"")?;
        serde_json::from_slice(&json)
            .map_err(|e| WaywiError::ipc(format!("failed to parse Sway outputs: {e}")))
    }

    /// Queries the full Sway container tree JSON (`GET_TREE`).
    ///
    /// # Blocking
    /// Performs synchronous Unix socket I/O; offload via `EffectCtx::spawn_blocking` in UI handlers.
    pub fn tree(&self) -> Result<serde_json::Value> {
        let (_, json) = self.request(MSG_GET_TREE, b"")?;
        serde_json::from_slice(&json)
            .map_err(|e| WaywiError::ipc(format!("failed to parse Sway tree: {e}")))
    }

    /// Queries running Sway version metadata (`GET_VERSION`).
    ///
    /// # Blocking
    /// Performs synchronous Unix socket I/O; offload via `EffectCtx::spawn_blocking` in UI handlers.
    pub fn version(&self) -> Result<SwayVersion> {
        let (_, json) = self.request(MSG_GET_VERSION, b"")?;
        serde_json::from_slice(&json)
            .map_err(|e| WaywiError::ipc(format!("failed to parse Sway version: {e}")))
    }

    /// Switches workspace safely using structured escaping (never `sh -c`).
    ///
    /// # Blocking
    /// Performs synchronous Unix socket I/O; offload via `EffectCtx::spawn_blocking` in UI handlers.
    pub fn switch_workspace<'a>(&self, target: impl Into<WorkspaceTarget<'a>>) -> Result<()> {
        let cmd = match target.into() {
            WorkspaceTarget::Id(n) => format!("workspace number {n}"),
            WorkspaceTarget::Name(name) => {
                if name.is_empty() {
                    return Err(WaywiError::ipc(
                        "Sway workspace name must not be empty".to_owned(),
                    ));
                }
                if name.bytes().any(|b| b == 0 || b == b'\n' || b == b'\r') {
                    return Err(WaywiError::ipc(
                        "workspace name contains control characters".to_owned(),
                    ));
                }
                let escaped = name.replace('\\', "\\\\").replace('"', "\\\"");
                format!("workspace \"{escaped}\"")
            }
            WorkspaceTarget::Relative {
                delta,
                existing_only,
            } => {
                if delta == 0 {
                    return Ok(());
                }
                let step = match (delta > 0, existing_only) {
                    (true, true) => "workspace next_on_output",
                    (false, true) => "workspace prev_on_output",
                    (true, false) => "workspace next",
                    (false, false) => "workspace prev",
                };
                let steps = delta.unsigned_abs().min(MAX_RELATIVE_STEPS);
                if steps == 1 {
                    step.to_owned()
                } else {
                    let mut chained = String::with_capacity((step.len() + 2) * steps as usize);
                    for i in 0..steps {
                        if i > 0 {
                            chained.push_str("; ");
                        }
                        chained.push_str(step);
                    }
                    chained
                }
            }
            WorkspaceTarget::Previous => "workspace back_and_forth".to_owned(),
        };
        self.raw_command(&cmd).map(|_| ())
    }

    /// Switches all keyboards to the next XKB layout (`input type:keyboard xkb_switch_layout next`).
    ///
    /// # Blocking
    /// Performs synchronous Unix socket I/O; offload via `EffectCtx::spawn_blocking` in UI handlers.
    pub fn next_keyboard_layout(&self) -> Result<()> {
        self.raw_command("input type:keyboard xkb_switch_layout next")
            .map(|_| ())
    }

    /// Switches all keyboards to a specific zero-based XKB layout index.
    ///
    /// # Blocking
    /// Performs synchronous Unix socket I/O; offload via `EffectCtx::spawn_blocking` in UI handlers.
    pub fn switch_keyboard_layout(&self, index: u32) -> Result<()> {
        self.raw_command(&format!("input type:keyboard xkb_switch_layout {index}"))
            .map(|_| ())
    }

    /// Powers display output(s) off (`output = None` targets all outputs via `*`).
    ///
    /// Uses Sway's `output <target> power off` syntax and transparently falls back to legacy
    /// `output <target> dpms off` on older Sway releases.
    ///
    /// # Blocking
    /// Performs synchronous Unix socket I/O; offload via `EffectCtx::spawn_blocking` in UI handlers.
    pub fn dpms_off(&self, output: Option<&str>) -> Result<()> {
        self.set_output_power_ipc(output, "off")
    }

    /// Powers display output(s) on (`output = None` targets all outputs via `*`).
    ///
    /// Uses Sway's `output <target> power on` syntax and transparently falls back to legacy
    /// `output <target> dpms on` on older Sway releases.
    ///
    /// # Blocking
    /// Performs synchronous Unix socket I/O; offload via `EffectCtx::spawn_blocking` in UI handlers.
    pub fn dpms_on(&self, output: Option<&str>) -> Result<()> {
        self.set_output_power_ipc(output, "on")
    }

    fn set_output_power_ipc(&self, output: Option<&str>, state: &'static str) -> Result<()> {
        let target = format_output_target(output)?;
        match self.raw_command(&format!("output {target} power {state}")) {
            Ok(_) => Ok(()),
            Err(_) => self
                .raw_command(&format!("output {target} dpms {state}"))
                .map(|_| ()),
        }
    }

    /// Low-level raw Sway `RUN_COMMAND` IPC invocation without shell execution.
    ///
    /// Returns the raw JSON reply string from Sway after validating that all command outcomes
    /// reported `success: true`.
    ///
    /// # Blocking
    /// Performs synchronous Unix socket I/O; offload via `EffectCtx::spawn_blocking` in UI handlers.
    pub fn raw_command(&self, command: &str) -> Result<String> {
        let (_, json) = self.request(MSG_RUN_COMMAND, command.as_bytes())?;
        let outcomes: Vec<CommandOutcome> = serde_json::from_slice(&json)
            .map_err(|e| WaywiError::ipc(format!("failed to parse Sway command reply: {e}")))?;
        for out in outcomes {
            if !out.success {
                return Err(WaywiError::ipc(
                    out.error
                        .unwrap_or_else(|| "Sway command failed".to_owned()),
                ));
            }
        }
        Ok(String::from_utf8_lossy(&json).into_owned())
    }

    fn open_stream(&self) -> Result<UnixStream> {
        let stream = UnixStream::connect(&self.socket_path).map_err(|e| {
            WaywiError::ipc(format!(
                "failed to connect to Sway socket {}: {e}",
                self.socket_path.display()
            ))
        })?;
        stream.set_read_timeout(Some(self.timeout))?;
        stream.set_write_timeout(Some(self.timeout))?;
        Ok(stream)
    }

    fn request(&self, msg_type: u32, payload: &[u8]) -> Result<(u32, Vec<u8>)> {
        let mut guard = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let was_reused = guard.is_some();
        if guard.is_none() {
            *guard = Some(self.open_stream()?);
        }

        let res = {
            let stream = guard.as_mut().expect("stream initialized");
            write_frame(stream, msg_type, payload).and_then(|()| read_frame(stream))
        };

        match res {
            Ok(reply) => Ok(reply),
            Err(first_err) => {
                *guard = None;
                if !was_reused {
                    return Err(first_err);
                }
                let mut fresh = self.open_stream()?;
                let retry = write_frame(&mut fresh, msg_type, payload)
                    .and_then(|()| read_frame(&mut fresh));
                match retry {
                    Ok(reply) => {
                        *guard = Some(fresh);
                        Ok(reply)
                    }
                    Err(e) => Err(e),
                }
            }
        }
    }
}

/// Encodes one Sway `i3-ipc` binary frame (`"i3-ipc" || u32 len || u32 type || payload`).
fn format_output_target(output: Option<&str>) -> Result<String> {
    match output {
        None => Ok("*".to_owned()),
        Some(name) => {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                return Err(WaywiError::ipc(
                    "Sway output name must not be empty".to_owned(),
                ));
            }
            if trimmed.bytes().any(|b| b == 0 || b == b'\n' || b == b'\r') {
                return Err(WaywiError::ipc(
                    "Sway output name contains control characters".to_owned(),
                ));
            }
            let escaped = trimmed.replace('\\', "\\\\").replace('"', "\\\"");
            Ok(format!("\"{escaped}\""))
        }
    }
}

pub(crate) fn encode_frame(msg_type: u32, payload: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(14 + payload.len());
    frame.extend_from_slice(SWAY_MAGIC);
    frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    frame.extend_from_slice(&msg_type.to_le_bytes());
    frame.extend_from_slice(payload);
    frame
}

pub(crate) fn write_frame(stream: &mut impl Write, msg_type: u32, payload: &[u8]) -> Result<()> {
    let frame = encode_frame(msg_type, payload);
    stream.write_all(&frame)?;
    stream.flush()?;
    Ok(())
}

pub(crate) fn read_frame(stream: &mut impl Read) -> Result<(u32, Vec<u8>)> {
    let mut header = [0u8; 14];
    stream.read_exact(&mut header)?;
    if &header[..6] != SWAY_MAGIC {
        return Err(WaywiError::ipc(
            "invalid Sway IPC frame magic header".to_owned(),
        ));
    }
    let len = u32::from_le_bytes([header[6], header[7], header[8], header[9]]) as usize;
    let msg_type = u32::from_le_bytes([header[10], header[11], header[12], header[13]]);
    if len > MAX_PAYLOAD_BYTES {
        return Err(WaywiError::ipc(format!(
            "Sway IPC frame length {len} exceeds {MAX_PAYLOAD_BYTES} byte limit"
        )));
    }
    let mut payload = Vec::with_capacity(len.min(INITIAL_PAYLOAD_CAPACITY));
    if len > 0 {
        let read = stream.by_ref().take(len as u64).read_to_end(&mut payload)?;
        if read != len {
            return Err(WaywiError::ipc(format!(
                "truncated Sway IPC frame payload: expected {len} bytes, got {read}"
            )));
        }
    }
    Ok((msg_type, payload))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::os::unix::net::UnixListener;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static SWAY_SOCK_SEQ: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn read_frame_validates_magic_limit_and_truncated_payloads_without_eager_oom() {
        let frame = encode_frame(MSG_GET_VERSION, br#"{"major":1}"#);
        let mut cursor = Cursor::new(frame);
        let (msg_type, payload) = read_frame(&mut cursor).unwrap();
        assert_eq!(msg_type, MSG_GET_VERSION);
        assert_eq!(payload, br#"{"major":1}"#);

        // Invalid magic header is rejected.
        let mut bad_magic = Cursor::new(b"notipc\x00\x00\x00\x00\x00\x00\x00\x00".to_vec());
        assert!(read_frame(&mut bad_magic).is_err());

        // Oversized frame length (> 8 MiB) is rejected.
        let mut oversized = Vec::from(&SWAY_MAGIC[..]);
        oversized.extend_from_slice(&((MAX_PAYLOAD_BYTES as u32) + 1).to_le_bytes());
        oversized.extend_from_slice(&0u32.to_le_bytes());
        assert!(read_frame(&mut Cursor::new(oversized)).is_err());

        // Header claiming 4 MiB with only 3 trailing bytes fails cleanly as truncated without
        // pre-allocating 4 MiB.
        let mut truncated = Vec::from(&SWAY_MAGIC[..]);
        truncated.extend_from_slice(&(4u32 * 1024 * 1024).to_le_bytes());
        truncated.extend_from_slice(&MSG_GET_WORKSPACES.to_le_bytes());
        truncated.extend_from_slice(b"abc");
        let err = read_frame(&mut Cursor::new(truncated)).unwrap_err();
        assert!(err.to_string().contains("truncated"));
    }

    #[test]
    fn switch_workspace_handles_all_workspace_target_variants() {
        let dir = std::env::temp_dir().join(format!(
            "waywi-sway-client-{}-{}",
            std::process::id(),
            SWAY_SOCK_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("sway.sock");
        let listener = UnixListener::bind(&sock).unwrap();

        let srv = std::thread::spawn(move || {
            let mut cmds = Vec::new();
            for _ in 0..8 {
                let (mut stream, _) = listener.accept().unwrap();
                let (msg_type, payload) = read_frame(&mut stream).unwrap();
                assert_eq!(msg_type, MSG_RUN_COMMAND);
                cmds.push(String::from_utf8(payload).unwrap());
                write_frame(&mut stream, MSG_RUN_COMMAND, br#"[{"success":true}]"#).unwrap();
            }
            cmds
        });

        let client = SwayClient::with_socket(&sock);
        client.switch_workspace(3).unwrap();
        client.switch_workspace(r#"dev "1""#).unwrap();
        client
            .switch_workspace(WorkspaceTarget::Relative {
                delta: 1,
                existing_only: true,
            })
            .unwrap();
        client
            .switch_workspace(WorkspaceTarget::Relative {
                delta: -1,
                existing_only: true,
            })
            .unwrap();
        client
            .switch_workspace(WorkspaceTarget::Relative {
                delta: 2,
                existing_only: false,
            })
            .unwrap();
        client
            .switch_workspace(WorkspaceTarget::Relative {
                delta: 0,
                existing_only: true,
            })
            .unwrap();
        client.switch_workspace(WorkspaceTarget::Previous).unwrap();

        let numbered = SwayWorkspace {
            num: 7,
            name: "7:code".to_owned(),
            ..SwayWorkspace::default()
        };
        client.switch_workspace(&numbered).unwrap();

        let named = SwayWorkspace {
            num: -1,
            name: "music".to_owned(),
            ..SwayWorkspace::default()
        };
        client.switch_workspace(&named).unwrap();

        assert!(client.switch_workspace("").is_err());
        assert!(client.switch_workspace("bad\nname").is_err());

        let seen = srv.join().unwrap();
        assert_eq!(
            seen,
            vec![
                "workspace number 3",
                "workspace \"dev \\\"1\\\"\"",
                "workspace next_on_output",
                "workspace prev_on_output",
                "workspace next; workspace next",
                "workspace back_and_forth",
                "workspace number 7",
                "workspace \"music\"",
            ]
        );

        let _removed = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dpms_commands_use_power_with_legacy_dpms_fallback_and_escape_outputs() {
        let dir = std::env::temp_dir().join(format!(
            "waywi-sway-dpms-{}-{}",
            std::process::id(),
            SWAY_SOCK_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("sway.sock");
        let listener = UnixListener::bind(&sock).unwrap();

        let srv = std::thread::spawn(move || {
            let mut cmds = Vec::new();
            for idx in 0..4 {
                let (mut stream, _) = listener.accept().unwrap();
                let (msg_type, payload) = read_frame(&mut stream).unwrap();
                assert_eq!(msg_type, MSG_RUN_COMMAND);
                cmds.push(String::from_utf8(payload).unwrap());
                let reply: &[u8] = if idx == 2 {
                    br#"[{"success":false,"error":"unknown command power"}]"#
                } else {
                    br#"[{"success":true}]"#
                };
                write_frame(&mut stream, MSG_RUN_COMMAND, reply).unwrap();
            }
            cmds
        });

        let client = SwayClient::with_socket(&sock);
        client.dpms_off(None).unwrap();
        client.dpms_on(Some("DP-1")).unwrap();
        // Third call simulates older Sway rejecting `power`, falling back to `dpms`.
        client.dpms_off(Some("eDP-1")).unwrap();
        assert!(client.dpms_on(Some("")).is_err());
        assert!(client.dpms_off(Some("DP-1\nexec bad")).is_err());

        let seen = srv.join().unwrap();
        assert_eq!(
            seen,
            vec![
                "output * power off",
                "output \"DP-1\" power on",
                "output \"eDP-1\" power off",
                "output \"eDP-1\" dpms off",
            ]
        );
        let _removed = std::fs::remove_dir_all(&dir);
    }
}

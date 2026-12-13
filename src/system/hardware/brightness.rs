//! Laptop backlight sysfs control and background DDC/CI external monitor luminance worker
//! (`/dev/i2c-*`, VCP `0x10`).

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::error::{Result, WaywiError};
use crate::system::sysfs::{read_sysfs_string, read_sysfs_u64};

/// VESA MCCS VCP code for display Luminance / Brightness.
pub const VCP_LUMINANCE: u8 = 0x10;
const DDC_I2C_ADDR: usize = 0x37;
const I2C_SLAVE_IOCTL: rustix::ioctl::Opcode = 0x0703;
/// VESA DDC/CI v1.1 mandates >= 40ms between a `Get VCP` write and reply read.
const DDC_READ_SETTLE: Duration = Duration::from_millis(45);
/// VESA DDC/CI v1.1 mandates >= 50ms after a `Set VCP` write before the next command.
const DDC_WRITE_SETTLE: Duration = Duration::from_millis(50);
const DDC_RETRY_BACKOFF: Duration = Duration::from_millis(50);
const DDC_READ_MAX_ATTEMPTS: usize = 3;
const DDC_WRITE_MAX_ATTEMPTS: usize = 2;
/// Debounced hardware verification readback delay after the last `Set VCP` burst settles.
const DDC_VERIFY_DEBOUNCE: Duration = Duration::from_millis(250);
/// Consecutive poll failures required on a known bus before dropping it and triggering a rescan.
const DDC_MAX_CONSECUTIVE_FAILURES: u8 = 3;
const DDC_FULL_RESCAN_INTERVAL: u64 = 60;

type WakeupFn = Arc<dyn Fn() + Send + Sync>;

/// Internal panel backlight exposed via `/sys/class/backlight/*`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BacklightDevice {
    pub name: String,
    pub path: PathBuf,
    pub brightness: u64,
    pub actual_brightness: u64,
    pub max_brightness: u64,
    pub device_type: Option<String>,
}

impl BacklightDevice {
    /// Current brightness as a normalized percentage (`0.0..=100.0`).
    #[must_use]
    pub fn percent(&self) -> f32 {
        if self.max_brightness == 0 {
            return 0.0;
        }
        ((self.actual_brightness as f64 / self.max_brightness as f64) * 100.0).clamp(0.0, 100.0)
            as f32
    }
}

/// External monitor DDC/CI luminance snapshot discovered over `/dev/i2c-*`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DdcMonitorInfo {
    pub i2c_bus: u32,
    pub device_path: PathBuf,
    pub current_luminance: u16,
    pub max_luminance: u16,
}

impl DdcMonitorInfo {
    /// Current monitor luminance as a normalized percentage (`0.0..=100.0`).
    #[must_use]
    pub fn percent(&self) -> f32 {
        if self.max_luminance == 0 {
            return 0.0;
        }
        ((f32::from(self.current_luminance) / f32::from(self.max_luminance)) * 100.0)
            .clamp(0.0, 100.0)
    }
}

/// Combined brightness telemetry across internal backlights and external DDC/CI monitors.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BrightnessSnapshot {
    pub backlights: Vec<BacklightDevice>,
    pub external_monitors: Vec<DdcMonitorInfo>,
}

/// Enumerates internal panel backlights under `/sys/class/backlight`.
pub fn read_backlights() -> Result<Vec<BacklightDevice>> {
    read_backlights_from(Path::new("/sys/class/backlight"))
}

/// Enumerates backlights from an arbitrary sysfs directory (for deterministic testing).
pub fn read_backlights_from(base: &Path) -> Result<Vec<BacklightDevice>> {
    if !base.exists() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for entry in fs::read_dir(base)? {
        let entry = entry?;
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let max_brightness = read_sysfs_u64(&dir.join("max_brightness")).unwrap_or(0);
        if max_brightness == 0 {
            continue;
        }
        let brightness = read_sysfs_u64(&dir.join("brightness")).unwrap_or(0);
        let actual_brightness =
            read_sysfs_u64(&dir.join("actual_brightness")).unwrap_or(brightness);
        let device_type = read_sysfs_string(&dir.join("type"));

        out.push(BacklightDevice {
            name: entry.file_name().to_string_lossy().into_owned(),
            path: dir,
            brightness,
            actual_brightness,
            max_brightness,
            device_type,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// Resolves a percentage (`0.0..=100.0`) against `device_name`'s `max_brightness`.
pub(crate) fn backlight_percent_to_raw(device_name: &str, percent: f32) -> Result<u64> {
    let devs = read_backlights()?;
    let target = devs
        .into_iter()
        .find(|d| d.name == device_name)
        .ok_or_else(|| {
            WaywiError::ProviderUnavailable(format!("backlight device `{device_name}` not found"))
        })?;
    let clamped = percent.clamp(0.0, 100.0);
    let raw = ((f64::from(clamped) / 100.0) * target.max_brightness as f64).round() as u64;
    Ok(raw.min(target.max_brightness))
}

/// Writes a raw backlight value directly to `/sys/class/backlight/<device>/brightness`.
pub(crate) fn write_backlight_sysfs_raw(device_name: &str, value: u64) -> Result<()> {
    let path = Path::new("/sys/class/backlight")
        .join(device_name)
        .join("brightness");
    fs::write(path, format!("{value}\n")).map_err(WaywiError::Io)
}

/// Sets laptop backlight brightness as a percentage (`0.0..=100.0`) directly via sysfs.
///
/// For automatic `systemd-logind` fallback when sysfs is not writable by an unprivileged user,
/// use [`EffectCtx::set_backlight_percent`](crate::effect::EffectCtx::set_backlight_percent).
pub fn set_backlight_percent(device_name: &str, percent: f32) -> Result<()> {
    let raw = backlight_percent_to_raw(device_name, percent)?;
    write_backlight_sysfs_raw(device_name, raw)
}

/// Writes an explicit raw hardware value to backlight `device_name` directly via sysfs.
pub fn set_backlight_raw(device_name: &str, value: u64) -> Result<()> {
    write_backlight_sysfs_raw(device_name, value)
}

/// Encodes a VESA DDC/CI "Get VCP Feature" command packet for 7-bit I2C slave `0x37`.
#[must_use]
pub fn encode_ddc_get_vcp(vcp_code: u8) -> [u8; 5] {
    let chk = 0x6Eu8 ^ 0x51 ^ 0x82 ^ 0x01 ^ vcp_code;
    [0x51, 0x82, 0x01, vcp_code, chk]
}

/// Encodes a VESA DDC/CI "Set VCP Feature" command packet for 7-bit I2C slave `0x37`.
#[must_use]
pub fn encode_ddc_set_vcp(vcp_code: u8, value: u16) -> [u8; 7] {
    let hi = (value >> 8) as u8;
    let lo = (value & 0xFF) as u8;
    let chk = 0x6Eu8 ^ 0x51 ^ 0x84 ^ 0x03 ^ vcp_code ^ hi ^ lo;
    [0x51, 0x84, 0x03, vcp_code, hi, lo, chk]
}

/// Decodes a VESA DDC/CI "VCP Feature Reply" packet, validating length, return code, VCP code,
/// and XOR checksum. Returns `(current, max)` on success.
#[must_use]
pub fn decode_ddc_vcp_reply(buf: &[u8], expected_vcp: u8) -> Option<(u16, u16)> {
    if buf.len() < 11 {
        return None;
    }
    let len = buf[1] & 0x7F;
    if buf[0] != 0x6E || len < 8 || buf[2] != 0x02 || buf[3] != 0x00 || buf[4] != expected_vcp {
        return None;
    }
    let mut chk = 0x50u8;
    for &b in &buf[..10] {
        chk ^= b;
    }
    if chk != buf[10] {
        return None;
    }
    let max_val = u16::from_be_bytes([buf[6], buf[7]]);
    let cur_val = u16::from_be_bytes([buf[8], buf[9]]);
    Some((cur_val, max_val))
}

struct I2cSlaveIoctl(usize);

// SAFETY: `I2C_SLAVE` (`0x0703`) expects the 7-bit I2C target address encoded as a scalar
// `unsigned long` argument (`without_provenance_mut(addr)`) and mutates no userspace memory.
unsafe impl rustix::ioctl::Ioctl for I2cSlaveIoctl {
    type Output = ();
    const IS_MUTATING: bool = false;

    fn opcode(&self) -> rustix::ioctl::Opcode {
        I2C_SLAVE_IOCTL
    }

    fn as_ptr(&mut self) -> *mut c_void {
        std::ptr::without_provenance_mut(self.0)
    }

    unsafe fn output_from_ptr(
        _out: rustix::ioctl::IoctlOutput,
        _extract_output: *mut c_void,
    ) -> rustix::io::Result<Self::Output> {
        Ok(())
    }
}

fn open_ddc_slave(dev_path: &Path) -> Result<std::fs::File> {
    let file = OpenOptions::new().read(true).write(true).open(dev_path)?;
    // SAFETY: `I2C_SLAVE` on an open `/dev/i2c-*` fd takes the 7-bit scalar address `0x37`
    // and reads/writes no caller pointers.
    unsafe { rustix::ioctl::ioctl(&file, I2cSlaveIoctl(DDC_I2C_ADDR)) }
        .map_err(|e| WaywiError::Io(std::io::Error::from_raw_os_error(e.raw_os_error())))?;
    Ok(file)
}

fn is_transient_i2c_io_error(err: &std::io::Error) -> bool {
    if err.kind() == std::io::ErrorKind::Interrupted {
        return true;
    }
    matches!(
        err.raw_os_error(),
        Some(
            libc::EIO
                | libc::ENXIO
                | libc::EAGAIN
                | libc::EBUSY
                | libc::ETIMEDOUT
                | libc::EREMOTEIO
        )
    )
}

fn is_transient_ddc_error(err: &WaywiError) -> bool {
    match err {
        WaywiError::Io(io_err) => is_transient_i2c_io_error(io_err),
        WaywiError::InvalidState(_) => true,
        _ => false,
    }
}

fn is_stop_requested(shared: &DdcShared) -> bool {
    shared
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .stopped
}

fn wait_interruptible(shared: &DdcShared, dur: Duration) -> bool {
    let guard = shared.state.lock().unwrap_or_else(|e| e.into_inner());
    if guard.stopped {
        return true;
    }
    let (guard, _) = shared
        .cvar
        .wait_timeout_while(guard, dur, |st| !st.stopped)
        .unwrap_or_else(|e| e.into_inner());
    guard.stopped
}

fn ddc_read_vcp_once(dev_path: &Path, vcp: u8, shared: &DdcShared) -> Result<(u16, u16)> {
    let mut file = open_ddc_slave(dev_path)?;
    let req = encode_ddc_get_vcp(vcp);
    file.write_all(&req)?;
    if wait_interruptible(shared, DDC_READ_SETTLE) {
        return Err(WaywiError::Shutdown);
    }
    let mut reply = [0u8; 16];
    let n = file.read(&mut reply)?;
    decode_ddc_vcp_reply(&reply[..n], vcp).ok_or_else(|| {
        WaywiError::InvalidState(format!("invalid DDC/CI reply on {}", dev_path.display()))
    })
}

fn ddc_read_vcp(dev_path: &Path, vcp: u8, shared: &DdcShared) -> Result<(u16, u16)> {
    let mut last_err = None;
    for attempt in 0..DDC_READ_MAX_ATTEMPTS {
        if is_stop_requested(shared) {
            return Err(WaywiError::Shutdown);
        }
        match ddc_read_vcp_once(dev_path, vcp, shared) {
            Ok(val) => return Ok(val),
            Err(err) => {
                let retryable = is_transient_ddc_error(&err);
                last_err = Some(err);
                if !retryable || attempt + 1 >= DDC_READ_MAX_ATTEMPTS {
                    break;
                }
                if wait_interruptible(shared, DDC_RETRY_BACKOFF) {
                    return Err(WaywiError::Shutdown);
                }
            }
        }
    }
    Err(last_err.unwrap_or_else(|| WaywiError::InvalidState("DDC/CI read failed".into())))
}

fn ddc_write_vcp(dev_path: &Path, vcp: u8, value: u16, shared: &DdcShared) -> Result<()> {
    let pkt = encode_ddc_set_vcp(vcp, value);
    let mut last_err = None;
    for attempt in 0..DDC_WRITE_MAX_ATTEMPTS {
        if is_stop_requested(shared) {
            return Err(WaywiError::Shutdown);
        }
        let write_res = open_ddc_slave(dev_path).and_then(|mut file| {
            file.write_all(&pkt)?;
            Ok(())
        });
        match write_res {
            Ok(()) => {
                let _ = wait_interruptible(shared, DDC_WRITE_SETTLE);
                return Ok(());
            }
            Err(err) => {
                let retryable = is_transient_ddc_error(&err);
                last_err = Some(err);
                if !retryable || attempt + 1 >= DDC_WRITE_MAX_ATTEMPTS {
                    break;
                }
                if wait_interruptible(shared, DDC_RETRY_BACKOFF) {
                    return Err(WaywiError::Shutdown);
                }
            }
        }
    }
    Err(last_err.unwrap_or_else(|| WaywiError::InvalidState("DDC/CI write failed".into())))
}

fn parse_i2c_bus_name(name: &str) -> Option<u32> {
    name.strip_prefix("i2c-")?.parse::<u32>().ok()
}

fn is_external_drm_connector(connector_name: &str) -> bool {
    let Some((card, suffix)) = connector_name.split_once('-') else {
        return false;
    };
    if !card.starts_with("card")
        || card.len() <= 4
        || !card[4..].bytes().all(|b| b.is_ascii_digit())
    {
        return false;
    }
    let upper = suffix.to_ascii_uppercase();
    !(upper.starts_with("EDP")
        || upper.starts_with("LVDS")
        || upper.starts_with("DSI")
        || upper.starts_with("WRITEBACK")
        || upper.starts_with("VIRTUAL"))
}

fn is_blacklisted_i2c_adapter_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    low.contains("smbus")
        || low.contains(" smu")
        || low.ends_with("smu")
        || low.starts_with("smu")
        || low.contains("piix4")
        || low.contains("i801")
        || low.contains("synopsys")
        || low.contains("designware")
        || low.contains("elan")
        || low.contains("hid")
        || low.contains("ucsi")
        || low.contains("ish")
}

/// Checks whether `/sys/bus/i2c/devices/i2c-<bus>` is safe to probe for DDC/CI displays.
///
/// Explicitly rejects motherboard SMBus controllers, GPU SMU power buses, HID/touchpad I2C
/// buses, and adapters whose parent PCI device class is not a Display Controller (`0x03xxxx`).
fn is_safe_display_i2c_bus(
    i2c_sysfs_root: &Path,
    bus_num: u32,
    require_display_class: bool,
) -> bool {
    let sys_dir = i2c_sysfs_root.join(format!("i2c-{bus_num}"));
    if let Some(name) = read_sysfs_string(&sys_dir.join("name"))
        && is_blacklisted_i2c_adapter_name(&name)
    {
        return false;
    }
    if let Some(class_raw) = read_sysfs_string(&sys_dir.join("device/class")) {
        let trimmed = class_raw.trim_start_matches("0x").trim_start_matches("0X");
        if let Ok(class_code) = u32::from_str_radix(trimmed, 16)
            && (class_code >> 16) != 0x03
        {
            return false;
        }
    } else if require_display_class {
        // When falling back outside `/sys/class/drm`, accept adapters whose name explicitly
        // identifies a GPU/display I2C bus (e.g. NVIDIA, AMDGPU DM, Intel GMBUS/DPDDC) even
        // when `device/class` is absent.
        let Some(name) = read_sysfs_string(&sys_dir.join("name")) else {
            return false;
        };
        let low = name.to_ascii_lowercase();
        let looks_display = low.contains("nvidia")
            || low.contains("amdgpu")
            || low.contains("radeon")
            || low.contains("i915")
            || low.contains("xe ")
            || low.contains("gmbus")
            || low.contains("dpddc")
            || low.contains("aux")
            || low.contains("ddc")
            || low.contains("nouveau")
            || low.contains("drm")
            || low.contains("hdmi")
            || low.contains("displayport");
        if !looks_display {
            return false;
        }
    }
    true
}

/// Discovers candidate `/dev/i2c-*` buses for external DDC/CI monitors.
///
/// 1. Inspects `/sys/class/drm/card*-*` external connectors (skipping internal `eDP`/`LVDS`/`DSI`
///    panels and `disconnected` connectors), collecting **both** the `ddc` symlink target and any
///    nested `i2c-*` DisplayPort AUX subdirectories (essential for AMDGPU/Intel DisplayPort).
/// 2. Falls back to `/dev/i2c-*` filtered via `/sys/bus/i2c/devices/i2c-*` (for setups such as
///    proprietary NVIDIA drivers that expose GPU I2C buses without DRM `ddc` links), strictly
///    excluding `SMBus`, `SMU`, and non-display PCI adapters.
pub(crate) fn discover_ddc_candidate_buses_from(
    drm_root: &Path,
    i2c_sysfs_root: &Path,
    dev_root: &Path,
) -> Vec<(u32, PathBuf)> {
    let mut bus_nums: Vec<u32> = Vec::new();
    let mut push_bus = |bus: u32| {
        if !bus_nums.contains(&bus) {
            bus_nums.push(bus);
        }
    };

    if let Ok(rd) = fs::read_dir(drm_root) {
        for entry in rd.flatten() {
            let name = entry.file_name();
            let Some(conn_name) = name.to_str() else {
                continue;
            };
            if !is_external_drm_connector(conn_name) {
                continue;
            }
            let dir = entry.path();
            if let Some(status) = read_sysfs_string(&dir.join("status"))
                && status.eq_ignore_ascii_case("disconnected")
            {
                continue;
            }
            // 1a. Classic HDMI/DVI/DP++ symlink: `<connector>/ddc -> ../../../i2c-N`
            if let Ok(target) = fs::read_link(dir.join("ddc"))
                && let Some(bus) = target
                    .file_name()
                    .and_then(|f| f.to_str())
                    .and_then(parse_i2c_bus_name)
            {
                push_bus(bus);
            }
            // 1b. DisplayPort AUX-over-I2C child directory: `<connector>/i2c-N`
            if let Ok(children) = fs::read_dir(&dir) {
                for child in children.flatten() {
                    if let Some(bus) = child.file_name().to_str().and_then(parse_i2c_bus_name) {
                        push_bus(bus);
                    }
                }
            }
        }
    }

    let mut candidates: Vec<(u32, PathBuf)> = bus_nums
        .into_iter()
        .filter(|&bus| is_safe_display_i2c_bus(i2c_sysfs_root, bus, false))
        .filter_map(|bus| {
            let dev_path = dev_root.join(format!("i2c-{bus}"));
            dev_path.exists().then_some((bus, dev_path))
        })
        .collect();

    if candidates.is_empty()
        && let Ok(rd) = fs::read_dir(dev_root)
    {
        for entry in rd.flatten() {
            let Some(bus) = entry.file_name().to_str().and_then(parse_i2c_bus_name) else {
                continue;
            };
            if is_safe_display_i2c_bus(i2c_sysfs_root, bus, true) {
                candidates.push((bus, entry.path()));
            }
        }
    }

    candidates.sort_by_key(|(b, _)| *b);
    candidates.dedup_by_key(|(b, _)| *b);
    candidates
}

fn scan_ddc_monitors(shared: &DdcShared) -> Vec<DdcMonitorInfo> {
    let candidates = discover_ddc_candidate_buses_from(
        Path::new("/sys/class/drm"),
        Path::new("/sys/bus/i2c/devices"),
        Path::new("/dev"),
    );

    let mut monitors = Vec::new();
    for (bus, path) in candidates {
        if is_stop_requested(shared) {
            break;
        }
        if let Ok((cur, max)) = ddc_read_vcp(&path, VCP_LUMINANCE, shared)
            && max > 0
        {
            monitors.push(DdcMonitorInfo {
                i2c_bus: bus,
                device_path: path,
                current_luminance: cur,
                max_luminance: max,
            });
        }
    }
    monitors
}

struct KnownBusTracker {
    info: DdcMonitorInfo,
    consecutive_failures: u8,
}

fn poll_known_ddc_buses(trackers: &mut [KnownBusTracker], shared: &DdcShared) -> bool {
    let mut need_rescan = false;
    for tracker in trackers.iter_mut() {
        if is_stop_requested(shared) {
            return false;
        }
        match ddc_read_vcp(&tracker.info.device_path, VCP_LUMINANCE, shared) {
            Ok((cur, max)) if max > 0 => {
                tracker.info.current_luminance = cur;
                tracker.info.max_luminance = max;
                tracker.consecutive_failures = 0;
            }
            _ => {
                tracker.consecutive_failures = tracker.consecutive_failures.saturating_add(1);
                if tracker.consecutive_failures >= DDC_MAX_CONSECUTIVE_FAILURES {
                    need_rescan = true;
                }
            }
        }
    }
    need_rescan
}

#[derive(Default)]
struct DdcState {
    monitors: Vec<DdcMonitorInfo>,
    pending_writes: BTreeMap<u32, f32>,
    verify_deadlines: BTreeMap<u32, Instant>,
    refresh_requested: bool,
    stopped: bool,
    running: bool,
    wakeup: Option<WakeupFn>,
}

struct DdcShared {
    state: Mutex<DdcState>,
    cvar: Condvar,
    dirty: AtomicBool,
}

impl DdcShared {
    fn new() -> Self {
        Self {
            state: Mutex::new(DdcState::default()),
            cvar: Condvar::new(),
            dirty: AtomicBool::new(false),
        }
    }

    fn publish_monitors(&self, monitors: Vec<DdcMonitorInfo>) {
        let wake = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.stopped || st.monitors == monitors {
                return;
            }
            st.monitors = monitors;
            self.dirty.store(true, Ordering::Release);
            st.wakeup.clone()
        };
        if let Some(w) = wake {
            w();
        }
    }
}

enum WorkerTask {
    Write { i2c_bus: u32, percent: f32 },
    Refresh,
    Verify { i2c_bus: u32 },
}

fn run_ddc_worker(shared: Arc<DdcShared>) {
    let cached_seed: Vec<DdcMonitorInfo> = {
        let st = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        st.monitors.clone()
    };

    let mut trackers: Vec<KnownBusTracker> = if cached_seed.is_empty() {
        let initial = scan_ddc_monitors(&shared);
        shared.publish_monitors(initial.clone());
        initial
            .into_iter()
            .map(|info| KnownBusTracker {
                info,
                consecutive_failures: 0,
            })
            .collect()
    } else {
        // Fast reconnect: poll previously known buses first (~45ms) instead of a cold scan.
        let mut seed: Vec<KnownBusTracker> = cached_seed
            .into_iter()
            .map(|info| KnownBusTracker {
                info,
                consecutive_failures: 0,
            })
            .collect();
        let failed = poll_known_ddc_buses(&mut seed, &shared);
        if failed {
            let rescanned = scan_ddc_monitors(&shared);
            shared.publish_monitors(rescanned.clone());
            rescanned
                .into_iter()
                .map(|info| KnownBusTracker {
                    info,
                    consecutive_failures: 0,
                })
                .collect()
        } else {
            let snapshot: Vec<DdcMonitorInfo> = seed.iter().map(|t| t.info.clone()).collect();
            shared.publish_monitors(snapshot);
            seed
        }
    };

    let mut refreshes_since_full = 0u64;

    loop {
        let task = {
            let mut st = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if st.stopped {
                    st.running = false;
                    return;
                }
                if let Some((&bus, &pct)) = st.pending_writes.iter().next() {
                    st.pending_writes.remove(&bus);
                    break WorkerTask::Write {
                        i2c_bus: bus,
                        percent: pct,
                    };
                }
                if st.refresh_requested {
                    st.refresh_requested = false;
                    break WorkerTask::Refresh;
                }
                let now = Instant::now();
                let mut due_verify: Option<u32> = None;
                let mut earliest_verify: Option<Instant> = None;
                for (&bus, &dl) in &st.verify_deadlines {
                    if now >= dl {
                        due_verify = Some(bus);
                        break;
                    }
                    earliest_verify = Some(earliest_verify.map_or(dl, |e| e.min(dl)));
                }
                if let Some(bus) = due_verify {
                    st.verify_deadlines.remove(&bus);
                    break WorkerTask::Verify { i2c_bus: bus };
                }

                st = match earliest_verify {
                    Some(dl) => {
                        let wait_dur = dl.saturating_duration_since(now);
                        let (next_st, _) = shared
                            .cvar
                            .wait_timeout(st, wait_dur)
                            .unwrap_or_else(|e| e.into_inner());
                        next_st
                    }
                    None => shared.cvar.wait(st).unwrap_or_else(|e| e.into_inner()),
                };
            }
        };

        match task {
            WorkerTask::Write { i2c_bus, percent } => {
                let mut max_lum = trackers
                    .iter()
                    .find(|t| t.info.i2c_bus == i2c_bus)
                    .map(|t| t.info.max_luminance);

                // If `set_ddc_brightness` was called imperatively for a valid display bus before
                // a subscription scan ran, probe that single bus to learn its true `max_luminance`.
                let path = PathBuf::from(format!("/dev/i2c-{i2c_bus}"));
                if max_lum.is_none()
                    && is_safe_display_i2c_bus(Path::new("/sys/bus/i2c/devices"), i2c_bus, false)
                    && let Ok((cur, max)) = ddc_read_vcp(&path, VCP_LUMINANCE, &shared)
                    && max > 0
                {
                    trackers.push(KnownBusTracker {
                        info: DdcMonitorInfo {
                            i2c_bus,
                            device_path: path.clone(),
                            current_luminance: cur,
                            max_luminance: max,
                        },
                        consecutive_failures: 0,
                    });
                    trackers.sort_by_key(|t| t.info.i2c_bus);
                    max_lum = Some(max);
                }

                // Never write VCP values before this bus's monitor has reported its own maximum.
                let Some(max_lum) = max_lum else {
                    continue;
                };
                let target = ((f64::from(percent.clamp(0.0, 100.0)) / 100.0) * f64::from(max_lum))
                    .round() as u16;
                let clamped_target = target.min(max_lum);
                if ddc_write_vcp(&path, VCP_LUMINANCE, clamped_target, &shared).is_ok() {
                    if let Some(tr) = trackers.iter_mut().find(|t| t.info.i2c_bus == i2c_bus) {
                        tr.info.current_luminance = clamped_target;
                        tr.consecutive_failures = 0;
                    }
                    let mut st = shared.state.lock().unwrap_or_else(|e| e.into_inner());
                    if !st.stopped {
                        if let Some(m) = st.monitors.iter_mut().find(|m| m.i2c_bus == i2c_bus) {
                            m.current_luminance = clamped_target;
                        } else if let Some(tr) = trackers.iter().find(|t| t.info.i2c_bus == i2c_bus)
                        {
                            st.monitors.push(tr.info.clone());
                            st.monitors.sort_by_key(|m| m.i2c_bus);
                        }
                        st.verify_deadlines
                            .insert(i2c_bus, Instant::now() + DDC_VERIFY_DEBOUNCE);
                    }
                }
            }
            WorkerTask::Verify { i2c_bus } => {
                let Some(idx) = trackers.iter().position(|t| t.info.i2c_bus == i2c_bus) else {
                    continue;
                };
                let path = trackers[idx].info.device_path.clone();
                if let Ok((cur, max)) = ddc_read_vcp(&path, VCP_LUMINANCE, &shared)
                    && max > 0
                {
                    // Skip publishing if a newer slider drag write arrived while reading.
                    let has_newer_write = {
                        let st = shared.state.lock().unwrap_or_else(|e| e.into_inner());
                        st.pending_writes.contains_key(&i2c_bus)
                    };
                    if !has_newer_write {
                        trackers[idx].info.current_luminance = cur;
                        trackers[idx].info.max_luminance = max;
                        trackers[idx].consecutive_failures = 0;
                        let snap: Vec<DdcMonitorInfo> =
                            trackers.iter().map(|t| t.info.clone()).collect();
                        shared.publish_monitors(snap);
                    }
                }
            }
            WorkerTask::Refresh => {
                if is_stop_requested(&shared) {
                    break;
                }
                refreshes_since_full += 1;
                let do_full =
                    trackers.is_empty() || refreshes_since_full >= DDC_FULL_RESCAN_INTERVAL;
                let need_rescan = if do_full {
                    true
                } else {
                    poll_known_ddc_buses(&mut trackers, &shared)
                };
                if need_rescan {
                    refreshes_since_full = 0;
                    let full = scan_ddc_monitors(&shared);
                    trackers = full
                        .into_iter()
                        .map(|info| KnownBusTracker {
                            info,
                            consecutive_failures: 0,
                        })
                        .collect();
                }
                let snap: Vec<DdcMonitorInfo> = trackers.iter().map(|t| t.info.clone()).collect();
                shared.publish_monitors(snap);
            }
        }
    }

    let mut st = shared.state.lock().unwrap_or_else(|e| e.into_inner());
    st.running = false;
}

/// Lazy background DDC/CI worker preventing slow `/dev/i2c-*` waits from blocking Wayland frames.
///
/// Features latest-wins per-bus write coalescing, DRM + sysfs display-only bus discovery,
/// transient I2C retry with hysteresis, debounced post-write hardware verification, cached
/// known-bus topology across restarts, and instant event-loop push wakeups.
pub(crate) struct DdcWorker {
    shared: Arc<DdcShared>,
    join: Option<JoinHandle<()>>,
}

impl Default for DdcWorker {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for DdcWorker {
    fn drop(&mut self) {
        self.stop();
    }
}

impl DdcWorker {
    pub(crate) fn new() -> Self {
        Self {
            shared: Arc::new(DdcShared::new()),
            join: None,
        }
    }

    pub(crate) fn set_wakeup<F>(&self, wake: F)
    where
        F: Fn() + Send + Sync + 'static,
    {
        let mut st = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        st.wakeup = Some(Arc::new(wake));
    }

    #[cfg(test)]
    pub(crate) fn is_running(&self) -> bool {
        self.shared
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .running
    }

    #[inline]
    pub(crate) fn has_dirty(&self) -> bool {
        self.shared.dirty.load(Ordering::Acquire)
    }

    /// Returns the latest monitor list when the background worker published an update since the
    /// previous drain.
    pub(crate) fn take_dirty_snapshot(&self) -> Option<Vec<DdcMonitorInfo>> {
        if !self.shared.dirty.swap(false, Ordering::AcqRel) {
            return None;
        }
        let st = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        Some(st.monitors.clone())
    }

    /// Stops the background worker thread non-blockingly while preserving the cached
    /// `known_monitors` topology for instant reconnect.
    pub(crate) fn stop(&mut self) {
        {
            let mut st = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            st.stopped = true;
            st.refresh_requested = false;
            st.pending_writes.clear();
            st.verify_deadlines.clear();
        }
        self.shared.dirty.store(false, Ordering::Release);
        self.shared.cvar.notify_all();
        if let Some(j) = self.join.take() {
            crate::sync::retire_thread(j);
        }
    }

    /// Clears the retained known-monitor cache (called during explicit memory trimming).
    pub(crate) fn clear_cache(&mut self) {
        let mut st = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        st.monitors.clear();
    }

    fn ensure_started(&mut self) -> bool {
        let should_spawn = {
            let mut st = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.running && !st.stopped {
                return false;
            }
            st.stopped = false;
            st.running = true;
            true
        };
        if should_spawn {
            if let Some(old) = self.join.take() {
                crate::sync::retire_thread(old);
            }
            let shared_cl = Arc::clone(&self.shared);
            match thread::Builder::new()
                .name("waywi-ddc-ci".to_owned())
                .spawn(move || run_ddc_worker(shared_cl))
            {
                Ok(join) => {
                    self.join = Some(join);
                    return true;
                }
                Err(_) => {
                    let mut st = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.running = false;
                }
            }
        }
        false
    }

    pub(crate) fn snapshot_and_request_refresh(&mut self) -> Vec<DdcMonitorInfo> {
        let just_started = self.ensure_started();
        let mut st = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if !just_started {
            st.refresh_requested = true;
            self.shared.cvar.notify_one();
        }
        self.shared.dirty.store(false, Ordering::Release);
        st.monitors.clone()
    }

    pub(crate) fn set_luminance(&mut self, i2c_bus: u32, percent: f32) {
        self.ensure_started();
        {
            let mut st = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            st.pending_writes.insert(i2c_bus, percent.clamp(0.0, 100.0));
            st.verify_deadlines.remove(&i2c_bus);
        }
        self.shared.cvar.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_backlight_sysfs_and_computes_percent() {
        let base = std::env::temp_dir().join(format!("waywi-bl-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let bl = base.join("intel_backlight");
        fs::create_dir_all(&bl).unwrap();
        fs::write(bl.join("max_brightness"), "1000\n").unwrap();
        fs::write(bl.join("brightness"), "350\n").unwrap();
        fs::write(bl.join("actual_brightness"), "350\n").unwrap();
        fs::write(bl.join("type"), "raw\n").unwrap();

        let devs = read_backlights_from(&base).unwrap();
        assert_eq!(devs.len(), 1);
        assert_eq!(devs[0].name, "intel_backlight");
        assert_eq!(devs[0].device_type.as_deref(), Some("raw"));
        assert!((devs[0].percent() - 35.0).abs() < 0.01);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn encodes_and_decodes_ddc_vcp_packets_with_valid_checksums() {
        let get = encode_ddc_get_vcp(VCP_LUMINANCE);
        assert_eq!(get, [0x51, 0x82, 0x01, 0x10, 0xAC]);
        let set = encode_ddc_set_vcp(VCP_LUMINANCE, 75);
        assert_eq!(set[3], VCP_LUMINANCE);
        assert_eq!(u16::from_be_bytes([set[4], set[5]]), 75);

        // Construct valid VCP Feature Reply (cur=65, max=100)
        let mut reply = [
            0x6E,
            0x88,
            0x02,
            0x00,
            VCP_LUMINANCE,
            0x00,
            0x00,
            100,
            0x00,
            65,
            0,
        ];
        let mut chk = 0x50u8;
        for &b in &reply[..10] {
            chk ^= b;
        }
        reply[10] = chk;
        assert_eq!(decode_ddc_vcp_reply(&reply, VCP_LUMINANCE), Some((65, 100)));
        reply[10] ^= 1;
        assert_eq!(decode_ddc_vcp_reply(&reply, VCP_LUMINANCE), None);
    }

    #[test]
    fn set_backlight_percent_is_pure_sysfs_and_ddc_worker_stop_is_idempotent() {
        assert!(set_backlight_percent("waywi-nonexistent-backlight", 50.0).is_err());

        let mut worker = DdcWorker::new();
        assert!(!worker.is_running());
        worker.stop();
        assert!(!worker.is_running());
    }

    #[test]
    fn discovers_drm_ddc_and_dp_aux_buses_while_excluding_smbus_smu_edp_and_disconnected() {
        let root = std::env::temp_dir().join(format!(
            "waywi-ddc-disc-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let drm = root.join("drm");
        let i2c_sys = root.join("i2c");
        let dev = root.join("dev");
        fs::create_dir_all(&drm).unwrap();
        fs::create_dir_all(&i2c_sys).unwrap();
        fs::create_dir_all(&dev).unwrap();

        // Connected AMDGPU DP-1 exposing both `ddc -> i2c-5` and DP AUX subdirectory `i2c-9`.
        let dp1 = drm.join("card0-DP-1");
        fs::create_dir_all(dp1.join("i2c-9")).unwrap();
        fs::write(dp1.join("status"), "connected\n").unwrap();
        std::os::unix::fs::symlink("../../../i2c-5", dp1.join("ddc")).unwrap();

        // Disconnected HDMI-A-1 (must be skipped).
        let hdmi1 = drm.join("card0-HDMI-A-1");
        fs::create_dir_all(&hdmi1).unwrap();
        fs::write(hdmi1.join("status"), "disconnected\n").unwrap();
        std::os::unix::fs::symlink("../../../i2c-8", hdmi1.join("ddc")).unwrap();

        // Internal laptop eDP-1 (must be skipped even when connected).
        let edp1 = drm.join("card0-eDP-1");
        fs::create_dir_all(edp1.join("i2c-12")).unwrap();
        fs::write(edp1.join("status"), "connected\n").unwrap();

        // Create sysfs adapter metadata + mock `/dev/i2c-*` files.
        for (bus, name, class) in [
            (0u32, "SMBus PIIX4 adapter port 0", Some("0x0c0500")),
            (3, "AMDGPU SMU 0", Some("0x030000")),
            (5, "AMDGPU DM i2c hw bus 0", Some("0x030000")),
            (8, "AMDGPU DM i2c hw bus 3", Some("0x030000")),
            (9, "AMDGPU DM aux hw bus 0", Some("0x030000")),
            (12, "AMDGPU DM aux hw bus 3", Some("0x030000")),
        ] {
            let ad = i2c_sys.join(format!("i2c-{bus}"));
            fs::create_dir_all(ad.join("device")).unwrap();
            fs::write(ad.join("name"), format!("{name}\n")).unwrap();
            if let Some(c) = class {
                fs::write(ad.join("device/class"), format!("{c}\n")).unwrap();
            }
            fs::write(dev.join(format!("i2c-{bus}")), b"").unwrap();
        }

        let found = discover_ddc_candidate_buses_from(&drm, &i2c_sys, &dev);
        let found_nums: Vec<u32> = found.iter().map(|(b, _)| *b).collect();
        assert_eq!(found_nums, vec![5, 9]);

        // Fallback test (no DRM links, e.g. NVIDIA proprietary): must pick only display-class
        // non-SMBus/non-SMU adapters (5, 8, 9, 12) and exclude SMBus (0) and SMU (3).
        let empty_drm = root.join("empty-drm");
        fs::create_dir_all(&empty_drm).unwrap();
        let fallback = discover_ddc_candidate_buses_from(&empty_drm, &i2c_sys, &dev);
        let fallback_nums: Vec<u32> = fallback.iter().map(|(b, _)| *b).collect();
        assert_eq!(fallback_nums, vec![5, 8, 9, 12]);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn ddc_shared_coalesces_writes_notifies_wakeup_and_preserves_cache_across_stop() {
        let mut worker = DdcWorker::new();
        let woke = Arc::new(AtomicBool::new(false));
        let woke_cl = Arc::clone(&woke);
        worker.set_wakeup(move || woke_cl.store(true, Ordering::Release));

        let mon = DdcMonitorInfo {
            i2c_bus: 9,
            device_path: PathBuf::from("/dev/i2c-9"),
            current_luminance: 50,
            max_luminance: 100,
        };
        worker.shared.publish_monitors(vec![mon.clone()]);
        assert!(woke.load(Ordering::Acquire));
        assert!(worker.has_dirty());
        assert_eq!(worker.take_dirty_snapshot(), Some(vec![mon.clone()]));
        assert!(!worker.has_dirty());

        // Publishing identical monitors does not trigger spurious wakeups.
        woke.store(false, Ordering::Release);
        worker.shared.publish_monitors(vec![mon.clone()]);
        assert!(!woke.load(Ordering::Acquire));
        assert!(!worker.has_dirty());

        // Rapid writes coalesce to latest-wins per bus in `pending_writes`.
        {
            let mut st = worker.shared.state.lock().unwrap();
            for pct in [10.0, 25.0, 42.0, 88.0] {
                st.pending_writes.insert(9, pct);
            }
            assert_eq!(st.pending_writes.len(), 1);
            assert_eq!(st.pending_writes.get(&9), Some(&88.0));
        }

        // `stop()` preserves `monitors` topology cache; `clear_cache()` clears it.
        worker.stop();
        assert_eq!(worker.shared.state.lock().unwrap().monitors, vec![mon]);
        worker.clear_cache();
        assert!(worker.shared.state.lock().unwrap().monitors.is_empty());
    }
}

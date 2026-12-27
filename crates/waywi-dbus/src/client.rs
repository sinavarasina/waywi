use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::Duration;

use zbus::zvariant::{
    Array, Dict, ObjectPath, OwnedValue, Signature, Structure, StructureBuilder, Value,
};

use waywi_core::error::{Result, WaywiError};

use super::accounts::{AccountsClient, AccountsSnapshot};
use super::bluetooth::{BluetoothClient, BluetoothSnapshot};
use super::file_manager::{ApplicationClient, FileManagerClient};
use super::fprint::FprintClient;
use super::gamemode::{GameModeClient, GameModeSnapshot};
use super::idle_privacy::{GeoClueClient, GeoClueSnapshot, ScreenSaverClient, ScreenSaverSnapshot};
use super::logind::{LogindClient, LogindSnapshot};
use super::modem::{ModemClient, ModemSnapshot};
use super::mpris::{MprisClient, MprisSnapshot};
use super::network::{
    IwdClient, IwdSnapshot, NetworkManagerClient, NetworkManagerSnapshot, NetworkdClient,
    NetworkdSnapshot,
};
use super::notifications::NotificationsClient;
use super::polkit::{PolkitAuthResult, PolkitAuthoritySnapshot, PolkitClient};
use super::portal::{PortalClient, PortalReply, PortalSettingsSnapshot};
use super::power_profiles::{PowerProfileSnapshot, PowerProfilesClient};
use super::secrets::SecretsClient;
use super::sensors::{SensorProxySnapshot, SensorsClient};
use super::services::{
    AvahiClient, AvahiServiceEntry, ColordClient, ColordSnapshot, KdeConnectClient,
    KdeConnectSnapshot,
};
use super::systemd::{
    HostnameClient, HostnameSnapshot, LocaleClient, LocaleSnapshot, SystemdClient,
    SystemdUnitsSnapshot, TimedateClient, TimedateSnapshot,
};
use super::tray::{TrayClient, TrayEvent, TrayItemSnapshot, TrayMenuLayout};
use super::types::{DbusBus, DbusValue};
use super::udisks::{UDisksClient, UDisksSnapshot};
use super::updates::{FwupdClient, FwupdSnapshot, PackageKitClient, PackageKitUpdate};
use super::upower::{UPowerClient, UPowerSnapshot};
use super::worker::AsyncStopSignal;

/// Shared async `zbus::Connection` slot reused across [`DbusClient`] and D-Bus observer workers.
pub type DbusSharedBus = Arc<Mutex<Option<zbus::Connection>>>;

pub(crate) fn connect_shared_bus(bus: DbusBus, shared: &DbusSharedBus) -> Result<zbus::Connection> {
    futures_lite::future::block_on(connect_shared_bus_async(bus, shared))
}

pub(crate) async fn connect_shared_bus_async(
    bus: DbusBus,
    shared: &DbusSharedBus,
) -> Result<zbus::Connection> {
    if let Some(conn) = shared.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        return Ok(conn);
    }
    let conn = match bus {
        DbusBus::Session => zbus::Connection::session().await,
        DbusBus::System => zbus::Connection::system().await,
    }
    .map_err(|e| WaywiError::dbus(format!("D-Bus connect failed: {e}")))?;
    let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(ref existing) = *guard {
        return Ok(existing.clone());
    }
    *guard = Some(conn.clone());
    Ok(conn)
}

/// Validates a non-empty D-Bus bus name or destination string synchronously before scheduling.
pub(crate) fn validate_bus_name(name: &str, label: &str) -> Result<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(WaywiError::dbus(format!("empty D-Bus {label}")));
    }
    Ok(trimmed.to_owned())
}

/// Validates a D-Bus object path synchronously before scheduling.
pub(crate) fn validate_object_path(path: &str, label: &str) -> Result<String> {
    let _ = ObjectPath::try_from(path)
        .map_err(|e| WaywiError::dbus(format!("invalid {label} `{path}`: {e}")))?;
    Ok(path.to_owned())
}

const LANE_CAPACITY: usize = 64;
pub(crate) const DBUS_FAST_TIMEOUT: Duration = Duration::from_secs(4);
pub(crate) const DBUS_SLOW_TIMEOUT: Duration = Duration::from_secs(25);
pub(crate) const DBUS_INTERACTIVE_TIMEOUT: Duration = Duration::from_secs(120);

/// Selects [`DBUS_INTERACTIVE_TIMEOUT`] when user/Polkit interaction is allowed, otherwise
/// `non_interactive_fallback` (typically [`DBUS_FAST_TIMEOUT`] or [`DBUS_SLOW_TIMEOUT`]).
#[inline]
pub(crate) const fn dbus_interactive_timeout(
    interactive: bool,
    non_interactive_fallback: Duration,
) -> Duration {
    if interactive {
        DBUS_INTERACTIVE_TIMEOUT
    } else {
        non_interactive_fallback
    }
}

/// Isolated execution lanes preventing slow radio paging, interactive portal dialogs, privileged
/// system-bus transactions, or a hung service from blocking unrelated desktop subsystems while
/// preserving strict FIFO ordering within each subsystem.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DbusActionLane {
    BluetoothAdapter,
    BluetoothDevice,
    NetworkManager,
    Mpris,
    /// Fast desktop session actions (`<= 4s`) and priority cancellations (`Portal::close_*`,
    /// `Polkit::cancel_check_authorization`).
    Desktop,
    /// Dedicated lane for XDG Desktop Portal `Request` flows (up to 120s interactive timeout) so
    /// open system dialogs never stall unrelated `Desktop` lane actions or `spawn_blocking`.
    Portal,
    /// Dedicated lane for privileged, Polkit-gated, or long-running system-bus transactions
    /// (`Polkit`, `PackageKit`, `Avahi`, `UDisks2`, `systemd`/`timedate`/`hostname`/`locale`,
    /// `systemd-networkd`, `Accounts`, `Colord`, `fwupd`, `logind` power transitions).
    System,
    /// Dedicated lazy lane for standalone `net.connman.iwd` radio scans, connects, and SoftAP.
    Iwd,
}

impl DbusActionLane {
    const fn index(self) -> usize {
        match self {
            Self::BluetoothAdapter => 0,
            Self::BluetoothDevice => 1,
            Self::NetworkManager => 2,
            Self::Mpris => 3,
            Self::Desktop => 4,
            Self::Portal => 5,
            Self::System => 6,
            Self::Iwd => 7,
        }
    }

    const fn thread_name(self) -> &'static str {
        match self {
            Self::BluetoothAdapter => "waywi-dbus-bt-adapter",
            Self::BluetoothDevice => "waywi-dbus-bt-dev",
            Self::NetworkManager => "waywi-dbus-nm-act",
            Self::Mpris => "waywi-dbus-mpris-act",
            Self::Desktop => "waywi-dbus-desktop-act",
            Self::Portal => "waywi-dbus-portal-act",
            Self::System => "waywi-dbus-system-act",
            Self::Iwd => "waywi-dbus-iwd-act",
        }
    }
}

/// Typed reply payload returned by a completed asynchronous [`DbusClient`] action.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Default)]
pub enum DbusActionReply {
    #[default]
    Unit,
    Bool(bool),
    ObjectPath(String),
    MountPath(PathBuf),
    Count(usize),
    Values(Vec<DbusValue>),
    /// Typed reply from an asynchronous XDG Desktop Portal `Request` action on
    /// [`DbusActionLane::Portal`].
    Portal(Box<PortalReply>),
    /// Outcome of an asynchronous `org.freedesktop.PolicyKit1.Authority.CheckAuthorization` call
    /// on [`DbusActionLane::System`].
    PolkitAuth(Box<PolkitAuthResult>),
    /// Layout entries fetched from a `com.canonical.dbusmenu` endpoint on
    /// [`DbusActionLane::Desktop`].
    TrayMenu(Box<TrayMenuLayout>),
    /// Pending updates collected by a `PackageKit` transaction on [`DbusActionLane::System`].
    PackageUpdates(Vec<PackageKitUpdate>),
    /// Discovered mDNS services collected by `Avahi` on [`DbusActionLane::System`].
    AvahiServices(Vec<AvahiServiceEntry>),
}

impl From<()> for DbusActionReply {
    fn from((): ()) -> Self {
        Self::Unit
    }
}

impl From<bool> for DbusActionReply {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

impl From<PolkitAuthResult> for DbusActionReply {
    fn from(result: PolkitAuthResult) -> Self {
        Self::PolkitAuth(Box::new(result))
    }
}

impl From<TrayMenuLayout> for DbusActionReply {
    fn from(layout: TrayMenuLayout) -> Self {
        Self::TrayMenu(Box::new(layout))
    }
}

/// Asynchronous completion or error outcome emitted when a non-blocking [`DbusClient`] lane
/// action finishes.
#[derive(Debug, Clone, PartialEq)]
pub struct DbusActionResult {
    /// Subsystem lane that executed the action.
    pub lane: DbusActionLane,
    /// Target D-Bus bus (`Session` or `System`).
    pub bus: DbusBus,
    /// Canonical `"Interface.Method"` or operation name (e.g. `"Device1.Connect"`,
    /// `"NetworkManager.AddAndActivateConnection"`, `"Settings.ForgetWifiSsid"`).
    pub operation: String,
    /// Target D-Bus object path, bus name, or SSID associated with the action.
    pub target: String,
    /// Typed reply payload returned by the completed D-Bus action.
    pub reply: DbusActionReply,
    /// `None` when the D-Bus call succeeded within its timeout, or `Some(message)` when the
    /// D-Bus call failed or timed out at runtime.
    pub error: Option<String>,
}

impl DbusActionResult {
    /// Returns `true` if the background D-Bus action succeeded.
    #[must_use]
    pub fn is_ok(&self) -> bool {
        self.error.is_none()
    }

    /// Returns `true` if the background D-Bus action failed or timed out at runtime.
    #[must_use]
    pub fn is_err(&self) -> bool {
        self.error.is_some()
    }

    /// Converts this outcome into a [`Result<()>`].
    pub fn to_result(&self) -> Result<()> {
        match self.error {
            None => Ok(()),
            Some(ref msg) => Err(WaywiError::dbus(msg.clone())),
        }
    }
}

#[derive(Default)]
struct ActionOutboxState {
    recent: VecDeque<DbusActionResult>,
    sender: Option<calloop::channel::Sender<DbusActionResult>>,
}

#[derive(Default)]
pub(crate) struct DbusActionOutbox {
    state: Mutex<ActionOutboxState>,
}

impl DbusActionOutbox {
    fn record(&self, result: DbusActionResult) {
        if let Ok(mut st) = self.state.lock() {
            if let Some(ref tx) = st.sender {
                let _ = tx.send(result);
            } else {
                if st.recent.len() >= LANE_CAPACITY {
                    st.recent.pop_front();
                }
                st.recent.push_back(result);
            }
        }
    }

    fn attach(&self, sender: calloop::channel::Sender<DbusActionResult>) {
        if let Ok(mut st) = self.state.lock() {
            for item in st.recent.drain(..) {
                let _ = sender.send(item);
            }
            st.sender = Some(sender);
        }
    }

    fn detach(&self) {
        if let Ok(mut st) = self.state.lock() {
            st.sender = None;
        }
    }

    fn clear(&self) {
        if let Ok(mut st) = self.state.lock() {
            st.recent.clear();
        }
    }
}

pub struct DbusActionResultWorker {
    outbox: Arc<DbusActionOutbox>,
}

impl DbusActionResultWorker {
    pub(crate) fn spawn(
        sender: calloop::channel::Sender<DbusActionResult>,
        outbox: Arc<DbusActionOutbox>,
    ) -> Self {
        outbox.attach(sender);
        Self { outbox }
    }
}

impl Drop for DbusActionResultWorker {
    fn drop(&mut self) {
        self.outbox.detach();
    }
}

type BoxedDbusFuture = Pin<Box<dyn Future<Output = Result<DbusActionReply>> + Send + 'static>>;
type BoxedDbusJob = Box<dyn FnOnce(zbus::Connection) -> BoxedDbusFuture + Send + 'static>;

#[derive(Clone)]
pub(crate) enum LaneDedupPolicy {
    /// Idempotent trigger/query: skip when an identical key is already in-flight or queued.
    SkipIfActive(String),
    /// Latest-wins state setter: replace any queued job with the same key in-place and allow at
    /// most one trailing queued job behind an in-flight call so the final value is never dropped.
    ReplaceQueued(String),
}

impl LaneDedupPolicy {
    fn key(&self) -> &str {
        match self {
            Self::SkipIfActive(k) | Self::ReplaceQueued(k) => k.as_str(),
        }
    }
}

/// Metadata describing a single queued D-Bus lane action.
pub(crate) struct LaneActionSpec {
    pub(crate) lane: DbusActionLane,
    pub(crate) bus: DbusBus,
    pub(crate) operation: String,
    pub(crate) target: String,
    pub(crate) dedup: Option<LaneDedupPolicy>,
    pub(crate) timeout: Duration,
}

impl LaneActionSpec {
    pub(crate) fn fast(
        lane: DbusActionLane,
        bus: DbusBus,
        operation: impl Into<String>,
        target: impl Into<String>,
    ) -> Self {
        Self {
            lane,
            bus,
            operation: operation.into(),
            target: target.into(),
            dedup: None,
            timeout: DBUS_FAST_TIMEOUT,
        }
    }

    pub(crate) fn with_dedup(mut self, dedup_key: impl Into<String>) -> Self {
        self.dedup = Some(LaneDedupPolicy::SkipIfActive(dedup_key.into()));
        self
    }

    pub(crate) fn with_coalesce(mut self, coalesce_key: impl Into<String>) -> Self {
        self.dedup = Some(LaneDedupPolicy::ReplaceQueued(coalesce_key.into()));
        self
    }

    pub(crate) fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
}

struct LaneJob {
    bus: DbusBus,
    operation: String,
    target: String,
    dedup: Option<LaneDedupPolicy>,
    timeout: Duration,
    job: BoxedDbusJob,
}

impl LaneJob {
    fn dedup_key(&self) -> Option<&str> {
        self.dedup.as_ref().map(LaneDedupPolicy::key)
    }
}

struct LaneState {
    queue: VecDeque<LaneJob>,
    in_flight_key: Option<String>,
    started: bool,
    stopped: bool,
}

struct LaneWorker {
    lane: DbusActionLane,
    state: Arc<(Mutex<LaneState>, Condvar)>,
    stop: AsyncStopSignal,
    timer: Arc<SharedDbusTimer>,
    outbox: Arc<DbusActionOutbox>,
    join: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl LaneWorker {
    fn new(
        lane: DbusActionLane,
        timer: Arc<SharedDbusTimer>,
        outbox: Arc<DbusActionOutbox>,
    ) -> Self {
        Self {
            lane,
            state: Arc::new((
                Mutex::new(LaneState {
                    queue: VecDeque::new(),
                    in_flight_key: None,
                    started: false,
                    stopped: false,
                }),
                Condvar::new(),
            )),
            stop: AsyncStopSignal::new(),
            timer,
            outbox,
            join: Mutex::new(None),
        }
    }

    fn submit(
        &self,
        spec: LaneActionSpec,
        shared_session: &DbusSharedBus,
        shared_system: &DbusSharedBus,
        job: BoxedDbusJob,
    ) -> Result<()> {
        let (lock, cvar) = &*self.state;
        let mut st = lock
            .lock()
            .map_err(|_| WaywiError::dbus("D-Bus action lane lock poisoned"))?;
        if st.stopped {
            return Err(WaywiError::shutdown());
        }
        match &spec.dedup {
            Some(LaneDedupPolicy::SkipIfActive(key)) => {
                if st.in_flight_key.as_deref() == Some(key.as_str())
                    || st
                        .queue
                        .iter()
                        .any(|item| item.dedup_key() == Some(key.as_str()))
                {
                    return Ok(());
                }
            }
            Some(LaneDedupPolicy::ReplaceQueued(key)) => {
                if let Some(existing) = st
                    .queue
                    .iter_mut()
                    .find(|item| item.dedup_key() == Some(key.as_str()))
                {
                    *existing = LaneJob {
                        bus: spec.bus,
                        operation: spec.operation,
                        target: spec.target,
                        dedup: spec.dedup,
                        timeout: spec.timeout,
                        job,
                    };
                    cvar.notify_one();
                    return Ok(());
                }
            }
            None => {}
        }
        if st.queue.len() >= LANE_CAPACITY {
            return Err(WaywiError::dbus(format!(
                "D-Bus action queue full on lane `{}` (capacity {LANE_CAPACITY})",
                self.lane.thread_name()
            )));
        }
        let need_spawn = !st.started;
        if need_spawn {
            let lane = self.lane;
            let state_cl = Arc::clone(&self.state);
            let stop_cl = self.stop.clone();
            let timer_cl = Arc::clone(&self.timer);
            let outbox_cl = Arc::clone(&self.outbox);
            let sess_cl = Arc::clone(shared_session);
            let sys_cl = Arc::clone(shared_system);
            let tname = self.lane.thread_name();
            let handle = std::thread::Builder::new()
                .name(tname.to_owned())
                .spawn(move || {
                    run_lane_thread(
                        lane, state_cl, stop_cl, timer_cl, outbox_cl, sess_cl, sys_cl,
                    )
                })
                .map_err(|e| WaywiError::dbus(format!("failed to spawn `{tname}`: {e}")))?;
            st.started = true;
            if let Ok(mut j) = self.join.lock() {
                *j = Some(handle);
            }
        }
        st.queue.push_back(LaneJob {
            bus: spec.bus,
            operation: spec.operation,
            target: spec.target,
            dedup: spec.dedup,
            timeout: spec.timeout,
            job,
        });
        cvar.notify_one();
        Ok(())
    }

    fn shutdown(&self) {
        self.stop.trigger();
        let (lock, cvar) = &*self.state;
        if let Ok(mut st) = lock.lock() {
            st.stopped = true;
            st.queue.clear();
            cvar.notify_all();
        }
        if let Ok(mut j) = self.join.lock()
            && let Some(handle) = j.take()
        {
            let _ = handle.join();
        }
    }
}

fn run_lane_thread(
    lane: DbusActionLane,
    state: Arc<(Mutex<LaneState>, Condvar)>,
    stop: AsyncStopSignal,
    timer: Arc<SharedDbusTimer>,
    outbox: Arc<DbusActionOutbox>,
    sess: DbusSharedBus,
    sys: DbusSharedBus,
) {
    let (lock, cvar) = &*state;
    loop {
        let item = {
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            st.in_flight_key = None;
            while st.queue.is_empty() && !st.stopped {
                st = cvar.wait(st).unwrap_or_else(|e| e.into_inner());
            }
            if st.stopped {
                return;
            }
            let Some(next) = st.queue.pop_front() else {
                continue;
            };
            st.in_flight_key = next.dedup_key().map(str::to_owned);
            next
        };

        let slot = match item.bus {
            DbusBus::Session => Arc::clone(&sess),
            DbusBus::System => Arc::clone(&sys),
        };
        let bus = item.bus;
        let job = item.job;
        let fut: BoxedDbusFuture = Box::pin(async move {
            let conn = connect_shared_bus_async(bus, &slot).await?;
            job(conn).await
        });
        let outcome = run_with_timeout_or_stop(fut, item.timeout, &stop, &timer);
        let result = match outcome {
            LaneExecOutcome::Stopped => return,
            LaneExecOutcome::TimedOut => {
                let err_msg = format!(
                    "{} on `{}` timed out after {}s",
                    item.operation,
                    item.target,
                    item.timeout.as_secs()
                );
                DbusActionResult {
                    lane,
                    bus: item.bus,
                    operation: item.operation,
                    target: item.target,
                    reply: DbusActionReply::Unit,
                    error: Some(err_msg),
                }
            }
            LaneExecOutcome::Finished(Ok(reply)) => DbusActionResult {
                lane,
                bus: item.bus,
                operation: item.operation,
                target: item.target,
                reply,
                error: None,
            },
            LaneExecOutcome::Finished(Err(err)) => DbusActionResult {
                lane,
                bus: item.bus,
                operation: item.operation,
                target: item.target,
                reply: DbusActionReply::Unit,
                error: Some(err.to_string()),
            },
        };
        outbox.record(result);
    }
}

struct TimerEntry {
    deadline: std::time::Instant,
    id: u64,
    signal: AsyncStopSignal,
}

struct SharedTimerState {
    entries: Vec<TimerEntry>,
    next_id: u64,
    started: bool,
    stopped: bool,
}

/// Single shared timeout coordinator thread across all D-Bus action lanes so individual actions
/// never spawn temporary timer threads.
struct SharedDbusTimer {
    shared: Arc<(Mutex<SharedTimerState>, Condvar)>,
    join: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl SharedDbusTimer {
    fn new() -> Self {
        Self {
            shared: Arc::new((
                Mutex::new(SharedTimerState {
                    entries: Vec::new(),
                    next_id: 1,
                    started: false,
                    stopped: false,
                }),
                Condvar::new(),
            )),
            join: Mutex::new(None),
        }
    }

    fn register(&self, timeout: Duration) -> (u64, AsyncStopSignal) {
        let sig = AsyncStopSignal::new();
        let deadline = std::time::Instant::now() + timeout;
        let (lock, cvar) = &*self.shared;
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        let id = st.next_id;
        st.next_id = st.next_id.wrapping_add(1);
        if !st.started && !st.stopped {
            let shared_cl = Arc::clone(&self.shared);
            if let Ok(handle) = std::thread::Builder::new()
                .name("waywi-dbus-timer".to_owned())
                .spawn(move || run_shared_timer_thread(shared_cl))
            {
                st.started = true;
                if let Ok(mut j) = self.join.lock() {
                    *j = Some(handle);
                }
            }
        }
        st.entries.push(TimerEntry {
            deadline,
            id,
            signal: sig.clone(),
        });
        cvar.notify_one();
        (id, sig)
    }

    fn cancel(&self, id: u64) {
        let (lock, cvar) = &*self.shared;
        if let Ok(mut st) = lock.lock() {
            let prev_len = st.entries.len();
            st.entries.retain(|e| e.id != id);
            if st.entries.len() != prev_len {
                cvar.notify_one();
            }
        }
    }

    fn shutdown(&self) {
        let (lock, cvar) = &*self.shared;
        if let Ok(mut st) = lock.lock() {
            st.stopped = true;
            st.entries.clear();
            cvar.notify_all();
        }
        if let Ok(mut j) = self.join.lock()
            && let Some(handle) = j.take()
        {
            let _ = handle.join();
        }
    }
}

/// Lightweight clonable handle to the shared D-Bus timeout coordinator so async lane futures
/// (such as Avahi browsing or tray `AboutToShow` sub-timeouts) can register deadlines without
/// spawning temporary timer threads.
#[derive(Clone)]
pub(crate) struct DbusTimerHandle(Arc<SharedDbusTimer>);

impl DbusTimerHandle {
    pub(crate) fn register(&self, timeout: Duration) -> (u64, AsyncStopSignal) {
        self.0.register(timeout)
    }

    pub(crate) fn cancel(&self, id: u64) {
        self.0.cancel(id);
    }
}

fn run_shared_timer_thread(shared: Arc<(Mutex<SharedTimerState>, Condvar)>) {
    let (lock, cvar) = &*shared;
    loop {
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        if st.stopped {
            return;
        }
        let now = std::time::Instant::now();
        let mut idx = 0;
        while idx < st.entries.len() {
            if st.entries[idx].deadline <= now {
                let expired = st.entries.swap_remove(idx);
                expired.signal.trigger();
            } else {
                idx += 1;
            }
        }
        if let Some(earliest) = st.entries.iter().map(|e| e.deadline).min() {
            let wait_dur = earliest.saturating_duration_since(now);
            let (st_after, _) = cvar
                .wait_timeout(st, wait_dur)
                .unwrap_or_else(|e| e.into_inner());
            drop(st_after);
        } else {
            st = cvar.wait(st).unwrap_or_else(|e| e.into_inner());
            drop(st);
        }
    }
}

enum LaneExecOutcome {
    Finished(Result<DbusActionReply>),
    TimedOut,
    Stopped,
}

fn run_with_timeout_or_stop(
    fut: BoxedDbusFuture,
    timeout: Duration,
    stop: &AsyncStopSignal,
    timer: &SharedDbusTimer,
) -> LaneExecOutcome {
    let (timer_id, timeout_sig) = timer.register(timeout);
    let outcome = futures_lite::future::block_on(async {
        let abort = futures_lite::future::or(
            async {
                stop.wait_stopped().await;
                LaneExecOutcome::Stopped
            },
            async {
                timeout_sig.wait_stopped().await;
                LaneExecOutcome::TimedOut
            },
        );
        futures_lite::future::or(async { LaneExecOutcome::Finished(fut.await) }, abort).await
    });
    timer.cancel(timer_id);
    outcome
}

/// Pool of 7 bounded, per-domain D-Bus action lanes sharing a single timeout coordinator.
pub(crate) struct DbusActionPool {
    lanes: [LaneWorker; 8],
    timer: Arc<SharedDbusTimer>,
    outbox: Arc<DbusActionOutbox>,
    shared_session: DbusSharedBus,
    shared_system: DbusSharedBus,
}

impl DbusActionPool {
    fn new(shared_session: DbusSharedBus, shared_system: DbusSharedBus) -> Self {
        let timer = Arc::new(SharedDbusTimer::new());
        let outbox = Arc::new(DbusActionOutbox::default());
        Self {
            lanes: [
                LaneWorker::new(
                    DbusActionLane::BluetoothAdapter,
                    Arc::clone(&timer),
                    Arc::clone(&outbox),
                ),
                LaneWorker::new(
                    DbusActionLane::BluetoothDevice,
                    Arc::clone(&timer),
                    Arc::clone(&outbox),
                ),
                LaneWorker::new(
                    DbusActionLane::NetworkManager,
                    Arc::clone(&timer),
                    Arc::clone(&outbox),
                ),
                LaneWorker::new(
                    DbusActionLane::Mpris,
                    Arc::clone(&timer),
                    Arc::clone(&outbox),
                ),
                LaneWorker::new(
                    DbusActionLane::Desktop,
                    Arc::clone(&timer),
                    Arc::clone(&outbox),
                ),
                LaneWorker::new(
                    DbusActionLane::Portal,
                    Arc::clone(&timer),
                    Arc::clone(&outbox),
                ),
                LaneWorker::new(
                    DbusActionLane::System,
                    Arc::clone(&timer),
                    Arc::clone(&outbox),
                ),
                LaneWorker::new(DbusActionLane::Iwd, Arc::clone(&timer), Arc::clone(&outbox)),
            ],
            timer,
            outbox,
            shared_session,
            shared_system,
        }
    }

    pub(crate) fn submit<P, F, Fut>(&self, spec: LaneActionSpec, f: F) -> Result<()>
    where
        P: Into<DbusActionReply> + Send + 'static,
        F: FnOnce(zbus::Connection) -> Fut + Send + 'static,
        Fut: Future<Output = Result<P>> + Send + 'static,
    {
        self.lanes[spec.lane.index()].submit(
            spec,
            &self.shared_session,
            &self.shared_system,
            Box::new(move |conn| Box::pin(async move { f(conn).await.map(Into::into) })),
        )
    }
}

impl Drop for DbusActionPool {
    fn drop(&mut self) {
        // Shut down lane workers first so no lane can register new timeouts after timer shutdown.
        for lane in &self.lanes {
            lane.shutdown();
        }
        self.timer.shutdown();
    }
}

/// Shared in-memory cache of the latest snapshots observed by D-Bus background workers.
#[derive(Debug, Default)]
pub struct DbusSnapshotCache {
    pub mpris: RwLock<Option<Vec<MprisSnapshot>>>,
    pub bluetooth: RwLock<Option<BluetoothSnapshot>>,
    pub network_manager: RwLock<Option<NetworkManagerSnapshot>>,
    pub iwd: RwLock<Option<IwdSnapshot>>,
    pub networkd: RwLock<Option<NetworkdSnapshot>>,
    pub upower: RwLock<Option<UPowerSnapshot>>,
    pub udisks: RwLock<Option<UDisksSnapshot>>,
    pub power_profiles: RwLock<Option<PowerProfileSnapshot>>,
    pub logind: RwLock<Option<LogindSnapshot>>,
    pub modem: RwLock<Option<ModemSnapshot>>,
    pub tray: RwLock<Option<Vec<TrayItemSnapshot>>>,
    pub sensors: RwLock<Option<SensorProxySnapshot>>,
    pub polkit_authority: RwLock<Option<PolkitAuthoritySnapshot>>,
    pub systemd_user: RwLock<Option<SystemdUnitsSnapshot>>,
    pub systemd_system: RwLock<Option<SystemdUnitsSnapshot>>,
    pub timedate: RwLock<Option<TimedateSnapshot>>,
    pub hostname: RwLock<Option<HostnameSnapshot>>,
    pub locale: RwLock<Option<LocaleSnapshot>>,
    pub accounts: RwLock<Option<AccountsSnapshot>>,
    pub gamemode: RwLock<Option<GameModeSnapshot>>,
    pub fwupd: RwLock<Option<FwupdSnapshot>>,
    pub kdeconnect: RwLock<Option<KdeConnectSnapshot>>,
    pub colord: RwLock<Option<ColordSnapshot>>,
    pub portal_settings: RwLock<Option<PortalSettingsSnapshot>>,
    pub screensaver: RwLock<Option<ScreenSaverSnapshot>>,
    pub geoclue: RwLock<Option<GeoClueSnapshot>>,
}

impl DbusSnapshotCache {
    pub(crate) fn clear(&self) {
        fn clear_slot<T>(lock: &RwLock<Option<T>>) {
            if let Ok(mut g) = lock.write() {
                *g = None;
            }
        }
        clear_slot(&self.mpris);
        clear_slot(&self.bluetooth);
        clear_slot(&self.network_manager);
        clear_slot(&self.iwd);
        clear_slot(&self.networkd);
        clear_slot(&self.upower);
        clear_slot(&self.udisks);
        clear_slot(&self.power_profiles);
        clear_slot(&self.logind);
        clear_slot(&self.modem);
        clear_slot(&self.tray);
        clear_slot(&self.sensors);
        clear_slot(&self.polkit_authority);
        clear_slot(&self.systemd_user);
        clear_slot(&self.systemd_system);
        clear_slot(&self.timedate);
        clear_slot(&self.hostname);
        clear_slot(&self.locale);
        clear_slot(&self.accounts);
        clear_slot(&self.gamemode);
        clear_slot(&self.fwupd);
        clear_slot(&self.kdeconnect);
        clear_slot(&self.colord);
        clear_slot(&self.portal_settings);
        clear_slot(&self.screensaver);
        clear_slot(&self.geoclue);
    }

    pub fn apply_tray_event(&self, event: &TrayEvent) {
        let Ok(mut guard) = self.tray.write() else {
            return;
        };
        match event {
            TrayEvent::WatcherReady { .. } => {
                if guard.is_none() {
                    *guard = Some(Vec::new());
                }
            }
            TrayEvent::ItemRegistered(item) | TrayEvent::ItemUpdated(item) => {
                let items = guard.get_or_insert_with(Vec::new);
                if let Some(existing) = items.iter_mut().find(|x| x.service == item.service) {
                    *existing = item.clone();
                } else {
                    items.push(item.clone());
                    items.sort_by(|a, b| a.service.cmp(&b.service));
                }
            }
            TrayEvent::ItemUnregistered { service } => {
                if let Some(items) = guard.as_mut() {
                    items.retain(|x| x.service != *service);
                }
            }
            TrayEvent::Error(_) => {}
        }
    }
}

/// D-Bus client backed by async `zbus::Connection` (bounded per-domain action lanes + shared
/// snapshot cache + dedicated async-io subscription workers).
pub struct DbusClient {
    shared_session: DbusSharedBus,
    shared_system: DbusSharedBus,
    action_pool: DbusActionPool,
    pub(crate) action_outbox: Arc<DbusActionOutbox>,
    /// Shared snapshot cache updated by active subscription workers.
    pub cache: Arc<DbusSnapshotCache>,
    pub(crate) notifications_state: Arc<super::notifications::NotificationServerState>,
    pub(crate) screensaver_server_state: Arc<super::screensaver_server::ScreenSaverServerState>,
    pub(crate) bluetooth_agent_pending: super::bluetooth::PendingAgentMap,
    pub(crate) nm_secret_agent_pending: super::network::PendingNmSecretMap,
    pub(crate) iwd_agent_pending: super::network::PendingIwdAgentMap,
    pub(crate) polkit_agent_state: Arc<super::polkit::PolkitAgentSharedState>,
    cache_snapshots: bool,
    idle_disconnect: bool,
}

impl std::fmt::Debug for DbusClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DbusClient")
            .field("cache_snapshots", &self.cache_snapshots)
            .field("idle_disconnect", &self.idle_disconnect)
            .finish_non_exhaustive()
    }
}

impl Default for DbusClient {
    fn default() -> Self {
        Self::new()
    }
}

impl DbusClient {
    #[must_use]
    pub fn new() -> Self {
        Self::with_config(true, true)
    }

    #[must_use]
    pub fn with_config(cache_snapshots: bool, idle_disconnect: bool) -> Self {
        let shared_session = Arc::new(Mutex::new(None));
        let shared_system = Arc::new(Mutex::new(None));
        let action_pool =
            DbusActionPool::new(Arc::clone(&shared_session), Arc::clone(&shared_system));
        let action_outbox = Arc::clone(&action_pool.outbox);
        Self {
            shared_session,
            shared_system,
            action_pool,
            action_outbox,
            cache: Arc::new(DbusSnapshotCache::default()),
            notifications_state: Arc::new(super::notifications::NotificationServerState::default()),
            screensaver_server_state: Arc::new(
                super::screensaver_server::ScreenSaverServerState::default(),
            ),
            bluetooth_agent_pending: Arc::new(Mutex::new(HashMap::new())),
            nm_secret_agent_pending: Arc::new(Mutex::new(HashMap::new())),
            iwd_agent_pending: Arc::new(Mutex::new(HashMap::new())),
            polkit_agent_state: Arc::new(super::polkit::PolkitAgentSharedState::default()),
            cache_snapshots,
            idle_disconnect,
        }
    }

    /// Returns `true` when snapshot caching is enabled on this client.
    #[must_use]
    pub fn cache_enabled(&self) -> bool {
        self.cache_snapshots
    }

    /// Spawns the `org.freedesktop.Notifications` server worker bound to this client's state.
    #[must_use]
    pub fn spawn_notification_server_worker(
        &self,
        sender: calloop::channel::Sender<super::notifications::NotificationEvent>,
    ) -> super::notifications::NotificationServerWorker {
        super::notifications::NotificationServerWorker::spawn(
            sender,
            Arc::clone(&self.notifications_state),
        )
    }

    /// Spawns the `org.freedesktop.ScreenSaver` server worker bound to this client's state.
    #[must_use]
    pub fn spawn_screensaver_server_worker(
        &self,
        sender: calloop::channel::Sender<super::screensaver_server::ScreenSaverServerEvent>,
    ) -> super::screensaver_server::ScreenSaverServerWorker {
        super::screensaver_server::ScreenSaverServerWorker::spawn(
            sender,
            Arc::clone(&self.screensaver_server_state),
        )
    }

    /// Spawns the BlueZ pairing agent worker bound to this client's pending reply table.
    #[must_use]
    pub fn spawn_bluetooth_agent_worker(
        &self,
        sender: calloop::channel::Sender<super::bluetooth::BluetoothAgentEvent>,
    ) -> super::bluetooth::BluetoothAgentWorker {
        super::bluetooth::BluetoothAgentWorker::spawn(
            sender,
            Arc::clone(&self.bluetooth_agent_pending),
        )
    }

    /// Spawns the action-result delivery worker bound to this client's action outbox.
    #[must_use]
    pub fn spawn_action_result_worker(
        &self,
        sender: calloop::channel::Sender<DbusActionResult>,
    ) -> DbusActionResultWorker {
        DbusActionResultWorker::spawn(sender, Arc::clone(&self.action_outbox))
    }

    /// Spawns the NetworkManager secret-agent worker bound to this client's pending reply table.
    #[must_use]
    pub fn spawn_nm_secret_agent_worker(
        &self,
        sender: calloop::channel::Sender<super::network::NmSecretAgentEvent>,
    ) -> super::network::NmSecretAgentWorker {
        super::network::NmSecretAgentWorker::spawn(
            sender,
            Arc::clone(&self.nm_secret_agent_pending),
        )
    }

    /// Spawns the `iwd` agent worker bound to this client's pending reply table.
    #[must_use]
    pub fn spawn_iwd_agent_worker(
        &self,
        sender: calloop::channel::Sender<super::network::IwdAgentEvent>,
    ) -> super::network::IwdAgentWorker {
        super::network::IwdAgentWorker::spawn(sender, Arc::clone(&self.iwd_agent_pending))
    }

    /// Spawns the PolicyKit authentication agent worker bound to this client's shared state.
    #[must_use]
    pub fn spawn_polkit_agent_worker(
        &self,
        options: super::polkit::PolkitAgentOptions,
        sender: calloop::channel::Sender<super::polkit::PolkitAgentEvent>,
    ) -> super::polkit::PolkitAgentWorker {
        super::polkit::PolkitAgentWorker::spawn(
            options,
            sender,
            Arc::clone(&self.polkit_agent_state),
        )
    }

    /// Clears cached D-Bus snapshots and buffered action results, and drops cached shared bus
    /// connections when idle disconnect is enabled so unused connections close once no worker
    /// holds a clone.
    pub fn trim_cache(&self) {
        self.cache.clear();
        self.action_outbox.clear();
        if self.idle_disconnect {
            if let Ok(mut g) = self.shared_session.lock() {
                *g = None;
            }
            if let Ok(mut g) = self.shared_system.lock() {
                *g = None;
            }
        }
    }

    pub fn shared_bus(&self, bus: DbusBus) -> DbusSharedBus {
        match bus {
            DbusBus::Session => Arc::clone(&self.shared_session),
            DbusBus::System => Arc::clone(&self.shared_system),
        }
    }

    pub(super) fn async_connection(&self, bus: DbusBus) -> Result<zbus::Connection> {
        let slot = match bus {
            DbusBus::Session => &self.shared_session,
            DbusBus::System => &self.shared_system,
        };
        // Fast path: return cached connection with 1 mutex lock and zero timer interaction.
        if let Some(conn) = slot.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            return Ok(conn);
        }
        self.block_on_fast("D-Bus connect", connect_shared_bus_async(bus, slot))
    }

    /// Returns a clonable handle to the shared D-Bus timeout coordinator for lane futures.
    pub(crate) fn timer_handle(&self) -> DbusTimerHandle {
        DbusTimerHandle(Arc::clone(&self.action_pool.timer))
    }

    /// Schedules a bounded, timeout-protected asynchronous D-Bus action described by `spec`.
    pub(crate) fn submit_lane_action<P, F, Fut>(&self, spec: LaneActionSpec, f: F) -> Result<()>
    where
        P: Into<DbusActionReply> + Send + 'static,
        F: FnOnce(zbus::Connection) -> Fut + Send + 'static,
        Fut: Future<Output = Result<P>> + Send + 'static,
    {
        self.action_pool.submit(spec, f)
    }

    // ---- Zero-cost Copy domain sub-handles ----

    /// Returns the MPRIS media player domain handle (`org.mpris.MediaPlayer2`).
    #[inline]
    #[must_use]
    pub fn mpris(&self) -> MprisClient<'_> {
        MprisClient(self)
    }

    /// Returns the NetworkManager domain handle (`org.freedesktop.NetworkManager`).
    #[inline]
    #[must_use]
    pub fn nm(&self) -> NetworkManagerClient<'_> {
        NetworkManagerClient(self)
    }

    /// Returns the standalone `iwd` domain handle (`net.connman.iwd`).
    #[inline]
    #[must_use]
    pub fn iwd(&self) -> IwdClient<'_> {
        IwdClient(self)
    }

    /// Returns the `systemd-networkd` domain handle (`org.freedesktop.network1`).
    #[inline]
    #[must_use]
    pub fn networkd(&self) -> NetworkdClient<'_> {
        NetworkdClient(self)
    }

    /// Returns the BlueZ Bluetooth domain handle (`org.bluez`).
    #[inline]
    #[must_use]
    pub fn bluetooth(&self) -> BluetoothClient<'_> {
        BluetoothClient(self)
    }

    /// Returns the UDisks2 storage domain handle (`org.freedesktop.UDisks2`).
    #[inline]
    #[must_use]
    pub fn udisks(&self) -> UDisksClient<'_> {
        UDisksClient(self)
    }

    /// Returns the systemd-logind session/power domain handle (`org.freedesktop.login1`).
    #[inline]
    #[must_use]
    pub fn logind(&self) -> LogindClient<'_> {
        LogindClient(self)
    }

    /// Returns the StatusNotifier system tray domain handle.
    #[inline]
    #[must_use]
    pub fn tray(&self) -> TrayClient<'_> {
        TrayClient(self)
    }

    /// Returns the XDG Desktop Notifications server domain handle (`org.freedesktop.Notifications`).
    #[inline]
    #[must_use]
    pub fn notifications(&self) -> NotificationsClient<'_> {
        NotificationsClient(self)
    }

    /// Returns the power-profiles-daemon domain handle.
    #[inline]
    #[must_use]
    pub fn power_profiles(&self) -> PowerProfilesClient<'_> {
        PowerProfilesClient(self)
    }

    /// Returns the UPower battery/peripheral domain handle (`org.freedesktop.UPower`).
    #[inline]
    #[must_use]
    pub fn upower(&self) -> UPowerClient<'_> {
        UPowerClient(self)
    }

    /// Returns the ModemManager cellular modem domain handle (`org.freedesktop.ModemManager1`).
    #[inline]
    #[must_use]
    pub fn modem(&self) -> ModemClient<'_> {
        ModemClient(self)
    }

    /// Returns the XDG Desktop Portal settings/capabilities domain handle.
    #[inline]
    #[must_use]
    pub fn portal(&self) -> PortalClient<'_> {
        PortalClient(self)
    }

    /// Returns the `org.freedesktop.ScreenSaver` domain handle.
    #[inline]
    #[must_use]
    pub fn screensaver(&self) -> ScreenSaverClient<'_> {
        ScreenSaverClient(self)
    }

    /// Returns the `org.freedesktop.GeoClue2` domain handle.
    #[inline]
    #[must_use]
    pub fn geoclue(&self) -> GeoClueClient<'_> {
        GeoClueClient(self)
    }

    /// Returns the `net.hadess.SensorProxy` (`iio-sensor-proxy`) domain handle.
    #[inline]
    #[must_use]
    pub fn sensors(&self) -> SensorsClient<'_> {
        SensorsClient(self)
    }

    /// Returns the `org.freedesktop.PolicyKit1` agent & authority domain handle.
    #[inline]
    #[must_use]
    pub fn polkit(&self) -> PolkitClient<'_> {
        PolkitClient(self)
    }

    /// Returns the `org.freedesktop.systemd1.Manager` domain handle.
    #[inline]
    #[must_use]
    pub fn systemd(&self) -> SystemdClient<'_> {
        SystemdClient(self)
    }

    /// Returns the `org.freedesktop.timedate1` domain handle.
    #[inline]
    #[must_use]
    pub fn timedate(&self) -> TimedateClient<'_> {
        TimedateClient(self)
    }

    /// Returns the `org.freedesktop.hostname1` domain handle.
    #[inline]
    #[must_use]
    pub fn hostname(&self) -> HostnameClient<'_> {
        HostnameClient(self)
    }

    /// Returns the `org.freedesktop.locale1` domain handle.
    #[inline]
    #[must_use]
    pub fn locale(&self) -> LocaleClient<'_> {
        LocaleClient(self)
    }

    /// Returns the `org.freedesktop.Accounts` domain handle.
    #[inline]
    #[must_use]
    pub fn accounts(&self) -> AccountsClient<'_> {
        AccountsClient(self)
    }

    /// Returns the `net.reactivated.Fprint` fingerprint reader domain handle.
    #[inline]
    #[must_use]
    pub fn fprint(&self) -> FprintClient<'_> {
        FprintClient(self)
    }

    /// Returns the `com.feralinteractive.GameMode` domain handle.
    #[inline]
    #[must_use]
    pub fn gamemode(&self) -> GameModeClient<'_> {
        GameModeClient(self)
    }

    /// Returns the `org.freedesktop.secrets` keyring domain handle.
    #[inline]
    #[must_use]
    pub fn secrets(&self) -> SecretsClient<'_> {
        SecretsClient(self)
    }

    /// Returns the `org.freedesktop.fwupd` firmware update domain handle.
    #[inline]
    #[must_use]
    pub fn fwupd(&self) -> FwupdClient<'_> {
        FwupdClient(self)
    }

    /// Returns the `org.freedesktop.PackageKit` package update domain handle.
    #[inline]
    #[must_use]
    pub fn packagekit(&self) -> PackageKitClient<'_> {
        PackageKitClient(self)
    }

    /// Returns the `org.kde.kdeconnect` domain handle.
    #[inline]
    #[must_use]
    pub fn kdeconnect(&self) -> KdeConnectClient<'_> {
        KdeConnectClient(self)
    }

    /// Returns the `org.freedesktop.ColorManager` (`colord`) domain handle.
    #[inline]
    #[must_use]
    pub fn colord(&self) -> ColordClient<'_> {
        ColordClient(self)
    }

    /// Returns the `org.freedesktop.Avahi.Server` mDNS domain handle.
    #[inline]
    #[must_use]
    pub fn avahi(&self) -> AvahiClient<'_> {
        AvahiClient(self)
    }

    /// Returns the `org.freedesktop.FileManager1` domain handle.
    #[inline]
    #[must_use]
    pub fn file_manager(&self) -> FileManagerClient<'_> {
        FileManagerClient(self)
    }

    /// Returns the `org.freedesktop.Application` D-Bus activation domain handle.
    #[inline]
    #[must_use]
    pub fn application(&self) -> ApplicationClient<'_> {
        ApplicationClient(self)
    }

    // ---- Core raw D-Bus operations ----

    /// Executes an async D-Bus query synchronously with the default fast deadline
    /// (`DBUS_FAST_TIMEOUT`, 4s) backed by the shared [`SharedDbusTimer`].
    pub(crate) fn block_on_fast<T, Fut>(&self, label: &str, fut: Fut) -> Result<T>
    where
        Fut: Future<Output = Result<T>>,
    {
        self.block_on_with_timeout(DBUS_FAST_TIMEOUT, label, fut)
    }

    /// Executes an async D-Bus operation synchronously with an enforced deadline backed by the
    /// shared [`SharedDbusTimer`].
    pub(crate) fn block_on_with_timeout<T, Fut>(
        &self,
        timeout: Duration,
        label: &str,
        fut: Fut,
    ) -> Result<T>
    where
        Fut: Future<Output = Result<T>>,
    {
        let (timer_id, timeout_sig) = self.action_pool.timer.register(timeout);
        let outcome = futures_lite::future::block_on(async {
            futures_lite::future::or(fut, async {
                timeout_sig.wait_stopped().await;
                Err(WaywiError::dbus(format!(
                    "{label} timed out after {}s",
                    timeout.as_secs()
                )))
            })
            .await
        });
        self.action_pool.timer.cancel(timer_id);
        outcome
    }

    /// Reads a D-Bus property synchronously via `org.freedesktop.DBus.Properties.Get` (bounded by
    /// `DBUS_FAST_TIMEOUT`).
    pub fn get_property_blocking(
        &self,
        bus: DbusBus,
        destination: &str,
        path: &str,
        interface: &str,
        property: &str,
    ) -> Result<DbusValue> {
        let dest = validate_bus_name(destination, "destination")?;
        let path_owned = validate_object_path(path, "object path")?;
        let iface = validate_bus_name(interface, "interface")?;
        let prop = validate_bus_name(property, "property")?;
        let conn = self.async_connection(bus)?;
        self.block_on_fast("Properties.Get", async move {
            let reply = conn
                .call_method(
                    Some(dest.as_str()),
                    path_owned.as_str(),
                    Some("org.freedesktop.DBus.Properties"),
                    "Get",
                    &(iface.as_str(), prop.as_str()),
                )
                .await
                .map_err(|e| WaywiError::dbus(format!("property read failed: {e}")))?;
            let val: OwnedValue = reply
                .body()
                .deserialize()
                .map_err(|e| WaywiError::dbus(e.to_string()))?;
            Ok(owned_value_to_dbus(&val))
        })
    }

    /// Enqueues a D-Bus property write via `org.freedesktop.DBus.Properties.Set` using a typed
    /// [`DbusValue`].
    pub fn set_property(
        &self,
        bus: DbusBus,
        destination: &str,
        path: &str,
        interface: &str,
        property: &str,
        value: &DbusValue,
    ) -> Result<()> {
        let owned = dbus_value_to_owned(value.unwrap_variant())?;
        self.set_property_zvariant(
            bus,
            destination,
            path,
            interface,
            property,
            Value::from(owned),
        )
    }

    /// Enqueues a generic D-Bus method call with typed [`DbusValue`] arguments (including empty
    /// `&[]` for zero-argument methods) on the appropriate domain lane.
    ///
    /// Arguments are validated and encoded synchronously before enqueuing so invalid values fail
    /// immediately. Decoded reply arguments are delivered asynchronously via
    /// [`DbusActionResult::reply`] on `Dbus::action_results`.
    pub fn call_method(
        &self,
        bus: DbusBus,
        destination: &str,
        path: &str,
        interface: &str,
        method: &str,
        args: &[DbusValue],
    ) -> Result<()> {
        let lane = classify_target_lane(bus, destination, interface);
        let dest = validate_bus_name(destination, "destination")?;
        let path_owned = validate_object_path(path, "object path")?;
        let iface = validate_bus_name(interface, "interface")?;
        let method_owned = validate_bus_name(method, "method")?;
        let encoded_args = encode_dbus_args(args)?;
        let op = format!("{iface}.{method_owned}");
        let target = path_owned.clone();
        self.submit_lane_action(
            LaneActionSpec::fast(lane, bus, op, target),
            move |conn| async move {
                let msg = if encoded_args.is_empty() {
                    conn.call_method(
                        Some(dest.as_str()),
                        path_owned.as_str(),
                        Some(iface.as_str()),
                        method_owned.as_str(),
                        &(),
                    )
                    .await
                } else {
                    let body = args_to_structure(encoded_args)?;
                    conn.call_method(
                        Some(dest.as_str()),
                        path_owned.as_str(),
                        Some(iface.as_str()),
                        method_owned.as_str(),
                        &body,
                    )
                    .await
                }
                .map_err(|e| WaywiError::dbus(format!("{iface}.{method_owned} failed: {e}")))?;
                let values = decode_message_body(&msg);
                if values.is_empty() {
                    Ok(DbusActionReply::Unit)
                } else {
                    Ok(DbusActionReply::Values(values))
                }
            },
        )
    }

    /// Invokes a generic D-Bus method synchronously with typed [`DbusValue`] arguments and returns
    /// all decoded reply body values (`vec![]` when the method returns no values).
    pub fn call_method_blocking(
        &self,
        bus: DbusBus,
        destination: &str,
        path: &str,
        interface: &str,
        method: &str,
        args: &[DbusValue],
    ) -> Result<Vec<DbusValue>> {
        let dest = validate_bus_name(destination, "destination")?;
        let path_owned = validate_object_path(path, "object path")?;
        let iface = validate_bus_name(interface, "interface")?;
        let method_owned = validate_bus_name(method, "method")?;
        let encoded_args = encode_dbus_args(args)?;
        let conn = self.async_connection(bus)?;
        let label = format!("{iface}.{method_owned}");
        self.block_on_with_timeout(DBUS_SLOW_TIMEOUT, &label, async move {
            let msg = if encoded_args.is_empty() {
                conn.call_method(
                    Some(dest.as_str()),
                    path_owned.as_str(),
                    Some(iface.as_str()),
                    method_owned.as_str(),
                    &(),
                )
                .await
            } else {
                let body = args_to_structure(encoded_args)?;
                conn.call_method(
                    Some(dest.as_str()),
                    path_owned.as_str(),
                    Some(iface.as_str()),
                    method_owned.as_str(),
                    &body,
                )
                .await
            }
            .map_err(|e| WaywiError::dbus(format!("{iface}.{method_owned} failed: {e}")))?;
            Ok(decode_message_body(&msg))
        })
    }

    pub(crate) fn call_lane_method_unit(
        &self,
        lane: DbusActionLane,
        bus: DbusBus,
        destination: &str,
        path: &str,
        interface: &str,
        method: &str,
    ) -> Result<()> {
        let dest = validate_bus_name(destination, "destination")?;
        let path_owned = validate_object_path(path, "object path")?;
        let iface = validate_bus_name(interface, "interface")?;
        let method_owned = validate_bus_name(method, "method")?;
        let op = format!("{iface}.{method_owned}");
        let target = path_owned.clone();
        self.submit_lane_action(
            LaneActionSpec::fast(lane, bus, op, target),
            move |conn| async move {
                conn.call_method(
                    Some(dest.as_str()),
                    path_owned.as_str(),
                    Some(iface.as_str()),
                    method_owned.as_str(),
                    &(),
                )
                .await
                .map_err(|e| WaywiError::dbus(format!("{iface}.{method_owned} failed: {e}")))?;
                Ok(())
            },
        )
    }

    /// Enqueues a D-Bus property write via `org.freedesktop.DBus.Properties.Set` on the
    /// appropriate domain lane using a raw `zvariant::Value`.
    pub(super) fn set_property_zvariant(
        &self,
        bus: DbusBus,
        destination: &str,
        path: &str,
        interface: &str,
        property: &str,
        value: Value<'_>,
    ) -> Result<()> {
        let lane = classify_target_lane(bus, destination, interface);
        let dest = validate_bus_name(destination, "destination")?;
        let path_owned = validate_object_path(path, "object path")?;
        let iface = validate_bus_name(interface, "interface")?;
        let prop = validate_bus_name(property, "property")?;
        let owned_val = OwnedValue::try_from(value)
            .map_err(|e| WaywiError::dbus(format!("property `{property}` encode failed: {e}")))?;
        let op = format!("{iface}.Set({prop})");
        let target = path_owned.clone();
        let coalesce = format!("prop:{bus:?}:{dest}:{path_owned}:{iface}:{prop}");
        self.submit_lane_action(
            LaneActionSpec::fast(lane, bus, op, target).with_coalesce(coalesce),
            move |conn| async move {
                conn.call_method(
                    Some(dest.as_str()),
                    path_owned.as_str(),
                    Some("org.freedesktop.DBus.Properties"),
                    "Set",
                    &(iface.as_str(), prop.as_str(), Value::from(owned_val)),
                )
                .await
                .map_err(|e| WaywiError::dbus(format!("property `{prop}` write failed: {e}")))?;
                Ok(())
            },
        )
    }
}

fn classify_target_lane(bus: DbusBus, destination: &str, interface: &str) -> DbusActionLane {
    if destination == "org.bluez" || interface.starts_with("org.bluez.") {
        if interface == "org.bluez.Device1" {
            DbusActionLane::BluetoothDevice
        } else {
            DbusActionLane::BluetoothAdapter
        }
    } else if destination == "org.freedesktop.NetworkManager"
        || interface.starts_with("org.freedesktop.NetworkManager")
    {
        DbusActionLane::NetworkManager
    } else if destination.starts_with("org.mpris.MediaPlayer2")
        || interface.starts_with("org.mpris.MediaPlayer2")
    {
        DbusActionLane::Mpris
    } else if (destination == "org.freedesktop.portal.Desktop"
        || interface.starts_with("org.freedesktop.portal."))
        && interface != "org.freedesktop.portal.Request"
        && interface != "org.freedesktop.portal.Session"
    {
        DbusActionLane::Portal
    } else if bus == DbusBus::System {
        DbusActionLane::System
    } else {
        DbusActionLane::Desktop
    }
}

pub(super) fn owned_value_to_dbus(val: &OwnedValue) -> DbusValue {
    value_to_dbus(val)
}

pub(super) fn value_to_dbus(val: &Value<'_>) -> DbusValue {
    match val {
        Value::Str(s) => DbusValue::String(s.to_string()),
        Value::ObjectPath(p) => DbusValue::ObjectPath(p.to_string()),
        Value::Bool(b) => DbusValue::Bool(*b),
        Value::I16(v) => DbusValue::I64(i64::from(*v)),
        Value::I32(v) => DbusValue::I32(*v),
        Value::I64(v) => DbusValue::I64(*v),
        Value::U8(v) => DbusValue::U64(u64::from(*v)),
        Value::U16(v) => DbusValue::U64(u64::from(*v)),
        Value::U32(v) => DbusValue::U32(*v),
        Value::U64(v) => DbusValue::U64(*v),
        Value::F64(v) => DbusValue::F64(*v),
        Value::Array(arr) => DbusValue::Array(arr.iter().map(value_to_dbus).collect()),
        Value::Structure(st) => DbusValue::Struct(st.fields().iter().map(value_to_dbus).collect()),
        Value::Dict(dict) => {
            let mut map = HashMap::new();
            for (k, v) in dict.iter() {
                if let Value::Str(ks) = k {
                    map.insert(ks.to_string(), value_to_dbus(v));
                }
            }
            DbusValue::Dict(map)
        }
        Value::Value(inner) => value_to_dbus(inner),
        other => DbusValue::String(format!("{other:?}")),
    }
}

pub(super) fn decode_message_body(msg: &zbus::Message) -> Vec<DbusValue> {
    if matches!(msg.header().signature(), Signature::Unit) {
        return Vec::new();
    }
    msg.body()
        .deserialize::<Structure<'_>>()
        .ok()
        .map(|st| st.fields().iter().map(value_to_dbus).collect())
        .unwrap_or_default()
}

fn encode_dbus_args(args: &[DbusValue]) -> Result<Vec<OwnedValue>> {
    args.iter().map(dbus_value_to_owned).collect()
}

fn args_to_structure(args: Vec<OwnedValue>) -> Result<Structure<'static>> {
    let mut builder = StructureBuilder::new();
    for arg in args {
        builder.push_value(Value::from(arg));
    }
    builder
        .build()
        .map_err(|e| WaywiError::dbus(format!("failed to build D-Bus argument body: {e}")))
}

fn dbus_value_to_owned(val: &DbusValue) -> Result<OwnedValue> {
    let zv = dbus_value_to_zvariant(val)?;
    OwnedValue::try_from(zv)
        .map_err(|e| WaywiError::dbus(format!("failed to encode D-Bus value: {e}")))
}

fn dbus_value_to_zvariant(val: &DbusValue) -> Result<Value<'static>> {
    match val {
        DbusValue::String(s) => Ok(Value::from(s.clone())),
        DbusValue::ObjectPath(p) => {
            let path = ObjectPath::try_from(p.clone())
                .map_err(|e| WaywiError::dbus(format!("invalid D-Bus object path `{p}`: {e}")))?;
            Ok(Value::from(path))
        }
        DbusValue::Bool(b) => Ok(Value::from(*b)),
        DbusValue::I32(v) => Ok(Value::from(*v)),
        DbusValue::U32(v) => Ok(Value::from(*v)),
        DbusValue::I64(v) => Ok(Value::from(*v)),
        DbusValue::U64(v) => Ok(Value::from(*v)),
        DbusValue::F64(v) => Ok(Value::from(*v)),
        DbusValue::Variant(inner) => {
            let encoded = dbus_value_to_zvariant(inner)?;
            Ok(Value::Value(Box::new(encoded)))
        }
        DbusValue::Struct(fields) => {
            if fields.is_empty() {
                return Err(WaywiError::dbus(
                    "D-Bus struct must contain at least one field".to_owned(),
                ));
            }
            let mut builder = StructureBuilder::new();
            for field in fields {
                builder.push_value(dbus_value_to_zvariant(field)?);
            }
            let structure = builder
                .build()
                .map_err(|e| WaywiError::dbus(format!("failed to encode D-Bus struct: {e}")))?;
            Ok(Value::Structure(structure))
        }
        DbusValue::Array(items) => {
            if items.is_empty() {
                Ok(Value::Array(Array::new(&Signature::Variant)))
            } else {
                let mut converted = Vec::with_capacity(items.len());
                for item in items {
                    converted.push(dbus_value_to_zvariant(item)?);
                }
                let first_sig = converted[0].value_signature().clone();
                let homogeneous = converted
                    .iter()
                    .skip(1)
                    .all(|v| v.value_signature() == &first_sig);
                if homogeneous {
                    let mut arr = Array::new(&first_sig);
                    for item in converted {
                        arr.append(item).map_err(|e| {
                            WaywiError::dbus(format!("failed to encode D-Bus array: {e}"))
                        })?;
                    }
                    Ok(Value::Array(arr))
                } else {
                    let mut arr = Array::new(&Signature::Variant);
                    for item in converted {
                        let wrapped = match item {
                            Value::Value(_) => item,
                            other => Value::Value(Box::new(other)),
                        };
                        arr.append(wrapped).map_err(|e| {
                            WaywiError::dbus(format!("failed to encode D-Bus variant array: {e}"))
                        })?;
                    }
                    Ok(Value::Array(arr))
                }
            }
        }
        DbusValue::Dict(map) => {
            let mut dict = Dict::new(&Signature::Str, &Signature::Variant);
            for (k, v) in map {
                let inner = dbus_value_to_zvariant(v)?;
                let wrapped = match inner {
                    Value::Value(_) => inner,
                    other => Value::Value(Box::new(other)),
                };
                dict.append(Value::from(k.clone()), wrapped).map_err(|e| {
                    WaywiError::dbus(format!("failed to encode D-Bus dict entry `{k}`: {e}"))
                })?;
            }
            Ok(Value::Dict(dict))
        }
    }
}

impl std::fmt::Debug for DbusActionResultWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DbusActionResultWorker")
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_paths_and_deduplicates_or_bounds_lane_queue() {
        assert!(validate_object_path("/org/bluez/hci0", "adapter").is_ok());
        assert!(validate_object_path("not_a_path", "adapter").is_err());
        assert!(validate_bus_name("", "service").is_err());
        assert_eq!(
            classify_target_lane(DbusBus::System, "org.bluez", "org.bluez.Adapter1"),
            DbusActionLane::BluetoothAdapter
        );
        assert_eq!(
            classify_target_lane(DbusBus::System, "org.bluez", "org.bluez.Device1"),
            DbusActionLane::BluetoothDevice
        );
        assert_eq!(
            classify_target_lane(
                DbusBus::Session,
                "org.mpris.MediaPlayer2.spotify",
                "org.mpris.MediaPlayer2.Player"
            ),
            DbusActionLane::Mpris
        );
        assert_eq!(
            classify_target_lane(
                DbusBus::Session,
                "org.freedesktop.portal.Desktop",
                "org.freedesktop.portal.ScreenCast"
            ),
            DbusActionLane::Portal
        );
        assert_eq!(
            classify_target_lane(
                DbusBus::Session,
                "org.freedesktop.portal.Desktop",
                "org.freedesktop.portal.Request"
            ),
            DbusActionLane::Desktop
        );
        assert_eq!(
            classify_target_lane(
                DbusBus::Session,
                "org.freedesktop.portal.Desktop",
                "org.freedesktop.portal.Session"
            ),
            DbusActionLane::Desktop
        );
        assert_eq!(
            classify_target_lane(
                DbusBus::System,
                "org.freedesktop.UDisks2",
                "org.freedesktop.UDisks2.Filesystem"
            ),
            DbusActionLane::System
        );
        assert_eq!(
            classify_target_lane(
                DbusBus::Session,
                "org.freedesktop.Notifications",
                "org.freedesktop.Notifications"
            ),
            DbusActionLane::Desktop
        );
        assert_eq!(DbusActionLane::Portal.index(), 5);
        assert_eq!(
            DbusActionLane::Portal.thread_name(),
            "waywi-dbus-portal-act"
        );
        assert_eq!(DbusActionLane::System.index(), 6);
        assert_eq!(
            DbusActionLane::System.thread_name(),
            "waywi-dbus-system-act"
        );
        assert_eq!(
            std::mem::size_of::<DbusActionReply>(),
            32,
            "DbusActionReply must stay compact (32B) with boxed variants"
        );
        let pool = DbusActionPool::new(Arc::new(Mutex::new(None)), Arc::new(Mutex::new(None)));
        for lane in &pool.lanes {
            let st = lane.state.0.lock().unwrap();
            assert!(!st.started, "lane threads must be lazy until first submit");
        }
    }

    #[test]
    fn outbox_drains_once_on_attach_and_streams_without_buffering() {
        let outbox = Arc::new(DbusActionOutbox::default());
        outbox.record(DbusActionResult {
            lane: DbusActionLane::NetworkManager,
            bus: DbusBus::System,
            operation: "NetworkManager.AddAndActivateConnection".to_owned(),
            target: "Example_WiFi".to_owned(),
            reply: DbusActionReply::ObjectPath(
                "/org/freedesktop/NetworkManager/ActiveConnection/9".to_owned(),
            ),
            error: None,
        });

        let (tx1, rx1) = calloop::channel::channel();
        let worker1 = DbusActionResultWorker::spawn(tx1, Arc::clone(&outbox));
        assert!(rx1.try_recv().is_ok());
        assert!(rx1.try_recv().is_err());

        // While attached, recorded results stream directly without growing `recent`.
        outbox.record(DbusActionResult {
            lane: DbusActionLane::BluetoothDevice,
            bus: DbusBus::System,
            operation: "Device1.Connect".to_owned(),
            target: "/org/bluez/hci0/dev_11_22_33_44_55_66".to_owned(),
            reply: DbusActionReply::Unit,
            error: Some("Device1.Connect failed: Host is down".to_owned()),
        });
        let streamed = rx1.try_recv().expect("streamed live while attached");
        assert!(streamed.is_err());
        assert!(outbox.state.lock().unwrap().recent.is_empty());

        drop(worker1);

        // Re-attaching must never replay already-delivered results.
        let (tx2, rx2) = calloop::channel::channel();
        let _worker2 = DbusActionResultWorker::spawn(tx2, Arc::clone(&outbox));
        assert!(rx2.try_recv().is_err());

        let timer = SharedDbusTimer::new();
        let stop = AsyncStopSignal::new();
        let outcome = run_with_timeout_or_stop(
            Box::pin(async { futures_lite::future::pending::<Result<DbusActionReply>>().await }),
            Duration::from_millis(25),
            &stop,
            &timer,
        );
        timer.shutdown();
        assert!(matches!(outcome, LaneExecOutcome::TimedOut));
    }

    #[test]
    fn trim_cache_clears_snapshots_and_respects_config() {
        let client = DbusClient::with_config(false, true);
        assert!(!client.cache_enabled());

        *client.cache.upower.write().unwrap() = Some(UPowerSnapshot {
            on_battery: true,
            ..Default::default()
        });
        assert_eq!(
            client.upower().cached_snapshot().map(|s| s.on_battery),
            Some(true)
        );
        client.trim_cache();
        assert!(client.upower().cached_snapshot().is_none());
    }

    #[test]
    fn encodes_and_decodes_dbus_message_bodies_with_exact_wire_signatures() {
        // 0 args -> Unit signature
        let empty_msg = zbus::Message::method_call("/org/example/Obj", "Ping")
            .unwrap()
            .interface("org.example.Iface")
            .unwrap()
            .build(&())
            .unwrap();
        assert_eq!(empty_msg.header().signature().to_string_no_parens(), "");
        assert!(decode_message_body(&empty_msg).is_empty());

        // Single i32 argument (e.g. GameMode RegisterGame(i))
        let single_args = encode_dbus_args(&[DbusValue::I32(42195)]).unwrap();
        let single_body = args_to_structure(single_args).unwrap();
        let single_msg =
            zbus::Message::method_call("/com/feralinteractive/GameMode", "RegisterGame")
                .unwrap()
                .interface("com.feralinteractive.GameMode")
                .unwrap()
                .build(&single_body)
                .unwrap();
        assert_eq!(single_msg.header().signature().to_string_no_parens(), "i");
        assert_eq!(
            decode_message_body(&single_msg),
            vec![DbusValue::I32(42195)]
        );

        // Multi-argument call with object path, string array, and a{sv} dict
        let mut props = HashMap::new();
        props.insert("weight".to_owned(), DbusValue::U32(90));
        props.insert("active".to_owned(), DbusValue::Bool(true));
        let multi_input = vec![
            DbusValue::ObjectPath("/org/example/Unit".to_owned()),
            DbusValue::String("app-example.scope".to_owned()),
            DbusValue::Array(vec![
                DbusValue::String("alpha".to_owned()),
                DbusValue::String("beta".to_owned()),
            ]),
            DbusValue::Dict(props),
        ];
        let encoded = encode_dbus_args(&multi_input).unwrap();
        let body = args_to_structure(encoded).unwrap();
        let multi_msg = zbus::Message::method_call("/org/example/Service", "ApplyConfig")
            .unwrap()
            .interface("org.example.Service")
            .unwrap()
            .build(&body)
            .unwrap();
        assert_eq!(
            multi_msg.header().signature().to_string_no_parens(),
            "osasa{sv}"
        );
        assert_eq!(decode_message_body(&multi_msg), multi_input);

        // Heterogeneous array falls back to `av`
        let mixed = vec![DbusValue::Array(vec![
            DbusValue::I32(7),
            DbusValue::String("ok".to_owned()),
        ])];
        let mixed_body = args_to_structure(encode_dbus_args(&mixed).unwrap()).unwrap();
        let mixed_msg = zbus::Message::method_call("/org/example/Obj", "Mixed")
            .unwrap()
            .interface("org.example.Iface")
            .unwrap()
            .build(&mixed_body)
            .unwrap();
        assert_eq!(mixed_msg.header().signature().to_string_no_parens(), "av");
        assert_eq!(decode_message_body(&mixed_msg), mixed);

        // systemd1.Manager.SetUnitProperties signature: `sba(sv)`
        let systemd_props = vec![
            DbusValue::String("app-example.scope".to_owned()),
            DbusValue::Bool(true),
            DbusValue::Array(vec![
                DbusValue::Struct(vec![
                    DbusValue::String("MemoryLow".to_owned()),
                    DbusValue::variant(DbusValue::U64(4 * 1024 * 1024 * 1024)),
                ]),
                DbusValue::Struct(vec![
                    DbusValue::String("CPUWeight".to_owned()),
                    DbusValue::variant(DbusValue::U64(200)),
                ]),
            ]),
        ];
        let systemd_body = args_to_structure(encode_dbus_args(&systemd_props).unwrap()).unwrap();
        let systemd_msg =
            zbus::Message::method_call("/org/freedesktop/systemd1", "SetUnitProperties")
                .unwrap()
                .interface("org.freedesktop.systemd1.Manager")
                .unwrap()
                .build(&systemd_body)
                .unwrap();
        assert_eq!(
            systemd_msg.header().signature().to_string_no_parens(),
            "sba(sv)"
        );
        assert_eq!(
            decode_message_body(&systemd_msg),
            vec![
                DbusValue::String("app-example.scope".to_owned()),
                DbusValue::Bool(true),
                DbusValue::Array(vec![
                    DbusValue::Struct(vec![
                        DbusValue::String("MemoryLow".to_owned()),
                        DbusValue::U64(4 * 1024 * 1024 * 1024),
                    ]),
                    DbusValue::Struct(vec![
                        DbusValue::String("CPUWeight".to_owned()),
                        DbusValue::U64(200),
                    ]),
                ]),
            ]
        );

        // Nested struct/variant + explicit Variant inside Dict does not double-wrap `v`
        let mut dict_with_variant = HashMap::new();
        dict_with_variant.insert(
            "mode".to_owned(),
            DbusValue::variant(DbusValue::String("replace".to_owned())),
        );
        let dict_body =
            args_to_structure(encode_dbus_args(&[DbusValue::Dict(dict_with_variant)]).unwrap())
                .unwrap();
        let dict_msg = zbus::Message::method_call("/org/example/Obj", "Opts")
            .unwrap()
            .interface("org.example.Iface")
            .unwrap()
            .build(&dict_body)
            .unwrap();
        assert_eq!(dict_msg.header().signature().to_string_no_parens(), "a{sv}");

        // Invalid object path and empty struct rejected synchronously before enqueuing
        assert!(encode_dbus_args(&[DbusValue::ObjectPath("not/a/valid/path".to_owned())]).is_err());
        assert!(encode_dbus_args(&[DbusValue::Struct(Vec::new())]).is_err());
    }

    #[test]
    fn lane_worker_coalesce_replaces_queued_latest_while_dedup_skips_active() {
        let timer = Arc::new(SharedDbusTimer::new());
        let outbox = Arc::new(DbusActionOutbox::default());
        let worker = LaneWorker::new(DbusActionLane::Desktop, Arc::clone(&timer), outbox);
        let sess: DbusSharedBus = Arc::new(Mutex::new(None));
        let sys: DbusSharedBus = Arc::new(Mutex::new(None));

        // Simulate an already-started worker with `k_slider` and `k_scan` currently in-flight.
        {
            let mut st = worker.state.0.lock().unwrap();
            st.started = true;
            st.in_flight_key = Some("k_slider".into());
        }

        // 1. Latest-wins `with_coalesce`: allows 1 trailing slot behind in-flight and overwrites
        //    it in-place on subsequent submissions without growing queue length.
        for target in ["10", "40", "95"] {
            worker
                .submit(
                    LaneActionSpec::fast(
                        DbusActionLane::Desktop,
                        DbusBus::System,
                        "SetBrightness",
                        target,
                    )
                    .with_coalesce("k_slider"),
                    &sess,
                    &sys,
                    Box::new(|_| Box::pin(async { Ok(DbusActionReply::Unit) })),
                )
                .unwrap();
        }
        {
            let st = worker.state.0.lock().unwrap();
            assert_eq!(st.queue.len(), 1);
            assert_eq!(st.queue[0].target, "95");
        }

        // 2. Idempotent `with_dedup`: skips when matching key is in-flight or already queued.
        {
            let mut st = worker.state.0.lock().unwrap();
            st.in_flight_key = Some("k_scan".into());
        }
        worker
            .submit(
                LaneActionSpec::fast(DbusActionLane::Desktop, DbusBus::System, "Scan", "scan_1")
                    .with_dedup("k_scan"),
                &sess,
                &sys,
                Box::new(|_| Box::pin(async { Ok(DbusActionReply::Unit) })),
            )
            .unwrap();
        {
            let st = worker.state.0.lock().unwrap();
            assert_eq!(st.queue.len(), 1);
            assert_eq!(st.queue[0].target, "95");
        }

        timer.shutdown();
    }
}

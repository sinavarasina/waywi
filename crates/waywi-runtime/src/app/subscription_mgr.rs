use std::cell::RefCell;
#[cfg(any(
    feature = "dbus",
    feature = "control-ipc",
    feature = "global-shortcuts",
    feature = "pipewire",
    feature = "pulseaudio",
    feature = "alsa"
))]
use std::collections::HashMap;
#[cfg(any(
    feature = "dbus",
    feature = "global-shortcuts",
    feature = "control-ipc",
    feature = "pipewire",
    feature = "pulseaudio",
    feature = "alsa"
))]
use std::collections::HashSet;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::Rc;
#[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
use std::sync::Arc;

use calloop::LoopHandle;
#[cfg(any(
    feature = "hyprland-ipc",
    feature = "sway-ipc",
    feature = "dbus",
    feature = "pam",
    feature = "pipewire",
    feature = "pulseaudio",
    feature = "alsa"
))]
use calloop::channel as calloop_channel;

use crate::arena::FrameSharedFn;
#[cfg(any(
    feature = "global-shortcuts",
    feature = "screencopy",
    feature = "pipewire",
    feature = "pulseaudio",
    feature = "alsa"
))]
use crate::subscription::SubscriptionKey;
use crate::subscription::{SubscriptionSpec, Subscriptions};
use crate::wayland::WaylandState;

pub(crate) fn flatten_specs<'a, M: 'static>(
    subs: &'a Subscriptions<M>,
    out: &mut Vec<&'a SubscriptionSpec<M>>,
) {
    for sub in subs.iter() {
        collect_spec(&sub.spec, out);
    }
}

fn collect_spec<'a, M: 'static>(
    spec: &'a SubscriptionSpec<M>,
    out: &mut Vec<&'a SubscriptionSpec<M>>,
) {
    match spec {
        SubscriptionSpec::None => {}
        SubscriptionSpec::Batch(children) => {
            for c in children.iter() {
                collect_spec(&c.spec, out);
            }
        }
        other => out.push(other),
    }
}

/// Fans out a single event across `subs`, moving without cloning when there is 1 subscriber
/// (and moving into the final subscriber when there are multiple).
pub(crate) fn fanout_event<E: Clone, M: 'static>(
    ev: E,
    subs: &[FrameSharedFn<E, M>],
    out: &mut VecDeque<M>,
) {
    let len = subs.len();
    if len == 0 {
        return;
    }
    if len == 1 {
        out.push_back(subs[0].call(ev));
        return;
    }
    for map in &subs[..len - 1] {
        out.push_back(map.call(ev.clone()));
    }
    out.push_back(subs[len - 1].call(ev));
}

/// Generic singleton broadcast subscription slot owning its subscribers, event queue, and
/// background worker + `calloop` registration token.
#[cfg(any(feature = "dbus", feature = "pam"))]
pub(crate) struct BroadcastSlot<Ev, W, M> {
    pub(crate) subs: Vec<FrameSharedFn<Ev, M>>,
    queue: Rc<RefCell<VecDeque<Ev>>>,
    worker: Option<(W, calloop::RegistrationToken)>,
}

#[cfg(any(feature = "dbus", feature = "pam"))]
impl<Ev, W, M> BroadcastSlot<Ev, W, M> {
    pub(crate) fn new() -> Self {
        Self {
            subs: Vec::new(),
            queue: Rc::new(RefCell::new(VecDeque::new())),
            worker: None,
        }
    }

    pub(crate) fn clear_subs(&mut self) {
        self.subs.clear();
    }

    pub(crate) fn sync_worker_lazy<F, OnEv, Spawn>(
        &mut self,
        loop_handle: &LoopHandle<'static, WaylandState>,
        make_on_event: F,
        spawn: Spawn,
    ) -> bool
    where
        Ev: 'static,
        F: FnOnce() -> OnEv,
        OnEv: Fn(&Ev) + 'static,
        Spawn: FnOnce(calloop_channel::Sender<Ev>) -> W,
    {
        if !self.subs.is_empty() {
            if self.worker.is_none() {
                let (tx, rx) = calloop_channel::channel();
                let queue_cl = Rc::clone(&self.queue);
                let on_event = make_on_event();
                if let Ok(token) = loop_handle.insert_source(rx, move |evt, _, _| {
                    if let calloop_channel::Event::Msg(ev) = evt {
                        on_event(&ev);
                        queue_cl.borrow_mut().push_back(ev);
                    }
                }) {
                    self.worker = Some((spawn(tx), token));
                }
            }
            false
        } else if let Some((worker, token)) = self.worker.take() {
            drop(worker);
            loop_handle.remove(token);
            self.queue.borrow_mut().clear();
            true
        } else {
            false
        }
    }

    #[cfg(feature = "dbus")]
    pub(crate) fn sync_shared_worker_lazy<F, OnEv, Spawn>(
        &mut self,
        loop_handle: &LoopHandle<'static, WaylandState>,
        shared: &crate::dbus::DbusSharedBus,
        make_on_event: F,
        spawn: Spawn,
    ) -> bool
    where
        Ev: 'static,
        F: FnOnce() -> OnEv,
        OnEv: Fn(&Ev) + 'static,
        Spawn: FnOnce(calloop_channel::Sender<Ev>, crate::dbus::DbusSharedBus) -> W,
    {
        self.sync_worker_lazy(loop_handle, make_on_event, |tx| {
            spawn(tx, std::sync::Arc::clone(shared))
        })
    }

    pub(crate) fn drain_into(&self, out: &mut VecDeque<M>)
    where
        Ev: Clone,
        M: 'static,
    {
        let mut q = self.queue.borrow_mut();
        if q.is_empty() {
            return;
        }
        if self.subs.is_empty() {
            q.clear();
            return;
        }
        for ev in q.drain(..) {
            fanout_event(ev, &self.subs, out);
        }
    }

    pub(crate) fn cleanup(&mut self, loop_handle: &LoopHandle<'static, WaylandState>) {
        if let Some((worker, token)) = self.worker.take() {
            drop(worker);
            loop_handle.remove(token);
        }
        self.queue.borrow_mut().clear();
    }
}

#[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
struct AudioCaptureWorkerEntry {
    target: crate::audio::AudioCaptureTarget,
    cfg_key: crate::audio::capture::AudioCaptureConfigKey,
    worker: crate::audio::capture::AudioCaptureWorker,
    token: calloop::RegistrationToken,
}

#[cfg(feature = "dbus")]
pub(crate) type DbusSignalKey = crate::dbus::DbusSignalFilter;
#[cfg(feature = "dbus")]
type DbusSignalWorkerEntry = (crate::dbus::DbusSignalWorker, calloop::RegistrationToken);
#[cfg(feature = "dbus")]
pub(crate) type DbusNameWatchKey = (crate::dbus::DbusBus, String);
#[cfg(feature = "dbus")]
type DbusNameWatchWorkerEntry = (crate::dbus::DbusNameWatchWorker, calloop::RegistrationToken);
#[cfg(feature = "dbus")]
pub(crate) type DbusPropertiesWatchKey = (crate::dbus::DbusBus, String, String, String);
#[cfg(feature = "dbus")]
type DbusPropertiesWatchWorkerEntry = (
    crate::dbus::DbusPropertiesWatchWorker,
    calloop::RegistrationToken,
);
#[cfg(feature = "global-shortcuts")]
type GlobalShortcutSub<M> = (
    SubscriptionKey,
    String,
    Vec<crate::dbus::GlobalShortcutDescriptor>,
    FrameSharedFn<crate::dbus::GlobalShortcutEvent, M>,
);

#[cfg(feature = "global-shortcuts")]
struct GlobalShortcutWorkerEntry {
    app_id: String,
    shortcuts: Vec<crate::dbus::GlobalShortcutDescriptor>,
    worker: crate::dbus::GlobalShortcutsWorker,
    token: calloop::RegistrationToken,
}

pub(crate) struct SubscriptionClients<'a> {
    #[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
    pub(crate) audio: &'a crate::audio::AudioClient,
    #[cfg(feature = "hyprland-ipc")]
    pub(crate) hyprland: Option<&'a crate::compositor::hyprland::HyprlandClient>,
    #[cfg(feature = "sway-ipc")]
    pub(crate) sway: Option<&'a crate::compositor::sway::SwayClient>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus: &'a crate::dbus::DbusClient,
    #[cfg(feature = "pam")]
    pub(crate) pam: &'a crate::pam::PamClient,
    #[cfg(feature = "control-ipc")]
    pub(crate) control_socket_override: Option<&'a std::path::Path>,
    #[cfg(feature = "control-ipc")]
    pub(crate) app_name: &'a str,
    pub(crate) _marker: std::marker::PhantomData<&'a ()>,
}

pub(crate) struct LoopInbox<M> {
    pub(crate) messages: VecDeque<M>,
    pub(crate) file_watch_events: VecDeque<crate::system::FileWatchEvent>,
    #[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
    pub(crate) audio_capture_frames: VecDeque<(SubscriptionKey, crate::audio::AudioCaptureFrame)>,
    #[cfg(feature = "hyprland-ipc")]
    pub(crate) hyprland_events: VecDeque<crate::compositor::hyprland::HyprlandEvent>,
    #[cfg(feature = "sway-ipc")]
    pub(crate) sway_events: VecDeque<crate::compositor::sway::SwayEvent>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_signal_events: VecDeque<(DbusSignalKey, crate::dbus::DbusSignalEvent)>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_watch_name_events:
        VecDeque<(DbusNameWatchKey, crate::dbus::DbusNameOwnerEvent)>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_watch_properties_events:
        VecDeque<(DbusPropertiesWatchKey, crate::dbus::DbusPropertiesEvent)>,
    #[cfg(feature = "global-shortcuts")]
    pub(crate) global_shortcut_events:
        VecDeque<(SubscriptionKey, crate::dbus::GlobalShortcutEvent)>,
    #[cfg(feature = "control-ipc")]
    pub(crate) control_signals: VecDeque<crate::control::Signal>,
    #[cfg(feature = "control-ipc")]
    pub(crate) control_commands: VecDeque<(PathBuf, crate::control::ControlRequest)>,
}

impl<M> Default for LoopInbox<M> {
    fn default() -> Self {
        Self {
            messages: VecDeque::new(),
            file_watch_events: VecDeque::new(),
            #[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
            audio_capture_frames: VecDeque::new(),
            #[cfg(feature = "hyprland-ipc")]
            hyprland_events: VecDeque::new(),
            #[cfg(feature = "sway-ipc")]
            sway_events: VecDeque::new(),
            #[cfg(feature = "dbus")]
            dbus_signal_events: VecDeque::new(),
            #[cfg(feature = "dbus")]
            dbus_watch_name_events: VecDeque::new(),
            #[cfg(feature = "dbus")]
            dbus_watch_properties_events: VecDeque::new(),
            #[cfg(feature = "global-shortcuts")]
            global_shortcut_events: VecDeque::new(),
            #[cfg(feature = "control-ipc")]
            control_signals: VecDeque::new(),
            #[cfg(feature = "control-ipc")]
            control_commands: VecDeque::new(),
        }
    }
}

pub(crate) struct SubscriptionManager<M> {
    pub(crate) animation_frame_subs: Vec<FrameSharedFn<std::time::Instant, M>>,
    pub(crate) capabilities_subs: Vec<FrameSharedFn<crate::capabilities::Capabilities, M>>,
    pub(crate) keyboard_layout_subs: Vec<FrameSharedFn<crate::input::KeyboardLayoutInfo, M>>,
    pub(crate) file_watch_subs: Vec<(
        Vec<PathBuf>,
        FrameSharedFn<crate::system::FileWatchEvent, M>,
    )>,
    file_watcher: Option<crate::system::watch::InotifyRegistration>,
    last_watched_paths: Vec<PathBuf>,
    #[cfg(feature = "session-lock")]
    pub(crate) session_lock_subs: Vec<FrameSharedFn<crate::wayland_ext::SessionLockEvent, M>>,
    #[cfg(feature = "screencopy")]
    pub(crate) capture_stream_subs: Vec<(
        SubscriptionKey,
        crate::wayland_ext::ScreencopyTarget,
        crate::wayland_ext::CaptureStreamConfig,
        FrameSharedFn<crate::wayland_ext::CaptureStreamEvent, M>,
    )>,
    #[cfg(feature = "output-power")]
    pub(crate) output_power_subs: Vec<FrameSharedFn<crate::wayland_ext::OutputPowerEvent, M>>,
    #[cfg(feature = "foreign-toplevel")]
    pub(crate) foreign_toplevel_subs:
        Vec<FrameSharedFn<crate::wayland_ext::ForeignToplevelSnapshot, M>>,
    #[cfg(feature = "ext-workspace")]
    pub(crate) ext_workspace_subs: Vec<FrameSharedFn<crate::wayland_ext::ExtWorkspaceSnapshot, M>>,
    #[cfg(feature = "input-method")]
    pub(crate) input_method_subs: Vec<FrameSharedFn<crate::wayland_ext::InputMethodEvent, M>>,
    #[cfg(feature = "idle-notify")]
    pub(crate) idle_subs: Vec<(
        std::time::Duration,
        bool,
        FrameSharedFn<crate::idle::IdleEvent, M>,
    )>,
    #[cfg(feature = "idle-notify")]
    pub(crate) idle_watches: Vec<(std::time::Duration, bool)>,
    #[cfg(feature = "clipboard")]
    pub(crate) clipboard_subs: Vec<(
        Option<crate::clipboard::ClipboardSelection>,
        crate::clipboard::ClipboardSensitivePolicy,
        FrameSharedFn<crate::clipboard::ClipboardEvent, M>,
    )>,
    #[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
    pub(crate) audio_snapshot_subs: Vec<FrameSharedFn<Arc<crate::audio::AudioSnapshot>, M>>,
    #[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
    pub(crate) audio_event_subs: Vec<FrameSharedFn<crate::audio::AudioEvent, M>>,
    #[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
    pub(crate) audio_capture_subs: Vec<(
        SubscriptionKey,
        crate::audio::AudioCaptureTarget,
        crate::audio::AudioCaptureConfig,
        FrameSharedFn<crate::audio::AudioCaptureFrame, M>,
    )>,
    #[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
    audio_capture_workers: HashMap<SubscriptionKey, AudioCaptureWorkerEntry>,

    #[cfg(any(feature = "hyprland-ipc", feature = "sway-ipc"))]
    pub(crate) compositor_subs: Vec<FrameSharedFn<crate::compositor::CompositorEvent, M>>,
    #[cfg(feature = "hyprland-ipc")]
    pub(crate) hyprland_subs: Vec<FrameSharedFn<crate::compositor::hyprland::HyprlandEvent, M>>,
    #[cfg(feature = "hyprland-ipc")]
    hyprland_listener: Option<(
        PathBuf,
        crate::compositor::hyprland::HyprlandListenerHandle,
        calloop::RegistrationToken,
    )>,

    #[cfg(feature = "sway-ipc")]
    pub(crate) sway_subs: Vec<FrameSharedFn<crate::compositor::sway::SwayEvent, M>>,
    #[cfg(feature = "sway-ipc")]
    sway_listener: Option<(
        PathBuf,
        crate::compositor::sway::SwayListenerHandle,
        calloop::RegistrationToken,
    )>,

    #[cfg(feature = "dbus")]
    pub(crate) dbus_signal_subs: Vec<(
        DbusSignalKey,
        FrameSharedFn<crate::dbus::DbusSignalEvent, M>,
    )>,
    #[cfg(feature = "dbus")]
    dbus_signal_workers: HashMap<DbusSignalKey, DbusSignalWorkerEntry>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_watch_name_subs: Vec<(
        DbusNameWatchKey,
        FrameSharedFn<crate::dbus::DbusNameOwnerEvent, M>,
    )>,
    #[cfg(feature = "dbus")]
    dbus_watch_name_workers: HashMap<DbusNameWatchKey, DbusNameWatchWorkerEntry>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_watch_properties_subs: Vec<(
        DbusPropertiesWatchKey,
        FrameSharedFn<crate::dbus::DbusPropertiesEvent, M>,
    )>,
    #[cfg(feature = "dbus")]
    dbus_watch_properties_workers: HashMap<DbusPropertiesWatchKey, DbusPropertiesWatchWorkerEntry>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_notifications:
        BroadcastSlot<crate::dbus::NotificationEvent, crate::dbus::NotificationServerWorker, M>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_tray: BroadcastSlot<crate::dbus::TrayEvent, crate::dbus::TrayWorker, M>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_power_profiles:
        BroadcastSlot<crate::dbus::PowerProfileSnapshot, crate::dbus::PowerProfilesWorker, M>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_network_manager:
        BroadcastSlot<crate::dbus::NetworkManagerSnapshot, crate::dbus::NetworkManagerWorker, M>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_upower:
        BroadcastSlot<crate::dbus::UPowerSnapshot, crate::dbus::ServiceWatchWorker, M>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_udisks:
        BroadcastSlot<crate::dbus::UDisksSnapshot, crate::dbus::ServiceWatchWorker, M>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_logind: BroadcastSlot<crate::dbus::LogindEvent, crate::dbus::LogindWorker, M>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_bluetooth:
        BroadcastSlot<crate::dbus::BluetoothSnapshot, crate::dbus::ServiceWatchWorker, M>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_bluetooth_agent:
        BroadcastSlot<crate::dbus::BluetoothAgentEvent, crate::dbus::BluetoothAgentWorker, M>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_modem:
        BroadcastSlot<crate::dbus::ModemSnapshot, crate::dbus::ServiceWatchWorker, M>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_screensaver:
        BroadcastSlot<crate::dbus::ScreenSaverSnapshot, crate::dbus::ServiceWatchWorker, M>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_screensaver_server:
        BroadcastSlot<crate::dbus::ScreenSaverServerEvent, crate::dbus::ScreenSaverServerWorker, M>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_geoclue:
        BroadcastSlot<crate::dbus::GeoClueSnapshot, crate::dbus::ServiceWatchWorker, M>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_portal_settings:
        BroadcastSlot<crate::dbus::PortalSettingsSnapshot, crate::dbus::ServiceWatchWorker, M>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_memory_monitor:
        BroadcastSlot<crate::dbus::LowMemoryEvent, crate::dbus::MemoryMonitorWorker, M>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_mpris: BroadcastSlot<crate::dbus::MprisEvent, crate::dbus::MprisWorker, M>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_action_results:
        BroadcastSlot<crate::dbus::DbusActionResult, crate::dbus::DbusActionResultWorker, M>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_nm_secret_agent:
        BroadcastSlot<crate::dbus::NmSecretAgentEvent, crate::dbus::NmSecretAgentWorker, M>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_iwd: BroadcastSlot<crate::dbus::IwdSnapshot, crate::dbus::IwdWorker, M>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_iwd_agent:
        BroadcastSlot<crate::dbus::IwdAgentEvent, crate::dbus::IwdAgentWorker, M>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_networkd:
        BroadcastSlot<crate::dbus::NetworkdSnapshot, crate::dbus::ServiceWatchWorker, M>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_sensors:
        BroadcastSlot<crate::dbus::SensorProxySnapshot, crate::dbus::SensorsWorker, M>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_polkit_agent:
        BroadcastSlot<crate::dbus::PolkitAgentEvent, crate::dbus::PolkitAgentWorker, M>,
    #[cfg(feature = "dbus")]
    polkit_agent_desired_options: Option<crate::dbus::PolkitAgentOptions>,
    #[cfg(feature = "dbus")]
    polkit_agent_active_options: Option<crate::dbus::PolkitAgentOptions>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_polkit_authority: BroadcastSlot<
        crate::dbus::PolkitAuthoritySnapshot,
        crate::dbus::worker::ServiceWatchWorker,
        M,
    >,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_systemd_user:
        BroadcastSlot<crate::dbus::SystemdUnitsSnapshot, crate::dbus::SystemdUnitsWorker, M>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_systemd_system:
        BroadcastSlot<crate::dbus::SystemdUnitsSnapshot, crate::dbus::SystemdUnitsWorker, M>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_timedate:
        BroadcastSlot<crate::dbus::TimedateSnapshot, crate::dbus::ServiceWatchWorker, M>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_hostname:
        BroadcastSlot<crate::dbus::HostnameSnapshot, crate::dbus::ServiceWatchWorker, M>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_locale:
        BroadcastSlot<crate::dbus::LocaleSnapshot, crate::dbus::ServiceWatchWorker, M>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_accounts:
        BroadcastSlot<crate::dbus::AccountsSnapshot, crate::dbus::ServiceWatchWorker, M>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_fprint_verify:
        BroadcastSlot<crate::dbus::FprintEvent, crate::dbus::FprintVerifyWorker, M>,
    #[cfg(feature = "dbus")]
    dbus_fprint_verify_options: Option<crate::dbus::FprintVerifyOptions>,
    #[cfg(feature = "dbus")]
    dbus_fprint_verify_active: Option<crate::dbus::FprintVerifyOptions>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_fprint_enroll:
        BroadcastSlot<crate::dbus::FprintEnrollEvent, crate::dbus::FprintEnrollWorker, M>,
    #[cfg(feature = "dbus")]
    dbus_fprint_enroll_options: Option<crate::dbus::FprintEnrollOptions>,
    #[cfg(feature = "dbus")]
    dbus_fprint_enroll_active: Option<crate::dbus::FprintEnrollOptions>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_gamemode:
        BroadcastSlot<crate::dbus::GameModeSnapshot, crate::dbus::ServiceWatchWorker, M>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_fwupd:
        BroadcastSlot<crate::dbus::FwupdSnapshot, crate::dbus::ServiceWatchWorker, M>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_cups: BroadcastSlot<crate::dbus::CupsEvent, crate::dbus::CupsWorker, M>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_kdeconnect:
        BroadcastSlot<crate::dbus::KdeConnectSnapshot, crate::dbus::ServiceWatchWorker, M>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_colord:
        BroadcastSlot<crate::dbus::ColordSnapshot, crate::dbus::ServiceWatchWorker, M>,
    #[cfg(feature = "global-shortcuts")]
    pub(crate) global_shortcut_subs: Vec<GlobalShortcutSub<M>>,
    #[cfg(feature = "global-shortcuts")]
    global_shortcut_workers: HashMap<SubscriptionKey, GlobalShortcutWorkerEntry>,

    #[cfg(feature = "pam")]
    pub(crate) pam_auth: BroadcastSlot<crate::pam::PamEvent, crate::pam::PamAuthWorker, M>,
    #[cfg(feature = "pam")]
    pam_auth_desired: Option<(crate::pam::PamAuthOptions, Option<waywi_core::SecretString>)>,
    #[cfg(feature = "pam")]
    pam_auth_active: Option<crate::pam::PamAuthOptions>,

    #[cfg(feature = "control-ipc")]
    pub(crate) control_signal_subs: Vec<(crate::control::Signal, M)>,
    #[cfg(feature = "control-ipc")]
    signal_source_token: Option<calloop::RegistrationToken>,
    #[cfg(feature = "control-ipc")]
    pub(crate) control_socket_subs:
        Vec<(PathBuf, FrameSharedFn<crate::control::ControlRequest, M>)>,
    #[cfg(feature = "control-ipc")]
    control_sockets: HashMap<PathBuf, crate::control::ControlSocketRegistration>,
}

impl<M: Clone + 'static> SubscriptionManager<M> {
    pub(crate) fn new() -> Self {
        Self {
            animation_frame_subs: Vec::new(),
            capabilities_subs: Vec::new(),
            keyboard_layout_subs: Vec::new(),
            file_watch_subs: Vec::new(),
            file_watcher: None,
            last_watched_paths: Vec::new(),
            #[cfg(feature = "session-lock")]
            session_lock_subs: Vec::new(),
            #[cfg(feature = "screencopy")]
            capture_stream_subs: Vec::new(),
            #[cfg(feature = "output-power")]
            output_power_subs: Vec::new(),
            #[cfg(feature = "foreign-toplevel")]
            foreign_toplevel_subs: Vec::new(),
            #[cfg(feature = "ext-workspace")]
            ext_workspace_subs: Vec::new(),
            #[cfg(feature = "input-method")]
            input_method_subs: Vec::new(),
            #[cfg(feature = "idle-notify")]
            idle_subs: Vec::new(),
            #[cfg(feature = "idle-notify")]
            idle_watches: Vec::new(),
            #[cfg(feature = "clipboard")]
            clipboard_subs: Vec::new(),
            #[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
            audio_snapshot_subs: Vec::new(),
            #[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
            audio_event_subs: Vec::new(),
            #[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
            audio_capture_subs: Vec::new(),
            #[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
            audio_capture_workers: HashMap::new(),
            #[cfg(any(feature = "hyprland-ipc", feature = "sway-ipc"))]
            compositor_subs: Vec::new(),
            #[cfg(feature = "hyprland-ipc")]
            hyprland_subs: Vec::new(),
            #[cfg(feature = "hyprland-ipc")]
            hyprland_listener: None,
            #[cfg(feature = "sway-ipc")]
            sway_subs: Vec::new(),
            #[cfg(feature = "sway-ipc")]
            sway_listener: None,
            #[cfg(feature = "dbus")]
            dbus_signal_subs: Vec::new(),
            #[cfg(feature = "dbus")]
            dbus_signal_workers: HashMap::new(),
            #[cfg(feature = "dbus")]
            dbus_watch_name_subs: Vec::new(),
            #[cfg(feature = "dbus")]
            dbus_watch_name_workers: HashMap::new(),
            #[cfg(feature = "dbus")]
            dbus_watch_properties_subs: Vec::new(),
            #[cfg(feature = "dbus")]
            dbus_watch_properties_workers: HashMap::new(),
            #[cfg(feature = "dbus")]
            dbus_notifications: BroadcastSlot::new(),
            #[cfg(feature = "dbus")]
            dbus_tray: BroadcastSlot::new(),
            #[cfg(feature = "dbus")]
            dbus_power_profiles: BroadcastSlot::new(),
            #[cfg(feature = "dbus")]
            dbus_network_manager: BroadcastSlot::new(),
            #[cfg(feature = "dbus")]
            dbus_upower: BroadcastSlot::new(),
            #[cfg(feature = "dbus")]
            dbus_udisks: BroadcastSlot::new(),
            #[cfg(feature = "dbus")]
            dbus_logind: BroadcastSlot::new(),
            #[cfg(feature = "dbus")]
            dbus_bluetooth: BroadcastSlot::new(),
            #[cfg(feature = "dbus")]
            dbus_bluetooth_agent: BroadcastSlot::new(),
            #[cfg(feature = "dbus")]
            dbus_modem: BroadcastSlot::new(),
            #[cfg(feature = "dbus")]
            dbus_screensaver: BroadcastSlot::new(),
            #[cfg(feature = "dbus")]
            dbus_screensaver_server: BroadcastSlot::new(),
            #[cfg(feature = "dbus")]
            dbus_geoclue: BroadcastSlot::new(),
            #[cfg(feature = "dbus")]
            dbus_portal_settings: BroadcastSlot::new(),
            #[cfg(feature = "dbus")]
            dbus_memory_monitor: BroadcastSlot::new(),
            #[cfg(feature = "dbus")]
            dbus_mpris: BroadcastSlot::new(),
            #[cfg(feature = "dbus")]
            dbus_action_results: BroadcastSlot::new(),
            #[cfg(feature = "dbus")]
            dbus_nm_secret_agent: BroadcastSlot::new(),
            #[cfg(feature = "dbus")]
            dbus_iwd: BroadcastSlot::new(),
            #[cfg(feature = "dbus")]
            dbus_iwd_agent: BroadcastSlot::new(),
            #[cfg(feature = "dbus")]
            dbus_networkd: BroadcastSlot::new(),
            #[cfg(feature = "dbus")]
            dbus_sensors: BroadcastSlot::new(),
            #[cfg(feature = "dbus")]
            dbus_polkit_agent: BroadcastSlot::new(),
            #[cfg(feature = "dbus")]
            polkit_agent_desired_options: None,
            #[cfg(feature = "dbus")]
            polkit_agent_active_options: None,
            #[cfg(feature = "dbus")]
            dbus_polkit_authority: BroadcastSlot::new(),
            #[cfg(feature = "dbus")]
            dbus_systemd_user: BroadcastSlot::new(),
            #[cfg(feature = "dbus")]
            dbus_systemd_system: BroadcastSlot::new(),
            #[cfg(feature = "dbus")]
            dbus_timedate: BroadcastSlot::new(),
            #[cfg(feature = "dbus")]
            dbus_hostname: BroadcastSlot::new(),
            #[cfg(feature = "dbus")]
            dbus_locale: BroadcastSlot::new(),
            #[cfg(feature = "dbus")]
            dbus_accounts: BroadcastSlot::new(),
            #[cfg(feature = "dbus")]
            dbus_fprint_verify: BroadcastSlot::new(),
            #[cfg(feature = "dbus")]
            dbus_fprint_verify_options: None,
            #[cfg(feature = "dbus")]
            dbus_fprint_verify_active: None,
            #[cfg(feature = "dbus")]
            dbus_fprint_enroll: BroadcastSlot::new(),
            #[cfg(feature = "dbus")]
            dbus_fprint_enroll_options: None,
            #[cfg(feature = "dbus")]
            dbus_fprint_enroll_active: None,
            #[cfg(feature = "dbus")]
            dbus_gamemode: BroadcastSlot::new(),
            #[cfg(feature = "dbus")]
            dbus_fwupd: BroadcastSlot::new(),
            #[cfg(feature = "dbus")]
            dbus_cups: BroadcastSlot::new(),
            #[cfg(feature = "dbus")]
            dbus_kdeconnect: BroadcastSlot::new(),
            #[cfg(feature = "dbus")]
            dbus_colord: BroadcastSlot::new(),
            #[cfg(feature = "global-shortcuts")]
            global_shortcut_subs: Vec::new(),
            #[cfg(feature = "global-shortcuts")]
            global_shortcut_workers: HashMap::new(),
            #[cfg(feature = "pam")]
            pam_auth: BroadcastSlot::new(),
            #[cfg(feature = "pam")]
            pam_auth_desired: None,
            #[cfg(feature = "pam")]
            pam_auth_active: None,
            #[cfg(feature = "control-ipc")]
            control_signal_subs: Vec::new(),
            #[cfg(feature = "control-ipc")]
            signal_source_token: None,
            #[cfg(feature = "control-ipc")]
            control_socket_subs: Vec::new(),
            #[cfg(feature = "control-ipc")]
            control_sockets: HashMap::new(),
        }
    }

    pub(crate) fn sync(
        &mut self,
        specs: &[&SubscriptionSpec<M>],
        loop_handle: &LoopHandle<'static, WaylandState>,
        inbox: &Rc<RefCell<LoopInbox<M>>>,
        clients: SubscriptionClients<'_>,
    ) {
        let _ = (loop_handle, inbox, &clients);
        #[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
        let audio_client = clients.audio;
        #[cfg(feature = "hyprland-ipc")]
        let hyprland_client = clients.hyprland;
        #[cfg(feature = "sway-ipc")]
        let sway_client = clients.sway;
        #[cfg(feature = "dbus")]
        let dbus_client = clients.dbus;
        #[cfg(feature = "pam")]
        let pam_client = clients.pam;

        self.animation_frame_subs.clear();
        self.capabilities_subs.clear();
        self.keyboard_layout_subs.clear();
        self.file_watch_subs.clear();
        #[cfg(feature = "session-lock")]
        self.session_lock_subs.clear();
        #[cfg(feature = "screencopy")]
        self.capture_stream_subs.clear();
        #[cfg(feature = "output-power")]
        self.output_power_subs.clear();
        #[cfg(feature = "foreign-toplevel")]
        self.foreign_toplevel_subs.clear();
        #[cfg(feature = "ext-workspace")]
        self.ext_workspace_subs.clear();
        #[cfg(feature = "input-method")]
        self.input_method_subs.clear();
        #[cfg(feature = "idle-notify")]
        {
            self.idle_subs.clear();
            self.idle_watches.clear();
        }
        #[cfg(feature = "clipboard")]
        self.clipboard_subs.clear();
        #[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
        {
            self.audio_snapshot_subs.clear();
            self.audio_event_subs.clear();
            self.audio_capture_subs.clear();
        }
        #[cfg(any(feature = "hyprland-ipc", feature = "sway-ipc"))]
        self.compositor_subs.clear();
        #[cfg(feature = "hyprland-ipc")]
        self.hyprland_subs.clear();
        #[cfg(feature = "sway-ipc")]
        self.sway_subs.clear();
        #[cfg(feature = "dbus")]
        {
            self.dbus_signal_subs.clear();
            self.dbus_watch_name_subs.clear();
            self.dbus_watch_properties_subs.clear();
            self.dbus_notifications.clear_subs();
            self.dbus_tray.clear_subs();
            self.dbus_power_profiles.clear_subs();
            self.dbus_network_manager.clear_subs();
            self.dbus_upower.clear_subs();
            self.dbus_udisks.clear_subs();
            self.dbus_logind.clear_subs();
            self.dbus_bluetooth.clear_subs();
            self.dbus_bluetooth_agent.clear_subs();
            self.dbus_modem.clear_subs();
            self.dbus_screensaver.clear_subs();
            self.dbus_screensaver_server.clear_subs();
            self.dbus_geoclue.clear_subs();
            self.dbus_portal_settings.clear_subs();
            self.dbus_memory_monitor.clear_subs();
            self.dbus_mpris.clear_subs();
            self.dbus_action_results.clear_subs();
            self.dbus_nm_secret_agent.clear_subs();
            self.dbus_iwd.clear_subs();
            self.dbus_iwd_agent.clear_subs();
            self.dbus_networkd.clear_subs();
            self.dbus_sensors.clear_subs();
            self.dbus_polkit_agent.clear_subs();
            self.polkit_agent_desired_options = None;
            self.dbus_polkit_authority.clear_subs();
            self.dbus_systemd_user.clear_subs();
            self.dbus_systemd_system.clear_subs();
            self.dbus_timedate.clear_subs();
            self.dbus_hostname.clear_subs();
            self.dbus_locale.clear_subs();
            self.dbus_accounts.clear_subs();
            self.dbus_fprint_verify.clear_subs();
            self.dbus_fprint_verify_options = None;
            self.dbus_fprint_enroll.clear_subs();
            self.dbus_fprint_enroll_options = None;
            self.dbus_gamemode.clear_subs();
            self.dbus_fwupd.clear_subs();
            self.dbus_cups.clear_subs();
            self.dbus_kdeconnect.clear_subs();
            self.dbus_colord.clear_subs();
        }
        #[cfg(feature = "global-shortcuts")]
        self.global_shortcut_subs.clear();
        #[cfg(feature = "pam")]
        {
            self.pam_auth.clear_subs();
            self.pam_auth_desired = None;
        }
        #[cfg(feature = "control-ipc")]
        {
            self.control_signal_subs.clear();
            self.control_socket_subs.clear();
        }

        for spec in specs {
            match spec {
                SubscriptionSpec::AnimationFrame { map, .. } => {
                    self.animation_frame_subs.push(map.clone());
                }
                SubscriptionSpec::Capabilities { map } => {
                    self.capabilities_subs.push(map.clone());
                }
                SubscriptionSpec::KeyboardLayout { map } => {
                    self.keyboard_layout_subs.push(map.clone());
                }
                SubscriptionSpec::FileWatch { paths, map, .. } => {
                    self.file_watch_subs.push((paths.clone(), map.clone()));
                }
                #[cfg(feature = "session-lock")]
                SubscriptionSpec::SessionLock { map } => {
                    self.session_lock_subs.push(map.clone());
                }
                #[cfg(feature = "screencopy")]
                SubscriptionSpec::ScreencopyStream(spec) => {
                    self.capture_stream_subs.push((
                        spec.key,
                        spec.target.clone(),
                        spec.config,
                        spec.map.clone(),
                    ));
                }
                #[cfg(feature = "output-power")]
                SubscriptionSpec::OutputPower { map } => {
                    self.output_power_subs.push(map.clone());
                }
                #[cfg(feature = "foreign-toplevel")]
                SubscriptionSpec::ForeignToplevel { map } => {
                    self.foreign_toplevel_subs.push(map.clone());
                }
                #[cfg(feature = "ext-workspace")]
                SubscriptionSpec::ExtWorkspace { map } => {
                    self.ext_workspace_subs.push(map.clone());
                }
                #[cfg(feature = "input-method")]
                SubscriptionSpec::InputMethod { map } => {
                    self.input_method_subs.push(map.clone());
                }
                #[cfg(feature = "idle-notify")]
                SubscriptionSpec::IdleNotify {
                    timeout,
                    input_only,
                    map,
                    ..
                } => {
                    self.idle_subs.push((*timeout, *input_only, map.clone()));
                    if !self.idle_watches.contains(&(*timeout, *input_only)) {
                        self.idle_watches.push((*timeout, *input_only));
                    }
                }
                #[cfg(feature = "clipboard")]
                SubscriptionSpec::Clipboard {
                    selection,
                    sensitive_policy,
                    map,
                    ..
                } => {
                    self.clipboard_subs
                        .push((*selection, *sensitive_policy, map.clone()));
                }
                #[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
                SubscriptionSpec::AudioSnapshot { map } => {
                    self.audio_snapshot_subs.push(map.clone());
                }
                #[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
                SubscriptionSpec::AudioEvent { map } => {
                    self.audio_event_subs.push(map.clone());
                }
                #[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
                SubscriptionSpec::AudioCapture(spec) => {
                    self.audio_capture_subs.push((
                        spec.key,
                        spec.target.clone(),
                        spec.config,
                        spec.map.clone(),
                    ));
                }
                #[cfg(feature = "hyprland-ipc")]
                SubscriptionSpec::HyprlandEvent { map } => {
                    self.hyprland_subs.push(map.clone());
                }
                #[cfg(feature = "sway-ipc")]
                SubscriptionSpec::SwayEvent { map } => {
                    self.sway_subs.push(map.clone());
                }
                #[cfg(any(feature = "hyprland-ipc", feature = "sway-ipc"))]
                SubscriptionSpec::CompositorEvent { map } => {
                    self.compositor_subs.push(map.clone());
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusSignal(spec) => {
                    self.dbus_signal_subs
                        .push((spec.filter.clone(), spec.map.clone()));
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusWatchName(spec) => {
                    self.dbus_watch_name_subs
                        .push(((spec.bus, spec.name.clone()), spec.map.clone()));
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusWatchProperties(spec) => {
                    self.dbus_watch_properties_subs.push((
                        (
                            spec.bus,
                            spec.destination.clone(),
                            spec.path.clone(),
                            spec.interface.clone(),
                        ),
                        spec.map.clone(),
                    ));
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusNotifications { capabilities, map } => {
                    if let Some(caps) = capabilities {
                        dbus_client.notifications().set_capabilities(*caps);
                    }
                    self.dbus_notifications.subs.push(map.clone());
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusTray { map } => {
                    self.dbus_tray.subs.push(map.clone());
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusPowerProfiles { map } => {
                    self.dbus_power_profiles.subs.push(map.clone());
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusNetworkManager { map } => {
                    self.dbus_network_manager.subs.push(map.clone());
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusUPower { map } => {
                    self.dbus_upower.subs.push(map.clone());
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusUDisks { map } => {
                    self.dbus_udisks.subs.push(map.clone());
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusLogind { map } => {
                    self.dbus_logind.subs.push(map.clone());
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusBluetooth { map } => {
                    self.dbus_bluetooth.subs.push(map.clone());
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusBluetoothAgent { map } => {
                    self.dbus_bluetooth_agent.subs.push(map.clone());
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusModem { map } => {
                    self.dbus_modem.subs.push(map.clone());
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusScreenSaver { map } => {
                    self.dbus_screensaver.subs.push(map.clone());
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusScreenSaverServer { map } => {
                    self.dbus_screensaver_server.subs.push(map.clone());
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusGeoClue { map } => {
                    self.dbus_geoclue.subs.push(map.clone());
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusPortalSettings { map } => {
                    self.dbus_portal_settings.subs.push(map.clone());
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusMemoryMonitor { map } => {
                    self.dbus_memory_monitor.subs.push(map.clone());
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusMpris { map } => {
                    self.dbus_mpris.subs.push(map.clone());
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusActionResults { map } => {
                    self.dbus_action_results.subs.push(map.clone());
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusNmSecretAgent { map } => {
                    self.dbus_nm_secret_agent.subs.push(map.clone());
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusIwd { map } => {
                    self.dbus_iwd.subs.push(map.clone());
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusIwdAgent { map } => {
                    self.dbus_iwd_agent.subs.push(map.clone());
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusNetworkd { map } => {
                    self.dbus_networkd.subs.push(map.clone());
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusSensors { map } => {
                    self.dbus_sensors.subs.push(map.clone());
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusPolkitAgent(spec) => {
                    if self.polkit_agent_desired_options.is_none() {
                        self.polkit_agent_desired_options = Some(spec.options.clone());
                    }
                    self.dbus_polkit_agent.subs.push(spec.map.clone());
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusPolkitAuthority { map } => {
                    self.dbus_polkit_authority.subs.push(map.clone());
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusSystemdUnits { bus, map } => match bus {
                    crate::dbus::DbusBus::Session => self.dbus_systemd_user.subs.push(map.clone()),
                    crate::dbus::DbusBus::System => self.dbus_systemd_system.subs.push(map.clone()),
                },
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusTimedate { map } => {
                    self.dbus_timedate.subs.push(map.clone());
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusHostname { map } => {
                    self.dbus_hostname.subs.push(map.clone());
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusLocale { map } => {
                    self.dbus_locale.subs.push(map.clone());
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusAccounts { map } => {
                    self.dbus_accounts.subs.push(map.clone());
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusFprintVerify(spec) => {
                    if self.dbus_fprint_verify_options.is_none() {
                        self.dbus_fprint_verify_options = Some(spec.options.clone());
                    }
                    self.dbus_fprint_verify.subs.push(spec.map.clone());
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusFprintEnroll(spec) => {
                    if self.dbus_fprint_enroll_options.is_none() {
                        self.dbus_fprint_enroll_options = Some(spec.options.clone());
                    }
                    self.dbus_fprint_enroll.subs.push(spec.map.clone());
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusGameMode { map } => {
                    self.dbus_gamemode.subs.push(map.clone());
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusFwupd { map } => {
                    self.dbus_fwupd.subs.push(map.clone());
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusCups { map } => {
                    self.dbus_cups.subs.push(map.clone());
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusKdeConnect { map } => {
                    self.dbus_kdeconnect.subs.push(map.clone());
                }
                #[cfg(feature = "dbus")]
                SubscriptionSpec::DbusColord { map } => {
                    self.dbus_colord.subs.push(map.clone());
                }
                #[cfg(feature = "global-shortcuts")]
                SubscriptionSpec::GlobalShortcuts(spec) => {
                    self.global_shortcut_subs.push((
                        spec.key,
                        spec.app_id.clone(),
                        spec.shortcuts.clone(),
                        spec.map.clone(),
                    ));
                }
                #[cfg(feature = "pam")]
                SubscriptionSpec::PamAuth(spec) => {
                    if self.pam_auth_desired.is_none() {
                        self.pam_auth_desired =
                            Some((spec.options.clone(), spec.initial_response.clone()));
                    }
                    self.pam_auth.subs.push(spec.map.clone());
                }
                #[cfg(feature = "control-ipc")]
                SubscriptionSpec::ControlSignal { signal, msg, .. } => {
                    self.control_signal_subs.push((*signal, msg.clone()));
                }
                #[cfg(feature = "control-ipc")]
                SubscriptionSpec::ControlSocket { path, map, .. } => {
                    let effective = if let Some(ov) = clients.control_socket_override {
                        ov.to_path_buf()
                    } else if path.as_os_str().is_empty() {
                        crate::control::resolve_socket_path(std::path::Path::new(clients.app_name))
                    } else {
                        path.clone()
                    };
                    self.control_socket_subs.push((effective, map.clone()));
                }
                _ => {}
            }
        }

        #[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
        {
            if !self.audio_snapshot_subs.is_empty() || !self.audio_event_subs.is_empty() {
                let _ = audio_client.ensure_started();
            } else {
                audio_client.stop_if_idle();
            }

            if !self.audio_capture_subs.is_empty() || !self.audio_capture_workers.is_empty() {
                let desired: HashSet<SubscriptionKey> = self
                    .audio_capture_subs
                    .iter()
                    .map(|(k, _, _, _)| *k)
                    .collect();
                let existing: Vec<SubscriptionKey> =
                    self.audio_capture_workers.keys().copied().collect();
                for key in existing {
                    if !desired.contains(&key)
                        && let Some(entry) = self.audio_capture_workers.remove(&key)
                    {
                        drop(entry.worker);
                        loop_handle.remove(entry.token);
                    }
                }
                for (key, target, config, _) in &self.audio_capture_subs {
                    let cfg_key = config.eq_key();
                    let needs_restart = self
                        .audio_capture_workers
                        .get(key)
                        .is_some_and(|entry| entry.target != *target || entry.cfg_key != cfg_key);
                    if needs_restart && let Some(entry) = self.audio_capture_workers.remove(key) {
                        drop(entry.worker);
                        loop_handle.remove(entry.token);
                    }
                    if !self.audio_capture_workers.contains_key(key) {
                        let (tx, rx) = calloop_channel::channel();
                        let inbox_cl = Rc::clone(inbox);
                        let k_for_cb = *key;
                        if let Ok(token) = loop_handle.insert_source(rx, move |evt, _, _| {
                            if let calloop_channel::Event::Msg(frame) = evt {
                                let mut guard = inbox_cl.borrow_mut();
                                // Coalesce stale buffered capture frames for the same key so UI
                                // always sees the latest audio meter/spectrum without falling behind.
                                if let Some(pos) = guard
                                    .audio_capture_frames
                                    .iter()
                                    .position(|(k, _)| *k == k_for_cb)
                                {
                                    guard.audio_capture_frames[pos].1 = frame;
                                } else {
                                    guard.audio_capture_frames.push_back((k_for_cb, frame));
                                }
                            }
                        }) {
                            let worker = crate::audio::capture::AudioCaptureWorker::spawn(
                                target.clone(),
                                *config,
                                tx,
                            );
                            self.audio_capture_workers.insert(
                                *key,
                                AudioCaptureWorkerEntry {
                                    target: target.clone(),
                                    cfg_key,
                                    worker,
                                    token,
                                },
                            );
                        }
                    }
                }
            }
        }

        #[cfg(feature = "hyprland-ipc")]
        let hyprland_active_for_compositor = hyprland_client.is_some();
        #[cfg(not(feature = "hyprland-ipc"))]
        let hyprland_active_for_compositor = false;
        let _ = hyprland_active_for_compositor;

        #[cfg(feature = "hyprland-ipc")]
        {
            let want_hyprland = !self.hyprland_subs.is_empty()
                || (hyprland_active_for_compositor && !self.compositor_subs.is_empty());
            if want_hyprland {
                if self.hyprland_listener.is_none()
                    && let Some(client) = hyprland_client
                {
                    let sock = client.sockets().event_socket.clone();
                    let (tx, rx) = calloop_channel::channel();
                    let inbox_cl = Rc::clone(inbox);
                    if let Ok(token) = loop_handle.insert_source(rx, move |evt, _, _| {
                        if let calloop_channel::Event::Msg(e) = evt {
                            inbox_cl.borrow_mut().hyprland_events.push_back(e);
                        }
                    }) {
                        let handle = crate::compositor::hyprland::HyprlandListenerHandle::spawn(
                            sock.clone(),
                            tx,
                        );
                        self.hyprland_listener = Some((sock, handle, token));
                    }
                }
            } else if let Some((_, handle, token)) = self.hyprland_listener.take() {
                drop(handle);
                loop_handle.remove(token);
            }
        }

        #[cfg(feature = "sway-ipc")]
        {
            let want_sway = !self.sway_subs.is_empty()
                || (!hyprland_active_for_compositor
                    && sway_client.is_some()
                    && !self.compositor_subs.is_empty());
            if want_sway {
                if self.sway_listener.is_none()
                    && let Some(client) = sway_client
                {
                    let sock = client.socket_path().to_path_buf();
                    let (tx, rx) = calloop_channel::channel();
                    let inbox_cl = Rc::clone(inbox);
                    if let Ok(token) = loop_handle.insert_source(rx, move |evt, _, _| {
                        if let calloop_channel::Event::Msg(e) = evt {
                            inbox_cl.borrow_mut().sway_events.push_back(e);
                        }
                    }) {
                        let handle =
                            crate::compositor::sway::SwayListenerHandle::spawn(sock.clone(), tx);
                        self.sway_listener = Some((sock, handle, token));
                    }
                }
            } else if let Some((_, handle, token)) = self.sway_listener.take() {
                drop(handle);
                loop_handle.remove(token);
            }
        }

        #[cfg(feature = "dbus")]
        self.sync_dbus(loop_handle, inbox, dbus_client);

        #[cfg(feature = "pam")]
        {
            let desired_opts = self.pam_auth_desired.as_ref().map(|(o, _)| o.clone());
            if self.pam_auth_active != desired_opts {
                self.pam_auth.cleanup(loop_handle);
                self.pam_auth_active = None;
            }
            if let Some((opts, initial_resp)) = self.pam_auth_desired.take() {
                let active_opts = opts.clone();
                self.pam_auth.sync_worker_lazy(
                    loop_handle,
                    || |_| {},
                    |tx| pam_client.spawn_auth_worker(opts, initial_resp, tx),
                );
                self.pam_auth_active = Some(active_opts);
            } else {
                self.pam_auth.cleanup(loop_handle);
            }
        }

        #[cfg(feature = "global-shortcuts")]
        if !self.global_shortcut_subs.is_empty() || !self.global_shortcut_workers.is_empty() {
            let desired: HashSet<SubscriptionKey> = self
                .global_shortcut_subs
                .iter()
                .map(|(k, _, _, _)| *k)
                .collect();
            let existing: Vec<SubscriptionKey> =
                self.global_shortcut_workers.keys().copied().collect();
            for key in existing {
                if !desired.contains(&key)
                    && let Some(entry) = self.global_shortcut_workers.remove(&key)
                {
                    drop(entry.worker);
                    loop_handle.remove(entry.token);
                }
            }
            for (key, app_id, shortcuts, _) in &self.global_shortcut_subs {
                let needs_restart = self
                    .global_shortcut_workers
                    .get(key)
                    .is_some_and(|e| e.app_id != *app_id || e.shortcuts != *shortcuts);
                if needs_restart && let Some(old) = self.global_shortcut_workers.remove(key) {
                    drop(old.worker);
                    loop_handle.remove(old.token);
                }
                if !self.global_shortcut_workers.contains_key(key) {
                    let (tx, rx) = calloop_channel::channel();
                    let inbox_cl = Rc::clone(inbox);
                    let k_for_cb = *key;
                    if let Ok(token) = loop_handle.insert_source(rx, move |evt, _, _| {
                        if let calloop_channel::Event::Msg(ev) = evt {
                            inbox_cl
                                .borrow_mut()
                                .global_shortcut_events
                                .push_back((k_for_cb, ev));
                        }
                    }) {
                        let worker = crate::dbus::GlobalShortcutsWorker::spawn(
                            app_id.clone(),
                            shortcuts.clone(),
                            tx,
                            dbus_client.shared_bus(crate::dbus::DbusBus::Session),
                        );
                        self.global_shortcut_workers.insert(
                            *key,
                            GlobalShortcutWorkerEntry {
                                app_id: app_id.clone(),
                                shortcuts: shortcuts.clone(),
                                worker,
                                token,
                            },
                        );
                    }
                }
            }
        }

        self.sync_file_watch(loop_handle, inbox);

        #[cfg(feature = "control-ipc")]
        self.sync_control(loop_handle, inbox);
    }

    fn sync_file_watch(
        &mut self,
        loop_handle: &LoopHandle<'static, WaylandState>,
        inbox: &Rc<RefCell<LoopInbox<M>>>,
    ) {
        if self.file_watch_subs.is_empty() {
            if let Some(reg) = self.file_watcher.take() {
                reg.remove(loop_handle);
            }
            self.last_watched_paths.clear();
            return;
        }
        let mut seen: std::collections::HashSet<&std::path::Path> =
            std::collections::HashSet::new();
        let mut all_paths: Vec<PathBuf> = Vec::new();
        for (paths, _) in &self.file_watch_subs {
            for p in paths {
                if seen.insert(p.as_path()) {
                    all_paths.push(p.clone());
                }
            }
        }
        let just_created = if self.file_watcher.is_none() {
            let inbox_cl = Rc::clone(inbox);
            if let Ok(reg) =
                crate::system::watch::InotifyRegistration::register(loop_handle, move |events| {
                    inbox_cl.borrow_mut().file_watch_events.extend(events);
                })
            {
                self.file_watcher = Some(reg);
                true
            } else {
                false
            }
        } else {
            false
        };
        if (just_created || self.last_watched_paths != all_paths)
            && let Some(reg) = &self.file_watcher
        {
            reg.sync_paths(&all_paths);
            self.last_watched_paths = all_paths;
        }
    }

    #[cfg(feature = "dbus")]
    fn sync_dbus(
        &mut self,
        loop_handle: &LoopHandle<'static, WaylandState>,
        inbox: &Rc<RefCell<LoopInbox<M>>>,
        dbus_client: &crate::dbus::DbusClient,
    ) {
        if !self.dbus_signal_subs.is_empty() || !self.dbus_signal_workers.is_empty() {
            let desired: HashSet<_> = self
                .dbus_signal_subs
                .iter()
                .map(|(k, _)| k.clone())
                .collect();
            let existing: Vec<_> = self.dbus_signal_workers.keys().cloned().collect();
            for key in existing {
                if !desired.contains(&key)
                    && let Some((worker, token)) = self.dbus_signal_workers.remove(&key)
                {
                    drop(worker);
                    loop_handle.remove(token);
                }
            }
            for key in desired {
                if let std::collections::hash_map::Entry::Vacant(entry) =
                    self.dbus_signal_workers.entry(key)
                {
                    let filter = entry.key().clone();
                    let bus = filter.bus;
                    let (tx, rx) = calloop_channel::channel();
                    let inbox_cl = Rc::clone(inbox);
                    let k_for_cb = entry.key().clone();
                    if let Ok(token) = loop_handle.insert_source(rx, move |evt, _, _| {
                        if let calloop_channel::Event::Msg(ev) = evt {
                            inbox_cl
                                .borrow_mut()
                                .dbus_signal_events
                                .push_back((k_for_cb.clone(), ev));
                        }
                    }) {
                        let worker = crate::dbus::DbusSignalWorker::spawn(
                            filter,
                            tx,
                            dbus_client.shared_bus(bus),
                        );
                        entry.insert((worker, token));
                    }
                }
            }
        }

        if !self.dbus_watch_name_subs.is_empty() || !self.dbus_watch_name_workers.is_empty() {
            let desired: HashSet<_> = self
                .dbus_watch_name_subs
                .iter()
                .map(|(k, _)| k.clone())
                .collect();
            let existing: Vec<_> = self.dbus_watch_name_workers.keys().cloned().collect();
            for key in existing {
                if !desired.contains(&key)
                    && let Some((worker, token)) = self.dbus_watch_name_workers.remove(&key)
                {
                    drop(worker);
                    loop_handle.remove(token);
                }
            }
            for key in desired {
                if let std::collections::hash_map::Entry::Vacant(entry) =
                    self.dbus_watch_name_workers.entry(key)
                {
                    let (bus, name) = entry.key().clone();
                    let (tx, rx) = calloop_channel::channel();
                    let inbox_cl = Rc::clone(inbox);
                    let k_for_cb = entry.key().clone();
                    if let Ok(token) = loop_handle.insert_source(rx, move |evt, _, _| {
                        if let calloop_channel::Event::Msg(ev) = evt {
                            inbox_cl
                                .borrow_mut()
                                .dbus_watch_name_events
                                .push_back((k_for_cb.clone(), ev));
                        }
                    }) {
                        let worker = crate::dbus::DbusNameWatchWorker::spawn(
                            bus,
                            name,
                            tx,
                            dbus_client.shared_bus(bus),
                        );
                        entry.insert((worker, token));
                    }
                }
            }
        }

        if !self.dbus_watch_properties_subs.is_empty()
            || !self.dbus_watch_properties_workers.is_empty()
        {
            let desired: HashSet<_> = self
                .dbus_watch_properties_subs
                .iter()
                .map(|(k, _)| k.clone())
                .collect();
            let existing: Vec<_> = self.dbus_watch_properties_workers.keys().cloned().collect();
            for key in existing {
                if !desired.contains(&key)
                    && let Some((worker, token)) = self.dbus_watch_properties_workers.remove(&key)
                {
                    drop(worker);
                    loop_handle.remove(token);
                }
            }
            for key in desired {
                if let std::collections::hash_map::Entry::Vacant(entry) =
                    self.dbus_watch_properties_workers.entry(key)
                {
                    let (bus, destination, path, interface) = entry.key().clone();
                    let (tx, rx) = calloop_channel::channel();
                    let inbox_cl = Rc::clone(inbox);
                    let k_for_cb = entry.key().clone();
                    if let Ok(token) = loop_handle.insert_source(rx, move |evt, _, _| {
                        if let calloop_channel::Event::Msg(ev) = evt {
                            inbox_cl
                                .borrow_mut()
                                .dbus_watch_properties_events
                                .push_back((k_for_cb.clone(), ev));
                        }
                    }) {
                        let worker = crate::dbus::DbusPropertiesWatchWorker::spawn(
                            bus,
                            destination,
                            path,
                            interface,
                            tx,
                            dbus_client.shared_bus(bus),
                        );
                        entry.insert((worker, token));
                    }
                }
            }
        }

        let sys_bus = dbus_client.shared_bus(crate::dbus::DbusBus::System);
        let sess_bus = dbus_client.shared_bus(crate::dbus::DbusBus::Session);
        let cache_enabled = dbus_client.cache_enabled();

        macro_rules! sync_cached_shared {
            ($slot:expr, $bus:expr, $cache_field:ident, $spawn:expr) => {
                if $slot.sync_shared_worker_lazy(
                    loop_handle,
                    &$bus,
                    || {
                        let cache = std::sync::Arc::clone(&dbus_client.cache);
                        move |ev| {
                            if cache_enabled && let Ok(mut g) = cache.$cache_field.write() {
                                *g = Some(ev.clone());
                            }
                        }
                    },
                    $spawn,
                ) && let Ok(mut g) = dbus_client.cache.$cache_field.write()
                {
                    *g = None;
                }
            };
        }

        self.dbus_notifications.sync_worker_lazy(
            loop_handle,
            || |_| {},
            |tx| dbus_client.spawn_notification_server_worker(tx),
        );
        if self.dbus_tray.sync_shared_worker_lazy(
            loop_handle,
            &sess_bus,
            || {
                let cache = std::sync::Arc::clone(&dbus_client.cache);
                move |ev| {
                    if cache_enabled {
                        cache.apply_tray_event(ev);
                    }
                }
            },
            crate::dbus::TrayWorker::spawn,
        ) && let Ok(mut g) = dbus_client.cache.tray.write()
        {
            *g = None;
        }
        sync_cached_shared!(
            self.dbus_power_profiles,
            sys_bus,
            power_profiles,
            crate::dbus::PowerProfilesWorker::spawn
        );
        sync_cached_shared!(
            self.dbus_network_manager,
            sys_bus,
            network_manager,
            crate::dbus::NetworkManagerWorker::spawn
        );
        sync_cached_shared!(
            self.dbus_upower,
            sys_bus,
            upower,
            crate::dbus::spawn_upower_worker
        );
        sync_cached_shared!(
            self.dbus_udisks,
            sys_bus,
            udisks,
            crate::dbus::spawn_udisks_worker
        );
        if self.dbus_logind.sync_shared_worker_lazy(
            loop_handle,
            &sys_bus,
            || {
                let cache = std::sync::Arc::clone(&dbus_client.cache);
                move |ev| {
                    if cache_enabled
                        && let crate::dbus::LogindEvent::Snapshot(ref snap) = *ev
                        && let Ok(mut g) = cache.logind.write()
                    {
                        *g = Some((**snap).clone());
                    }
                }
            },
            crate::dbus::LogindWorker::spawn,
        ) && let Ok(mut g) = dbus_client.cache.logind.write()
        {
            *g = None;
        }
        sync_cached_shared!(
            self.dbus_bluetooth,
            sys_bus,
            bluetooth,
            crate::dbus::spawn_bluetooth_worker
        );
        self.dbus_bluetooth_agent.sync_worker_lazy(
            loop_handle,
            || |_| {},
            |tx| dbus_client.spawn_bluetooth_agent_worker(tx),
        );
        sync_cached_shared!(
            self.dbus_modem,
            sys_bus,
            modem,
            crate::dbus::spawn_modem_worker
        );
        sync_cached_shared!(
            self.dbus_screensaver,
            sess_bus,
            screensaver,
            crate::dbus::spawn_screensaver_worker
        );
        self.dbus_screensaver_server.sync_worker_lazy(
            loop_handle,
            || |_| {},
            |tx| dbus_client.spawn_screensaver_server_worker(tx),
        );
        sync_cached_shared!(
            self.dbus_geoclue,
            sys_bus,
            geoclue,
            crate::dbus::spawn_geoclue_worker
        );
        sync_cached_shared!(
            self.dbus_portal_settings,
            sess_bus,
            portal_settings,
            crate::dbus::spawn_portal_settings_worker
        );
        self.dbus_memory_monitor.sync_worker_lazy(
            loop_handle,
            || |_: &_| {},
            |tx| {
                crate::dbus::MemoryMonitorWorker::spawn(
                    tx,
                    std::sync::Arc::clone(&sess_bus),
                    std::sync::Arc::clone(&sys_bus),
                )
            },
        );
        if self.dbus_mpris.sync_shared_worker_lazy(
            loop_handle,
            &sess_bus,
            || {
                let cache = std::sync::Arc::clone(&dbus_client.cache);
                move |ev| {
                    if cache_enabled
                        && let crate::dbus::MprisEvent::PlayersUpdated(ref list) = *ev
                        && let Ok(mut g) = cache.mpris.write()
                    {
                        *g = Some(list.clone());
                    }
                }
            },
            crate::dbus::MprisWorker::spawn,
        ) && let Ok(mut g) = dbus_client.cache.mpris.write()
        {
            *g = None;
        }
        self.dbus_action_results.sync_worker_lazy(
            loop_handle,
            || |_| {},
            |tx| dbus_client.spawn_action_result_worker(tx),
        );
        self.dbus_nm_secret_agent.sync_worker_lazy(
            loop_handle,
            || |_| {},
            |tx| dbus_client.spawn_nm_secret_agent_worker(tx),
        );
        sync_cached_shared!(self.dbus_iwd, sys_bus, iwd, crate::dbus::IwdWorker::spawn);
        self.dbus_iwd_agent.sync_worker_lazy(
            loop_handle,
            || |_| {},
            |tx| dbus_client.spawn_iwd_agent_worker(tx),
        );
        sync_cached_shared!(
            self.dbus_networkd,
            sys_bus,
            networkd,
            crate::dbus::spawn_networkd_worker
        );
        sync_cached_shared!(
            self.dbus_sensors,
            sys_bus,
            sensors,
            crate::dbus::SensorsWorker::spawn
        );
        if self.polkit_agent_desired_options != self.polkit_agent_active_options {
            self.dbus_polkit_agent.cleanup(loop_handle);
            self.polkit_agent_active_options = None;
        }
        let polkit_opts = self.polkit_agent_desired_options.clone();
        self.dbus_polkit_agent.sync_worker_lazy(
            loop_handle,
            || |_| {},
            |tx| dbus_client.spawn_polkit_agent_worker(polkit_opts.clone().unwrap_or_default(), tx),
        );
        self.polkit_agent_active_options = if self.dbus_polkit_agent.subs.is_empty() {
            None
        } else {
            self.polkit_agent_desired_options.clone()
        };
        sync_cached_shared!(
            self.dbus_polkit_authority,
            sys_bus,
            polkit_authority,
            crate::dbus::spawn_polkit_authority_worker
        );
        sync_cached_shared!(self.dbus_systemd_user, sess_bus, systemd_user, |tx, bus| {
            crate::dbus::SystemdUnitsWorker::spawn(crate::dbus::DbusBus::Session, tx, bus)
        });
        sync_cached_shared!(
            self.dbus_systemd_system,
            sys_bus,
            systemd_system,
            |tx, bus| crate::dbus::SystemdUnitsWorker::spawn(crate::dbus::DbusBus::System, tx, bus)
        );
        sync_cached_shared!(
            self.dbus_timedate,
            sys_bus,
            timedate,
            crate::dbus::spawn_timedate_worker
        );
        sync_cached_shared!(
            self.dbus_hostname,
            sys_bus,
            hostname,
            crate::dbus::spawn_hostname_worker
        );
        sync_cached_shared!(
            self.dbus_locale,
            sys_bus,
            locale,
            crate::dbus::spawn_locale_worker
        );
        sync_cached_shared!(
            self.dbus_accounts,
            sys_bus,
            accounts,
            crate::dbus::spawn_accounts_worker
        );
        {
            if self.dbus_fprint_verify_active != self.dbus_fprint_verify_options {
                self.dbus_fprint_verify.cleanup(loop_handle);
                self.dbus_fprint_verify_active = self.dbus_fprint_verify_options.clone();
            }
            self.dbus_fprint_verify.sync_shared_worker_lazy(
                loop_handle,
                &sys_bus,
                || |_| {},
                |tx, bus| {
                    let options = self.dbus_fprint_verify_options.clone().unwrap_or_default();
                    crate::dbus::FprintVerifyWorker::spawn(options, tx, bus)
                },
            );
        }
        {
            if self.dbus_fprint_enroll_active != self.dbus_fprint_enroll_options {
                self.dbus_fprint_enroll.cleanup(loop_handle);
                self.dbus_fprint_enroll_active = self.dbus_fprint_enroll_options.clone();
            }
            if let Some(options) = self.dbus_fprint_enroll_options.clone() {
                self.dbus_fprint_enroll.sync_shared_worker_lazy(
                    loop_handle,
                    &sys_bus,
                    || |_| {},
                    |tx, bus| crate::dbus::FprintEnrollWorker::spawn(options, tx, bus),
                );
            } else {
                self.dbus_fprint_enroll.cleanup(loop_handle);
            }
        }
        sync_cached_shared!(
            self.dbus_gamemode,
            sess_bus,
            gamemode,
            crate::dbus::spawn_gamemode_worker
        );
        sync_cached_shared!(
            self.dbus_fwupd,
            sys_bus,
            fwupd,
            crate::dbus::spawn_fwupd_worker
        );
        self.dbus_cups.sync_shared_worker_lazy(
            loop_handle,
            &sys_bus,
            || |_| {},
            crate::dbus::CupsWorker::spawn,
        );
        sync_cached_shared!(
            self.dbus_kdeconnect,
            sess_bus,
            kdeconnect,
            crate::dbus::spawn_kdeconnect_worker
        );
        sync_cached_shared!(
            self.dbus_colord,
            sys_bus,
            colord,
            crate::dbus::spawn_colord_worker
        );
    }

    #[cfg(feature = "control-ipc")]
    fn sync_control(
        &mut self,
        loop_handle: &LoopHandle<'static, WaylandState>,
        inbox: &Rc<RefCell<LoopInbox<M>>>,
    ) {
        if !self.control_signal_subs.is_empty() {
            if self.signal_source_token.is_none() {
                use calloop::signals::{Signal as CalloopSig, Signals};
                if let Ok(src) = Signals::new(&[CalloopSig::SIGUSR1, CalloopSig::SIGUSR2]) {
                    let inbox_cl = Rc::clone(inbox);
                    if let Ok(token) = loop_handle.insert_source(src, move |evt, _, _| {
                        let sig = match evt.signal() {
                            CalloopSig::SIGUSR1 => Some(crate::control::Signal::Usr1),
                            CalloopSig::SIGUSR2 => Some(crate::control::Signal::Usr2),
                            _ => None,
                        };
                        if let Some(s) = sig {
                            inbox_cl.borrow_mut().control_signals.push_back(s);
                        }
                    }) {
                        self.signal_source_token = Some(token);
                    }
                }
            }
        } else if let Some(token) = self.signal_source_token.take() {
            loop_handle.remove(token);
        }

        if !self.control_socket_subs.is_empty() || !self.control_sockets.is_empty() {
            let desired_paths: HashSet<PathBuf> = self
                .control_socket_subs
                .iter()
                .map(|(p, _)| p.clone())
                .collect();
            let existing_paths: Vec<PathBuf> = self.control_sockets.keys().cloned().collect();
            for path in existing_paths {
                if !desired_paths.contains(&path)
                    && let Some(reg) = self.control_sockets.remove(&path)
                {
                    reg.remove(loop_handle);
                }
            }
            for path in desired_paths {
                if let std::collections::hash_map::Entry::Vacant(entry) =
                    self.control_sockets.entry(path)
                {
                    let inbox_cl = Rc::clone(inbox);
                    let path_for_cb = entry.key().clone();
                    if let Ok(reg) = crate::control::ControlSocketRegistration::bind_and_insert(
                        entry.key().clone(),
                        loop_handle,
                        move |reqs| {
                            let mut g = inbox_cl.borrow_mut();
                            for req in reqs {
                                g.control_commands.push_back((path_for_cb.clone(), req));
                            }
                        },
                    ) {
                        entry.insert(reg);
                    }
                }
            }
        }
    }

    pub(crate) fn cleanup(&mut self, loop_handle: &LoopHandle<'static, WaylandState>) {
        if let Some(reg) = self.file_watcher.take() {
            reg.remove(loop_handle);
        }
        self.last_watched_paths.clear();
        #[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
        {
            for (_, entry) in self.audio_capture_workers.drain() {
                drop(entry.worker);
                loop_handle.remove(entry.token);
            }
        }
        #[cfg(feature = "hyprland-ipc")]
        if let Some((_, handle, token)) = self.hyprland_listener.take() {
            drop(handle);
            loop_handle.remove(token);
        }
        #[cfg(feature = "sway-ipc")]
        if let Some((_, handle, token)) = self.sway_listener.take() {
            drop(handle);
            loop_handle.remove(token);
        }
        #[cfg(feature = "dbus")]
        {
            for (_, (worker, token)) in self.dbus_signal_workers.drain() {
                drop(worker);
                loop_handle.remove(token);
            }
            for (_, (worker, token)) in self.dbus_watch_name_workers.drain() {
                drop(worker);
                loop_handle.remove(token);
            }
            for (_, (worker, token)) in self.dbus_watch_properties_workers.drain() {
                drop(worker);
                loop_handle.remove(token);
            }
            self.dbus_notifications.cleanup(loop_handle);
            self.dbus_tray.cleanup(loop_handle);
            self.dbus_power_profiles.cleanup(loop_handle);
            self.dbus_network_manager.cleanup(loop_handle);
            self.dbus_upower.cleanup(loop_handle);
            self.dbus_udisks.cleanup(loop_handle);
            self.dbus_logind.cleanup(loop_handle);
            self.dbus_bluetooth.cleanup(loop_handle);
            self.dbus_bluetooth_agent.cleanup(loop_handle);
            self.dbus_modem.cleanup(loop_handle);
            self.dbus_screensaver.cleanup(loop_handle);
            self.dbus_screensaver_server.cleanup(loop_handle);
            self.dbus_geoclue.cleanup(loop_handle);
            self.dbus_portal_settings.cleanup(loop_handle);
            self.dbus_memory_monitor.cleanup(loop_handle);
            self.dbus_mpris.cleanup(loop_handle);
            self.dbus_action_results.cleanup(loop_handle);
            self.dbus_nm_secret_agent.cleanup(loop_handle);
            self.dbus_iwd.cleanup(loop_handle);
            self.dbus_iwd_agent.cleanup(loop_handle);
            self.dbus_networkd.cleanup(loop_handle);
            self.dbus_sensors.cleanup(loop_handle);
            self.dbus_polkit_agent.cleanup(loop_handle);
            self.polkit_agent_active_options = None;
            self.dbus_polkit_authority.cleanup(loop_handle);
            self.dbus_systemd_user.cleanup(loop_handle);
            self.dbus_systemd_system.cleanup(loop_handle);
            self.dbus_timedate.cleanup(loop_handle);
            self.dbus_hostname.cleanup(loop_handle);
            self.dbus_locale.cleanup(loop_handle);
            self.dbus_accounts.cleanup(loop_handle);
            self.dbus_fprint_verify.cleanup(loop_handle);
            self.dbus_fprint_verify_active = None;
            self.dbus_fprint_enroll.cleanup(loop_handle);
            self.dbus_fprint_enroll_active = None;
            self.dbus_gamemode.cleanup(loop_handle);
            self.dbus_fwupd.cleanup(loop_handle);
            self.dbus_cups.cleanup(loop_handle);
            self.dbus_kdeconnect.cleanup(loop_handle);
            self.dbus_colord.cleanup(loop_handle);
        }
        #[cfg(feature = "global-shortcuts")]
        {
            for (_, entry) in self.global_shortcut_workers.drain() {
                drop(entry.worker);
                loop_handle.remove(entry.token);
            }
        }
        #[cfg(feature = "pam")]
        {
            self.pam_auth.cleanup(loop_handle);
            self.pam_auth_active = None;
            self.pam_auth_desired = None;
        }
        #[cfg(feature = "control-ipc")]
        {
            if let Some(token) = self.signal_source_token.take() {
                loop_handle.remove(token);
            }
            for (_, reg) in self.control_sockets.drain() {
                reg.remove(loop_handle);
            }
        }
    }
}

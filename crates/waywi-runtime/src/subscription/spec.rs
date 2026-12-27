use std::ops::Deref;
use std::path::PathBuf;
#[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
use std::sync::Arc;
use std::time::Duration;

use crate::arena::{FrameSharedFn, FrameVec};

use super::key::SubscriptionKey;

/// Boxed payload for [`SubscriptionSpec::ScreencopyStream`] so the enum stays compact.
#[cfg(feature = "screencopy")]
#[derive(Clone)]
pub(crate) struct ScreencopyStreamSpec<M> {
    pub(crate) key: SubscriptionKey,
    pub(crate) target: crate::wayland_ext::ScreencopyTarget,
    pub(crate) config: crate::wayland_ext::CaptureStreamConfig,
    pub(crate) map: FrameSharedFn<crate::wayland_ext::CaptureStreamEvent, M>,
}

/// Boxed payload for [`SubscriptionSpec::AudioCapture`] so the enum stays compact.
#[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
#[derive(Clone)]
pub(crate) struct AudioCaptureSpec<M> {
    pub(crate) key: SubscriptionKey,
    pub(crate) target: crate::audio::AudioCaptureTarget,
    pub(crate) config: crate::audio::AudioCaptureConfig,
    pub(crate) map: FrameSharedFn<crate::audio::AudioCaptureFrame, M>,
}

/// Boxed payload for [`SubscriptionSpec::DbusSignal`] so the enum stays compact.
#[cfg(feature = "dbus")]
#[derive(Clone)]
pub(crate) struct DbusSignalSpec<M> {
    pub(crate) key: SubscriptionKey,
    pub(crate) filter: crate::dbus::DbusSignalFilter,
    pub(crate) map: FrameSharedFn<crate::dbus::DbusSignalEvent, M>,
}

/// Boxed payload for [`SubscriptionSpec::DbusWatchName`] so the enum stays compact.
#[cfg(feature = "dbus")]
#[derive(Clone)]
pub(crate) struct DbusWatchNameSpec<M> {
    pub(crate) key: SubscriptionKey,
    pub(crate) bus: crate::dbus::DbusBus,
    pub(crate) name: String,
    pub(crate) map: FrameSharedFn<crate::dbus::DbusNameOwnerEvent, M>,
}

/// Boxed payload for [`SubscriptionSpec::DbusWatchProperties`] so the enum stays compact.
#[cfg(feature = "dbus")]
#[derive(Clone)]
pub(crate) struct DbusWatchPropertiesSpec<M> {
    pub(crate) key: SubscriptionKey,
    pub(crate) bus: crate::dbus::DbusBus,
    pub(crate) destination: String,
    pub(crate) path: String,
    pub(crate) interface: String,
    pub(crate) map: FrameSharedFn<crate::dbus::DbusPropertiesEvent, M>,
}

/// Boxed payload for [`SubscriptionSpec::GlobalShortcuts`] so the enum stays compact.
#[cfg(feature = "global-shortcuts")]
#[derive(Clone)]
pub(crate) struct GlobalShortcutsSpec<M> {
    pub(crate) key: SubscriptionKey,
    pub(crate) app_id: String,
    pub(crate) shortcuts: Vec<crate::dbus::GlobalShortcutDescriptor>,
    pub(crate) map: FrameSharedFn<crate::dbus::GlobalShortcutEvent, M>,
}

/// Boxed payload for [`SubscriptionSpec::DbusPolkitAgent`] so the enum stays compact.
#[cfg(feature = "dbus")]
#[derive(Clone)]
pub(crate) struct DbusPolkitAgentSpec<M> {
    pub(crate) options: crate::dbus::PolkitAgentOptions,
    pub(crate) map: FrameSharedFn<crate::dbus::PolkitAgentEvent, M>,
}

/// Boxed payload for [`SubscriptionSpec::DbusFprintVerify`] so the enum stays compact.
#[cfg(feature = "dbus")]
#[derive(Clone)]
pub(crate) struct DbusFprintVerifySpec<M> {
    pub(crate) options: crate::dbus::FprintVerifyOptions,
    pub(crate) map: FrameSharedFn<crate::dbus::FprintEvent, M>,
}

/// Boxed payload for [`SubscriptionSpec::DbusFprintEnroll`] so the enum stays compact.
#[cfg(feature = "dbus")]
#[derive(Clone)]
pub(crate) struct DbusFprintEnrollSpec<M> {
    pub(crate) options: crate::dbus::FprintEnrollOptions,
    pub(crate) map: FrameSharedFn<crate::dbus::FprintEnrollEvent, M>,
}

/// Boxed payload for [`SubscriptionSpec::PamAuth`] so the enum stays compact.
#[cfg(feature = "pam")]
#[derive(Clone)]
pub(crate) struct PamAuthSpec<M> {
    pub(crate) options: crate::pam::PamAuthOptions,
    pub(crate) initial_response: Option<waywi_core::SecretString>,
    pub(crate) map: FrameSharedFn<crate::pam::PamEvent, M>,
}

/// Internal subscription descriptor kinds reconciled by the runtime.
#[derive(Clone)]
pub(crate) enum SubscriptionSpec<M> {
    None,
    Batch(FrameVec<Subscription<M>>),
    TimerOnce {
        key: SubscriptionKey,
        duration: Duration,
        msg: M,
    },
    TimerEvery {
        key: SubscriptionKey,
        interval: Duration,
        msg: M,
    },
    AnimationFrame {
        key: SubscriptionKey,
        map: FrameSharedFn<std::time::Instant, M>,
    },
    SystemCpu {
        key: SubscriptionKey,
        interval: Duration,
        map: FrameSharedFn<crate::system::CpuSnapshot, M>,
    },
    SystemMemory {
        key: SubscriptionKey,
        interval: Duration,
        map: FrameSharedFn<crate::system::MemorySnapshot, M>,
    },
    SystemTime {
        key: SubscriptionKey,
        interval: Duration,
        map: FrameSharedFn<crate::system::TimeSnapshot, M>,
    },
    SystemGpu {
        key: SubscriptionKey,
        interval: Duration,
        map: FrameSharedFn<crate::system::GpuSnapshot, M>,
    },
    SystemDisk {
        key: SubscriptionKey,
        interval: Duration,
        map: FrameSharedFn<crate::system::DiskSnapshot, M>,
    },
    SystemNetwork {
        key: SubscriptionKey,
        interval: Duration,
        map: FrameSharedFn<crate::system::NetworkSnapshot, M>,
    },
    SystemBattery {
        key: SubscriptionKey,
        interval: Duration,
        map: FrameSharedFn<crate::system::BatterySnapshot, M>,
    },
    SystemSensors {
        key: SubscriptionKey,
        interval: Duration,
        map: FrameSharedFn<crate::system::ThermalSnapshot, M>,
    },
    SystemUptime {
        key: SubscriptionKey,
        interval: Duration,
        map: FrameSharedFn<crate::system::UptimeSnapshot, M>,
    },
    SystemBrightness {
        key: SubscriptionKey,
        interval: Duration,
        map: FrameSharedFn<crate::system::BrightnessSnapshot, M>,
    },
    SystemPrivacy {
        key: SubscriptionKey,
        interval: Duration,
        map: FrameSharedFn<crate::system::PrivacySnapshot, M>,
    },
    FileWatch {
        key: SubscriptionKey,
        paths: Vec<PathBuf>,
        map: FrameSharedFn<crate::system::FileWatchEvent, M>,
    },
    Capabilities {
        map: FrameSharedFn<crate::capabilities::Capabilities, M>,
    },
    KeyboardLayout {
        map: FrameSharedFn<crate::input::KeyboardLayoutInfo, M>,
    },
    #[cfg(feature = "session-lock")]
    SessionLock {
        map: FrameSharedFn<crate::wayland_ext::SessionLockEvent, M>,
    },
    #[cfg(feature = "screencopy")]
    ScreencopyStream(Box<ScreencopyStreamSpec<M>>),
    #[cfg(feature = "output-power")]
    OutputPower {
        map: FrameSharedFn<crate::wayland_ext::OutputPowerEvent, M>,
    },
    #[cfg(feature = "foreign-toplevel")]
    ForeignToplevel {
        map: FrameSharedFn<crate::wayland_ext::ForeignToplevelSnapshot, M>,
    },
    #[cfg(feature = "ext-workspace")]
    ExtWorkspace {
        map: FrameSharedFn<crate::wayland_ext::ExtWorkspaceSnapshot, M>,
    },
    #[cfg(feature = "input-method")]
    InputMethod {
        map: FrameSharedFn<crate::wayland_ext::InputMethodEvent, M>,
    },
    #[cfg(feature = "idle-notify")]
    IdleNotify {
        key: SubscriptionKey,
        timeout: Duration,
        input_only: bool,
        map: FrameSharedFn<crate::idle::IdleEvent, M>,
    },
    #[cfg(feature = "clipboard")]
    Clipboard {
        key: SubscriptionKey,
        selection: Option<crate::clipboard::ClipboardSelection>,
        sensitive_policy: crate::clipboard::ClipboardSensitivePolicy,
        map: FrameSharedFn<crate::clipboard::ClipboardEvent, M>,
    },
    #[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
    AudioSnapshot {
        map: FrameSharedFn<Arc<crate::audio::AudioSnapshot>, M>,
    },
    #[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
    AudioEvent {
        map: FrameSharedFn<crate::audio::AudioEvent, M>,
    },
    #[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
    AudioCapture(Box<AudioCaptureSpec<M>>),
    #[cfg(feature = "hyprland-ipc")]
    HyprlandEvent {
        map: FrameSharedFn<crate::compositor::hyprland::HyprlandEvent, M>,
    },
    #[cfg(feature = "sway-ipc")]
    SwayEvent {
        map: FrameSharedFn<crate::compositor::sway::SwayEvent, M>,
    },
    #[cfg(any(feature = "hyprland-ipc", feature = "sway-ipc"))]
    CompositorEvent {
        map: FrameSharedFn<crate::compositor::CompositorEvent, M>,
    },
    #[cfg(feature = "dbus")]
    DbusSignal(Box<DbusSignalSpec<M>>),
    #[cfg(feature = "dbus")]
    DbusWatchName(Box<DbusWatchNameSpec<M>>),
    #[cfg(feature = "dbus")]
    DbusWatchProperties(Box<DbusWatchPropertiesSpec<M>>),
    #[cfg(feature = "dbus")]
    DbusNotifications {
        capabilities: Option<crate::dbus::NotificationCapabilities>,
        map: FrameSharedFn<crate::dbus::NotificationEvent, M>,
    },
    #[cfg(feature = "dbus")]
    DbusTray {
        map: FrameSharedFn<crate::dbus::TrayEvent, M>,
    },
    #[cfg(feature = "dbus")]
    DbusPowerProfiles {
        map: FrameSharedFn<crate::dbus::PowerProfileSnapshot, M>,
    },
    #[cfg(feature = "dbus")]
    DbusNetworkManager {
        map: FrameSharedFn<crate::dbus::NetworkManagerSnapshot, M>,
    },
    #[cfg(feature = "dbus")]
    DbusIwd {
        map: FrameSharedFn<crate::dbus::IwdSnapshot, M>,
    },
    #[cfg(feature = "dbus")]
    DbusIwdAgent {
        map: FrameSharedFn<crate::dbus::IwdAgentEvent, M>,
    },
    #[cfg(feature = "dbus")]
    DbusNetworkd {
        map: FrameSharedFn<crate::dbus::NetworkdSnapshot, M>,
    },
    #[cfg(feature = "dbus")]
    DbusUPower {
        map: FrameSharedFn<crate::dbus::UPowerSnapshot, M>,
    },
    #[cfg(feature = "dbus")]
    DbusUDisks {
        map: FrameSharedFn<crate::dbus::UDisksSnapshot, M>,
    },
    #[cfg(feature = "dbus")]
    DbusLogind {
        map: FrameSharedFn<crate::dbus::LogindEvent, M>,
    },
    #[cfg(feature = "dbus")]
    DbusBluetooth {
        map: FrameSharedFn<crate::dbus::BluetoothSnapshot, M>,
    },
    #[cfg(feature = "dbus")]
    DbusBluetoothAgent {
        map: FrameSharedFn<crate::dbus::BluetoothAgentEvent, M>,
    },
    #[cfg(feature = "dbus")]
    DbusModem {
        map: FrameSharedFn<crate::dbus::ModemSnapshot, M>,
    },
    #[cfg(feature = "dbus")]
    DbusScreenSaver {
        map: FrameSharedFn<crate::dbus::ScreenSaverSnapshot, M>,
    },
    #[cfg(feature = "dbus")]
    DbusScreenSaverServer {
        map: FrameSharedFn<crate::dbus::ScreenSaverServerEvent, M>,
    },
    #[cfg(feature = "dbus")]
    DbusGeoClue {
        map: FrameSharedFn<crate::dbus::GeoClueSnapshot, M>,
    },
    #[cfg(feature = "dbus")]
    DbusPortalSettings {
        map: FrameSharedFn<crate::dbus::PortalSettingsSnapshot, M>,
    },
    #[cfg(feature = "dbus")]
    DbusMemoryMonitor {
        map: FrameSharedFn<crate::dbus::LowMemoryEvent, M>,
    },
    #[cfg(feature = "dbus")]
    DbusMpris {
        map: FrameSharedFn<crate::dbus::MprisEvent, M>,
    },
    #[cfg(feature = "dbus")]
    DbusActionResults {
        map: FrameSharedFn<crate::dbus::DbusActionResult, M>,
    },
    #[cfg(feature = "dbus")]
    DbusNmSecretAgent {
        map: FrameSharedFn<crate::dbus::NmSecretAgentEvent, M>,
    },
    #[cfg(feature = "dbus")]
    DbusSensors {
        map: FrameSharedFn<crate::dbus::SensorProxySnapshot, M>,
    },
    #[cfg(feature = "dbus")]
    DbusPolkitAgent(Box<DbusPolkitAgentSpec<M>>),
    #[cfg(feature = "dbus")]
    DbusPolkitAuthority {
        map: FrameSharedFn<crate::dbus::PolkitAuthoritySnapshot, M>,
    },
    #[cfg(feature = "dbus")]
    DbusSystemdUnits {
        bus: crate::dbus::DbusBus,
        map: FrameSharedFn<crate::dbus::SystemdUnitsSnapshot, M>,
    },
    #[cfg(feature = "dbus")]
    DbusTimedate {
        map: FrameSharedFn<crate::dbus::TimedateSnapshot, M>,
    },
    #[cfg(feature = "dbus")]
    DbusHostname {
        map: FrameSharedFn<crate::dbus::HostnameSnapshot, M>,
    },
    #[cfg(feature = "dbus")]
    DbusLocale {
        map: FrameSharedFn<crate::dbus::LocaleSnapshot, M>,
    },
    #[cfg(feature = "dbus")]
    DbusAccounts {
        map: FrameSharedFn<crate::dbus::AccountsSnapshot, M>,
    },
    #[cfg(feature = "dbus")]
    DbusFprintVerify(Box<DbusFprintVerifySpec<M>>),
    #[cfg(feature = "dbus")]
    DbusFprintEnroll(Box<DbusFprintEnrollSpec<M>>),
    #[cfg(feature = "dbus")]
    DbusGameMode {
        map: FrameSharedFn<crate::dbus::GameModeSnapshot, M>,
    },
    #[cfg(feature = "dbus")]
    DbusFwupd {
        map: FrameSharedFn<crate::dbus::FwupdSnapshot, M>,
    },
    #[cfg(feature = "dbus")]
    DbusCups {
        map: FrameSharedFn<crate::dbus::CupsEvent, M>,
    },
    #[cfg(feature = "dbus")]
    DbusKdeConnect {
        map: FrameSharedFn<crate::dbus::KdeConnectSnapshot, M>,
    },
    #[cfg(feature = "dbus")]
    DbusColord {
        map: FrameSharedFn<crate::dbus::ColordSnapshot, M>,
    },
    #[cfg(feature = "global-shortcuts")]
    GlobalShortcuts(Box<GlobalShortcutsSpec<M>>),
    #[cfg(feature = "pam")]
    PamAuth(Box<PamAuthSpec<M>>),
    #[cfg(feature = "control-ipc")]
    ControlSignal {
        key: SubscriptionKey,
        signal: crate::control::Signal,
        msg: M,
    },
    #[cfg(feature = "control-ipc")]
    ControlSocket {
        key: SubscriptionKey,
        path: PathBuf,
        map: FrameSharedFn<crate::control::ControlRequest, M>,
    },
}

/// Background stream or timer subscription returned from `subscriptions(state)`.
#[must_use]
#[derive(Clone)]
pub struct Subscription<M> {
    pub(crate) spec: SubscriptionSpec<M>,
}

impl<M: 'static> Subscription<M> {
    /// Empty subscription producing no messages.
    pub fn none() -> Self {
        Self {
            spec: SubscriptionSpec::None,
        }
    }

    /// Combines multiple subscriptions into one value.
    pub fn batch<I>(subs: I) -> Self
    where
        I: IntoIterator<Item = Subscription<M>>,
    {
        Self {
            spec: SubscriptionSpec::Batch(subs.into_iter().collect()),
        }
    }

    /// Maps emitted messages into a parent message type `N`.
    pub fn map<N: 'static, F>(self, f: F) -> Subscription<N>
    where
        F: Fn(M) -> N + 'static,
    {
        let mapper = FrameSharedFn::new(f);
        self.map_with(&mapper)
    }

    pub(crate) fn map_with<N: 'static>(self, mapper: &FrameSharedFn<M, N>) -> Subscription<N> {
        fn compose<E: 'static, M: 'static, N: 'static>(
            outer: &FrameSharedFn<M, N>,
            inner: FrameSharedFn<E, M>,
        ) -> FrameSharedFn<E, N> {
            let outer = outer.clone();
            FrameSharedFn::new(move |ev| outer.call(inner.call(ev)))
        }

        macro_rules! map_specs {
            ($($(#[$meta:meta])* $variant:ident { $($field:ident),* }),* $(,)?) => {
                match self.spec {
                    SubscriptionSpec::None => SubscriptionSpec::None,
                    SubscriptionSpec::Batch(items) => {
                        let mut out = FrameVec::with_capacity(items.len());
                        for item in items {
                            out.push(item.map_with(mapper));
                        }
                        SubscriptionSpec::Batch(out)
                    }
                    SubscriptionSpec::TimerOnce { key, duration, msg } => {
                        SubscriptionSpec::TimerOnce {
                            key,
                            duration,
                            msg: mapper.call(msg),
                        }
                    }
                    SubscriptionSpec::TimerEvery { key, interval, msg } => {
                        SubscriptionSpec::TimerEvery {
                            key,
                            interval,
                            msg: mapper.call(msg),
                        }
                    }
                    #[cfg(feature = "control-ipc")]
                    SubscriptionSpec::ControlSignal { key, signal, msg } => {
                        SubscriptionSpec::ControlSignal {
                            key,
                            signal,
                            msg: mapper.call(msg),
                        }
                    }
                    #[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
                    SubscriptionSpec::AudioCapture(spec) => {
                        let AudioCaptureSpec {
                            key,
                            target,
                            config,
                            map,
                        } = *spec;
                        SubscriptionSpec::AudioCapture(Box::new(AudioCaptureSpec {
                            key,
                            target,
                            config,
                            map: compose(mapper, map),
                        }))
                    }
                    #[cfg(feature = "dbus")]
                    SubscriptionSpec::DbusSignal(spec) => {
                        let DbusSignalSpec { key, filter, map } = *spec;
                        SubscriptionSpec::DbusSignal(Box::new(DbusSignalSpec {
                            key,
                            filter,
                            map: compose(mapper, map),
                        }))
                    }
                    #[cfg(feature = "dbus")]
                    SubscriptionSpec::DbusWatchName(spec) => {
                        let DbusWatchNameSpec {
                            key,
                            bus,
                            name,
                            map,
                        } = *spec;
                        SubscriptionSpec::DbusWatchName(Box::new(DbusWatchNameSpec {
                            key,
                            bus,
                            name,
                            map: compose(mapper, map),
                        }))
                    }
                    #[cfg(feature = "dbus")]
                    SubscriptionSpec::DbusWatchProperties(spec) => {
                        let DbusWatchPropertiesSpec {
                            key,
                            bus,
                            destination,
                            path,
                            interface,
                            map,
                        } = *spec;
                        SubscriptionSpec::DbusWatchProperties(Box::new(DbusWatchPropertiesSpec {
                            key,
                            bus,
                            destination,
                            path,
                            interface,
                            map: compose(mapper, map),
                        }))
                    }
                    #[cfg(feature = "global-shortcuts")]
                    SubscriptionSpec::GlobalShortcuts(spec) => {
                        let GlobalShortcutsSpec {
                            key,
                            app_id,
                            shortcuts,
                            map,
                        } = *spec;
                        SubscriptionSpec::GlobalShortcuts(Box::new(GlobalShortcutsSpec {
                            key,
                            app_id,
                            shortcuts,
                            map: compose(mapper, map),
                        }))
                    }
                    #[cfg(feature = "dbus")]
                    SubscriptionSpec::DbusPolkitAgent(spec) => {
                        let DbusPolkitAgentSpec { options, map } = *spec;
                        SubscriptionSpec::DbusPolkitAgent(Box::new(DbusPolkitAgentSpec {
                            options,
                            map: compose(mapper, map),
                        }))
                    }
                    #[cfg(feature = "dbus")]
                    SubscriptionSpec::DbusFprintVerify(spec) => {
                        let DbusFprintVerifySpec { options, map } = *spec;
                        SubscriptionSpec::DbusFprintVerify(Box::new(DbusFprintVerifySpec {
                            options,
                            map: compose(mapper, map),
                        }))
                    }
                    #[cfg(feature = "dbus")]
                    SubscriptionSpec::DbusFprintEnroll(spec) => {
                        let DbusFprintEnrollSpec { options, map } = *spec;
                        SubscriptionSpec::DbusFprintEnroll(Box::new(DbusFprintEnrollSpec {
                            options,
                            map: compose(mapper, map),
                        }))
                    }
                    #[cfg(feature = "pam")]
                    SubscriptionSpec::PamAuth(spec) => {
                        let PamAuthSpec {
                            options,
                            initial_response,
                            map,
                        } = *spec;
                        SubscriptionSpec::PamAuth(Box::new(PamAuthSpec {
                            options,
                            initial_response,
                            map: compose(mapper, map),
                        }))
                    }
                    #[cfg(feature = "screencopy")]
                    SubscriptionSpec::ScreencopyStream(spec) => {
                        let ScreencopyStreamSpec {
                            key,
                            target,
                            config,
                            map,
                        } = *spec;
                        SubscriptionSpec::ScreencopyStream(Box::new(ScreencopyStreamSpec {
                            key,
                            target,
                            config,
                            map: compose(mapper, map),
                        }))
                    }
                    $(
                        $(#[$meta])*
                        SubscriptionSpec::$variant { $($field,)* map } => SubscriptionSpec::$variant {
                            $($field,)*
                            map: compose(mapper, map),
                        },
                    )*
                }
            };
        }

        let spec = map_specs! {
            AnimationFrame { key },
            SystemCpu { key, interval },
            SystemMemory { key, interval },
            SystemTime { key, interval },
            SystemGpu { key, interval },
            SystemDisk { key, interval },
            SystemNetwork { key, interval },
            SystemBattery { key, interval },
            SystemSensors { key, interval },
            SystemUptime { key, interval },
            SystemBrightness { key, interval },
            SystemPrivacy { key, interval },
            FileWatch { key, paths },
            Capabilities {},
            KeyboardLayout {},
            #[cfg(feature = "session-lock")]
            SessionLock {},
            #[cfg(feature = "output-power")]
            OutputPower {},
            #[cfg(feature = "foreign-toplevel")]
            ForeignToplevel {},
            #[cfg(feature = "ext-workspace")]
            ExtWorkspace {},
            #[cfg(feature = "input-method")]
            InputMethod {},
            #[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
            AudioSnapshot {},
            #[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
            AudioEvent {},
            #[cfg(feature = "hyprland-ipc")]
            HyprlandEvent {},
            #[cfg(feature = "sway-ipc")]
            SwayEvent {},
            #[cfg(any(feature = "hyprland-ipc", feature = "sway-ipc"))]
            CompositorEvent {},
            #[cfg(feature = "dbus")]
            DbusNotifications { capabilities },
            #[cfg(feature = "dbus")]
            DbusTray {},
            #[cfg(feature = "dbus")]
            DbusPowerProfiles {},
            #[cfg(feature = "dbus")]
            DbusNetworkManager {},
            #[cfg(feature = "dbus")]
            DbusIwd {},
            #[cfg(feature = "dbus")]
            DbusIwdAgent {},
            #[cfg(feature = "dbus")]
            DbusNetworkd {},
            #[cfg(feature = "dbus")]
            DbusUPower {},
            #[cfg(feature = "dbus")]
            DbusUDisks {},
            #[cfg(feature = "dbus")]
            DbusLogind {},
            #[cfg(feature = "dbus")]
            DbusBluetooth {},
            #[cfg(feature = "dbus")]
            DbusBluetoothAgent {},
            #[cfg(feature = "dbus")]
            DbusModem {},
            #[cfg(feature = "dbus")]
            DbusScreenSaver {},
            #[cfg(feature = "dbus")]
            DbusScreenSaverServer {},
            #[cfg(feature = "dbus")]
            DbusGeoClue {},
            #[cfg(feature = "dbus")]
            DbusPortalSettings {},
            #[cfg(feature = "dbus")]
            DbusMemoryMonitor {},
            #[cfg(feature = "dbus")]
            DbusMpris {},
            #[cfg(feature = "dbus")]
            DbusActionResults {},
            #[cfg(feature = "dbus")]
            DbusNmSecretAgent {},
            #[cfg(feature = "dbus")]
            DbusSensors {},
            #[cfg(feature = "dbus")]
            DbusPolkitAuthority {},
            #[cfg(feature = "dbus")]
            DbusSystemdUnits { bus },
            #[cfg(feature = "dbus")]
            DbusTimedate {},
            #[cfg(feature = "dbus")]
            DbusHostname {},
            #[cfg(feature = "dbus")]
            DbusLocale {},
            #[cfg(feature = "dbus")]
            DbusAccounts {},
            #[cfg(feature = "dbus")]
            DbusGameMode {},
            #[cfg(feature = "dbus")]
            DbusFwupd {},
            #[cfg(feature = "dbus")]
            DbusCups {},
            #[cfg(feature = "dbus")]
            DbusKdeConnect {},
            #[cfg(feature = "dbus")]
            DbusColord {},
            #[cfg(feature = "idle-notify")]
            IdleNotify { key, timeout, input_only },
            #[cfg(feature = "clipboard")]
            Clipboard { key, selection, sensitive_policy },
            #[cfg(feature = "control-ipc")]
            ControlSocket { key, path },
        };
        Subscription { spec }
    }
}

/// Collection of active subscriptions returned by `subscriptions(state)`.
#[must_use]
#[derive(Clone)]
pub struct Subscriptions<M> {
    pub(crate) items: FrameVec<Subscription<M>>,
}

impl<M: 'static> Default for Subscriptions<M> {
    fn default() -> Self {
        Self::new()
    }
}

impl<M: 'static> Subscriptions<M> {
    pub fn new() -> Self {
        Self {
            items: FrameVec::new(),
        }
    }

    #[inline]
    pub fn none() -> Self {
        Self::new()
    }

    /// Appends `sub` to this collection, returning `self` for expression-oriented chaining.
    #[inline]
    pub fn with(mut self, sub: Subscription<M>) -> Self {
        self.items.push(sub);
        self
    }

    /// Appends `sub` if `Some`, returning `self` for expression-oriented chaining.
    #[inline]
    pub fn maybe(mut self, sub: Option<Subscription<M>>) -> Self {
        if let Some(s) = sub {
            self.items.push(s);
        }
        self
    }

    /// Conditionally transforms this subscription collection when `condition` is `true`.
    #[inline]
    pub fn when(self, condition: bool, f: impl FnOnce(Self) -> Self) -> Self {
        if condition { f(self) } else { self }
    }

    /// Conditionally transforms this subscription collection when `option` is `Some`.
    #[inline]
    pub fn when_some<T>(self, option: Option<T>, f: impl FnOnce(Self, T) -> Self) -> Self {
        if let Some(value) = option {
            f(self, value)
        } else {
            self
        }
    }

    /// Applies an inline builder closure to this subscription collection.
    #[inline]
    pub fn apply(self, f: impl FnOnce(Self) -> Self) -> Self {
        f(self)
    }

    /// Imperatively appends `sub` to this collection.
    pub fn push(&mut self, sub: Subscription<M>) {
        self.items.push(sub);
    }

    pub fn extend<I>(&mut self, subs: I)
    where
        I: IntoIterator<Item = Subscription<M>>,
    {
        for s in subs {
            self.items.push(s);
        }
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Maps all contained subscriptions into a parent message type `N`.
    pub fn map<N: 'static, F>(self, f: F) -> Subscriptions<N>
    where
        F: Fn(M) -> N + 'static,
    {
        let mapper = FrameSharedFn::new(f);
        let mut out = FrameVec::with_capacity(self.items.len());
        for sub in self.items {
            out.push(sub.map_with(&mapper));
        }
        Subscriptions { items: out }
    }
}

impl<M: 'static> Deref for Subscriptions<M> {
    type Target = [Subscription<M>];

    fn deref(&self) -> &Self::Target {
        &self.items
    }
}

impl<M: 'static> FromIterator<Subscription<M>> for Subscriptions<M> {
    fn from_iter<T: IntoIterator<Item = Subscription<M>>>(iter: T) -> Self {
        Self {
            items: iter.into_iter().collect(),
        }
    }
}

impl<M: 'static> IntoIterator for Subscriptions<M> {
    type Item = Subscription<M>;
    type IntoIter = crate::arena::FrameVecIntoIter<Subscription<M>>;

    fn into_iter(self) -> Self::IntoIter {
        self.items.into_iter()
    }
}

impl<M> std::fmt::Debug for Subscription<M> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Subscription").finish_non_exhaustive()
    }
}

impl<M> std::fmt::Debug for Subscriptions<M> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Subscriptions")
            .field("len", &self.items.len())
            .finish_non_exhaustive()
    }
}

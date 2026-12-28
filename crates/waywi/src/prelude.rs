//! Convenience prelude importing the core WayWi surface, primitive, layout,
//! subscription, and runtime types.

pub use crate::accessibility::AccessibleRole;
pub use crate::animation::{
    Animated, Animation, Easing, ExitLayout, Keyframe, Keyframes, Lerp, Motion, MotionPreference,
    MotionTick, PresenceTransition, RepeatMode, Spring, SpringConfig, TransitionKind,
    TransitionSpec, Tween,
};
pub use crate::app::{App, Application, GpuMemoryPolicy, HeadlessRuntime, MemoryConfig};
pub use crate::capabilities::{Capabilities, CapabilitiesExt, Capability};
#[cfg(feature = "clipboard")]
pub use crate::clipboard::{
    Clipboard, ClipboardEvent, ClipboardPrivacyHint, ClipboardSelection, ClipboardSensitivePolicy,
    ClipboardSnapshot, ClipboardWatchOptions,
};
pub use crate::desktop::{
    DesktopAction, DesktopEntry, DesktopSearchMatch, LaunchOptions, SpawnOptions, XdgBaseDirs,
    XdgIconLookup, XdgUserDirs, filter_launcher_entries, resolve_icon_path, scan_desktop_entries,
    search_desktop_entries, search_desktop_entries_with_weights, spawn_detached, spawn_shell,
    spawn_with,
};
pub use crate::display::{Output, OutputId, OutputInfo, OutputTransform};
pub use crate::effect::EffectCtx;
pub use crate::error::{Error, ErrorDomain, ErrorKind, Result, WaywiError};
pub use crate::geometry::{
    Align, Axis, Bounds, BufferPx, BufferRect, Edges, ElementAnchor, GridLayout, Justify, Layout,
    Length, LogicalPx, LogicalPxExt, LogicalSize, Percent, PercentExt, Point, Position,
    ScaleFactor, Size, Track, Transform, pct, px,
};
#[cfg(feature = "idle-notify")]
pub use crate::idle::{Idle, IdleEvent};
pub use crate::image::{
    AssetId, AssetRetention, Image, ImageAsset, ImageFilter, ImageFit, RawPixelFormat, SourceRect,
};
pub use crate::input::{
    CursorShape, DndAction, DndEvent, ElementKey, ElementProps, FocusEvent, FocusState,
    GestureEvent, GestureKind, GesturePhase, ImeConfig, ImeContentHint, ImeContentPurpose,
    ImeEvent, ImePreedit, ImeSurroundingText, IntoElementKey, Key, KeyChord, KeyEvent,
    KeyboardLayout, KeyboardLayoutInfo, ListSelectionState, Modifiers, MouseButton,
    PointerConstraintMode, PointerEvent, RelativePointerEvent, ScrollEvent, ScrollSource,
    ScrollState, SliderState, TabletEvent, TabletId, TabletPadAxisSource, TabletPadEvent,
    TabletPadEventKind, TabletPadId, TabletToolAxes, TabletToolEvent, TabletToolEventKind,
    TabletToolId, TabletToolType, TextInputOutcome, TextInputState, TouchEvent, TouchPhase,
    VirtualKeyState, VirtualListState,
};
pub use crate::render::{
    BlendMode, Border, BorderSides, BoxDecorations, BoxShadow, BoxShadows, BoxStyle, Canvas, Color,
    Container, CornerRadius, Dash, Element, Fill, GradientStop, IntoElement, LineCap, LineJoin,
    LinearGradient, NormalizedPoint, Oklab, Outline, Painter, PathBuilder, PathOp, RadialGradient,
    RendererPreference, StrokeStyle, canvas_el as canvas, column, container, grid, image,
    memo_el as memo, row, sprite, stack, text, wrap,
};
pub use crate::sprite::{Fps, FpsExt, Frames, PlaybackMode, Sprite, SpriteFrame, SpriteSheet};
pub use crate::subscription::{IntoSubscriptionKey, Subscription, SubscriptionKey, Subscriptions};
pub use crate::surface::{
    Anchor, BackgroundBlur, BufferRetention, ColorSpace, InputMode, IntoSurfaceKey,
    KeyboardInteractivity, Layer, LayerSurface, LockSurface, PopupAnchor,
    PopupConstraintAdjustment, PopupGravity, PopupPositioner, PopupSurface, Surface, SurfaceKey,
    SurfaceKind, SurfaceProps, Surfaces, WindowDecoration, WindowIcon, WindowSurface,
};
pub use crate::system::{
    BacklightDevice, BatteryInfo, BatterySnapshot, BatterySummary, BootInfo, BrightnessSnapshot,
    ByteSize, CalendarDayCell, CalendarMonth, CalendarRow, DataRate, DdcMonitorInfo, EfiBootEntry,
    FileWatch, FileWatchEvent, FileWatchKind, FreqUnit, LocalDateTime, NetInterfaceKind,
    NetInterfaceSnapshot, NetLinkState, NetworkSnapshot, PipeWireNodeProps, PrivacyAccessEntry,
    PrivacyAccessKind, PrivacyAccessSource, PrivacySnapshot, RateUnit, SnapshotState, System,
    ThermalSnapshot, TimeFormat, TimeSnapshot, UsbDevice, summarize_batteries,
};
pub use crate::text::{
    Font, FontStyle, FontWeight, SharedStr, Text, TextAlign, TextBoundsMode, TextCursorMetrics,
    TextLayoutOptions, TextOverflow, TextSelectionMetrics, TextShadow, TextSpan,
};
pub use crate::timer::Timer;
#[cfg(feature = "gamma-control")]
pub use crate::wayland_ext::GammaRamp;
#[cfg(feature = "screencopy")]
pub use crate::wayland_ext::{
    CaptureAlpha, CaptureFrameMeta, CaptureOutputMode, CaptureStreamConfig, CaptureStreamEvent,
    CaptureStreamFrame, CaptureTransport, CaptureTransportPreference, Screencopy, ScreencopyFrame,
    ScreencopyOptions, ScreencopyTarget,
};
#[cfg(feature = "ext-workspace")]
pub use crate::wayland_ext::{
    ExtWorkspace, ExtWorkspaceCapabilities, ExtWorkspaceGroupId, ExtWorkspaceGroupInfo,
    ExtWorkspaceId, ExtWorkspaceInfo, ExtWorkspaceSnapshot, ExtWorkspaceState,
};
#[cfg(feature = "foreign-toplevel")]
pub use crate::wayland_ext::{
    ForeignToplevel, ForeignToplevelId, ForeignToplevelInfo, ForeignToplevelSnapshot,
    ForeignToplevelState,
};
#[cfg(feature = "input-method")]
pub use crate::wayland_ext::{
    InputMethod, InputMethodEvent, InputMethodState, InputMethodTextChangeCause, InputMethodUpdate,
};
#[cfg(feature = "output-power")]
pub use crate::wayland_ext::{OutputPower, OutputPowerEvent, OutputPowerMode};
#[cfg(feature = "session-lock")]
pub use crate::wayland_ext::{SessionLock, SessionLockEvent};

#[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
pub use crate::audio::{
    Audio, AudioCaptureConfig, AudioCaptureFrame, AudioCaptureTarget, AudioCard,
    AudioChannelPosition, AudioClient, AudioDevice, AudioDirection, AudioEvent, AudioPort,
    AudioPortAvailability, AudioPortTarget, AudioProfile, AudioSnapshot, AudioStream, AudioTarget,
    AudioVolume,
};
#[cfg(any(
    feature = "pipewire",
    feature = "pulseaudio",
    feature = "alsa",
    feature = "audio-playback"
))]
pub use crate::audio::{AudioPlayer, SoundAsset, SoundData, SoundId, SoundPlay, SoundPreset};

#[cfg(feature = "control-ipc")]
pub use crate::control::{Control, ControlRequest, Signal};

#[cfg(feature = "hyprland-ipc")]
pub use crate::compositor::hyprland::{
    ClientInfo, CursorPos, Hyprland, HyprlandClient, HyprlandDevices, HyprlandEvent,
    HyprlandKeyboard, HyprlandLayout, HyprlandMouse, HyprlandOption, HyprlandOptionValue,
    HyprlandVersion, HyprlandWorkspaceRef, KeyboardLayoutSwitch, MonitorInfo, WorkspaceId,
    WorkspaceInfo, WorkspaceRuleInfo, WorkspaceType,
};

#[cfg(feature = "sway-ipc")]
pub use crate::compositor::sway::{Sway, SwayClient, SwayEvent, SwayOutput, SwayWorkspace};

#[cfg(any(feature = "hyprland-ipc", feature = "sway-ipc"))]
pub use crate::compositor::{
    Compositor, CompositorClient, CompositorEvent, CompositorWorkspace, WorkspaceTarget,
};

#[cfg(feature = "dbus")]
pub use crate::dbus::{
    AccountsClient, AccountsSnapshot, AvahiClient, AvahiSnapshot, BluetoothAgentEvent,
    BluetoothAgentReply, BluetoothAgentRequest, BluetoothClient, BluetoothSnapshot, ColordClient,
    ColordSnapshot, CupsEvent, Dbus, DbusActionLane, DbusActionReply, DbusActionResult, DbusBus,
    DbusClient, DbusSignalEvent, DbusValue, DesktopNotification, FprintClient, FprintDeviceInfo,
    FprintEnrollEvent, FprintEnrollOptions, FprintEnrollResult, FprintEvent, FprintFinger,
    FprintVerifyFinger, FprintVerifyOptions, FprintVerifyResult, FwupdClient, FwupdSnapshot,
    GameModeClient, GameModeSnapshot, GeoClueClient, GeoClueSnapshot, HostnameClient,
    HostnameSnapshot, HotspotOptions, KdeConnectClient, KdeConnectSnapshot, LocaleClient,
    LocaleSnapshot, LogindClient, LogindEvent, LogindPowerCapabilities, LogindSnapshot,
    ModemClient, ModemSnapshot, MprisClient, MprisEvent, MprisLoopStatus, MprisPlaybackStatus,
    MprisSnapshot, NetworkManagerClient, NetworkManagerSnapshot, NmSecretAgentEvent,
    NmSecretAgentReply, NmSecretAgentRequest, NmVpnState, NotificationCapabilities,
    NotificationCloseReason, NotificationEvent, NotificationUrgency, NotificationsClient,
    OutgoingNotification, PackageKitClient, PackageKitSnapshot, PolkitActionDescription,
    PolkitAgentEvent, PolkitAgentOptions, PolkitAgentReply, PolkitAuthRequest, PolkitAuthResult,
    PolkitAuthorityFeatures, PolkitAuthoritySnapshot, PolkitCheckFlags, PolkitClient,
    PolkitIdentity, PolkitIdentityKind, PolkitImplicitAuthorization, PolkitSubject,
    PolkitTemporaryAuthorization, PortalClient, PortalColorScheme, PortalFileChoice,
    PortalFileChooserOptions, PortalFileChooserResult, PortalFileFilter, PortalInhibitFlags,
    PortalOpenUriOptions, PortalPersistMode, PortalReply, PortalRestoreToken,
    PortalSaveFilesOptions, PortalScreenCastCapabilities, PortalScreenCastCursorMode,
    PortalScreenCastOptions, PortalScreenCastResult, PortalScreenCastSourceType,
    PortalScreenCastStream, PortalScreenshotOptions, PortalSettingsSnapshot, PowerAction,
    PowerActionSupport, PowerProfileKind, PowerProfileSnapshot, PowerProfilesClient,
    ScheduledShutdownAction, ScheduledShutdownInfo, ScreenSaverClient, ScreenSaverInhibitor,
    ScreenSaverServerEvent, ScreenSaverSnapshot, SecretsClient, SensorOrientation,
    SensorProxySnapshot, SensorsClient, SystemdClient, SystemdUnitsSnapshot, TimedateClient,
    TimedateSnapshot, TrayClient, TrayEvent, TrayItemSnapshot, TrayMenuItem, TrayMenuLayout,
    UDisksClient, UDisksFormatOptions, UDisksMountOptions, UDisksSmartHealth, UDisksSnapshot,
    UPowerBatteryLevel, UPowerChargeThresholdSettings, UPowerClient, UPowerKbdBacklight,
    UPowerSnapshot, UPowerWarningLevel, UserAccount, WifiConnectOptions, WifiEnterpriseOptions,
};
#[cfg(feature = "global-shortcuts")]
pub use crate::dbus::{BoundGlobalShortcut, GlobalShortcutDescriptor, GlobalShortcutEvent};

#[cfg(feature = "pam")]
pub use crate::pam::{
    Pam, PamAuthOptions, PamAuthOutcome, PamClient, PamEvent, PamStatus, SecretBytes, SecretString,
};

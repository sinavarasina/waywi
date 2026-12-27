//! Compile-time and runtime session capability registry.

use std::collections::BTreeSet;

use crate::error::{Error, Result};

/// Capabilities detected at compile time and probed from the Wayland/desktop session at startup.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Capability {
    /// Active Wayland compositor connection.
    Wayland,
    /// `zwlr_layer_shell_v1` protocol for panels, compact floating surfaces, and overlays.
    LayerShell,
    /// `xdg_wm_base` protocol for explicit fallback toplevel windows and `xdg_popup` menus.
    XdgShell,
    /// `xdg_activation_v1` protocol for Wayland focus-handoff activation tokens.
    XdgActivation,
    /// `wp_fractional_scale_v1` + `wp_viewporter` fractional scaling support.
    FractionalScale,
    /// `wp_viewporter` destination scaling support.
    Viewporter,
    /// Wayland seat pointer input capability.
    PointerInput,
    /// Wayland seat keyboard input capability.
    KeyboardInput,
    /// Wayland seat touch input capability.
    TouchInput,
    /// CPU software renderer (`renderer-software` feature).
    SoftwareRenderer,
    /// GPU hardware/WGPU vector renderer (`renderer-gpu` feature + available GPU adapter).
    GpuRenderer,
    /// Text shaping and rasterization (`text` feature).
    Text,
    /// PNG decoding (`image-png` feature).
    ImagePng,
    /// JPEG decoding (`image-jpeg` feature).
    ImageJpeg,
    /// SVG parsing and rasterization (`image-svg` feature).
    ImageSvg,
    /// Animated GIF decoding (`image-gif` feature).
    ImageGif,
    /// Keyed sprite/frame animation scheduler (`animation` feature).
    Animation,
    /// Single-instance local socket and POSIX signal triggers (`control-ipc` feature).
    ControlIpc,
    /// Hyprland IPC connectivity (`hyprland-ipc` feature).
    HyprlandIpc,
    /// Sway IPC connectivity (`sway-ipc` feature).
    SwayIpc,
    /// PipeWire audio backend (`pipewire` feature).
    PipeWire,
    /// PulseAudio client backend (`pulseaudio` feature).
    PulseAudio,
    /// ALSA mixer backend (`alsa` feature).
    Alsa,
    /// D-Bus integration (`dbus` feature).
    Dbus,
    /// XDG Desktop Portal global shortcuts (`global-shortcuts` feature + portal support).
    GlobalShortcuts,
    /// AT-SPI2 / AccessKit screen-reader accessibility bridge (`accessibility` feature).
    Accessibility,
    /// WebP image decoding (`image-webp` feature).
    ImageWebp,
    /// Audio playback engine (compressed codecs via `audio-playback` or native backend PCM output).
    AudioPlayback,
    /// Wayland clipboard / primary-selection data-control manager (`clipboard` feature + compositor support).
    Clipboard,
    /// Wayland `ext-idle-notify-v1` user idle monitor (`idle-notify` feature + compositor support).
    IdleNotify,
    /// Wayland `zwp_text_input_manager_v3` IME composition and preedit support (`ime` feature + compositor support).
    TextInput,
    /// Active seat XKB keyboard layout inspection.
    KeyboardLayout,
    /// Wayland `zwp_pointer_gestures_v1` multi-finger touchpad gestures (`pointer-gestures` feature + compositor support).
    PointerGestures,
    /// Wayland `zwp_tablet_manager_v2` graphics tablet / stylus / pad support (`tablet` feature + compositor support).
    TabletInput,
    /// Wayland `wp_cursor_shape_v1` server-side cursor shapes (`cursor-shape` feature + compositor support).
    CursorShape,
    /// Wayland `ext_session_lock_v1` native session lockscreen protocol (`session-lock` feature + compositor support).
    SessionLock,
    /// Wayland screen/output pixel capture (`ext_image_copy_capture_v1` or `zwlr_screencopy_manager_v1`, `screencopy` feature).
    Screencopy,
    /// Zero-copy GPU DMA-BUF screen capture (`screencopy` + `renderer-gpu` + Vulkan DMA-BUF import + `zwp_linux_dmabuf_v1` + `libgbm`).
    ScreencopyDmabuf,
    /// Wayland per-window pixel capture (`ext_image_copy_capture_v1` +
    /// `ext_foreign_toplevel_image_capture_source_manager_v1` + `ext_foreign_toplevel_list_v1`,
    /// requiring both `screencopy` and `foreign-toplevel` features).
    ToplevelScreencopy,
    /// Wayland foreign toplevel window listing (`zwlr_foreign_toplevel_management_v1` or `ext_foreign_toplevel_list_v1`, `foreign-toplevel` feature).
    ForeignToplevel,
    /// Wayland foreign toplevel window control actions (`zwlr_foreign_toplevel_management_v1`, `foreign-toplevel` feature).
    ForeignToplevelControl,
    /// Wayland `ext_workspace_v1` cross-compositor workspace protocol (`ext-workspace` feature + compositor support).
    ExtWorkspace,
    /// Core Wayland `wl_data_device_manager` Drag & Drop support.
    DragAndDrop,
    /// Wayland `zxdg_decoration_manager_v1` server/client window decoration negotiation.
    XdgDecoration,
    /// Wayland `zwp_idle_inhibit_manager_v1` per-surface idle inhibition (`idle-inhibit` feature + compositor support).
    IdleInhibit,
    /// Wayland `zwp_virtual_keyboard_v1` virtual keyboard input injection (`virtual-keyboard` feature + compositor support).
    VirtualKeyboard,
    /// Wayland `zwp_input_method_v2` on-screen keyboard / input method provider (`input-method` feature + compositor support).
    InputMethod,
    /// Wayland `zwp_pointer_constraints_v1` pointer lock and confinement (`pointer-constraints` feature + compositor support).
    PointerConstraints,
    /// Wayland `zwp_relative_pointer_v1` unaccelerated relative pointer deltas (`pointer-constraints` feature + compositor support).
    RelativePointer,
    /// Audio PCM/level capture and sink loopback monitoring (`pipewire`, `pulseaudio`, or `alsa` feature).
    AudioCapture,
    /// Wayland `ext_background_effect_v1` native compositor backdrop blur (`background-effect` feature + compositor support).
    BackgroundEffect,
    /// Wayland `xdg_toplevel_icon_v1` toplevel window icons (`toplevel-icon` feature + compositor support).
    ToplevelIcon,
    /// Wayland `zwlr_gamma_control_manager_v1` output gamma / color temperature control (`gamma-control` feature + compositor support).
    GammaControl,
    /// Wayland `wp_color_management_v1` surface/output color spaces and HDR metadata (`color-management` feature + compositor support).
    ColorManagement,
    /// Wayland `zwlr_output_power_management_v1` per-output DPMS observation and control (`output-power` feature + compositor support).
    OutputPower,
    /// Linux-PAM user authentication (`pam` feature + runtime `libpam.so.0` availability).
    Pam,
}

/// Snapshot of runtime and compile-time capabilities exposed by the runtime and `EffectCtx`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Capabilities {
    supported: BTreeSet<Capability>,
}

impl Capabilities {
    /// Creates an empty capability registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns `true` if `cap` is supported and available in the current session.
    #[must_use]
    pub fn has(&self, cap: Capability) -> bool {
        self.supported.contains(&cap)
    }

    /// Enables or disables a capability flag.
    pub fn set(&mut self, cap: Capability, enabled: bool) {
        if enabled {
            self.supported.insert(cap);
        } else {
            self.supported.remove(&cap);
        }
    }

    /// Returns `Ok(())` if `cap` is available, or `Err(Error::unsupported_capability(cap))`.
    pub fn require(&self, cap: Capability) -> Result<()> {
        if self.has(cap) {
            Ok(())
        } else {
            Err(Error::unsupported_capability(cap))
        }
    }

    /// Updates Wayland protocol and seat capabilities from a live [`Capabilities`] snapshot
    /// without clobbering runtime-probed IPC, GPU, audio, or accessibility flags.
    pub fn refresh_wayland_from(&mut self, wl_caps: &Self) {
        const WAYLAND_CAPS: [Capability; 34] = [
            Capability::Wayland,
            Capability::LayerShell,
            Capability::XdgShell,
            Capability::XdgActivation,
            Capability::FractionalScale,
            Capability::Viewporter,
            Capability::PointerInput,
            Capability::KeyboardInput,
            Capability::KeyboardLayout,
            Capability::TouchInput,
            Capability::PointerGestures,
            Capability::TabletInput,
            Capability::IdleNotify,
            Capability::Clipboard,
            Capability::TextInput,
            Capability::CursorShape,
            Capability::SessionLock,
            Capability::Screencopy,
            Capability::ToplevelScreencopy,
            Capability::ForeignToplevel,
            Capability::ForeignToplevelControl,
            Capability::ExtWorkspace,
            Capability::DragAndDrop,
            Capability::XdgDecoration,
            Capability::IdleInhibit,
            Capability::VirtualKeyboard,
            Capability::InputMethod,
            Capability::PointerConstraints,
            Capability::RelativePointer,
            Capability::BackgroundEffect,
            Capability::ToplevelIcon,
            Capability::GammaControl,
            Capability::ColorManagement,
            Capability::OutputPower,
        ];
        for cap in WAYLAND_CAPS {
            self.set(cap, wl_caps.has(cap));
        }
    }

    /// Iterates over all currently supported capabilities in deterministic order.
    pub fn iter(&self) -> impl Iterator<Item = Capability> + use<'_> {
        self.supported.iter().copied()
    }
}

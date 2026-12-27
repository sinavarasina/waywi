//! # WayWi
//!
//! A compiled Wayland widget toolkit in Rust designed for high-density system
//! utilities, OSDs, panels, and compositor overlays.
//!
//! `waywi` is the thin public facade crate re-exporting the layered WayWi workspace
//! (`waywi-core`, `waywi-ui`, `waywi-render`, `waywi-wayland`, `waywi-system`, `waywi-desktop`,
//! `waywi-control`, `waywi-compositor`, `waywi-audio`, `waywi-dbus`, `waywi-accessibility`, and
//! `waywi-runtime`).
//!
//! ## Core Model
//!
//! Applications implement [`Application`] using a Model-View-Update architecture:
//! - [`Application::init`] runs once and loads static resources via [`EffectCtx`].
//! - [`Application::update`] handles typed messages and runs bounded side effects.
//! - [`Application::view`] returns [`Surfaces<Message>`] built into scoped double-buffered frame
//!   arenas.
//! - [`Application::subscriptions`] declares timers, system samplers, audio, and IPC streams.

pub mod prelude;

pub use waywi_runtime::{
    accessibility, animation, app, capabilities, desktop, display, effect, error, geometry, image,
    input, render, sprite, subscription, surface, system, text, timer,
};

#[cfg(any(
    feature = "pipewire",
    feature = "pulseaudio",
    feature = "alsa",
    feature = "audio-playback"
))]
pub use waywi_runtime::audio;
#[cfg(feature = "clipboard")]
pub use waywi_runtime::clipboard;
#[cfg(any(feature = "hyprland-ipc", feature = "sway-ipc"))]
pub use waywi_runtime::compositor;
#[cfg(feature = "control-ipc")]
pub use waywi_runtime::control;
#[cfg(feature = "dbus")]
pub use waywi_runtime::dbus;
#[cfg(feature = "idle-notify")]
pub use waywi_runtime::idle;
#[cfg(feature = "pam")]
pub use waywi_runtime::pam;
#[cfg(any(
    feature = "session-lock",
    feature = "screencopy",
    feature = "foreign-toplevel",
    feature = "ext-workspace",
    feature = "gamma-control",
    feature = "output-power",
    feature = "input-method"
))]
pub use waywi_runtime::wayland_ext;

pub use waywi_runtime::{
    App, Application, Capabilities, CapabilitiesExt, Capability, EffectCtx, Error, ErrorDomain,
    ErrorKind, GpuMemoryPolicy, HeadlessRuntime, MemoryConfig, Output, OutputId, OutputInfo,
    OutputTransform, Result, Surface, Surfaces, WaywiError,
};

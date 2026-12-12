//! # WayWi
//!
//! A compiled Wayland widget toolkit in Rust designed for high-density system
//! utilities, OSDs, panels, and compositor overlays.
//!
//! ## Core Model
//!
//! Applications implement [`Application`] using a Model-View-Update architecture:
//! - [`Application::init`] runs once and loads static resources via [`EffectCtx`].
//! - [`Application::update`] handles typed messages and runs bounded side effects.
//! - [`Application::view`] returns [`Surfaces<Message>`] built into scoped double-buffered frame
//!   arenas.
//! - [`Application::subscriptions`] declares timers, system samplers, audio, and IPC streams.

#![warn(clippy::all)]
#![deny(unsafe_op_in_unsafe_fn)]
#![deny(clippy::undocumented_unsafe_blocks)]

pub(crate) mod arena;
pub(crate) mod asset;
pub(crate) mod memory;
pub(crate) mod reconcile;
pub(crate) mod sync;
pub(crate) mod wayland;

pub mod accessibility;
pub mod animation;
pub mod app;
#[cfg(any(
    feature = "pipewire",
    feature = "pulseaudio",
    feature = "alsa",
    feature = "audio-playback"
))]
pub mod audio;
pub mod capabilities;
#[cfg(feature = "clipboard")]
pub mod clipboard;
#[cfg(any(feature = "hyprland-ipc", feature = "sway-ipc"))]
pub mod compositor;
#[cfg(feature = "control-ipc")]
pub mod control;
#[cfg(feature = "dbus")]
pub mod dbus;
pub mod desktop;
pub mod display;
pub mod effect;
pub mod error;
pub mod geometry;
#[cfg(feature = "idle-notify")]
pub mod idle;
pub mod image;
pub mod input;
pub mod prelude;
pub mod render;
pub mod sprite;
pub mod subscription;
pub mod surface;
pub mod system;
pub mod text;
pub mod timer;
#[cfg(any(
    feature = "session-lock",
    feature = "screencopy",
    feature = "foreign-toplevel",
    feature = "ext-workspace",
    feature = "gamma-control",
    feature = "input-method"
))]
pub mod wayland_ext;

pub use app::{App, Application, GpuMemoryPolicy, HeadlessRuntime, MemoryConfig};
pub use capabilities::{Capabilities, Capability};
pub use display::{Output, OutputId, OutputInfo, OutputTransform};
pub use effect::EffectCtx;
pub use error::{ErrorKind, Result, WaywiError};
pub use surface::{Surface, Surfaces};

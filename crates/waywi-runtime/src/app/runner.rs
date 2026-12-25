use std::path::PathBuf;

use wayland_client::Connection;

use crate::effect::EffectCtx;
use crate::error::{Result, WaywiError};
use crate::subscription::Subscriptions;
use crate::surface::Surfaces;

use super::event_loop::run_event_loop;
use super::memory::MemoryConfig;

/// Model-View-Update trait defining a WayWi application.
pub trait Application: Sized {
    /// Immutable-per-view application state updated cleanly inside [`Application::update`].
    type State;
    /// Discrete event/message type produced by input handlers, timers, and IPC subscriptions.
    type Message: Clone + 'static;

    /// Initializes application state once when the runtime connects.
    fn init(ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State>;

    /// Processes a single message, mutating state and optionally triggering controlled side effects.
    fn update(
        state: &mut Self::State,
        msg: Self::Message,
        ctx: &mut EffectCtx<'_, Self::Message>,
    ) -> Result<()>;

    /// Declares desired Wayland surfaces and their UI trees for the current state.
    fn view(state: &Self::State) -> Surfaces<Self::Message>;

    /// Declares active timers, system samplers, audio/IPC streams, and control triggers.
    fn subscriptions(_state: &Self::State) -> Subscriptions<Self::Message> {
        Subscriptions::none()
    }
}

/// Entry-point builder for running a [`Application`] on a Wayland session.
#[derive(Debug, Default, Clone)]
pub struct App {
    pub(crate) name: Option<String>,
    pub(crate) control_socket_override: Option<PathBuf>,
    pub(crate) renderer_preference: crate::render::RendererPreference,
    pub(crate) memory_config: MemoryConfig,
    pub(crate) motion_preference: crate::animation::MotionPreference,
}

impl App {
    /// Creates a new WayWi application runner with default configuration.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Selects whether to prefer GPU hardware rendering
    /// ([`RendererPreference::Auto`](crate::render::RendererPreference::Auto)), force CPU `wl_shm`
    /// ([`RendererPreference::Software`](crate::render::RendererPreference::Software)), or require GPU
    /// hardware rendering ([`RendererPreference::Gpu`](crate::render::RendererPreference::Gpu)).
    #[must_use]
    pub fn renderer(mut self, preference: crate::render::RendererPreference) -> Self {
        self.renderer_preference = preference;
        self
    }

    /// Configures runtime buffer retention and cache limits (presets: [`MemoryConfig::balanced`],
    /// [`MemoryConfig::low_memory`], [`MemoryConfig::high_throughput`]).
    #[must_use]
    pub fn memory(mut self, config: MemoryConfig) -> Self {
        self.memory_config = config;
        self
    }

    /// Configures whether retained element transitions animate smoothly
    /// ([`MotionPreference::Full`](crate::animation::MotionPreference::Full)) or snap immediately
    /// to their target values
    /// ([`MotionPreference::Reduced`](crate::animation::MotionPreference::Reduced)).
    #[must_use]
    pub fn motion(mut self, preference: crate::animation::MotionPreference) -> Self {
        self.motion_preference = preference;
        self
    }

    /// Sets the logical application identifier (used for default control socket and surface
    /// identification when omitted).
    #[must_use]
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Overrides the default single-instance Unix control socket path.
    #[must_use]
    pub fn control_socket(mut self, path: impl Into<PathBuf>) -> Self {
        self.control_socket_override = Some(path.into());
        self
    }

    /// Connects to `$WAYLAND_DISPLAY` and runs `A` until quit or surface close.
    pub fn run<A: Application>(self) -> Result<()> {
        let conn = Connection::connect_to_env().map_err(|e| {
            WaywiError::wayland_connection(format!("failed to connect to Wayland display: {e}"))
        })?;
        run_event_loop::<A>(self, conn)
    }

    /// Runs `A` directly on a pre-established `wayland_client::Connection` (for embedded
    /// compositors and in-process `wayland-server` protocol testing; requires the opt-in
    /// `wayland-interop` feature).
    #[cfg(feature = "wayland-interop")]
    pub fn run_on_connection<A: Application>(self, conn: Connection) -> Result<()> {
        run_event_loop::<A>(self, conn)
    }
}

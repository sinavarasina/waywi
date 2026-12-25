//! Shared surface presentation outcome shared across render, Wayland, and runtime layers.

/// Outcome of attempting to present a Wayland surface through the active renderer backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WaylandPresentOutcome {
    /// Frame was rendered and committed directly via hardware GPU swapchain.
    Committed,
    /// Surface is bound to a GPU swapchain, but presentation is temporarily deferred
    /// (e.g. DPMS off, occluded, timeout, or awaiting compositor frame callback).
    /// Callers must not fall back to `wl_shm` on this `wl_surface`.
    Deferred,
    /// Surface is not bound to a GPU swapchain (software backend, or GPU target cannot be
    /// created for this surface) and may be presented via `wl_shm`.
    FallbackToShm,
}

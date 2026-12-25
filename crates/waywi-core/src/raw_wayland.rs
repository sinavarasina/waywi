//! Narrow zero-dependency raw Wayland display and surface handle contracts decoupling
//! `waywi-render` from `wayland-client`.

use std::ffi::c_void;
use std::fmt;
use std::ptr::NonNull;

/// Owned `'static` holder keeping a live `wl_display` connection alive for GPU backends
/// (such as `wgpu::InstanceDescriptor::new_with_display_handle`).
///
/// Implemented by `waywi-wayland` around a cloned `wayland_client::Connection`.
pub trait RawWaylandDisplayOwner: Send + Sync + fmt::Debug + 'static {
    /// Returns the raw `wl_display*` pointer, or `None` if unavailable.
    fn wayland_display_ptr(&self) -> Option<NonNull<c_void>>;
}

/// Non-owning raw `wl_display*` + `wl_surface*` pair used strictly during GPU swapchain creation.
///
/// # Safety Contract
/// Any GPU surface target created from a [`RawWaylandSurface`] MUST be destroyed before the
/// underlying `wl_surface` is destroyed.
#[derive(Debug, Clone, Copy)]
pub struct RawWaylandSurface {
    display: NonNull<c_void>,
    surface: NonNull<c_void>,
}

impl RawWaylandSurface {
    /// Constructs a raw Wayland surface handle from validated non-null pointers.
    ///
    /// # Safety
    /// `display` must be a valid `wl_display*` and `surface` must be a valid `wl_surface*`
    /// belonging to `display` that outlives any GPU surface target constructed from this handle.
    #[inline]
    #[must_use]
    pub const unsafe fn from_raw_parts(display: NonNull<c_void>, surface: NonNull<c_void>) -> Self {
        Self { display, surface }
    }

    #[inline]
    #[must_use]
    pub const fn display_ptr(self) -> NonNull<c_void> {
        self.display
    }

    #[inline]
    #[must_use]
    pub const fn surface_ptr(self) -> NonNull<c_void> {
        self.surface
    }
}

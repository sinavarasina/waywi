//! Bridges `wayland-client` connections and `WlSurface` proxies to Layer-0
//! [`waywi_core::RawWaylandDisplayOwner`] and [`waywi_core::RawWaylandSurface`] handles.

use std::ffi::c_void;
use std::ptr::NonNull;

use wayland_client::Connection;
use wayland_client::protocol::wl_surface::WlSurface;
use waywi_core::raw_wayland::{RawWaylandDisplayOwner, RawWaylandSurface};

/// `'static` owner keeping a `wayland_client::Connection` alive for GPU backends.
#[derive(Debug, Clone)]
pub struct WaylandDisplayOwner {
    conn: Connection,
}

impl WaylandDisplayOwner {
    /// Wraps a cloned `wayland_client::Connection` to extend `wl_display` lifetime for GPU backends.
    #[must_use]
    pub fn new(conn: &Connection) -> Self {
        Self { conn: conn.clone() }
    }
}

impl RawWaylandDisplayOwner for WaylandDisplayOwner {
    fn wayland_display_ptr(&self) -> Option<NonNull<c_void>> {
        #[cfg(feature = "wayland-system")]
        {
            NonNull::new(self.conn.backend().display_ptr().cast::<c_void>())
        }
        #[cfg(not(feature = "wayland-system"))]
        {
            // `wayland-client/system` is only enabled when `wayland-system` (`renderer-gpu`) is active.
            let _unused = &self.conn;
            None
        }
    }
}

/// Boxes a [`WaylandDisplayOwner`] for passing across the Layer-2 `waywi-render` boundary.
#[must_use]
pub fn boxed_display_owner(conn: &Connection) -> Box<dyn RawWaylandDisplayOwner> {
    Box::new(WaylandDisplayOwner::new(conn))
}

/// Extracts a non-owning [`RawWaylandSurface`] pair from `(conn, wl_surface)` when
/// `wayland-system` (`wayland-client/system`) is enabled.
///
/// # Safety Contract
/// Any GPU surface created from the returned handle MUST be destroyed before `wl_surface` is
/// destroyed.
#[must_use]
pub fn raw_wayland_surface(conn: &Connection, wl_surface: &WlSurface) -> Option<RawWaylandSurface> {
    #[cfg(feature = "wayland-system")]
    {
        use wayland_client::Proxy;
        let disp_ptr = NonNull::new(conn.backend().display_ptr().cast::<c_void>())?;
        let surf_ptr = NonNull::new(wl_surface.id().as_ptr().cast::<c_void>())?;
        // SAFETY: Both pointers come directly from the live `wayland_client::Connection` and
        // `WlSurface` belonging to that connection; callers destroy GPU surfaces before dropping
        // the `WlSurface`.
        Some(unsafe { RawWaylandSurface::from_raw_parts(disp_ptr, surf_ptr) })
    }
    #[cfg(not(feature = "wayland-system"))]
    {
        // Native GPU Wayland handles require `wayland-client/system` (`wayland-system`).
        let _unused = (conn, wl_surface);
        None
    }
}

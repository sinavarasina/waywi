//! SHM buffer presentation, external GPU surface handoff, damage tracking, and VSync callbacks.

use smithay_client_toolkit::globals::ProvidesBoundGlobal;
use wayland_client::QueueHandle;
use wayland_client::protocol::wl_surface::WlSurface;
use waywi_core::display::RetainedSurfaceKey;
use waywi_core::error::{Error as WaywiError, Result};
use waywi_core::geometry::{BufferRect, LogicalSize, ScaleFactor};
use waywi_core::memory::BufferRetention;
use waywi_core::present::WaylandPresentOutcome;

use crate::connection::WaylandState;
use crate::shm_pool::AcquireSlot;
use crate::surface_state::LiveWaylandSurface;
#[cfg(feature = "session-lock")]
use crate::surface_state::SurfaceRole;

impl WaylandState {
    /// Commits `wl_surface` when `key` is already configured.
    pub fn commit_if_configured(&self, key: RetainedSurfaceKey) {
        if let Some(surf) = self.surfaces.get(&key)
            && surf.configured
        {
            surf.role.wl_surface().commit();
        }
    }

    /// Arms a VSync `wl_surface.frame` callback on `key` when configured and not already armed,
    /// returning `true` if a new frame callback was requested.
    pub fn arm_frame_callback(&mut self, qh: &QueueHandle<Self>, key: RetainedSurfaceKey) -> bool {
        let Some(surf) = self.surfaces.get_mut(&key) else {
            return false;
        };
        if !surf.configured || surf.frame_pending {
            return false;
        }
        let wl = surf.role.wl_surface();
        wl.frame(qh, wl.clone());
        wl.commit();
        surf.frame_pending = true;
        true
    }

    fn apply_surface_scale(surf: &mut LiveWaylandSurface, logical_size: LogicalSize) {
        #[cfg(not(feature = "fractional-scale"))]
        // Logical destination sizing is only applied when `wp_viewport` is enabled.
        let _unused_size = logical_size;
        let wl = surf.role.wl_surface();
        #[cfg(feature = "fractional-scale")]
        if let Some(vp) = &surf.viewport {
            let dw = logical_size.width.0.max(1.0).round() as i32;
            let dh = logical_size.height.0.max(1.0).round() as i32;
            let desired = (1, Some((dw, dh)));
            if surf.applied_scale_state != Some(desired) {
                wl.set_buffer_scale(1);
                vp.set_destination(dw, dh);
                surf.applied_scale_state = Some(desired);
            }
            return;
        }
        let scale_int = surf.scale.integer_ceil();
        let desired = (scale_int, None);
        if surf.applied_scale_state != Some(desired) {
            wl.set_buffer_scale(scale_int);
            surf.applied_scale_state = Some(desired);
        }
    }

    /// Marks `damage` (or a full redraw) pending on `key`'s SHM pool.
    pub fn notify_surface_damage(
        &mut self,
        key: RetainedSurfaceKey,
        damage: &[BufferRect],
        full_redraw: bool,
    ) {
        if let Some(surf) = self.surfaces.get_mut(&key) {
            surf.pool.notify_damage(damage, full_redraw);
            surf.pending_redraw = true;
        }
    }

    /// Reclaims idle SHM pool slots across all surfaces according to their retention policy.
    pub fn trim_idle_shm_pools(&mut self) {
        for surf in self.surfaces.values_mut() {
            if surf.spec.buffer_retention == BufferRetention::ReleaseAfterCommit
                && !surf.pending_redraw
                && surf.pool.all_idle()
            {
                surf.pool.shrink_and_unmap();
            } else {
                surf.pool.trim_idle_slots();
            }
        }
    }

    /// Acquires an idle `wl_shm` buffer slot, invokes `render_fn`, attaches, damages, arms the
    /// frame callback, and commits `key`.
    pub fn present_surface_with<F>(
        &mut self,
        qh: &QueueHandle<Self>,
        key: RetainedSurfaceKey,
        logical_size: LogicalSize,
        scale: ScaleFactor,
        render_fn: F,
    ) -> Result<bool>
    where
        F: FnOnce(&mut [u8], u32, u32, u32, &[BufferRect]) -> Result<()>,
    {
        let Ok(wl_shm) = self.shm.bound_global() else {
            return Err(WaywiError::wayland_connection("wl_shm global not bound"));
        };

        let (buf_w, buf_h) = logical_size.to_buffer_ceil(scale);
        let Some(surf) = self.surfaces.get_mut(&key) else {
            return Ok(false);
        };
        if !surf.configured {
            surf.pending_redraw = true;
            return Ok(false);
        }

        let wl_surface = surf.role.wl_surface().clone();
        let acquire =
            surf.pool
                .acquire_for_draw(buf_w.as_u32(), buf_h.as_u32(), key, &wl_shm, qh)?;
        match acquire {
            AcquireSlot::AllBusy => {
                surf.pending_redraw = true;
                Ok(false)
            }
            AcquireSlot::Ready {
                slot,
                buffer,
                generation,
                pixels,
                stride,
                damage,
            } => {
                render_fn(pixels, buf_w.as_u32(), buf_h.as_u32(), stride, &damage)?;

                Self::apply_surface_scale(surf, logical_size);

                for rect in &damage {
                    wl_surface.damage_buffer(rect.x, rect.y, rect.width.max(1), rect.height.max(1));
                }

                if !surf.frame_pending {
                    wl_surface.frame(qh, wl_surface.clone());
                    surf.frame_pending = true;
                }

                #[cfg(feature = "session-lock")]
                if let SurfaceRole::SessionLock(ref mut sl) = surf.role {
                    sl.ack_pending_configure();
                }

                wl_surface.attach(Some(&buffer), 0, 0);
                wl_surface.commit();

                surf.pool.mark_committed(slot, generation);
                surf.pending_redraw = false;
                Ok(true)
            }
        }
    }

    /// Presents `key` via an external swapchain (GPU WSI), ensuring a GPU-bound `wl_surface`
    /// never mixes `wl_shm` buffer attaches.
    pub fn try_present_external_surface<F>(
        &mut self,
        qh: &QueueHandle<Self>,
        key: RetainedSurfaceKey,
        logical_size: LogicalSize,
        present_fn: F,
    ) -> Result<WaylandPresentOutcome>
    where
        F: FnOnce(&WlSurface, &mut dyn FnMut()) -> Result<WaylandPresentOutcome>,
    {
        let Some(surf) = self.surfaces.get_mut(&key) else {
            return Ok(WaylandPresentOutcome::Deferred);
        };
        if !surf.configured || surf.frame_pending {
            surf.pending_redraw = true;
            return Ok(WaylandPresentOutcome::Deferred);
        }
        Self::apply_surface_scale(surf, logical_size);
        let wl_surface = surf.role.wl_surface().clone();
        let was_gpu_bound = surf.gpu_bound;
        let mut armed_frame = false;
        let mut arm_frame_callback = || {
            if !armed_frame {
                #[cfg(feature = "session-lock")]
                if let SurfaceRole::SessionLock(ref mut sl) = surf.role {
                    sl.ack_pending_configure();
                }
                wl_surface.frame(qh, wl_surface.clone());
                armed_frame = true;
            }
        };
        let outcome = present_fn(&wl_surface, &mut arm_frame_callback)?;
        let Some(surf) = self.surfaces.get_mut(&key) else {
            return Ok(outcome);
        };
        match outcome {
            WaylandPresentOutcome::Committed => {
                surf.gpu_bound = true;
                surf.pending_redraw = false;
                if armed_frame {
                    surf.frame_pending = true;
                }
                Ok(WaylandPresentOutcome::Committed)
            }
            WaylandPresentOutcome::Deferred => {
                surf.gpu_bound = true;
                surf.pending_redraw = true;
                Ok(WaylandPresentOutcome::Deferred)
            }
            WaylandPresentOutcome::FallbackToShm => {
                if was_gpu_bound {
                    // Never fall back to `wl_shm` on a `wl_surface` that already bound a GPU
                    // swapchain; keep waiting until swapchain recovery or surface recreation.
                    surf.pending_redraw = true;
                    Ok(WaylandPresentOutcome::Deferred)
                } else {
                    Ok(WaylandPresentOutcome::FallbackToShm)
                }
            }
        }
    }
}

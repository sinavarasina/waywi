//! Surface lifecycle creation, spec synchronization, input regions, and teardown.

use smithay_client_toolkit::compositor::Region;
use wayland_client::{Proxy, QueueHandle};
use waywi_core::capabilities::Capability;
use waywi_core::display::RetainedSurfaceKey;
use waywi_core::error::{Error as WaywiError, Result};
use waywi_core::geometry::{Bounds, ScaleFactor};
use waywi_core::memory::BufferRetention;
use waywi_ui::surface::{BackgroundBlur, InputMode, SurfaceKind, SurfaceSpec};

use crate::connection::WaylandState;
use crate::layer_shell::{apply_layer_spec, create_layer_surface};
use crate::shm_pool::SurfaceShmPool;
use crate::surface_state::{LiveWaylandSurface, SurfaceRole};
use crate::xdg_shell::{apply_xdg_spec, create_xdg_popup, create_xdg_window, reposition_xdg_popup};

impl WaylandState {
    /// Creates and maps a live Wayland surface for `key` according to `spec`.
    pub fn create_surface(
        &mut self,
        qh: &QueueHandle<Self>,
        key: RetainedSurfaceKey,
        spec: &SurfaceSpec,
    ) -> Result<()> {
        if self.surfaces.contains_key(&key) {
            self.update_surface_spec(qh, key, spec)?;
            return Ok(());
        }

        let wl_surface = self.compositor.create_surface(qh);
        let wl_surface_id = wl_surface.id();

        #[cfg(feature = "fractional-scale")]
        let viewport = self
            .viewporter
            .as_ref()
            .map(|vp| vp.get_viewport(&wl_surface, qh, ()));
        #[cfg(feature = "fractional-scale")]
        let fractional_scale = self
            .fractional_scale_mgr
            .as_ref()
            .map(|mgr| mgr.get_fractional_scale(&wl_surface, qh, key));

        let output_obj = spec
            .output_id
            .and_then(|id| self.output_handles.get(&id))
            .or_else(|| {
                self.outputs
                    .first()
                    .and_then(|o| self.output_handles.get(&o.id))
            });

        let initial_scale = spec
            .output_id
            .and_then(|id| self.outputs.iter().find(|o| o.id == id))
            .or_else(|| self.outputs.first())
            .map(|o| o.scale_factor)
            .unwrap_or(ScaleFactor::ONE);

        // Attach per-surface protocol extensions before the role's initial `wl_surface.commit()`
        // so blur, color space, idle-inhibit, and pointer constraints take effect atomically.
        #[cfg(feature = "idle-inhibit")]
        if spec.inhibit_idle {
            self.idle_inhibit.sync_surface(&wl_surface, true, qh);
        }
        #[cfg(feature = "pointer-constraints")]
        if spec.pointer_constraint != waywi_ui::input::PointerConstraintMode::None {
            let ptr = self.pointers.first().map(|(_, p)| p);
            self.pointer_constraints
                .sync_surface(&wl_surface, spec.pointer_constraint, ptr, qh);
        }
        #[cfg(feature = "background-effect")]
        if spec.background_blur != BackgroundBlur::None {
            self.background_effect.sync_surface(
                &self.compositor,
                &wl_surface,
                spec.background_blur,
                spec.logical_size,
                qh,
            );
        }
        #[cfg(feature = "color-management")]
        if spec.color_space != waywi_ui::surface::ColorSpace::Default {
            self.color_management
                .sync_surface(&wl_surface, spec.color_space, qh);
        }

        let role = match spec.kind {
            SurfaceKind::Window => {
                let xdg = self
                    .xdg_shell
                    .as_ref()
                    .ok_or(WaywiError::unsupported_capability(Capability::XdgShell))?;
                SurfaceRole::Xdg(create_xdg_window(xdg, qh, wl_surface, spec))
            }
            SurfaceKind::Popup => {
                let xdg = self
                    .xdg_shell
                    .as_ref()
                    .ok_or(WaywiError::unsupported_capability(Capability::XdgShell))?;
                let popup_spec = spec.popup.ok_or_else(|| {
                    WaywiError::surface("SurfaceKind::Popup missing popup spec".to_owned())
                })?;
                let exact_parent = RetainedSurfaceKey {
                    surface_key: popup_spec.parent,
                    output_id: key.output_id,
                };
                let parent_surf = self
                    .surfaces
                    .get(&exact_parent)
                    .or_else(|| {
                        self.surfaces
                            .iter()
                            .find(|(rk, _)| rk.surface_key == popup_spec.parent)
                            .map(|(_, s)| s)
                    })
                    .ok_or_else(|| {
                        WaywiError::surface(
                            "xdg_popup parent surface is not currently mapped".to_owned(),
                        )
                    })?;
                let grab = self
                    .last_input_serial
                    .as_ref()
                    .map(|(seat, serial, _)| (seat, *serial));
                SurfaceRole::Popup(create_xdg_popup(
                    xdg,
                    qh,
                    wl_surface,
                    spec,
                    &parent_surf.role,
                    grab,
                )?)
            }
            SurfaceKind::Panel | SurfaceKind::Floating | SurfaceKind::Overlay => {
                let layer_shell = self
                    .layer_shell
                    .as_ref()
                    .ok_or(WaywiError::unsupported_capability(Capability::LayerShell))?;
                SurfaceRole::Layer(create_layer_surface(
                    layer_shell,
                    qh,
                    wl_surface,
                    spec,
                    output_obj,
                ))
            }
            SurfaceKind::SessionLock => {
                #[cfg(feature = "session-lock")]
                {
                    let out = output_obj.cloned().ok_or_else(|| {
                        WaywiError::surface(
                            "ext_session_lock_v1 requires a concrete wl_output".to_owned(),
                        )
                    })?;
                    SurfaceRole::SessionLock(
                        self.session_lock
                            .create_lock_surface(qh, key, wl_surface, &out)?,
                    )
                }
                #[cfg(not(feature = "session-lock"))]
                {
                    return Err(WaywiError::unsupported_capability(Capability::SessionLock));
                }
            }
        };

        self.surface_by_obj.insert(wl_surface_id.clone(), key);
        self.surfaces.insert(
            key,
            LiveWaylandSurface {
                pool: SurfaceShmPool::default(),
                #[cfg(feature = "fractional-scale")]
                fractional_scale,
                #[cfg(feature = "fractional-scale")]
                viewport,
                role,
                wl_surface_id,
                configured: false,
                configured_size: None,
                scale: initial_scale,
                applied_scale_state: None,
                frame_pending: false,
                pending_redraw: true,
                gpu_bound: false,
                reposition_token: 0,
                spec: spec.clone(),
            },
        );
        Ok(())
    }

    /// Synchronizes IME (`zwp_text_input_v3`) state for `key`.
    #[cfg(feature = "ime")]
    pub fn sync_ime_for_surface(
        &mut self,
        key: RetainedSurfaceKey,
        cfg: &waywi_ui::input::ImeConfig,
    ) {
        let Some(wl_id) = self.surfaces.get_mut(&key).map(|s| {
            s.spec.ime = cfg.clone();
            s.wl_surface_id.clone()
        }) else {
            return;
        };
        // `zwp_text_input_v3.commit()` commits IME state directly; no `wl_surface.commit()` needed.
        let _synced = self.ime.sync_surface(&wl_id, cfg);
    }

    /// Updates role, blur, color-space, idle-inhibit, pointer-constraint, and IME properties on a
    /// live Wayland surface when `spec` changes.
    pub fn update_surface_spec(
        &mut self,
        qh: &QueueHandle<Self>,
        key: RetainedSurfaceKey,
        spec: &SurfaceSpec,
    ) -> Result<()> {
        let Some(surf) = self.surfaces.get_mut(&key) else {
            return Ok(());
        };
        if surf.spec != *spec {
            let role_dirty = surf.spec.layer != spec.layer
                || surf.spec.anchor != spec.anchor
                || surf.spec.margin != spec.margin
                || surf.spec.logical_size != spec.logical_size
                || surf.spec.exclusive_zone != spec.exclusive_zone
                || surf.spec.keyboard_interactivity != spec.keyboard_interactivity
                || surf.spec.title != spec.title
                || surf.spec.namespace != spec.namespace
                || surf.spec.decoration != spec.decoration
                || surf.spec.popup != spec.popup;
            let deco_changed = surf.spec.decoration != spec.decoration;
            let blur_dirty = surf.spec.background_blur != spec.background_blur
                || (spec.background_blur != BackgroundBlur::None
                    && surf.spec.logical_size != spec.logical_size);
            let color_dirty = surf.spec.color_space != spec.color_space;
            let idle_dirty = surf.spec.inhibit_idle != spec.inhibit_idle;
            let constraint_dirty = surf.spec.pointer_constraint != spec.pointer_constraint;
            let ime_dirty = surf.spec.ime != spec.ime;

            if role_dirty {
                match &surf.role {
                    SurfaceRole::Layer(layer) => apply_layer_spec(layer, spec),
                    SurfaceRole::Xdg(window) => apply_xdg_spec(window, spec, deco_changed),
                    SurfaceRole::Popup(popup) => {
                        if (surf.spec.popup != spec.popup
                            || surf.spec.logical_size != spec.logical_size)
                            && let Some(ref xdg) = self.xdg_shell
                        {
                            surf.reposition_token = surf.reposition_token.wrapping_add(1);
                            reposition_xdg_popup(xdg, popup, spec, surf.reposition_token)?;
                        }
                    }
                    #[cfg(feature = "session-lock")]
                    SurfaceRole::SessionLock(_) => {}
                }
            }
            let wl_surface = surf.role.wl_surface().clone();
            let wl_id = surf.wl_surface_id.clone();
            #[cfg(feature = "session-lock")]
            let is_unconfigured_lock =
                matches!(surf.role, SurfaceRole::SessionLock(_)) && !surf.configured;
            #[cfg(not(feature = "session-lock"))]
            let is_unconfigured_lock = false;
            surf.spec = spec.clone();
            if surf.spec.buffer_retention == BufferRetention::ReleaseAfterCommit
                && !surf.pending_redraw
                && surf.pool.all_idle()
            {
                surf.pool.shrink_and_unmap();
            }
            #[cfg(feature = "idle-inhibit")]
            if idle_dirty {
                self.idle_inhibit
                    .sync_surface(&wl_surface, spec.inhibit_idle, qh);
            }
            #[cfg(not(feature = "idle-inhibit"))]
            // Idle inhibitor updates are only active with the `idle-inhibit` feature.
            let _unused_idle = idle_dirty;
            #[cfg(feature = "pointer-constraints")]
            if constraint_dirty {
                let ptr = self.pointers.first().map(|(_, p)| p);
                self.pointer_constraints.sync_surface(
                    &wl_surface,
                    spec.pointer_constraint,
                    ptr,
                    qh,
                );
            }
            #[cfg(not(feature = "pointer-constraints"))]
            // Pointer constraint updates are only active with the `pointer-constraints` feature.
            let _unused_constraint = constraint_dirty;
            #[cfg(feature = "background-effect")]
            if blur_dirty {
                self.background_effect.sync_surface(
                    &self.compositor,
                    &wl_surface,
                    spec.background_blur,
                    spec.logical_size,
                    qh,
                );
            }
            #[cfg(feature = "color-management")]
            if color_dirty {
                self.color_management
                    .sync_surface(&wl_surface, spec.color_space, qh);
            }
            // Only commit `wl_surface` when double-buffered surface/role state actually changed.
            if (role_dirty || blur_dirty || color_dirty) && !is_unconfigured_lock {
                wl_surface.commit();
            }
            #[cfg(feature = "ime")]
            if ime_dirty {
                let _synced = self.ime.sync_surface(&wl_id, &spec.ime);
            }
            #[cfg(not(feature = "ime"))]
            // IME updates are only active with the `ime` feature.
            let _unused_ime = (wl_id, ime_dirty);
            #[cfg(not(any(
                feature = "idle-inhibit",
                feature = "pointer-constraints",
                feature = "background-effect",
                feature = "color-management"
            )))]
            // Queue handle is only needed when surface extension features are enabled.
            let _unused_qh = qh;
        }
        Ok(())
    }

    /// Destroys a live Wayland surface and clears all extension state referencing it.
    pub fn destroy_surface(&mut self, key: RetainedSurfaceKey, detach_null_buffer: bool) {
        if let Some(mut surf) = self.surfaces.remove(&key) {
            self.surface_by_obj.remove(&surf.wl_surface_id);
            self.dnd.clear_surface(key);
            #[cfg(feature = "ime")]
            self.ime.clear_surface(&surf.wl_surface_id);
            #[cfg(feature = "pointer-gestures")]
            self.pointer_gestures.clear_surface(key);
            #[cfg(feature = "tablet")]
            self.tablet.clear_surface(&surf.wl_surface_id);
            #[cfg(feature = "idle-inhibit")]
            self.idle_inhibit.clear_surface(&surf.wl_surface_id);
            #[cfg(feature = "pointer-constraints")]
            self.pointer_constraints.clear_surface(&surf.wl_surface_id);
            #[cfg(feature = "background-effect")]
            self.background_effect.clear_surface(&surf.wl_surface_id);
            #[cfg(feature = "toplevel-icon")]
            if let SurfaceRole::Xdg(ref window) = surf.role {
                self.toplevel_icon
                    .clear_toplevel(&window.xdg_toplevel().id());
            }
            #[cfg(feature = "color-management")]
            self.color_management.clear_surface(&surf.wl_surface_id);
            if self.focused_keyboard_surface == Some(key) {
                self.focused_keyboard_surface = None;
                self.focused_keyboard_seat = None;
            }
            if self.pointer_focus_surface == Some(key) {
                self.pointer_focus_surface = None;
                self.pointer_focus_seat = None;
                self.last_pointer_enter = None;
                self.last_applied_cursor = None;
            }
            if self
                .last_input_serial
                .as_ref()
                .is_some_and(|(_, _, s)| s.id() == surf.wl_surface_id)
            {
                self.last_input_serial = None;
            }
            self.last_pointer_pos.remove(&key);
            self.active_touches.retain(|_, v| v.key != key);
            #[cfg(feature = "session-lock")]
            let is_session_lock = matches!(surf.role, SurfaceRole::SessionLock(_));
            #[cfg(not(feature = "session-lock"))]
            let is_session_lock = false;
            if detach_null_buffer
                && !surf.gpu_bound
                && !is_session_lock
                && !matches!(surf.role, SurfaceRole::Popup(_))
            {
                let wl = surf.role.wl_surface();
                wl.attach(None, 0, 0);
                wl.commit();
            }
            surf.pool.shrink_and_unmap();
            drop(surf);
            #[cfg(feature = "session-lock")]
            if is_session_lock {
                let any_remaining = self
                    .surfaces
                    .values()
                    .any(|s| matches!(s.role, SurfaceRole::SessionLock(_)));
                self.session_lock.maybe_unlock(any_remaining);
            }
        }
    }

    /// Applies the compositor input region (`wl_surface.set_input_region`) for `key`.
    pub fn apply_input_region(&self, key: RetainedSurfaceKey, mode: InputMode, rects: &[Bounds]) {
        let Some(surf) = self.surfaces.get(&key) else {
            return;
        };
        let wl = surf.role.wl_surface();
        match mode {
            InputMode::Full => {
                wl.set_input_region(None);
            }
            InputMode::PassThrough => {
                if let Ok(region) = Region::new(&self.compositor) {
                    wl.set_input_region(Some(region.wl_region()));
                }
            }
            InputMode::Selective => {
                if let Ok(region) = Region::new(&self.compositor) {
                    for r in rects {
                        let x = r.x.0.floor() as i32;
                        let y = r.y.0.floor() as i32;
                        let w = r.width.0.ceil().max(1.0) as i32;
                        let h = r.height.0.ceil().max(1.0) as i32;
                        region.add(x, y, w, h);
                    }
                    wl.set_input_region(Some(region.wl_region()));
                }
            }
        }
    }
}

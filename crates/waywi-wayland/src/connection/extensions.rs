//! Optional Wayland protocol extension dispatchers and imperative action entrypoints.

use wayland_client::{Proxy, QueueHandle};
use waywi_ui::input::CursorShape;

use crate::actions::DragStartRequest;
use crate::connection::WaylandState;

impl WaylandState {
    /// Synchronizes active `ext-idle-notify-v1` watches across all live Wayland seats.
    #[cfg(feature = "idle-notify")]
    pub fn sync_idle_watches(
        &mut self,
        desired: &[(std::time::Duration, bool)],
        qh: &QueueHandle<Self>,
    ) {
        let seats: Vec<_> = self.seat_state.seats().collect();
        self.idle.sync(&seats, desired, qh, &mut self.events);
    }

    /// Enables or disables clipboard/primary selection monitoring on the primary seat.
    #[cfg(feature = "clipboard")]
    pub fn set_clipboard_watching(
        &mut self,
        watching: bool,
        read_sensitive_payload: bool,
        qh: &QueueHandle<Self>,
    ) {
        let seat = self.seat_state.seats().next();
        self.clipboard
            .set_watching(watching, read_sensitive_payload, seat.as_ref(), qh);
    }

    /// Sets clipboard or primary-selection contents on the primary seat.
    #[cfg(feature = "clipboard")]
    pub fn set_clipboard_content(
        &mut self,
        selection: crate::clipboard::ClipboardSelection,
        entries: Vec<(String, Vec<u8>)>,
        qh: &QueueHandle<Self>,
    ) -> waywi_core::error::Result<()> {
        let seat = self.seat_state.seats().next();
        self.clipboard
            .set_selection(seat.as_ref(), selection, entries, qh)
    }

    /// Clears clipboard or primary-selection contents on the primary seat.
    #[cfg(feature = "clipboard")]
    pub fn clear_clipboard(
        &mut self,
        selection: crate::clipboard::ClipboardSelection,
        qh: &QueueHandle<Self>,
    ) -> waywi_core::error::Result<()> {
        let seat = self.seat_state.seats().next();
        self.clipboard
            .set_selection(seat.as_ref(), selection, Vec::new(), qh)
    }

    /// Invokes `f` with a shared borrow of `self.outputs` alongside a clipboard-setter closure,
    /// keeping internal seat and clipboard protocol state encapsulated inside `waywi-wayland`.
    #[cfg(feature = "clipboard")]
    pub fn with_outputs_and_clipboard<R>(
        &mut self,
        qh: &QueueHandle<Self>,
        f: impl FnOnce(
            &[waywi_core::display::OutputInfo],
            &mut dyn FnMut(
                crate::clipboard::ClipboardSelection,
                Vec<(String, Vec<u8>)>,
            ) -> waywi_core::error::Result<()>,
        ) -> R,
    ) -> R {
        let outputs = &self.outputs[..];
        let seat_state = &self.seat_state;
        let clipboard = &mut self.clipboard;
        let mut set_clip = |sel, entries| {
            let seat = seat_state.seats().next();
            clipboard.set_selection(seat.as_ref(), sel, entries, qh)
        };
        f(outputs, &mut set_clip)
    }

    /// Returns `true` if a foreign-toplevel protocol global is bound.
    #[cfg(feature = "foreign-toplevel")]
    #[must_use]
    pub fn foreign_toplevel_supported(&self) -> bool {
        self.foreign_toplevel.is_supported()
    }

    /// Returns a fresh foreign-toplevel snapshot if compositor state changed since the last read.
    #[cfg(feature = "foreign-toplevel")]
    pub fn take_foreign_toplevel_snapshot(
        &mut self,
    ) -> Option<crate::ext::ForeignToplevelSnapshot> {
        if self.foreign_toplevel.take_dirty() {
            Some(self.foreign_toplevel.snapshot(&self.output_by_obj))
        } else {
            None
        }
    }

    /// Builds a current foreign-toplevel snapshot unconditionally.
    #[cfg(feature = "foreign-toplevel")]
    #[must_use]
    pub fn foreign_toplevel_snapshot(&self) -> crate::ext::ForeignToplevelSnapshot {
        self.foreign_toplevel.snapshot(&self.output_by_obj)
    }

    /// Returns `true` if `ext_workspace_v1` is bound.
    #[cfg(feature = "ext-workspace")]
    #[must_use]
    pub fn ext_workspace_supported(&self) -> bool {
        self.ext_workspace.is_supported()
    }

    /// Returns a fresh `ext_workspace_v1` snapshot if compositor state changed since the last read.
    #[cfg(feature = "ext-workspace")]
    pub fn take_ext_workspace_snapshot(&mut self) -> Option<crate::ext::ExtWorkspaceSnapshot> {
        if self.ext_workspace.take_dirty() {
            Some(self.ext_workspace.snapshot(&self.output_by_obj))
        } else {
            None
        }
    }

    /// Builds a current `ext_workspace_v1` snapshot unconditionally.
    #[cfg(feature = "ext-workspace")]
    #[must_use]
    pub fn ext_workspace_snapshot(&self) -> crate::ext::ExtWorkspaceSnapshot {
        self.ext_workspace.snapshot(&self.output_by_obj)
    }

    /// Applies a cursor shape (`wp_cursor_shape_v1` or `CursorShape::Hidden`) using the active
    /// pointer enter serial, skipping redundant requests uniformly with or without `cursor-shape`.
    pub fn apply_cursor_shape(&mut self, shape: CursorShape) -> bool {
        let Some((ref pointer, serial)) = self.last_pointer_enter else {
            return false;
        };
        let pid = pointer.id();
        if self.last_applied_cursor == Some((pid.clone(), serial, shape)) {
            return false;
        }
        let applied = if shape == CursorShape::Hidden {
            pointer.set_cursor(serial, None, 0, 0);
            true
        } else {
            #[cfg(feature = "cursor-shape")]
            {
                self.cursor_shape.set_shape(pointer, serial, shape)
            }
            #[cfg(not(feature = "cursor-shape"))]
            {
                false
            }
        };
        if applied {
            self.last_applied_cursor = Some((pid, serial, shape));
        }
        applied
    }

    /// Returns `true` when Wayland DMA-BUF capture (`ext_image_copy_capture_v1` +
    /// `zwp_linux_dmabuf_v1` + runtime `libgbm.so.1`) is available on this connection.
    #[cfg(feature = "screencopy")]
    #[must_use]
    pub fn supports_dmabuf_capture(&self) -> bool {
        self.screencopy.supports_dmabuf_capture()
    }

    /// Starts an async one-shot screencopy request targeting an output, output sub-region, or
    /// foreign toplevel window.
    #[cfg(feature = "screencopy")]
    pub fn start_screencopy(
        &mut self,
        qh: &QueueHandle<Self>,
        request_id: u64,
        target: &crate::ext::ScreencopyTarget,
        options: crate::ext::ScreencopyOptions,
    ) -> waywi_core::error::Result<()> {
        use waywi_core::error::Error as WaywiError;

        let (out_sel, region) = match target {
            crate::ext::ScreencopyTarget::Output(o) => (o, None),
            crate::ext::ScreencopyTarget::Region { output, bounds } => (output, Some(*bounds)),
            #[cfg(feature = "foreign-toplevel")]
            crate::ext::ScreencopyTarget::Toplevel(id) => {
                if !(self.screencopy.supports_toplevel_capture()
                    && self.foreign_toplevel.has_ext_list())
                {
                    return Err(WaywiError::unsupported_capability(
                        waywi_core::capabilities::Capability::ToplevelScreencopy,
                    ));
                }
                let handle = self
                    .foreign_toplevel
                    .ext_handle_for_id(*id)
                    .cloned()
                    .ok_or_else(|| {
                        WaywiError::invalid_state(format!(
                            "screencopy: no ext_foreign_toplevel_handle_v1 matched for toplevel {id:?}"
                        ))
                    })?;
                return self
                    .screencopy
                    .start_toplevel_capture(request_id, &handle, options, qh);
            }
            #[cfg(feature = "foreign-toplevel")]
            crate::ext::ScreencopyTarget::ToplevelIdentifier(ident) => {
                if !(self.screencopy.supports_toplevel_capture()
                    && self.foreign_toplevel.has_ext_list())
                {
                    return Err(WaywiError::unsupported_capability(
                        waywi_core::capabilities::Capability::ToplevelScreencopy,
                    ));
                }
                let handle = self
                    .foreign_toplevel
                    .ext_handle_for_identifier(ident)
                    .cloned()
                    .ok_or_else(|| {
                        WaywiError::invalid_state(format!(
                            "screencopy: no ext_foreign_toplevel_handle_v1 found for identifier `{ident}`"
                        ))
                    })?;
                return self
                    .screencopy
                    .start_toplevel_capture(request_id, &handle, options, qh);
            }
        };
        let resolved = waywi_core::display::resolve_outputs(out_sel, &self.outputs);
        let out_info = resolved
            .first()
            .copied()
            .or_else(|| self.outputs.first())
            .ok_or_else(|| WaywiError::surface("screencopy: no Wayland output available"))?;
        let wl_out = self
            .output_handles
            .get(&out_info.id)
            .cloned()
            .ok_or_else(|| WaywiError::surface("screencopy: output handle missing"))?;
        self.screencopy.start_capture(
            request_id,
            out_info.id,
            &wl_out,
            region,
            out_info.logical_size,
            options,
            qh,
        )
    }

    /// Starts a persistent damage-tracked capture stream targeting an output, output sub-region,
    /// or foreign toplevel window.
    #[cfg(feature = "screencopy")]
    pub fn start_capture_stream(
        &mut self,
        qh: &QueueHandle<Self>,
        stream_id: u64,
        target: &crate::ext::ScreencopyTarget,
        config: crate::ext::CaptureStreamConfig,
        dmabuf_allowed: bool,
    ) -> waywi_core::error::Result<()> {
        use waywi_core::error::Error as WaywiError;

        let (out_sel, region) = match target {
            crate::ext::ScreencopyTarget::Output(o) => (o, None),
            crate::ext::ScreencopyTarget::Region { output, bounds } => (output, Some(*bounds)),
            #[cfg(feature = "foreign-toplevel")]
            crate::ext::ScreencopyTarget::Toplevel(id) => {
                if !(self.screencopy.supports_toplevel_capture()
                    && self.foreign_toplevel.has_ext_list())
                {
                    return Err(WaywiError::unsupported_capability(
                        waywi_core::capabilities::Capability::ToplevelScreencopy,
                    ));
                }
                let handle = self
                    .foreign_toplevel
                    .ext_handle_for_id(*id)
                    .cloned()
                    .ok_or_else(|| {
                        WaywiError::invalid_state(format!(
                            "screencopy stream: no ext_foreign_toplevel_handle_v1 matched for toplevel {id:?}"
                        ))
                    })?;
                return self.screencopy.start_toplevel_stream(
                    stream_id,
                    &handle,
                    config,
                    dmabuf_allowed,
                    qh,
                );
            }
            #[cfg(feature = "foreign-toplevel")]
            crate::ext::ScreencopyTarget::ToplevelIdentifier(ident) => {
                if !(self.screencopy.supports_toplevel_capture()
                    && self.foreign_toplevel.has_ext_list())
                {
                    return Err(WaywiError::unsupported_capability(
                        waywi_core::capabilities::Capability::ToplevelScreencopy,
                    ));
                }
                let handle = self
                    .foreign_toplevel
                    .ext_handle_for_identifier(ident)
                    .cloned()
                    .ok_or_else(|| {
                        WaywiError::invalid_state(format!(
                            "screencopy stream: no ext_foreign_toplevel_handle_v1 found for identifier `{ident}`"
                        ))
                    })?;
                return self.screencopy.start_toplevel_stream(
                    stream_id,
                    &handle,
                    config,
                    dmabuf_allowed,
                    qh,
                );
            }
        };
        let resolved = waywi_core::display::resolve_outputs(out_sel, &self.outputs);
        let out_info = resolved
            .first()
            .copied()
            .or_else(|| self.outputs.first())
            .ok_or_else(|| WaywiError::surface("screencopy stream: no Wayland output available"))?;
        let wl_out = self
            .output_handles
            .get(&out_info.id)
            .cloned()
            .ok_or_else(|| WaywiError::surface("screencopy stream: output handle missing"))?;
        crate::screencopy::WaylandScreencopyState::start_output_stream(
            self,
            stream_id,
            out_info.id,
            &wl_out,
            region,
            out_info.logical_size,
            config,
            dmabuf_allowed,
            qh,
        )
    }

    /// Stops and frees a persistent capture stream immediately.
    #[cfg(feature = "screencopy")]
    pub fn stop_capture_stream(&mut self, stream_id: u64) -> bool {
        self.screencopy.stop_stream(stream_id)
    }

    /// Confirms that the GPU renderer imported the stream's DMA-BUF ring slots.
    #[cfg(feature = "screencopy")]
    pub fn confirm_capture_stream_dmabuf(
        &mut self,
        qh: &QueueHandle<Self>,
        stream_id: u64,
        generation: u64,
    ) {
        crate::screencopy::stream::confirm_stream_dmabuf(self, stream_id, generation, qh);
    }

    /// Rejects the stream's DMA-BUF slots, retrying once with linear modifier before falling back
    /// cleanly to persistent reusable SHM.
    #[cfg(feature = "screencopy")]
    pub fn reject_capture_stream_dmabuf(
        &mut self,
        qh: &QueueHandle<Self>,
        stream_id: u64,
        generation: u64,
    ) {
        crate::screencopy::stream::reject_stream_dmabuf(self, stream_id, generation, qh);
    }

    /// Marks a capture stream ring slot idle after GPU blit or SHM decode completes.
    #[cfg(feature = "screencopy")]
    pub fn release_capture_stream_slot(
        &mut self,
        qh: &QueueHandle<Self>,
        stream_id: u64,
        slot_id: u32,
    ) {
        crate::screencopy::stream::release_stream_slot(self, stream_id, slot_id, qh);
    }

    /// Resumes a rate-limited capture stream after its `min_frame_interval` deadline fires.
    #[cfg(feature = "screencopy")]
    pub fn resume_capture_stream(&mut self, qh: &QueueHandle<Self>, stream_id: u64) {
        crate::screencopy::stream::resume_rate_limited_stream(self, stream_id, qh);
    }

    /// Applies an imperative foreign-toplevel control action.
    #[cfg(feature = "foreign-toplevel")]
    pub fn apply_foreign_toplevel_action(
        &self,
        action: &crate::actions::ForeignToplevelAction,
    ) -> bool {
        let seat = self.seat_state.seats().next();
        self.foreign_toplevel
            .apply_action(action, seat.as_ref(), &self.output_handles)
    }

    /// Applies an imperative `ext_workspace_v1` mutation.
    #[cfg(feature = "ext-workspace")]
    pub fn apply_ext_workspace_action(&self, action: &crate::actions::ExtWorkspaceAction) -> bool {
        self.ext_workspace.apply_action(action)
    }

    /// Commits pending `ext_workspace_v1` mutations.
    #[cfg(feature = "ext-workspace")]
    pub fn commit_ext_workspace(&self) {
        self.ext_workspace.commit();
    }

    /// Applies an imperative `zwp_virtual_keyboard_v1` action.
    #[cfg(feature = "virtual-keyboard")]
    pub fn apply_virtual_keyboard_action(
        &mut self,
        qh: &QueueHandle<Self>,
        action: &crate::actions::VirtualKeyboardAction,
    ) -> waywi_core::error::Result<()> {
        let seat = self.seat_state.seats().next();
        match action {
            crate::actions::VirtualKeyboardAction::Key { keycode, state } => self
                .virtual_keyboard
                .send_key(seat.as_ref(), qh, *keycode, *state),
            crate::actions::VirtualKeyboardAction::Modifiers {
                depressed,
                latched,
                locked,
                group,
            } => self.virtual_keyboard.send_modifiers(
                seat.as_ref(),
                qh,
                *depressed,
                *latched,
                *locked,
                *group,
            ),
            crate::actions::VirtualKeyboardAction::Keymap(km) => {
                self.virtual_keyboard.upload_keymap(seat.as_ref(), qh, km)
            }
        }
    }

    /// Acquires or releases the seat's `zwp_input_method_v2` handle lazily based on subscription state.
    #[cfg(feature = "input-method")]
    pub fn sync_input_method_subscription(&mut self, subscribed: bool, qh: &QueueHandle<Self>) {
        let seat = self.seat_state.seats().next();
        self.input_method
            .sync_subscription(subscribed, seat.as_ref(), qh);
    }

    /// Sends an atomic double-buffered `zwp_input_method_v2` update.
    #[cfg(feature = "input-method")]
    pub fn apply_input_method_update(
        &self,
        update: &crate::ext::InputMethodUpdate,
    ) -> waywi_core::error::Result<()> {
        self.input_method.apply_update(update)
    }

    /// Starts an outgoing `wl_data_device.start_drag` session from the last input serial.
    pub fn start_drag(&mut self, qh: &QueueHandle<Self>, req: DragStartRequest) -> bool {
        let Some((seat, serial, _)) = self.last_input_serial.clone() else {
            return false;
        };
        let Some(wl_surf) = self
            .surfaces
            .iter()
            .find(|(rk, _)| rk.surface_key == req.surface_key)
            .map(|(_, s)| s.role.wl_surface().clone())
        else {
            return false;
        };
        self.dnd
            .start_drag(&wl_surf, &seat, serial, req.entries, req.actions, qh)
    }

    /// Synchronizes an `xdg_toplevel` window's icon via `xdg_toplevel_icon_v1`, resolving any
    /// asset-backed bitmap via the caller-provided callback (keeping `waywi-wayland` decoupled
    /// from `waywi-render`).
    #[cfg(feature = "toplevel-icon")]
    pub fn sync_toplevel_icon(
        &mut self,
        qh: &QueueHandle<Self>,
        key: waywi_core::display::RetainedSurfaceKey,
        resolve_asset: impl FnOnce(
            waywi_core::asset::AssetId,
        ) -> Option<crate::toplevel_icon::ToplevelIconBitmap>,
    ) {
        let Some(surf) = self.surfaces.get(&key) else {
            return;
        };
        if let crate::surface_state::SurfaceRole::Xdg(ref window) = surf.role {
            self.toplevel_icon.sync_toplevel(
                window.xdg_toplevel(),
                surf.spec.window_icon.as_ref(),
                &self.shm,
                resolve_asset,
                qh,
            );
        }
    }

    /// Applies an imperative `zwlr_gamma_control_manager_v1` action.
    #[cfg(feature = "gamma-control")]
    pub fn apply_gamma_action(
        &mut self,
        qh: &QueueHandle<Self>,
        action: &crate::actions::GammaAction,
    ) -> bool {
        self.gamma_control
            .apply_action(action, &self.outputs, &self.output_handles, qh)
    }

    /// Applies an imperative `zwlr_output_power_management_v1` DPMS action.
    #[cfg(feature = "output-power")]
    pub fn apply_output_power_action(
        &mut self,
        qh: &QueueHandle<Self>,
        action: &crate::actions::OutputPowerAction,
    ) -> bool {
        self.output_power
            .apply_action(action, &self.outputs, &self.output_handles, qh)
    }

    /// Lazily binds or releases per-output `zwlr_output_power_v1` observers according to
    /// subscription state.
    #[cfg(feature = "output-power")]
    pub fn sync_output_power_subscription(
        &mut self,
        subscribed: bool,
        qh: &QueueHandle<Self>,
    ) -> bool {
        self.output_power
            .sync_subscription(subscribed, &self.output_handles, qh)
    }
}

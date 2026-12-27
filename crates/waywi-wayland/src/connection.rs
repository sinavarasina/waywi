//! Complete SCTK + Wayland protocol state dispatched from `calloop`.

mod capabilities;
mod extensions;
mod present;
mod surfaces;

use std::collections::{HashMap, VecDeque};
use std::fmt;

use smithay_client_toolkit::activation::ActivationState;
use smithay_client_toolkit::compositor::CompositorState;
use smithay_client_toolkit::output::OutputState;
use smithay_client_toolkit::registry::RegistryState;
use smithay_client_toolkit::seat::SeatState;
use smithay_client_toolkit::shell::wlr_layer::LayerShell;
use smithay_client_toolkit::shell::xdg::XdgShell;
use smithay_client_toolkit::shm::Shm;
use wayland_client::backend::ObjectId;
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_surface, wl_touch};
use wayland_client::{Connection, EventQueue, Proxy, QueueHandle};

#[cfg(feature = "fractional-scale")]
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1;
#[cfg(feature = "fractional-scale")]
use wayland_protocols::wp::viewporter::client::wp_viewporter;

use waywi_core::display::{OutputId, OutputInfo, RetainedSurfaceKey};
use waywi_core::error::{Error as WaywiError, Result};
use waywi_core::geometry::Point;
use waywi_ui::input::{CursorShape, Modifiers};

use crate::output::collect_outputs;
use crate::surface_state::{ActiveTouch, LiveWaylandSurface, WaylandEvent};

/// Complete SCTK + Wayland protocol state dispatched from `calloop`.
pub struct WaylandState {
    // DROP ORDER MATTERS:
    // 1. `Drop::drop` tears down DnD/clipboard FD sources and per-surface extensions, then clears
    //    `surfaces` before unlocking `session_lock` and destroying seat devices & manager globals.
    // 2. `screencopy` MUST remain declared before `foreign_toplevel` so `ExtImageCaptureSourceV1`
    //    and `ExtImageCopyCaptureSessionV1` drop before `ExtForeignToplevelHandleV1`.
    pub(crate) registry_state: RegistryState,
    pub(crate) compositor: CompositorState,
    pub(crate) output_state: OutputState,
    pub(crate) seat_state: SeatState,
    pub(crate) shm: Shm,
    pub(crate) layer_shell: Option<LayerShell>,
    pub(crate) xdg_shell: Option<XdgShell>,
    pub(crate) activation: Option<ActivationState>,
    #[cfg(feature = "fractional-scale")]
    pub(crate) viewporter: Option<wp_viewporter::WpViewporter>,
    #[cfg(feature = "fractional-scale")]
    pub(crate) fractional_scale_mgr:
        Option<wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1>,
    #[cfg(feature = "idle-notify")]
    pub(crate) idle: crate::idle_proto::WaylandIdleState,
    #[cfg(feature = "clipboard")]
    pub(crate) clipboard: crate::clipboard_proto::WaylandClipboardState,
    #[cfg(feature = "ime")]
    pub(crate) ime: crate::ime::WaylandImeState,
    #[cfg(feature = "pointer-gestures")]
    pub(crate) pointer_gestures: crate::pointer_gestures::WaylandPointerGesturesState,
    #[cfg(feature = "tablet")]
    pub(crate) tablet: crate::tablet::WaylandTabletState,
    pub(crate) dnd: crate::dnd::WaylandDndState,
    pub(crate) has_xdg_decoration: bool,
    #[cfg(feature = "cursor-shape")]
    pub(crate) cursor_shape: crate::cursor_shape::WaylandCursorShapeState,
    #[cfg(feature = "session-lock")]
    pub(crate) session_lock: crate::session_lock::WaylandSessionLockState,
    #[cfg(feature = "screencopy")]
    pub(crate) screencopy: crate::screencopy::WaylandScreencopyState,
    #[cfg(feature = "foreign-toplevel")]
    pub(crate) foreign_toplevel: crate::foreign_toplevel::WaylandForeignToplevelState,
    #[cfg(feature = "ext-workspace")]
    pub(crate) ext_workspace: crate::ext_workspace::WaylandExtWorkspaceState,
    #[cfg(feature = "idle-inhibit")]
    pub(crate) idle_inhibit: crate::idle_inhibit::WaylandIdleInhibitState,
    #[cfg(feature = "virtual-keyboard")]
    pub(crate) virtual_keyboard: crate::virtual_keyboard::WaylandVirtualKeyboardState,
    #[cfg(feature = "input-method")]
    pub(crate) input_method: crate::input_method::WaylandInputMethodState,
    #[cfg(feature = "pointer-constraints")]
    pub(crate) pointer_constraints: crate::pointer_constraints::WaylandPointerConstraintsState,
    #[cfg(feature = "background-effect")]
    pub(crate) background_effect: crate::background_effect::WaylandBackgroundEffectState,
    #[cfg(feature = "toplevel-icon")]
    pub(crate) toplevel_icon: crate::toplevel_icon::WaylandToplevelIconState,
    #[cfg(feature = "gamma-control")]
    pub(crate) gamma_control: crate::gamma_control::WaylandGammaControlState,
    #[cfg(feature = "output-power")]
    pub(crate) output_power: crate::output_power::WaylandOutputPowerState,
    #[cfg(feature = "color-management")]
    pub(crate) color_management: crate::color_management::WaylandColorManagementState,

    pub outputs: Vec<OutputInfo>,
    pub(crate) output_handles: HashMap<OutputId, wl_output::WlOutput>,
    pub(crate) output_by_obj: HashMap<ObjectId, OutputId>,
    pub surfaces: HashMap<RetainedSurfaceKey, LiveWaylandSurface>,
    pub(crate) surface_by_obj: HashMap<ObjectId, RetainedSurfaceKey>,

    pub(crate) keyboards: Vec<(wl_seat::WlSeat, wl_keyboard::WlKeyboard)>,
    pub(crate) pointers: Vec<(wl_seat::WlSeat, wl_pointer::WlPointer)>,
    pub(crate) touches: Vec<(wl_seat::WlSeat, wl_touch::WlTouch)>,
    pub(crate) has_keyboard: bool,
    pub(crate) has_pointer: bool,
    pub(crate) has_touch: bool,
    pub focused_keyboard_surface: Option<RetainedSurfaceKey>,
    pub(crate) focused_keyboard_seat: Option<ObjectId>,
    pub pointer_focus_surface: Option<RetainedSurfaceKey>,
    pub(crate) pointer_focus_seat: Option<ObjectId>,
    pub(crate) last_pointer_enter: Option<(wl_pointer::WlPointer, u32)>,
    pub(crate) last_applied_cursor: Option<(ObjectId, u32, CursorShape)>,
    pub(crate) last_input_serial: Option<(wl_seat::WlSeat, u32, wl_surface::WlSurface)>,
    pub last_pointer_pos: HashMap<RetainedSurfaceKey, Point>,
    pub(crate) active_touches: HashMap<i32, ActiveTouch>,
    pub(crate) modifiers: Modifiers,
    pub keyboard_layouts: Vec<String>,
    pub(crate) keyboard_layout_index: u32,

    pub events: VecDeque<WaylandEvent>,
}

impl fmt::Debug for WaylandState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WaylandState")
            .field("outputs", &self.outputs.len())
            .field("surfaces", &self.surfaces.len())
            .field("has_keyboard", &self.has_keyboard)
            .field("has_pointer", &self.has_pointer)
            .field("has_touch", &self.has_touch)
            .field("pending_events", &self.events.len())
            .finish_non_exhaustive()
    }
}

impl Drop for WaylandState {
    fn drop(&mut self) {
        // 1. Clean up DnD/clipboard FD sources and surface-bound extensions BEFORE destroying wl_surfaces.
        self.dnd.cleanup();
        #[cfg(feature = "clipboard")]
        self.clipboard.cleanup();
        #[cfg(feature = "idle-inhibit")]
        self.idle_inhibit.clear_all();
        #[cfg(feature = "pointer-constraints")]
        self.pointer_constraints.clear_all_surfaces();
        #[cfg(feature = "background-effect")]
        self.background_effect.clear_all();
        #[cfg(feature = "toplevel-icon")]
        self.toplevel_icon.clear_all();
        #[cfg(feature = "gamma-control")]
        self.gamma_control.clear_all();
        #[cfg(feature = "output-power")]
        self.output_power.clear_all();
        #[cfg(feature = "color-management")]
        self.color_management.clear_all();
        // 2. Drop all live surfaces (including ext_session_lock_surface_v1 + wl_surface)
        //    BEFORE unlocking/destroying ext_session_lock_v1 or manager globals.
        self.surfaces.clear();
        self.surface_by_obj.clear();
        #[cfg(feature = "session-lock")]
        self.session_lock.maybe_unlock(false);
        // 3. Release seat input devices and destroy manager globals explicitly.
        for (_, kb) in self.keyboards.drain(..) {
            kb.release();
        }
        for (_, ptr) in self.pointers.drain(..) {
            ptr.release();
        }
        for (_, touch) in self.touches.drain(..) {
            touch.release();
        }
        #[cfg(feature = "fractional-scale")]
        if let Some(vp) = self.viewporter.take() {
            vp.destroy();
        }
        #[cfg(feature = "fractional-scale")]
        if let Some(fs) = self.fractional_scale_mgr.take() {
            fs.destroy();
        }
    }
}

impl WaylandState {
    /// Connects to the compositor registry, binds core + enabled extension globals, performs
    /// initial roundtrips, and populates output and seat state.
    pub fn init(conn: &Connection) -> Result<(Self, EventQueue<Self>, QueueHandle<Self>)> {
        let (globals, mut queue) = registry_queue_init::<Self>(conn).map_err(|e| {
            WaywiError::wayland_connection(format!("registry_queue_init failed: {e}"))
        })?;
        let qh = queue.handle();

        let compositor = CompositorState::bind(&globals, &qh).map_err(|e| {
            WaywiError::wayland_connection(format!("wl_compositor unavailable: {e}"))
        })?;
        let shm = Shm::bind(&globals, &qh)
            .map_err(|e| WaywiError::wayland_connection(format!("wl_shm unavailable: {e}")))?;
        let layer_shell = LayerShell::bind(&globals, &qh).ok();
        let xdg_shell = XdgShell::bind(&globals, &qh).ok();
        let activation = ActivationState::bind(&globals, &qh).ok();

        #[cfg(feature = "fractional-scale")]
        let viewporter = globals
            .bind::<wp_viewporter::WpViewporter, _, _>(&qh, 1..=1, ())
            .ok();
        #[cfg(feature = "fractional-scale")]
        let fractional_scale_mgr = globals
            .bind::<wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1, _, _>(
                &qh,
                1..=1,
                (),
            )
            .ok();
        #[cfg(feature = "idle-notify")]
        let idle = crate::idle_proto::WaylandIdleState::bind(&globals, &qh);
        #[cfg(feature = "clipboard")]
        let clipboard = crate::clipboard_proto::WaylandClipboardState::bind(&globals, &qh);
        #[cfg(feature = "ime")]
        let ime = crate::ime::WaylandImeState::bind(&globals, &qh);
        #[cfg(feature = "pointer-gestures")]
        let pointer_gestures =
            crate::pointer_gestures::WaylandPointerGesturesState::bind(&globals, &qh);
        #[cfg(feature = "tablet")]
        let tablet = crate::tablet::WaylandTabletState::bind(&globals, &qh);
        let dnd = crate::dnd::WaylandDndState::bind(&globals, &qh);
        let has_xdg_decoration = globals.contents().with_list(|list| {
            list.iter()
                .any(|g| g.interface == "zxdg_decoration_manager_v1")
        });
        #[cfg(feature = "cursor-shape")]
        let cursor_shape = crate::cursor_shape::WaylandCursorShapeState::bind(&globals, &qh);
        #[cfg(feature = "session-lock")]
        let session_lock = crate::session_lock::WaylandSessionLockState::bind(&globals, &qh);
        #[cfg(feature = "screencopy")]
        let screencopy = crate::screencopy::WaylandScreencopyState::bind(&globals, &qh);
        #[cfg(feature = "foreign-toplevel")]
        let foreign_toplevel =
            crate::foreign_toplevel::WaylandForeignToplevelState::bind(&globals, &qh);
        #[cfg(feature = "ext-workspace")]
        let ext_workspace = crate::ext_workspace::WaylandExtWorkspaceState::bind(&globals, &qh);
        #[cfg(feature = "idle-inhibit")]
        let idle_inhibit = crate::idle_inhibit::WaylandIdleInhibitState::bind(&globals, &qh);
        #[cfg(feature = "virtual-keyboard")]
        let virtual_keyboard =
            crate::virtual_keyboard::WaylandVirtualKeyboardState::bind(&globals, &qh);
        #[cfg(feature = "input-method")]
        let input_method = crate::input_method::WaylandInputMethodState::bind(&globals, &qh);
        #[cfg(feature = "pointer-constraints")]
        let pointer_constraints =
            crate::pointer_constraints::WaylandPointerConstraintsState::bind(&globals, &qh);
        #[cfg(feature = "background-effect")]
        let background_effect =
            crate::background_effect::WaylandBackgroundEffectState::bind(&globals, &qh);
        #[cfg(feature = "toplevel-icon")]
        let toplevel_icon = crate::toplevel_icon::WaylandToplevelIconState::bind(&globals, &qh);
        #[cfg(feature = "gamma-control")]
        let gamma_control = crate::gamma_control::WaylandGammaControlState::bind(&globals, &qh);
        #[cfg(feature = "output-power")]
        let output_power = crate::output_power::WaylandOutputPowerState::bind(&globals, &qh);
        #[cfg(feature = "color-management")]
        let color_management =
            crate::color_management::WaylandColorManagementState::bind(&globals, &qh);

        let output_state = OutputState::new(&globals, &qh);
        let seat_state = SeatState::new(&globals, &qh);
        let registry_state = RegistryState::new(&globals);

        let mut state = Self {
            registry_state,
            compositor,
            output_state,
            seat_state,
            shm,
            layer_shell,
            xdg_shell,
            activation,
            #[cfg(feature = "fractional-scale")]
            viewporter,
            #[cfg(feature = "fractional-scale")]
            fractional_scale_mgr,
            #[cfg(feature = "idle-notify")]
            idle,
            #[cfg(feature = "clipboard")]
            clipboard,
            #[cfg(feature = "ime")]
            ime,
            #[cfg(feature = "pointer-gestures")]
            pointer_gestures,
            #[cfg(feature = "tablet")]
            tablet,
            dnd,
            has_xdg_decoration,
            #[cfg(feature = "cursor-shape")]
            cursor_shape,
            #[cfg(feature = "session-lock")]
            session_lock,
            #[cfg(feature = "screencopy")]
            screencopy,
            #[cfg(feature = "foreign-toplevel")]
            foreign_toplevel,
            #[cfg(feature = "ext-workspace")]
            ext_workspace,
            #[cfg(feature = "idle-inhibit")]
            idle_inhibit,
            #[cfg(feature = "virtual-keyboard")]
            virtual_keyboard,
            #[cfg(feature = "input-method")]
            input_method,
            #[cfg(feature = "pointer-constraints")]
            pointer_constraints,
            #[cfg(feature = "background-effect")]
            background_effect,
            #[cfg(feature = "toplevel-icon")]
            toplevel_icon,
            #[cfg(feature = "gamma-control")]
            gamma_control,
            #[cfg(feature = "output-power")]
            output_power,
            #[cfg(feature = "color-management")]
            color_management,
            outputs: Vec::new(),
            output_handles: HashMap::new(),
            output_by_obj: HashMap::new(),
            surfaces: HashMap::new(),
            surface_by_obj: HashMap::new(),
            keyboards: Vec::new(),
            pointers: Vec::new(),
            touches: Vec::new(),
            has_keyboard: false,
            has_pointer: false,
            has_touch: false,
            focused_keyboard_surface: None,
            focused_keyboard_seat: None,
            pointer_focus_surface: None,
            pointer_focus_seat: None,
            last_pointer_enter: None,
            last_applied_cursor: None,
            last_input_serial: None,
            last_pointer_pos: HashMap::new(),
            active_touches: HashMap::new(),
            modifiers: Modifiers::empty(),
            keyboard_layouts: Vec::new(),
            keyboard_layout_index: 0,
            events: VecDeque::new(),
        };

        // Two initial roundtrips populate advertised outputs, seats, and initial formats.
        queue.roundtrip(&mut state).map_err(|e| {
            WaywiError::wayland_connection(format!("initial wayland roundtrip failed: {e}"))
        })?;
        queue.roundtrip(&mut state).map_err(|e| {
            WaywiError::wayland_connection(format!("second wayland roundtrip failed: {e}"))
        })?;
        {
            let seats: Vec<_> = state.seat_state.seats().collect();
            for seat in seats {
                state.dnd.add_seat(&seat, &qh);
                #[cfg(feature = "ime")]
                state.ime.add_seat(&seat, &qh);
                #[cfg(feature = "tablet")]
                state.tablet.add_seat(&seat, &qh);
            }
        }
        state.refresh_outputs();

        Ok((state, queue, qh))
    }

    /// Attaches the host `calloop::LoopHandle` for non-blocking DnD and clipboard pipe I/O.
    pub fn set_loop_handle(&mut self, handle: calloop::LoopHandle<'static, Self>) {
        #[cfg(feature = "clipboard")]
        self.clipboard.set_loop_handle(handle.clone());
        self.dnd.set_loop_handle(handle);
    }

    /// Detaches and cleans up any active non-blocking DnD and clipboard pipe FD sources.
    pub fn cleanup_loop_sources(&mut self) {
        self.dnd.cleanup();
        #[cfg(feature = "clipboard")]
        self.clipboard.cleanup();
    }

    /// Rebuilds the cached output list and object-ID lookup tables from SCTK `OutputState`.
    pub fn refresh_outputs(&mut self) {
        let (infos, map) = collect_outputs(&self.output_state);
        self.output_by_obj.clear();
        self.output_by_obj.reserve(map.len());
        for (&id, out) in &map {
            self.output_by_obj.insert(out.id(), id);
        }
        self.outputs = infos;
        self.output_handles = map;
        #[cfg(feature = "gamma-control")]
        self.gamma_control.prune_outputs(&self.output_handles);
        #[cfg(feature = "output-power")]
        self.output_power.prune_outputs(&self.output_handles);
        #[cfg(feature = "screencopy")]
        self.screencopy
            .prune_outputs(&self.output_handles, &mut self.events);
    }

    /// Clears `frame_pending` across all live surfaces (used on `OutputsChanged` so output mode,
    /// HDR/VRR, or hotplug transitions never leave a surface stalled behind a stale frame callback).
    pub fn clear_frame_pending_all(&mut self) {
        for surf in self.surfaces.values_mut() {
            surf.frame_pending = false;
        }
    }

    /// Returns the currently active XKB keyboard layout metadata.
    #[must_use]
    pub fn keyboard_layout_info(&self) -> waywi_ui::input::KeyboardLayoutInfo {
        waywi_ui::input::KeyboardLayoutInfo::from_layouts(
            self.keyboard_layouts.clone(),
            self.keyboard_layout_index,
        )
    }
}

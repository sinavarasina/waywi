//! Wayland protocol capability reporting and `xdg_activation_v1` focus-handoff helpers.

use wayland_client::QueueHandle;
use waywi_core::capabilities::{Capabilities, Capability};
use waywi_core::display::SurfaceKey;

use crate::connection::WaylandState;
use crate::surface_state::ActivationRequestData;

impl WaylandState {
    /// Populates all Wayland protocol and seat capability bits on `caps` without probing
    /// unrelated Layer-3 subsystems (audio, D-Bus, compositor IPC).
    pub fn populate_wayland_capabilities(&self, caps: &mut Capabilities) {
        caps.set(Capability::Wayland, true);
        caps.set(Capability::LayerShell, self.layer_shell.is_some());
        caps.set(Capability::XdgShell, self.xdg_shell.is_some());
        caps.set(Capability::XdgActivation, self.activation.is_some());
        #[cfg(feature = "fractional-scale")]
        {
            caps.set(Capability::Viewporter, self.viewporter.is_some());
            caps.set(
                Capability::FractionalScale,
                self.fractional_scale_mgr.is_some() && self.viewporter.is_some(),
            );
        }
        caps.set(Capability::PointerInput, self.has_pointer);
        caps.set(Capability::KeyboardInput, self.has_keyboard);
        caps.set(
            Capability::KeyboardLayout,
            self.has_keyboard && !self.keyboard_layouts.is_empty(),
        );
        caps.set(Capability::TouchInput, self.has_touch);
        #[cfg(feature = "idle-notify")]
        caps.set(Capability::IdleNotify, self.idle.is_supported());
        #[cfg(not(feature = "idle-notify"))]
        caps.set(Capability::IdleNotify, false);
        #[cfg(feature = "clipboard")]
        caps.set(Capability::Clipboard, self.clipboard.is_supported());
        #[cfg(not(feature = "clipboard"))]
        caps.set(Capability::Clipboard, false);
        #[cfg(feature = "ime")]
        caps.set(Capability::TextInput, self.ime.is_supported());
        #[cfg(not(feature = "ime"))]
        caps.set(Capability::TextInput, false);
        #[cfg(feature = "pointer-gestures")]
        caps.set(
            Capability::PointerGestures,
            self.pointer_gestures.is_supported(),
        );
        #[cfg(not(feature = "pointer-gestures"))]
        caps.set(Capability::PointerGestures, false);
        #[cfg(feature = "tablet")]
        caps.set(Capability::TabletInput, self.tablet.is_supported());
        #[cfg(not(feature = "tablet"))]
        caps.set(Capability::TabletInput, false);
        caps.set(Capability::DragAndDrop, self.dnd.is_supported());
        caps.set(
            Capability::XdgDecoration,
            self.xdg_shell.is_some() && self.has_xdg_decoration,
        );
        #[cfg(feature = "cursor-shape")]
        caps.set(Capability::CursorShape, self.cursor_shape.is_supported());
        #[cfg(not(feature = "cursor-shape"))]
        caps.set(Capability::CursorShape, false);
        #[cfg(feature = "session-lock")]
        caps.set(Capability::SessionLock, self.session_lock.is_supported());
        #[cfg(not(feature = "session-lock"))]
        caps.set(Capability::SessionLock, false);
        #[cfg(feature = "screencopy")]
        caps.set(Capability::Screencopy, self.screencopy.is_supported());
        #[cfg(not(feature = "screencopy"))]
        caps.set(Capability::Screencopy, false);
        #[cfg(all(feature = "screencopy", feature = "foreign-toplevel"))]
        caps.set(
            Capability::ToplevelScreencopy,
            self.screencopy.supports_toplevel_capture() && self.foreign_toplevel.has_ext_list(),
        );
        #[cfg(not(all(feature = "screencopy", feature = "foreign-toplevel")))]
        caps.set(Capability::ToplevelScreencopy, false);
        #[cfg(feature = "foreign-toplevel")]
        {
            caps.set(
                Capability::ForeignToplevel,
                self.foreign_toplevel.is_supported(),
            );
            caps.set(
                Capability::ForeignToplevelControl,
                self.foreign_toplevel.can_control(),
            );
        }
        #[cfg(not(feature = "foreign-toplevel"))]
        {
            caps.set(Capability::ForeignToplevel, false);
            caps.set(Capability::ForeignToplevelControl, false);
        }
        #[cfg(feature = "ext-workspace")]
        caps.set(Capability::ExtWorkspace, self.ext_workspace.is_supported());
        #[cfg(not(feature = "ext-workspace"))]
        caps.set(Capability::ExtWorkspace, false);
        #[cfg(feature = "idle-inhibit")]
        caps.set(Capability::IdleInhibit, self.idle_inhibit.is_supported());
        #[cfg(not(feature = "idle-inhibit"))]
        caps.set(Capability::IdleInhibit, false);
        #[cfg(feature = "virtual-keyboard")]
        caps.set(
            Capability::VirtualKeyboard,
            self.virtual_keyboard.is_supported(),
        );
        #[cfg(not(feature = "virtual-keyboard"))]
        caps.set(Capability::VirtualKeyboard, false);
        #[cfg(feature = "input-method")]
        caps.set(Capability::InputMethod, self.input_method.is_supported());
        #[cfg(not(feature = "input-method"))]
        caps.set(Capability::InputMethod, false);
        #[cfg(feature = "pointer-constraints")]
        {
            caps.set(
                Capability::PointerConstraints,
                self.pointer_constraints.supports_constraints(),
            );
            caps.set(
                Capability::RelativePointer,
                self.pointer_constraints.supports_relative(),
            );
        }
        #[cfg(not(feature = "pointer-constraints"))]
        {
            caps.set(Capability::PointerConstraints, false);
            caps.set(Capability::RelativePointer, false);
        }
        #[cfg(feature = "background-effect")]
        caps.set(
            Capability::BackgroundEffect,
            self.background_effect.is_supported(),
        );
        #[cfg(not(feature = "background-effect"))]
        caps.set(Capability::BackgroundEffect, false);
        #[cfg(feature = "toplevel-icon")]
        caps.set(Capability::ToplevelIcon, self.toplevel_icon.is_supported());
        #[cfg(not(feature = "toplevel-icon"))]
        caps.set(Capability::ToplevelIcon, false);
        #[cfg(feature = "gamma-control")]
        caps.set(Capability::GammaControl, self.gamma_control.is_supported());
        #[cfg(not(feature = "gamma-control"))]
        caps.set(Capability::GammaControl, false);
        #[cfg(feature = "output-power")]
        caps.set(Capability::OutputPower, self.output_power.is_supported());
        #[cfg(not(feature = "output-power"))]
        caps.set(Capability::OutputPower, false);
        #[cfg(feature = "color-management")]
        caps.set(
            Capability::ColorManagement,
            self.color_management.is_supported(),
        );
        #[cfg(not(feature = "color-management"))]
        caps.set(Capability::ColorManagement, false);
    }

    /// Returns a [`Capabilities`] bitset reflecting live Wayland protocol and seat availability.
    #[must_use]
    pub fn wayland_capabilities(&self) -> Capabilities {
        let mut caps = Capabilities::default();
        self.populate_wayland_capabilities(&mut caps);
        caps
    }

    /// Refreshes ONLY the Wayland-protocol/seat capability bits without running non-Wayland
    /// subsystem probes on `OutputsChanged`.
    pub fn refresh_wayland_capabilities(&self, target: &mut Capabilities) {
        let live = self.wayland_capabilities();
        target.refresh_wayland_from(&live);
    }

    /// Requests a Wayland `xdg_activation_v1` focus-handoff token asynchronously.
    ///
    /// Returns `false` if the compositor does not advertise `xdg_activation_v1`.
    pub fn request_activation_token(
        &self,
        qh: &QueueHandle<Self>,
        request_id: u64,
        app_id: Option<String>,
    ) -> bool {
        let Some(ref activation) = self.activation else {
            return false;
        };
        let (seat_and_serial, surface) = match &self.last_input_serial {
            Some((seat, serial, surf)) => (Some((seat.clone(), *serial)), Some(surf.clone())),
            None => {
                let fallback_surf = self
                    .focused_keyboard_surface
                    .and_then(|rk| self.surfaces.get(&rk))
                    .map(|s| s.role.wl_surface().clone());
                (None, fallback_surf)
            }
        };
        activation.request_token_with_data(
            qh,
            ActivationRequestData {
                request_id,
                app_id,
                seat_and_serial,
                surface,
            },
        );
        true
    }

    /// Activates the live Wayland surface matching `surface_key` with `token`.
    pub fn activate_surface(&self, surface_key: SurfaceKey, token: String) -> bool {
        let Some(ref activation) = self.activation else {
            return false;
        };
        let Some((_, surf)) = self
            .surfaces
            .iter()
            .find(|(rk, _)| rk.surface_key == surface_key)
        else {
            return false;
        };
        activation.activate::<Self>(surf.role.wl_surface(), token);
        true
    }
}

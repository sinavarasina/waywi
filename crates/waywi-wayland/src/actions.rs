//! Imperative Wayland extension action payloads queued from the runtime effect context.

use waywi_core::display::SurfaceKey;
use waywi_ui::input::DndAction;

/// Imperative foreign-toplevel control action (`zwlr_foreign_toplevel_management_v1`).
#[cfg(feature = "foreign-toplevel")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForeignToplevelAction {
    Activate(crate::ext::ForeignToplevelId),
    Close(crate::ext::ForeignToplevelId),
    SetMinimized(crate::ext::ForeignToplevelId, bool),
    SetMaximized(crate::ext::ForeignToplevelId, bool),
    SetFullscreen(
        crate::ext::ForeignToplevelId,
        bool,
        Option<waywi_core::display::OutputId>,
    ),
}

/// Imperative `ext_workspace_v1` mutation.
#[cfg(feature = "ext-workspace")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtWorkspaceAction {
    Activate(crate::ext::ExtWorkspaceId),
    Deactivate(crate::ext::ExtWorkspaceId),
    Create {
        group: crate::ext::ExtWorkspaceGroupId,
        name: String,
    },
    Remove(crate::ext::ExtWorkspaceId),
}

/// Imperative `zwp_virtual_keyboard_v1` action.
#[cfg(feature = "virtual-keyboard")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VirtualKeyboardAction {
    Key {
        keycode: u32,
        state: waywi_ui::input::VirtualKeyState,
    },
    Modifiers {
        depressed: u32,
        latched: u32,
        locked: u32,
        group: u32,
    },
    Keymap(String),
}

/// Imperative outgoing `wl_data_device.start_drag` request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DragStartRequest {
    pub surface_key: SurfaceKey,
    pub entries: Vec<(String, Vec<u8>)>,
    pub actions: DndAction,
}

/// Imperative `zwlr_gamma_control_manager_v1` action.
#[cfg(feature = "gamma-control")]
#[derive(Debug, Clone, PartialEq)]
pub enum GammaAction {
    SetRamp {
        output: waywi_core::display::Output,
        ramp: crate::ext::GammaRamp,
    },
    SetTemperature {
        output: waywi_core::display::Output,
        kelvin: u32,
        brightness: f32,
    },
    Reset {
        output: waywi_core::display::Output,
    },
}

/// Imperative `zwlr_output_power_management_v1` DPMS action.
#[cfg(feature = "output-power")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputPowerAction {
    pub output: waywi_core::display::Output,
    pub mode: crate::ext::OutputPowerMode,
}

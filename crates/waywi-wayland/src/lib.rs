//! Wayland protocol client, seat/surface/SHM management, raw display/surface handle bridge, and
//! optional Wayland protocol extensions.

pub mod actions;
#[cfg(feature = "background-effect")]
pub mod background_effect;
pub mod clipboard;
#[cfg(feature = "clipboard")]
pub mod clipboard_proto;
#[cfg(feature = "color-management")]
pub mod color_management;
pub mod connection;
#[cfg(feature = "cursor-shape")]
pub mod cursor_shape;
mod delegates;
pub mod dnd;
pub mod ext;
#[cfg(feature = "ext-workspace")]
pub mod ext_workspace;
#[cfg(feature = "foreign-toplevel")]
pub mod foreign_toplevel;
#[cfg(feature = "gamma-control")]
pub mod gamma_control;
pub mod idle;
#[cfg(feature = "idle-inhibit")]
pub mod idle_inhibit;
#[cfg(feature = "idle-notify")]
pub mod idle_proto;
#[cfg(feature = "ime")]
pub mod ime;
#[cfg(feature = "input-method")]
pub mod input_method;
pub mod keyboard_layout;
pub mod layer_shell;
pub mod output;
pub mod pipe_io;
#[cfg(feature = "pointer-constraints")]
pub mod pointer_constraints;
#[cfg(feature = "pointer-gestures")]
pub mod pointer_gestures;
pub mod raw_handles;
#[cfg(feature = "screencopy")]
pub mod screencopy;
pub mod seat;
#[cfg(feature = "session-lock")]
pub mod session_lock;
pub mod shm_pool;
pub mod surface_state;
#[cfg(feature = "tablet")]
pub mod tablet;
#[cfg(feature = "toplevel-icon")]
pub mod toplevel_icon;
#[cfg(feature = "virtual-keyboard")]
pub mod virtual_keyboard;
pub mod xdg_shell;

pub use self::actions::DragStartRequest;
#[cfg(feature = "ext-workspace")]
pub use self::actions::ExtWorkspaceAction;
#[cfg(feature = "foreign-toplevel")]
pub use self::actions::ForeignToplevelAction;
#[cfg(feature = "gamma-control")]
pub use self::actions::GammaAction;
#[cfg(feature = "virtual-keyboard")]
pub use self::actions::VirtualKeyboardAction;
pub use self::connection::WaylandState;
pub use self::raw_handles::{WaylandDisplayOwner, boxed_display_owner, raw_wayland_surface};
pub use self::surface_state::WaylandEvent;

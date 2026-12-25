//! Hyprland native IPC client, dispatcher, data models, and zero-polling event listener.

pub mod client;
pub mod dispatch;
pub mod events;
pub mod models;
pub mod stream;
pub mod types;

pub use self::client::HyprlandClient;
pub use self::dispatch::apply_workspace_event;
pub use self::events::HyprlandEvent;
pub use self::models::{
    ClientInfo, CursorPos, HyprlandDevices, HyprlandKeyboard, HyprlandMouse, HyprlandOption,
    HyprlandOptionValue, HyprlandVersion, MonitorInfo,
};
pub use self::stream::HyprlandListenerHandle;
pub use self::types::{
    HyprlandLayout, HyprlandSockets, HyprlandWorkspaceRef, KeyboardLayoutSwitch, WorkspaceId,
    WorkspaceInfo, WorkspaceRuleInfo, WorkspaceType,
};

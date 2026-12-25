//! Hyprland `.socket2.sock` real-time compositor events.

use super::types::WorkspaceId;

/// Incremental event emitted by Hyprland's `socket2` event stream.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HyprlandEvent {
    Workspace {
        name: String,
    },
    WorkspaceV2 {
        id: WorkspaceId,
        name: String,
    },
    FocusedMonitor {
        monitor: String,
        workspace_name: String,
    },
    FocusedMonitorV2 {
        monitor: String,
        workspace_id: WorkspaceId,
    },
    CreateWorkspace {
        name: String,
    },
    CreateWorkspaceV2 {
        id: WorkspaceId,
        name: String,
    },
    DestroyWorkspace {
        name: String,
    },
    DestroyWorkspaceV2 {
        id: WorkspaceId,
        name: String,
    },
    MoveWorkspaceV2 {
        id: WorkspaceId,
        name: String,
        monitor: String,
    },
    RenameWorkspace {
        id: WorkspaceId,
        name: String,
    },
    ActiveSpecial {
        workspace_name: String,
        monitor: String,
    },
    ActiveSpecialV2 {
        workspace_id: Option<WorkspaceId>,
        workspace_name: String,
        monitor: String,
    },
    ActiveWindow {
        class: String,
        title: String,
    },
    ActiveWindowV2 {
        address: String,
    },
    WindowTitle {
        address: String,
    },
    WindowTitleV2 {
        address: String,
        title: String,
    },
    OpenWindow {
        address: String,
        workspace: String,
        class: String,
        title: String,
    },
    CloseWindow {
        address: String,
    },
    MoveWindowV2 {
        address: String,
        workspace_id: WorkspaceId,
        workspace_name: String,
    },
    ChangeFloatingMode {
        address: String,
        floating: bool,
    },
    Pin {
        address: String,
        pinned: bool,
    },
    Minimized {
        address: String,
        minimized: bool,
    },
    Urgent {
        address: String,
    },
    Bell {
        address: String,
    },
    MonitorAdded {
        name: String,
    },
    MonitorAddedV2 {
        id: i64,
        name: String,
        description: String,
    },
    MonitorRemoved {
        name: String,
    },
    MonitorRemovedV2 {
        id: i64,
        name: String,
        description: String,
    },
    Fullscreen(bool),
    Screencast {
        active: bool,
        owner: u8,
    },
    Submap(String),
    ActiveLayout {
        keyboard: String,
        layout: String,
    },
    ConfigReloaded,
    Disconnected,
    Reconnected,
    Unknown {
        name: String,
        data: String,
    },
}

impl HyprlandEvent {
    /// Parses a single Hyprland `socket2` event line (`NAME>>DATA`) safely without panicking on
    /// unknown or malformed lines.
    #[must_use]
    pub fn parse_line(line: &str) -> Option<Self> {
        super::stream::parse_event_line(line)
    }
}

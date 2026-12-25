//! Neutral accessibility tree snapshot, action dispatch, and AT-SPI2 / AccessKit bridge.
//!
//! By default, third-party `accesskit` types are kept private and exposed through WayWi-owned
//! neutral types ([`AccessibleTreeSnapshot`], [`AccessibleNode`], [`AccessibleNodeId`],
//! [`AccessibleAction`], [`AccessibleActionRequest`]). Enable the opt-in `accessibility-raw`
//! feature to access raw `accesskit` interop types under [`raw`].

pub mod bridge;
pub mod tree;
pub mod types;

pub use self::bridge::{AccessibilityBridge, atspi_runtime_available};
pub use self::tree::{
    AccessibilityTreeState, ROOT_NODE_ID, apply_accessibility_action, build_tree_snapshot,
    decode_element_node_id, element_to_accessible_id,
};
pub use self::types::{
    AccessibleAction, AccessibleActionRequest, AccessibleNode, AccessibleNodeId,
    AccessibleTreeSnapshot,
};
pub use waywi_ui::input::AccessibleRole;

/// Opt-in raw `accesskit` interop re-exports.
#[cfg(feature = "accessibility-raw")]
pub mod raw {
    pub use accesskit::{
        Action, ActionData, ActionRequest, Node, NodeId, Role, TreeId, TreeInfo, TreeUpdate,
    };

    pub use crate::tree::{apply_raw_accessibility_action, build_raw_tree_update};
}

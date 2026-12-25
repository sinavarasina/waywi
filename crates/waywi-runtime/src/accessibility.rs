//! Accessibility metadata and AT-SPI2 / AccessKit screen-reader integration.

pub use crate::input::AccessibleRole;

#[cfg(feature = "accessibility-raw")]
pub use waywi_accessibility::raw;
#[cfg(feature = "accessibility")]
pub(crate) use waywi_accessibility::{
    AccessibilityBridge, AccessibilityTreeState, apply_accessibility_action,
    atspi_runtime_available, build_tree_snapshot,
};
#[cfg(feature = "accessibility")]
pub use waywi_accessibility::{
    AccessibleAction, AccessibleActionRequest, AccessibleNode, AccessibleNodeId,
    AccessibleTreeSnapshot, ROOT_NODE_ID,
};

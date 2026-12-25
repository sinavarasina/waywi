//! WayWi-owned neutral accessibility tree and action types.

use waywi_core::geometry::Bounds;
use waywi_ui::input::AccessibleRole;

/// Opaque stable accessibility node identifier within a WayWi tree snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AccessibleNodeId(pub u64);

impl AccessibleNodeId {
    /// Fixed identifier for the top-level WayWi application node.
    pub const ROOT: Self = Self(1);

    /// Returns the raw numeric identifier.
    #[inline]
    #[must_use]
    pub const fn as_u64(self) -> u64 {
        self.0
    }
}

/// Supported assistive-technology actions dispatched against retained WayWi nodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AccessibleAction {
    /// Move assistive-technology / keyboard focus to the target node.
    Focus,
    /// Invoke the target node's primary click / activation handler.
    Click,
}

/// Assistive-technology action request targeting a node in the accessibility tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccessibleActionRequest {
    pub action: AccessibleAction,
    pub target_node: AccessibleNodeId,
}

impl AccessibleActionRequest {
    /// Creates an action request targeting `target_node`.
    #[inline]
    #[must_use]
    pub const fn new(action: AccessibleAction, target_node: AccessibleNodeId) -> Self {
        Self {
            action,
            target_node,
        }
    }
}

/// Neutral snapshot of a single node in the accessibility tree.
#[derive(Debug, Clone, PartialEq)]
pub struct AccessibleNode {
    pub id: AccessibleNodeId,
    pub role: AccessibleRole,
    pub label: Option<String>,
    pub description: Option<String>,
    pub value: Option<String>,
    pub bounds: Option<Bounds>,
    pub actions: Vec<AccessibleAction>,
    pub children: Vec<AccessibleNodeId>,
}

impl AccessibleNode {
    /// Returns the node's role.
    #[inline]
    #[must_use]
    pub const fn role(&self) -> AccessibleRole {
        self.role
    }

    /// Returns the node's accessible label, if any.
    #[inline]
    #[must_use]
    pub fn label(&self) -> Option<&str> {
        self.label.as_deref()
    }

    /// Returns the node's accessible description, if any.
    #[inline]
    #[must_use]
    pub fn description(&self) -> Option<&str> {
        self.description.as_deref()
    }

    /// Returns the node's accessible value, if any.
    #[inline]
    #[must_use]
    pub fn value(&self) -> Option<&str> {
        self.value.as_deref()
    }

    /// Returns `true` if `action` is advertised as supported by this node.
    #[inline]
    #[must_use]
    pub fn supports_action(&self, action: AccessibleAction) -> bool {
        self.actions.contains(&action)
    }
}

/// Complete deterministic snapshot of the retained WayWi accessibility tree.
#[derive(Debug, Clone, PartialEq)]
pub struct AccessibleTreeSnapshot {
    pub toolkit_name: String,
    pub toolkit_version: String,
    pub root: AccessibleNodeId,
    pub focus: AccessibleNodeId,
    pub nodes: Vec<AccessibleNode>,
}

impl AccessibleTreeSnapshot {
    /// Looks up a node by its [`AccessibleNodeId`].
    #[must_use]
    pub fn node(&self, id: AccessibleNodeId) -> Option<&AccessibleNode> {
        self.nodes.iter().find(|n| n.id == id)
    }
}

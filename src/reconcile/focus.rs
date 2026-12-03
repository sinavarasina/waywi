//! Per-surface keyboard focus ring traversal, focus-scope trapping, and focus/blur message
//! resolution over the retained node tree.

use crate::input::{ElementKey, ImeConfig, NodeId};
use crate::render::RetainedNode;

/// Computes the effective [`ImeConfig`] for a surface from its currently focused focusable
/// element (when it declares `.ime(...)`), falling back to `surface_ime`.
///
/// When the focused element provides an enabled [`ImeConfig`] with `cursor_rect == None`, its
/// composed `world_bounds` are automatically filled in as the candidate-window anchor rectangle.
#[must_use]
pub(crate) fn resolve_effective_ime<M>(
    roots: &[RetainedNode<M>],
    focused_node: Option<NodeId>,
    surface_ime: &ImeConfig,
) -> ImeConfig {
    if let Some(fid) = focused_node
        && let Some(node) = find_node_by_id(roots, fid)
        && is_node_focusable(node)
        && let Some(mut cfg) = node.cold.as_deref().and_then(|c| c.ime.clone())
    {
        if cfg.enabled && cfg.cursor_rect.is_none() {
            cfg.cursor_rect = Some(node.world_bounds);
        }
        return cfg;
    }
    surface_ime.clone()
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct FocusEntry {
    pub(crate) node_id: NodeId,
    order: i32,
    tree_index: usize,
}

#[inline]
pub(crate) fn is_node_focusable<M>(node: &RetainedNode<M>) -> bool {
    !node.is_ghost()
        && node.visible
        && node.input_enabled
        && node.cold.as_deref().is_some_and(|c| c.focusable)
}

pub(crate) fn find_node_by_id<M>(
    nodes: &[RetainedNode<M>],
    id: NodeId,
) -> Option<&RetainedNode<M>> {
    for node in nodes {
        if node.node_id == id {
            return Some(node);
        }
        if let Some(found) = find_node_by_id(&node.children, id) {
            return Some(found);
        }
    }
    None
}

/// Finds a live, visible, input-enabled, focusable node matching `key`.
pub(crate) fn find_focusable_by_key<M>(
    nodes: &[RetainedNode<M>],
    key: ElementKey,
) -> Option<&RetainedNode<M>> {
    for node in nodes {
        if !node.visible {
            continue;
        }
        if node.key == Some(key) && is_node_focusable(node) {
            return Some(node);
        }
        if let Some(found) = find_focusable_by_key(&node.children, key) {
            return Some(found);
        }
    }
    None
}

/// Returns the deepest focusable node on the path from `roots` to `target_id` (so clicking a
/// non-focusable `Text` inside a `.focusable(true)` button focuses that button).
pub(crate) fn find_focusable_ancestor_for_id<M>(
    nodes: &[RetainedNode<M>],
    target_id: NodeId,
) -> Option<NodeId> {
    find_focusable_ancestor_inner(nodes, target_id, None)
}

fn find_focusable_ancestor_inner<M>(
    nodes: &[RetainedNode<M>],
    target_id: NodeId,
    nearest_focusable: Option<NodeId>,
) -> Option<NodeId> {
    for node in nodes {
        if !node.visible {
            continue;
        }
        let next_focusable = if is_node_focusable(node) {
            Some(node.node_id)
        } else {
            nearest_focusable
        };
        if node.node_id == target_id {
            return next_focusable;
        }
        if let Some(found) =
            find_focusable_ancestor_inner(&node.children, target_id, next_focusable)
        {
            return Some(found);
        }
    }
    None
}

fn subtree_contains_id<M>(node: &RetainedNode<M>, target_id: NodeId) -> bool {
    if node.node_id == target_id {
        return true;
    }
    node.children
        .iter()
        .any(|ch| subtree_contains_id(ch, target_id))
}

/// Finds the active visible focus-trap container (preferring the innermost trap containing
/// `current_focus`, or the topmost visible trap in tree order if none contains `current_focus`).
fn find_active_focus_trap<'a, M>(
    nodes: &'a [RetainedNode<M>],
    current_focus: Option<NodeId>,
) -> Option<&'a RetainedNode<M>> {
    let mut fallback_trap: Option<&'a RetainedNode<M>> = None;
    for node in nodes {
        if !node.visible {
            continue;
        }
        if let Some(inner) = find_active_focus_trap(&node.children, current_focus) {
            if let Some(cf) = current_focus
                && subtree_contains_id(inner, cf)
            {
                return Some(inner);
            }
            fallback_trap = Some(inner);
        }
        if node.focus_trap {
            if let Some(cf) = current_focus
                && subtree_contains_id(node, cf)
            {
                return Some(node);
            }
            fallback_trap = Some(node);
        }
    }
    fallback_trap
}

fn collect_focusable_in_slice<M>(
    nodes: &[RetainedNode<M>],
    counter: &mut usize,
    out: &mut Vec<FocusEntry>,
) {
    for node in nodes {
        if !node.visible {
            continue;
        }
        if is_node_focusable(node) {
            let order = node
                .cold
                .as_deref()
                .and_then(|c| c.focus_order)
                .unwrap_or(0);
            let idx = *counter;
            *counter += 1;
            out.push(FocusEntry {
                node_id: node.node_id,
                order,
                tree_index: idx,
            });
        }
        collect_focusable_in_slice(&node.children, counter, out);
    }
}

/// Collects the ordered focus ring for a surface, respecting `Container::focus_scope(true)` traps
/// and `ElementProps::focus_order`.
pub(crate) fn collect_focus_ring<M>(
    roots: &[RetainedNode<M>],
    current_focus: Option<NodeId>,
) -> Vec<FocusEntry> {
    let mut entries = Vec::new();
    let mut counter = 0usize;
    if let Some(trap) = find_active_focus_trap(roots, current_focus) {
        if is_node_focusable(trap) {
            let order = trap
                .cold
                .as_deref()
                .and_then(|c| c.focus_order)
                .unwrap_or(0);
            entries.push(FocusEntry {
                node_id: trap.node_id,
                order,
                tree_index: 0,
            });
            counter = 1;
        }
        collect_focusable_in_slice(&trap.children, &mut counter, &mut entries);
    } else {
        collect_focusable_in_slice(roots, &mut counter, &mut entries);
    }
    entries.sort_by_key(|e| (e.order, e.tree_index));
    entries
}

/// Computes the next focusable `NodeId` when pressing `Tab` (`reverse = false`) or `Shift+Tab`
/// (`reverse = true`).
pub(crate) fn advance_focus<M>(
    roots: &[RetainedNode<M>],
    current: Option<NodeId>,
    reverse: bool,
) -> Option<NodeId> {
    let ring = collect_focus_ring(roots, current);
    if ring.is_empty() {
        return None;
    }
    if let Some(cur_id) = current
        && let Some(pos) = ring.iter().position(|e| e.node_id == cur_id)
    {
        let next_pos = if reverse {
            (pos + ring.len() - 1) % ring.len()
        } else {
            (pos + 1) % ring.len()
        };
        return Some(ring[next_pos].node_id);
    }
    if reverse {
        ring.last().map(|e| e.node_id)
    } else {
        ring.first().map(|e| e.node_id)
    }
}

/// Updates `(focused_node, focused_key)` to `next`, returning `(changed, on_blur, on_focus)`.
pub(crate) fn apply_focus_change<M: Clone>(
    roots: &[RetainedNode<M>],
    focused_node: &mut Option<NodeId>,
    focused_key: &mut Option<ElementKey>,
    next: Option<NodeId>,
) -> (bool, Option<M>, Option<M>) {
    if next == *focused_node {
        return (false, None, None);
    }
    let on_blur = focused_node.and_then(|old_id| {
        find_node_by_id(roots, old_id)
            .and_then(|n| n.cold.as_deref())
            .and_then(|c| c.on_blur.clone())
    });
    *focused_node = next;
    *focused_key = next.and_then(|new_id| find_node_by_id(roots, new_id).and_then(|n| n.key));
    let on_focus = next.and_then(|new_id| {
        find_node_by_id(roots, new_id)
            .and_then(|n| n.cold.as_deref())
            .and_then(|c| c.on_focus.clone())
    });
    (true, on_blur, on_focus)
}

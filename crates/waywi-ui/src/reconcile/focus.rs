//! Per-surface keyboard focus ring traversal, focus-scope trapping, and focus/blur message
//! resolution over [`NodeArena`].
//!
//! Uses O(1) [`NodeArena::resolve`] for `NodeId` lookups and O(depth) parent links for
//! focusable ancestor discovery.

use crate::input::{ElementKey, ImeConfig, NodeId};

use super::arena::{ChildList, NodeArena, SlotLink};

/// Computes the effective [`ImeConfig`] for a surface from its currently focused focusable
/// element (when it declares `.ime(...)`), falling back to `surface_ime`.
#[must_use]
pub(crate) fn resolve_effective_ime<M>(
    arena: &NodeArena<M>,
    focused_node: Option<NodeId>,
    surface_ime: &ImeConfig,
) -> ImeConfig {
    if let Some(fid) = focused_node
        && let Some(link) = arena.resolve(fid)
        && is_node_focusable(arena, link)
        && let Some(mut cfg) = arena.cold_props(link).and_then(|c| c.ime.clone())
    {
        if cfg.enabled && cfg.cursor_rect.is_none() {
            cfg.cursor_rect = Some(arena.geom(link).world_bounds);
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
#[must_use]
pub(crate) fn is_node_focusable<M>(arena: &NodeArena<M>, link: SlotLink) -> bool {
    let slot = arena.tree_slot(link);
    slot.is_alive()
        && !slot.is_ghost()
        && slot.visible()
        && slot.input_enabled()
        && slot.focusable()
}

/// Checks whether every ancestor of `link` is visible (so an element inside a hidden container
/// cannot receive focus).
#[must_use]
fn ancestors_visible<M>(arena: &NodeArena<M>, link: SlotLink) -> bool {
    let mut cur = arena.tree_slot(link).parent;
    while let Some(p) = cur {
        let slot = arena.tree_slot(p);
        if !slot.visible() {
            return false;
        }
        cur = slot.parent;
    }
    true
}

/// Finds a live, visible, input-enabled, focusable node matching `key` under `roots`.
pub(crate) fn find_focusable_by_key<M>(
    arena: &NodeArena<M>,
    roots: ChildList,
    key: ElementKey,
) -> Option<SlotLink> {
    find_focusable_by_key_in_list(arena, roots, key)
}

fn find_focusable_by_key_in_list<M>(
    arena: &NodeArena<M>,
    list: ChildList,
    key: ElementKey,
) -> Option<SlotLink> {
    let mut cur = list.first;
    while let Some(link) = cur {
        let slot = arena.tree_slot(link);
        if slot.visible() {
            if slot.key == Some(key) && is_node_focusable(arena, link) {
                return Some(link);
            }
            if let Some(found) = find_focusable_by_key_in_list(arena, slot.children(), key) {
                return Some(found);
            }
        }
        cur = slot.next_sibling;
    }
    None
}

/// Returns the deepest focusable ancestor of `target_id` (including `target_id` itself) in
/// $O(\text{depth})$ using parent links!
#[must_use]
pub(crate) fn find_focusable_ancestor_for_id<M>(
    arena: &NodeArena<M>,
    target_id: NodeId,
) -> Option<NodeId> {
    let start = arena.resolve(target_id)?;
    if !arena.tree_slot(start).visible() || !ancestors_visible(arena, start) {
        return None;
    }
    let mut cur = Some(start);
    while let Some(link) = cur {
        if is_node_focusable(arena, link) {
            return Some(arena.node_id(link));
        }
        cur = arena.tree_slot(link).parent;
    }
    None
}

/// Finds the active visible focus-trap container (preferring the innermost trap containing
/// `current_focus`, or the topmost visible trap in tree order if none contains `current_focus`).
fn find_active_focus_trap<M>(
    arena: &NodeArena<M>,
    list: ChildList,
    current_focus: Option<SlotLink>,
) -> Option<SlotLink> {
    let mut fallback_trap: Option<SlotLink> = None;
    let mut cur = list.first;
    while let Some(link) = cur {
        let slot = arena.tree_slot(link);
        if slot.visible() {
            if let Some(inner) = find_active_focus_trap(arena, slot.children(), current_focus) {
                if let Some(cf) = current_focus
                    && arena.is_in_subtree(inner, cf)
                {
                    return Some(inner);
                }
                fallback_trap = Some(inner);
            }
            if slot.focus_trap() {
                if let Some(cf) = current_focus
                    && arena.is_in_subtree(link, cf)
                {
                    return Some(link);
                }
                fallback_trap = Some(link);
            }
        }
        cur = slot.next_sibling;
    }
    fallback_trap
}

fn collect_focusable_in_list<M>(
    arena: &NodeArena<M>,
    list: ChildList,
    counter: &mut usize,
    out: &mut Vec<FocusEntry>,
) {
    let mut cur = list.first;
    while let Some(link) = cur {
        let slot = arena.tree_slot(link);
        if slot.visible() {
            if is_node_focusable(arena, link) {
                let order = arena
                    .cold_props(link)
                    .and_then(|c| c.focus_order)
                    .unwrap_or(0);
                let idx = *counter;
                *counter += 1;
                out.push(FocusEntry {
                    node_id: arena.node_id(link),
                    order,
                    tree_index: idx,
                });
            }
            collect_focusable_in_list(arena, slot.children(), counter, out);
        }
        cur = slot.next_sibling;
    }
}

/// Collects the ordered focus ring for a surface, respecting `Container::focus_scope(true)` traps
/// and `ElementProps::focus_order`.
pub(crate) fn collect_focus_ring<M>(
    arena: &NodeArena<M>,
    roots: ChildList,
    current_focus: Option<NodeId>,
) -> Vec<FocusEntry> {
    let mut entries = Vec::new();
    let mut counter = 0usize;
    let current_link = current_focus.and_then(|id| arena.resolve(id));
    if let Some(trap) = find_active_focus_trap(arena, roots, current_link) {
        if is_node_focusable(arena, trap) {
            let order = arena
                .cold_props(trap)
                .and_then(|c| c.focus_order)
                .unwrap_or(0);
            entries.push(FocusEntry {
                node_id: arena.node_id(trap),
                order,
                tree_index: 0,
            });
            counter = 1;
        }
        collect_focusable_in_list(arena, arena.child_list(trap), &mut counter, &mut entries);
    } else {
        collect_focusable_in_list(arena, roots, &mut counter, &mut entries);
    }
    entries.sort_by_key(|e| (e.order, e.tree_index));
    entries
}

/// Computes the next focusable `NodeId` when pressing `Tab` (`reverse = false`) or `Shift+Tab`
/// (`reverse = true`).
pub(crate) fn advance_focus<M>(
    arena: &NodeArena<M>,
    roots: ChildList,
    current: Option<NodeId>,
    reverse: bool,
) -> Option<NodeId> {
    let ring = collect_focus_ring(arena, roots, current);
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
    arena: &NodeArena<M>,
    focused_node: &mut Option<NodeId>,
    focused_key: &mut Option<ElementKey>,
    next: Option<NodeId>,
) -> (bool, Option<M>, Option<M>) {
    if next == *focused_node {
        return (false, None, None);
    }
    let on_blur = focused_node.and_then(|old_id| {
        arena
            .resolve(old_id)
            .and_then(|l| arena.cold_props(l))
            .and_then(|c| c.on_blur.clone())
    });
    *focused_node = next;
    *focused_key =
        next.and_then(|new_id| arena.resolve(new_id).and_then(|l| arena.tree_slot(l).key));
    let on_focus = next.and_then(|new_id| {
        arena
            .resolve(new_id)
            .and_then(|l| arena.cold_props(l))
            .and_then(|c| c.on_focus.clone())
    });
    (true, on_blur, on_focus)
}

pub(crate) mod node;

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::animation::{ExitLayout, MotionPreference, ScalarMotion};
use crate::arena::FrameVec;
use crate::asset::AssetCache;
use crate::geometry::Bounds;
use crate::input::{ElementKey, NodeId};
use crate::render::retained::{
    NODE_FLAG_GHOST, NODE_FLAG_IS_MEMO_HIT, RetainedTransformTransition,
};
use crate::render::{Element, ElementKind, RetainedNode};

use super::diff::Reconciler;
use super::layout::element_kind_tag;

/// Hard safety cap on simultaneous exiting ghost nodes per surface to prevent memory bloat under
/// rapid churn.
pub(super) const MAX_GHOSTS_PER_SURFACE: usize = 64;

/// Absolute maximum wall-clock lifetime of any exiting ghost node before forced cleanup.
pub(super) const MAX_GHOST_LIFETIME: Duration = Duration::from_secs(5);

pub(super) struct DiffPass<'a> {
    pub(super) assets: &'a AssetCache,
    pub(super) now: Instant,
    pub(super) dirty_rects: &'a mut Vec<Bounds>,
    pub(super) skipped_memo: &'a mut usize,
    pub(super) retired_ids: &'a mut Vec<NodeId>,
    pub(super) ghost_count: &'a mut usize,
}

#[inline]
fn sibling_matches_in_place<M: 'static>(el: &Element<M>, prev: &RetainedNode<M>) -> bool {
    if prev.is_ghost() {
        return false;
    }
    match &el.kind {
        ElementKind::MemoHit { key } => prev.key == Some(*key),
        _ => {
            let el_key = el.common().and_then(|c| c.key);
            match el_key {
                Some(k) => prev.key == Some(k),
                None => prev.key.is_none() && prev.kind_tag == element_kind_tag(el),
            }
        }
    }
}

/// Starts or advances an exiting ghost node's opacity/transform transitions, returning `true` if
/// the ghost is still alive and should be kept in the retained tree.
fn advance_or_start_ghost<M>(
    node: &mut RetainedNode<M>,
    motion_pref: MotionPreference,
    now: Instant,
    ghost_count: &mut usize,
) -> Option<ExitLayout> {
    if !cfg!(feature = "animation") || motion_pref != MotionPreference::Full {
        return None;
    }
    if node.is_ghost() {
        let tr = node.transitions.as_deref_mut()?;
        let (_, layout) = tr.exit_spec?;
        if tr.ghost_deadline.is_some_and(|dl| now >= dl) {
            return None;
        }
        if let Some(op) = tr.opacity.as_mut() {
            op.advance(now);
            node.opacity = op.value().clamp(0.0, 1.0);
        }
        if let Some(tf) = tr.transform.as_mut() {
            tf.advance(now);
            node.local_transform = tf.value();
        }
        if tr.is_active() {
            *ghost_count += 1;
            return Some(layout);
        }
        return None;
    }

    // Newly departing node: check if it declares an `.exit(...)` transition and we are under cap.
    if *ghost_count >= MAX_GHOSTS_PER_SURFACE {
        return None;
    }
    let (exit_tr, exit_layout) = node.transitions.as_deref()?.exit_spec?;
    if exit_tr.opacity.is_none() && exit_tr.transform.is_none() {
        return None;
    }

    let prev_opacity = node.opacity;
    let prev_transform = node.local_transform;
    node.strip_cold_for_ghost();
    node.diff_flags |= NODE_FLAG_GHOST;

    let tr = node.transitions.as_deref_mut()?;
    if let Some(target_op) = exit_tr.opacity {
        let mut st = tr
            .opacity
            .take()
            .unwrap_or_else(|| ScalarMotion::new(prev_opacity));
        st.advance(now);
        st.retarget(target_op, exit_tr.spec, now);
        st.advance(now);
        node.opacity = st.value().clamp(0.0, 1.0);
        tr.opacity = Some(st);
    }
    if let Some(target_tf) = exit_tr.transform {
        let mut st = tr
            .transform
            .take()
            .unwrap_or_else(|| RetainedTransformTransition::new(prev_transform));
        st.advance(now);
        st.retarget(target_tf, exit_tr.spec, now);
        st.advance(now);
        node.local_transform = st.value();
        tr.transform = Some(st);
    }
    tr.ghost_deadline = Some(now + MAX_GHOST_LIFETIME);

    if tr.is_active() {
        *ghost_count += 1;
        Some(exit_layout)
    } else {
        None
    }
}

impl<M: Clone + 'static> Reconciler<M> {
    /// Pass 1 (Pure Diff, zero geometry): reconciles `declared` children into `prev_nodes`.
    ///
    /// Uses a zero-allocation in-place fast path when sibling count and identity/kind match and no
    /// ghost nodes are active, falling back to keyed/positional matching on structural changes.
    pub(super) fn reconcile_children_diff(
        &mut self,
        declared: FrameVec<Element<M>>,
        prev_nodes: &mut Vec<RetainedNode<M>>,
        pass: &mut DiffPass<'_>,
    ) -> bool {
        // Fast path: identical sibling count, no ghosts, and matching keys/kind_tags -> update in
        // place with zero Vec/HashMap heap allocations.
        if declared.len() == prev_nodes.len()
            && declared
                .iter()
                .zip(prev_nodes.iter())
                .all(|(el, prev)| sibling_matches_in_place(el, prev))
        {
            let mut any_layout_dirty = false;
            for (el, prev) in declared.into_iter().zip(prev_nodes.iter_mut()) {
                if matches!(el.kind, ElementKind::MemoHit { .. }) {
                    *pass.skipped_memo += 1;
                    prev.diff_flags = NODE_FLAG_IS_MEMO_HIT;
                } else if self.update_node_in_place(el, prev, pass) {
                    any_layout_dirty = true;
                }
            }
            return any_layout_dirty;
        }

        // General path: insertions, removals, reorders, or active ghosts.
        let mut prev_slots: Vec<Option<RetainedNode<M>>> = prev_nodes.drain(..).map(Some).collect();

        let keyed_count = prev_slots
            .iter()
            .filter(|opt| opt.as_ref().is_some_and(|n| n.key.is_some()))
            .count();
        let keyed_map: Option<HashMap<ElementKey, usize>> = if keyed_count > 16 {
            let mut map = HashMap::with_capacity(keyed_count);
            for (i, opt) in prev_slots.iter().enumerate() {
                if let Some(n) = opt
                    && let Some(k) = n.key
                {
                    map.insert(k, i);
                }
            }
            Some(map)
        } else {
            None
        };

        let take_by_key = |k: ElementKey,
                           slots: &mut [Option<RetainedNode<M>>],
                           map: &Option<HashMap<ElementKey, usize>>|
         -> Option<RetainedNode<M>> {
            if let Some(m) = map {
                m.get(&k).and_then(|&idx| slots[idx].take())
            } else {
                slots
                    .iter_mut()
                    .find(|opt| opt.as_ref().is_some_and(|n| n.key == Some(k)))
                    .and_then(Option::take)
            }
        };

        let mut out = Vec::with_capacity(declared.len());
        let mut unkeyed_cursor = 0usize;

        for el in declared {
            if let ElementKind::MemoHit { key } = el.kind {
                if let Some(mut retained) = take_by_key(key, &mut prev_slots, &keyed_map)
                    && !retained.is_ghost()
                {
                    *pass.skipped_memo += 1;
                    retained.diff_flags = NODE_FLAG_IS_MEMO_HIT;
                    out.push(retained);
                }
                continue;
            }

            let kind_tag = element_kind_tag(&el);
            let el_key = el.common().and_then(|c| c.key);

            let matched_prev = if let Some(k) = el_key {
                take_by_key(k, &mut prev_slots, &keyed_map)
            } else {
                while unkeyed_cursor < prev_slots.len()
                    && prev_slots[unkeyed_cursor]
                        .as_ref()
                        .is_none_or(|n| n.key.is_some() || n.is_ghost())
                {
                    unkeyed_cursor += 1;
                }
                if unkeyed_cursor < prev_slots.len() {
                    let cur = unkeyed_cursor;
                    unkeyed_cursor += 1;
                    if prev_slots[cur]
                        .as_ref()
                        .is_some_and(|n| n.kind_tag == kind_tag)
                    {
                        prev_slots[cur].take()
                    } else {
                        None
                    }
                } else {
                    None
                }
            };

            let retained = match matched_prev {
                Some(mut prev) => {
                    self.update_node_in_place(el, &mut prev, pass);
                    prev
                }
                None => self.build_new_node(el, pass),
            };
            out.push(retained);
        }

        // Unmatched previous siblings: convert eligible `.exit(...)` nodes into non-interactive
        // ghost nodes (or continue active ghosts) and retire the rest.
        let mut out_of_flow_ghosts = Vec::new();
        for (orig_idx, opt) in prev_slots.into_iter().enumerate() {
            let Some(mut leftover) = opt else {
                continue;
            };
            if let Some(exit_layout) = advance_or_start_ghost(
                &mut leftover,
                self.motion_preference,
                pass.now,
                pass.ghost_count,
            ) {
                match exit_layout {
                    ExitLayout::InFlow => {
                        let insert_at = orig_idx.min(out.len());
                        out.insert(insert_at, leftover);
                    }
                    ExitLayout::OutOfFlow => {
                        out_of_flow_ghosts.push(leftover);
                    }
                }
            } else {
                self.retire_node_recursive(leftover, pass.dirty_rects, pass.retired_ids);
            }
        }
        out.extend(out_of_flow_ghosts);

        *prev_nodes = out;
        true
    }

    pub(super) fn retire_node_recursive(
        &mut self,
        node: RetainedNode<M>,
        dirty_rects: &mut Vec<Bounds>,
        out: &mut Vec<NodeId>,
    ) {
        if node.visible && node.visual.has_paint() {
            dirty_rects.push(node.visual.dirty_bounds(node.world_bounds));
        }
        out.push(node.node_id);
        self.node_ids.free(node.node_id);
        for child in node.children {
            self.retire_node_recursive(child, dirty_rects, out);
        }
    }
}

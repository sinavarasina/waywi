//! Pass 1 (Pure Diff, zero geometry) over [`NodeArena`].

pub(crate) mod node;

use std::collections::HashMap;
use std::time::{Duration, Instant};

use waywi_core::arena::FrameVec;
use waywi_core::geometry::Bounds;

use crate::animation::{ExitLayout, MotionPreference, ScalarMotion};
use crate::elements::{Element, ElementKind};
use crate::input::{ElementKey, NodeId};
use crate::traits::AssetMetadata;

use super::arena::{ChildList, NodeArena, SlotLink, TREE_FLAG_OUT_OF_FLOW_GHOST};
use super::diff::Reconciler;
use super::layout::element_kind_tag;
use super::pass::PassOutput;
use super::retained::{NODE_FLAG_GHOST, NODE_FLAG_IS_MEMO_HIT, RetainedTransformTransition};

/// Hard safety cap on simultaneous exiting ghost nodes per surface to prevent memory bloat under
/// rapid churn.
pub(super) const MAX_GHOSTS_PER_SURFACE: usize = 64;

/// Absolute maximum wall-clock lifetime of any exiting ghost node before forced cleanup.
pub(super) const MAX_GHOST_LIFETIME: Duration = Duration::from_secs(5);

pub(super) struct DiffPass<'a, M, A: AssetMetadata + ?Sized> {
    pub(super) assets: &'a A,
    pub(super) now: Instant,
    pub(super) out: &'a mut PassOutput<M>,
}

#[inline]
fn sibling_matches_in_place<M: 'static>(
    arena: &NodeArena<M>,
    el: &Element<M>,
    prev: SlotLink,
) -> bool {
    let slot = arena.tree_slot(prev);
    if slot.is_ghost() {
        return false;
    }
    match &el.kind {
        ElementKind::MemoHit { key } => slot.key == Some(*key),
        _ => {
            let el_key = el.common().and_then(|c| c.key);
            match el_key {
                Some(k) => slot.key == Some(k),
                None => slot.key.is_none() && slot.kind_tag == element_kind_tag(el),
            }
        }
    }
}

/// Starts or advances an exiting ghost node's opacity/transform transitions, returning `Some(layout)`
/// if the ghost is still alive and should remain in the retained tree.
fn advance_or_start_ghost<M>(
    arena: &mut NodeArena<M>,
    link: SlotLink,
    motion_pref: MotionPreference,
    now: Instant,
    ghost_count: &mut usize,
) -> Option<ExitLayout> {
    if !cfg!(feature = "animation") || motion_pref != MotionPreference::Full {
        return None;
    }
    let idx = link.index();
    if arena.tree[idx].is_ghost() {
        let tr = arena.cold[idx]
            .as_deref_mut()
            .and_then(|c| c.transitions.as_deref_mut())?;
        let (_, layout) = tr.exit_spec?;
        if tr.ghost_deadline.is_some_and(|dl| now >= dl) {
            return None;
        }
        if let Some(op) = tr.opacity.as_mut() {
            op.advance(now);
            arena.geometry[idx].opacity = op.value().clamp(0.0, 1.0);
        }
        if let Some(tf) = tr.transform.as_mut() {
            tf.advance(now);
            arena.layout[idx].local_transform = tf.value();
        }
        if tr.is_active() {
            *ghost_count += 1;
            return Some(layout);
        }
        return None;
    }

    if *ghost_count >= MAX_GHOSTS_PER_SURFACE {
        return None;
    }
    let (exit_tr, exit_layout) = arena.transitions(link)?.exit_spec?;
    if exit_tr.opacity.is_none() && exit_tr.transform.is_none() {
        return None;
    }

    let prev_opacity = arena.geometry[idx].opacity;
    let prev_transform = arena.layout[idx].local_transform;
    arena.strip_cold_for_ghost(link);
    arena.tree[idx].diff_flags |= NODE_FLAG_GHOST;
    if exit_layout == ExitLayout::OutOfFlow {
        arena.tree[idx].flags |= TREE_FLAG_OUT_OF_FLOW_GHOST;
    } else {
        arena.tree[idx].flags &= !TREE_FLAG_OUT_OF_FLOW_GHOST;
    }

    let tr = arena.cold[idx]
        .as_deref_mut()
        .and_then(|c| c.transitions.as_deref_mut())?;
    if let Some(target_op) = exit_tr.opacity {
        let mut st = tr
            .opacity
            .take()
            .unwrap_or_else(|| ScalarMotion::new(prev_opacity));
        st.advance(now);
        st.retarget(target_op, exit_tr.spec, now);
        st.advance(now);
        arena.geometry[idx].opacity = st.value().clamp(0.0, 1.0);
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
        arena.layout[idx].local_transform = st.value();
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
    /// Pass 1 (Pure Diff, zero geometry): reconciles `declared` children into `prev_list` under
    /// `parent`. Returns `(new_child_list, any_layout_dirty)`.
    ///
    /// Uses a zero-allocation in-place fast path when sibling count and identity/kind match and no
    /// ghost nodes are active.
    pub(super) fn reconcile_children_diff<A: AssetMetadata + ?Sized>(
        &mut self,
        parent: Option<SlotLink>,
        declared: FrameVec<Element<M>>,
        prev_list: ChildList,
        pass: &mut DiffPass<'_, M, A>,
    ) -> (ChildList, bool) {
        // Fast path: identical sibling count, no ghosts, and matching keys/kind_tags -> update in
        // place with zero Vec/HashMap heap allocations.
        if declared.len() == prev_list.len() {
            let mut all_match = true;
            let mut scan = prev_list.first;
            for el in declared.iter() {
                let Some(prev) = scan else {
                    all_match = false;
                    break;
                };
                if !sibling_matches_in_place(&self.arena, el, prev) {
                    all_match = false;
                    break;
                }
                scan = self.arena.next_sibling(prev);
            }
            if all_match {
                let mut any_layout_dirty = false;
                let mut cur = prev_list.first;
                for el in declared {
                    let prev = cur.expect("fast-path sibling count matched");
                    let next = self.arena.next_sibling(prev);
                    if matches!(el.kind, ElementKind::MemoHit { .. }) {
                        pass.out.skipped_memo += 1;
                        self.arena.tree_slot_mut(prev).diff_flags = NODE_FLAG_IS_MEMO_HIT;
                    } else if self.update_node_in_place(el, prev, pass) {
                        any_layout_dirty = true;
                    }
                    cur = next;
                }
                if any_layout_dirty {
                    pass.out.needs_layout = true;
                }
                return (prev_list, any_layout_dirty);
            }
        }

        // General path: insertions, removals, reorders, or active ghosts (moves only 4-byte
        // `SlotLink`s instead of 560-byte nodes).
        let mut prev_slots: Vec<Option<SlotLink>> = Vec::with_capacity(prev_list.len());
        let mut keyed_count = 0usize;
        let mut cur = prev_list.first;
        while let Some(link) = cur {
            let slot = self.arena.tree_slot(link);
            if slot.key.is_some() {
                keyed_count += 1;
            }
            prev_slots.push(Some(link));
            cur = slot.next_sibling;
        }

        let keyed_map: Option<HashMap<ElementKey, usize>> = if keyed_count > 16 {
            let mut map = HashMap::with_capacity(keyed_count);
            for (i, opt) in prev_slots.iter().enumerate() {
                if let Some(link) = opt
                    && let Some(k) = self.arena.tree_slot(*link).key
                {
                    map.insert(k, i);
                }
            }
            Some(map)
        } else {
            None
        };

        let take_by_key = |arena: &NodeArena<M>,
                           k: ElementKey,
                           slots: &mut [Option<SlotLink>],
                           map: &Option<HashMap<ElementKey, usize>>|
         -> Option<SlotLink> {
            if let Some(m) = map {
                m.get(&k).and_then(|&idx| slots[idx].take())
            } else {
                slots
                    .iter_mut()
                    .find(|opt| opt.is_some_and(|l| arena.tree_slot(l).key == Some(k)))
                    .and_then(Option::take)
            }
        };

        let mut out: Vec<SlotLink> = Vec::with_capacity(declared.len());
        let mut unkeyed_cursor = 0usize;

        for el in declared {
            if let ElementKind::MemoHit { key } = el.kind {
                if let Some(retained) = take_by_key(&self.arena, key, &mut prev_slots, &keyed_map)
                    && !self.arena.tree_slot(retained).is_ghost()
                {
                    pass.out.skipped_memo += 1;
                    self.arena.tree_slot_mut(retained).diff_flags = NODE_FLAG_IS_MEMO_HIT;
                    out.push(retained);
                }
                continue;
            }

            let kind_tag = element_kind_tag(&el);
            let el_key = el.common().and_then(|c| c.key);

            let matched_prev = if let Some(k) = el_key {
                take_by_key(&self.arena, k, &mut prev_slots, &keyed_map)
            } else {
                while unkeyed_cursor < prev_slots.len()
                    && prev_slots[unkeyed_cursor].is_none_or(|l| {
                        let s = self.arena.tree_slot(l);
                        s.key.is_some() || s.is_ghost()
                    })
                {
                    unkeyed_cursor += 1;
                }
                if unkeyed_cursor < prev_slots.len() {
                    let c = unkeyed_cursor;
                    unkeyed_cursor += 1;
                    if prev_slots[c].is_some_and(|l| self.arena.tree_slot(l).kind_tag == kind_tag) {
                        prev_slots[c].take()
                    } else {
                        None
                    }
                } else {
                    None
                }
            };

            let retained = match matched_prev {
                Some(prev) => {
                    self.update_node_in_place(el, prev, pass);
                    prev
                }
                None => self.build_new_node(el, pass),
            };
            out.push(retained);
        }

        // Unmatched previous siblings: convert eligible `.exit(...)` nodes into non-interactive
        // ghost nodes (or continue active ghosts) and retire the rest.
        let mut out_of_flow_ghosts: Vec<SlotLink> = Vec::new();
        for (orig_idx, opt) in prev_slots.into_iter().enumerate() {
            let Some(leftover) = opt else {
                continue;
            };
            if let Some(exit_layout) = advance_or_start_ghost(
                &mut self.arena,
                leftover,
                self.motion_preference,
                pass.now,
                &mut pass.out.ghost_count,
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
                self.arena.retire_subtree(
                    leftover,
                    &mut pass.out.retired_ids,
                    Some(&mut pass.out.dirty_rects),
                );
            }
        }
        out.extend(out_of_flow_ghosts);

        let new_list = self.arena.relink_children(parent, &out);
        pass.out.needs_layout = true;
        (new_list, true)
    }
}

/// Recursively removes exiting ghost nodes whose exit transitions have settled (or exceeded the
/// absolute safety deadline), emitting dirty rects, freeing slots, and marking `needs_layout`
/// when an `InFlow` ghost is pruned.
pub(super) fn prune_finished_ghosts<M>(
    arena: &mut NodeArena<M>,
    roots: &mut ChildList,
    now: Instant,
    dirty_rects: &mut Vec<Bounds>,
    retired_ids: &mut Vec<NodeId>,
    needs_layout: &mut bool,
) -> bool {
    prune_ghosts_in_list(
        arena,
        None,
        Some(roots),
        now,
        dirty_rects,
        retired_ids,
        needs_layout,
    )
}

fn prune_ghosts_in_list<M>(
    arena: &mut NodeArena<M>,
    parent: Option<SlotLink>,
    mut roots: Option<&mut ChildList>,
    now: Instant,
    dirty_rects: &mut Vec<Bounds>,
    retired_ids: &mut Vec<NodeId>,
    needs_layout: &mut bool,
) -> bool {
    let mut pruned_any = false;
    let mut cur = match parent {
        Some(p) => arena.tree_slot(p).first_child,
        None => roots.as_deref().and_then(|r| r.first),
    };

    while let Some(link) = cur {
        let slot = arena.tree_slot(link);
        let next = slot.next_sibling;
        if slot.is_ghost() {
            let expired = arena
                .transitions(link)
                .is_none_or(|tr| !tr.is_active() || tr.ghost_deadline.is_some_and(|dl| now >= dl));
            if expired {
                if !slot.is_out_of_flow_ghost() {
                    *needs_layout = true;
                }
                arena.unlink_child(link, roots.as_deref_mut());
                arena.retire_subtree(link, retired_ids, Some(dirty_rects));
                pruned_any = true;
                cur = next;
                continue;
            }
        }
        if slot.child_count > 0
            && prune_ghosts_in_list(
                arena,
                Some(link),
                None,
                now,
                dirty_rects,
                retired_ids,
                needs_layout,
            )
        {
            arena.layout_slot_mut(link).layout_cache.valid = false;
            pruned_any = true;
        }
        cur = next;
    }

    pruned_any
}

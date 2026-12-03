use std::time::Instant;

use crate::geometry::{Affine2D, Bounds, Point, Transform};
use crate::render::retained::{
    NODE_FLAG_GHOST, NODE_FLAG_IS_MEMO_HIT, NODE_FLAG_IS_NEW, NODE_FLAG_PREV_DIRTY_EMITTED,
    NODE_FLAG_VIS_OR_OPACITY_CHANGED, NODE_FLAG_VISUAL_CHANGED, NODE_FLAG_Z_CHANGED,
};
use crate::render::{RetainedNode, RetainedVisual};
use crate::sprite::SpriteSourceState;

use super::animation::collect_subtree_animation_state;

const LAYOUT_EVENT_EPSILON: f32 = 1e-3;

#[inline]
fn bounds_approx_eq(a: Bounds, b: Bounds) -> bool {
    (a.x.0 - b.x.0).abs() <= LAYOUT_EVENT_EPSILON
        && (a.y.0 - b.y.0).abs() <= LAYOUT_EVENT_EPSILON
        && (a.width.0 - b.width.0).abs() <= LAYOUT_EVENT_EPSILON
        && (a.height.0 - b.height.0).abs() <= LAYOUT_EVENT_EPSILON
}

#[inline]
pub(crate) fn compose_node_affine(
    bounds: Bounds,
    local_transform: Transform,
    parent_affine: Affine2D,
) -> (Affine2D, Affine2D, Bounds) {
    let local_affine = if local_transform.is_identity() {
        Affine2D::IDENTITY
    } else {
        local_transform.to_affine_around(local_transform.pivot_point(bounds))
    };
    let affine = local_affine.then(&parent_affine);
    let world_bounds = affine.transform_rect(bounds);
    (local_affine, affine, world_bounds)
}

pub(crate) struct ComposeCtx<'a, M> {
    pub(crate) now: Instant,
    pub(crate) dirty_rects: &'a mut Vec<Bounds>,
    pub(crate) layout_events: &'a mut Vec<M>,
    pub(crate) anim_deadline: &'a mut Option<Instant>,
    pub(crate) has_active_transitions: &'a mut bool,
}

#[inline]
fn push_dirty_dedup(dirty_rects: &mut Vec<Bounds>, rect: Bounds) {
    if dirty_rects.last().copied() != Some(rect) {
        dirty_rects.push(rect);
    }
}

/// Pass 3 (Compose): computes world affines, world bounds, and clip rects for the retained tree,
/// emits exact dirty rects by comparing against the previous frame's world state before overwrite,
/// fires epsilon-guarded `on_layout` callbacks, and collects active animation state.
pub(crate) fn compose_roots<M: 'static>(
    roots: &mut [RetainedNode<M>],
    ctx: &mut ComposeCtx<'_, M>,
) {
    for node in roots {
        compose_node(node, Affine2D::IDENTITY, None, false, ctx);
    }
}

fn compose_node<M: 'static>(
    node: &mut RetainedNode<M>,
    parent_affine: Affine2D,
    parent_clip: Option<Bounds>,
    parent_vis_or_opacity_changed: bool,
    ctx: &mut ComposeCtx<'_, M>,
) {
    let flags = node.diff_flags;
    node.diff_flags &= NODE_FLAG_GHOST;

    // FLIP layout transition: detect origin delta after Pass 2 (Layout) and inject a decaying
    // visual translation offset without triggering child relayout.
    if cfg!(feature = "animation")
        && let Some(lt) = node
            .transitions
            .as_deref_mut()
            .and_then(|t| t.layout_offset.as_mut())
    {
        let next_origin = Point::new(node.bounds.x, node.bounds.y);
        if let Some(prev_origin) = lt.prev_origin {
            let dx = prev_origin.x - next_origin.x;
            let dy = prev_origin.y - next_origin.y;
            if dx.0.abs() > LAYOUT_EVENT_EPSILON || dy.0.abs() > LAYOUT_EVENT_EPSILON {
                let cur = *lt.offset.value();
                lt.offset.snap_to(Point::new(cur.x + dx, cur.y + dy));
                lt.offset.retarget(Point::ZERO, lt.spec, ctx.now);
            }
        }
        lt.prev_origin = Some(next_origin);
    }

    let effective_transform = node
        .transitions
        .as_deref()
        .map_or(node.local_transform, |tr| {
            tr.apply_layout_offset(node.local_transform)
        });
    let (local_affine, affine, next_world_bounds) =
        compose_node_affine(node.bounds, effective_transform, parent_affine);

    let is_memo_hit = (flags & NODE_FLAG_IS_MEMO_HIT) != 0;
    let geom_changed = next_world_bounds != node.world_bounds
        || affine != node.affine
        || parent_clip != node.clip_rect;

    // Fast path for untouched memo-hit subtrees: no geometry, clip, or ancestor visibility change.
    if is_memo_hit && !geom_changed && !parent_vis_or_opacity_changed {
        collect_subtree_animation_state(node, ctx.anim_deadline, ctx.has_active_transitions);
        return;
    }

    let is_new = (flags & NODE_FLAG_IS_NEW) != 0;
    let prev_dirty_emitted = (flags & NODE_FLAG_PREV_DIRTY_EMITTED) != 0;
    let own_vis_or_opacity_changed = (flags & NODE_FLAG_VIS_OR_OPACITY_CHANGED) != 0;
    let prop_changed = (flags
        & (NODE_FLAG_VISUAL_CHANGED | NODE_FLAG_VIS_OR_OPACITY_CHANGED | NODE_FLAG_Z_CHANGED))
        != 0;
    let vis_or_opacity_changed = own_vis_or_opacity_changed || parent_vis_or_opacity_changed;

    if is_new {
        if node.visible && node.visual.has_paint() {
            push_dirty_dedup(ctx.dirty_rects, node.visual.dirty_bounds(next_world_bounds));
        }
    } else if geom_changed || prop_changed || parent_vis_or_opacity_changed {
        if !prev_dirty_emitted && node.visible && node.visual.has_paint() {
            push_dirty_dedup(ctx.dirty_rects, node.visual.dirty_bounds(node.world_bounds));
        }
        if node.visible && node.visual.has_paint() {
            push_dirty_dedup(ctx.dirty_rects, node.visual.dirty_bounds(next_world_bounds));
        }
    }

    node.local_affine = local_affine;
    node.affine = affine;
    node.world_bounds = next_world_bounds;
    node.clip_rect = parent_clip;

    // Emit `on_layout` when this node's resolved border-box bounds changed beyond epsilon.
    if !is_memo_hit
        && (flags & NODE_FLAG_GHOST) == 0
        && let Some(cold) = node.cold.as_deref_mut()
        && let Some(cb) = cold.on_layout.as_ref()
    {
        let should_emit = cold
            .last_emitted_layout
            .is_none_or(|prev_b| !bounds_approx_eq(prev_b, node.bounds));
        if should_emit {
            cold.last_emitted_layout = Some(node.bounds);
            if let Some(msg) = cb.call(node.bounds) {
                ctx.layout_events.push(msg);
            }
        }
    }

    if node.visible {
        if let (
            Some(tl),
            RetainedVisual::Sprite {
                mode: SpriteSourceState::Playing { .. },
                ..
            },
        ) = (&node.sprite_timeline, &node.visual)
            && let Some(dl) = tl.next_deadline
        {
            *ctx.anim_deadline = Some(ctx.anim_deadline.map_or(dl, |p| p.min(dl)));
        }
        if node.transitions.as_ref().is_some_and(|t| t.is_active()) {
            *ctx.has_active_transitions = true;
        }
    }

    let child_clip = if node.visual.is_clip() {
        match parent_clip {
            Some(prev_c) => prev_c.intersect(next_world_bounds),
            None => Some(next_world_bounds),
        }
    } else {
        parent_clip
    };

    for child in &mut node.children {
        compose_node(child, affine, child_clip, vis_or_opacity_changed, ctx);
    }
}

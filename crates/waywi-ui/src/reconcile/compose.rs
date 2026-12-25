//! Pass 3 (Compose): computes world affines, world bounds, clip rects, exact dirty rects,
//! epsilon-guarded `on_layout` callbacks, and animation deadlines over [`NodeArena`].

use std::time::Instant;

use waywi_core::geometry::{Affine2D, Bounds, Point, Transform};

use crate::sprite::SpriteSourceState;

use super::animation::collect_subtree_animation_state;
use super::arena::{ChildList, NodeArena, SlotLink};
use super::pass::PassOutput;
use super::retained::{
    NODE_FLAG_GHOST, NODE_FLAG_IS_MEMO_HIT, NODE_FLAG_IS_NEW, NODE_FLAG_PREV_DIRTY_EMITTED,
    NODE_FLAG_VIS_OR_OPACITY_CHANGED, NODE_FLAG_VISUAL_CHANGED, NODE_FLAG_Z_CHANGED,
    RetainedVisual,
};

const LAYOUT_EVENT_EPSILON: f32 = 1e-3;

#[inline]
fn bounds_approx_eq(a: Bounds, b: Bounds) -> bool {
    (a.x.0 - b.x.0).abs() <= LAYOUT_EVENT_EPSILON
        && (a.y.0 - b.y.0).abs() <= LAYOUT_EVENT_EPSILON
        && (a.width.0 - b.width.0).abs() <= LAYOUT_EVENT_EPSILON
        && (a.height.0 - b.height.0).abs() <= LAYOUT_EVENT_EPSILON
}

#[inline]
#[must_use]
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
    pub(crate) out: &'a mut PassOutput<M>,
}

/// Pass 3 (Compose) across a surface's root list.
pub(crate) fn compose_roots<M: 'static>(
    arena: &mut NodeArena<M>,
    roots: ChildList,
    ctx: &mut ComposeCtx<'_, M>,
) {
    let mut cur = roots.first;
    while let Some(link) = cur {
        let next = arena.next_sibling(link);
        compose_node(arena, link, Affine2D::IDENTITY, None, false, ctx);
        cur = next;
    }
}

fn compose_node<M: 'static>(
    arena: &mut NodeArena<M>,
    link: SlotLink,
    parent_affine: Affine2D,
    parent_clip: Option<Bounds>,
    parent_vis_or_opacity_changed: bool,
    ctx: &mut ComposeCtx<'_, M>,
) {
    let idx = link.index();
    let flags = arena.tree[idx].diff_flags;
    arena.tree[idx].diff_flags &= NODE_FLAG_GHOST;
    let visible = arena.tree[idx].visible();

    let node_bounds = arena.geometry[idx].bounds;

    // FLIP layout transition: detect origin delta after Pass 2 (Layout).
    if cfg!(feature = "animation")
        && let Some(lt) = arena.cold[idx]
            .as_deref_mut()
            .and_then(|c| c.transitions.as_deref_mut())
            .and_then(|t| t.layout_offset.as_mut())
    {
        let next_origin = Point::new(node_bounds.x, node_bounds.y);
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

    let local_transform = arena.layout[idx].local_transform;
    let effective_transform = arena.transitions(link).map_or(local_transform, |tr| {
        tr.apply_layout_offset(local_transform)
    });
    let (local_affine, affine, next_world_bounds) =
        compose_node_affine(node_bounds, effective_transform, parent_affine);

    let is_memo_hit = (flags & NODE_FLAG_IS_MEMO_HIT) != 0;
    let prev_world_bounds = arena.geometry[idx].world_bounds;
    let geom_changed = next_world_bounds != prev_world_bounds
        || affine != arena.geometry[idx].affine
        || parent_clip != arena.geometry[idx].clip_rect;

    if is_memo_hit && !geom_changed && !parent_vis_or_opacity_changed {
        collect_subtree_animation_state(
            arena,
            link,
            &mut ctx.out.next_deadline,
            &mut ctx.out.has_active_transitions,
        );
        return;
    }

    let is_new = (flags & NODE_FLAG_IS_NEW) != 0;
    let prev_dirty_emitted = (flags & NODE_FLAG_PREV_DIRTY_EMITTED) != 0;
    let own_vis_or_opacity_changed = (flags & NODE_FLAG_VIS_OR_OPACITY_CHANGED) != 0;
    let prop_changed = (flags
        & (NODE_FLAG_VISUAL_CHANGED | NODE_FLAG_VIS_OR_OPACITY_CHANGED | NODE_FLAG_Z_CHANGED))
        != 0;
    let vis_or_opacity_changed = own_vis_or_opacity_changed || parent_vis_or_opacity_changed;

    if let Some(vis) = arena.visuals[idx].as_ref() {
        if is_new {
            if visible && vis.has_paint() {
                ctx.out.push_dirty(vis.dirty_bounds(next_world_bounds));
            }
        } else if geom_changed || prop_changed || parent_vis_or_opacity_changed {
            if !prev_dirty_emitted && visible && vis.has_paint() {
                ctx.out.push_dirty(vis.dirty_bounds(prev_world_bounds));
            }
            if visible && vis.has_paint() {
                ctx.out.push_dirty(vis.dirty_bounds(next_world_bounds));
            }
        }
    }

    {
        let g = &mut arena.geometry[idx];
        g.local_affine = local_affine;
        g.affine = affine;
        g.world_bounds = next_world_bounds;
        g.clip_rect = parent_clip;
    }

    // Emit `on_layout` when this node's resolved border-box bounds changed beyond epsilon.
    if !is_memo_hit
        && (flags & NODE_FLAG_GHOST) == 0
        && let Some(props) = arena.cold_props_mut(link)
        && let Some(cb) = props.on_layout.as_ref()
    {
        let should_emit = props
            .last_emitted_layout
            .is_none_or(|prev_b| !bounds_approx_eq(prev_b, node_bounds));
        if should_emit {
            props.last_emitted_layout = Some(node_bounds);
            if let Some(msg) = cb.call(node_bounds) {
                ctx.out.layout_events.push(msg);
            }
        }
    }

    if visible && let Some(cold) = arena.cold(link) {
        if let (
            Some(tl),
            Some(RetainedVisual::Sprite {
                mode: SpriteSourceState::Playing { .. },
                ..
            }),
        ) = (&cold.sprite_timeline, arena.visuals[idx].as_ref())
            && let Some(dl) = tl.next_deadline
        {
            ctx.out.next_deadline = Some(ctx.out.next_deadline.map_or(dl, |p| p.min(dl)));
        }
        if cold
            .transitions
            .as_deref()
            .is_some_and(super::retained::RetainedTransitions::is_active)
        {
            ctx.out.has_active_transitions = true;
        }
    }

    let is_clip = arena.visuals[idx]
        .as_ref()
        .is_some_and(RetainedVisual::is_clip);
    let child_clip = if is_clip {
        match parent_clip {
            Some(prev_c) => prev_c.intersect(next_world_bounds),
            None => Some(next_world_bounds),
        }
    } else {
        parent_clip
    };

    let mut ch = arena.tree[idx].first_child;
    while let Some(child) = ch {
        let next = arena.next_sibling(child);
        compose_node(
            arena,
            child,
            affine,
            child_clip,
            vis_or_opacity_changed,
            ctx,
        );
        ch = next;
    }
}

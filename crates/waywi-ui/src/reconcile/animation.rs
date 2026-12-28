//! Animation deadline collection, single-pass animation ticking, and asset revision updates over
//! [`NodeArena`].

use std::time::Instant;

use waywi_core::asset::{AssetId, SourceRect};
use waywi_core::geometry::{Affine2D, Bounds};

use crate::input::NodeId;
use crate::sprite::SpriteSourceState;

use super::arena::{ChildList, NodeArena, SlotLink};
use super::retained::RetainedVisual;

pub(crate) fn collect_subtree_animation_state<M>(
    arena: &NodeArena<M>,
    link: SlotLink,
    out_deadline: &mut Option<Instant>,
    has_active_transitions: &mut bool,
) {
    let slot = arena.tree_slot(link);
    if !slot.visible() {
        return;
    }
    if let Some(cold) = arena.cold(link) {
        if let (
            Some(tl),
            RetainedVisual::Sprite {
                mode: SpriteSourceState::Playing { .. },
                ..
            },
        ) = (&cold.sprite_timeline, arena.visual(link))
            && let Some(dl) = tl.next_deadline
        {
            *out_deadline = Some(out_deadline.map_or(dl, |p| p.min(dl)));
        }
        if cold
            .transitions
            .as_deref()
            .is_some_and(super::retained::RetainedTransitions::is_active)
        {
            *has_active_transitions = true;
        }
    }
    let mut ch = slot.first_child;
    while let Some(child) = ch {
        let next = arena.next_sibling(child);
        collect_subtree_animation_state(arena, child, out_deadline, has_active_transitions);
        ch = next;
    }
}

pub(crate) struct NodeTickCtx<'a, M> {
    pub(crate) now: Instant,
    pub(crate) tick_transitions: bool,
    pub(crate) changed_frames: &'a mut Vec<(NodeId, SourceRect)>,
    pub(crate) dirty_rects: &'a mut Vec<Bounds>,
    pub(crate) next_deadline: &'a mut Option<Instant>,
    pub(crate) emitted_messages: &'a mut Vec<M>,
    pub(crate) transitions_changed: &'a mut bool,
    pub(crate) needs_layout: &'a mut bool,
    pub(crate) has_active_transitions: &'a mut bool,
}

/// Single-pass top-down animation ticker for sprite timelines and retained element transitions.
pub(crate) fn tick_node_animations<M: Clone>(
    arena: &mut NodeArena<M>,
    link: SlotLink,
    parent_affine: Affine2D,
    parent_affine_changed: bool,
    parent_opacity_changed: bool,
    parent_clip: Option<Bounds>,
    ctx: &mut NodeTickCtx<'_, M>,
) {
    let slot = arena.tree_slot(link);
    if !slot.visible() {
        return;
    }
    let idx = link.index();
    let node_id = arena.node_id(link);

    // Split column borrows cleanly across SoA vectors!
    if let Some(cold) = arena.cold[idx].as_deref_mut()
        && let (
            Some(tl),
            Some(RetainedVisual::Sprite {
                sheet,
                mode:
                    SpriteSourceState::Playing {
                        animation,
                        playback_override,
                    },
                resolved_frame,
                ..
            }),
        ) = (&mut cold.sprite_timeline, arena.visuals[idx].as_mut())
        && cfg!(feature = "animation")
    {
        let adv = tl.advance(
            sheet,
            animation.as_str(),
            *playback_override,
            ctx.now,
            true,
            cold.on_animation_end.is_some(),
        );
        if adv.frame_changed {
            *resolved_frame = adv.frame;
            ctx.changed_frames.push((
                node_id,
                SourceRect::from(sheet.frame_source_rect(adv.frame)),
            ));
            ctx.dirty_rects.push(arena.geometry[idx].world_bounds);
        }
        if adv.just_finished
            && let Some(ref msg) = cold.on_animation_end
        {
            ctx.emitted_messages.push(msg.clone());
        }
        if let Some(d) = adv.next_deadline {
            *ctx.next_deadline = Some(ctx.next_deadline.map_or(d, |p| p.min(d)));
        }
    }

    let old_bounds = arena.geometry[idx].world_bounds;
    let old_dirty = arena.visuals[idx]
        .as_ref()
        .filter(|v| v.has_paint())
        .map(|v| v.dirty_bounds(old_bounds));

    let mut opacity_changed = false;
    let mut local_transform_changed = false;
    let mut style_changed = false;

    if cfg!(feature = "animation")
        && let Some(tr) = arena.cold[idx]
            .as_deref_mut()
            .and_then(|c| c.transitions.as_deref_mut())
    {
        if ctx.tick_transitions {
            if let Some(op) = tr.opacity.as_mut()
                && op.advance(ctx.now)
            {
                let clamped = op.value().clamp(0.0, 1.0);
                if (arena.geometry[idx].opacity - clamped).abs() > f32::EPSILON {
                    arena.geometry[idx].opacity = clamped;
                    opacity_changed = true;
                }
            }

            if let Some(tf) = tr.transform.as_mut()
                && tf.advance(ctx.now)
            {
                arena.layout[idx].local_transform = tf.value();
                local_transform_changed = true;
            }

            if let Some(lt) = tr.layout_offset.as_mut()
                && lt.offset.advance(ctx.now)
            {
                local_transform_changed = true;
            }

            if local_transform_changed {
                let eff = tr.apply_layout_offset(arena.layout[idx].local_transform);
                arena.geometry[idx].local_affine = if eff.is_identity() {
                    Affine2D::IDENTITY
                } else {
                    eff.to_affine_around(eff.pivot_point(arena.geometry[idx].bounds))
                };
            }

            if let Some(RetainedVisual::Box {
                fill,
                corner_radius,
                border,
                shadows,
                decorations,
                ..
            }) = arena.visuals[idx].as_mut()
            {
                if let Some(ft) = tr.fill.as_mut()
                    && ft.advance(ctx.now)
                {
                    *fill = ft.value().clone();
                    style_changed = true;
                }
                if let Some(rt) = tr.corner_radius.as_mut()
                    && rt.advance(ctx.now)
                {
                    *corner_radius = *rt.value();
                    style_changed = true;
                }
                if let Some(bt) = tr.border.as_mut()
                    && bt.advance(ctx.now)
                {
                    *border = bt.value().clone();
                    style_changed = true;
                }
                if let Some(st) = tr.shadow.as_mut()
                    && st.advance(ctx.now)
                {
                    *shadows = st.value().clone();
                    style_changed = true;
                }
                if let Some(ot) = tr.outline.as_mut()
                    && ot.advance(ctx.now)
                {
                    let next = *ot.value();
                    let visible = next.is_visible();
                    match (visible, decorations.as_deref_mut()) {
                        (true, Some(dec)) => dec.outline = Some(next),
                        (true, None) => {
                            *decorations = Some(Box::new(crate::style::BoxDecorations {
                                outline: Some(next),
                                border_dash: None,
                            }));
                        }
                        (false, Some(dec)) => {
                            dec.outline = None;
                            if dec.is_empty() {
                                *decorations = None;
                            }
                        }
                        (false, None) => {}
                    }
                    style_changed = true;
                }
            }

            if let Some(sz_tr) = tr.size.as_mut()
                && sz_tr.initialized
                && sz_tr.motion.advance(ctx.now)
            {
                *ctx.needs_layout = true;
                *ctx.transitions_changed = true;
            }
        }

        if tr.is_active() {
            *ctx.has_active_transitions = true;
        }
    }

    let affine_changed = local_transform_changed || parent_affine_changed;
    if affine_changed {
        let g = &mut arena.geometry[idx];
        g.affine = g.local_affine.then(&parent_affine);
        g.world_bounds = g.affine.transform_rect(g.bounds);
        g.clip_rect = parent_clip;
    }

    let eff_opacity_changed = opacity_changed || parent_opacity_changed;
    if eff_opacity_changed || affine_changed || style_changed {
        *ctx.transitions_changed = true;
        if let Some(prev_dirty) = old_dirty {
            ctx.dirty_rects.push(prev_dirty);
        }
        if let Some(vis) = arena.visuals[idx].as_ref()
            && vis.has_paint()
        {
            let new_dirty = vis.dirty_bounds(arena.geometry[idx].world_bounds);
            if old_dirty != Some(new_dirty) {
                ctx.dirty_rects.push(new_dirty);
            }
        }
    }

    let cur_world = arena.geometry[idx].world_bounds;
    let is_clip = arena.visuals[idx]
        .as_ref()
        .is_some_and(RetainedVisual::is_clip);
    let child_clip = if is_clip {
        match parent_clip {
            Some(prev_c) => prev_c.intersect(cur_world),
            None => Some(cur_world),
        }
    } else {
        parent_clip
    };
    let cur_affine = arena.geometry[idx].affine;

    let mut ch = arena.tree[idx].first_child;
    while let Some(child) = ch {
        let next = arena.next_sibling(child);
        tick_node_animations(
            arena,
            child,
            cur_affine,
            affine_changed,
            eff_opacity_changed,
            child_clip,
            ctx,
        );
        ch = next;
    }
}

pub(crate) fn update_asset_rev_in_list<M>(
    arena: &mut NodeArena<M>,
    list: ChildList,
    asset_id: AssetId,
    new_rev: u64,
    new_dims: Option<(u32, u32)>,
) -> bool {
    let mut hit = false;
    let mut cur = list.first;
    while let Some(link) = cur {
        let idx = link.index();
        match arena.visuals[idx].as_mut() {
            Some(RetainedVisual::Image {
                asset,
                asset_revision,
                ..
            }) if asset.id == asset_id => {
                *asset_revision = new_rev;
                if let Some((w, h)) = new_dims {
                    asset.width = w;
                    asset.height = h;
                }
                hit = true;
            }
            Some(RetainedVisual::Sprite {
                sheet,
                asset_revision,
                ..
            }) if sheet.asset.id == asset_id => {
                *asset_revision = new_rev;
                if let Some((w, h)) = new_dims {
                    sheet.asset.width = w;
                    sheet.asset.height = h;
                }
                hit = true;
            }
            _ => {}
        }
        let children = arena.child_list(link);
        if !children.is_empty()
            && update_asset_rev_in_list(arena, children, asset_id, new_rev, new_dims)
        {
            hit = true;
        }
        cur = arena.next_sibling(link);
    }
    hit
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU32;
    use std::time::Duration;

    use waywi_core::asset::{AssetId, ImageAsset, ImageFilter};
    use waywi_core::shared_str::SharedStr;

    use super::*;
    use crate::reconcile::arena::{
        GeometrySlot, LayoutSlot, NodeCold, TREE_FLAG_VISIBLE, TreeSlot,
    };
    use crate::sprite::{FpsExt, Frames, PlaybackMode, SpriteSheet, SpriteTimeline};

    #[test]
    fn collect_subtree_deadlines_preserves_future_step_deadline_not_first_frame() {
        let asset = ImageAsset {
            id: AssetId::new(1),
            width: 64,
            height: 16,
        };
        let sheet = SpriteSheet::new(asset)
            .frame_size(16, 16)
            .animation_with_mode("walk", Frames::range(0..4), 10.fps(), PlaybackMode::Loop);

        let t0 = Instant::now();
        let mut tl = SpriteTimeline::new(SharedStr::from_static("walk"), t0, 0);
        let adv = tl.advance(
            &sheet,
            "walk",
            None,
            t0 + Duration::from_millis(250),
            true,
            false,
        );
        assert_eq!(adv.frame, 2);
        assert_eq!(adv.next_deadline, Some(t0 + Duration::from_millis(300)));

        let mut arena = NodeArena::<()>::new();
        let link = arena.alloc(
            TreeSlot {
                key: None,
                generation: NonZeroU32::MIN,
                parent: None,
                first_child: None,
                last_child: None,
                next_sibling: None,
                prev_sibling: None,
                z_index: 0,
                child_count: 0,
                flags: TREE_FLAG_VISIBLE,
                diff_flags: 0,
                kind_tag: 3,
            },
            GeometrySlot::default(),
            LayoutSlot::default(),
            RetainedVisual::Sprite {
                sheet,
                asset_revision: 1,
                mode: SpriteSourceState::Playing {
                    animation: SharedStr::from_static("walk"),
                    playback_override: None,
                },
                resolved_frame: adv.frame,
                filter: ImageFilter::Nearest,
            },
            Some(Box::new(NodeCold {
                sprite_timeline: Some(tl),
                ..NodeCold::default()
            })),
        );

        let mut collected = None;
        let mut active_tr = false;
        collect_subtree_animation_state(&arena, link, &mut collected, &mut active_tr);
        assert_eq!(collected, adv.next_deadline);
        assert_eq!(collected, Some(t0 + Duration::from_millis(300)));
        assert!(!active_tr);
    }
}

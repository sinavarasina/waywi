//! Single-node creation (`build_new_node`) and in-place reconciliation (`update_node_in_place`)
//! over [`NodeArena`].

use std::num::{NonZeroU32, NonZeroUsize};
use std::time::Instant;

use waywi_core::geometry::{
    Affine2D, Bounds, Edges, Layout, Length, LogicalSize, Point, Transform,
};

use crate::animation::{Motion, MotionPreference, ScalarMotion};
use crate::elements::{Element, ElementKind};
use crate::input::{ColdProps, ElementTransitions};
use crate::sprite::{SpriteSheet, SpriteSourceState, SpriteTimeline};
use crate::style::{BoxStyle, Outline};
use crate::traits::AssetMetadata;

use super::super::arena::{
    ChildList, GeometrySlot, LayoutSlot, NodeCold, SlotLink, TREE_FLAG_FOCUS_TRAP,
    TREE_FLAG_FOCUSABLE, TREE_FLAG_INPUT_ENABLED, TREE_FLAG_OUT_OF_FLOW_GHOST, TREE_FLAG_VISIBLE,
    TreeSlot,
};
use super::super::diff::Reconciler;
use super::super::layout::element_kind_tag;
use super::super::retained::{
    NODE_FLAG_GHOST, NODE_FLAG_IS_NEW, NODE_FLAG_LAYOUT_DIRTY, NODE_FLAG_PREV_DIRTY_EMITTED,
    NODE_FLAG_VIS_OR_OPACITY_CHANGED, NODE_FLAG_VISUAL_CHANGED, NODE_FLAG_Z_CHANGED,
    NodeLayoutCache, RetainedLayoutTransition, RetainedSizeTransition, RetainedTransformTransition,
    RetainedTransitions, RetainedVisual,
};
use super::DiffPass;

#[inline]
fn resolve_target_transform<M: 'static>(el: &Element<M>, base: Transform) -> Transform {
    let mut t = base;
    match &el.kind {
        ElementKind::Sprite(sp) => {
            if sp.flip_x {
                t.scale_x = -t.scale_x;
            }
            if sp.flip_y {
                t.scale_y = -t.scale_y;
            }
        }
        ElementKind::Image(img) => {
            if img.flip_x {
                t.scale_x = -t.scale_x;
            }
            if img.flip_y {
                t.scale_y = -t.scale_y;
            }
        }
        _ => {}
    }
    t
}

struct TreeFlagsInput {
    visible: bool,
    input_enabled: bool,
    focus_trap: bool,
    focusable: bool,
}

#[inline]
fn pack_tree_flags(input: TreeFlagsInput) -> u16 {
    let mut f = 0u16;
    if input.visible {
        f |= TREE_FLAG_VISIBLE;
    }
    if input.input_enabled {
        f |= TREE_FLAG_INPUT_ENABLED;
    }
    if input.focus_trap {
        f |= TREE_FLAG_FOCUS_TRAP;
    }
    if input.focusable {
        f |= TREE_FLAG_FOCUSABLE;
    }
    f
}

fn resolve_sprite_timeline(
    sheet: &SpriteSheet,
    mode: &SpriteSourceState,
    prev_timeline: Option<SpriteTimeline>,
    visible: bool,
    has_end_handler: bool,
    now: Instant,
) -> (usize, Option<SpriteTimeline>) {
    match mode {
        SpriteSourceState::FixedFrame(idx) => (*idx, None),
        SpriteSourceState::Playing {
            animation,
            playback_override,
        } => {
            let mut tl = match prev_timeline {
                Some(old) if old.animation == *animation => old,
                _ => {
                    let start_idx = sheet
                        .get_animation(animation.as_str())
                        .map_or(0, |a| a.frames.first_frame());
                    SpriteTimeline::new(animation.clone(), now, start_idx)
                }
            };
            let frame = if cfg!(feature = "animation") && visible {
                let adv = tl.advance(
                    sheet,
                    animation.as_str(),
                    *playback_override,
                    now,
                    false,
                    has_end_handler,
                );
                adv.frame
            } else {
                tl.next_deadline = None;
                tl.current_frame
            };
            (frame, Some(tl))
        }
    }
}

fn visual_affects_layout(prev: &RetainedVisual, next: &RetainedVisual) -> bool {
    match (prev, next) {
        (RetainedVisual::Box { .. }, RetainedVisual::Box { .. }) => false,
        (
            RetainedVisual::Text {
                content: t1,
                spans: sp1,
                font_size: fs1,
                line_height_multiplier: lh1,
                font: fn1,
                align: a1,
                bounds_mode: bm1,
                overflow: ov1,
                max_lines: ml1,
                letter_spacing: ls1,
                ..
            },
            RetainedVisual::Text {
                content: t2,
                spans: sp2,
                font_size: fs2,
                line_height_multiplier: lh2,
                font: fn2,
                align: a2,
                bounds_mode: bm2,
                overflow: ov2,
                max_lines: ml2,
                letter_spacing: ls2,
                ..
            },
        ) => {
            t1 != t2
                || sp1 != sp2
                || fs1 != fs2
                || (lh1 - lh2).abs() > f32::EPSILON
                || fn1 != fn2
                || a1 != a2
                || bm1 != bm2
                || ov1 != ov2
                || ml1 != ml2
                || (ls1.0 - ls2.0).abs() > f32::EPSILON
        }
        (
            RetainedVisual::Image {
                asset: a1,
                asset_revision: r1,
                source_rect: sr1,
                ..
            },
            RetainedVisual::Image {
                asset: a2,
                asset_revision: r2,
                source_rect: sr2,
                ..
            },
        ) => a1 != a2 || r1 != r2 || sr1 != sr2,
        (
            RetainedVisual::Sprite {
                sheet: s1,
                mode: m1,
                resolved_frame: rf1,
                ..
            },
            RetainedVisual::Sprite {
                sheet: s2,
                mode: m2,
                resolved_frame: rf2,
                ..
            },
        ) => s1.asset != s2.asset || m1 != m2 || rf1 != rf2,
        (RetainedVisual::Canvas { .. }, RetainedVisual::Canvas { .. }) => false,
        _ => true,
    }
}

fn apply_box_style_transitions(
    tr: &mut RetainedTransitions,
    prev_style: Option<&BoxStyle>,
    mut target: BoxStyle,
    specs: &ElementTransitions,
    now: Instant,
) -> BoxStyle {
    if let Some(spec) = specs.fill {
        let state = match tr.fill.as_mut() {
            Some(existing) => {
                existing.advance(now);
                existing.retarget(target.fill, spec, now);
                existing.advance(now);
                existing
            }
            None => {
                let initial = prev_style
                    .map(|p| p.fill.clone())
                    .unwrap_or_else(|| target.fill.clone());
                let mut st = Motion::new(initial);
                st.retarget(target.fill, spec, now);
                st.advance(now);
                tr.fill.insert(st)
            }
        };
        target.fill = state.value().clone();
    } else {
        tr.fill = None;
    }

    if let Some(spec) = specs.corner_radius {
        let state = match tr.corner_radius.as_mut() {
            Some(existing) => {
                existing.advance(now);
                existing.retarget(target.corner_radius, spec, now);
                existing.advance(now);
                existing
            }
            None => {
                let initial = prev_style.map_or(target.corner_radius, |p| p.corner_radius);
                let mut st = Motion::new(initial);
                st.retarget(target.corner_radius, spec, now);
                st.advance(now);
                tr.corner_radius.insert(st)
            }
        };
        target.corner_radius = *state.value();
    } else {
        tr.corner_radius = None;
    }

    if let Some(spec) = specs.border {
        let state = match tr.border.as_mut() {
            Some(existing) => {
                existing.advance(now);
                existing.retarget(target.border, spec, now);
                existing.advance(now);
                existing
            }
            None => {
                let initial = prev_style
                    .map(|p| p.border.clone())
                    .unwrap_or_else(|| target.border.clone());
                let mut st = Motion::new(initial);
                st.retarget(target.border, spec, now);
                st.advance(now);
                tr.border.insert(st)
            }
        };
        target.border = state.value().clone();
    } else {
        tr.border = None;
    }

    if let Some(spec) = specs.shadow {
        let state = match tr.shadow.as_mut() {
            Some(existing) => {
                existing.advance(now);
                existing.retarget(target.shadows, spec, now);
                existing.advance(now);
                existing
            }
            None => {
                let initial = prev_style
                    .map(|p| p.shadows.clone())
                    .unwrap_or_else(|| target.shadows.clone());
                let mut st = Motion::new(initial);
                st.retarget(target.shadows, spec, now);
                st.advance(now);
                tr.shadow.insert(st)
            }
        };
        target.shadows = state.value().clone();
    } else {
        tr.shadow = None;
    }

    if let Some(spec) = specs.outline {
        let target_outline = target.outline().unwrap_or(Outline::NONE);
        let state = match tr.outline.as_mut() {
            Some(existing) => {
                existing.advance(now);
                existing.retarget(target_outline, spec, now);
                existing.advance(now);
                existing
            }
            None => {
                let initial = prev_style
                    .and_then(BoxStyle::outline)
                    .unwrap_or(target_outline);
                let mut st = Motion::new(initial);
                st.retarget(target_outline, spec, now);
                st.advance(now);
                tr.outline.insert(st)
            }
        };
        target.set_outline(Some(*state.value()));
    } else {
        tr.outline = None;
    }

    target
}

impl<M: Clone + 'static> Reconciler<M> {
    /// Builds a brand-new node inside `self.arena` during Pass 1 (Diff) with zero layout work.
    pub(super) fn build_new_node<A: AssetMetadata + ?Sized>(
        &mut self,
        el: Element<M>,
        pass: &mut DiffPass<'_, M, A>,
    ) -> SlotLink {
        let kind_tag = element_kind_tag(&el);
        let common = el.common().expect("non-memo element has common props");
        let key = common.key;
        let layout_props = common.layout;
        let visible = common.paint.visible;
        let input_enabled = common.input_enabled;
        let target_opacity = common.paint.opacity;
        let target_transform = resolve_target_transform(&el, common.paint.transform);
        let z_index = common.paint.z_index;
        let cursor = common.cursor;
        let tr_specs = common.transitions();

        let mut initial_opacity = target_opacity;
        let mut initial_transform = target_transform;

        let mut transitions = if cfg!(feature = "animation")
            && self.motion_preference == MotionPreference::Full
            && tr_specs.any()
        {
            debug_assert!(
                key.is_some(),
                "elements with .transition_*() / .enter() / .exit() must set .key(...) for stable identity across sibling reorders"
            );
            let mut tr = Box::new(RetainedTransitions::default());
            if let Some(enter) = tr_specs.enter {
                if let Some(from_op) = enter.opacity {
                    let mut st = ScalarMotion::new(from_op);
                    st.retarget(target_opacity, enter.spec, pass.now);
                    st.advance(pass.now);
                    initial_opacity = st.value().clamp(0.0, 1.0);
                    tr.opacity = Some(st);
                }
                if let Some(from_tf) = enter.transform {
                    let mut st = RetainedTransformTransition::new(from_tf);
                    st.retarget(target_transform, enter.spec, pass.now);
                    st.advance(pass.now);
                    initial_transform = st.value();
                    tr.transform = Some(st);
                }
            }
            if tr.opacity.is_none() && tr_specs.opacity.is_some() {
                tr.opacity = Some(ScalarMotion::new(target_opacity));
            }
            if tr.transform.is_none() && tr_specs.transform.is_some() {
                tr.transform = Some(RetainedTransformTransition::new(target_transform));
            }
            if let Some(spec) = tr_specs.layout {
                tr.layout_offset = Some(RetainedLayoutTransition::new(spec, None));
            }
            if let Some(spec) = tr_specs.size {
                tr.size = Some(RetainedSizeTransition::new_uninitialized(spec));
            }
            tr.exit_spec = tr_specs.exit;
            Some(tr)
        } else {
            None
        };

        let mut container_layout = Layout::Stack;
        let mut container_padding = Edges::ZERO;
        let mut focus_trap = false;
        let mut sprite_timeline = None;
        let mut on_animation_end = None;
        let mut container_children = None;
        let props: Option<Box<ColdProps<M>>>;

        let visual = match el.kind {
            ElementKind::Text(t) => {
                props = t.common.cold;
                let wrap_to_width = !matches!(layout_props.size.width, Length::Auto)
                    || layout_props.max_width.is_some()
                    || layout_props.flex > 0.0;
                RetainedVisual::Text {
                    content: t.content,
                    spans: t.spans.map(Vec::into_boxed_slice),
                    font_size: t.font_size,
                    line_height_multiplier: t.line_height_multiplier,
                    color: t.color,
                    font: t.font,
                    align: t.align,
                    bounds_mode: t.bounds_mode,
                    overflow: t.overflow,
                    max_lines: t.max_lines.and_then(|n| NonZeroUsize::new(n.max(1))),
                    wrap_to_width,
                    underline: t.underline,
                    strikethrough: t.strikethrough,
                    letter_spacing: t.letter_spacing,
                    shadow: t.shadow,
                }
            }
            ElementKind::Image(img) => {
                props = img.common.cold;
                let rev = pass.assets.revision_of(img.asset.id);
                RetainedVisual::Image {
                    asset: img.asset,
                    asset_revision: rev,
                    fit: img.fit,
                    filter: img.filter,
                    source_rect: img.source_rect,
                    tint: img.tint,
                    corner_radius: img.corner_radius,
                }
            }
            ElementKind::Sprite(sp) => {
                props = sp.common.cold;
                on_animation_end = sp.on_animation_end;
                let rev = pass.assets.revision_of(sp.sheet.asset.id);
                let (resolved_frame, tl) = resolve_sprite_timeline(
                    &sp.sheet,
                    &sp.mode,
                    None,
                    visible,
                    on_animation_end.is_some(),
                    pass.now,
                );
                sprite_timeline = tl;
                RetainedVisual::Sprite {
                    sheet: sp.sheet,
                    asset_revision: rev,
                    mode: sp.mode,
                    resolved_frame,
                    filter: sp.filter,
                }
            }
            ElementKind::Canvas(c) => {
                props = c.common.cold;
                RetainedVisual::Canvas {
                    cache_key: c.cache_key,
                    draw: c.draw,
                }
            }
            ElementKind::Container(c) => {
                props = c.common.cold;
                container_layout = c.layout;
                container_padding = c.padding;
                focus_trap = c.focus_trap;
                if !c.children.is_empty() {
                    container_children = Some(c.children);
                }
                let style = if let Some(tr) = transitions.as_deref_mut() {
                    apply_box_style_transitions(tr, None, c.style, &tr_specs, pass.now)
                } else {
                    c.style
                };
                RetainedVisual::from_box_style(style)
            }
            ElementKind::MemoHit { .. } => unreachable!("handled by sibling reconciler"),
        };

        let focusable = props.as_deref().is_some_and(|p| p.focusable);
        let cold = if props.is_some()
            || transitions.is_some()
            || sprite_timeline.is_some()
            || on_animation_end.is_some()
        {
            Some(Box::new(NodeCold {
                props,
                transitions,
                sprite_timeline,
                on_animation_end,
            }))
        } else {
            None
        };

        let link = self.arena.alloc(
            TreeSlot {
                key,
                generation: NonZeroU32::MIN,
                parent: None,
                first_child: None,
                last_child: None,
                next_sibling: None,
                prev_sibling: None,
                z_index,
                child_count: 0,
                flags: pack_tree_flags(TreeFlagsInput {
                    visible,
                    input_enabled,
                    focus_trap,
                    focusable,
                }),
                diff_flags: NODE_FLAG_IS_NEW | NODE_FLAG_LAYOUT_DIRTY,
                kind_tag,
            },
            GeometrySlot {
                bounds: Bounds::ZERO,
                world_bounds: Bounds::ZERO,
                local_affine: Affine2D::IDENTITY,
                affine: Affine2D::IDENTITY,
                clip_rect: None,
                opacity: initial_opacity,
                cursor,
            },
            LayoutSlot {
                layout_props,
                container_layout,
                container_padding,
                local_transform: initial_transform,
                layout_cache: NodeLayoutCache::default(),
            },
            visual,
            cold,
        );

        if let Some(declared_children) = container_children {
            let _ =
                self.reconcile_children_diff(Some(link), declared_children, ChildList::EMPTY, pass);
        }

        link
    }

    /// Updates an existing node in place inside `self.arena` during Pass 1 (Diff) with zero layout
    /// work. Returns `true` if any layout-relevant property or child subtree changed.
    pub(super) fn update_node_in_place<A: AssetMetadata + ?Sized>(
        &mut self,
        el: Element<M>,
        link: SlotLink,
        pass: &mut DiffPass<'_, M, A>,
    ) -> bool {
        let idx = link.index();
        let kind_tag = element_kind_tag(&el);
        let common = el.common().expect("non-memo element has common props");
        let key = common.key;
        let next_layout_props = common.layout;
        let next_visible = common.paint.visible;
        let next_input_enabled = common.input_enabled;
        let target_opacity = common.paint.opacity;
        let target_transform = resolve_target_transform(&el, common.paint.transform);
        let next_z_index = common.paint.z_index;
        let next_cursor = common.cursor;
        let tr_specs = common.transitions();

        let prev_slot = self.arena.tree[idx];
        let was_ghost = prev_slot.is_ghost();
        let prev_visible = prev_slot.visible();
        let prev_opacity = self.arena.geometry[idx].opacity;
        let prev_z_index = prev_slot.z_index;
        let prev_local_transform = self.arena.layout[idx].local_transform;
        let prev_bounds = self.arena.geometry[idx].bounds;
        let prev_last_emitted_layout = self
            .arena
            .cold_props(link)
            .and_then(|c| c.last_emitted_layout);

        let resume_spec = if was_ghost {
            tr_specs
                .enter
                .map(|e| e.spec)
                .or_else(|| tr_specs.exit.map(|(e, _)| e.spec))
        } else {
            None
        };
        let eff_opacity_spec = tr_specs.opacity.or(resume_spec);
        let eff_transform_spec = tr_specs.transform.or(resume_spec);

        // Update transitions in place without reallocating `Box<NodeCold>` or `Box<RetainedTransitions>`.
        let (next_opacity, next_transform) = if cfg!(feature = "animation")
            && self.motion_preference == MotionPreference::Full
            && (tr_specs.any() || was_ghost)
        {
            debug_assert!(
                key.is_some(),
                "elements with .transition_*() / .enter() / .exit() must set .key(...) for stable identity across sibling reorders"
            );
            let tr = self
                .arena
                .cold_or_insert(link)
                .transitions
                .get_or_insert_with(|| Box::new(RetainedTransitions::default()));
            tr.ghost_deadline = None;
            tr.exit_spec = tr_specs.exit;

            let eff_opacity = if let Some(spec) = eff_opacity_spec {
                let state = match tr.opacity.as_mut() {
                    Some(existing) => {
                        existing.advance(pass.now);
                        existing.retarget(target_opacity, spec, pass.now);
                        existing.advance(pass.now);
                        existing
                    }
                    None => {
                        let mut st = ScalarMotion::new(prev_opacity);
                        st.retarget(target_opacity, spec, pass.now);
                        st.advance(pass.now);
                        tr.opacity.insert(st)
                    }
                };
                state.value().clamp(0.0, 1.0)
            } else {
                tr.opacity = None;
                target_opacity
            };

            let eff_transform = if let Some(spec) = eff_transform_spec {
                let state = match tr.transform.as_mut() {
                    Some(existing) => {
                        existing.advance(pass.now);
                        existing.retarget(target_transform, spec, pass.now);
                        existing.advance(pass.now);
                        existing
                    }
                    None => {
                        let mut st = RetainedTransformTransition::new(prev_local_transform);
                        st.retarget(target_transform, spec, pass.now);
                        st.advance(pass.now);
                        tr.transform.insert(st)
                    }
                };
                state.value()
            } else {
                tr.transform = None;
                target_transform
            };

            if let Some(spec) = tr_specs.layout {
                match tr.layout_offset.as_mut() {
                    Some(existing) => {
                        existing.offset.advance(pass.now);
                        existing.spec = spec;
                    }
                    None => {
                        tr.layout_offset = Some(RetainedLayoutTransition::new(
                            spec,
                            Some(Point::new(prev_bounds.x, prev_bounds.y)),
                        ));
                    }
                }
            } else {
                tr.layout_offset = None;
            }

            if let Some(spec) = tr_specs.size {
                match tr.size.as_mut() {
                    Some(existing) => {
                        existing.motion.advance(pass.now);
                        existing.spec = spec;
                    }
                    None => {
                        tr.size = Some(RetainedSizeTransition::new_initialized(
                            spec,
                            LogicalSize::new(prev_bounds.width, prev_bounds.height),
                        ));
                    }
                }
            } else {
                tr.size = None;
            }

            (eff_opacity, eff_transform)
        } else {
            if let Some(cold) = self.arena.cold_mut(link) {
                cold.transitions = None;
            }
            (target_opacity, target_transform)
        };

        let mut layout_dirty = self.arena.layout[idx].layout_props != next_layout_props;
        let mut next_container_layout = Layout::Stack;
        let mut next_container_padding = Edges::ZERO;
        let mut next_focus_trap = false;
        let mut next_sprite_timeline = None;
        let mut next_on_animation_end = None;
        let mut next_props: Option<Box<ColdProps<M>>>;

        let mut is_container = false;
        let next_visual = match el.kind {
            ElementKind::Text(t) => {
                next_props = t.common.cold;
                let wrap_to_width = !matches!(next_layout_props.size.width, Length::Auto)
                    || next_layout_props.max_width.is_some()
                    || next_layout_props.flex > 0.0;
                RetainedVisual::Text {
                    content: t.content,
                    spans: t.spans.map(Vec::into_boxed_slice),
                    font_size: t.font_size,
                    line_height_multiplier: t.line_height_multiplier,
                    color: t.color,
                    font: t.font,
                    align: t.align,
                    bounds_mode: t.bounds_mode,
                    overflow: t.overflow,
                    max_lines: t.max_lines.and_then(|n| NonZeroUsize::new(n.max(1))),
                    wrap_to_width,
                    underline: t.underline,
                    strikethrough: t.strikethrough,
                    letter_spacing: t.letter_spacing,
                    shadow: t.shadow,
                }
            }
            ElementKind::Image(img) => {
                next_props = img.common.cold;
                let rev = pass.assets.revision_of(img.asset.id);
                RetainedVisual::Image {
                    asset: img.asset,
                    asset_revision: rev,
                    fit: img.fit,
                    filter: img.filter,
                    source_rect: img.source_rect,
                    tint: img.tint,
                    corner_radius: img.corner_radius,
                }
            }
            ElementKind::Sprite(sp) => {
                next_props = sp.common.cold;
                next_on_animation_end = sp.on_animation_end;
                let rev = pass.assets.revision_of(sp.sheet.asset.id);
                let prev_tl = self
                    .arena
                    .cold_mut(link)
                    .and_then(|c| c.sprite_timeline.take());
                let (resolved_frame, tl) = resolve_sprite_timeline(
                    &sp.sheet,
                    &sp.mode,
                    prev_tl,
                    next_visible,
                    next_on_animation_end.is_some(),
                    pass.now,
                );
                next_sprite_timeline = tl;
                RetainedVisual::Sprite {
                    sheet: sp.sheet,
                    asset_revision: rev,
                    mode: sp.mode,
                    resolved_frame,
                    filter: sp.filter,
                }
            }
            ElementKind::Canvas(c) => {
                next_props = c.common.cold;
                RetainedVisual::Canvas {
                    cache_key: c.cache_key,
                    draw: c.draw,
                }
            }
            ElementKind::Container(c) => {
                is_container = true;
                next_props = c.common.cold;
                next_container_layout = c.layout;
                next_container_padding = c.padding;
                next_focus_trap = c.focus_trap;
                if self.arena.layout[idx].container_layout != next_container_layout
                    || self.arena.layout[idx].container_padding != next_container_padding
                {
                    layout_dirty = true;
                }
                let prev_children = self.arena.tree[idx].children();
                if !c.children.is_empty() || !prev_children.is_empty() {
                    let (_, ch_dirty) =
                        self.reconcile_children_diff(Some(link), c.children, prev_children, pass);
                    if ch_dirty {
                        layout_dirty = true;
                    }
                }
                // Apply box style transitions reading previous visual and mutating transitions
                // across disjoint SoA columns!
                let style = if let Some(tr) = self.arena.cold[idx]
                    .as_deref_mut()
                    .and_then(|cold| cold.transitions.as_deref_mut())
                {
                    let prev_style = self.arena.visuals[idx]
                        .as_ref()
                        .and_then(RetainedVisual::to_box_style);
                    apply_box_style_transitions(
                        tr,
                        prev_style.as_ref(),
                        c.style,
                        &tr_specs,
                        pass.now,
                    )
                } else {
                    c.style
                };
                RetainedVisual::from_box_style(style)
            }
            ElementKind::MemoHit { .. } => unreachable!("handled by sibling reconciler"),
        };

        if !is_container && self.arena.tree[idx].child_count > 0 {
            let mut old_ch = self.arena.tree[idx].first_child;
            self.arena.tree[idx].first_child = None;
            self.arena.tree[idx].last_child = None;
            self.arena.tree[idx].child_count = 0;
            while let Some(ch) = old_ch {
                let next = self.arena.next_sibling(ch);
                self.arena.retire_subtree(
                    ch,
                    &mut pass.out.retired_ids,
                    Some(&mut pass.out.dirty_rects),
                );
                old_ch = next;
            }
            layout_dirty = true;
        }

        // Preserve `last_emitted_layout` so `on_layout` only fires when bounds actually change.
        if let Some(prev_b) = prev_last_emitted_layout
            && let Some(cold) = next_props.as_deref_mut()
            && cold.on_layout.is_some()
        {
            cold.last_emitted_layout = Some(prev_b);
        }

        let (visual_affects, visual_changed, prev_has_paint, prev_dirty_rect) = {
            let prev_visual = self.arena.visual(link);
            let affects = !layout_dirty && visual_affects_layout(prev_visual, &next_visual);
            let changed = prev_visual.visual_changed(&next_visual);
            let has_paint = prev_visual.has_paint();
            let dirty = if has_paint {
                Some(prev_visual.dirty_bounds(self.arena.geometry[idx].world_bounds))
            } else {
                None
            };
            (affects, changed, has_paint, dirty)
        };
        if visual_affects {
            layout_dirty = true;
        }

        let vis_or_opacity_changed =
            prev_visible != next_visible || (prev_opacity - next_opacity).abs() > f32::EPSILON;
        let z_changed = prev_z_index != next_z_index;

        let mut flags = 0u8;
        if layout_dirty {
            flags |= NODE_FLAG_LAYOUT_DIRTY;
            self.arena.layout[idx].layout_cache.valid = false;
        }
        if visual_changed {
            flags |= NODE_FLAG_VISUAL_CHANGED;
        }
        if vis_or_opacity_changed {
            flags |= NODE_FLAG_VIS_OR_OPACITY_CHANGED;
        }
        if z_changed {
            flags |= NODE_FLAG_Z_CHANGED;
        }

        // Emit previous dirty bounds BEFORE overwriting `visuals[idx]`.
        if (visual_changed || vis_or_opacity_changed || z_changed)
            && prev_visible
            && prev_has_paint
            && let Some(rect) = prev_dirty_rect
        {
            pass.out.push_dirty(rect);
            flags |= NODE_FLAG_PREV_DIRTY_EMITTED;
        }

        let focusable = next_props.as_deref().is_some_and(|p| p.focusable);
        let packed = pack_tree_flags(TreeFlagsInput {
            visible: next_visible,
            input_enabled: next_input_enabled,
            focus_trap: next_focus_trap,
            focusable,
        });
        {
            let ts = &mut self.arena.tree[idx];
            ts.key = key;
            ts.kind_tag = kind_tag;
            ts.diff_flags = flags & !NODE_FLAG_GHOST;
            ts.z_index = next_z_index;
            // Preserve `TREE_FLAG_ALIVE`, clear `TREE_FLAG_OUT_OF_FLOW_GHOST`, update live flags.
            ts.flags = (ts.flags
                & !(TREE_FLAG_VISIBLE
                    | TREE_FLAG_INPUT_ENABLED
                    | TREE_FLAG_FOCUS_TRAP
                    | TREE_FLAG_FOCUSABLE
                    | TREE_FLAG_OUT_OF_FLOW_GHOST))
                | packed;
        }
        {
            let ls = &mut self.arena.layout[idx];
            ls.layout_props = next_layout_props;
            ls.container_layout = next_container_layout;
            ls.container_padding = next_container_padding;
            ls.local_transform = next_transform;
        }
        {
            let gs = &mut self.arena.geometry[idx];
            gs.opacity = next_opacity;
            gs.cursor = next_cursor;
        }
        self.arena.visuals[idx] = Some(next_visual);

        // Update cold slot in place without unnecessary Box churn.
        let need_cold = next_props.is_some()
            || next_sprite_timeline.is_some()
            || next_on_animation_end.is_some()
            || self.arena.cold[idx]
                .as_deref()
                .is_some_and(|c| c.transitions.is_some());
        if need_cold {
            let cold = self.arena.cold_or_insert(link);
            cold.props = next_props;
            cold.sprite_timeline = next_sprite_timeline;
            cold.on_animation_end = next_on_animation_end;
        } else {
            self.arena.cold[idx] = None;
        }

        layout_dirty
    }
}

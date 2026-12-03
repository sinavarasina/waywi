use crate::animation::{Motion, MotionPreference, ScalarMotion};
use crate::geometry::{Affine2D, Bounds, Edges, Layout, Length, LogicalSize, Point, Transform};
use crate::input::ColdProps;
use crate::render::retained::{
    NODE_FLAG_GHOST, NODE_FLAG_IS_NEW, NODE_FLAG_LAYOUT_DIRTY, NODE_FLAG_PREV_DIRTY_EMITTED,
    NODE_FLAG_VIS_OR_OPACITY_CHANGED, NODE_FLAG_VISUAL_CHANGED, NODE_FLAG_Z_CHANGED,
    NodeLayoutCache, RetainedLayoutTransition, RetainedSizeTransition, RetainedTransformTransition,
    RetainedTransitions,
};
use crate::render::{
    BoxStyle, CanvasDrawHandle, Element, ElementKind, RetainedNode, RetainedVisual,
};
use crate::sprite::{SpriteSheet, SpriteSourceState, SpriteTimeline};

use super::super::diff::Reconciler;
use super::super::layout::element_kind_tag;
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

fn resolve_sprite_timeline(
    sheet: &SpriteSheet,
    mode: &SpriteSourceState,
    prev_timeline: Option<SpriteTimeline>,
    visible: bool,
    has_end_handler: bool,
    now: std::time::Instant,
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
        (RetainedVisual::Box(_), RetainedVisual::Box(_)) => false,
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
    specs: &crate::input::props::ElementTransitions,
    now: std::time::Instant,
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

    target
}

impl<M: Clone + 'static> Reconciler<M> {
    /// Builds a brand-new `RetainedNode` from `el` during Pass 1 (Diff) with zero layout work.
    pub(super) fn build_new_node(
        &mut self,
        el: Element<M>,
        pass: &mut DiffPass<'_>,
    ) -> RetainedNode<M> {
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

        let node_id = self.node_ids.alloc();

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
        let mut children = Vec::new();
        let cold: Option<Box<ColdProps<M>>>;

        let visual = match el.kind {
            ElementKind::Text(t) => {
                cold = t.common.cold;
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
                    max_lines: t.max_lines,
                    wrap_to_width,
                    underline: t.underline,
                    strikethrough: t.strikethrough,
                    letter_spacing: t.letter_spacing,
                }
            }
            ElementKind::Image(img) => {
                cold = img.common.cold;
                let rev = pass.assets.revision_of(img.asset.id);
                RetainedVisual::Image {
                    asset: img.asset,
                    asset_revision: rev,
                    fit: img.fit,
                    filter: img.filter,
                    source_rect: img.source_rect,
                }
            }
            ElementKind::Sprite(sp) => {
                cold = sp.common.cold;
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
                cold = c.common.cold;
                RetainedVisual::Canvas {
                    cache_key: c.cache_key,
                    draw: CanvasDrawHandle { func: c.draw },
                }
            }
            ElementKind::Container(c) => {
                cold = c.common.cold;
                container_layout = c.layout;
                container_padding = c.padding;
                focus_trap = c.focus_trap;
                if !c.children.is_empty() {
                    self.reconcile_children_diff(c.children, &mut children, pass);
                }
                let style = if let Some(tr) = transitions.as_deref_mut() {
                    apply_box_style_transitions(tr, None, c.style, &tr_specs, pass.now)
                } else {
                    c.style
                };
                RetainedVisual::Box(style)
            }
            ElementKind::MemoHit { .. } => unreachable!("handled by sibling reconciler"),
        };

        RetainedNode {
            node_id,
            key,
            kind_tag,
            diff_flags: NODE_FLAG_IS_NEW | NODE_FLAG_LAYOUT_DIRTY,
            layout_props,
            container_layout,
            container_padding,
            focus_trap,
            layout_cache: NodeLayoutCache::default(),
            bounds: Bounds::ZERO,
            world_bounds: Bounds::ZERO,
            local_transform: initial_transform,
            local_affine: Affine2D::IDENTITY,
            affine: Affine2D::IDENTITY,
            clip_rect: None,
            z_index,
            visible,
            input_enabled,
            opacity: initial_opacity,
            cursor,
            cold,
            visual,
            sprite_timeline,
            transitions,
            on_animation_end,
            children,
        }
    }

    /// Updates an existing `RetainedNode` in place during Pass 1 (Diff) with zero layout work.
    /// Returns `true` if any layout-relevant property or child subtree changed.
    pub(super) fn update_node_in_place(
        &mut self,
        el: Element<M>,
        node: &mut RetainedNode<M>,
        pass: &mut DiffPass<'_>,
    ) -> bool {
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

        let was_ghost = node.is_ghost();
        let prev_visible = node.visible;
        let prev_opacity = node.opacity;
        let prev_z_index = node.z_index;
        let prev_local_transform = node.local_transform;
        let prev_bounds = node.bounds;
        let prev_last_emitted_layout = node.cold.as_deref().and_then(|c| c.last_emitted_layout);

        // If a keyed element reappears while its exiting ghost is still alive, cancel exit cleanly
        // and retarget smoothly from its current mid-exit animated opacity/transform (zero jump!).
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

        // Update transitions in place (no Box reallocation if transitions were already present).
        let (next_opacity, next_transform) = if cfg!(feature = "animation")
            && self.motion_preference == MotionPreference::Full
            && (tr_specs.any() || was_ghost)
        {
            debug_assert!(
                key.is_some(),
                "elements with .transition_*() / .enter() / .exit() must set .key(...) for stable identity across sibling reorders"
            );
            let tr = node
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
            node.transitions = None;
            (target_opacity, target_transform)
        };

        let mut layout_dirty = node.layout_props != next_layout_props;
        let mut next_container_layout = Layout::Stack;
        let mut next_container_padding = Edges::ZERO;
        let mut next_focus_trap = false;
        let mut next_sprite_timeline = None;
        let mut next_on_animation_end = None;
        let mut next_cold: Option<Box<ColdProps<M>>>;

        let mut is_container = false;
        let next_visual = match el.kind {
            ElementKind::Text(t) => {
                next_cold = t.common.cold;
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
                    max_lines: t.max_lines,
                    wrap_to_width,
                    underline: t.underline,
                    strikethrough: t.strikethrough,
                    letter_spacing: t.letter_spacing,
                }
            }
            ElementKind::Image(img) => {
                next_cold = img.common.cold;
                let rev = pass.assets.revision_of(img.asset.id);
                RetainedVisual::Image {
                    asset: img.asset,
                    asset_revision: rev,
                    fit: img.fit,
                    filter: img.filter,
                    source_rect: img.source_rect,
                }
            }
            ElementKind::Sprite(sp) => {
                next_cold = sp.common.cold;
                next_on_animation_end = sp.on_animation_end;
                let rev = pass.assets.revision_of(sp.sheet.asset.id);
                let prev_tl = node.sprite_timeline.take();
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
                next_cold = c.common.cold;
                RetainedVisual::Canvas {
                    cache_key: c.cache_key,
                    draw: CanvasDrawHandle { func: c.draw },
                }
            }
            ElementKind::Container(c) => {
                is_container = true;
                next_cold = c.common.cold;
                next_container_layout = c.layout;
                next_container_padding = c.padding;
                next_focus_trap = c.focus_trap;
                if node.container_layout != next_container_layout
                    || node.container_padding != next_container_padding
                {
                    layout_dirty = true;
                }
                if (!c.children.is_empty() || !node.children.is_empty())
                    && self.reconcile_children_diff(c.children, &mut node.children, pass)
                {
                    layout_dirty = true;
                }
                let style = if let Some(tr) = node.transitions.as_deref_mut() {
                    let prev_style = match &node.visual {
                        RetainedVisual::Box(s) => Some(s),
                        _ => None,
                    };
                    apply_box_style_transitions(tr, prev_style, c.style, &tr_specs, pass.now)
                } else {
                    c.style
                };
                RetainedVisual::Box(style)
            }
            ElementKind::MemoHit { .. } => unreachable!("handled by sibling reconciler"),
        };

        if !is_container && !node.children.is_empty() {
            for old_child in node.children.drain(..) {
                self.retire_node_recursive(old_child, pass.dirty_rects, pass.retired_ids);
            }
            layout_dirty = true;
        }

        // Preserve `last_emitted_layout` so `on_layout` only fires when bounds actually change.
        if let Some(prev_b) = prev_last_emitted_layout
            && let Some(cold) = next_cold.as_deref_mut()
            && cold.on_layout.is_some()
        {
            cold.last_emitted_layout = Some(prev_b);
        }

        if !layout_dirty && visual_affects_layout(&node.visual, &next_visual) {
            layout_dirty = true;
        }

        let visual_changed = node.visual.visual_changed(&next_visual);
        let vis_or_opacity_changed =
            prev_visible != next_visible || (prev_opacity - next_opacity).abs() > f32::EPSILON;
        let z_changed = prev_z_index != next_z_index;

        let mut flags = 0u8;
        if layout_dirty {
            flags |= NODE_FLAG_LAYOUT_DIRTY;
            node.layout_cache.valid = false;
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

        // Emit previous dirty bounds BEFORE overwriting `node.visual` so shrinking/removed shadows
        // leave zero visual artifacts without storing a duplicate snapshot on `RetainedNode`.
        if (visual_changed || vis_or_opacity_changed || z_changed)
            && prev_visible
            && node.visual.has_paint()
        {
            pass.dirty_rects
                .push(node.visual.dirty_bounds(node.world_bounds));
            flags |= NODE_FLAG_PREV_DIRTY_EMITTED;
        }

        node.key = key;
        node.kind_tag = kind_tag;
        // Explicitly clear `NODE_FLAG_GHOST` whenever a resurrected ghost becomes live again.
        node.diff_flags = flags & !NODE_FLAG_GHOST;
        node.layout_props = next_layout_props;
        node.container_layout = next_container_layout;
        node.container_padding = next_container_padding;
        node.focus_trap = next_focus_trap;
        node.local_transform = next_transform;
        node.z_index = next_z_index;
        node.visible = next_visible;
        node.input_enabled = next_input_enabled;
        node.opacity = next_opacity;
        node.cursor = next_cursor;
        node.cold = next_cold;
        node.visual = next_visual;
        node.sprite_timeline = next_sprite_timeline;
        node.on_animation_end = next_on_animation_end;

        layout_dirty
    }
}

#[cfg(test)]
mod tests {
    use std::mem::size_of;

    use crate::input::CommonProps;
    use crate::render::{Element, RetainedNode, RetainedVisual};

    #[test]
    fn core_ui_struct_size_baseline() {
        let common_sz = size_of::<CommonProps<()>>();
        let element_sz = size_of::<Element<()>>();
        let retained_sz = size_of::<RetainedNode<()>>();
        let visual_sz = size_of::<RetainedVisual>();

        eprintln!(
            "size_of check: CommonProps<()>={common_sz}B, Element<()>={element_sz}B, RetainedNode<()>={retained_sz}B, RetainedVisual={visual_sz}B"
        );

        // Guardrails anchored to measured Fase 0 baseline:
        // - `--no-default-features`: CommonProps=408B, Element=520B, RetainedNode=584B, RetainedVisual=112B
        // - `--all-features`:        CommonProps=472B, Element=584B, RetainedNode=648B, RetainedVisual=112B
        assert!(
            common_sz <= 480,
            "CommonProps<()> grew beyond Fase 0 baseline: {common_sz}B"
        );
        assert!(
            element_sz <= 592,
            "Element<()> grew beyond Fase 0 baseline: {element_sz}B"
        );
        assert!(
            retained_sz <= 656,
            "RetainedNode<()> grew beyond Fase 0 baseline: {retained_sz}B"
        );
        assert!(
            visual_sz <= 128,
            "RetainedVisual grew beyond Fase 0 baseline: {visual_sz}B"
        );
    }
}

//! Retained paint commands, transition states, measurement caches, and draw/hit flattening over
//! [`NodeArena`].

use std::num::NonZeroUsize;
use std::time::Instant;

use waywi_core::asset::{ImageAsset, ImageFilter, ImageFit, SourceRect};
use waywi_core::color::Color;
use waywi_core::geometry::{Affine2D, Bounds, LogicalPx, LogicalSize, Point, Transform};
use waywi_core::shared_str::SharedStr;

use crate::animation::{ExitLayout, Motion, PresenceTransition, ScalarMotion, TransitionSpec};
use crate::canvas::CanvasDrawHandle;
use crate::input::{EventHandlers, HitTestNode, NodeId};
use crate::sprite::{SpriteSheet, SpriteSourceState};
use crate::style::{
    BorderSides, BoxDecorations, BoxShadows, BoxStyle, CornerRadius, Fill, Outline,
};
use crate::text::{Font, TextAlign, TextBoundsMode, TextOverflow, TextShadow, TextSpan};

use super::arena::{ChildList, NodeArena, SlotLink};

#[derive(Debug, Clone, PartialEq)]
pub enum PaintPayload {
    Box(BoxStyle),
    Text {
        content: SharedStr,
        spans: Option<Box<[TextSpan]>>,
        font_size: LogicalPx,
        line_height_multiplier: f32,
        color: Color,
        font: Font,
        align: TextAlign,
        bounds_mode: TextBoundsMode,
        overflow: TextOverflow,
        max_lines: Option<NonZeroUsize>,
        wrap_to_width: bool,
        underline: bool,
        strikethrough: bool,
        letter_spacing: LogicalPx,
        shadow: TextShadow,
    },
    Image {
        asset: ImageAsset,
        asset_revision: u64,
        fit: ImageFit,
        filter: ImageFilter,
        source_rect: Option<SourceRect>,
        tint: Option<Color>,
        corner_radius: CornerRadius,
    },
    Canvas {
        cache_key: Option<u64>,
        draw: CanvasDrawHandle,
    },
    ClipPush {
        corner_radius: CornerRadius,
    },
    ClipPop,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DrawCommand {
    pub node_id: NodeId,
    pub local_rect: Bounds,
    pub affine: Affine2D,
    pub world_bounds: Bounds,
    pub clip_rect: Option<Bounds>,
    pub z_index: i32,
    pub paint_order: usize,
    pub opacity: f32,
    pub payload: PaintPayload,
}

/// Quantized constraint key for node-resident intrinsic measurement caching.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MeasureKey {
    pub avail_w_bits: u32,
    pub avail_h_bits: u32,
    pub scale_120ths: u32,
}

/// Node-resident intrinsic measurement cache keyed by available space and surface scale.
#[derive(Debug, Clone, Copy, Default)]
pub struct NodeLayoutCache {
    pub key: MeasureKey,
    pub intrinsic: LogicalSize,
    pub valid: bool,
}

/// Compact bitflags recording what changed on a node during Pass 1 (Diff) so Pass 2 (Layout) and
/// Pass 3 (Compose) can emit exact dirty rects without extra snapshot fields.
pub const NODE_FLAG_IS_NEW: u8 = 1 << 0;
pub const NODE_FLAG_LAYOUT_DIRTY: u8 = 1 << 1;
pub const NODE_FLAG_VISUAL_CHANGED: u8 = 1 << 2;
pub const NODE_FLAG_VIS_OR_OPACITY_CHANGED: u8 = 1 << 3;
pub const NODE_FLAG_Z_CHANGED: u8 = 1 << 4;
pub const NODE_FLAG_PREV_DIRTY_EMITTED: u8 = 1 << 5;
pub const NODE_FLAG_IS_MEMO_HIT: u8 = 1 << 6;
pub const NODE_FLAG_GHOST: u8 = 1 << 7;

/// Retained component-wise transform transition.
#[derive(Debug, Clone, Copy)]
pub struct RetainedTransformTransition {
    tx: ScalarMotion,
    ty: ScalarMotion,
    sx: ScalarMotion,
    sy: ScalarMotion,
    rot: ScalarMotion,
    pivot_x: f32,
    pivot_y: f32,
}

impl RetainedTransformTransition {
    pub(crate) fn new(initial: Transform) -> Self {
        Self {
            tx: ScalarMotion::new(initial.translate_x.0),
            ty: ScalarMotion::new(initial.translate_y.0),
            sx: ScalarMotion::new(initial.scale_x),
            sy: ScalarMotion::new(initial.scale_y),
            rot: ScalarMotion::new(initial.rotation_rad),
            pivot_x: initial.pivot_x,
            pivot_y: initial.pivot_y,
        }
    }

    pub(crate) fn retarget(&mut self, target: Transform, spec: TransitionSpec, now: Instant) {
        self.tx.retarget(target.translate_x.0, spec, now);
        self.ty.retarget(target.translate_y.0, spec, now);
        self.sx.retarget(target.scale_x, spec, now);
        self.sy.retarget(target.scale_y, spec, now);
        self.rot.retarget(target.rotation_rad, spec, now);
        self.pivot_x = target.pivot_x;
        self.pivot_y = target.pivot_y;
    }

    pub(crate) fn advance(&mut self, now: Instant) -> bool {
        let mut changed = false;
        changed |= self.tx.advance(now);
        changed |= self.ty.advance(now);
        changed |= self.sx.advance(now);
        changed |= self.sy.advance(now);
        changed |= self.rot.advance(now);
        changed
    }

    #[inline]
    #[must_use]
    pub(crate) fn value(&self) -> Transform {
        Transform {
            translate_x: LogicalPx(self.tx.value()),
            translate_y: LogicalPx(self.ty.value()),
            scale_x: self.sx.value(),
            scale_y: self.sy.value(),
            rotation_rad: self.rot.value(),
            pivot_x: self.pivot_x,
            pivot_y: self.pivot_y,
        }
    }

    #[inline]
    #[must_use]
    pub(crate) fn is_active(&self) -> bool {
        self.tx.is_active()
            || self.ty.is_active()
            || self.sx.is_active()
            || self.sy.is_active()
            || self.rot.is_active()
    }
}

/// Paint/Compose-only FLIP layout transition animating position deltas via visual offset without
/// triggering child relayout.
#[derive(Debug, Clone, Copy)]
pub struct RetainedLayoutTransition {
    pub spec: TransitionSpec,
    pub prev_origin: Option<Point>,
    pub offset: Motion<Point>,
}

impl RetainedLayoutTransition {
    pub(crate) fn new(spec: TransitionSpec, initial_origin: Option<Point>) -> Self {
        Self {
            spec,
            prev_origin: initial_origin,
            offset: Motion::new(Point::ZERO),
        }
    }

    #[inline]
    #[must_use]
    pub(crate) fn is_active(&self) -> bool {
        self.offset.is_active()
    }
}

/// Layout-driven size transition supporting `Px`, `Percent`, `Fill`, and `Auto` dimensions.
#[derive(Debug, Clone, Copy)]
pub struct RetainedSizeTransition {
    pub spec: TransitionSpec,
    pub initialized: bool,
    pub motion: Motion<LogicalSize>,
}

impl RetainedSizeTransition {
    pub(crate) fn new_uninitialized(spec: TransitionSpec) -> Self {
        Self {
            spec,
            initialized: false,
            motion: Motion::new(LogicalSize::ZERO),
        }
    }

    pub(crate) fn new_initialized(spec: TransitionSpec, initial: LogicalSize) -> Self {
        Self {
            spec,
            initialized: true,
            motion: Motion::new(initial),
        }
    }

    #[inline]
    #[must_use]
    pub(crate) fn is_active(&self) -> bool {
        self.initialized && self.motion.is_active()
    }
}

/// Optional boxed retained transition state attached only to elements that declare transitions.
#[derive(Debug, Clone, Default)]
pub struct RetainedTransitions {
    pub(crate) opacity: Option<ScalarMotion>,
    pub(crate) transform: Option<RetainedTransformTransition>,
    pub(crate) fill: Option<Motion<Fill>>,
    pub(crate) corner_radius: Option<Motion<CornerRadius>>,
    pub(crate) border: Option<Motion<BorderSides>>,
    pub(crate) shadow: Option<Motion<BoxShadows>>,
    pub(crate) outline: Option<Motion<Outline>>,
    pub(crate) layout_offset: Option<RetainedLayoutTransition>,
    pub(crate) size: Option<RetainedSizeTransition>,
    pub(crate) exit_spec: Option<(PresenceTransition, ExitLayout)>,
    pub(crate) ghost_deadline: Option<Instant>,
}

impl RetainedTransitions {
    #[inline]
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.opacity.as_ref().is_some_and(ScalarMotion::is_active)
            || self
                .transform
                .as_ref()
                .is_some_and(RetainedTransformTransition::is_active)
            || self.fill.as_ref().is_some_and(Motion::is_active)
            || self.corner_radius.as_ref().is_some_and(Motion::is_active)
            || self.border.as_ref().is_some_and(Motion::is_active)
            || self.shadow.as_ref().is_some_and(Motion::is_active)
            || self.outline.as_ref().is_some_and(Motion::is_active)
            || self
                .layout_offset
                .as_ref()
                .is_some_and(RetainedLayoutTransition::is_active)
            || self
                .size
                .as_ref()
                .is_some_and(RetainedSizeTransition::is_active)
    }

    /// Combines a node's `local_transform` with any active FLIP `layout_offset`.
    #[inline]
    #[must_use]
    pub fn apply_layout_offset(&self, base: Transform) -> Transform {
        if let Some(lt) = self.layout_offset.as_ref() {
            let off = *lt.offset.value();
            if off.x.0.abs() > f32::EPSILON || off.y.0.abs() > f32::EPSILON {
                return Transform {
                    translate_x: base.translate_x + off.x,
                    translate_y: base.translate_y + off.y,
                    ..base
                };
            }
        }
        base
    }
}

#[derive(Debug, Clone)]
pub enum RetainedVisual {
    Box {
        fill: Fill,
        corner_radius: CornerRadius,
        border: BorderSides,
        shadows: BoxShadows,
        decorations: Option<Box<BoxDecorations>>,
        clip: bool,
    },
    Text {
        content: SharedStr,
        spans: Option<Box<[TextSpan]>>,
        font_size: LogicalPx,
        line_height_multiplier: f32,
        color: Color,
        font: Font,
        align: TextAlign,
        bounds_mode: TextBoundsMode,
        overflow: TextOverflow,
        max_lines: Option<NonZeroUsize>,
        wrap_to_width: bool,
        underline: bool,
        strikethrough: bool,
        letter_spacing: LogicalPx,
        shadow: TextShadow,
    },
    Image {
        asset: ImageAsset,
        asset_revision: u64,
        fit: ImageFit,
        filter: ImageFilter,
        source_rect: Option<SourceRect>,
        tint: Option<Color>,
        corner_radius: CornerRadius,
    },
    Sprite {
        sheet: SpriteSheet,
        asset_revision: u64,
        mode: SpriteSourceState,
        resolved_frame: usize,
        filter: ImageFilter,
    },
    Canvas {
        cache_key: Option<u64>,
        draw: CanvasDrawHandle,
    },
}

const _: () = {
    assert!(std::mem::size_of::<RetainedVisual>() <= 128);
    assert!(std::mem::size_of::<Option<RetainedVisual>>() <= 128);
};

impl RetainedVisual {
    /// Constructs a retained box visual from a [`BoxStyle`].
    #[inline]
    #[must_use]
    pub fn from_box_style(style: BoxStyle) -> Self {
        Self::Box {
            fill: style.fill,
            corner_radius: style.corner_radius,
            border: style.border,
            shadows: style.shadows,
            decorations: style.decorations,
            clip: style.clip,
        }
    }

    /// Reconstructs an owned [`BoxStyle`] when `self` is [`Self::Box`].
    #[inline]
    #[must_use]
    pub fn to_box_style(&self) -> Option<BoxStyle> {
        match self {
            Self::Box {
                fill,
                corner_radius,
                border,
                shadows,
                decorations,
                clip,
            } => Some(BoxStyle {
                fill: fill.clone(),
                corner_radius: *corner_radius,
                border: border.clone(),
                shadows: shadows.clone(),
                decorations: decorations.clone(),
                clip: *clip,
            }),
            _ => None,
        }
    }

    #[inline]
    #[must_use]
    pub fn has_paint(&self) -> bool {
        match self {
            Self::Box {
                fill,
                border,
                shadows,
                decorations,
                ..
            } => {
                fill.is_visible()
                    || border.is_visible()
                    || shadows.is_visible()
                    || decorations
                        .as_deref()
                        .and_then(|d| d.outline)
                        .is_some_and(|o| o.is_visible())
            }
            _ => true,
        }
    }

    #[inline]
    #[must_use]
    pub fn is_clip(&self) -> bool {
        matches!(self, Self::Box { clip: true, .. })
    }

    #[inline]
    #[must_use]
    pub fn dirty_bounds(&self, world_bounds: Bounds) -> Bounds {
        match self {
            Self::Box {
                shadows,
                decorations,
                ..
            } => {
                let mut expanded = shadows.expand_bounds(world_bounds);
                if let Some(outline) = decorations.as_deref().and_then(|d| d.outline) {
                    expanded = expanded.union(outline.expand_bounds(world_bounds));
                }
                expanded
            }
            Self::Text { shadow, .. } => shadow.expand_bounds(world_bounds),
            _ => world_bounds,
        }
    }

    #[must_use]
    pub fn visual_changed(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Box {
                    fill: f1,
                    corner_radius: cr1,
                    border: b1,
                    shadows: s1,
                    decorations: d1,
                    clip: c1,
                },
                Self::Box {
                    fill: f2,
                    corner_radius: cr2,
                    border: b2,
                    shadows: s2,
                    decorations: d2,
                    clip: c2,
                },
            ) => f1 != f2 || cr1 != cr2 || b1 != b2 || s1 != s2 || d1 != d2 || c1 != c2,
            (
                Self::Text {
                    content: t1,
                    spans: sp1,
                    font_size: fs1,
                    line_height_multiplier: lh1,
                    color: c1,
                    font: fn1,
                    align: a1,
                    bounds_mode: bm1,
                    overflow: ov1,
                    max_lines: ml1,
                    wrap_to_width: w1,
                    underline: u1,
                    strikethrough: st1,
                    letter_spacing: ls1,
                    shadow: sh1,
                },
                Self::Text {
                    content: t2,
                    spans: sp2,
                    font_size: fs2,
                    line_height_multiplier: lh2,
                    color: c2,
                    font: fn2,
                    align: a2,
                    bounds_mode: bm2,
                    overflow: ov2,
                    max_lines: ml2,
                    wrap_to_width: w2,
                    underline: u2,
                    strikethrough: st2,
                    letter_spacing: ls2,
                    shadow: sh2,
                },
            ) => {
                t1 != t2
                    || sp1 != sp2
                    || fs1 != fs2
                    || (lh1 - lh2).abs() > f32::EPSILON
                    || c1 != c2
                    || fn1 != fn2
                    || a1 != a2
                    || bm1 != bm2
                    || ov1 != ov2
                    || ml1 != ml2
                    || w1 != w2
                    || u1 != u2
                    || st1 != st2
                    || (ls1.0 - ls2.0).abs() > f32::EPSILON
                    || (sh1.offset_x.0 - sh2.offset_x.0).abs() > f32::EPSILON
                    || (sh1.offset_y.0 - sh2.offset_y.0).abs() > f32::EPSILON
                    || (sh1.blur_radius.0 - sh2.blur_radius.0).abs() > f32::EPSILON
                    || sh1.color != sh2.color
            }
            (
                Self::Image {
                    asset: a1,
                    asset_revision: r1,
                    fit: f1,
                    filter: fl1,
                    source_rect: sr1,
                    tint: tn1,
                    corner_radius: cr1,
                },
                Self::Image {
                    asset: a2,
                    asset_revision: r2,
                    fit: f2,
                    filter: fl2,
                    source_rect: sr2,
                    tint: tn2,
                    corner_radius: cr2,
                },
            ) => {
                a1 != a2
                    || r1 != r2
                    || f1 != f2
                    || fl1 != fl2
                    || sr1 != sr2
                    || tn1 != tn2
                    || cr1 != cr2
            }
            (
                Self::Sprite {
                    sheet: s1,
                    asset_revision: r1,
                    resolved_frame: rf1,
                    filter: fl1,
                    ..
                },
                Self::Sprite {
                    sheet: s2,
                    asset_revision: r2,
                    resolved_frame: rf2,
                    filter: fl2,
                    ..
                },
            ) => s1 != s2 || r1 != r2 || rf1 != rf2 || fl1 != fl2,
            (Self::Canvas { cache_key: k1, .. }, Self::Canvas { cache_key: k2, .. }) => {
                k1.is_none() || k1 != k2
            }
            _ => true,
        }
    }
}

/// Flattens a surface's retained tree in `arena` into sorted `DrawCommand`s and `HitTestNode`s,
/// returning `true` when any visible input-enabled node declares a custom `.cursor(...)`.
pub fn collect_draw_and_hit<M: Clone + 'static>(
    arena: &NodeArena<M>,
    roots: ChildList,
    commands: &mut Vec<DrawCommand>,
    hit_nodes: &mut Vec<HitTestNode<M>>,
) -> bool {
    commands.clear();
    hit_nodes.clear();
    let mut order = 0_usize;
    let mut has_custom_cursors = false;
    let mut cur = roots.first;
    while let Some(link) = cur {
        let next = arena.next_sibling(link);
        collect_node_recursive(
            arena,
            link,
            1.0,
            commands,
            hit_nodes,
            &mut order,
            &mut has_custom_cursors,
        );
        cur = next;
    }
    commands.sort_by_key(|c| (c.z_index, c.paint_order));
    hit_nodes.sort_by_key(|a| std::cmp::Reverse((a.z_index, a.paint_order)));
    has_custom_cursors
}

fn collect_node_recursive<M: Clone + 'static>(
    arena: &NodeArena<M>,
    link: SlotLink,
    inherited_opacity: f32,
    commands: &mut Vec<DrawCommand>,
    hit_nodes: &mut Vec<HitTestNode<M>>,
    order: &mut usize,
    has_custom_cursors: &mut bool,
) {
    let slot = arena.tree_slot(link);
    if !slot.visible() {
        return;
    }

    let geom = arena.geom(link);
    let node_id = arena.node_id(link);
    let effective_opacity = (geom.opacity * inherited_opacity).clamp(0.0, 1.0);
    let paint_order = *order;
    *order += 1;

    let handlers = arena.handlers(link);
    let has_ptr = handlers.is_some_and(EventHandlers::has_pointer_handlers);
    let is_focusable = slot.focusable();
    if !slot.is_ghost()
        && slot.input_enabled()
        && (has_ptr || geom.cursor.is_some() || is_focusable)
    {
        if geom.cursor.is_some() {
            *has_custom_cursors = true;
        }
        hit_nodes.push(HitTestNode {
            node_id,
            local_rect: geom.bounds,
            affine: geom.affine,
            inverse_affine: geom.affine.inverse(),
            clip_rect: geom.clip_rect,
            z_index: slot.z_index,
            paint_order,
            cursor: geom.cursor,
            focusable: is_focusable,
            handlers: handlers.cloned().unwrap_or_default(),
        });
    }

    let visual = arena.visual(link);
    if let RetainedVisual::Box {
        corner_radius,
        clip,
        ..
    } = visual
    {
        if let Some(style) = visual.to_box_style()
            && style.has_paint()
        {
            commands.push(DrawCommand {
                node_id,
                local_rect: geom.bounds,
                affine: geom.affine,
                world_bounds: style.dirty_bounds(geom.world_bounds),
                clip_rect: geom.clip_rect,
                z_index: slot.z_index,
                paint_order,
                opacity: effective_opacity,
                payload: PaintPayload::Box(style),
            });
        }
        if *clip {
            let mut clip_children = Vec::new();
            let mut ch = slot.first_child;
            while let Some(child) = ch {
                let next = arena.next_sibling(child);
                collect_node_recursive(
                    arena,
                    child,
                    effective_opacity,
                    &mut clip_children,
                    hit_nodes,
                    order,
                    has_custom_cursors,
                );
                ch = next;
            }
            clip_children.sort_by_key(|c| (c.z_index, c.paint_order));
            commands.push(DrawCommand {
                node_id,
                local_rect: geom.bounds,
                affine: geom.affine,
                world_bounds: geom.world_bounds,
                clip_rect: geom.clip_rect,
                z_index: slot.z_index,
                paint_order,
                opacity: effective_opacity,
                payload: PaintPayload::ClipPush {
                    corner_radius: *corner_radius,
                },
            });
            for mut child_cmd in clip_children {
                child_cmd.z_index = slot.z_index;
                child_cmd.paint_order = paint_order;
                commands.push(child_cmd);
            }
            *order += 1;
            commands.push(DrawCommand {
                node_id,
                local_rect: geom.bounds,
                affine: geom.affine,
                world_bounds: geom.world_bounds,
                clip_rect: geom.clip_rect,
                z_index: slot.z_index,
                paint_order,
                opacity: effective_opacity,
                payload: PaintPayload::ClipPop,
            });
        } else {
            let mut ch = slot.first_child;
            while let Some(child) = ch {
                let next = arena.next_sibling(child);
                collect_node_recursive(
                    arena,
                    child,
                    effective_opacity,
                    commands,
                    hit_nodes,
                    order,
                    has_custom_cursors,
                );
                ch = next;
            }
        }
        return;
    }

    let payload = match visual {
        RetainedVisual::Box { .. } => unreachable!(),
        RetainedVisual::Text {
            content,
            spans,
            font_size,
            line_height_multiplier,
            color,
            font,
            align,
            bounds_mode,
            overflow,
            max_lines,
            wrap_to_width,
            underline,
            strikethrough,
            letter_spacing,
            shadow,
        } => PaintPayload::Text {
            content: content.clone(),
            spans: spans.clone(),
            font_size: *font_size,
            line_height_multiplier: *line_height_multiplier,
            color: *color,
            font: font.clone(),
            align: *align,
            bounds_mode: *bounds_mode,
            overflow: *overflow,
            max_lines: *max_lines,
            wrap_to_width: *wrap_to_width,
            underline: *underline,
            strikethrough: *strikethrough,
            letter_spacing: *letter_spacing,
            shadow: *shadow,
        },
        RetainedVisual::Image {
            asset,
            asset_revision,
            fit,
            filter,
            source_rect,
            tint,
            corner_radius,
        } => PaintPayload::Image {
            asset: *asset,
            asset_revision: *asset_revision,
            fit: *fit,
            filter: *filter,
            source_rect: *source_rect,
            tint: *tint,
            corner_radius: *corner_radius,
        },
        RetainedVisual::Sprite {
            sheet,
            asset_revision,
            resolved_frame,
            filter,
            ..
        } => PaintPayload::Image {
            asset: sheet.asset,
            asset_revision: *asset_revision,
            fit: ImageFit::Fill,
            filter: *filter,
            source_rect: Some(SourceRect::from(sheet.frame_source_rect(*resolved_frame))),
            tint: None,
            corner_radius: CornerRadius::ZERO,
        },
        RetainedVisual::Canvas { cache_key, draw } => PaintPayload::Canvas {
            cache_key: *cache_key,
            draw: draw.clone(),
        },
    };

    commands.push(DrawCommand {
        node_id,
        local_rect: geom.bounds,
        affine: geom.affine,
        world_bounds: visual.dirty_bounds(geom.world_bounds),
        clip_rect: geom.clip_rect,
        z_index: slot.z_index,
        paint_order,
        opacity: effective_opacity,
        payload,
    });
    let mut ch = slot.first_child;
    while let Some(child) = ch {
        let next = arena.next_sibling(child);
        collect_node_recursive(
            arena,
            child,
            effective_opacity,
            commands,
            hit_nodes,
            order,
            has_custom_cursors,
        );
        ch = next;
    }
}

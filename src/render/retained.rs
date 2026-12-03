use crate::arena::FrameSharedFn;
use crate::geometry::{Affine2D, Bounds, Edges, Layout, LogicalPx, LogicalSize, Point, Transform};
use crate::image::{ImageFilter, ImageFit, SourceRect};
use crate::input::{
    AccessibleProps, ColdProps, CursorShape, ElementKey, EventHandlers, HitTestNode, LayoutProps,
    NodeId,
};
use crate::render::canvas::Painter;
use crate::render::style::{BorderSides, BoxShadows, BoxStyle, Color, CornerRadius, Fill};
use crate::sprite::{SpriteSheet, SpriteSourceState, SpriteTimeline};
use crate::text::{Font, SharedStr, TextAlign, TextBoundsMode, TextOverflow, TextSpan};

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PaintPayload {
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
        max_lines: Option<usize>,
        wrap_to_width: bool,
        underline: bool,
        strikethrough: bool,
        letter_spacing: LogicalPx,
    },
    Image {
        asset: crate::asset::ImageAsset,
        asset_revision: u64,
        fit: ImageFit,
        filter: ImageFilter,
        source_rect: Option<SourceRect>,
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

#[derive(Clone)]
pub(crate) struct CanvasDrawHandle {
    pub(crate) func: FrameSharedFn<*mut Painter<'static>, ()>,
}

impl PartialEq for CanvasDrawHandle {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl std::fmt::Debug for CanvasDrawHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CanvasDrawHandle")
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DrawCommand {
    pub(crate) node_id: NodeId,
    pub(crate) local_rect: Bounds,
    pub(crate) affine: Affine2D,
    pub(crate) world_bounds: Bounds,
    pub(crate) clip_rect: Option<Bounds>,
    pub(crate) z_index: i32,
    pub(crate) paint_order: usize,
    pub(crate) opacity: f32,
    pub(crate) payload: PaintPayload,
}

/// Quantized constraint key for node-resident intrinsic measurement caching.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct MeasureKey {
    pub(crate) avail_w_bits: u32,
    pub(crate) avail_h_bits: u32,
    pub(crate) scale_120ths: u32,
}

/// Node-resident intrinsic measurement cache keyed by available space and surface scale.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct NodeLayoutCache {
    pub(crate) key: MeasureKey,
    pub(crate) intrinsic: LogicalSize,
    pub(crate) valid: bool,
}

/// Compact bitflags recording what changed on a `RetainedNode` during Pass 1 (Diff) so Pass 2
/// (Layout) and Pass 3 (Compose) can emit exact dirty rects without extra snapshot fields.
pub(crate) const NODE_FLAG_IS_NEW: u8 = 1 << 0;
pub(crate) const NODE_FLAG_LAYOUT_DIRTY: u8 = 1 << 1;
pub(crate) const NODE_FLAG_VISUAL_CHANGED: u8 = 1 << 2;
pub(crate) const NODE_FLAG_VIS_OR_OPACITY_CHANGED: u8 = 1 << 3;
pub(crate) const NODE_FLAG_Z_CHANGED: u8 = 1 << 4;
pub(crate) const NODE_FLAG_PREV_DIRTY_EMITTED: u8 = 1 << 5;
pub(crate) const NODE_FLAG_IS_MEMO_HIT: u8 = 1 << 6;
pub(crate) const NODE_FLAG_GHOST: u8 = 1 << 7;

/// Retained node tree built by the reconciler for one surface.
pub(crate) struct RetainedNode<M> {
    pub(crate) node_id: NodeId,
    pub(crate) key: Option<ElementKey>,
    pub(crate) kind_tag: u8,
    pub(crate) diff_flags: u8,
    pub(crate) layout_props: LayoutProps,
    pub(crate) container_layout: Layout,
    pub(crate) container_padding: Edges,
    pub(crate) focus_trap: bool,
    pub(crate) layout_cache: NodeLayoutCache,
    pub(crate) bounds: Bounds,
    pub(crate) world_bounds: Bounds,
    pub(crate) local_transform: Transform,
    pub(crate) local_affine: Affine2D,
    pub(crate) affine: Affine2D,
    pub(crate) clip_rect: Option<Bounds>,
    pub(crate) z_index: i32,
    pub(crate) visible: bool,
    pub(crate) input_enabled: bool,
    pub(crate) opacity: f32,
    pub(crate) cursor: Option<CursorShape>,
    pub(crate) cold: Option<Box<ColdProps<M>>>,
    pub(crate) visual: RetainedVisual,
    pub(crate) sprite_timeline: Option<SpriteTimeline>,
    pub(crate) transitions: Option<Box<RetainedTransitions>>,
    pub(crate) on_animation_end: Option<M>,
    pub(crate) children: Vec<RetainedNode<M>>,
}

impl<M> RetainedNode<M> {
    #[inline]
    pub(crate) fn is_ghost(&self) -> bool {
        (self.diff_flags & NODE_FLAG_GHOST) != 0
    }

    #[inline]
    pub(crate) fn is_out_of_flow_ghost(&self) -> bool {
        self.is_ghost()
            && self.transitions.as_deref().is_some_and(|t| {
                matches!(
                    t.exit_spec,
                    Some((_, crate::animation::ExitLayout::OutOfFlow))
                )
            })
    }

    /// Strips all cold handlers/callbacks and disables input recursively when converting a
    /// departing node into an exiting ghost so zero user closures can leak.
    pub(crate) fn strip_cold_for_ghost(&mut self) {
        self.input_enabled = false;
        self.cold = None;
        self.on_animation_end = None;
        for ch in &mut self.children {
            ch.strip_cold_for_ghost();
        }
    }

    #[inline]
    pub(crate) fn handlers(&self) -> Option<&EventHandlers<M>> {
        self.cold.as_deref().map(|c| &c.handlers)
    }

    #[inline]
    #[cfg_attr(not(feature = "accessibility"), allow(dead_code))]
    pub(crate) fn a11y(&self) -> Option<&AccessibleProps> {
        self.cold.as_deref().map(|c| &c.a11y)
    }
}

/// Retained component-wise transform transition driven by [`ScalarMotion`](crate::animation::ScalarMotion).
#[derive(Debug, Clone, Copy)]
pub(crate) struct RetainedTransformTransition {
    tx: crate::animation::ScalarMotion,
    ty: crate::animation::ScalarMotion,
    sx: crate::animation::ScalarMotion,
    sy: crate::animation::ScalarMotion,
    rot: crate::animation::ScalarMotion,
    pivot_x: f32,
    pivot_y: f32,
}

impl RetainedTransformTransition {
    pub(crate) fn new(initial: Transform) -> Self {
        Self {
            tx: crate::animation::ScalarMotion::new(initial.translate_x.0),
            ty: crate::animation::ScalarMotion::new(initial.translate_y.0),
            sx: crate::animation::ScalarMotion::new(initial.scale_x),
            sy: crate::animation::ScalarMotion::new(initial.scale_y),
            rot: crate::animation::ScalarMotion::new(initial.rotation_rad),
            pivot_x: initial.pivot_x,
            pivot_y: initial.pivot_y,
        }
    }

    pub(crate) fn retarget(
        &mut self,
        target: Transform,
        spec: crate::animation::TransitionSpec,
        now: std::time::Instant,
    ) {
        self.tx.retarget(target.translate_x.0, spec, now);
        self.ty.retarget(target.translate_y.0, spec, now);
        self.sx.retarget(target.scale_x, spec, now);
        self.sy.retarget(target.scale_y, spec, now);
        self.rot.retarget(target.rotation_rad, spec, now);
        self.pivot_x = target.pivot_x;
        self.pivot_y = target.pivot_y;
    }

    pub(crate) fn advance(&mut self, now: std::time::Instant) -> bool {
        let mut changed = false;
        changed |= self.tx.advance(now);
        changed |= self.ty.advance(now);
        changed |= self.sx.advance(now);
        changed |= self.sy.advance(now);
        changed |= self.rot.advance(now);
        changed
    }

    #[inline]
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
pub(crate) struct RetainedLayoutTransition {
    pub(crate) spec: crate::animation::TransitionSpec,
    pub(crate) prev_origin: Option<Point>,
    pub(crate) offset: crate::animation::Motion<Point>,
}

impl RetainedLayoutTransition {
    pub(crate) fn new(
        spec: crate::animation::TransitionSpec,
        initial_origin: Option<Point>,
    ) -> Self {
        Self {
            spec,
            prev_origin: initial_origin,
            offset: crate::animation::Motion::new(Point::ZERO),
        }
    }

    #[inline]
    pub(crate) fn is_active(&self) -> bool {
        self.offset.is_active()
    }
}

/// Layout-driven size transition supporting `Px`, `Percent`, `Fill`, and `Auto` dimensions.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RetainedSizeTransition {
    pub(crate) spec: crate::animation::TransitionSpec,
    pub(crate) initialized: bool,
    pub(crate) motion: crate::animation::Motion<LogicalSize>,
}

impl RetainedSizeTransition {
    pub(crate) fn new_uninitialized(spec: crate::animation::TransitionSpec) -> Self {
        Self {
            spec,
            initialized: false,
            motion: crate::animation::Motion::new(LogicalSize::ZERO),
        }
    }

    pub(crate) fn new_initialized(
        spec: crate::animation::TransitionSpec,
        initial: LogicalSize,
    ) -> Self {
        Self {
            spec,
            initialized: true,
            motion: crate::animation::Motion::new(initial),
        }
    }

    #[inline]
    pub(crate) fn is_active(&self) -> bool {
        self.initialized && self.motion.is_active()
    }
}

/// Optional boxed retained transition state attached only to elements that declare transitions.
#[derive(Debug, Clone, Default)]
pub(crate) struct RetainedTransitions {
    pub(crate) opacity: Option<crate::animation::ScalarMotion>,
    pub(crate) transform: Option<RetainedTransformTransition>,
    pub(crate) fill: Option<crate::animation::Motion<Fill>>,
    pub(crate) corner_radius: Option<crate::animation::Motion<CornerRadius>>,
    pub(crate) border: Option<crate::animation::Motion<BorderSides>>,
    pub(crate) shadow: Option<crate::animation::Motion<BoxShadows>>,
    pub(crate) layout_offset: Option<RetainedLayoutTransition>,
    pub(crate) size: Option<RetainedSizeTransition>,
    pub(crate) exit_spec: Option<(
        crate::animation::PresenceTransition,
        crate::animation::ExitLayout,
    )>,
    pub(crate) ghost_deadline: Option<std::time::Instant>,
}

impl RetainedTransitions {
    #[inline]
    pub(crate) fn is_active(&self) -> bool {
        self.opacity.as_ref().is_some_and(|o| o.is_active())
            || self.transform.as_ref().is_some_and(|t| t.is_active())
            || self.fill.as_ref().is_some_and(|f| f.is_active())
            || self.corner_radius.as_ref().is_some_and(|r| r.is_active())
            || self.border.as_ref().is_some_and(|b| b.is_active())
            || self.shadow.as_ref().is_some_and(|s| s.is_active())
            || self.layout_offset.as_ref().is_some_and(|l| l.is_active())
            || self.size.as_ref().is_some_and(|s| s.is_active())
    }

    /// Combines a node's `local_transform` with any active FLIP `layout_offset`.
    #[inline]
    pub(crate) fn apply_layout_offset(&self, base: Transform) -> Transform {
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

#[derive(Clone)]
pub(crate) enum RetainedVisual {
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
        max_lines: Option<usize>,
        wrap_to_width: bool,
        underline: bool,
        strikethrough: bool,
        letter_spacing: LogicalPx,
    },
    Image {
        asset: crate::asset::ImageAsset,
        asset_revision: u64,
        fit: ImageFit,
        filter: ImageFilter,
        source_rect: Option<SourceRect>,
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

impl RetainedVisual {
    #[inline]
    pub(crate) fn has_paint(&self) -> bool {
        match self {
            Self::Box(style) => style.has_paint(),
            _ => true,
        }
    }

    #[inline]
    pub(crate) fn is_clip(&self) -> bool {
        matches!(self, Self::Box(style) if style.clip)
    }

    #[inline]
    pub(crate) fn dirty_bounds(&self, world_bounds: Bounds) -> Bounds {
        match self {
            Self::Box(style) => style.dirty_bounds(world_bounds),
            _ => world_bounds,
        }
    }

    pub(crate) fn visual_changed(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Box(b1), Self::Box(b2)) => b1 != b2,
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
            }
            (
                Self::Image {
                    asset: a1,
                    asset_revision: r1,
                    fit: f1,
                    filter: fl1,
                    source_rect: sr1,
                },
                Self::Image {
                    asset: a2,
                    asset_revision: r2,
                    fit: f2,
                    filter: fl2,
                    source_rect: sr2,
                },
            ) => a1 != a2 || r1 != r2 || f1 != f2 || fl1 != fl2 || sr1 != sr2,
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

/// Flattens a retained tree into sorted `DrawCommand`s and `HitTestNode`s, returning `true` when
/// any visible input-enabled node declares a custom `.cursor(...)`.
pub(crate) fn collect_draw_and_hit<M: Clone + 'static>(
    roots: &[RetainedNode<M>],
    commands: &mut Vec<DrawCommand>,
    hit_nodes: &mut Vec<HitTestNode<M>>,
) -> bool {
    commands.clear();
    hit_nodes.clear();
    let mut order = 0_usize;
    let mut has_custom_cursors = false;
    for node in roots {
        collect_node_recursive(
            node,
            1.0,
            commands,
            hit_nodes,
            &mut order,
            &mut has_custom_cursors,
        );
    }
    commands.sort_by_key(|c| (c.z_index, c.paint_order));
    // Sort hit nodes descending by `(z_index, paint_order)` so hit-testing returns on the first hit.
    hit_nodes.sort_by_key(|a| std::cmp::Reverse((a.z_index, a.paint_order)));
    has_custom_cursors
}

fn collect_node_recursive<M: Clone + 'static>(
    node: &RetainedNode<M>,
    inherited_opacity: f32,
    commands: &mut Vec<DrawCommand>,
    hit_nodes: &mut Vec<HitTestNode<M>>,
    order: &mut usize,
    has_custom_cursors: &mut bool,
) {
    if !node.visible {
        return;
    }

    let effective_opacity = (node.opacity * inherited_opacity).clamp(0.0, 1.0);
    let paint_order = *order;
    *order += 1;

    let has_ptr = node
        .handlers()
        .is_some_and(EventHandlers::has_pointer_handlers);
    let is_focusable = node.cold.as_deref().is_some_and(|c| c.focusable);
    if !node.is_ghost() && node.input_enabled && (has_ptr || node.cursor.is_some() || is_focusable)
    {
        if node.cursor.is_some() {
            *has_custom_cursors = true;
        }
        hit_nodes.push(HitTestNode {
            node_id: node.node_id,
            local_rect: node.bounds,
            affine: node.affine,
            inverse_affine: node.affine.inverse(),
            clip_rect: node.clip_rect,
            z_index: node.z_index,
            paint_order,
            cursor: node.cursor,
            focusable: is_focusable,
            handlers: node.handlers().cloned().unwrap_or_default(),
        });
    }

    if let RetainedVisual::Box(style) = &node.visual {
        if style.has_paint() {
            commands.push(DrawCommand {
                node_id: node.node_id,
                local_rect: node.bounds,
                affine: node.affine,
                world_bounds: style.dirty_bounds(node.world_bounds),
                clip_rect: node.clip_rect,
                z_index: node.z_index,
                paint_order,
                opacity: effective_opacity,
                payload: PaintPayload::Box(style.clone()),
            });
        }
        if style.clip {
            // Clip establishes a stacking context: sort descendants internally, then stamp the
            // entire `[ClipPush, ...children..., ClipPop]` block with the box's `(z_index, paint_order)`
            // so outer stable sorting keeps all clipped children strictly inside `ClipPush..ClipPop`.
            let mut clip_children = Vec::new();
            for child in &node.children {
                collect_node_recursive(
                    child,
                    effective_opacity,
                    &mut clip_children,
                    hit_nodes,
                    order,
                    has_custom_cursors,
                );
            }
            clip_children.sort_by_key(|c| (c.z_index, c.paint_order));
            commands.push(DrawCommand {
                node_id: node.node_id,
                local_rect: node.bounds,
                affine: node.affine,
                world_bounds: node.world_bounds,
                clip_rect: node.clip_rect,
                z_index: node.z_index,
                paint_order,
                opacity: effective_opacity,
                payload: PaintPayload::ClipPush {
                    corner_radius: style.corner_radius,
                },
            });
            for mut child_cmd in clip_children {
                child_cmd.z_index = node.z_index;
                child_cmd.paint_order = paint_order;
                commands.push(child_cmd);
            }
            *order += 1;
            commands.push(DrawCommand {
                node_id: node.node_id,
                local_rect: node.bounds,
                affine: node.affine,
                world_bounds: node.world_bounds,
                clip_rect: node.clip_rect,
                z_index: node.z_index,
                paint_order,
                opacity: effective_opacity,
                payload: PaintPayload::ClipPop,
            });
        } else {
            for child in &node.children {
                collect_node_recursive(
                    child,
                    effective_opacity,
                    commands,
                    hit_nodes,
                    order,
                    has_custom_cursors,
                );
            }
        }
        return;
    }

    let payload = match &node.visual {
        RetainedVisual::Box(_) => unreachable!(),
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
        },
        RetainedVisual::Image {
            asset,
            asset_revision,
            fit,
            filter,
            source_rect,
        } => PaintPayload::Image {
            asset: *asset,
            asset_revision: *asset_revision,
            fit: *fit,
            filter: *filter,
            source_rect: *source_rect,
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
        },
        RetainedVisual::Canvas { cache_key, draw } => PaintPayload::Canvas {
            cache_key: *cache_key,
            draw: draw.clone(),
        },
    };

    commands.push(DrawCommand {
        node_id: node.node_id,
        local_rect: node.bounds,
        affine: node.affine,
        world_bounds: node.world_bounds,
        clip_rect: node.clip_rect,
        z_index: node.z_index,
        paint_order,
        opacity: effective_opacity,
        payload,
    });
    for child in &node.children {
        collect_node_recursive(
            child,
            effective_opacity,
            commands,
            hit_nodes,
            order,
            has_custom_cursors,
        );
    }
}

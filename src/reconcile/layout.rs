mod flex;
mod grid;
mod stack;

use crate::asset::AssetCache;
use crate::geometry::{
    Axis, Bounds, Edges, Layout, Length, LogicalPx, LogicalSize, Position, ScaleFactor, Size,
};
use crate::input::HitTestNode;
use crate::render::retained::{MeasureKey, NODE_FLAG_IS_MEMO_HIT, NODE_FLAG_VISUAL_CHANGED};
use crate::render::{Element, RenderBackend, RetainedNode, RetainedVisual};

use self::flex::{FlexParams, layout_flex, measure_flex};
use self::grid::{layout_grid, measure_grid};
use self::stack::{layout_stack, measure_stack};

/// Pooled scratch buffers reused across frames and nested layout containers (stack-style
/// `base..len` / `truncate(base)` slices) so flex, wrap, and grid layout perform zero heap
/// allocations after initial warm-up.
#[derive(Default)]
pub(crate) struct LayoutScratch {
    pub(super) flex_weights: Vec<f32>,
    pub(super) main_overrides: Vec<Option<LogicalPx>>,
    pub(super) measured: Vec<LogicalSize>,
    pub(super) wrap_items: Vec<usize>,
    pub(super) wrap_runs: Vec<(usize, usize, LogicalPx, LogicalPx)>,
    pub(super) grid_col_sizes: Vec<LogicalPx>,
    pub(super) grid_row_sizes: Vec<LogicalPx>,
    pub(super) grid_cells: Vec<(usize, usize, usize, usize, usize)>,
    pub(super) grid_occ: Vec<bool>,
}

pub(crate) struct LayoutCtx<'a, R: RenderBackend> {
    pub(crate) scale: ScaleFactor,
    pub(crate) surface_size: LogicalSize,
    pub(crate) now: std::time::Instant,
    pub(crate) renderer: &'a mut R,
    pub(crate) assets: &'a AssetCache,
    pub(crate) frame_seq: u64,
    pub(crate) scratch: &'a mut LayoutScratch,
}

#[inline]
pub(crate) fn element_kind_tag<M: 'static>(el: &Element<M>) -> u8 {
    el.kind_tag()
}

#[inline]
pub(crate) fn clamp_dimension(
    val: LogicalPx,
    min: Option<LogicalPx>,
    max: Option<LogicalPx>,
) -> LogicalPx {
    let mut out = val.max(LogicalPx::ZERO);
    if let Some(lo) = min {
        out = out.max(lo.max(LogicalPx::ZERO));
    }
    if let Some(hi) = max {
        out = out.min(hi.max(LogicalPx::ZERO));
    }
    out
}

#[inline]
pub(crate) fn resolve_length(len: Length, available: LogicalPx, intrinsic: LogicalPx) -> LogicalPx {
    match len {
        Length::Px(px) => px.max(LogicalPx::ZERO),
        Length::Percent(pct) => pct.of(available).max(LogicalPx::ZERO),
        Length::Fill => available.max(LogicalPx::ZERO),
        Length::Auto => intrinsic.max(LogicalPx::ZERO),
    }
}

#[inline]
pub(crate) fn resolve_clamped_length(
    len: Length,
    available: LogicalPx,
    intrinsic: LogicalPx,
    min: Option<LogicalPx>,
    max: Option<LogicalPx>,
) -> LogicalPx {
    clamp_dimension(resolve_length(len, available, intrinsic), min, max)
}

#[inline]
pub(super) fn resolve_intrinsic_child(len: Length, intrinsic: LogicalPx) -> LogicalPx {
    // Extrinsic constraints (`Fill`/`Percent`) depend on the parent container's final size and
    // must not expand an `Auto` container to its grandparent's bounds during intrinsic sizing.
    match len {
        Length::Px(px) => px.max(LogicalPx::ZERO),
        Length::Auto => intrinsic.max(LogicalPx::ZERO),
        Length::Percent(_) | Length::Fill => LogicalPx::ZERO,
    }
}

#[inline]
pub(super) fn apply_margin_outer(w: LogicalPx, h: LogicalPx, m: Edges) -> (LogicalPx, LogicalPx) {
    (w + m.left + m.right, h + m.top + m.bottom)
}

#[inline]
fn make_measure_key(avail: LogicalSize, scale: ScaleFactor) -> MeasureKey {
    MeasureKey {
        avail_w_bits: avail.width.0.to_bits(),
        avail_h_bits: avail.height.0.to_bits(),
        scale_120ths: (scale.as_f32() * 120.0).round() as u32,
    }
}

pub(crate) fn resolve_surface_size(size: Size, output: LogicalSize, margin: Edges) -> LogicalSize {
    let avail_w = (output.width - margin.left - margin.right).max(LogicalPx(1.0));
    let avail_h = (output.height - margin.top - margin.bottom).max(LogicalPx(1.0));
    let w = match size.width {
        Length::Px(px) => px.max(LogicalPx(1.0)),
        Length::Percent(pct) => pct.of(output.width).max(LogicalPx(1.0)),
        Length::Fill | Length::Auto => avail_w,
    };
    let h = match size.height {
        Length::Px(px) => px.max(LogicalPx(1.0)),
        Length::Percent(pct) => pct.of(output.height).max(LogicalPx(1.0)),
        Length::Fill | Length::Auto => avail_h,
    };
    LogicalSize::new(w, h)
}

/// Resolves a surface's declared logical size from its already-diffed retained roots, reusing
/// node-resident `NodeLayoutCache` entries so Pass 2 (Layout) never re-measures unchanged trees.
pub(crate) fn resolve_surface_size_from_roots<M: 'static, R: RenderBackend>(
    size: Size,
    roots: &mut [RetainedNode<M>],
    output: LogicalSize,
    margin: Edges,
    ctx: &mut LayoutCtx<'_, R>,
) -> LogicalSize {
    let base = resolve_surface_size(size, output, margin);
    if !matches!(size.width, Length::Auto) && !matches!(size.height, Length::Auto) {
        return base;
    }
    let avail_w = (output.width - margin.left - margin.right).max(LogicalPx(1.0));
    let avail_h = (output.height - margin.top - margin.bottom).max(LogicalPx(1.0));
    let avail = LogicalSize::new(avail_w, avail_h);
    let mut max_w = LogicalPx::ZERO;
    let mut max_h = LogicalPx::ZERO;
    for ch in roots {
        let lp = ch.layout_props;
        let s = measure_node_intrinsic(ch, avail, ctx);
        let cw = match lp.size.width {
            Length::Px(px) => px.max(LogicalPx::ZERO),
            Length::Auto | Length::Fill => s.width.max(LogicalPx::ZERO),
            Length::Percent(p) => p.of(avail_w).max(LogicalPx::ZERO),
        };
        let ch_h = match lp.size.height {
            Length::Px(px) => px.max(LogicalPx::ZERO),
            Length::Auto | Length::Fill => s.height.max(LogicalPx::ZERO),
            Length::Percent(p) => p.of(avail_h).max(LogicalPx::ZERO),
        };
        let (ow, oh) = apply_margin_outer(cw, ch_h, lp.margin);
        max_w = max_w.max(ow);
        max_h = max_h.max(oh);
    }
    LogicalSize::new(
        if matches!(size.width, Length::Auto) {
            max_w.min(avail_w).max(LogicalPx(1.0))
        } else {
            base.width
        },
        if matches!(size.height, Length::Auto) {
            max_h.min(avail_h).max(LogicalPx(1.0))
        } else {
            base.height
        },
    )
}

/// Returns `true` when `node` or any descendant currently has an active layout-affecting
/// `transition_size`, so ancestor `Auto` containers bypass `NodeLayoutCache` while animating.
pub(super) fn node_has_active_size_transition<M>(node: &RetainedNode<M>) -> bool {
    node.transitions
        .as_deref()
        .and_then(|t| t.size.as_ref())
        .is_some_and(|s| s.is_active())
}

/// Measures a child's border-box contribution for an `Auto` parent, honoring active
/// `transition_size` animations so parent containers and siblings reflow smoothly around it.
/// Returns `(border_box_size, is_volatile)`.
pub(super) fn measure_child_for_parent<M: 'static, R: RenderBackend>(
    ch: &mut RetainedNode<M>,
    avail: LogicalSize,
    ctx: &mut LayoutCtx<'_, R>,
) -> (LogicalSize, bool) {
    let has_size_tr = ch
        .transitions
        .as_deref()
        .and_then(|t| t.size.as_ref())
        .is_some();
    if cfg!(feature = "animation") && has_size_tr {
        let sz = resolve_node_size(ch, avail, None, ctx);
        let active = node_has_active_size_transition(ch);
        return (sz, active);
    }
    let lp = ch.layout_props;
    let (s, volatile) = measure_node_intrinsic_ex(ch, avail, ctx);
    let cw = resolve_intrinsic_child(lp.size.width, s.width);
    let ch_h = resolve_intrinsic_child(lp.size.height, s.height);
    (LogicalSize::new(cw, ch_h), volatile)
}

/// Measures a retained node's intrinsic size under `avail`, hitting its node-resident
/// `NodeLayoutCache` in O(1) whenever neither its subtree nor the constraint key changed.
pub(crate) fn measure_node_intrinsic<M: 'static, R: RenderBackend>(
    node: &mut RetainedNode<M>,
    avail: LogicalSize,
    ctx: &mut LayoutCtx<'_, R>,
) -> LogicalSize {
    measure_node_intrinsic_ex(node, avail, ctx).0
}

fn measure_node_intrinsic_ex<M: 'static, R: RenderBackend>(
    node: &mut RetainedNode<M>,
    avail: LogicalSize,
    ctx: &mut LayoutCtx<'_, R>,
) -> (LogicalSize, bool) {
    if (node.diff_flags & NODE_FLAG_IS_MEMO_HIT) != 0 {
        return (
            LogicalSize::new(node.bounds.width, node.bounds.height),
            false,
        );
    }

    let key = make_measure_key(avail, ctx.scale);
    if node.layout_cache.valid && node.layout_cache.key == key {
        return (node.layout_cache.intrinsic, false);
    }

    let mut volatile = false;
    let sz = match &node.visual {
        RetainedVisual::Text {
            content,
            spans,
            font_size,
            line_height_multiplier,
            font,
            align,
            bounds_mode,
            overflow,
            max_lines,
            underline,
            strikethrough,
            letter_spacing,
            ..
        } => {
            let max_w = match node.layout_props.size.width {
                Length::Px(w) => Some(w),
                Length::Percent(p) => Some(p.of(avail.width)),
                Length::Fill => Some(avail.width),
                Length::Auto => None,
            };
            ctx.renderer.measure_text(
                content,
                crate::text::TextMeasureStyle {
                    font_size: *font_size,
                    line_height_multiplier: *line_height_multiplier,
                    max_width: max_w,
                    font,
                    align: *align,
                    bounds_mode: *bounds_mode,
                    overflow: *overflow,
                    max_lines: *max_lines,
                    spans: spans.as_deref(),
                    underline: *underline,
                    strikethrough: *strikethrough,
                    letter_spacing: *letter_spacing,
                },
                ctx.scale,
                ctx.frame_seq,
            )
        }
        RetainedVisual::Image {
            asset, source_rect, ..
        } => {
            if let Some(sr) = source_rect {
                LogicalSize::new(LogicalPx(sr.width as f32), LogicalPx(sr.height as f32))
            } else if let Some((w, h)) = ctx.assets.dimensions_of(asset.id) {
                LogicalSize::new(LogicalPx(w as f32), LogicalPx(h as f32))
            } else {
                LogicalSize::new(
                    LogicalPx(asset.width as f32),
                    LogicalPx(asset.height as f32),
                )
            }
        }
        RetainedVisual::Sprite {
            sheet,
            resolved_frame,
            ..
        } => {
            let (_, _, fw, fh) = sheet.frame_source_rect(*resolved_frame);
            LogicalSize::new(LogicalPx(fw as f32), LogicalPx(fh as f32))
        }
        RetainedVisual::Canvas { .. } => LogicalSize::ZERO,
        RetainedVisual::Box(_) => {
            let pad_w = node.container_padding.left + node.container_padding.right;
            let pad_h = node.container_padding.top + node.container_padding.bottom;
            if node.children.is_empty() {
                LogicalSize::new(pad_w, pad_h)
            } else {
                let (s, v) = match &node.container_layout {
                    Layout::Stack => measure_stack(&mut node.children, pad_w, pad_h, avail, ctx),
                    Layout::Flex {
                        axis,
                        gap,
                        run_gap,
                        align,
                        justify,
                        align_content,
                        wrap,
                    } => {
                        let params = FlexParams {
                            axis: *axis,
                            gap: *gap,
                            run_gap: *run_gap,
                            align: *align,
                            justify: *justify,
                            align_content: *align_content,
                            wrap: *wrap,
                        };
                        measure_flex(&mut node.children, params, pad_w, pad_h, avail, ctx)
                    }
                    Layout::Grid(grid) => {
                        measure_grid(&mut node.children, grid, pad_w, pad_h, avail, ctx)
                    }
                };
                volatile = v;
                s
            }
        }
    };

    if !volatile {
        node.layout_cache.key = key;
        node.layout_cache.intrinsic = sz;
        node.layout_cache.valid = true;
    } else {
        node.layout_cache.valid = false;
    }
    (sz, volatile)
}

/// Resolves a node's border-box size `(width, height)` inside `avail`, applying `margin`,
/// `min/max`, `main_override`, and `aspect_ratio`.
pub(super) fn resolve_node_size<M: 'static, R: RenderBackend>(
    node: &mut RetainedNode<M>,
    avail: LogicalSize,
    main_override: Option<(Axis, LogicalPx)>,
    ctx: &mut LayoutCtx<'_, R>,
) -> LogicalSize {
    if (node.diff_flags & NODE_FLAG_IS_MEMO_HIT) != 0 {
        return LogicalSize::new(node.bounds.width, node.bounds.height);
    }

    let lp = node.layout_props;
    if main_override.is_some()
        && let RetainedVisual::Text {
            ref mut wrap_to_width,
            ..
        } = node.visual
        && !*wrap_to_width
    {
        *wrap_to_width = true;
        node.diff_flags |= NODE_FLAG_VISUAL_CHANGED;
    }

    let avail_w = (avail.width - lp.margin.left - lp.margin.right).max(LogicalPx::ZERO);
    let avail_h = (avail.height - lp.margin.top - lp.margin.bottom).max(LogicalPx::ZERO);

    let definite_w = if let Some((Axis::Horizontal, ow)) = main_override {
        Some(clamp_dimension(ow, lp.min_width, lp.max_width))
    } else if !matches!(lp.size.width, Length::Auto) {
        Some(resolve_clamped_length(
            lp.size.width,
            avail_w,
            LogicalPx::ZERO,
            lp.min_width,
            lp.max_width,
        ))
    } else {
        None
    };
    let definite_h = if let Some((Axis::Vertical, oh)) = main_override {
        Some(clamp_dimension(oh, lp.min_height, lp.max_height))
    } else if !matches!(lp.size.height, Length::Auto) {
        Some(resolve_clamped_length(
            lp.size.height,
            avail_h,
            LogicalPx::ZERO,
            lp.min_height,
            lp.max_height,
        ))
    } else {
        None
    };

    let measure_avail =
        LogicalSize::new(definite_w.unwrap_or(avail_w), definite_h.unwrap_or(avail_h));

    let intrinsic = if definite_w.is_none() || definite_h.is_none() {
        measure_node_intrinsic(node, measure_avail, ctx)
    } else {
        LogicalSize::ZERO
    };

    let mut w = definite_w.unwrap_or_else(|| {
        resolve_clamped_length(
            lp.size.width,
            avail_w,
            intrinsic.width,
            lp.min_width,
            lp.max_width,
        )
    });
    let mut h = definite_h.unwrap_or_else(|| {
        resolve_clamped_length(
            lp.size.height,
            avail_h,
            intrinsic.height,
            lp.min_height,
            lp.max_height,
        )
    });

    if let Some(ratio) = lp.aspect_ratio
        && ratio.is_finite()
        && ratio > 0.0
    {
        let w_auto = matches!(lp.size.width, Length::Auto)
            && !matches!(main_override, Some((Axis::Horizontal, _)));
        let h_auto = matches!(lp.size.height, Length::Auto)
            && !matches!(main_override, Some((Axis::Vertical, _)));
        match (w_auto, h_auto) {
            (false, true) => {
                h = clamp_dimension(LogicalPx(w.0 / ratio), lp.min_height, lp.max_height);
            }
            (true, false) => {
                w = clamp_dimension(LogicalPx(h.0 * ratio), lp.min_width, lp.max_width);
            }
            (true, true) => {
                if w.0 > 0.0 {
                    h = clamp_dimension(LogicalPx(w.0 / ratio), lp.min_height, lp.max_height);
                } else if h.0 > 0.0 {
                    w = clamp_dimension(LogicalPx(h.0 * ratio), lp.min_width, lp.max_width);
                }
            }
            (false, false) => {}
        }
    }

    let target_sz = LogicalSize::new(w, h);
    if cfg!(feature = "animation")
        && let Some(st) = node
            .transitions
            .as_deref_mut()
            .and_then(|t| t.size.as_mut())
    {
        if !st.initialized {
            st.motion.snap_to(target_sz);
            st.initialized = true;
            return target_sz;
        }
        if *st.motion.target() != target_sz {
            st.motion.retarget(target_sz, st.spec, ctx.now);
        }
        return *st.motion.value();
    }

    target_sz
}

fn shift_subtree_bounds<M>(node: &mut RetainedNode<M>, dx: LogicalPx, dy: LogicalPx) {
    node.bounds.x = node.bounds.x + dx;
    node.bounds.y = node.bounds.y + dy;
    for ch in &mut node.children {
        shift_subtree_bounds(ch, dx, dy);
    }
}

pub(super) fn place_resolved_bounds<M>(
    node: &mut RetainedNode<M>,
    raw_x: LogicalPx,
    raw_y: LogicalPx,
    w: LogicalPx,
    h: LogicalPx,
) {
    if (node.diff_flags & NODE_FLAG_IS_MEMO_HIT) != 0 {
        let dx = raw_x - node.bounds.x;
        let dy = raw_y - node.bounds.y;
        if dx.0.abs() > f32::EPSILON || dy.0.abs() > f32::EPSILON {
            shift_subtree_bounds(node, dx, dy);
        }
        return;
    }
    let anchor_offset = node.layout_props.anchor.top_left_offset(w, h);
    node.bounds = Bounds::new(raw_x - anchor_offset.x, raw_y - anchor_offset.y, w, h);
}

pub(super) fn place_non_flow_child<M: 'static, R: RenderBackend>(
    node: &mut RetainedNode<M>,
    parent_rect: Bounds,
    ctx: &mut LayoutCtx<'_, R>,
) {
    if (node.diff_flags & NODE_FLAG_IS_MEMO_HIT) != 0 {
        return;
    }
    let lp = node.layout_props;
    let sz = resolve_node_size(
        node,
        LogicalSize::new(parent_rect.width, parent_rect.height),
        None,
        ctx,
    );
    let (raw_x, raw_y) = match lp.position {
        Position::Auto => (
            parent_rect.x + lp.margin.left,
            parent_rect.y + lp.margin.top,
        ),
        Position::Absolute { x, y } => (
            parent_rect.x + x + lp.margin.left,
            parent_rect.y + y + lp.margin.top,
        ),
        Position::RelativeToSurface {
            x,
            y,
            offset_x,
            offset_y,
        } => (
            x.of(ctx.surface_size.width) + offset_x + lp.margin.left,
            y.of(ctx.surface_size.height) + offset_y + lp.margin.top,
        ),
        Position::RelativeToParent {
            x,
            y,
            offset_x,
            offset_y,
        } => (
            parent_rect.x + x.of(parent_rect.width) + offset_x + lp.margin.left,
            parent_rect.y + y.of(parent_rect.height) + offset_y + lp.margin.top,
        ),
    };
    place_resolved_bounds(node, raw_x, raw_y, sz.width, sz.height);
    layout_node_children(node, ctx);
}

pub(super) fn layout_node_children<M: 'static, R: RenderBackend>(
    node: &mut RetainedNode<M>,
    ctx: &mut LayoutCtx<'_, R>,
) {
    if (node.diff_flags & NODE_FLAG_IS_MEMO_HIT) != 0 || node.children.is_empty() {
        return;
    }
    let pad = node.container_padding;
    let inner_rect = Bounds::new(
        node.bounds.x + pad.left,
        node.bounds.y + pad.top,
        (node.bounds.width - pad.left - pad.right).max(LogicalPx::ZERO),
        (node.bounds.height - pad.top - pad.bottom).max(LogicalPx::ZERO),
    );
    match &node.container_layout {
        Layout::Stack => layout_stack(&mut node.children, inner_rect, ctx),
        Layout::Flex {
            axis,
            gap,
            run_gap,
            align,
            justify,
            align_content,
            wrap,
        } => {
            let params = FlexParams {
                axis: *axis,
                gap: *gap,
                run_gap: *run_gap,
                align: *align,
                justify: *justify,
                align_content: *align_content,
                wrap: *wrap,
            };
            layout_flex(&mut node.children, inner_rect, params, ctx);
        }
        Layout::Grid(grid) => layout_grid(&mut node.children, inner_rect, grid, ctx),
    }
}

/// Pass 2 (Layout): computes `bounds` for every retained node in the surface's root stack.
pub(crate) fn layout_roots<M: 'static, R: RenderBackend>(
    roots: &mut [RetainedNode<M>],
    surface_size: LogicalSize,
    ctx: &mut LayoutCtx<'_, R>,
) {
    let root_rect = Bounds::new(
        LogicalPx::ZERO,
        LogicalPx::ZERO,
        surface_size.width,
        surface_size.height,
    );
    layout_stack(roots, root_rect, ctx);
}

pub(crate) fn compute_selective_input_rects<M: 'static>(
    hit_nodes: &[HitTestNode<M>],
) -> Vec<Bounds> {
    hit_nodes
        .iter()
        .filter(|n| n.handlers.has_pointer_handlers() || n.cursor.is_some() || n.focusable)
        .map(|n| n.world_bounds())
        .filter(|r| !r.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Affine2D;
    use crate::input::{CursorShape, EventHandlers, NodeId};

    #[test]
    fn selective_input_rects_include_cursor_only_elements() {
        let rect = Bounds::from_xywh(10.0, 20.0, 100.0, 50.0);
        let cursor_only = HitTestNode::<()> {
            node_id: NodeId {
                index: 0,
                generation: 1,
            },
            local_rect: rect,
            affine: Affine2D::IDENTITY,
            inverse_affine: Some(Affine2D::IDENTITY),
            clip_rect: None,
            z_index: 0,
            paint_order: 0,
            cursor: Some(CursorShape::Crosshair),
            focusable: false,
            handlers: EventHandlers::default(),
        };
        let passive = HitTestNode::<()> {
            node_id: NodeId {
                index: 1,
                generation: 1,
            },
            local_rect: Bounds::from_xywh(0.0, 0.0, 10.0, 10.0),
            affine: Affine2D::IDENTITY,
            inverse_affine: Some(Affine2D::IDENTITY),
            clip_rect: None,
            z_index: 0,
            paint_order: 1,
            cursor: None,
            focusable: false,
            handlers: EventHandlers::default(),
        };
        let rects = compute_selective_input_rects(&[cursor_only, passive]);
        assert_eq!(rects, vec![rect]);
    }
}

//! Pass 2 (Layout): stack, flex/wrap, and grid layout over [`NodeArena`], decoupled from
//! concrete renderers via [`TextMeasurer`] and [`AssetMetadata`].

mod flex;
mod grid;
mod stack;

use std::time::Instant;

use waywi_core::geometry::{
    Axis, Bounds, Edges, Layout, Length, LogicalPx, LogicalSize, Position, ScaleFactor, Size,
};

use crate::elements::Element;
use crate::input::HitTestNode;
use crate::traits::{AssetMetadata, TextMeasureStyle, TextMeasurer};

use super::arena::{ChildList, NodeArena, SlotLink};
use super::retained::{
    MeasureKey, NODE_FLAG_IS_MEMO_HIT, NODE_FLAG_VISUAL_CHANGED, RetainedVisual,
};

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
    pub(super) flex_children: Vec<SlotLink>,
    pub(super) measured: Vec<LogicalSize>,
    pub(super) wrap_items: Vec<SlotLink>,
    pub(super) wrap_runs: Vec<(usize, usize, LogicalPx, LogicalPx)>,
    pub(super) grid_col_sizes: Vec<LogicalPx>,
    pub(super) grid_row_sizes: Vec<LogicalPx>,
    pub(super) grid_cells: Vec<(SlotLink, usize, usize, usize, usize)>,
    pub(super) grid_occ: Vec<bool>,
}

impl LayoutScratch {
    /// Shrinks pooled scratch buffers back to bounded baselines.
    pub(crate) fn trim(&mut self) {
        self.flex_weights.clear();
        self.flex_weights.shrink_to(64);
        self.main_overrides.clear();
        self.main_overrides.shrink_to(64);
        self.flex_children.clear();
        self.flex_children.shrink_to(64);
        self.measured.clear();
        self.measured.shrink_to(64);
        self.wrap_items.clear();
        self.wrap_items.shrink_to(64);
        self.wrap_runs.clear();
        self.wrap_runs.shrink_to(32);
        self.grid_col_sizes.clear();
        self.grid_col_sizes.shrink_to(32);
        self.grid_row_sizes.clear();
        self.grid_row_sizes.shrink_to(32);
        self.grid_cells.clear();
        self.grid_cells.shrink_to(64);
        self.grid_occ.clear();
        self.grid_occ.shrink_to(64);
    }
}

pub(crate) struct LayoutCtx<'a, R: TextMeasurer + ?Sized, A: AssetMetadata + ?Sized> {
    pub(crate) scale: ScaleFactor,
    pub(crate) surface_size: LogicalSize,
    pub(crate) now: Instant,
    pub(crate) measurer: &'a mut R,
    pub(crate) assets: &'a A,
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

/// Resolves a surface's declared logical size from its already-diffed retained roots.
pub(crate) fn resolve_surface_size_from_roots<
    M: 'static,
    R: TextMeasurer + ?Sized,
    A: AssetMetadata + ?Sized,
>(
    arena: &mut NodeArena<M>,
    size: Size,
    roots: ChildList,
    output: LogicalSize,
    margin: Edges,
    ctx: &mut LayoutCtx<'_, R, A>,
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
    let mut cur = roots.first;
    while let Some(ch) = cur {
        let next = arena.next_sibling(ch);
        let lp = arena.layout_slot(ch).layout_props;
        let s = measure_node_intrinsic(arena, ch, avail, ctx);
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
        cur = next;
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

pub(super) fn node_has_active_size_transition<M>(arena: &NodeArena<M>, link: SlotLink) -> bool {
    arena
        .transitions(link)
        .and_then(|t| t.size.as_ref())
        .is_some_and(super::retained::RetainedSizeTransition::is_active)
}

/// Measures a child's border-box contribution for an `Auto` parent, honoring active
/// `transition_size` animations.
pub(super) fn measure_child_for_parent<
    M: 'static,
    R: TextMeasurer + ?Sized,
    A: AssetMetadata + ?Sized,
>(
    arena: &mut NodeArena<M>,
    ch: SlotLink,
    avail: LogicalSize,
    ctx: &mut LayoutCtx<'_, R, A>,
) -> (LogicalSize, bool) {
    let has_size_tr = arena
        .transitions(ch)
        .and_then(|t| t.size.as_ref())
        .is_some();
    if cfg!(feature = "animation") && has_size_tr {
        let sz = resolve_node_size(arena, ch, avail, None, ctx);
        let active = node_has_active_size_transition(arena, ch);
        return (sz, active);
    }
    let lp = arena.layout_slot(ch).layout_props;
    let (s, volatile) = measure_node_intrinsic_ex(arena, ch, avail, ctx);
    let cw = resolve_intrinsic_child(lp.size.width, s.width);
    let ch_h = resolve_intrinsic_child(lp.size.height, s.height);
    (LogicalSize::new(cw, ch_h), volatile)
}

/// Measures a retained node's intrinsic size under `avail`, hitting its node-resident
/// `NodeLayoutCache` in $O(1)$ whenever neither its subtree nor the constraint key changed.
pub(crate) fn measure_node_intrinsic<
    M: 'static,
    R: TextMeasurer + ?Sized,
    A: AssetMetadata + ?Sized,
>(
    arena: &mut NodeArena<M>,
    link: SlotLink,
    avail: LogicalSize,
    ctx: &mut LayoutCtx<'_, R, A>,
) -> LogicalSize {
    measure_node_intrinsic_ex(arena, link, avail, ctx).0
}

fn measure_node_intrinsic_ex<M: 'static, R: TextMeasurer + ?Sized, A: AssetMetadata + ?Sized>(
    arena: &mut NodeArena<M>,
    link: SlotLink,
    avail: LogicalSize,
    ctx: &mut LayoutCtx<'_, R, A>,
) -> (LogicalSize, bool) {
    let idx = link.index();
    if (arena.tree[idx].diff_flags & NODE_FLAG_IS_MEMO_HIT) != 0 {
        let b = arena.geometry[idx].bounds;
        return (LogicalSize::new(b.width, b.height), false);
    }

    let key = make_measure_key(avail, ctx.scale);
    let cache = arena.layout[idx].layout_cache;
    if cache.valid && cache.key == key {
        return (cache.intrinsic, false);
    }

    let mut volatile = false;
    let width_len = arena.layout[idx].layout_props.size.width;
    let sz = match arena.visuals[idx].as_ref() {
        Some(RetainedVisual::Text {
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
        }) => {
            let max_w = match width_len {
                Length::Px(w) => Some(w),
                Length::Percent(p) => Some(p.of(avail.width)),
                Length::Fill => Some(avail.width),
                Length::Auto => None,
            };
            ctx.measurer.measure_text(
                content,
                TextMeasureStyle {
                    font_size: *font_size,
                    line_height_multiplier: *line_height_multiplier,
                    max_width: max_w,
                    font,
                    align: *align,
                    bounds_mode: *bounds_mode,
                    overflow: *overflow,
                    max_lines: max_lines.map(std::num::NonZeroUsize::get),
                    spans: spans.as_deref(),
                    underline: *underline,
                    strikethrough: *strikethrough,
                    letter_spacing: *letter_spacing,
                },
                ctx.scale,
                ctx.frame_seq,
            )
        }
        Some(RetainedVisual::Image {
            asset, source_rect, ..
        }) => {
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
        Some(RetainedVisual::Sprite {
            sheet,
            resolved_frame,
            ..
        }) => {
            let (_, _, fw, fh) = sheet.frame_source_rect(*resolved_frame);
            LogicalSize::new(LogicalPx(fw as f32), LogicalPx(fh as f32))
        }
        Some(RetainedVisual::Canvas { .. }) | None => LogicalSize::ZERO,
        Some(RetainedVisual::Box { .. }) => {
            let pad = arena.layout[idx].container_padding;
            let pad_w = pad.left + pad.right;
            let pad_h = pad.top + pad.bottom;
            let children = arena.tree[idx].children();
            if children.is_empty() {
                LogicalSize::new(pad_w, pad_h)
            } else {
                let container_layout = arena.layout[idx].container_layout.clone();
                let (s, v) = match &container_layout {
                    Layout::Stack => measure_stack(arena, children, pad_w, pad_h, avail, ctx),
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
                        measure_flex(arena, children, params, pad_w, pad_h, avail, ctx)
                    }
                    Layout::Grid(grid) => {
                        measure_grid(arena, children, grid, pad_w, pad_h, avail, ctx)
                    }
                };
                volatile = v;
                s
            }
        }
    };

    if !volatile {
        let lc = &mut arena.layout[idx].layout_cache;
        lc.key = key;
        lc.intrinsic = sz;
        lc.valid = true;
    } else {
        arena.layout[idx].layout_cache.valid = false;
    }
    (sz, volatile)
}

/// Resolves a node's border-box size `(width, height)` inside `avail`.
pub(super) fn resolve_node_size<M: 'static, R: TextMeasurer + ?Sized, A: AssetMetadata + ?Sized>(
    arena: &mut NodeArena<M>,
    link: SlotLink,
    avail: LogicalSize,
    main_override: Option<(Axis, LogicalPx)>,
    ctx: &mut LayoutCtx<'_, R, A>,
) -> LogicalSize {
    let idx = link.index();
    if (arena.tree[idx].diff_flags & NODE_FLAG_IS_MEMO_HIT) != 0 {
        let b = arena.geometry[idx].bounds;
        return LogicalSize::new(b.width, b.height);
    }

    let lp = arena.layout[idx].layout_props;
    if main_override.is_some()
        && let Some(RetainedVisual::Text { wrap_to_width, .. }) = arena.visuals[idx].as_mut()
        && !*wrap_to_width
    {
        *wrap_to_width = true;
        arena.tree[idx].diff_flags |= NODE_FLAG_VISUAL_CHANGED;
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
        measure_node_intrinsic(arena, link, measure_avail, ctx)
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
        && let Some(st) = arena.transitions_mut(link).and_then(|t| t.size.as_mut())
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

fn shift_subtree_bounds<M>(arena: &mut NodeArena<M>, link: SlotLink, dx: LogicalPx, dy: LogicalPx) {
    let idx = link.index();
    arena.geometry[idx].bounds.x = arena.geometry[idx].bounds.x + dx;
    arena.geometry[idx].bounds.y = arena.geometry[idx].bounds.y + dy;
    let mut ch = arena.tree[idx].first_child;
    while let Some(child) = ch {
        let next = arena.next_sibling(child);
        shift_subtree_bounds(arena, child, dx, dy);
        ch = next;
    }
}

pub(super) fn place_resolved_bounds<M>(
    arena: &mut NodeArena<M>,
    link: SlotLink,
    raw_x: LogicalPx,
    raw_y: LogicalPx,
    w: LogicalPx,
    h: LogicalPx,
) {
    let idx = link.index();
    if (arena.tree[idx].diff_flags & NODE_FLAG_IS_MEMO_HIT) != 0 {
        let dx = raw_x - arena.geometry[idx].bounds.x;
        let dy = raw_y - arena.geometry[idx].bounds.y;
        if dx.0.abs() > f32::EPSILON || dy.0.abs() > f32::EPSILON {
            shift_subtree_bounds(arena, link, dx, dy);
        }
        return;
    }
    let anchor_offset = arena.layout[idx].layout_props.anchor.top_left_offset(w, h);
    arena.geometry[idx].bounds =
        Bounds::new(raw_x - anchor_offset.x, raw_y - anchor_offset.y, w, h);
}

pub(super) fn place_non_flow_child<
    M: 'static,
    R: TextMeasurer + ?Sized,
    A: AssetMetadata + ?Sized,
>(
    arena: &mut NodeArena<M>,
    link: SlotLink,
    parent_rect: Bounds,
    ctx: &mut LayoutCtx<'_, R, A>,
) {
    let idx = link.index();
    if (arena.tree[idx].diff_flags & NODE_FLAG_IS_MEMO_HIT) != 0 {
        return;
    }
    let lp = arena.layout[idx].layout_props;
    let sz = resolve_node_size(
        arena,
        link,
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
    place_resolved_bounds(arena, link, raw_x, raw_y, sz.width, sz.height);
    layout_node_children(arena, link, ctx);
}

pub(super) fn layout_node_children<
    M: 'static,
    R: TextMeasurer + ?Sized,
    A: AssetMetadata + ?Sized,
>(
    arena: &mut NodeArena<M>,
    link: SlotLink,
    ctx: &mut LayoutCtx<'_, R, A>,
) {
    let idx = link.index();
    let children = arena.tree[idx].children();
    if (arena.tree[idx].diff_flags & NODE_FLAG_IS_MEMO_HIT) != 0 || children.is_empty() {
        return;
    }
    let bounds = arena.geometry[idx].bounds;
    let pad = arena.layout[idx].container_padding;
    let inner_rect = Bounds::new(
        bounds.x + pad.left,
        bounds.y + pad.top,
        (bounds.width - pad.left - pad.right).max(LogicalPx::ZERO),
        (bounds.height - pad.top - pad.bottom).max(LogicalPx::ZERO),
    );
    let container_layout = arena.layout[idx].container_layout.clone();
    match &container_layout {
        Layout::Stack => layout_stack(arena, children, inner_rect, ctx),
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
            layout_flex(arena, children, inner_rect, params, ctx);
        }
        Layout::Grid(grid) => layout_grid(arena, children, inner_rect, grid, ctx),
    }
}

/// Pass 2 (Layout): computes `bounds` for every retained node in the surface's root stack.
pub(crate) fn layout_roots<M: 'static, R: TextMeasurer + ?Sized, A: AssetMetadata + ?Sized>(
    arena: &mut NodeArena<M>,
    roots: ChildList,
    surface_size: LogicalSize,
    ctx: &mut LayoutCtx<'_, R, A>,
) {
    let root_rect = Bounds::new(
        LogicalPx::ZERO,
        LogicalPx::ZERO,
        surface_size.width,
        surface_size.height,
    );
    layout_stack(arena, roots, root_rect, ctx);
}

#[must_use]
pub(crate) fn compute_selective_input_rects<M: 'static>(
    hit_nodes: &[HitTestNode<M>],
) -> Vec<Bounds> {
    hit_nodes
        .iter()
        .filter(|n| n.handlers.has_pointer_handlers() || n.cursor.is_some() || n.focusable)
        .map(HitTestNode::world_bounds)
        .filter(|r| !r.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU32;

    use waywi_core::geometry::Affine2D;

    use super::*;
    use crate::input::{CursorShape, EventHandlers, NodeId};

    #[test]
    fn selective_input_rects_include_cursor_only_elements() {
        let rect = Bounds::from_xywh(10.0, 20.0, 100.0, 50.0);
        let cursor_only = HitTestNode::<()> {
            node_id: NodeId::new(0, NonZeroU32::MIN),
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
            node_id: NodeId::new(1, NonZeroU32::MIN),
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

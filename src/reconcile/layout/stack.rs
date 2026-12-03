use crate::geometry::{Bounds, LogicalPx, LogicalSize, Position};
use crate::render::{RenderBackend, RetainedNode};

use super::{
    LayoutCtx, apply_margin_outer, layout_node_children, measure_child_for_parent,
    place_non_flow_child, place_resolved_bounds, resolve_node_size,
};

pub(super) fn measure_stack<M: 'static, R: RenderBackend>(
    children: &mut [RetainedNode<M>],
    padding_w: LogicalPx,
    padding_h: LogicalPx,
    avail: LogicalSize,
    ctx: &mut LayoutCtx<'_, R>,
) -> (LogicalSize, bool) {
    let inner_avail = LogicalSize::new(
        (avail.width - padding_w).max(LogicalPx::ZERO),
        (avail.height - padding_h).max(LogicalPx::ZERO),
    );
    let mut max_w = LogicalPx::ZERO;
    let mut max_h = LogicalPx::ZERO;
    let mut volatile = false;
    for ch in children {
        if ch.is_out_of_flow_ghost() {
            continue;
        }
        let margin = ch.layout_props.margin;
        let (sz, ch_vol) = measure_child_for_parent(ch, inner_avail, ctx);
        volatile |= ch_vol;
        let (ow, oh) = apply_margin_outer(sz.width, sz.height, margin);
        max_w = max_w.max(ow);
        max_h = max_h.max(oh);
    }
    (
        LogicalSize::new(max_w + padding_w, max_h + padding_h),
        volatile,
    )
}

pub(super) fn layout_stack<M: 'static, R: RenderBackend>(
    children: &mut [RetainedNode<M>],
    inner_rect: Bounds,
    ctx: &mut LayoutCtx<'_, R>,
) {
    let inner_avail = LogicalSize::new(inner_rect.width, inner_rect.height);
    for ch in children {
        if ch.is_out_of_flow_ghost() {
            continue;
        }
        let lp = ch.layout_props;
        if !matches!(lp.position, Position::Auto) {
            place_non_flow_child(ch, inner_rect, ctx);
            continue;
        }
        let sz = resolve_node_size(ch, inner_avail, None, ctx);
        let raw_x = inner_rect.x + lp.margin.left;
        let raw_y = inner_rect.y + lp.margin.top;
        place_resolved_bounds(ch, raw_x, raw_y, sz.width, sz.height);
        layout_node_children(ch, ctx);
    }
}

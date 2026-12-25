use waywi_core::geometry::{Bounds, LogicalPx, LogicalSize, Position};

use crate::reconcile::arena::{ChildList, NodeArena};
use crate::traits::{AssetMetadata, TextMeasurer};

use super::{
    LayoutCtx, apply_margin_outer, layout_node_children, measure_child_for_parent,
    place_non_flow_child, place_resolved_bounds, resolve_node_size,
};

pub(super) fn measure_stack<M: 'static, R: TextMeasurer + ?Sized, A: AssetMetadata + ?Sized>(
    arena: &mut NodeArena<M>,
    children: ChildList,
    padding_w: LogicalPx,
    padding_h: LogicalPx,
    avail: LogicalSize,
    ctx: &mut LayoutCtx<'_, R, A>,
) -> (LogicalSize, bool) {
    let inner_avail = LogicalSize::new(
        (avail.width - padding_w).max(LogicalPx::ZERO),
        (avail.height - padding_h).max(LogicalPx::ZERO),
    );
    let mut max_w = LogicalPx::ZERO;
    let mut max_h = LogicalPx::ZERO;
    let mut volatile = false;
    let mut cur = children.first;
    while let Some(ch) = cur {
        let slot = arena.tree_slot(ch);
        let next = slot.next_sibling;
        if !slot.is_out_of_flow_ghost() {
            let margin = arena.layout_slot(ch).layout_props.margin;
            let (sz, ch_vol) = measure_child_for_parent(arena, ch, inner_avail, ctx);
            volatile |= ch_vol;
            let (ow, oh) = apply_margin_outer(sz.width, sz.height, margin);
            max_w = max_w.max(ow);
            max_h = max_h.max(oh);
        }
        cur = next;
    }
    (
        LogicalSize::new(max_w + padding_w, max_h + padding_h),
        volatile,
    )
}

pub(super) fn layout_stack<M: 'static, R: TextMeasurer + ?Sized, A: AssetMetadata + ?Sized>(
    arena: &mut NodeArena<M>,
    children: ChildList,
    inner_rect: Bounds,
    ctx: &mut LayoutCtx<'_, R, A>,
) {
    let inner_avail = LogicalSize::new(inner_rect.width, inner_rect.height);
    let mut cur = children.first;
    while let Some(ch) = cur {
        let slot = arena.tree_slot(ch);
        let next = slot.next_sibling;
        if !slot.is_out_of_flow_ghost() {
            let lp = arena.layout_slot(ch).layout_props;
            if !matches!(lp.position, Position::Auto) {
                place_non_flow_child(arena, ch, inner_rect, ctx);
            } else {
                let sz = resolve_node_size(arena, ch, inner_avail, None, ctx);
                let raw_x = inner_rect.x + lp.margin.left;
                let raw_y = inner_rect.y + lp.margin.top;
                place_resolved_bounds(arena, ch, raw_x, raw_y, sz.width, sz.height);
                layout_node_children(arena, ch, ctx);
            }
        }
        cur = next;
    }
}

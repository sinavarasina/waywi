use waywi_core::geometry::{Align, Axis, Bounds, Justify, LogicalPx, LogicalSize, Position};

use crate::reconcile::arena::{ChildList, NodeArena};
use crate::reconcile::retained::NODE_FLAG_IS_MEMO_HIT;
use crate::traits::{AssetMetadata, TextMeasurer};

use super::{
    LayoutCtx, apply_margin_outer, clamp_dimension, layout_node_children, measure_child_for_parent,
    place_non_flow_child, place_resolved_bounds, resolve_node_size,
};

#[derive(Clone, Copy)]
pub(super) struct FlexParams {
    pub(super) axis: Axis,
    pub(super) gap: LogicalPx,
    pub(super) run_gap: LogicalPx,
    pub(super) align: Align,
    pub(super) justify: Justify,
    pub(super) align_content: Justify,
    pub(super) wrap: bool,
}

#[inline]
fn justify_offsets(
    justify: Justify,
    free_space: LogicalPx,
    count: usize,
) -> (LogicalPx, LogicalPx) {
    match justify {
        Justify::Start => (LogicalPx::ZERO, LogicalPx::ZERO),
        Justify::Center => (LogicalPx(free_space.0 * 0.5), LogicalPx::ZERO),
        Justify::End => (free_space, LogicalPx::ZERO),
        Justify::SpaceBetween => {
            if count > 1 {
                (
                    LogicalPx::ZERO,
                    LogicalPx(free_space.0 / (count - 1) as f32),
                )
            } else {
                (LogicalPx::ZERO, LogicalPx::ZERO)
            }
        }
        Justify::SpaceAround => {
            if count > 0 {
                let step = free_space.0 / count as f32;
                (LogicalPx(step * 0.5), LogicalPx(step))
            } else {
                (LogicalPx::ZERO, LogicalPx::ZERO)
            }
        }
        Justify::SpaceEvenly => {
            if count > 0 {
                let step = free_space.0 / (count + 1) as f32;
                (LogicalPx(step), LogicalPx(step))
            } else {
                (LogicalPx::ZERO, LogicalPx::ZERO)
            }
        }
    }
}

#[inline]
fn cross_align_offset(
    align: Align,
    container_cross: LogicalPx,
    item_cross: LogicalPx,
) -> LogicalPx {
    match align {
        Align::Start => LogicalPx::ZERO,
        Align::Center => (container_cross - item_cross) / 2.0,
        Align::End => container_cross - item_cross,
    }
}

pub(super) fn measure_flex<M: 'static, R: TextMeasurer + ?Sized, A: AssetMetadata + ?Sized>(
    arena: &mut NodeArena<M>,
    children: ChildList,
    params: FlexParams,
    padding_w: LogicalPx,
    padding_h: LogicalPx,
    avail: LogicalSize,
    ctx: &mut LayoutCtx<'_, R, A>,
) -> (LogicalSize, bool) {
    let inner_avail = LogicalSize::new(
        (avail.width - padding_w).max(LogicalPx::ZERO),
        (avail.height - padding_h).max(LogicalPx::ZERO),
    );
    let is_row = params.axis == Axis::Horizontal;
    let mut volatile = false;

    if !params.wrap {
        let mut sum_main = LogicalPx::ZERO;
        let mut max_cross = LogicalPx::ZERO;
        let mut count = 0usize;
        let mut cur = children.first;
        while let Some(ch) = cur {
            let slot = arena.tree_slot(ch);
            let next = slot.next_sibling;
            if !slot.is_out_of_flow_ghost() {
                let margin = arena.layout_slot(ch).layout_props.margin;
                let (sz, ch_vol) = measure_child_for_parent(arena, ch, inner_avail, ctx);
                volatile |= ch_vol;
                let (ow, oh) = apply_margin_outer(sz.width, sz.height, margin);
                let (om, oc) = if is_row { (ow, oh) } else { (oh, ow) };
                sum_main = sum_main + om;
                max_cross = max_cross.max(oc);
                count += 1;
            }
            cur = next;
        }
        if count > 1 {
            sum_main = sum_main + params.gap * ((count - 1) as f32);
        }
        let sz = if is_row {
            LogicalSize::new(sum_main + padding_w, max_cross + padding_h)
        } else {
            LogicalSize::new(max_cross + padding_w, sum_main + padding_h)
        };
        return (sz, volatile);
    }

    let limit_main = if is_row {
        inner_avail.width
    } else {
        inner_avail.height
    };
    let mut run_main = LogicalPx::ZERO;
    let mut run_cross = LogicalPx::ZERO;
    let mut run_count = 0usize;
    let mut max_run_main = LogicalPx::ZERO;
    let mut total_cross = LogicalPx::ZERO;
    let mut num_runs = 0usize;

    let mut cur = children.first;
    while let Some(ch) = cur {
        let slot = arena.tree_slot(ch);
        let next = slot.next_sibling;
        if !slot.is_out_of_flow_ghost() {
            let lp = arena.layout_slot(ch).layout_props;
            if matches!(lp.position, Position::Auto) {
                let (sz, ch_vol) = measure_child_for_parent(arena, ch, inner_avail, ctx);
                volatile |= ch_vol;
                let (ow, oh) = apply_margin_outer(sz.width, sz.height, lp.margin);
                let (om, oc) = if is_row { (ow, oh) } else { (oh, ow) };

                let needed = if run_count == 0 {
                    om
                } else {
                    run_main + params.gap + om
                };
                if run_count > 0 && limit_main.0 > 0.0 && needed.0 > limit_main.0 + 1e-3 {
                    max_run_main = max_run_main.max(run_main);
                    total_cross = total_cross + run_cross;
                    num_runs += 1;
                    run_main = om;
                    run_cross = oc;
                    run_count = 1;
                } else {
                    run_main = needed;
                    run_cross = run_cross.max(oc);
                    run_count += 1;
                }
            }
        }
        cur = next;
    }
    if run_count > 0 {
        max_run_main = max_run_main.max(run_main);
        total_cross = total_cross + run_cross;
        num_runs += 1;
    }
    if num_runs > 1 {
        total_cross = total_cross + params.run_gap * ((num_runs - 1) as f32);
    }

    let sz = if is_row {
        LogicalSize::new(max_run_main + padding_w, total_cross + padding_h)
    } else {
        LogicalSize::new(total_cross + padding_w, max_run_main + padding_h)
    };
    (sz, volatile)
}

pub(super) fn layout_flex<M: 'static, R: TextMeasurer + ?Sized, A: AssetMetadata + ?Sized>(
    arena: &mut NodeArena<M>,
    children: ChildList,
    inner_rect: Bounds,
    params: FlexParams,
    ctx: &mut LayoutCtx<'_, R, A>,
) {
    if params.wrap {
        layout_flex_wrap(arena, children, inner_rect, params, ctx);
    } else {
        layout_flex_single(arena, children, inner_rect, params, ctx);
    }
}

fn layout_flex_single<M: 'static, R: TextMeasurer + ?Sized, A: AssetMetadata + ?Sized>(
    arena: &mut NodeArena<M>,
    children: ChildList,
    inner_rect: Bounds,
    params: FlexParams,
    ctx: &mut LayoutCtx<'_, R, A>,
) {
    let is_row = params.axis == Axis::Horizontal;
    let inner_avail = LogicalSize::new(inner_rect.width, inner_rect.height);
    let avail_main = if is_row {
        inner_rect.width
    } else {
        inner_rect.height
    };
    let avail_cross = if is_row {
        inner_rect.height
    } else {
        inner_rect.width
    };

    let mut has_flex_child = false;
    if params.justify == Justify::Start {
        let mut scan = children.first;
        while let Some(ch) = scan {
            let slot = arena.tree_slot(ch);
            if (slot.diff_flags & NODE_FLAG_IS_MEMO_HIT) == 0 {
                let lp = arena.layout_slot(ch).layout_props;
                if matches!(lp.position, Position::Auto) && lp.flex > 0.0 {
                    has_flex_child = true;
                    break;
                }
            }
            scan = slot.next_sibling;
        }
    }
    let needs_two_pass = params.justify != Justify::Start || has_flex_child;

    if !needs_two_pass {
        let mut cursor_main = LogicalPx::ZERO;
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
                    let (ow, oh) = apply_margin_outer(sz.width, sz.height, lp.margin);
                    let item_align = lp.align_self.unwrap_or(params.align);
                    let (raw_x, raw_y) = if is_row {
                        let x = inner_rect.x + cursor_main + lp.margin.left;
                        let y = inner_rect.y
                            + cross_align_offset(item_align, avail_cross, oh)
                            + lp.margin.top;
                        cursor_main = cursor_main + ow + params.gap;
                        (x, y)
                    } else {
                        let y = inner_rect.y + cursor_main + lp.margin.top;
                        let x = inner_rect.x
                            + cross_align_offset(item_align, avail_cross, ow)
                            + lp.margin.left;
                        cursor_main = cursor_main + oh + params.gap;
                        (x, y)
                    };
                    place_resolved_bounds(arena, ch, raw_x, raw_y, sz.width, sz.height);
                    layout_node_children(arena, ch, ctx);
                }
            }
            cur = next;
        }
        return;
    }

    // Two-pass flex & justify using pooled scratch (zero heap allocs after warm-up).
    let c_base = ctx.scratch.flex_children.len();
    let w_base = ctx.scratch.flex_weights.len();
    let o_base = ctx.scratch.main_overrides.len();

    let mut cur = children.first;
    while let Some(ch) = cur {
        let next = arena.next_sibling(ch);
        ctx.scratch.flex_children.push(ch);
        cur = next;
    }
    let n = ctx.scratch.flex_children.len() - c_base;
    ctx.scratch.flex_weights.resize(w_base + n, 0.0);
    ctx.scratch.main_overrides.resize(o_base + n, None);

    let mut total_fixed = LogicalPx::ZERO;
    let mut total_flex = 0.0_f32;
    let mut flow_count = 0usize;

    for i in 0..n {
        let ch = ctx.scratch.flex_children[c_base + i];
        let slot = arena.tree_slot(ch);
        if slot.is_out_of_flow_ghost() {
            continue;
        }
        let lp = arena.layout_slot(ch).layout_props;
        if !matches!(lp.position, Position::Auto) {
            continue;
        }
        let margin_main = if is_row {
            lp.margin.left + lp.margin.right
        } else {
            lp.margin.top + lp.margin.bottom
        };
        flow_count += 1;
        if (slot.diff_flags & NODE_FLAG_IS_MEMO_HIT) != 0 {
            let b = arena.geom(ch).bounds;
            let m = if is_row { b.width } else { b.height };
            total_fixed = total_fixed + m + margin_main;
            continue;
        }
        if lp.flex > 0.0 {
            ctx.scratch.flex_weights[w_base + i] = lp.flex;
            total_flex += lp.flex;
            total_fixed = total_fixed + margin_main;
        } else {
            let sz = resolve_node_size(arena, ch, inner_avail, None, ctx);
            let m = if is_row { sz.width } else { sz.height };
            total_fixed = total_fixed + m + margin_main;
        }
    }

    let total_gaps = if flow_count > 1 {
        params.gap * ((flow_count - 1) as f32)
    } else {
        LogicalPx::ZERO
    };

    let mut used_main = total_fixed + total_gaps;
    if total_flex > 0.0 {
        let flex_pool = (avail_main - total_fixed - total_gaps).max(LogicalPx::ZERO);
        for i in 0..n {
            let weight = ctx.scratch.flex_weights[w_base + i];
            if weight <= 0.0 {
                continue;
            }
            let ch = ctx.scratch.flex_children[c_base + i];
            let share = LogicalPx(flex_pool.0 * (weight / total_flex));
            let lp = arena.layout_slot(ch).layout_props;
            let clamped = if is_row {
                clamp_dimension(share, lp.min_width, lp.max_width)
            } else {
                clamp_dimension(share, lp.min_height, lp.max_height)
            };
            ctx.scratch.main_overrides[o_base + i] = Some(clamped);
            used_main = used_main + clamped;
        }
    }

    let free_space = (avail_main - used_main).max(LogicalPx::ZERO);
    let (start_offset, extra_gap) = justify_offsets(params.justify, free_space, flow_count);
    let eff_gap = params.gap + extra_gap;
    let mut cursor_main = start_offset;

    for i in 0..n {
        let ch = ctx.scratch.flex_children[c_base + i];
        let slot = arena.tree_slot(ch);
        if slot.is_out_of_flow_ghost() {
            continue;
        }
        let lp = arena.layout_slot(ch).layout_props;
        if !matches!(lp.position, Position::Auto) {
            place_non_flow_child(arena, ch, inner_rect, ctx);
            continue;
        }
        let main_override = ctx.scratch.main_overrides[o_base + i].map(|v| (params.axis, v));
        let sz = resolve_node_size(arena, ch, inner_avail, main_override, ctx);
        let (ow, oh) = apply_margin_outer(sz.width, sz.height, lp.margin);
        let item_align = lp.align_self.unwrap_or(params.align);
        let (raw_x, raw_y) = if is_row {
            let x = inner_rect.x + cursor_main + lp.margin.left;
            let y = inner_rect.y + cross_align_offset(item_align, avail_cross, oh) + lp.margin.top;
            cursor_main = cursor_main + ow + eff_gap;
            (x, y)
        } else {
            let y = inner_rect.y + cursor_main + lp.margin.top;
            let x = inner_rect.x + cross_align_offset(item_align, avail_cross, ow) + lp.margin.left;
            cursor_main = cursor_main + oh + eff_gap;
            (x, y)
        };
        place_resolved_bounds(arena, ch, raw_x, raw_y, sz.width, sz.height);
        layout_node_children(arena, ch, ctx);
    }

    ctx.scratch.flex_children.truncate(c_base);
    ctx.scratch.flex_weights.truncate(w_base);
    ctx.scratch.main_overrides.truncate(o_base);
}

fn layout_flex_wrap<M: 'static, R: TextMeasurer + ?Sized, A: AssetMetadata + ?Sized>(
    arena: &mut NodeArena<M>,
    children: ChildList,
    inner_rect: Bounds,
    params: FlexParams,
    ctx: &mut LayoutCtx<'_, R, A>,
) {
    let is_row = params.axis == Axis::Horizontal;
    let inner_avail = LogicalSize::new(inner_rect.width, inner_rect.height);
    let avail_main = if is_row {
        inner_rect.width
    } else {
        inner_rect.height
    };

    let m_base = ctx.scratch.measured.len();
    let r_base = ctx.scratch.wrap_items.len();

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
                ctx.scratch.wrap_items.push(ch);
                ctx.scratch.measured.push(sz);
            }
        }
        cur = next;
    }

    let item_count = ctx.scratch.wrap_items.len() - r_base;
    let runs_base = ctx.scratch.wrap_runs.len();
    let mut total_runs_cross = LogicalPx::ZERO;
    let mut start = 0usize;

    while start < item_count {
        let mut end = start;
        let mut run_main = LogicalPx::ZERO;
        let mut run_cross = LogicalPx::ZERO;

        while end < item_count {
            let ch = ctx.scratch.wrap_items[r_base + end];
            let sz = ctx.scratch.measured[m_base + end];
            let lp = arena.layout_slot(ch).layout_props;
            let (ow, oh) = apply_margin_outer(sz.width, sz.height, lp.margin);
            let (om, oc) = if is_row { (ow, oh) } else { (oh, ow) };

            let needed = if end == start {
                om
            } else {
                run_main + params.gap + om
            };
            if end > start && avail_main.0 > 0.0 && needed.0 > avail_main.0 + 1e-3 {
                break;
            }
            run_main = needed;
            run_cross = run_cross.max(oc);
            end += 1;
        }

        total_runs_cross = total_runs_cross + run_cross;
        ctx.scratch
            .wrap_runs
            .push((start, end, run_main, run_cross));
        start = end;
    }

    let run_count = ctx.scratch.wrap_runs.len() - runs_base;
    let avail_cross = if is_row {
        inner_rect.height
    } else {
        inner_rect.width
    };
    let total_run_gaps = if run_count > 1 {
        params.run_gap * ((run_count - 1) as f32)
    } else {
        LogicalPx::ZERO
    };
    let free_cross = (avail_cross - total_runs_cross - total_run_gaps).max(LogicalPx::ZERO);
    let (cross_start, extra_run_gap) = justify_offsets(params.align_content, free_cross, run_count);
    let eff_run_gap = params.run_gap + extra_run_gap;
    let mut cursor_cross = cross_start;

    for run_i in 0..run_count {
        let (run_start, run_end, run_main, run_cross) = ctx.scratch.wrap_runs[runs_base + run_i];
        let run_len = run_end - run_start;
        let free_space = (avail_main - run_main).max(LogicalPx::ZERO);
        let (start_offset, extra_gap) = justify_offsets(params.justify, free_space, run_len);
        let eff_gap = params.gap + extra_gap;
        let mut cursor_main = start_offset;

        for pos in run_start..run_end {
            let ch = ctx.scratch.wrap_items[r_base + pos];
            let sz = ctx.scratch.measured[m_base + pos];
            let lp = arena.layout_slot(ch).layout_props;
            let (ow, oh) = apply_margin_outer(sz.width, sz.height, lp.margin);
            let item_align = lp.align_self.unwrap_or(params.align);
            let (raw_x, raw_y) = if is_row {
                let x = inner_rect.x + cursor_main + lp.margin.left;
                let y = inner_rect.y
                    + cursor_cross
                    + cross_align_offset(item_align, run_cross, oh)
                    + lp.margin.top;
                cursor_main = cursor_main + ow + eff_gap;
                (x, y)
            } else {
                let y = inner_rect.y + cursor_main + lp.margin.top;
                let x = inner_rect.x
                    + cursor_cross
                    + cross_align_offset(item_align, run_cross, ow)
                    + lp.margin.left;
                cursor_main = cursor_main + oh + eff_gap;
                (x, y)
            };
            place_resolved_bounds(arena, ch, raw_x, raw_y, sz.width, sz.height);
            layout_node_children(arena, ch, ctx);
        }

        cursor_cross = cursor_cross + run_cross + eff_run_gap;
    }

    ctx.scratch.wrap_runs.truncate(runs_base);
    ctx.scratch.measured.truncate(m_base);
    ctx.scratch.wrap_items.truncate(r_base);
}

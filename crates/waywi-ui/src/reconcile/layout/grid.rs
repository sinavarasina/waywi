use waywi_core::geometry::{
    Align, Bounds, GridLayout, Justify, Length, LogicalPx, LogicalSize, Position, Track,
};

use crate::reconcile::arena::{ChildList, NodeArena, SlotLink};
use crate::traits::{AssetMetadata, TextMeasurer};

use super::{
    LayoutCtx, apply_margin_outer, layout_node_children, measure_child_for_parent,
    measure_node_intrinsic, place_non_flow_child, place_resolved_bounds, resolve_intrinsic_child,
    resolve_node_size,
};

#[inline]
fn align_in_cell(align: Align, cell_extent: LogicalPx, item_extent: LogicalPx) -> LogicalPx {
    match align {
        Align::Start => LogicalPx::ZERO,
        Align::Center => (cell_extent - item_extent) / 2.0,
        Align::End => cell_extent - item_extent,
    }
}

#[inline]
fn justify_in_cell(justify: Justify, cell_extent: LogicalPx, item_extent: LogicalPx) -> LogicalPx {
    match justify {
        Justify::Start | Justify::SpaceBetween => LogicalPx::ZERO,
        Justify::Center | Justify::SpaceAround | Justify::SpaceEvenly => {
            (cell_extent - item_extent) / 2.0
        }
        Justify::End => cell_extent - item_extent,
    }
}

/// Auto-places all in-flow children into `(SlotLink, col, row, col_span, row_span)` cells.
fn place_grid_cells<M>(
    arena: &NodeArena<M>,
    children: ChildList,
    num_cols: usize,
    cells_out: &mut Vec<(SlotLink, usize, usize, usize, usize)>,
    occ: &mut Vec<bool>,
) -> usize {
    let occ_base = occ.len();
    let mut num_rows = 0usize;

    let ensure_rows = |occ: &mut Vec<bool>, target_rows: usize| {
        let needed = occ_base + target_rows * num_cols;
        if occ.len() < needed {
            occ.resize(needed, false);
        }
    };

    let mut cur = children.first;
    while let Some(ch) = cur {
        let slot = arena.tree_slot(ch);
        let next = slot.next_sibling;
        if !slot.is_out_of_flow_ghost() {
            let lp = arena.layout_slot(ch).layout_props;
            if matches!(lp.position, Position::Auto) {
                let col_span = usize::from(lp.col_span.max(1)).min(num_cols);
                let row_span = usize::from(lp.row_span.max(1));

                let mut r = 0usize;
                let placed = 'search: loop {
                    ensure_rows(occ, r + row_span);
                    for c in 0..=(num_cols - col_span) {
                        let mut free = true;
                        'check: for dr in 0..row_span {
                            let row_off = occ_base + (r + dr) * num_cols;
                            for dc in 0..col_span {
                                if occ[row_off + c + dc] {
                                    free = false;
                                    break 'check;
                                }
                            }
                        }
                        if free {
                            for dr in 0..row_span {
                                let row_off = occ_base + (r + dr) * num_cols;
                                for dc in 0..col_span {
                                    occ[row_off + c + dc] = true;
                                }
                            }
                            break 'search (c, r);
                        }
                    }
                    r += 1;
                };

                num_rows = num_rows.max(placed.1 + row_span);
                cells_out.push((ch, placed.0, placed.1, col_span, row_span));
            }
        }
        cur = next;
    }

    occ.truncate(occ_base);
    num_rows
}

fn resolve_tracks(
    specs: &[Track],
    count: usize,
    avail: LogicalPx,
    gap: LogicalPx,
    auto_mins: &[LogicalPx],
    out: &mut [LogicalPx],
    for_intrinsic: bool,
) {
    let total_gaps = if count > 1 {
        gap * ((count - 1) as f32)
    } else {
        LogicalPx::ZERO
    };
    let mut used = LogicalPx::ZERO;
    let mut total_fr = 0.0_f32;

    for i in 0..count {
        let spec = specs.get(i).copied().unwrap_or(Track::Auto);
        let sz = match spec {
            Track::Px(px) => px.max(LogicalPx::ZERO),
            Track::Percent(pct) => {
                if for_intrinsic {
                    LogicalPx::ZERO
                } else {
                    pct.of(avail).max(LogicalPx::ZERO)
                }
            }
            Track::Auto => auto_mins[i],
            Track::Fraction(fr) => {
                let w = fr.max(0.0);
                if for_intrinsic {
                    auto_mins[i]
                } else {
                    total_fr += w;
                    LogicalPx::ZERO
                }
            }
        };
        out[i] = sz;
        used = used + sz;
    }

    if !for_intrinsic && total_fr > 0.0 {
        let fr_pool = (avail - used - total_gaps).max(LogicalPx::ZERO);
        for (i, slot) in out.iter_mut().enumerate().take(count) {
            if let Some(Track::Fraction(fr)) = specs.get(i).copied() {
                let w = fr.max(0.0);
                *slot = LogicalPx(fr_pool.0 * (w / total_fr));
            }
        }
    }
}

#[inline]
fn span_extent(sizes: &[LogicalPx], start: usize, span: usize, gap: LogicalPx) -> LogicalPx {
    let mut sum = LogicalPx::ZERO;
    for &sz in &sizes[start..(start + span)] {
        sum = sum + sz;
    }
    if span > 1 {
        sum = sum + gap * ((span - 1) as f32);
    }
    sum
}

pub(super) fn measure_grid<M: 'static, R: TextMeasurer + ?Sized, A: AssetMetadata + ?Sized>(
    arena: &mut NodeArena<M>,
    children: ChildList,
    grid: &GridLayout,
    padding_w: LogicalPx,
    padding_h: LogicalPx,
    avail: LogicalSize,
    ctx: &mut LayoutCtx<'_, R, A>,
) -> (LogicalSize, bool) {
    let inner_avail = LogicalSize::new(
        (avail.width - padding_w).max(LogicalPx::ZERO),
        (avail.height - padding_h).max(LogicalPx::ZERO),
    );
    let num_cols = grid.columns.len().max(1);
    let mut volatile = false;

    let cells_base = ctx.scratch.grid_cells.len();
    let num_rows = place_grid_cells(
        arena,
        children,
        num_cols,
        &mut ctx.scratch.grid_cells,
        &mut ctx.scratch.grid_occ,
    );
    let num_rows = num_rows.max(grid.rows.len());

    let col_base = ctx.scratch.grid_col_sizes.len();
    let row_base = ctx.scratch.grid_row_sizes.len();
    ctx.scratch
        .grid_col_sizes
        .resize(col_base + num_cols * 2, LogicalPx::ZERO);
    ctx.scratch
        .grid_row_sizes
        .resize(row_base + num_rows * 2, LogicalPx::ZERO);

    let cell_count = ctx.scratch.grid_cells.len() - cells_base;
    for k in 0..cell_count {
        let (ch, c, _r, cs, _rs) = ctx.scratch.grid_cells[cells_base + k];
        let margin = arena.layout_slot(ch).layout_props.margin;
        let (sz, ch_vol) = measure_child_for_parent(arena, ch, inner_avail, ctx);
        volatile |= ch_vol;
        let (ow, _) = apply_margin_outer(sz.width, LogicalPx::ZERO, margin);
        if cs == 1 {
            let cur = ctx.scratch.grid_col_sizes[col_base + num_cols + c];
            ctx.scratch.grid_col_sizes[col_base + num_cols + c] = cur.max(ow);
        } else {
            let share =
                LogicalPx((ow.0 - grid.column_gap.0 * (cs - 1) as f32).max(0.0) / cs as f32);
            for dc in 0..cs {
                let cur = ctx.scratch.grid_col_sizes[col_base + num_cols + c + dc];
                ctx.scratch.grid_col_sizes[col_base + num_cols + c + dc] = cur.max(share);
            }
        }
    }

    {
        let (resolved_cols, auto_col_mins) =
            ctx.scratch.grid_col_sizes[col_base..].split_at_mut(num_cols);
        resolve_tracks(
            &grid.columns,
            num_cols,
            inner_avail.width,
            grid.column_gap,
            auto_col_mins,
            resolved_cols,
            true,
        );
    }

    for k in 0..cell_count {
        let (ch, c, r, cs, rs) = ctx.scratch.grid_cells[cells_base + k];
        let cell_w = span_extent(
            &ctx.scratch.grid_col_sizes[col_base..col_base + num_cols],
            c,
            cs,
            grid.column_gap,
        );
        let margin = arena.layout_slot(ch).layout_props.margin;
        let cell_avail = LogicalSize::new(
            (cell_w - margin.left - margin.right).max(LogicalPx::ZERO),
            inner_avail.height,
        );
        let (sz, ch_vol) = measure_child_for_parent(arena, ch, cell_avail, ctx);
        volatile |= ch_vol;
        let (_, oh) = apply_margin_outer(LogicalPx::ZERO, sz.height, margin);
        if rs == 1 {
            let cur = ctx.scratch.grid_row_sizes[row_base + num_rows + r];
            ctx.scratch.grid_row_sizes[row_base + num_rows + r] = cur.max(oh);
        } else {
            let share = LogicalPx((oh.0 - grid.row_gap.0 * (rs - 1) as f32).max(0.0) / rs as f32);
            for dr in 0..rs {
                let cur = ctx.scratch.grid_row_sizes[row_base + num_rows + r + dr];
                ctx.scratch.grid_row_sizes[row_base + num_rows + r + dr] = cur.max(share);
            }
        }
    }

    {
        let (resolved_rows, auto_row_mins) =
            ctx.scratch.grid_row_sizes[row_base..].split_at_mut(num_rows);
        resolve_tracks(
            &grid.rows,
            num_rows,
            inner_avail.height,
            grid.row_gap,
            auto_row_mins,
            resolved_rows,
            true,
        );
    }

    let total_w = span_extent(
        &ctx.scratch.grid_col_sizes[col_base..col_base + num_cols],
        0,
        num_cols,
        grid.column_gap,
    );
    let total_h = span_extent(
        &ctx.scratch.grid_row_sizes[row_base..row_base + num_rows],
        0,
        num_rows,
        grid.row_gap,
    );

    ctx.scratch.grid_cells.truncate(cells_base);
    ctx.scratch.grid_col_sizes.truncate(col_base);
    ctx.scratch.grid_row_sizes.truncate(row_base);

    (
        LogicalSize::new(total_w + padding_w, total_h + padding_h),
        volatile,
    )
}

pub(super) fn layout_grid<M: 'static, R: TextMeasurer + ?Sized, A: AssetMetadata + ?Sized>(
    arena: &mut NodeArena<M>,
    children: ChildList,
    inner_rect: Bounds,
    grid: &GridLayout,
    ctx: &mut LayoutCtx<'_, R, A>,
) {
    let inner_avail = LogicalSize::new(inner_rect.width, inner_rect.height);
    let num_cols = grid.columns.len().max(1);

    // Place non-flow children first.
    let mut cur = children.first;
    while let Some(ch) = cur {
        let slot = arena.tree_slot(ch);
        let next = slot.next_sibling;
        if !slot.is_out_of_flow_ghost()
            && !matches!(arena.layout_slot(ch).layout_props.position, Position::Auto)
        {
            place_non_flow_child(arena, ch, inner_rect, ctx);
        }
        cur = next;
    }

    let cells_base = ctx.scratch.grid_cells.len();
    let num_rows = place_grid_cells(
        arena,
        children,
        num_cols,
        &mut ctx.scratch.grid_cells,
        &mut ctx.scratch.grid_occ,
    );
    let num_rows = num_rows.max(grid.rows.len());

    let col_base = ctx.scratch.grid_col_sizes.len();
    let row_base = ctx.scratch.grid_row_sizes.len();
    ctx.scratch
        .grid_col_sizes
        .resize(col_base + num_cols * 2, LogicalPx::ZERO);
    ctx.scratch
        .grid_row_sizes
        .resize(row_base + num_rows * 2, LogicalPx::ZERO);

    let cell_count = ctx.scratch.grid_cells.len() - cells_base;

    let has_auto_col = grid.columns.iter().any(|t| matches!(t, Track::Auto));
    if has_auto_col {
        for k in 0..cell_count {
            let (ch, c, _r, cs, _rs) = ctx.scratch.grid_cells[cells_base + k];
            let touches_auto = (c..(c + cs)).any(|col| {
                matches!(
                    grid.columns.get(col).copied().unwrap_or(Track::Auto),
                    Track::Auto
                )
            });
            if !touches_auto {
                continue;
            }
            let lp = arena.layout_slot(ch).layout_props;
            let s = measure_node_intrinsic(arena, ch, inner_avail, ctx);
            let cw = resolve_intrinsic_child(lp.size.width, s.width);
            let (ow, _) = apply_margin_outer(cw, LogicalPx::ZERO, lp.margin);
            if cs == 1 {
                let cur = ctx.scratch.grid_col_sizes[col_base + num_cols + c];
                ctx.scratch.grid_col_sizes[col_base + num_cols + c] = cur.max(ow);
            } else {
                let share =
                    LogicalPx((ow.0 - grid.column_gap.0 * (cs - 1) as f32).max(0.0) / cs as f32);
                for dc in 0..cs {
                    let cur = ctx.scratch.grid_col_sizes[col_base + num_cols + c + dc];
                    ctx.scratch.grid_col_sizes[col_base + num_cols + c + dc] = cur.max(share);
                }
            }
        }
    }

    {
        let (resolved_cols, auto_col_mins) =
            ctx.scratch.grid_col_sizes[col_base..].split_at_mut(num_cols);
        resolve_tracks(
            &grid.columns,
            num_cols,
            inner_rect.width,
            grid.column_gap,
            auto_col_mins,
            resolved_cols,
            false,
        );
    }

    for k in 0..cell_count {
        let (ch, c, r, cs, rs) = ctx.scratch.grid_cells[cells_base + k];
        let touches_auto_row = (r..(r + rs)).any(|row| {
            matches!(
                grid.rows.get(row).copied().unwrap_or(Track::Auto),
                Track::Auto
            )
        });
        if !touches_auto_row {
            continue;
        }
        let cell_w = span_extent(
            &ctx.scratch.grid_col_sizes[col_base..col_base + num_cols],
            c,
            cs,
            grid.column_gap,
        );
        let lp = arena.layout_slot(ch).layout_props;
        let cell_avail = LogicalSize::new(
            (cell_w - lp.margin.left - lp.margin.right).max(LogicalPx::ZERO),
            inner_rect.height,
        );
        let intrinsic = if matches!(lp.size.height, Length::Auto) {
            measure_node_intrinsic(arena, ch, cell_avail, ctx)
        } else {
            LogicalSize::ZERO
        };
        let ch_h = resolve_intrinsic_child(lp.size.height, intrinsic.height);
        let (_, oh) = apply_margin_outer(LogicalPx::ZERO, ch_h, lp.margin);
        if oh.0 <= 0.0 {
            continue;
        }
        if rs == 1 {
            let cur = ctx.scratch.grid_row_sizes[row_base + num_rows + r];
            ctx.scratch.grid_row_sizes[row_base + num_rows + r] = cur.max(oh);
        } else {
            let mut fixed_sum = LogicalPx::ZERO;
            let mut auto_count = 0usize;
            for dr in 0..rs {
                match grid.rows.get(r + dr).copied().unwrap_or(Track::Auto) {
                    Track::Px(px) => fixed_sum = fixed_sum + px.max(LogicalPx::ZERO),
                    Track::Percent(p) => {
                        fixed_sum = fixed_sum + p.of(inner_rect.height).max(LogicalPx::ZERO);
                    }
                    Track::Auto => auto_count += 1,
                    Track::Fraction(_) => {}
                }
            }
            if auto_count > 0 {
                let gaps = grid.row_gap.0 * (rs - 1) as f32;
                let deficit = (oh.0 - fixed_sum.0 - gaps).max(0.0);
                let share = LogicalPx(deficit / auto_count as f32);
                for dr in 0..rs {
                    if matches!(
                        grid.rows.get(r + dr).copied().unwrap_or(Track::Auto),
                        Track::Auto
                    ) {
                        let cur = ctx.scratch.grid_row_sizes[row_base + num_rows + r + dr];
                        ctx.scratch.grid_row_sizes[row_base + num_rows + r + dr] = cur.max(share);
                    }
                }
            }
        }
    }

    {
        let (resolved_rows, auto_row_mins) =
            ctx.scratch.grid_row_sizes[row_base..].split_at_mut(num_rows);
        resolve_tracks(
            &grid.rows,
            num_rows,
            inner_rect.height,
            grid.row_gap,
            auto_row_mins,
            resolved_rows,
            false,
        );
    }

    for k in 0..cell_count {
        let (ch, c, r, cs, rs) = ctx.scratch.grid_cells[cells_base + k];
        let col_x = {
            let cols = &ctx.scratch.grid_col_sizes[col_base..col_base + num_cols];
            let mut x = inner_rect.x;
            for &w in &cols[..c] {
                x = x + w + grid.column_gap;
            }
            x
        };
        let row_y = {
            let rows = &ctx.scratch.grid_row_sizes[row_base..row_base + num_rows];
            let mut y = inner_rect.y;
            for &h in &rows[..r] {
                y = y + h + grid.row_gap;
            }
            y
        };
        let cell_w = span_extent(
            &ctx.scratch.grid_col_sizes[col_base..col_base + num_cols],
            c,
            cs,
            grid.column_gap,
        );
        let cell_h = span_extent(
            &ctx.scratch.grid_row_sizes[row_base..row_base + num_rows],
            r,
            rs,
            grid.row_gap,
        );

        let lp = arena.layout_slot(ch).layout_props;
        let sz = resolve_node_size(arena, ch, LogicalSize::new(cell_w, cell_h), None, ctx);
        let (ow, oh) = apply_margin_outer(sz.width, sz.height, lp.margin);
        let item_align = lp.align_self.unwrap_or(grid.align);
        let raw_x = col_x + justify_in_cell(grid.justify, cell_w, ow) + lp.margin.left;
        let raw_y = row_y + align_in_cell(item_align, cell_h, oh) + lp.margin.top;
        place_resolved_bounds(arena, ch, raw_x, raw_y, sz.width, sz.height);
        layout_node_children(arena, ch, ctx);
    }

    ctx.scratch.grid_cells.truncate(cells_base);
    ctx.scratch.grid_col_sizes.truncate(col_base);
    ctx.scratch.grid_row_sizes.truncate(row_base);
}

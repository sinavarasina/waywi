use std::collections::HashMap;

use crate::asset::AssetCache;
use crate::geometry::{Bounds, Edges, Length, LogicalPx, LogicalSize, ScaleFactor, Size};
use crate::input::{ElementKey, HitTestNode};
use crate::render::{Element, ElementKind, RenderBackend, RetainedNode};

/// Per-surface memoization table for intrinsic container measurements keyed by
/// `(children_slice_ptr, parent_w_bits, parent_h_bits)`, turning nested `Auto` sizing from
/// $O(2^D)$ into linear $O(N)$ per reconcile pass.
pub(crate) type IntrinsicCache = HashMap<(usize, u32, u32), LogicalSize>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LayoutFlow {
    Stack,
    Row,
    Column,
}

pub(crate) fn element_kind_tag<M>(el: &Element<M>) -> u8 {
    match &el.kind {
        ElementKind::Text(_) => 1,
        ElementKind::Image(_) => 2,
        ElementKind::Sprite(_) => 3,
        ElementKind::Rect(_) => 4,
        ElementKind::Canvas(_) => 5,
        ElementKind::Group(_) => 6,
        ElementKind::Row(_) => 7,
        ElementKind::Column(_) => 8,
        ElementKind::Clip(_) => 9,
        ElementKind::MemoHit { .. } => 10,
    }
}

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

pub(crate) fn resolve_length(len: Length, available: LogicalPx, intrinsic: LogicalPx) -> LogicalPx {
    match len {
        Length::Px(px) => px.max(LogicalPx::ZERO),
        Length::Percent(pct) => pct.of(available).max(LogicalPx::ZERO),
        Length::Fill => available.max(LogicalPx::ZERO),
        Length::Auto => intrinsic.max(LogicalPx::ZERO),
    }
}

pub(crate) fn resolve_clamped_length(
    len: Length,
    available: LogicalPx,
    intrinsic: LogicalPx,
    min: Option<LogicalPx>,
    max: Option<LogicalPx>,
) -> LogicalPx {
    clamp_dimension(resolve_length(len, available, intrinsic), min, max)
}

fn resolve_intrinsic_child(len: Length, intrinsic: LogicalPx) -> LogicalPx {
    // Extrinsic constraints (`Fill`/`Percent`) depend on the parent container's final size and
    // must not expand an `Auto` container to its grandparent's bounds during intrinsic sizing.
    match len {
        Length::Px(px) => px.max(LogicalPx::ZERO),
        Length::Auto => intrinsic.max(LogicalPx::ZERO),
        Length::Percent(_) | Length::Fill => LogicalPx::ZERO,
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

pub(crate) struct MeasureCtx<'a, M, R> {
    pub(crate) scale: ScaleFactor,
    pub(crate) renderer: &'a mut R,
    pub(crate) assets: &'a AssetCache,
    pub(crate) frame_seq: u64,
    pub(crate) prev_nodes: &'a [RetainedNode<M>],
    pub(crate) intrinsic_cache: &'a mut IntrinsicCache,
}

fn find_retained_size_by_key<M>(nodes: &[RetainedNode<M>], key: ElementKey) -> Option<LogicalSize> {
    for n in nodes {
        if n.key == Some(key) {
            return Some(LogicalSize::new(n.bounds.width, n.bounds.height));
        }
        if let Some(found) = find_retained_size_by_key(&n.children, key) {
            return Some(found);
        }
    }
    None
}

pub(crate) fn resolve_surface_size_with_children<M: 'static, R: RenderBackend>(
    size: Size,
    children: &[Element<M>],
    output: LogicalSize,
    margin: Edges,
    mctx: &mut MeasureCtx<'_, M, R>,
) -> LogicalSize {
    let base = resolve_surface_size(size, output, margin);
    if !matches!(size.width, Length::Auto) && !matches!(size.height, Length::Auto) {
        return base;
    }
    let avail_w = (output.width - margin.left - margin.right).max(LogicalPx(1.0));
    let avail_h = (output.height - margin.top - margin.bottom).max(LogicalPx(1.0));
    let parent_rect = Bounds::new(LogicalPx::ZERO, LogicalPx::ZERO, avail_w, avail_h);
    let mut max_w = LogicalPx::ZERO;
    let mut max_h = LogicalPx::ZERO;
    for ch in children {
        let s = measure_element_intrinsic(
            ch,
            parent_rect,
            mctx.scale,
            mctx.renderer,
            mctx.assets,
            mctx.frame_seq,
            mctx.prev_nodes,
            mctx.intrinsic_cache,
        );
        if let Some(c) = ch.common() {
            let cw = match c.size.width {
                Length::Px(px) => px.max(LogicalPx::ZERO),
                Length::Auto | Length::Fill => s.width.max(LogicalPx::ZERO),
                Length::Percent(p) => p.of(avail_w).max(LogicalPx::ZERO),
            };
            let ch_h = match c.size.height {
                Length::Px(px) => px.max(LogicalPx::ZERO),
                Length::Auto | Length::Fill => s.height.max(LogicalPx::ZERO),
                Length::Percent(p) => p.of(avail_h).max(LogicalPx::ZERO),
            };
            max_w = max_w.max(cw);
            max_h = max_h.max(ch_h);
        } else {
            max_w = max_w.max(s.width);
            max_h = max_h.max(s.height);
        }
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

#[allow(clippy::too_many_arguments)]
pub(crate) fn measure_element_intrinsic<M: 'static>(
    el: &Element<M>,
    parent_rect: Bounds,
    scale: ScaleFactor,
    renderer: &mut impl RenderBackend,
    assets: &AssetCache,
    frame_seq: u64,
    prev_nodes: &[RetainedNode<M>],
    cache: &mut IntrinsicCache,
) -> LogicalSize {
    measure_element_intrinsic_inner(
        el,
        parent_rect,
        scale,
        renderer,
        assets,
        frame_seq,
        prev_nodes,
        cache,
    )
    .0
}

#[allow(clippy::too_many_arguments)]
fn measure_element_intrinsic_inner<M: 'static>(
    el: &Element<M>,
    parent_rect: Bounds,
    scale: ScaleFactor,
    renderer: &mut impl RenderBackend,
    assets: &AssetCache,
    frame_seq: u64,
    prev_nodes: &[RetainedNode<M>],
    cache: &mut IntrinsicCache,
) -> (LogicalSize, bool) {
    let pw_bits = parent_rect.width.0.to_bits();
    let ph_bits = parent_rect.height.0.to_bits();
    match &el.kind {
        ElementKind::Text(t) => {
            let max_w = match t.common.size.width {
                Length::Px(w) => Some(w),
                Length::Percent(p) => Some(p.of(parent_rect.width)),
                Length::Fill => Some(parent_rect.width),
                Length::Auto => None,
            };
            (
                renderer.measure_text(
                    &t.content,
                    crate::text::TextMeasureStyle {
                        font_size: t.font_size,
                        line_height_multiplier: t.line_height_multiplier,
                        max_width: max_w,
                        font: &t.font,
                        align: t.align,
                        bounds_mode: t.bounds_mode,
                        overflow: t.overflow,
                        max_lines: t.max_lines,
                        spans: t.spans.as_deref(),
                    },
                    scale,
                    frame_seq,
                ),
                true,
            )
        }
        ElementKind::Image(img) => {
            let sz = if let Some(sr) = img.source_rect {
                LogicalSize::new(LogicalPx(sr.width as f32), LogicalPx(sr.height as f32))
            } else if let Some((w, h)) = assets.dimensions_of(img.asset.id) {
                LogicalSize::new(LogicalPx(w as f32), LogicalPx(h as f32))
            } else {
                LogicalSize::new(
                    LogicalPx(img.asset.width as f32),
                    LogicalPx(img.asset.height as f32),
                )
            };
            (sz, true)
        }
        ElementKind::Sprite(sp) => {
            let active_idx = match &sp.mode {
                crate::sprite::SpriteSourceState::FixedFrame(idx) => *idx,
                crate::sprite::SpriteSourceState::Playing { animation, .. } => sp
                    .sheet
                    .get_animation(animation.as_str())
                    .map_or(0, |a| a.frames.first_frame()),
            };
            let (_, _, fw, fh) = sp.sheet.frame_source_rect(active_idx);
            (
                LogicalSize::new(LogicalPx(fw as f32), LogicalPx(fh as f32)),
                true,
            )
        }
        ElementKind::Rect(_) | ElementKind::Canvas(_) => (LogicalSize::ZERO, true),
        ElementKind::Group(g) => {
            if g.children.is_empty() {
                return (LogicalSize::ZERO, true);
            }
            let cache_key = (g.children.as_ptr() as usize, pw_bits, ph_bits);
            if let Some(&cached) = cache.get(&cache_key) {
                return (cached, true);
            }
            let mut max_w = LogicalPx::ZERO;
            let mut max_h = LogicalPx::ZERO;
            let mut cacheable = true;
            for ch in g.children.iter() {
                let (s, ch_ok) = measure_element_intrinsic_inner(
                    ch,
                    parent_rect,
                    scale,
                    renderer,
                    assets,
                    frame_seq,
                    prev_nodes,
                    cache,
                );
                cacheable &= ch_ok;
                if let Some(c) = ch.common() {
                    let cw = resolve_intrinsic_child(c.size.width, s.width);
                    let ch_h = resolve_intrinsic_child(c.size.height, s.height);
                    max_w = max_w.max(cw);
                    max_h = max_h.max(ch_h);
                } else {
                    max_w = max_w.max(s.width);
                    max_h = max_h.max(s.height);
                }
            }
            let sz = LogicalSize::new(max_w, max_h);
            if cacheable {
                cache.insert(cache_key, sz);
            }
            (sz, cacheable)
        }
        ElementKind::Row(r) => {
            if r.children.is_empty() {
                return (
                    LogicalSize::new(
                        r.padding.left + r.padding.right,
                        r.padding.top + r.padding.bottom,
                    ),
                    true,
                );
            }
            let cache_key = (r.children.as_ptr() as usize, pw_bits, ph_bits);
            if let Some(&cached) = cache.get(&cache_key) {
                return (cached, true);
            }
            let mut sum_w = LogicalPx::ZERO;
            let mut max_h = LogicalPx::ZERO;
            let mut count = 0usize;
            let mut cacheable = true;
            for ch in r.children.iter() {
                let (s, ch_ok) = measure_element_intrinsic_inner(
                    ch,
                    parent_rect,
                    scale,
                    renderer,
                    assets,
                    frame_seq,
                    prev_nodes,
                    cache,
                );
                cacheable &= ch_ok;
                if let Some(c) = ch.common() {
                    let cw = resolve_intrinsic_child(c.size.width, s.width);
                    let ch_h = resolve_intrinsic_child(c.size.height, s.height);
                    sum_w = sum_w + cw;
                    max_h = max_h.max(ch_h);
                    count += 1;
                } else {
                    sum_w = sum_w + s.width;
                    max_h = max_h.max(s.height);
                    count += 1;
                }
            }
            if count > 1 {
                sum_w = sum_w + r.gap * ((count - 1) as f32);
            }
            let sz = LogicalSize::new(
                sum_w + r.padding.left + r.padding.right,
                max_h + r.padding.top + r.padding.bottom,
            );
            if cacheable {
                cache.insert(cache_key, sz);
            }
            (sz, cacheable)
        }
        ElementKind::Column(c) => {
            if c.children.is_empty() {
                return (
                    LogicalSize::new(
                        c.padding.left + c.padding.right,
                        c.padding.top + c.padding.bottom,
                    ),
                    true,
                );
            }
            let cache_key = (c.children.as_ptr() as usize, pw_bits, ph_bits);
            if let Some(&cached) = cache.get(&cache_key) {
                return (cached, true);
            }
            let mut max_w = LogicalPx::ZERO;
            let mut sum_h = LogicalPx::ZERO;
            let mut count = 0usize;
            let mut cacheable = true;
            for ch in c.children.iter() {
                let (s, ch_ok) = measure_element_intrinsic_inner(
                    ch,
                    parent_rect,
                    scale,
                    renderer,
                    assets,
                    frame_seq,
                    prev_nodes,
                    cache,
                );
                cacheable &= ch_ok;
                if let Some(cm) = ch.common() {
                    let cw = resolve_intrinsic_child(cm.size.width, s.width);
                    let ch_h = resolve_intrinsic_child(cm.size.height, s.height);
                    max_w = max_w.max(cw);
                    sum_h = sum_h + ch_h;
                    count += 1;
                } else {
                    max_w = max_w.max(s.width);
                    sum_h = sum_h + s.height;
                    count += 1;
                }
            }
            if count > 1 {
                sum_h = sum_h + c.gap * ((count - 1) as f32);
            }
            let sz = LogicalSize::new(
                max_w + c.padding.left + c.padding.right,
                sum_h + c.padding.top + c.padding.bottom,
            );
            if cacheable {
                cache.insert(cache_key, sz);
            }
            (sz, cacheable)
        }
        ElementKind::Clip(c) => {
            let Some(ch) = c.child.first() else {
                return (LogicalSize::ZERO, true);
            };
            let cache_key = (c.child.as_ptr() as usize, pw_bits, ph_bits);
            if let Some(&cached) = cache.get(&cache_key) {
                return (cached, true);
            }
            let (sz, cacheable) = measure_element_intrinsic_inner(
                ch,
                parent_rect,
                scale,
                renderer,
                assets,
                frame_seq,
                prev_nodes,
                cache,
            );
            if cacheable {
                cache.insert(cache_key, sz);
            }
            (sz, cacheable)
        }
        ElementKind::MemoHit { key } => (
            find_retained_size_by_key(prev_nodes, *key).unwrap_or(LogicalSize::ZERO),
            false,
        ),
    }
}

pub(crate) fn compute_selective_input_rects<M: 'static>(
    hit_nodes: &[HitTestNode<M>],
) -> Vec<Bounds> {
    hit_nodes
        .iter()
        .filter(|n| n.handlers.has_pointer_handlers() || n.cursor.is_some())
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
            handlers: EventHandlers::default(),
        };
        let rects = compute_selective_input_rects(&[cursor_only, passive]);
        assert_eq!(rects, vec![rect]);
    }
}

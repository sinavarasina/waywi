//! Vector path and clip mask conversion helpers for the `tiny-skia` software backend.

#[cfg(feature = "renderer-software")]
use waywi_core::geometry::{Bounds, BufferRect, LogicalPx};
#[cfg(feature = "renderer-software")]
use waywi_ui::canvas::PathOp;
#[cfg(feature = "renderer-software")]
use waywi_ui::style::{BoxShadow, CornerRadius, Fill, GradientStop};

#[cfg(feature = "renderer-software")]
pub(super) fn build_clip_mask(
    tile_w: u32,
    tile_h: u32,
    clip: BufferRect,
) -> Option<tiny_skia::Mask> {
    if clip.x <= 0 && clip.y <= 0 && clip.width >= tile_w as i32 && clip.height >= tile_h as i32 {
        return None;
    }
    let mut mask = tiny_skia::Mask::new(tile_w, tile_h)?;
    if let Some(cr) = tiny_skia::Rect::from_xywh(
        clip.x as f32,
        clip.y as f32,
        clip.width as f32,
        clip.height as f32,
    ) {
        let cpath = tiny_skia::PathBuilder::from_rect(cr);
        mask.fill_path(
            &cpath,
            tiny_skia::FillRule::Winding,
            false,
            tiny_skia::Transform::identity(),
        );
    }
    Some(mask)
}

/// Geometry and tile parameters for building a pushed clip mask.
#[cfg(feature = "renderer-software")]
pub(super) struct ClipMaskParams {
    pub(super) tile_w: u32,
    pub(super) tile_h: u32,
    pub(super) origin_x: i32,
    pub(super) origin_y: i32,
    pub(super) rect: Bounds,
    pub(super) corner_radius: CornerRadius,
    pub(super) affine: waywi_core::geometry::Affine2D,
    pub(super) scale_f: f32,
    pub(super) intersected_rect: BufferRect,
}

/// Builds (or intersects with `parent_mask`) a clip mask for a rectangular or rounded `Clip`
/// command, cached once per `ClipPush` instead of rebuilt on every draw call.
#[cfg(feature = "renderer-software")]
pub(super) fn build_pushed_clip_mask(
    params: &ClipMaskParams,
    parent_mask: Option<&tiny_skia::Mask>,
) -> Option<tiny_skia::Mask> {
    let is_rounded = !params.corner_radius.is_zero() || !params.affine.is_axis_aligned_unscaled();
    if !is_rounded {
        if let Some(pm) = parent_mask {
            let mut next = pm.clone();
            if let Some(cr) = tiny_skia::Rect::from_xywh(
                params.intersected_rect.x as f32,
                params.intersected_rect.y as f32,
                params.intersected_rect.width as f32,
                params.intersected_rect.height as f32,
            ) {
                let cpath = tiny_skia::PathBuilder::from_rect(cr);
                next.intersect_path(
                    &cpath,
                    tiny_skia::FillRule::Winding,
                    false,
                    tiny_skia::Transform::identity(),
                );
            } else {
                next.clear();
            }
            return Some(next);
        }
        return build_clip_mask(params.tile_w, params.tile_h, params.intersected_rect);
    }

    let path = build_rounded_rect_path(params.rect, params.corner_radius, params.scale_f)?;
    let skia_tf = tiny_skia::Transform::from_row(
        params.affine.a,
        params.affine.b,
        params.affine.c,
        params.affine.d,
        params.affine.tx * params.scale_f - params.origin_x as f32,
        params.affine.ty * params.scale_f - params.origin_y as f32,
    );
    if let Some(pm) = parent_mask {
        let mut next = pm.clone();
        next.intersect_path(&path, tiny_skia::FillRule::Winding, true, skia_tf);
        Some(next)
    } else {
        let mut mask = tiny_skia::Mask::new(params.tile_w, params.tile_h)?;
        mask.fill_path(&path, tiny_skia::FillRule::Winding, true, skia_tf);
        Some(mask)
    }
}

#[cfg(feature = "renderer-software")]
pub(crate) fn build_rounded_rect_path(
    rect: Bounds,
    radius: CornerRadius,
    scale: f32,
) -> Option<tiny_skia::Path> {
    let x = rect.x.0 * scale;
    let y = rect.y.0 * scale;
    let w = rect.width.0 * scale;
    let h = rect.height.0 * scale;
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    if radius.is_zero() {
        let r = tiny_skia::Rect::from_xywh(x, y, w, h)?;
        return Some(tiny_skia::PathBuilder::from_rect(r));
    }

    let [tl, tr, br, bl] = radius.clamped(
        waywi_core::geometry::LogicalSize::new(rect.width, rect.height),
        scale,
    );

    // Kappa approximation for quarter-circle cubic Beziers.
    const K: f32 = 0.552_284_8;
    let mut pb = tiny_skia::PathBuilder::new();
    pb.move_to(x + tl, y);
    pb.line_to(x + w - tr, y);
    if tr > 0.0 {
        pb.cubic_to(
            x + w - tr + tr * K,
            y,
            x + w,
            y + tr - tr * K,
            x + w,
            y + tr,
        );
    }
    pb.line_to(x + w, y + h - br);
    if br > 0.0 {
        pb.cubic_to(
            x + w,
            y + h - br + br * K,
            x + w - br + br * K,
            y + h,
            x + w - br,
            y + h,
        );
    }
    pb.line_to(x + bl, y + h);
    if bl > 0.0 {
        pb.cubic_to(
            x + bl - bl * K,
            y + h,
            x,
            y + h - bl + bl * K,
            x,
            y + h - bl,
        );
    }
    pb.line_to(x, y + tl);
    if tl > 0.0 {
        pb.cubic_to(x, y + tl - tl * K, x + tl - tl * K, y, x + tl, y);
    }
    pb.close();
    pb.finish()
}

#[cfg(feature = "renderer-software")]
pub(crate) fn to_tiny_skia_path_ops(ops: &[PathOp], scale: f32) -> Option<tiny_skia::Path> {
    let mut pb = tiny_skia::PathBuilder::new();
    for &op in ops {
        match op {
            PathOp::MoveTo(x, y) => pb.move_to(x * scale, y * scale),
            PathOp::LineTo(x, y) => pb.line_to(x * scale, y * scale),
            PathOp::QuadTo(cx, cy, x, y) => {
                pb.quad_to(cx * scale, cy * scale, x * scale, y * scale);
            }
            PathOp::CubicTo(cx1, cy1, cx2, cy2, x, y) => {
                pb.cubic_to(
                    cx1 * scale,
                    cy1 * scale,
                    cx2 * scale,
                    cy2 * scale,
                    x * scale,
                    y * scale,
                );
            }
            PathOp::Close => pb.close(),
        }
    }
    pb.finish()
}

#[cfg(feature = "renderer-software")]
fn to_skia_stops(stops: &[GradientStop], opacity: f32) -> Vec<tiny_skia::GradientStop> {
    stops
        .iter()
        .map(|s| {
            let c = s.color.with_opacity(opacity);
            tiny_skia::GradientStop::new(
                s.offset.clamp(0.0, 1.0),
                tiny_skia::Color::from_rgba8(c.r, c.g, c.b, c.a),
            )
        })
        .collect()
}

/// Builds a `tiny_skia::Paint` for solid colors, linear gradients, or radial gradients in the
/// scaled coordinate space of `rect`.
#[cfg(feature = "renderer-software")]
pub(crate) fn build_skia_fill_paint<'a>(
    fill: &Fill,
    rect: Bounds,
    scale: f32,
    opacity: f32,
) -> Option<tiny_skia::Paint<'a>> {
    let mut paint = tiny_skia::Paint {
        anti_alias: true,
        ..Default::default()
    };
    let rx = rect.x.0 * scale;
    let ry = rect.y.0 * scale;
    let rw = (rect.width.0 * scale).max(1.0);
    let rh = (rect.height.0 * scale).max(1.0);

    match fill {
        Fill::Solid(c) => {
            let eff = c.with_opacity(opacity);
            if eff.a == 0 {
                return None;
            }
            paint.set_color_rgba8(eff.r, eff.g, eff.b, eff.a);
        }
        Fill::Linear(g) => {
            let stops = to_skia_stops(&g.stops, opacity);
            let start = tiny_skia::Point::from_xy(rx + g.start.x * rw, ry + g.start.y * rh);
            let mut end = tiny_skia::Point::from_xy(rx + g.end.x * rw, ry + g.end.y * rh);
            if (end.x - start.x).abs() < 1e-4 && (end.y - start.y).abs() < 1e-4 {
                end.x += 1.0;
            }
            paint.shader = tiny_skia::LinearGradient::new(
                start,
                end,
                stops,
                tiny_skia::SpreadMode::Pad,
                tiny_skia::Transform::identity(),
            )?;
        }
        Fill::Radial(g) => {
            let stops = to_skia_stops(&g.stops, opacity);
            let center = tiny_skia::Point::from_xy(rx + g.center.x * rw, ry + g.center.y * rh);
            let radius = (g.radius * rw.max(rh)).max(0.5);
            paint.shader = tiny_skia::RadialGradient::new(
                center,
                0.0,
                center,
                radius,
                stops,
                tiny_skia::SpreadMode::Pad,
                tiny_skia::Transform::identity(),
            )?;
        }
    }
    Some(paint)
}

/// Parameters for rendering a layered software box shadow.
#[cfg(feature = "renderer-software")]
pub(crate) struct ShadowDrawParams {
    pub(crate) rect: Bounds,
    pub(crate) corner_radius: CornerRadius,
    pub(crate) shadow: BoxShadow,
    pub(crate) scale: f32,
    pub(crate) opacity: f32,
    pub(crate) transform: tiny_skia::Transform,
}

/// Renders a soft layered outer or inset box shadow on `tiny_skia::PixmapMut` without allocating
/// an intermediate blur pixmap.
#[cfg(feature = "renderer-software")]
pub(crate) fn draw_skia_box_shadow(
    pixmap: &mut tiny_skia::PixmapMut<'_>,
    params: &ShadowDrawParams,
    mask: Option<&tiny_skia::Mask>,
) {
    if params.shadow.inset {
        draw_skia_inset_box_shadow(pixmap, params, mask);
        return;
    }
    let rect = params.rect;
    let corner_radius = params.corner_radius;
    let shadow = params.shadow;
    let scale = params.scale;
    let opacity = params.opacity;
    let transform = params.transform;
    let base_color = shadow.color.with_opacity(opacity);
    if base_color.a == 0 {
        return;
    }
    let spread = shadow.spread.0;
    let blur = shadow.blur_radius.0.max(0.0);
    let base_rect = Bounds::new(
        LogicalPx(rect.x.0 + shadow.offset_x.0 - spread),
        LogicalPx(rect.y.0 + shadow.offset_y.0 - spread),
        LogicalPx((rect.width.0 + spread * 2.0).max(0.0)),
        LogicalPx((rect.height.0 + spread * 2.0).max(0.0)),
    );
    if base_rect.width.0 <= 0.0 || base_rect.height.0 <= 0.0 {
        return;
    }

    if blur <= 0.5 {
        let rad = CornerRadius::new(
            LogicalPx((corner_radius.top_left.0 + spread).max(0.0)),
            LogicalPx((corner_radius.top_right.0 + spread).max(0.0)),
            LogicalPx((corner_radius.bottom_right.0 + spread).max(0.0)),
            LogicalPx((corner_radius.bottom_left.0 + spread).max(0.0)),
        );
        if let Some(path) = build_rounded_rect_path(base_rect, rad, scale) {
            let mut paint = tiny_skia::Paint {
                anti_alias: true,
                ..Default::default()
            };
            paint.set_color_rgba8(base_color.r, base_color.g, base_color.b, base_color.a);
            pixmap.fill_path(&path, &paint, tiny_skia::FillRule::Winding, transform, mask);
        }
        return;
    }

    let steps: usize = ((blur * 0.5).ceil() as usize).clamp(3, 8);
    let base_alpha = f32::from(base_color.a) / 255.0;
    // Concentric layered Gaussian-falloff approximation: cumulative inner opacity approaches
    // `base_alpha` while outer rings feather smoothly over `blur`.
    let per_step_alpha = 1.0 - (1.0 - base_alpha).powf(1.0 / steps as f32);
    for i in (0..steps).rev() {
        let t = (i as f32 + 0.5) / steps as f32;
        let expand = blur * t;
        let weight = (-2.2 * t * t).exp();
        let layer_a = (per_step_alpha * weight * 255.0).round().clamp(1.0, 255.0) as u8;
        let layer_rect = Bounds::new(
            LogicalPx(base_rect.x.0 - expand),
            LogicalPx(base_rect.y.0 - expand),
            LogicalPx(base_rect.width.0 + expand * 2.0),
            LogicalPx(base_rect.height.0 + expand * 2.0),
        );
        let rad = CornerRadius::new(
            LogicalPx((corner_radius.top_left.0 + spread + expand).max(0.0)),
            LogicalPx((corner_radius.top_right.0 + spread + expand).max(0.0)),
            LogicalPx((corner_radius.bottom_right.0 + spread + expand).max(0.0)),
            LogicalPx((corner_radius.bottom_left.0 + spread + expand).max(0.0)),
        );
        if let Some(path) = build_rounded_rect_path(layer_rect, rad, scale) {
            let mut paint = tiny_skia::Paint {
                anti_alias: true,
                ..Default::default()
            };
            paint.set_color_rgba8(base_color.r, base_color.g, base_color.b, layer_a);
            pixmap.fill_path(&path, &paint, tiny_skia::FillRule::Winding, transform, mask);
        }
    }
}

#[cfg(feature = "renderer-software")]
fn build_skia_outer_minus_cutout(
    outer_wall: Bounds,
    cutout: Bounds,
    cutout_radius: CornerRadius,
    scale: f32,
) -> Option<tiny_skia::Path> {
    let mut pb = tiny_skia::PathBuilder::new();
    let ox = outer_wall.x.0 * scale;
    let oy = outer_wall.y.0 * scale;
    let ow = outer_wall.width.0 * scale;
    let oh = outer_wall.height.0 * scale;
    if ow <= 0.0 || oh <= 0.0 {
        return None;
    }
    pb.move_to(ox, oy);
    pb.line_to(ox + ow, oy);
    pb.line_to(ox + ow, oy + oh);
    pb.line_to(ox, oy + oh);
    pb.close();

    if cutout.width.0 > 0.0 && cutout.height.0 > 0.0 {
        let cx = cutout.x.0 * scale;
        let cy = cutout.y.0 * scale;
        let cw = cutout.width.0 * scale;
        let ch = cutout.height.0 * scale;
        let [tl, tr, br, bl] = cutout_radius.clamped(
            waywi_core::geometry::LogicalSize::new(cutout.width, cutout.height),
            scale,
        );
        const K: f32 = 0.552_284_8;
        pb.move_to(cx + tl, cy);
        pb.line_to(cx + cw - tr, cy);
        if tr > 0.0 {
            pb.cubic_to(
                cx + cw - tr + tr * K,
                cy,
                cx + cw,
                cy + tr - tr * K,
                cx + cw,
                cy + tr,
            );
        }
        pb.line_to(cx + cw, cy + ch - br);
        if br > 0.0 {
            pb.cubic_to(
                cx + cw,
                cy + ch - br + br * K,
                cx + cw - br + br * K,
                cy + ch,
                cx + cw - br,
                cy + ch,
            );
        }
        pb.line_to(cx + bl, cy + ch);
        if bl > 0.0 {
            pb.cubic_to(
                cx + bl - bl * K,
                cy + ch,
                cx,
                cy + ch - bl + bl * K,
                cx,
                cy + ch - bl,
            );
        }
        pb.line_to(cx, cy + tl);
        if tl > 0.0 {
            pb.cubic_to(cx, cy + tl - tl * K, cx + tl - tl * K, cy, cx + tl, cy);
        }
        pb.close();
    }
    pb.finish()
}

#[cfg(feature = "renderer-software")]
fn draw_skia_inset_box_shadow(
    pixmap: &mut tiny_skia::PixmapMut<'_>,
    params: &ShadowDrawParams,
    mask: Option<&tiny_skia::Mask>,
) {
    let rect = params.rect;
    let corner_radius = params.corner_radius;
    let shadow = params.shadow;
    let scale = params.scale;
    let opacity = params.opacity;
    let transform = params.transform;
    let base_color = shadow.color.with_opacity(opacity);
    if base_color.a == 0 || rect.width.0 <= 0.0 || rect.height.0 <= 0.0 {
        return;
    }

    let Some(clip_path) = build_rounded_rect_path(rect, corner_radius, scale) else {
        return;
    };
    let mut inset_mask = if let Some(pm) = mask {
        let mut cloned = pm.clone();
        cloned.intersect_path(&clip_path, tiny_skia::FillRule::Winding, true, transform);
        cloned
    } else {
        let Some(mut m) = tiny_skia::Mask::new(pixmap.width(), pixmap.height()) else {
            return;
        };
        m.fill_path(&clip_path, tiny_skia::FillRule::Winding, true, transform);
        m
    };
    let inset_mask_ref = Some(&inset_mask);

    let spread = shadow.spread.0;
    let blur = shadow.blur_radius.0.max(0.0);
    let wall_pad = shadow.offset_x.0.abs() + shadow.offset_y.0.abs() + spread.abs() + blur + 4.0;
    let outer_wall = Bounds::new(
        LogicalPx(rect.x.0 - wall_pad),
        LogicalPx(rect.y.0 - wall_pad),
        LogicalPx(rect.width.0 + wall_pad * 2.0),
        LogicalPx(rect.height.0 + wall_pad * 2.0),
    );
    let base_cutout = Bounds::new(
        LogicalPx(rect.x.0 + shadow.offset_x.0 + spread),
        LogicalPx(rect.y.0 + shadow.offset_y.0 + spread),
        LogicalPx((rect.width.0 - spread * 2.0).max(0.0)),
        LogicalPx((rect.height.0 - spread * 2.0).max(0.0)),
    );

    if blur <= 0.5 {
        let rad = CornerRadius::new(
            LogicalPx((corner_radius.top_left.0 - spread).max(0.0)),
            LogicalPx((corner_radius.top_right.0 - spread).max(0.0)),
            LogicalPx((corner_radius.bottom_right.0 - spread).max(0.0)),
            LogicalPx((corner_radius.bottom_left.0 - spread).max(0.0)),
        );
        if let Some(path) = build_skia_outer_minus_cutout(outer_wall, base_cutout, rad, scale) {
            let mut paint = tiny_skia::Paint {
                anti_alias: true,
                ..Default::default()
            };
            paint.set_color_rgba8(base_color.r, base_color.g, base_color.b, base_color.a);
            pixmap.fill_path(
                &path,
                &paint,
                tiny_skia::FillRule::EvenOdd,
                transform,
                inset_mask_ref,
            );
        }
        return;
    }

    let steps: usize = ((blur * 0.5).ceil() as usize).clamp(3, 8);
    let base_alpha = f32::from(base_color.a) / 255.0;
    let per_step_alpha = 1.0 - (1.0 - base_alpha).powf(1.0 / steps as f32);
    for i in (0..steps).rev() {
        let t = (i as f32 + 0.5) / steps as f32;
        let shrink = blur * t;
        let weight = (-2.2 * t * t).exp();
        let layer_a = (per_step_alpha * weight * 255.0).round().clamp(1.0, 255.0) as u8;
        let layer_cutout = Bounds::new(
            LogicalPx(base_cutout.x.0 + shrink),
            LogicalPx(base_cutout.y.0 + shrink),
            LogicalPx((base_cutout.width.0 - shrink * 2.0).max(0.0)),
            LogicalPx((base_cutout.height.0 - shrink * 2.0).max(0.0)),
        );
        let rad = CornerRadius::new(
            LogicalPx((corner_radius.top_left.0 - spread - shrink).max(0.0)),
            LogicalPx((corner_radius.top_right.0 - spread - shrink).max(0.0)),
            LogicalPx((corner_radius.bottom_right.0 - spread - shrink).max(0.0)),
            LogicalPx((corner_radius.bottom_left.0 - spread - shrink).max(0.0)),
        );
        if let Some(path) = build_skia_outer_minus_cutout(outer_wall, layer_cutout, rad, scale) {
            let mut paint = tiny_skia::Paint {
                anti_alias: true,
                ..Default::default()
            };
            paint.set_color_rgba8(base_color.r, base_color.g, base_color.b, layer_a);
            pixmap.fill_path(
                &path,
                &paint,
                tiny_skia::FillRule::EvenOdd,
                transform,
                inset_mask_ref,
            );
        }
    }
    // Keep `inset_mask` live through all draw calls above.
    let _ = &mut inset_mask;
}

#[cfg(all(test, feature = "renderer-software"))]
mod tests {
    use super::*;

    #[test]
    fn rounded_rect_path_scales_corner_radii_by_dpi() {
        let rect = Bounds::from_xywh(0.0, 0.0, 100.0, 40.0);
        let radius = CornerRadius::all(LogicalPx(10.0));
        let path_1x = build_rounded_rect_path(rect, radius, 1.0).expect("1x path");
        let path_2x = build_rounded_rect_path(rect, radius, 2.0).expect("2x path");
        let p1 = path_1x.points()[0];
        let p2 = path_2x.points()[0];
        // First MoveTo is `(x + tl, y)`: at 1x -> 10.0, at 2x -> 20.0.
        assert!((p1.x - 10.0).abs() < 0.01, "expected 10.0, got {}", p1.x);
        assert!((p2.x - 20.0).abs() < 0.01, "expected 20.0, got {}", p2.x);
    }
}

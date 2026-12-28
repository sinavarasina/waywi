//! Unified backend-agnostic geometry builder for rounded uniform, per-side, and outline borders.
//!
//! Emits zero-allocation path commands directly into a [`BorderRenderTarget`] (implemented by
//! both the `tiny-skia` software backend and the `femtovg` GPU backend) with exact outer circular
//! arcs, elliptical inner arcs, contiguous same-color run merging (eliminating diagonal
//! anti-aliasing seams), and proportional angle miter splits between distinct border colors.

use std::f32::consts::{FRAC_PI_2, PI};

use waywi_core::color::Color;
use waywi_core::geometry::{Bounds, LogicalPx, LogicalSize};
use waywi_ui::style::{Border, BorderSides, CornerRadius, Dash, Outline};

/// Fill rule required for a single emitted border shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BorderFillRule {
    /// Simple non-self-intersecting closed contour (1–3 side runs or full solid fill).
    Winding,
    /// Compound ring containing an outer contour and an inner hole subpath.
    EvenOdd,
}

/// Zero-allocation low-level path sink shared by filled and stroked border targets.
pub(crate) trait BorderPathSink {
    fn move_to(&mut self, x: f32, y: f32);
    fn line_to(&mut self, x: f32, y: f32);
    fn cubic_to(&mut self, cx1: f32, cy1: f32, cx2: f32, cy2: f32, x: f32, y: f32);
    fn close(&mut self);
}

/// Zero-allocation backend visitor receiving filled border contours.
pub(crate) trait BorderRenderTarget: BorderPathSink {
    fn begin_path(&mut self);
    fn mark_hole(&mut self) {}
    fn fill(&mut self, color: Color, rule: BorderFillRule);
}

/// Zero-allocation backend visitor receiving stroked centerline paths (used for dashed borders).
pub(crate) trait BorderStrokeTarget: BorderPathSink {
    fn begin_path(&mut self);
    fn stroke(&mut self, width: f32, color: Color);
}

/// Sanitizes a [`Dash`] interval list for `tiny-skia` / `femtovg` at `scale`, returning `None`
/// when empty or all-zero (preventing invalid dash states).
pub(crate) fn sanitize_dash_intervals(dash: &Dash, scale: f32) -> Option<(Vec<f32>, f32)> {
    if dash.intervals.is_empty() || !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    let mut intervals: Vec<f32> = dash
        .intervals
        .iter()
        .map(|v| {
            if v.0.is_finite() && v.0 > 0.0 {
                v.0 * scale
            } else {
                0.0
            }
        })
        .collect();
    if !intervals.len().is_multiple_of(2) {
        let copy = intervals.clone();
        intervals.extend(copy);
    }
    let sum: f32 = intervals.iter().copied().sum();
    if !sum.is_finite() || sum <= 1e-4 {
        return None;
    }
    let offset = if dash.offset.0.is_finite() {
        dash.offset.0 * scale
    } else {
        0.0
    };
    Some((intervals, offset))
}

/// Emits a non-layout [`Outline`] ring around `rect` using the unified rounded-border ring builder.
pub(crate) fn emit_box_outline(
    rect: Bounds,
    corner_radius: CornerRadius,
    outline: Outline,
    opacity: f32,
    target: &mut impl BorderRenderTarget,
) {
    if !outline.is_visible()
        || !outline.offset.0.is_finite()
        || !outline.width.0.is_finite()
        || rect.width.0 <= 0.0
        || rect.height.0 <= 0.0
    {
        return;
    }
    let expand = outline.offset.0 + outline.width.0;
    let outer_w = rect.width.0 + expand * 2.0;
    let outer_h = rect.height.0 + expand * 2.0;
    if outer_w <= 0.0 || outer_h <= 0.0 {
        return;
    }
    let outer_rect = Bounds::new(
        LogicalPx(rect.x.0 - expand),
        LogicalPx(rect.y.0 - expand),
        LogicalPx(outer_w),
        LogicalPx(outer_h),
    );
    let [tl, tr, br, bl] = corner_radius.clamped(LogicalSize::new(rect.width, rect.height), 1.0);
    let expand_r = |r: f32| -> LogicalPx {
        if r > 0.0 {
            LogicalPx((r + expand).max(0.0))
        } else {
            LogicalPx::ZERO
        }
    };
    let expanded_radii = CornerRadius::new(expand_r(tl), expand_r(tr), expand_r(br), expand_r(bl));
    emit_box_borders(
        outer_rect,
        expanded_radii,
        &BorderSides::all(Border::new(outline.width, outline.color)),
        opacity,
        target,
    );
}

/// Base start angles (radians, Y-down clockwise) for corners `[TL, TR, BR, BL]`.
const CORNER_BASE_ANGLES: [f32; 4] = [PI, 1.5 * PI, 0.0, FRAC_PI_2];

#[derive(Debug, Clone, Copy)]
struct EllipseCorner {
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    base_angle: f32,
}

impl EllipseCorner {
    #[inline]
    fn point_at(self, phi: f32) -> (f32, f32) {
        let (sin, cos) = (self.base_angle + phi).sin_cos();
        (self.cx + self.rx * cos, self.cy + self.ry * sin)
    }

    /// Emits a cubic Bezier (or straight line for flat/degenerate semi-axes) sweeping from
    /// `phi0` to `phi1` within `[0, FRAC_PI_2]`. Assumes the path cursor is already at
    /// `self.point_at(phi0)`.
    fn emit_arc_to(self, phi0: f32, phi1: f32, sink: &mut impl BorderPathSink) {
        let delta = phi1 - phi0;
        if delta.abs() <= 1e-6 {
            return;
        }
        if self.rx <= 1e-5 && self.ry <= 1e-5 {
            return;
        }
        let a0 = self.base_angle + phi0;
        let a1 = self.base_angle + phi1;
        let (sin0, cos0) = a0.sin_cos();
        let (sin1, cos1) = a1.sin_cos();
        let p0x = self.cx + self.rx * cos0;
        let p0y = self.cy + self.ry * sin0;
        let p3x = self.cx + self.rx * cos1;
        let p3y = self.cy + self.ry * sin1;

        if self.rx <= 1e-5 || self.ry <= 1e-5 {
            sink.line_to(p3x, p3y);
            return;
        }

        let k = (4.0 / 3.0) * (delta * 0.25).tan();
        let c1x = p0x - k * self.rx * sin0;
        let c1y = p0y + k * self.ry * cos0;
        let c2x = p3x + k * self.rx * sin1;
        let c2y = p3y - k * self.ry * cos1;
        sink.cubic_to(c1x, c1y, c2x, c2y, p3x, p3y);
    }
}

#[derive(Debug, Clone, Copy)]
struct ResolvedBoxBorder {
    widths: [f32; 4],
    colors: [Color; 4],
    visible: [bool; 4],
    outer: [EllipseCorner; 4],
    inner: [EllipseCorner; 4],
    inner_w: f32,
    inner_h: f32,
}

#[inline]
fn sanitize_width(w: f32) -> f32 {
    if w.is_finite() && w > 0.0 { w } else { 0.0 }
}

#[inline]
fn clamp_radius_pair(a: f32, b: f32, limit: f32) -> (f32, f32) {
    if limit <= 0.0 {
        return (0.0, 0.0);
    }
    let sum = a + b;
    if sum > limit && sum > 0.0 {
        let scale = limit / sum;
        (a * scale, b * scale)
    } else {
        (a, b)
    }
}

impl ResolvedBoxBorder {
    fn resolve(
        rect: Bounds,
        corner_radius: CornerRadius,
        border: &BorderSides,
        opacity: f32,
    ) -> Option<Self> {
        let w = rect.width.0;
        let h = rect.height.0;
        if !w.is_finite()
            || !h.is_finite()
            || !rect.x.0.is_finite()
            || !rect.y.0.is_finite()
            || w <= 0.0
            || h <= 0.0
            || !opacity.is_finite()
            || opacity <= 0.0
        {
            return None;
        }

        let sides = border.sides();
        let mut widths = [
            sanitize_width(sides[0].width.0),
            sanitize_width(sides[1].width.0),
            sanitize_width(sides[2].width.0),
            sanitize_width(sides[3].width.0),
        ];
        let colors = [
            sides[0].color.with_opacity(opacity),
            sides[1].color.with_opacity(opacity),
            sides[2].color.with_opacity(opacity),
            sides[3].color.with_opacity(opacity),
        ];

        // Treat transparent sides as zero-width so adjacent visible sides claim full corners.
        for i in 0..4 {
            if colors[i].a == 0 {
                widths[i] = 0.0;
            }
        }
        let visible = [
            widths[0] > 0.0,
            widths[1] > 0.0,
            widths[2] > 0.0,
            widths[3] > 0.0,
        ];
        if !visible.iter().any(|&v| v) {
            return None;
        }

        // Proportionally clamp opposing widths so the inner box never inverts.
        let horiz_sum = widths[3] + widths[1];
        if horiz_sum > w {
            let s = w / horiz_sum;
            widths[3] *= s;
            widths[1] *= s;
        }
        let vert_sum = widths[0] + widths[2];
        if vert_sum > h {
            let s = h / vert_sum;
            widths[0] *= s;
            widths[2] *= s;
        }

        let x0 = rect.x.0;
        let y0 = rect.y.0;
        let x1 = x0 + w;
        let y1 = y0 + h;

        let ix0 = x0 + widths[3];
        let iy0 = y0 + widths[0];
        let ix1 = x1 - widths[1];
        let iy1 = y1 - widths[2];
        let inner_w = (ix1 - ix0).max(0.0);
        let inner_h = (iy1 - iy0).max(0.0);

        let [r_tl, r_tr, r_br, r_bl] =
            corner_radius.clamped(LogicalSize::new(rect.width, rect.height), 1.0);

        let outer = [
            EllipseCorner {
                cx: x0 + r_tl,
                cy: y0 + r_tl,
                rx: r_tl,
                ry: r_tl,
                base_angle: CORNER_BASE_ANGLES[0],
            },
            EllipseCorner {
                cx: x1 - r_tr,
                cy: y0 + r_tr,
                rx: r_tr,
                ry: r_tr,
                base_angle: CORNER_BASE_ANGLES[1],
            },
            EllipseCorner {
                cx: x1 - r_br,
                cy: y1 - r_br,
                rx: r_br,
                ry: r_br,
                base_angle: CORNER_BASE_ANGLES[2],
            },
            EllipseCorner {
                cx: x0 + r_bl,
                cy: y1 - r_bl,
                rx: r_bl,
                ry: r_bl,
                base_angle: CORNER_BASE_ANGLES[3],
            },
        ];

        // Compute elliptical inner radii and clamp adjacent pairs to the inner box dimensions.
        let (rx_tl, rx_tr) = clamp_radius_pair(
            (r_tl - widths[3]).max(0.0),
            (r_tr - widths[1]).max(0.0),
            inner_w,
        );
        let (rx_bl, rx_br) = clamp_radius_pair(
            (r_bl - widths[3]).max(0.0),
            (r_br - widths[1]).max(0.0),
            inner_w,
        );
        let (ry_tl, ry_bl) = clamp_radius_pair(
            (r_tl - widths[0]).max(0.0),
            (r_bl - widths[2]).max(0.0),
            inner_h,
        );
        let (ry_tr, ry_br) = clamp_radius_pair(
            (r_tr - widths[0]).max(0.0),
            (r_br - widths[2]).max(0.0),
            inner_h,
        );

        let inner = [
            EllipseCorner {
                cx: ix0 + rx_tl,
                cy: iy0 + ry_tl,
                rx: rx_tl,
                ry: ry_tl,
                base_angle: CORNER_BASE_ANGLES[0],
            },
            EllipseCorner {
                cx: ix1 - rx_tr,
                cy: iy0 + ry_tr,
                rx: rx_tr,
                ry: ry_tr,
                base_angle: CORNER_BASE_ANGLES[1],
            },
            EllipseCorner {
                cx: ix1 - rx_br,
                cy: iy1 - ry_br,
                rx: rx_br,
                ry: ry_br,
                base_angle: CORNER_BASE_ANGLES[2],
            },
            EllipseCorner {
                cx: ix0 + rx_bl,
                cy: iy1 - ry_bl,
                rx: rx_bl,
                ry: ry_bl,
                base_angle: CORNER_BASE_ANGLES[3],
            },
        ];

        Some(Self {
            widths,
            colors,
            visible,
            outer,
            inner,
            inner_w,
            inner_h,
        })
    }

    #[inline]
    fn corner_split_phi(&self, corner: usize) -> f32 {
        let prev_side = (corner + 3) % 4;
        let next_side = corner;
        let w_prev = self.widths[prev_side];
        let w_next = self.widths[next_side];
        if w_prev <= 0.0 {
            0.0
        } else if w_next <= 0.0 {
            FRAC_PI_2
        } else {
            w_prev.atan2(w_next)
        }
    }
}

fn emit_full_loop_cw(target: &mut impl BorderPathSink, corners: &[EllipseCorner; 4]) {
    let (sx, sy) = corners[0].point_at(0.0);
    target.move_to(sx, sy);
    for (i, corner) in corners.iter().enumerate() {
        if i > 0 {
            let (px, py) = corner.point_at(0.0);
            target.line_to(px, py);
        }
        corner.emit_arc_to(0.0, FRAC_PI_2, target);
    }
    target.close();
}

fn emit_full_loop_ccw(target: &mut impl BorderPathSink, corners: &[EllipseCorner; 4]) {
    let (sx, sy) = corners[3].point_at(FRAC_PI_2);
    target.move_to(sx, sy);
    for (step, &idx) in [3usize, 2, 1, 0].iter().enumerate() {
        let corner = corners[idx];
        if step > 0 {
            let (px, py) = corner.point_at(FRAC_PI_2);
            target.line_to(px, py);
        }
        corner.emit_arc_to(FRAC_PI_2, 0.0, target);
    }
    target.close();
}

/// Emits filled rounded border geometry for both uniform and per-side borders into `target`.
pub(crate) fn emit_box_borders(
    rect: Bounds,
    corner_radius: CornerRadius,
    border: &BorderSides,
    opacity: f32,
    target: &mut impl BorderRenderTarget,
) {
    let Some(resolved) = ResolvedBoxBorder::resolve(rect, corner_radius, border, opacity) else {
        return;
    };

    // Fast unified ring path when all four sides are visible and share the same effective color.
    if resolved.visible.iter().all(|&v| v)
        && resolved.colors[0] == resolved.colors[1]
        && resolved.colors[1] == resolved.colors[2]
        && resolved.colors[2] == resolved.colors[3]
    {
        target.begin_path();
        emit_full_loop_cw(target, &resolved.outer);
        if resolved.inner_w > 1e-4 && resolved.inner_h > 1e-4 {
            emit_full_loop_ccw(target, &resolved.inner);
            target.mark_hole();
            target.fill(resolved.colors[0], BorderFillRule::EvenOdd);
        } else {
            target.fill(resolved.colors[0], BorderFillRule::Winding);
        }
        return;
    }

    // Locate a cyclic boundary where side `i` does not merge with `(i + 3) % 4`.
    let start_boundary = (0..4)
        .find(|&i| {
            let prev = (i + 3) % 4;
            !resolved.visible[i]
                || !resolved.visible[prev]
                || resolved.colors[i] != resolved.colors[prev]
        })
        .unwrap_or(0);

    let mut offset = 0usize;
    while offset < 4 {
        let first_side = (start_boundary + offset) % 4;
        if !resolved.visible[first_side] {
            offset += 1;
            continue;
        }
        let run_color = resolved.colors[first_side];
        let mut run_len = 1usize;
        while offset + run_len < 4 {
            let next_side = (first_side + run_len) % 4;
            if resolved.visible[next_side] && resolved.colors[next_side] == run_color {
                run_len += 1;
            } else {
                break;
            }
        }

        let c_start = first_side;
        let c_end = (first_side + run_len) % 4;
        let phi_start = resolved.corner_split_phi(c_start);
        let phi_end = resolved.corner_split_phi(c_end);

        target.begin_path();

        // Outer chain (clockwise): start corner -> interior corners -> end corner.
        let (ox, oy) = resolved.outer[c_start].point_at(phi_start);
        target.move_to(ox, oy);
        resolved.outer[c_start].emit_arc_to(phi_start, FRAC_PI_2, target);
        for k in 1..run_len {
            let c = (first_side + k) % 4;
            let (px, py) = resolved.outer[c].point_at(0.0);
            target.line_to(px, py);
            resolved.outer[c].emit_arc_to(0.0, FRAC_PI_2, target);
        }
        let (ex, ey) = resolved.outer[c_end].point_at(0.0);
        target.line_to(ex, ey);
        resolved.outer[c_end].emit_arc_to(0.0, phi_end, target);

        // Inner chain (counter-clockwise): end corner -> interior corners -> start corner.
        let (ix, iy) = resolved.inner[c_end].point_at(phi_end);
        target.line_to(ix, iy);
        resolved.inner[c_end].emit_arc_to(phi_end, 0.0, target);
        for k in (1..run_len).rev() {
            let c = (first_side + k) % 4;
            let (px, py) = resolved.inner[c].point_at(FRAC_PI_2);
            target.line_to(px, py);
            resolved.inner[c].emit_arc_to(FRAC_PI_2, 0.0, target);
        }
        let (isx, isy) = resolved.inner[c_start].point_at(FRAC_PI_2);
        target.line_to(isx, isy);
        resolved.inner[c_start].emit_arc_to(FRAC_PI_2, phi_start, target);
        target.close();
        target.fill(run_color, BorderFillRule::Winding);

        offset += run_len;
    }
}

/// Emits stroked centerline paths for dashed uniform or per-side rounded borders into `target`.
pub(crate) fn emit_box_border_centerlines(
    rect: Bounds,
    corner_radius: CornerRadius,
    border: &BorderSides,
    opacity: f32,
    target: &mut impl BorderStrokeTarget,
) {
    let Some(resolved) = ResolvedBoxBorder::resolve(rect, corner_radius, border, opacity) else {
        return;
    };

    let x0 = rect.x.0;
    let y0 = rect.y.0;
    let x1 = x0 + rect.width.0;
    let y1 = y0 + rect.height.0;

    let mx0 = x0 + resolved.widths[3] * 0.5;
    let my0 = y0 + resolved.widths[0] * 0.5;
    let mx1 = x1 - resolved.widths[1] * 0.5;
    let my1 = y1 - resolved.widths[2] * 0.5;
    let mid_w = (mx1 - mx0).max(0.0);
    let mid_h = (my1 - my0).max(0.0);

    let [r_tl, r_tr, r_br, r_bl] =
        corner_radius.clamped(LogicalSize::new(rect.width, rect.height), 1.0);
    let (rx_tl, rx_tr) = clamp_radius_pair(
        (r_tl - resolved.widths[3] * 0.5).max(0.0),
        (r_tr - resolved.widths[1] * 0.5).max(0.0),
        mid_w,
    );
    let (rx_bl, rx_br) = clamp_radius_pair(
        (r_bl - resolved.widths[3] * 0.5).max(0.0),
        (r_br - resolved.widths[1] * 0.5).max(0.0),
        mid_w,
    );
    let (ry_tl, ry_bl) = clamp_radius_pair(
        (r_tl - resolved.widths[0] * 0.5).max(0.0),
        (r_bl - resolved.widths[2] * 0.5).max(0.0),
        mid_h,
    );
    let (ry_tr, ry_br) = clamp_radius_pair(
        (r_tr - resolved.widths[0] * 0.5).max(0.0),
        (r_br - resolved.widths[2] * 0.5).max(0.0),
        mid_h,
    );

    let mid = [
        EllipseCorner {
            cx: mx0 + rx_tl,
            cy: my0 + ry_tl,
            rx: rx_tl,
            ry: ry_tl,
            base_angle: CORNER_BASE_ANGLES[0],
        },
        EllipseCorner {
            cx: mx1 - rx_tr,
            cy: my0 + ry_tr,
            rx: rx_tr,
            ry: ry_tr,
            base_angle: CORNER_BASE_ANGLES[1],
        },
        EllipseCorner {
            cx: mx1 - rx_br,
            cy: my1 - ry_br,
            rx: rx_br,
            ry: ry_br,
            base_angle: CORNER_BASE_ANGLES[2],
        },
        EllipseCorner {
            cx: mx0 + rx_bl,
            cy: my1 - ry_bl,
            rx: rx_bl,
            ry: ry_bl,
            base_angle: CORNER_BASE_ANGLES[3],
        },
    ];

    // Closed uniform-width, uniform-color centerline loop for seamless dash wrap-around.
    let same_width = |a: f32, b: f32| (a - b).abs() <= 1e-4;
    if resolved.visible.iter().all(|&v| v)
        && resolved.colors[0] == resolved.colors[1]
        && resolved.colors[1] == resolved.colors[2]
        && resolved.colors[2] == resolved.colors[3]
        && same_width(resolved.widths[0], resolved.widths[1])
        && same_width(resolved.widths[1], resolved.widths[2])
        && same_width(resolved.widths[2], resolved.widths[3])
    {
        target.begin_path();
        emit_full_loop_cw(target, &mid);
        target.stroke(resolved.widths[0], resolved.colors[0]);
        return;
    }

    // Group contiguous visible sides sharing both color and width into smooth centerline strokes.
    let start_boundary = (0..4)
        .find(|&i| {
            let prev = (i + 3) % 4;
            !resolved.visible[i]
                || !resolved.visible[prev]
                || resolved.colors[i] != resolved.colors[prev]
                || !same_width(resolved.widths[i], resolved.widths[prev])
        })
        .unwrap_or(0);

    let mut offset = 0usize;
    while offset < 4 {
        let first_side = (start_boundary + offset) % 4;
        if !resolved.visible[first_side] {
            offset += 1;
            continue;
        }
        let run_color = resolved.colors[first_side];
        let run_width = resolved.widths[first_side];
        let mut run_len = 1usize;
        while offset + run_len < 4 {
            let next_side = (first_side + run_len) % 4;
            if resolved.visible[next_side]
                && resolved.colors[next_side] == run_color
                && same_width(resolved.widths[next_side], run_width)
            {
                run_len += 1;
            } else {
                break;
            }
        }

        let c_start = first_side;
        let c_end = (first_side + run_len) % 4;
        let phi_start = resolved.corner_split_phi(c_start);
        let phi_end = resolved.corner_split_phi(c_end);

        target.begin_path();
        let (sx, sy) = mid[c_start].point_at(phi_start);
        target.move_to(sx, sy);
        mid[c_start].emit_arc_to(phi_start, FRAC_PI_2, target);
        for k in 1..run_len {
            let c = (first_side + k) % 4;
            let (px, py) = mid[c].point_at(0.0);
            target.line_to(px, py);
            mid[c].emit_arc_to(0.0, FRAC_PI_2, target);
        }
        let (ex, ey) = mid[c_end].point_at(0.0);
        target.line_to(ex, ey);
        mid[c_end].emit_arc_to(0.0, phi_end, target);
        target.stroke(run_width, run_color);

        offset += run_len;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use waywi_core::geometry::LogicalPx;
    use waywi_ui::style::Border;

    #[derive(Debug, Default)]
    struct RecordedShape {
        color: Color,
        rule: Option<BorderFillRule>,
        has_hole: bool,
        points: Vec<(f32, f32)>,
        closed: usize,
    }

    #[derive(Default)]
    struct RecordingBorderTarget {
        current: RecordedShape,
        shapes: Vec<RecordedShape>,
    }

    impl BorderPathSink for RecordingBorderTarget {
        fn move_to(&mut self, x: f32, y: f32) {
            self.current.points.push((x, y));
        }

        fn line_to(&mut self, x: f32, y: f32) {
            self.current.points.push((x, y));
        }

        fn cubic_to(&mut self, cx1: f32, cy1: f32, cx2: f32, cy2: f32, x: f32, y: f32) {
            self.current.points.push((cx1, cy1));
            self.current.points.push((cx2, cy2));
            self.current.points.push((x, y));
        }

        fn close(&mut self) {
            self.current.closed += 1;
        }
    }

    impl BorderRenderTarget for RecordingBorderTarget {
        fn begin_path(&mut self) {
            self.current = RecordedShape::default();
        }

        fn mark_hole(&mut self) {
            self.current.has_hole = true;
        }

        fn fill(&mut self, color: Color, rule: BorderFillRule) {
            self.current.color = color;
            self.current.rule = Some(rule);
            self.shapes.push(std::mem::take(&mut self.current));
        }
    }

    #[derive(Debug)]
    struct RecordedStroke {
        width: f32,
        points: Vec<(f32, f32)>,
    }

    #[derive(Default)]
    struct RecordingStrokeTarget {
        current_points: Vec<(f32, f32)>,
        strokes: Vec<RecordedStroke>,
    }

    impl BorderPathSink for RecordingStrokeTarget {
        fn move_to(&mut self, x: f32, y: f32) {
            self.current_points.push((x, y));
        }

        fn line_to(&mut self, x: f32, y: f32) {
            self.current_points.push((x, y));
        }

        fn cubic_to(&mut self, cx1: f32, cy1: f32, cx2: f32, cy2: f32, x: f32, y: f32) {
            self.current_points.push((cx1, cy1));
            self.current_points.push((cx2, cy2));
            self.current_points.push((x, y));
        }

        fn close(&mut self) {}
    }

    impl BorderStrokeTarget for RecordingStrokeTarget {
        fn begin_path(&mut self) {
            self.current_points.clear();
        }

        fn stroke(&mut self, width: f32, _color: Color) {
            self.strokes.push(RecordedStroke {
                width,
                points: std::mem::take(&mut self.current_points),
            });
        }
    }

    fn assert_all_points_within(rect: Bounds, points: &[(f32, f32)]) {
        let eps = 1e-3;
        for &(x, y) in points {
            assert!(
                x.is_finite() && y.is_finite(),
                "non-finite point ({x}, {y})"
            );
            assert!(
                x >= rect.x.0 - eps
                    && x <= rect.x.0 + rect.width.0 + eps
                    && y >= rect.y.0 - eps
                    && y <= rect.y.0 + rect.height.0 + eps,
                "point ({x}, {y}) escaped bounds {rect:?}"
            );
        }
    }

    #[test]
    fn uniform_and_same_color_per_side_emit_single_ring_with_hole() {
        let rect = Bounds::from_xywh(10.0, 20.0, 100.0, 60.0);
        let radius = CornerRadius::all(LogicalPx(12.0));

        let mut uniform_target = RecordingBorderTarget::default();
        emit_box_borders(
            rect,
            radius,
            &BorderSides::all(Border::new(LogicalPx(4.0), Color::RED)),
            1.0,
            &mut uniform_target,
        );
        assert_eq!(uniform_target.shapes.len(), 1);
        assert_eq!(uniform_target.shapes[0].rule, Some(BorderFillRule::EvenOdd));
        assert!(uniform_target.shapes[0].has_hole);
        assert_eq!(uniform_target.shapes[0].closed, 2);
        assert_all_points_within(rect, &uniform_target.shapes[0].points);

        // Four different widths sharing the same color also merge into one zero-seam ring.
        let mut varied_target = RecordingBorderTarget::default();
        emit_box_borders(
            rect,
            radius,
            &BorderSides::per_side(
                Border::new(LogicalPx(2.0), Color::RED),
                Border::new(LogicalPx(6.0), Color::RED),
                Border::new(LogicalPx(4.0), Color::RED),
                Border::new(LogicalPx(8.0), Color::RED),
            ),
            1.0,
            &mut varied_target,
        );
        assert_eq!(varied_target.shapes.len(), 1);
        assert_eq!(varied_target.shapes[0].rule, Some(BorderFillRule::EvenOdd));
        assert!(varied_target.shapes[0].has_hole);
        assert_all_points_within(rect, &varied_target.shapes[0].points);
    }

    #[test]
    fn adjacent_same_color_sides_merge_across_wrap_boundary() {
        let rect = Bounds::from_xywh(0.0, 0.0, 80.0, 40.0);
        let radius = CornerRadius::all(LogicalPx(10.0));
        // Left + Top wrap cyclically across index 3 -> 0 and must merge into 1 contiguous run.
        let mut target = RecordingBorderTarget::default();
        emit_box_borders(
            rect,
            radius,
            &BorderSides::per_side(
                Border::new(LogicalPx(4.0), Color::BLUE),
                Border::NONE,
                Border::NONE,
                Border::new(LogicalPx(4.0), Color::BLUE),
            ),
            1.0,
            &mut target,
        );
        assert_eq!(target.shapes.len(), 1);
        assert_eq!(target.shapes[0].rule, Some(BorderFillRule::Winding));
        assert!(!target.shapes[0].has_hole);
        assert_all_points_within(rect, &target.shapes[0].points);
    }

    #[test]
    fn opposite_sides_and_four_distinct_colors_stay_strictly_within_bounds() {
        let rect = Bounds::from_xywh(5.0, 5.0, 60.0, 40.0);
        let radius = CornerRadius::new(
            LogicalPx(12.0),
            LogicalPx(4.0),
            LogicalPx(20.0),
            LogicalPx(0.0),
        );

        // Top + Bottom only -> 2 disjoint runs.
        let mut opp = RecordingBorderTarget::default();
        emit_box_borders(
            rect,
            radius,
            &BorderSides::per_side(
                Border::new(LogicalPx(3.0), Color::WHITE),
                Border::NONE,
                Border::new(LogicalPx(5.0), Color::WHITE),
                Border::NONE,
            ),
            1.0,
            &mut opp,
        );
        assert_eq!(opp.shapes.len(), 2);
        for s in &opp.shapes {
            assert_all_points_within(rect, &s.points);
        }

        // Four distinct colors -> 4 mitered runs.
        let mut four = RecordingBorderTarget::default();
        emit_box_borders(
            rect,
            radius,
            &BorderSides::per_side(
                Border::new(LogicalPx(4.0), Color::RED),
                Border::new(LogicalPx(8.0), Color::GREEN),
                Border::new(LogicalPx(6.0), Color::BLUE),
                Border::new(LogicalPx(10.0), Color::WHITE),
            ),
            0.5,
            &mut four,
        );
        assert_eq!(four.shapes.len(), 4);
        for s in &four.shapes {
            assert_all_points_within(rect, &s.points);
        }
    }

    #[test]
    fn exhaustive_edge_matrix_never_produces_nan_or_out_of_bounds_points() {
        let rects = [
            Bounds::from_xywh(0.0, 0.0, 20.0, 20.0),
            Bounds::from_xywh(-15.0, 7.5, 100.0, 12.0),
            Bounds::from_xywh(0.0, 0.0, 1.0, 1.0),
            Bounds::from_xywh(0.0, 0.0, 0.0, 20.0),
        ];
        let radii = [
            CornerRadius::ZERO,
            CornerRadius::all(LogicalPx(6.0)),
            CornerRadius::all(LogicalPx(50.0)), // exceeds box -> clamped to pill/circle
            CornerRadius::new(
                LogicalPx(20.0),
                LogicalPx(0.0),
                LogicalPx(15.0),
                LogicalPx(5.0),
            ),
        ];
        let widths = [0.0_f32, 1.0, 6.0, 15.0, 40.0, f32::NAN, -2.0];
        let colors = [Color::RED, Color::BLUE, Color::TRANSPARENT];

        for rect in rects {
            for radius in radii {
                for &wt in &widths {
                    for &wr in &widths {
                        for &wb in &widths {
                            for &wl in &widths {
                                let border = BorderSides::per_side(
                                    Border::new(LogicalPx(wt), colors[0]),
                                    Border::new(LogicalPx(wr), colors[1]),
                                    Border::new(LogicalPx(wb), colors[0]),
                                    Border::new(LogicalPx(wl), colors[2]),
                                );
                                let mut fill_target = RecordingBorderTarget::default();
                                emit_box_borders(rect, radius, &border, 1.0, &mut fill_target);
                                for shape in &fill_target.shapes {
                                    assert_all_points_within(rect, &shape.points);
                                }

                                let mut stroke_target = RecordingStrokeTarget::default();
                                emit_box_border_centerlines(
                                    rect,
                                    radius,
                                    &border,
                                    1.0,
                                    &mut stroke_target,
                                );
                                for stroke in &stroke_target.strokes {
                                    assert!(stroke.width.is_finite() && stroke.width > 0.0);
                                    assert_all_points_within(rect, &stroke.points);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn sanitize_dash_intervals_and_box_outline_handle_edge_cases() {
        assert!(sanitize_dash_intervals(&Dash::new([]), 1.0).is_none());
        assert!(
            sanitize_dash_intervals(&Dash::new([LogicalPx(0.0), LogicalPx(0.0)]), 1.0).is_none()
        );
        assert!(sanitize_dash_intervals(&Dash::new([LogicalPx(4.0)]), 0.0).is_none());

        // Odd-length interval list is doubled to an even-length dash/gap cycle and scaled.
        let (intervals, offset) = sanitize_dash_intervals(
            &Dash::new([LogicalPx(4.0), LogicalPx(2.0), LogicalPx(1.0)]).offset(LogicalPx(3.0)),
            2.0,
        )
        .expect("valid dash");
        assert_eq!(intervals, vec![8.0, 4.0, 2.0, 8.0, 4.0, 2.0]);
        assert!((offset - 6.0).abs() < 1e-4);

        // Box outline emits a single EvenOdd ring expanded by offset + width.
        let rect = Bounds::new(
            LogicalPx(10.0),
            LogicalPx(10.0),
            LogicalPx(40.0),
            LogicalPx(20.0),
        );
        let outline = Outline::new(LogicalPx(3.0), Color::GREEN).offset(LogicalPx(2.0));
        let mut target = RecordingBorderTarget::default();
        emit_box_outline(
            rect,
            CornerRadius::all(LogicalPx(6.0)),
            outline,
            1.0,
            &mut target,
        );
        assert_eq!(target.shapes.len(), 1);
        assert_eq!(target.shapes[0].rule, Some(BorderFillRule::EvenOdd));
        let expanded = Bounds::new(
            LogicalPx(5.0),
            LogicalPx(5.0),
            LogicalPx(50.0),
            LogicalPx(30.0),
        );
        assert_all_points_within(expanded, &target.shapes[0].points);
    }
}

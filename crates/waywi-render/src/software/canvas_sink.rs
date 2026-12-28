//! `tiny-skia` implementation of [`waywi_ui::traits::CanvasSink`] for software procedural canvas
//! rasterization.

use waywi_core::geometry::{Affine2D, Bounds, LogicalPx, LogicalSize};
use waywi_ui::canvas::PathOp;
use waywi_ui::style::{BlendMode, Color, CornerRadius, Fill, StrokeStyle};
#[cfg(feature = "renderer-software")]
use waywi_ui::style::{LineCap, LineJoin};
use waywi_ui::traits::CanvasSink;

#[cfg(feature = "renderer-software")]
use super::path::{build_rounded_rect_path, build_skia_fill_paint, to_tiny_skia_path_ops};

#[cfg(feature = "renderer-software")]
fn to_skia_blend_mode(mode: BlendMode) -> tiny_skia::BlendMode {
    match mode {
        BlendMode::SourceIn => tiny_skia::BlendMode::SourceIn,
        BlendMode::SourceOut => tiny_skia::BlendMode::SourceOut,
        BlendMode::SourceAtop => tiny_skia::BlendMode::SourceAtop,
        BlendMode::DestinationOver => tiny_skia::BlendMode::DestinationOver,
        BlendMode::DestinationIn => tiny_skia::BlendMode::DestinationIn,
        BlendMode::DestinationOut => tiny_skia::BlendMode::DestinationOut,
        BlendMode::DestinationAtop => tiny_skia::BlendMode::DestinationAtop,
        BlendMode::Lighter => tiny_skia::BlendMode::Plus,
        BlendMode::Copy => tiny_skia::BlendMode::Source,
        BlendMode::Xor => tiny_skia::BlendMode::Xor,
        _ => tiny_skia::BlendMode::SourceOver,
    }
}

#[cfg(feature = "renderer-software")]
fn build_skia_stroke(style: &StrokeStyle, scale: f32) -> tiny_skia::Stroke {
    let line_cap = match style.cap {
        LineCap::Butt => tiny_skia::LineCap::Butt,
        LineCap::Round => tiny_skia::LineCap::Round,
        LineCap::Square => tiny_skia::LineCap::Square,
    };
    let line_join = match style.join {
        LineJoin::Miter => tiny_skia::LineJoin::Miter,
        LineJoin::Round => tiny_skia::LineJoin::Round,
        LineJoin::Bevel => tiny_skia::LineJoin::Bevel,
    };
    let dash = style.dash.as_ref().and_then(|d| {
        if d.intervals.is_empty() {
            return None;
        }
        let mut intervals: Vec<f32> = d.intervals.iter().map(|v| v.0.max(0.0)).collect();
        if !intervals.len().is_multiple_of(2) {
            let copy = intervals.clone();
            intervals.extend(copy);
        }
        tiny_skia::StrokeDash::new(intervals, d.offset.0)
    });
    tiny_skia::Stroke {
        width: style.width.0.max(0.5 / scale.max(0.1)),
        miter_limit: style.miter_limit.max(1.0),
        line_cap,
        line_join,
        dash,
    }
}

#[cfg(feature = "renderer-software")]
#[derive(Clone)]
struct SavedCanvasState {
    clip: Option<tiny_skia::Mask>,
    local_transform: tiny_skia::Transform,
    blend_mode: BlendMode,
}

pub(super) struct SoftwareCanvasSink<'a> {
    logical_size: LogicalSize,
    scale: f32,
    rgba_pixels: &'a mut [u8],
    width_px: u32,
    height_px: u32,
    #[cfg(feature = "renderer-software")]
    current_clip: Option<tiny_skia::Mask>,
    #[cfg(feature = "renderer-software")]
    local_transform: tiny_skia::Transform,
    #[cfg(feature = "renderer-software")]
    blend_mode: BlendMode,
    #[cfg(feature = "renderer-software")]
    state_stack: Vec<SavedCanvasState>,
}

impl<'a> SoftwareCanvasSink<'a> {
    pub(super) fn new(
        logical_size: LogicalSize,
        scale: f32,
        rgba_pixels: &'a mut [u8],
        width_px: u32,
        height_px: u32,
    ) -> Self {
        Self {
            logical_size,
            scale,
            rgba_pixels,
            width_px,
            height_px,
            #[cfg(feature = "renderer-software")]
            current_clip: None,
            #[cfg(feature = "renderer-software")]
            local_transform: tiny_skia::Transform::identity(),
            #[cfg(feature = "renderer-software")]
            blend_mode: BlendMode::SourceOver,
            #[cfg(feature = "renderer-software")]
            state_stack: Vec::new(),
        }
    }

    #[cfg(feature = "renderer-software")]
    #[inline]
    fn effective_transform(&self) -> tiny_skia::Transform {
        tiny_skia::Transform::from_scale(self.scale, self.scale).pre_concat(self.local_transform)
    }

    #[cfg(feature = "renderer-software")]
    fn build_canvas_paint(&self, fill: &Fill, rect: Bounds) -> Option<tiny_skia::Paint<'static>> {
        let mut paint = if let Fill::Solid(c) = fill
            && c.a == 0
            && self.blend_mode != BlendMode::SourceOver
        {
            let mut p = tiny_skia::Paint {
                anti_alias: true,
                ..Default::default()
            };
            p.set_color_rgba8(0, 0, 0, 0);
            p
        } else {
            build_skia_fill_paint(fill, rect, 1.0, 1.0)?
        };
        paint.blend_mode = to_skia_blend_mode(self.blend_mode);
        Some(paint)
    }

    #[cfg(feature = "renderer-software")]
    fn apply_clip_path(&mut self, path: &tiny_skia::Path) {
        if self.width_px == 0 || self.height_px == 0 {
            return;
        }
        let tf = self.effective_transform();
        match self.current_clip.as_mut() {
            Some(mask) => {
                mask.intersect_path(path, tiny_skia::FillRule::Winding, true, tf);
            }
            None => {
                if let Some(mut mask) = tiny_skia::Mask::new(self.width_px, self.height_px) {
                    mask.fill_path(path, tiny_skia::FillRule::Winding, true, tf);
                    self.current_clip = Some(mask);
                }
            }
        }
    }
}

impl CanvasSink for SoftwareCanvasSink<'_> {
    fn clear(&mut self, color: Color) {
        #[cfg(feature = "renderer-software")]
        if self.current_clip.is_some() {
            if let Some(mut pixmap) =
                tiny_skia::PixmapMut::from_bytes(self.rgba_pixels, self.width_px, self.height_px)
                && let Some(r) = tiny_skia::Rect::from_xywh(
                    0.0,
                    0.0,
                    self.logical_size.width.0,
                    self.logical_size.height.0,
                )
            {
                let mut paint = tiny_skia::Paint {
                    anti_alias: false,
                    blend_mode: tiny_skia::BlendMode::Source,
                    ..Default::default()
                };
                paint.set_color_rgba8(color.r, color.g, color.b, color.a);
                pixmap.fill_rect(
                    r,
                    &paint,
                    tiny_skia::Transform::from_scale(self.scale, self.scale),
                    self.current_clip.as_ref(),
                );
            }
            return;
        }
        let pm = color.to_premultiplied_rgba();
        for chunk in self.rgba_pixels.as_chunks_mut::<4>().0 {
            chunk.copy_from_slice(&pm);
        }
    }

    fn save(&mut self) {
        #[cfg(feature = "renderer-software")]
        {
            self.state_stack.push(SavedCanvasState {
                clip: self.current_clip.clone(),
                local_transform: self.local_transform,
                blend_mode: self.blend_mode,
            });
        }
    }

    fn restore(&mut self) {
        #[cfg(feature = "renderer-software")]
        if let Some(prev) = self.state_stack.pop() {
            self.current_clip = prev.clip;
            self.local_transform = prev.local_transform;
            self.blend_mode = prev.blend_mode;
        }
    }

    fn clip_rect(&mut self, rect: Bounds) {
        #[cfg(feature = "renderer-software")]
        if let Some(r) = tiny_skia::Rect::from_xywh(rect.x.0, rect.y.0, rect.width.0, rect.height.0)
        {
            let path = tiny_skia::PathBuilder::from_rect(r);
            self.apply_clip_path(&path);
        }
        #[cfg(not(feature = "renderer-software"))]
        // No-op when `renderer-software` is disabled.
        let _unused = (
            rect,
            self.scale,
            self.width_px,
            self.height_px,
            self.logical_size,
        );
    }

    fn clip_rounded_rect(&mut self, rect: Bounds, radius: CornerRadius) {
        #[cfg(feature = "renderer-software")]
        if let Some(path) = build_rounded_rect_path(rect, radius, 1.0) {
            self.apply_clip_path(&path);
        }
        #[cfg(not(feature = "renderer-software"))]
        // No-op when `renderer-software` is disabled.
        let _unused = (rect, radius);
    }

    fn clip_path(&mut self, ops: &[PathOp]) {
        #[cfg(feature = "renderer-software")]
        if let Some(path) = to_tiny_skia_path_ops(ops, 1.0) {
            self.apply_clip_path(&path);
        }
        #[cfg(not(feature = "renderer-software"))]
        // No-op when `renderer-software` is disabled.
        let _unused = ops;
    }

    fn translate(&mut self, dx: LogicalPx, dy: LogicalPx) {
        #[cfg(feature = "renderer-software")]
        if dx.0.is_finite() && dy.0.is_finite() {
            self.local_transform = self
                .local_transform
                .pre_concat(tiny_skia::Transform::from_translate(dx.0, dy.0));
        }
        #[cfg(not(feature = "renderer-software"))]
        // No-op when `renderer-software` is disabled.
        let _unused = (dx, dy);
    }

    fn rotate(&mut self, radians: f32) {
        #[cfg(feature = "renderer-software")]
        if radians.is_finite() {
            let (sin, cos) = radians.sin_cos();
            let rot = tiny_skia::Transform::from_row(cos, sin, -sin, cos, 0.0, 0.0);
            self.local_transform = self.local_transform.pre_concat(rot);
        }
        #[cfg(not(feature = "renderer-software"))]
        // No-op when `renderer-software` is disabled.
        let _unused = radians;
    }

    fn scale(&mut self, sx: f32, sy: f32) {
        #[cfg(feature = "renderer-software")]
        if sx.is_finite() && sy.is_finite() {
            self.local_transform = self
                .local_transform
                .pre_concat(tiny_skia::Transform::from_scale(sx, sy));
        }
        #[cfg(not(feature = "renderer-software"))]
        // No-op when `renderer-software` is disabled.
        let _unused = (sx, sy);
    }

    fn concat_transform(&mut self, matrix: Affine2D) {
        #[cfg(feature = "renderer-software")]
        if matrix.a.is_finite()
            && matrix.b.is_finite()
            && matrix.c.is_finite()
            && matrix.d.is_finite()
            && matrix.tx.is_finite()
            && matrix.ty.is_finite()
        {
            let tf = tiny_skia::Transform::from_row(
                matrix.a, matrix.b, matrix.c, matrix.d, matrix.tx, matrix.ty,
            );
            self.local_transform = self.local_transform.pre_concat(tf);
        }
        #[cfg(not(feature = "renderer-software"))]
        // No-op when `renderer-software` is disabled.
        let _unused = matrix;
    }

    fn set_blend_mode(&mut self, mode: BlendMode) {
        #[cfg(feature = "renderer-software")]
        {
            self.blend_mode = mode;
        }
        #[cfg(not(feature = "renderer-software"))]
        // No-op when `renderer-software` is disabled.
        let _unused = mode;
    }

    fn fill_rect(&mut self, rect: Bounds, fill: &Fill) {
        #[cfg(feature = "renderer-software")]
        {
            let tf = self.effective_transform();
            if let Some(paint) = self.build_canvas_paint(fill, rect)
                && let Some(mut pixmap) = tiny_skia::PixmapMut::from_bytes(
                    self.rgba_pixels,
                    self.width_px,
                    self.height_px,
                )
                && let Some(r) =
                    tiny_skia::Rect::from_xywh(rect.x.0, rect.y.0, rect.width.0, rect.height.0)
            {
                pixmap.fill_rect(r, &paint, tf, self.current_clip.as_ref());
            }
        }
        #[cfg(not(feature = "renderer-software"))]
        // No-op when `renderer-software` is disabled.
        let _unused = (rect, fill);
    }

    fn fill_rounded_rect(&mut self, rect: Bounds, radius: CornerRadius, fill: &Fill) {
        #[cfg(feature = "renderer-software")]
        {
            let tf = self.effective_transform();
            if let Some(paint) = self.build_canvas_paint(fill, rect)
                && let Some(path) = build_rounded_rect_path(rect, radius, 1.0)
                && let Some(mut pixmap) = tiny_skia::PixmapMut::from_bytes(
                    self.rgba_pixels,
                    self.width_px,
                    self.height_px,
                )
            {
                pixmap.fill_path(
                    &path,
                    &paint,
                    tiny_skia::FillRule::Winding,
                    tf,
                    self.current_clip.as_ref(),
                );
            }
        }
        #[cfg(not(feature = "renderer-software"))]
        // No-op when `renderer-software` is disabled.
        let _unused = (rect, radius, fill);
    }

    fn stroke_rect(&mut self, rect: Bounds, style: &StrokeStyle, fill: &Fill) {
        #[cfg(feature = "renderer-software")]
        {
            let tf = self.effective_transform();
            if let Some(paint) = self.build_canvas_paint(fill, rect)
                && let Some(r) =
                    tiny_skia::Rect::from_xywh(rect.x.0, rect.y.0, rect.width.0, rect.height.0)
                && let Some(mut pixmap) = tiny_skia::PixmapMut::from_bytes(
                    self.rgba_pixels,
                    self.width_px,
                    self.height_px,
                )
            {
                let path = tiny_skia::PathBuilder::from_rect(r);
                let stroke = build_skia_stroke(style, self.scale);
                pixmap.stroke_path(&path, &paint, &stroke, tf, self.current_clip.as_ref());
            }
        }
        #[cfg(not(feature = "renderer-software"))]
        // No-op when `renderer-software` is disabled.
        let _unused = (rect, style, fill);
    }

    fn stroke_rounded_rect(
        &mut self,
        rect: Bounds,
        radius: CornerRadius,
        style: &StrokeStyle,
        fill: &Fill,
    ) {
        #[cfg(feature = "renderer-software")]
        {
            let tf = self.effective_transform();
            if let Some(paint) = self.build_canvas_paint(fill, rect)
                && let Some(path) = build_rounded_rect_path(rect, radius, 1.0)
                && let Some(mut pixmap) = tiny_skia::PixmapMut::from_bytes(
                    self.rgba_pixels,
                    self.width_px,
                    self.height_px,
                )
            {
                let stroke = build_skia_stroke(style, self.scale);
                pixmap.stroke_path(&path, &paint, &stroke, tf, self.current_clip.as_ref());
            }
        }
        #[cfg(not(feature = "renderer-software"))]
        // No-op when `renderer-software` is disabled.
        let _unused = (rect, radius, style, fill);
    }

    fn fill_circle(&mut self, cx: LogicalPx, cy: LogicalPx, radius: LogicalPx, fill: &Fill) {
        #[cfg(feature = "renderer-software")]
        {
            let r = radius.0.max(0.1);
            let circle_bounds = Bounds::new(
                LogicalPx(cx.0 - r),
                LogicalPx(cy.0 - r),
                LogicalPx(r * 2.0),
                LogicalPx(r * 2.0),
            );
            let tf = self.effective_transform();
            if let Some(paint) = self.build_canvas_paint(fill, circle_bounds)
                && let Some(path) = tiny_skia::PathBuilder::from_circle(cx.0, cy.0, r)
                && let Some(mut pixmap) = tiny_skia::PixmapMut::from_bytes(
                    self.rgba_pixels,
                    self.width_px,
                    self.height_px,
                )
            {
                pixmap.fill_path(
                    &path,
                    &paint,
                    tiny_skia::FillRule::Winding,
                    tf,
                    self.current_clip.as_ref(),
                );
            }
        }
        #[cfg(not(feature = "renderer-software"))]
        // No-op when `renderer-software` is disabled.
        let _unused = (cx, cy, radius, fill);
    }

    fn stroke_circle(
        &mut self,
        cx: LogicalPx,
        cy: LogicalPx,
        radius: LogicalPx,
        style: &StrokeStyle,
        fill: &Fill,
    ) {
        #[cfg(feature = "renderer-software")]
        {
            let r = radius.0.max(0.1);
            let circle_bounds = Bounds::new(
                LogicalPx(cx.0 - r),
                LogicalPx(cy.0 - r),
                LogicalPx(r * 2.0),
                LogicalPx(r * 2.0),
            );
            let tf = self.effective_transform();
            if let Some(paint) = self.build_canvas_paint(fill, circle_bounds)
                && let Some(path) = tiny_skia::PathBuilder::from_circle(cx.0, cy.0, r)
                && let Some(mut pixmap) = tiny_skia::PixmapMut::from_bytes(
                    self.rgba_pixels,
                    self.width_px,
                    self.height_px,
                )
            {
                let stroke = build_skia_stroke(style, self.scale);
                pixmap.stroke_path(&path, &paint, &stroke, tf, self.current_clip.as_ref());
            }
        }
        #[cfg(not(feature = "renderer-software"))]
        // No-op when `renderer-software` is disabled.
        let _unused = (cx, cy, radius, style, fill);
    }

    fn stroke_line(
        &mut self,
        x1: LogicalPx,
        y1: LogicalPx,
        x2: LogicalPx,
        y2: LogicalPx,
        style: &StrokeStyle,
        fill: &Fill,
    ) {
        #[cfg(feature = "renderer-software")]
        {
            let line_bounds = Bounds::new(
                LogicalPx(x1.0.min(x2.0)),
                LogicalPx(y1.0.min(y2.0)),
                LogicalPx((x2.0 - x1.0).abs().max(1.0)),
                LogicalPx((y2.0 - y1.0).abs().max(1.0)),
            );
            let ops = [PathOp::MoveTo(x1.0, y1.0), PathOp::LineTo(x2.0, y2.0)];
            let tf = self.effective_transform();
            if let Some(paint) = self.build_canvas_paint(fill, line_bounds)
                && let Some(path) = to_tiny_skia_path_ops(&ops, 1.0)
                && let Some(mut pixmap) = tiny_skia::PixmapMut::from_bytes(
                    self.rgba_pixels,
                    self.width_px,
                    self.height_px,
                )
            {
                let stroke = build_skia_stroke(style, self.scale);
                pixmap.stroke_path(&path, &paint, &stroke, tf, self.current_clip.as_ref());
            }
        }
        #[cfg(not(feature = "renderer-software"))]
        // No-op when `renderer-software` is disabled.
        let _unused = (x1, y1, x2, y2, style, fill);
    }

    fn fill_path(&mut self, ops: &[PathOp], fill: &Fill) {
        #[cfg(feature = "renderer-software")]
        {
            let canvas_bounds = Bounds::new(
                LogicalPx::ZERO,
                LogicalPx::ZERO,
                self.logical_size.width,
                self.logical_size.height,
            );
            let tf = self.effective_transform();
            if let Some(paint) = self.build_canvas_paint(fill, canvas_bounds)
                && let Some(path) = to_tiny_skia_path_ops(ops, 1.0)
                && let Some(mut pixmap) = tiny_skia::PixmapMut::from_bytes(
                    self.rgba_pixels,
                    self.width_px,
                    self.height_px,
                )
            {
                pixmap.fill_path(
                    &path,
                    &paint,
                    tiny_skia::FillRule::Winding,
                    tf,
                    self.current_clip.as_ref(),
                );
            }
        }
        #[cfg(not(feature = "renderer-software"))]
        // No-op when `renderer-software` is disabled.
        let _unused = (ops, fill);
    }

    fn stroke_path(&mut self, ops: &[PathOp], style: &StrokeStyle, fill: &Fill) {
        #[cfg(feature = "renderer-software")]
        {
            let canvas_bounds = Bounds::new(
                LogicalPx::ZERO,
                LogicalPx::ZERO,
                self.logical_size.width,
                self.logical_size.height,
            );
            let tf = self.effective_transform();
            if let Some(paint) = self.build_canvas_paint(fill, canvas_bounds)
                && let Some(path) = to_tiny_skia_path_ops(ops, 1.0)
                && let Some(mut pixmap) = tiny_skia::PixmapMut::from_bytes(
                    self.rgba_pixels,
                    self.width_px,
                    self.height_px,
                )
            {
                let stroke = build_skia_stroke(style, self.scale);
                pixmap.stroke_path(&path, &paint, &stroke, tf, self.current_clip.as_ref());
            }
        }
        #[cfg(not(feature = "renderer-software"))]
        // No-op when `renderer-software` is disabled.
        let _unused = (ops, style, fill);
    }
}

//! `tiny-skia` implementation of [`waywi_ui::traits::CanvasSink`] for software procedural canvas
//! rasterization (zero `unsafe`).

use waywi_core::geometry::{Bounds, LogicalPx, LogicalSize};
use waywi_ui::canvas::PathOp;
use waywi_ui::style::{Color, CornerRadius, Fill, StrokeStyle};
#[cfg(feature = "renderer-software")]
use waywi_ui::style::{LineCap, LineJoin};
use waywi_ui::traits::CanvasSink;

#[cfg(feature = "renderer-software")]
use super::path::{build_rounded_rect_path, build_skia_fill_paint, to_tiny_skia_path_ops};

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
        let mut scaled: Vec<f32> = d.intervals.iter().map(|v| (v.0 * scale).max(0.0)).collect();
        if !scaled.len().is_multiple_of(2) {
            let copy = scaled.clone();
            scaled.extend(copy);
        }
        tiny_skia::StrokeDash::new(scaled, d.offset.0 * scale)
    });
    tiny_skia::Stroke {
        width: (style.width.0 * scale).max(0.5),
        miter_limit: style.miter_limit.max(1.0),
        line_cap,
        line_join,
        dash,
    }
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
    clip_stack: Vec<Option<tiny_skia::Mask>>,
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
            clip_stack: Vec::new(),
        }
    }

    #[cfg(feature = "renderer-software")]
    fn apply_clip_path(&mut self, path: &tiny_skia::Path) {
        if self.width_px == 0 || self.height_px == 0 {
            return;
        }
        match self.current_clip.as_mut() {
            Some(mask) => {
                mask.intersect_path(
                    path,
                    tiny_skia::FillRule::Winding,
                    true,
                    tiny_skia::Transform::identity(),
                );
            }
            None => {
                if let Some(mut mask) = tiny_skia::Mask::new(self.width_px, self.height_px) {
                    mask.fill_path(
                        path,
                        tiny_skia::FillRule::Winding,
                        true,
                        tiny_skia::Transform::identity(),
                    );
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
            let fill = Fill::Solid(color);
            self.fill_rect(
                Bounds::new(
                    LogicalPx::ZERO,
                    LogicalPx::ZERO,
                    self.logical_size.width,
                    self.logical_size.height,
                ),
                &fill,
            );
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
            self.clip_stack.push(self.current_clip.clone());
        }
    }

    fn restore(&mut self) {
        #[cfg(feature = "renderer-software")]
        if let Some(prev) = self.clip_stack.pop() {
            self.current_clip = prev;
        }
    }

    fn clip_rect(&mut self, rect: Bounds) {
        #[cfg(feature = "renderer-software")]
        if let Some(r) = tiny_skia::Rect::from_xywh(
            rect.x.0 * self.scale,
            rect.y.0 * self.scale,
            rect.width.0 * self.scale,
            rect.height.0 * self.scale,
        ) {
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

    fn clip_path(&mut self, ops: &[PathOp]) {
        #[cfg(feature = "renderer-software")]
        if let Some(path) = to_tiny_skia_path_ops(ops, self.scale) {
            self.apply_clip_path(&path);
        }
        #[cfg(not(feature = "renderer-software"))]
        // No-op when `renderer-software` is disabled.
        let _unused = ops;
    }

    fn fill_rect(&mut self, rect: Bounds, fill: &Fill) {
        #[cfg(feature = "renderer-software")]
        if let Some(mut pixmap) =
            tiny_skia::PixmapMut::from_bytes(self.rgba_pixels, self.width_px, self.height_px)
            && let Some(r) = tiny_skia::Rect::from_xywh(
                rect.x.0 * self.scale,
                rect.y.0 * self.scale,
                rect.width.0 * self.scale,
                rect.height.0 * self.scale,
            )
            && let Some(paint) = build_skia_fill_paint(fill, rect, self.scale, 1.0)
        {
            pixmap.fill_rect(
                r,
                &paint,
                tiny_skia::Transform::identity(),
                self.current_clip.as_ref(),
            );
        }
        #[cfg(not(feature = "renderer-software"))]
        // No-op when `renderer-software` is disabled.
        let _unused = (rect, fill);
    }

    fn fill_rounded_rect(&mut self, rect: Bounds, radius: CornerRadius, fill: &Fill) {
        #[cfg(feature = "renderer-software")]
        if let Some(mut pixmap) =
            tiny_skia::PixmapMut::from_bytes(self.rgba_pixels, self.width_px, self.height_px)
            && let Some(path) = build_rounded_rect_path(rect, radius, self.scale)
            && let Some(paint) = build_skia_fill_paint(fill, rect, self.scale, 1.0)
        {
            pixmap.fill_path(
                &path,
                &paint,
                tiny_skia::FillRule::Winding,
                tiny_skia::Transform::identity(),
                self.current_clip.as_ref(),
            );
        }
        #[cfg(not(feature = "renderer-software"))]
        // No-op when `renderer-software` is disabled.
        let _unused = (rect, radius, fill);
    }

    fn stroke_rect(&mut self, rect: Bounds, style: &StrokeStyle, color: Color) {
        #[cfg(feature = "renderer-software")]
        if let Some(mut pixmap) =
            tiny_skia::PixmapMut::from_bytes(self.rgba_pixels, self.width_px, self.height_px)
            && let Some(r) = tiny_skia::Rect::from_xywh(
                rect.x.0 * self.scale,
                rect.y.0 * self.scale,
                rect.width.0 * self.scale,
                rect.height.0 * self.scale,
            )
        {
            let path = tiny_skia::PathBuilder::from_rect(r);
            let mut paint = tiny_skia::Paint::default();
            paint.set_color_rgba8(color.r, color.g, color.b, color.a);
            paint.anti_alias = true;
            let stroke = build_skia_stroke(style, self.scale);
            pixmap.stroke_path(
                &path,
                &paint,
                &stroke,
                tiny_skia::Transform::identity(),
                self.current_clip.as_ref(),
            );
        }
        #[cfg(not(feature = "renderer-software"))]
        // No-op when `renderer-software` is disabled.
        let _unused = (rect, style, color);
    }

    fn stroke_rounded_rect(
        &mut self,
        rect: Bounds,
        radius: CornerRadius,
        style: &StrokeStyle,
        color: Color,
    ) {
        #[cfg(feature = "renderer-software")]
        if let Some(mut pixmap) =
            tiny_skia::PixmapMut::from_bytes(self.rgba_pixels, self.width_px, self.height_px)
            && let Some(path) = build_rounded_rect_path(rect, radius, self.scale)
        {
            let mut paint = tiny_skia::Paint::default();
            paint.set_color_rgba8(color.r, color.g, color.b, color.a);
            paint.anti_alias = true;
            let stroke = build_skia_stroke(style, self.scale);
            pixmap.stroke_path(
                &path,
                &paint,
                &stroke,
                tiny_skia::Transform::identity(),
                self.current_clip.as_ref(),
            );
        }
        #[cfg(not(feature = "renderer-software"))]
        // No-op when `renderer-software` is disabled.
        let _unused = (rect, radius, style, color);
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
            if let Some(mut pixmap) =
                tiny_skia::PixmapMut::from_bytes(self.rgba_pixels, self.width_px, self.height_px)
                && let Some(path) = tiny_skia::PathBuilder::from_circle(
                    cx.0 * self.scale,
                    cy.0 * self.scale,
                    (radius.0 * self.scale).max(0.1),
                )
                && let Some(paint) = build_skia_fill_paint(fill, circle_bounds, self.scale, 1.0)
            {
                pixmap.fill_path(
                    &path,
                    &paint,
                    tiny_skia::FillRule::Winding,
                    tiny_skia::Transform::identity(),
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
        color: Color,
    ) {
        #[cfg(feature = "renderer-software")]
        if let Some(mut pixmap) =
            tiny_skia::PixmapMut::from_bytes(self.rgba_pixels, self.width_px, self.height_px)
            && let Some(path) = tiny_skia::PathBuilder::from_circle(
                cx.0 * self.scale,
                cy.0 * self.scale,
                (radius.0 * self.scale).max(0.1),
            )
        {
            let mut paint = tiny_skia::Paint::default();
            paint.set_color_rgba8(color.r, color.g, color.b, color.a);
            paint.anti_alias = true;
            let stroke = build_skia_stroke(style, self.scale);
            pixmap.stroke_path(
                &path,
                &paint,
                &stroke,
                tiny_skia::Transform::identity(),
                self.current_clip.as_ref(),
            );
        }
        #[cfg(not(feature = "renderer-software"))]
        // No-op when `renderer-software` is disabled.
        let _unused = (cx, cy, radius, style, color);
    }

    fn stroke_line(
        &mut self,
        x1: LogicalPx,
        y1: LogicalPx,
        x2: LogicalPx,
        y2: LogicalPx,
        style: &StrokeStyle,
        color: Color,
    ) {
        let ops = [PathOp::MoveTo(x1.0, y1.0), PathOp::LineTo(x2.0, y2.0)];
        self.stroke_path(&ops, style, color);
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
            if let Some(mut pixmap) =
                tiny_skia::PixmapMut::from_bytes(self.rgba_pixels, self.width_px, self.height_px)
                && let Some(path) = to_tiny_skia_path_ops(ops, self.scale)
                && let Some(paint) = build_skia_fill_paint(fill, canvas_bounds, self.scale, 1.0)
            {
                pixmap.fill_path(
                    &path,
                    &paint,
                    tiny_skia::FillRule::Winding,
                    tiny_skia::Transform::identity(),
                    self.current_clip.as_ref(),
                );
            }
        }
        #[cfg(not(feature = "renderer-software"))]
        // No-op when `renderer-software` is disabled.
        let _unused = (ops, fill);
    }

    fn stroke_path(&mut self, ops: &[PathOp], style: &StrokeStyle, color: Color) {
        #[cfg(feature = "renderer-software")]
        if let Some(mut pixmap) =
            tiny_skia::PixmapMut::from_bytes(self.rgba_pixels, self.width_px, self.height_px)
            && let Some(path) = to_tiny_skia_path_ops(ops, self.scale)
        {
            let mut paint = tiny_skia::Paint::default();
            paint.set_color_rgba8(color.r, color.g, color.b, color.a);
            paint.anti_alias = true;
            let stroke = build_skia_stroke(style, self.scale);
            pixmap.stroke_path(
                &path,
                &paint,
                &stroke,
                tiny_skia::Transform::identity(),
                self.current_clip.as_ref(),
            );
        }
        #[cfg(not(feature = "renderer-software"))]
        // No-op when `renderer-software` is disabled.
        let _unused = (ops, style, color);
    }
}

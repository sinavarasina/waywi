use std::any::TypeId;
use std::hash::{Hash, Hasher};

use crate::arena::FrameSharedFn;
use crate::geometry::{Bounds, LogicalPx, LogicalSize, Size};
use crate::input::CommonProps;
#[cfg(feature = "renderer-software")]
use crate::render::software::path::{
    build_rounded_rect_path, build_skia_fill_paint, to_tiny_skia_path,
};
use crate::render::style::{Color, CornerRadius, Fill, StrokeStyle};
#[cfg(feature = "renderer-software")]
use crate::render::style::{LineCap, LineJoin};

/// Vector path command recorded by [`PathBuilder`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PathOp {
    MoveTo(f32, f32),
    LineTo(f32, f32),
    QuadTo(f32, f32, f32, f32),
    CubicTo(f32, f32, f32, f32, f32, f32),
    Close,
}

/// Backend-agnostic 2D path builder for [`Painter`].
#[derive(Debug, Clone, Default)]
pub struct PathBuilder {
    pub(crate) ops: Vec<PathOp>,
}

impl PathBuilder {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn move_to(&mut self, x: LogicalPx, y: LogicalPx) -> &mut Self {
        self.ops.push(PathOp::MoveTo(x.0, y.0));
        self
    }

    pub fn line_to(&mut self, x: LogicalPx, y: LogicalPx) -> &mut Self {
        self.ops.push(PathOp::LineTo(x.0, y.0));
        self
    }

    pub fn quad_to(
        &mut self,
        cx: LogicalPx,
        cy: LogicalPx,
        x: LogicalPx,
        y: LogicalPx,
    ) -> &mut Self {
        self.ops.push(PathOp::QuadTo(cx.0, cy.0, x.0, y.0));
        self
    }

    pub fn cubic_to(
        &mut self,
        cx1: LogicalPx,
        cy1: LogicalPx,
        cx2: LogicalPx,
        cy2: LogicalPx,
        x: LogicalPx,
        y: LogicalPx,
    ) -> &mut Self {
        self.ops
            .push(PathOp::CubicTo(cx1.0, cy1.0, cx2.0, cy2.0, x.0, y.0));
        self
    }

    /// Appends a circular arc centered at `(cx, cy)` with `radius`, starting at `start_rad` and
    /// sweeping `sweep_rad` radians (positive = clockwise in Y-down screen coordinates).
    ///
    /// Decomposed into exact cubic Bezier segments (`<= PI / 2` per segment) so both software and
    /// GPU backends render identical geometry.
    pub fn arc(
        &mut self,
        cx: LogicalPx,
        cy: LogicalPx,
        radius: LogicalPx,
        start_rad: f32,
        sweep_rad: f32,
    ) -> &mut Self {
        let r = radius.0;
        if r <= 0.0 || !r.is_finite() || !start_rad.is_finite() || !sweep_rad.is_finite() {
            return self;
        }
        let clamped_sweep = sweep_rad.clamp(-std::f32::consts::TAU, std::f32::consts::TAU);
        if clamped_sweep.abs() < 1e-6 {
            return self;
        }
        let segments = ((clamped_sweep.abs() / std::f32::consts::FRAC_PI_2).ceil() as usize).max(1);
        let seg_angle = clamped_sweep / segments as f32;
        let k = (4.0 / 3.0) * (seg_angle * 0.25).tan();

        let sx = cx.0 + r * start_rad.cos();
        let sy = cy.0 + r * start_rad.sin();
        if self.ops.is_empty() || matches!(self.ops.last(), Some(PathOp::Close)) {
            self.ops.push(PathOp::MoveTo(sx, sy));
        } else {
            self.ops.push(PathOp::LineTo(sx, sy));
        }

        let mut theta = start_rad;
        for _ in 0..segments {
            let next_theta = theta + seg_angle;
            let (sin0, cos0) = theta.sin_cos();
            let (sin1, cos1) = next_theta.sin_cos();

            let x0 = cx.0 + r * cos0;
            let y0 = cy.0 + r * sin0;
            let x1 = cx.0 + r * cos1;
            let y1 = cy.0 + r * sin1;

            let c1x = x0 - k * r * sin0;
            let c1y = y0 + k * r * cos0;
            let c2x = x1 + k * r * sin1;
            let c2y = y1 - k * r * cos1;

            self.ops.push(PathOp::CubicTo(c1x, c1y, c2x, c2y, x1, y1));
            theta = next_theta;
        }
        self
    }

    pub fn close(&mut self) -> &mut Self {
        self.ops.push(PathOp::Close);
        self
    }
}

/// Backend-agnostic recorded vector command captured by [`Painter`] for GPU vector backends.
#[cfg(feature = "renderer-gpu")]
#[derive(Debug, Clone)]
pub(crate) enum CanvasOp {
    Clear(Color),
    Save,
    Restore,
    ClipRect(Bounds),
    ClipPath(Vec<PathOp>),
    FillRect(Bounds, Fill),
    FillRoundedRect(Bounds, CornerRadius, Fill),
    StrokeRect(Bounds, StrokeStyle, Color),
    StrokeRoundedRect(Bounds, CornerRadius, StrokeStyle, Color),
    FillCircle(LogicalPx, LogicalPx, LogicalPx, Fill),
    StrokeCircle(LogicalPx, LogicalPx, LogicalPx, StrokeStyle, Color),
    StrokeLine(
        LogicalPx,
        LogicalPx,
        LogicalPx,
        LogicalPx,
        StrokeStyle,
        Color,
    ),
    FillPath(Vec<PathOp>, Fill),
    StrokePath(Vec<PathOp>, StrokeStyle, Color),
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

/// Procedural 2D drawing context passed to [`Canvas`] draw closures.
pub struct Painter<'a> {
    pub(crate) logical_size: LogicalSize,
    #[cfg_attr(not(feature = "renderer-software"), allow(dead_code))]
    pub(crate) scale: f32,
    pub(crate) rgba_pixels: Option<&'a mut [u8]>,
    #[cfg(feature = "renderer-gpu")]
    pub(crate) recorded_ops: Option<Vec<CanvasOp>>,
    #[cfg_attr(not(feature = "renderer-software"), allow(dead_code))]
    pub(crate) width_px: u32,
    #[cfg_attr(not(feature = "renderer-software"), allow(dead_code))]
    pub(crate) height_px: u32,
    #[cfg(feature = "renderer-software")]
    current_clip: Option<tiny_skia::Mask>,
    #[cfg(feature = "renderer-software")]
    clip_stack: Vec<Option<tiny_skia::Mask>>,
}

impl<'a> Painter<'a> {
    pub(crate) fn new_pixels(
        logical_size: LogicalSize,
        scale: f32,
        rgba_pixels: &'a mut [u8],
        width_px: u32,
        height_px: u32,
    ) -> Self {
        Self {
            logical_size,
            scale,
            rgba_pixels: Some(rgba_pixels),
            #[cfg(feature = "renderer-gpu")]
            recorded_ops: None,
            width_px,
            height_px,
            #[cfg(feature = "renderer-software")]
            current_clip: None,
            #[cfg(feature = "renderer-software")]
            clip_stack: Vec::new(),
        }
    }

    #[cfg(feature = "renderer-gpu")]
    pub(crate) fn new_recorded(logical_size: LogicalSize, scale: f32) -> Self {
        Self {
            logical_size,
            scale,
            rgba_pixels: None,
            recorded_ops: Some(Vec::new()),
            width_px: 0,
            height_px: 0,
            #[cfg(feature = "renderer-software")]
            current_clip: None,
            #[cfg(feature = "renderer-software")]
            clip_stack: Vec::new(),
        }
    }

    #[cfg(feature = "renderer-gpu")]
    pub(crate) fn take_recorded_ops(&mut self) -> Vec<CanvasOp> {
        self.recorded_ops.take().unwrap_or_default()
    }

    #[must_use]
    pub fn size(&self) -> LogicalSize {
        self.logical_size
    }

    /// Saves the current clip state onto the painter stack (pair with [`Self::restore`]).
    pub fn save(&mut self) {
        #[cfg(feature = "renderer-gpu")]
        if let Some(ops) = &mut self.recorded_ops {
            ops.push(CanvasOp::Save);
            return;
        }
        #[cfg(feature = "renderer-software")]
        {
            self.clip_stack.push(self.current_clip.clone());
        }
    }

    /// Restores the most recently saved clip state from [`Self::save`].
    pub fn restore(&mut self) {
        #[cfg(feature = "renderer-gpu")]
        if let Some(ops) = &mut self.recorded_ops {
            ops.push(CanvasOp::Restore);
            return;
        }
        #[cfg(feature = "renderer-software")]
        if let Some(prev) = self.clip_stack.pop() {
            self.current_clip = prev;
        }
    }

    /// Intersects the active clip region with `rect`.
    pub fn clip_rect(&mut self, rect: Bounds) {
        #[cfg(feature = "renderer-gpu")]
        if let Some(ops) = &mut self.recorded_ops {
            ops.push(CanvasOp::ClipRect(rect));
            return;
        }
        #[cfg(feature = "renderer-software")]
        {
            if let Some(r) = tiny_skia::Rect::from_xywh(
                rect.x.0 * self.scale,
                rect.y.0 * self.scale,
                rect.width.0 * self.scale,
                rect.height.0 * self.scale,
            ) {
                let path = tiny_skia::PathBuilder::from_rect(r);
                self.apply_software_clip_path(&path);
            }
        }
        #[cfg(not(feature = "renderer-software"))]
        {
            let _ = rect;
        }
    }

    /// Intersects the active clip region with an arbitrary vector path.
    pub fn clip_path(&mut self, builder: &PathBuilder) {
        #[cfg(feature = "renderer-gpu")]
        if let Some(ops) = &mut self.recorded_ops {
            ops.push(CanvasOp::ClipPath(builder.ops.clone()));
            return;
        }
        #[cfg(feature = "renderer-software")]
        {
            if let Some(path) = to_tiny_skia_path(builder, self.scale) {
                self.apply_software_clip_path(&path);
            }
        }
        #[cfg(not(feature = "renderer-software"))]
        {
            let _ = builder;
        }
    }

    #[cfg(feature = "renderer-software")]
    fn apply_software_clip_path(&mut self, path: &tiny_skia::Path) {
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

    /// Clears the canvas buffer (or active clip region) to `color`.
    pub fn clear(&mut self, color: Color) {
        #[cfg(feature = "renderer-gpu")]
        if let Some(ops) = &mut self.recorded_ops {
            ops.push(CanvasOp::Clear(color));
            return;
        }
        #[cfg(feature = "renderer-software")]
        if self.current_clip.is_some() {
            self.fill_rect(
                Bounds::new(
                    LogicalPx::ZERO,
                    LogicalPx::ZERO,
                    self.logical_size.width,
                    self.logical_size.height,
                ),
                color,
            );
            return;
        }
        if let Some(pixels) = &mut self.rgba_pixels {
            let pm = color.to_premultiplied_rgba();
            for chunk in pixels.as_chunks_mut::<4>().0 {
                chunk.copy_from_slice(&pm);
            }
        }
    }

    pub fn fill_rect(&mut self, rect: Bounds, fill: impl Into<Fill>) {
        let fill = fill.into();
        #[cfg(feature = "renderer-gpu")]
        if let Some(ops) = &mut self.recorded_ops {
            ops.push(CanvasOp::FillRect(rect, fill));
            return;
        }
        #[cfg(feature = "renderer-software")]
        {
            if let Some(pixels) = &mut self.rgba_pixels
                && let Some(mut pixmap) =
                    tiny_skia::PixmapMut::from_bytes(pixels, self.width_px, self.height_px)
                && let Some(r) = tiny_skia::Rect::from_xywh(
                    rect.x.0 * self.scale,
                    rect.y.0 * self.scale,
                    rect.width.0 * self.scale,
                    rect.height.0 * self.scale,
                )
                && let Some(paint) = build_skia_fill_paint(&fill, rect, self.scale, 1.0)
            {
                pixmap.fill_rect(
                    r,
                    &paint,
                    tiny_skia::Transform::identity(),
                    self.current_clip.as_ref(),
                );
            }
        }
        #[cfg(not(feature = "renderer-software"))]
        {
            let _ = (rect, fill);
        }
    }

    pub fn fill_rounded_rect(&mut self, rect: Bounds, radius: CornerRadius, fill: impl Into<Fill>) {
        let fill = fill.into();
        #[cfg(feature = "renderer-gpu")]
        if let Some(ops) = &mut self.recorded_ops {
            ops.push(CanvasOp::FillRoundedRect(rect, radius, fill));
            return;
        }
        #[cfg(feature = "renderer-software")]
        {
            if let Some(pixels) = &mut self.rgba_pixels
                && let Some(mut pixmap) =
                    tiny_skia::PixmapMut::from_bytes(pixels, self.width_px, self.height_px)
                && let Some(path) = build_rounded_rect_path(rect, radius, self.scale)
                && let Some(paint) = build_skia_fill_paint(&fill, rect, self.scale, 1.0)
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
        {
            let _ = (rect, radius, fill);
        }
    }

    pub fn stroke_rect(&mut self, rect: Bounds, width: LogicalPx, color: Color) {
        self.stroke_rect_with(rect, &StrokeStyle::new(width), color);
    }

    pub fn stroke_rect_with(&mut self, rect: Bounds, style: &StrokeStyle, color: Color) {
        #[cfg(feature = "renderer-gpu")]
        if let Some(ops) = &mut self.recorded_ops {
            ops.push(CanvasOp::StrokeRect(rect, style.clone(), color));
            return;
        }
        #[cfg(feature = "renderer-software")]
        {
            if let Some(pixels) = &mut self.rgba_pixels
                && let Some(mut pixmap) =
                    tiny_skia::PixmapMut::from_bytes(pixels, self.width_px, self.height_px)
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
        }
        #[cfg(not(feature = "renderer-software"))]
        {
            let _ = (rect, style, color);
        }
    }

    pub fn stroke_rounded_rect(
        &mut self,
        rect: Bounds,
        radius: CornerRadius,
        width: LogicalPx,
        color: Color,
    ) {
        self.stroke_rounded_rect_with(rect, radius, &StrokeStyle::new(width), color);
    }

    pub fn stroke_rounded_rect_with(
        &mut self,
        rect: Bounds,
        radius: CornerRadius,
        style: &StrokeStyle,
        color: Color,
    ) {
        #[cfg(feature = "renderer-gpu")]
        if let Some(ops) = &mut self.recorded_ops {
            ops.push(CanvasOp::StrokeRoundedRect(
                rect,
                radius,
                style.clone(),
                color,
            ));
            return;
        }
        #[cfg(feature = "renderer-software")]
        {
            if let Some(pixels) = &mut self.rgba_pixels
                && let Some(mut pixmap) =
                    tiny_skia::PixmapMut::from_bytes(pixels, self.width_px, self.height_px)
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
        }
        #[cfg(not(feature = "renderer-software"))]
        {
            let _ = (rect, radius, style, color);
        }
    }

    pub fn fill_circle(
        &mut self,
        cx: LogicalPx,
        cy: LogicalPx,
        radius: LogicalPx,
        fill: impl Into<Fill>,
    ) {
        let fill = fill.into();
        #[cfg(feature = "renderer-gpu")]
        if let Some(ops) = &mut self.recorded_ops {
            ops.push(CanvasOp::FillCircle(cx, cy, radius, fill));
            return;
        }
        #[cfg(feature = "renderer-software")]
        {
            let r = radius.0.max(0.1);
            let circle_bounds = Bounds::new(
                LogicalPx(cx.0 - r),
                LogicalPx(cy.0 - r),
                LogicalPx(r * 2.0),
                LogicalPx(r * 2.0),
            );
            if let Some(pixels) = &mut self.rgba_pixels
                && let Some(mut pixmap) =
                    tiny_skia::PixmapMut::from_bytes(pixels, self.width_px, self.height_px)
                && let Some(path) = tiny_skia::PathBuilder::from_circle(
                    cx.0 * self.scale,
                    cy.0 * self.scale,
                    (radius.0 * self.scale).max(0.1),
                )
                && let Some(paint) = build_skia_fill_paint(&fill, circle_bounds, self.scale, 1.0)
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
        {
            let _ = (cx, cy, radius, fill);
        }
    }

    pub fn stroke_circle(
        &mut self,
        cx: LogicalPx,
        cy: LogicalPx,
        radius: LogicalPx,
        width: LogicalPx,
        color: Color,
    ) {
        self.stroke_circle_with(cx, cy, radius, &StrokeStyle::new(width), color);
    }

    pub fn stroke_circle_with(
        &mut self,
        cx: LogicalPx,
        cy: LogicalPx,
        radius: LogicalPx,
        style: &StrokeStyle,
        color: Color,
    ) {
        #[cfg(feature = "renderer-gpu")]
        if let Some(ops) = &mut self.recorded_ops {
            ops.push(CanvasOp::StrokeCircle(cx, cy, radius, style.clone(), color));
            return;
        }
        #[cfg(feature = "renderer-software")]
        {
            if let Some(pixels) = &mut self.rgba_pixels
                && let Some(mut pixmap) =
                    tiny_skia::PixmapMut::from_bytes(pixels, self.width_px, self.height_px)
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
        }
        #[cfg(not(feature = "renderer-software"))]
        {
            let _ = (cx, cy, radius, style, color);
        }
    }

    /// Strokes a circular arc centered at `(cx, cy)` with `radius`, `start_rad`, `sweep_rad`, and
    /// `style` (ideal for radial progress rings, meters, and gauges).
    #[allow(clippy::too_many_arguments)]
    pub fn arc(
        &mut self,
        cx: LogicalPx,
        cy: LogicalPx,
        radius: LogicalPx,
        start_rad: f32,
        sweep_rad: f32,
        style: &StrokeStyle,
        color: Color,
    ) {
        let mut pb = PathBuilder::new();
        pb.arc(cx, cy, radius, start_rad, sweep_rad);
        self.stroke_path_with(&pb, style, color);
    }

    pub fn stroke_line(
        &mut self,
        x1: LogicalPx,
        y1: LogicalPx,
        x2: LogicalPx,
        y2: LogicalPx,
        width: LogicalPx,
        color: Color,
    ) {
        self.stroke_line_with(x1, y1, x2, y2, &StrokeStyle::new(width), color);
    }

    pub fn stroke_line_with(
        &mut self,
        x1: LogicalPx,
        y1: LogicalPx,
        x2: LogicalPx,
        y2: LogicalPx,
        style: &StrokeStyle,
        color: Color,
    ) {
        #[cfg(feature = "renderer-gpu")]
        if let Some(ops) = &mut self.recorded_ops {
            ops.push(CanvasOp::StrokeLine(x1, y1, x2, y2, style.clone(), color));
            return;
        }
        let mut pb = PathBuilder::new();
        pb.move_to(x1, y1).line_to(x2, y2);
        self.stroke_path_with(&pb, style, color);
    }

    pub fn fill_path(&mut self, builder: &PathBuilder, fill: impl Into<Fill>) {
        let fill = fill.into();
        #[cfg(feature = "renderer-gpu")]
        if let Some(ops) = &mut self.recorded_ops {
            ops.push(CanvasOp::FillPath(builder.ops.clone(), fill));
            return;
        }
        #[cfg(feature = "renderer-software")]
        {
            let canvas_bounds = Bounds::new(
                LogicalPx::ZERO,
                LogicalPx::ZERO,
                self.logical_size.width,
                self.logical_size.height,
            );
            if let Some(pixels) = &mut self.rgba_pixels
                && let Some(mut pixmap) =
                    tiny_skia::PixmapMut::from_bytes(pixels, self.width_px, self.height_px)
                && let Some(path) = to_tiny_skia_path(builder, self.scale)
                && let Some(paint) = build_skia_fill_paint(&fill, canvas_bounds, self.scale, 1.0)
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
        {
            let _ = (builder, fill);
        }
    }

    pub fn stroke_path(&mut self, builder: &PathBuilder, width: LogicalPx, color: Color) {
        self.stroke_path_with(builder, &StrokeStyle::new(width), color);
    }

    pub fn stroke_path_with(&mut self, builder: &PathBuilder, style: &StrokeStyle, color: Color) {
        #[cfg(feature = "renderer-gpu")]
        if let Some(ops) = &mut self.recorded_ops {
            ops.push(CanvasOp::StrokePath(
                builder.ops.clone(),
                style.clone(),
                color,
            ));
            return;
        }
        #[cfg(feature = "renderer-software")]
        {
            if let Some(pixels) = &mut self.rgba_pixels
                && let Some(mut pixmap) =
                    tiny_skia::PixmapMut::from_bytes(pixels, self.width_px, self.height_px)
                && let Some(path) = to_tiny_skia_path(builder, self.scale)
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
        }
        #[cfg(not(feature = "renderer-software"))]
        {
            let _ = (builder, style, color);
        }
    }
}

/// Procedural drawing boundary isolating imperative 2D commands from `view`.
#[must_use]
#[derive(Clone)]
pub struct Canvas<M = ()> {
    pub(crate) common: CommonProps<M>,
    pub(crate) cache_key: Option<u64>,
    pub(crate) draw: FrameSharedFn<*mut Painter<'static>, ()>,
}

impl<M: 'static> Canvas<M> {
    /// Creates an uncached procedural `Canvas` element with explicit `size` and draw closure.
    ///
    /// Use [`Self::cache_key`] for static or dependency-keyed drawings whose rasterized pixmap /
    /// vector commands should be cached across frames.
    pub fn new<F>(size: impl Into<Size>, draw: F) -> Self
    where
        F: Fn(&mut Painter<'_>) + 'static,
    {
        let mut common = CommonProps::default();
        common.layout.size = size.into();

        let erased = FrameSharedFn::new(move |painter_ptr: *mut Painter<'static>| {
            // SAFETY: Caller guarantees `painter_ptr` points to a valid `Painter` exclusively
            // for the synchronous duration of this call.
            let painter = unsafe { &mut *painter_ptr };
            draw(painter);
        });

        Self {
            common,
            cache_key: None,
            draw: erased,
        }
    }

    /// Enables intermediate caching keyed by `key` so `draw` only re-executes when `key`, size,
    /// or scale changes.
    pub fn cache_key<K: Hash + 'static>(mut self, key: K) -> Self {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        TypeId::of::<K>().hash(&mut hasher);
        key.hash(&mut hasher);
        self.cache_key = Some(hasher.finish());
        self
    }

    pub fn map<N: 'static, F>(self, f: F) -> Canvas<N>
    where
        F: Fn(M) -> N + 'static,
    {
        let mapper = FrameSharedFn::new(f);
        self.map_with(&mapper)
    }

    pub(crate) fn map_with<N: 'static>(self, mapper: &FrameSharedFn<M, N>) -> Canvas<N> {
        Canvas {
            common: self.common.map_with(mapper),
            cache_key: self.cache_key,
            draw: self.draw,
        }
    }
}

impl<M> crate::input::SealedElement<M> for Canvas<M> {
    #[inline]
    fn common_props_mut(&mut self) -> &mut CommonProps<M> {
        &mut self.common
    }
}

impl<M: 'static> crate::input::ElementProps<M> for Canvas<M> {}

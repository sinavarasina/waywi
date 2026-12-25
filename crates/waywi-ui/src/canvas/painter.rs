use waywi_core::color::Color;
use waywi_core::geometry::{Bounds, LogicalPx, LogicalSize, Point};

use crate::style::{CornerRadius, Fill, StrokeStyle};
use crate::traits::CanvasSink;

use super::path::PathBuilder;

/// Procedural 2D drawing context passed to [`Canvas`](super::Canvas) draw closures.
///
/// Delegates every drawing command directly to a backend-provided [`CanvasSink`], decoupling
/// `waywi-ui` from `tiny-skia` and GPU vector renderers.
pub struct Painter<'a> {
    logical_size: LogicalSize,
    sink: &'a mut dyn CanvasSink,
}

impl std::fmt::Debug for Painter<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Painter")
            .field("logical_size", &self.logical_size)
            .finish_non_exhaustive()
    }
}

impl<'a> Painter<'a> {
    /// Creates a [`Painter`] driving `sink` across `logical_size`.
    pub fn new(logical_size: LogicalSize, sink: &'a mut dyn CanvasSink) -> Self {
        Self { logical_size, sink }
    }

    #[inline]
    #[must_use]
    pub fn size(&self) -> LogicalSize {
        self.logical_size
    }

    /// Saves the current clip state onto the painter stack (pair with [`Self::restore`]).
    pub fn save(&mut self) {
        self.sink.save();
    }

    /// Restores the most recently saved clip state from [`Self::save`].
    pub fn restore(&mut self) {
        self.sink.restore();
    }

    /// Intersects the active clip region with `rect`.
    pub fn clip_rect(&mut self, rect: Bounds) {
        self.sink.clip_rect(rect);
    }

    /// Intersects the active clip region with an arbitrary vector path.
    pub fn clip_path(&mut self, builder: &PathBuilder) {
        self.sink.clip_path(builder.ops());
    }

    /// Clears the canvas buffer (or active clip region) to `color`.
    pub fn clear(&mut self, color: Color) {
        self.sink.clear(color);
    }

    pub fn fill_rect(&mut self, rect: Bounds, fill: impl Into<Fill>) {
        let fill = fill.into();
        self.sink.fill_rect(rect, &fill);
    }

    pub fn fill_rounded_rect(&mut self, rect: Bounds, radius: CornerRadius, fill: impl Into<Fill>) {
        let fill = fill.into();
        self.sink.fill_rounded_rect(rect, radius, &fill);
    }

    pub fn stroke_rect(&mut self, rect: Bounds, width: LogicalPx, color: Color) {
        self.stroke_rect_with(rect, &StrokeStyle::new(width), color);
    }

    pub fn stroke_rect_with(&mut self, rect: Bounds, style: &StrokeStyle, color: Color) {
        self.sink.stroke_rect(rect, style, color);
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
        self.sink.stroke_rounded_rect(rect, radius, style, color);
    }

    pub fn fill_circle(
        &mut self,
        cx: LogicalPx,
        cy: LogicalPx,
        radius: LogicalPx,
        fill: impl Into<Fill>,
    ) {
        let fill = fill.into();
        self.sink.fill_circle(cx, cy, radius, &fill);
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
        self.sink.stroke_circle(cx, cy, radius, style, color);
    }

    /// Strokes a circular arc centered at `center` with `radius`, `start_rad`, `sweep_rad`, and
    /// `style`.
    pub fn arc(
        &mut self,
        center: Point,
        radius: LogicalPx,
        start_rad: f32,
        sweep_rad: f32,
        style: &StrokeStyle,
        color: Color,
    ) {
        let mut pb = PathBuilder::new();
        pb.arc(center.x, center.y, radius, start_rad, sweep_rad);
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
        self.sink.stroke_line(x1, y1, x2, y2, style, color);
    }

    pub fn fill_path(&mut self, builder: &PathBuilder, fill: impl Into<Fill>) {
        let fill = fill.into();
        self.sink.fill_path(builder.ops(), &fill);
    }

    pub fn stroke_path(&mut self, builder: &PathBuilder, width: LogicalPx, color: Color) {
        self.stroke_path_with(builder, &StrokeStyle::new(width), color);
    }

    pub fn stroke_path_with(&mut self, builder: &PathBuilder, style: &StrokeStyle, color: Color) {
        self.sink.stroke_path(builder.ops(), style, color);
    }
}

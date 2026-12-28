//! Narrow backend-decoupling traits implemented by Layer 2 (`waywi-render`) and consumed by
//! Layer 1 (`waywi-ui`) during layout measurement and procedural canvas painting.

use waywi_core::asset::AssetId;
use waywi_core::color::Color;
use waywi_core::geometry::{Affine2D, Bounds, LogicalPx, LogicalSize, ScaleFactor};
use waywi_core::shared_str::SharedStr;

use crate::canvas::PathOp;
use crate::input::NodeId;
use crate::style::{BlendMode, CornerRadius, Fill, StrokeStyle};
use crate::text::{Font, TextAlign, TextBoundsMode, TextOverflow, TextSpan};

/// Immutable text measurement parameters passed to [`TextMeasurer::measure_text`].
#[derive(Debug, Clone, Copy)]
pub struct TextMeasureStyle<'a> {
    pub font_size: LogicalPx,
    pub line_height_multiplier: f32,
    pub max_width: Option<LogicalPx>,
    pub font: &'a Font,
    pub align: TextAlign,
    pub bounds_mode: TextBoundsMode,
    pub overflow: TextOverflow,
    pub max_lines: Option<usize>,
    pub spans: Option<&'a [TextSpan]>,
    pub underline: bool,
    pub strikethrough: bool,
    pub letter_spacing: LogicalPx,
}

/// Narrow text layout measurement and canvas cache retirement contract implemented by renderers.
pub trait TextMeasurer {
    /// Measures wrapped/aligned text extents in logical coordinates for layout passes.
    fn measure_text(
        &mut self,
        content: &SharedStr,
        style: TextMeasureStyle<'_>,
        scale: ScaleFactor,
        frame_seq: u64,
    ) -> LogicalSize;

    /// Drops cached intermediate pixmaps/textures owned by retired canvas/text nodes.
    fn drop_canvas_cache_for(&mut self, _node_ids: &[NodeId]) {}
}

/// Read-only decoded asset metadata contract consumed by the reconciler during Pass 1 & Pass 2.
pub trait AssetMetadata {
    /// Returns the monotonic revision number for `id` (`0` when unknown/unloaded).
    fn revision_of(&self, id: AssetId) -> u64;

    /// Returns the intrinsic pixel `(width, height)` of `id`, if loaded.
    fn dimensions_of(&self, id: AssetId) -> Option<(u32, u32)>;
}

/// Zero-dependency stub [`TextMeasurer`] for pure headless layout tests without a text shaper.
#[derive(Debug, Default, Clone, Copy)]
pub struct NullTextMeasurer;

impl TextMeasurer for NullTextMeasurer {
    fn measure_text(
        &mut self,
        content: &SharedStr,
        style: TextMeasureStyle<'_>,
        _scale: ScaleFactor,
        _frame_seq: u64,
    ) -> LogicalSize {
        let char_w = style.font_size.0 * 0.6;
        let line_h = style.font_size.0 * style.line_height_multiplier;
        let raw_w = content.chars().count() as f32 * char_w;
        let w = match style.max_width {
            Some(max_w) => raw_w.min(max_w.0.max(0.0)),
            None => raw_w,
        };
        LogicalSize::new(LogicalPx(w), LogicalPx(line_h.max(1.0)))
    }
}

/// Zero-dependency stub [`AssetMetadata`] for pure headless layout tests without an asset cache.
#[derive(Debug, Default, Clone, Copy)]
pub struct NullAssetMetadata;

impl AssetMetadata for NullAssetMetadata {
    fn revision_of(&self, _id: AssetId) -> u64 {
        0
    }

    fn dimensions_of(&self, _id: AssetId) -> Option<(u32, u32)> {
        None
    }
}

/// Backend-agnostic 2D vector drawing sink driven by [`Painter`](crate::canvas::Painter).
///
/// Implemented directly over `tiny-skia` by `SoftwareRenderer` and via command recording by
/// `GpuRenderer` in `waywi-render`.
pub trait CanvasSink {
    fn clear(&mut self, color: Color);
    fn save(&mut self);
    fn restore(&mut self);
    fn clip_rect(&mut self, rect: Bounds);
    fn clip_rounded_rect(&mut self, rect: Bounds, radius: CornerRadius);
    fn clip_path(&mut self, ops: &[PathOp]);
    fn translate(&mut self, dx: LogicalPx, dy: LogicalPx);
    fn rotate(&mut self, radians: f32);
    fn scale(&mut self, sx: f32, sy: f32);
    fn concat_transform(&mut self, matrix: Affine2D);
    fn set_blend_mode(&mut self, mode: BlendMode);
    fn fill_rect(&mut self, rect: Bounds, fill: &Fill);
    fn fill_rounded_rect(&mut self, rect: Bounds, radius: CornerRadius, fill: &Fill);
    fn stroke_rect(&mut self, rect: Bounds, style: &StrokeStyle, fill: &Fill);
    fn stroke_rounded_rect(
        &mut self,
        rect: Bounds,
        radius: CornerRadius,
        style: &StrokeStyle,
        fill: &Fill,
    );
    fn fill_circle(&mut self, cx: LogicalPx, cy: LogicalPx, radius: LogicalPx, fill: &Fill);
    fn stroke_circle(
        &mut self,
        cx: LogicalPx,
        cy: LogicalPx,
        radius: LogicalPx,
        style: &StrokeStyle,
        fill: &Fill,
    );
    fn stroke_line(
        &mut self,
        x1: LogicalPx,
        y1: LogicalPx,
        x2: LogicalPx,
        y2: LogicalPx,
        style: &StrokeStyle,
        fill: &Fill,
    );
    fn fill_path(&mut self, ops: &[PathOp], fill: &Fill);
    fn stroke_path(&mut self, ops: &[PathOp], style: &StrokeStyle, fill: &Fill);
}

/// Recorded backend-agnostic vector command captured by [`RecordingCanvasSink`].
#[derive(Debug, Clone, PartialEq)]
pub enum CanvasOp {
    Clear(Color),
    Save,
    Restore,
    ClipRect(Bounds),
    ClipRoundedRect(Bounds, CornerRadius),
    ClipPath(Vec<PathOp>),
    Translate(LogicalPx, LogicalPx),
    Rotate(f32),
    Scale(f32, f32),
    ConcatTransform(Affine2D),
    SetBlendMode(BlendMode),
    FillRect(Bounds, Fill),
    FillRoundedRect(Bounds, CornerRadius, Fill),
    StrokeRect(Bounds, StrokeStyle, Fill),
    StrokeRoundedRect(Bounds, CornerRadius, StrokeStyle, Fill),
    FillCircle(LogicalPx, LogicalPx, LogicalPx, Fill),
    StrokeCircle(LogicalPx, LogicalPx, LogicalPx, StrokeStyle, Fill),
    StrokeLine(
        LogicalPx,
        LogicalPx,
        LogicalPx,
        LogicalPx,
        StrokeStyle,
        Fill,
    ),
    FillPath(Vec<PathOp>, Fill),
    StrokePath(Vec<PathOp>, StrokeStyle, Fill),
}

/// Recording [`CanvasSink`] capturing vector operations into a `Vec<CanvasOp>` for GPU playback
/// or headless testing.
#[derive(Debug, Default, Clone)]
pub struct RecordingCanvasSink {
    ops: Vec<CanvasOp>,
}

impl RecordingCanvasSink {
    #[must_use]
    pub fn new() -> Self {
        Self { ops: Vec::new() }
    }

    #[must_use]
    pub fn into_ops(self) -> Vec<CanvasOp> {
        self.ops
    }

    #[must_use]
    pub fn ops(&self) -> &[CanvasOp] {
        &self.ops
    }
}

impl CanvasSink for RecordingCanvasSink {
    fn clear(&mut self, color: Color) {
        self.ops.push(CanvasOp::Clear(color));
    }

    fn save(&mut self) {
        self.ops.push(CanvasOp::Save);
    }

    fn restore(&mut self) {
        self.ops.push(CanvasOp::Restore);
    }

    fn clip_rect(&mut self, rect: Bounds) {
        self.ops.push(CanvasOp::ClipRect(rect));
    }

    fn clip_rounded_rect(&mut self, rect: Bounds, radius: CornerRadius) {
        self.ops.push(CanvasOp::ClipRoundedRect(rect, radius));
    }

    fn clip_path(&mut self, ops: &[PathOp]) {
        self.ops.push(CanvasOp::ClipPath(ops.to_vec()));
    }

    fn translate(&mut self, dx: LogicalPx, dy: LogicalPx) {
        self.ops.push(CanvasOp::Translate(dx, dy));
    }

    fn rotate(&mut self, radians: f32) {
        self.ops.push(CanvasOp::Rotate(radians));
    }

    fn scale(&mut self, sx: f32, sy: f32) {
        self.ops.push(CanvasOp::Scale(sx, sy));
    }

    fn concat_transform(&mut self, matrix: Affine2D) {
        self.ops.push(CanvasOp::ConcatTransform(matrix));
    }

    fn set_blend_mode(&mut self, mode: BlendMode) {
        self.ops.push(CanvasOp::SetBlendMode(mode));
    }

    fn fill_rect(&mut self, rect: Bounds, fill: &Fill) {
        self.ops.push(CanvasOp::FillRect(rect, fill.clone()));
    }

    fn fill_rounded_rect(&mut self, rect: Bounds, radius: CornerRadius, fill: &Fill) {
        self.ops
            .push(CanvasOp::FillRoundedRect(rect, radius, fill.clone()));
    }

    fn stroke_rect(&mut self, rect: Bounds, style: &StrokeStyle, fill: &Fill) {
        self.ops
            .push(CanvasOp::StrokeRect(rect, style.clone(), fill.clone()));
    }

    fn stroke_rounded_rect(
        &mut self,
        rect: Bounds,
        radius: CornerRadius,
        style: &StrokeStyle,
        fill: &Fill,
    ) {
        self.ops.push(CanvasOp::StrokeRoundedRect(
            rect,
            radius,
            style.clone(),
            fill.clone(),
        ));
    }

    fn fill_circle(&mut self, cx: LogicalPx, cy: LogicalPx, radius: LogicalPx, fill: &Fill) {
        self.ops
            .push(CanvasOp::FillCircle(cx, cy, radius, fill.clone()));
    }

    fn stroke_circle(
        &mut self,
        cx: LogicalPx,
        cy: LogicalPx,
        radius: LogicalPx,
        style: &StrokeStyle,
        fill: &Fill,
    ) {
        self.ops.push(CanvasOp::StrokeCircle(
            cx,
            cy,
            radius,
            style.clone(),
            fill.clone(),
        ));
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
        self.ops.push(CanvasOp::StrokeLine(
            x1,
            y1,
            x2,
            y2,
            style.clone(),
            fill.clone(),
        ));
    }

    fn fill_path(&mut self, ops: &[PathOp], fill: &Fill) {
        self.ops
            .push(CanvasOp::FillPath(ops.to_vec(), fill.clone()));
    }

    fn stroke_path(&mut self, ops: &[PathOp], style: &StrokeStyle, fill: &Fill) {
        self.ops.push(CanvasOp::StrokePath(
            ops.to_vec(),
            style.clone(),
            fill.clone(),
        ));
    }
}

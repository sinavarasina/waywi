//! Visual primitives, layout containers, procedural [`Canvas`], memoization, and
//! CPU/GPU rendering backends.

pub use waywi_render::backend;
pub use waywi_ui::canvas;
pub use waywi_ui::elements;
pub use waywi_ui::memo;
pub use waywi_ui::reconcile::retained;
pub use waywi_ui::style;
pub use waywi_ui::traits::{
    AssetMetadata, CanvasOp, CanvasSink, RecordingCanvasSink, TextMeasurer,
};

pub use backend::RendererPreference;
pub use canvas::{Canvas, Painter, PathBuilder, PathOp};
pub use elements::{
    Container, Element, IntoElement, canvas as canvas_el, column, container, grid, image,
    memo as memo_el, row, sprite, stack, text, wrap,
};
pub use style::{
    Align, BlendMode, Border, BorderSides, BoxDecorations, BoxShadow, BoxShadows, BoxStyle, Color,
    CornerRadius, Dash, Fill, GradientStop, Justify, LineCap, LineJoin, LinearGradient,
    NormalizedPoint, Oklab, Outline, RadialGradient, StrokeStyle,
};

pub(crate) use memo::{MemoStore, enter_memo_scope};
#[cfg(feature = "screencopy")]
pub(crate) use waywi_render::DmabufPresentParams;
pub(crate) use waywi_render::{
    ActiveRenderer, FrameScene, RenderBackend, WaylandPresentOutcome, WaylandPresentTarget,
};

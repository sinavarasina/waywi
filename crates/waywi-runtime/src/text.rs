//! Text primitives, typography options, cursor/selection metrics, and shaping engine.

pub use waywi_render::text::{TextCursorMetrics, TextLayoutOptions, TextSelectionMetrics};
#[cfg(feature = "text")]
pub(crate) use waywi_render::text::{TextEngine, measure_style_from_options};
pub use waywi_ui::text::element;
pub use waywi_ui::text::font;
pub use waywi_ui::text::{
    Font, FontStyle, FontWeight, SharedStr, Text, TextAlign, TextBoundsMode, TextOverflow,
    TextShadow, TextSpan,
};
pub use waywi_ui::traits::TextMeasureStyle;

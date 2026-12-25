//! Text layout options, cursor/selection metrics, and `cosmic-text` shaping/rasterization engine.

#[cfg(feature = "text")]
pub mod engine;
#[cfg(feature = "text")]
mod fonts;
#[cfg(feature = "text")]
mod raster;
#[cfg(feature = "text")]
mod shaping;

use waywi_core::geometry::{Bounds, LogicalPx, LogicalSize, ScaleFactor};
use waywi_ui::text::{Font, TextAlign, TextBoundsMode, TextOverflow};
#[cfg(feature = "text")]
use waywi_ui::traits::TextMeasureStyle;

#[cfg(feature = "text")]
pub use self::engine::{TextDrawParams, TextEngine, TextRasterTarget};

/// Measured layout bounds and visual cursor coordinates for shaped text.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TextCursorMetrics {
    /// Total bounding size of the shaped text in logical pixels.
    pub size: LogicalSize,
    /// Visual X offset of the queried byte index relative to the text origin, in logical pixels.
    pub cursor_x: LogicalPx,
    /// Visual Y offset of the line containing the cursor relative to the text origin, in logical pixels.
    pub cursor_y: LogicalPx,
    /// Line height of the cursor's line in logical pixels.
    pub line_height: LogicalPx,
}

/// Measured selection highlight rectangles for a UTF-8 byte range in shaped text.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TextSelectionMetrics {
    /// Total bounding size of the shaped text in logical pixels.
    pub size: LogicalSize,
    /// One logical rectangle per visual line intersecting the selection range.
    pub rects: Vec<Bounds>,
}

/// Optional typography parameters passed to text cursor, selection, and hit-test queries.
#[derive(Debug, Clone, PartialEq)]
pub struct TextLayoutOptions {
    pub font: Font,
    pub font_size: LogicalPx,
    pub line_height_multiplier: f32,
    pub max_width: Option<LogicalPx>,
    pub align: TextAlign,
    pub bounds_mode: TextBoundsMode,
    pub overflow: TextOverflow,
    pub max_lines: Option<usize>,
    pub letter_spacing: LogicalPx,
    pub scale: ScaleFactor,
}

impl Default for TextLayoutOptions {
    fn default() -> Self {
        Self {
            font: Font::default(),
            font_size: LogicalPx(14.0),
            line_height_multiplier: 1.25,
            max_width: None,
            align: TextAlign::Left,
            bounds_mode: TextBoundsMode::Typographic,
            overflow: TextOverflow::Clip,
            max_lines: None,
            letter_spacing: LogicalPx::ZERO,
            scale: ScaleFactor::ONE,
        }
    }
}

impl TextLayoutOptions {
    #[must_use]
    pub fn new(font: Font, font_size: LogicalPx) -> Self {
        Self {
            font,
            font_size,
            ..Self::default()
        }
    }

    #[must_use]
    pub fn line_height(mut self, multiplier: f32) -> Self {
        self.line_height_multiplier = multiplier.max(0.5);
        self
    }

    #[must_use]
    pub fn max_width(mut self, width: LogicalPx) -> Self {
        self.max_width = Some(width);
        self
    }

    #[must_use]
    pub fn no_max_width(mut self) -> Self {
        self.max_width = None;
        self
    }

    #[must_use]
    pub fn align(mut self, align: TextAlign) -> Self {
        self.align = align;
        self
    }

    #[must_use]
    pub fn bounds_mode(mut self, mode: TextBoundsMode) -> Self {
        self.bounds_mode = mode;
        self
    }

    #[must_use]
    pub fn overflow(mut self, overflow: TextOverflow) -> Self {
        self.overflow = overflow;
        self
    }

    #[must_use]
    pub fn ellipsis(mut self) -> Self {
        self.overflow = TextOverflow::EllipsisEnd;
        self
    }

    #[must_use]
    pub fn max_lines(mut self, lines: usize) -> Self {
        self.max_lines = Some(lines.max(1));
        self
    }

    #[must_use]
    pub fn no_max_lines(mut self) -> Self {
        self.max_lines = None;
        self
    }

    #[must_use]
    pub fn letter_spacing(mut self, spacing: LogicalPx) -> Self {
        self.letter_spacing = spacing;
        self
    }

    #[must_use]
    pub fn scale(mut self, scale: ScaleFactor) -> Self {
        self.scale = scale;
        self
    }
}

/// Converts [`TextLayoutOptions`] into a borrowed [`TextMeasureStyle`].
#[cfg(feature = "text")]
#[inline]
#[must_use]
pub fn measure_style_from_options(opts: &TextLayoutOptions) -> TextMeasureStyle<'_> {
    TextMeasureStyle {
        font_size: opts.font_size,
        line_height_multiplier: opts.line_height_multiplier,
        max_width: opts.max_width,
        font: &opts.font,
        align: opts.align,
        bounds_mode: opts.bounds_mode,
        overflow: opts.overflow,
        max_lines: opts.max_lines,
        spans: None,
        underline: false,
        strikethrough: false,
        letter_spacing: opts.letter_spacing,
    }
}

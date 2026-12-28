use waywi_core::color::Color;
use waywi_core::geometry::{Bounds, LogicalPx};
use waywi_core::shared_str::SharedStr;

/// Font weight selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum FontWeight {
    Thin,
    Light,
    #[default]
    Normal,
    Medium,
    SemiBold,
    Bold,
    ExtraBold,
}

impl FontWeight {
    #[must_use]
    pub const fn to_numeric(self) -> u16 {
        match self {
            Self::Thin => 100,
            Self::Light => 300,
            Self::Normal => 400,
            Self::Medium => 500,
            Self::SemiBold => 600,
            Self::Bold => 700,
            Self::ExtraBold => 800,
        }
    }
}

/// Font slant style.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum FontStyle {
    #[default]
    Normal,
    Italic,
}

/// Font descriptor for [`Text`](super::element::Text).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct Font {
    pub family: Option<SharedStr>,
    pub weight: FontWeight,
    pub style: FontStyle,
    pub monospace: bool,
    /// Enables OpenType tabular (fixed-width) numerals (`tnum`) when supported by the font.
    pub tabular_nums: bool,
}

impl Font {
    #[must_use]
    pub const fn sans() -> Self {
        Self {
            family: None,
            weight: FontWeight::Normal,
            style: FontStyle::Normal,
            monospace: false,
            tabular_nums: false,
        }
    }

    #[must_use]
    pub const fn monospace() -> Self {
        Self {
            family: None,
            weight: FontWeight::Normal,
            style: FontStyle::Normal,
            monospace: true,
            tabular_nums: false,
        }
    }

    #[must_use]
    pub fn family(family: impl Into<SharedStr>) -> Self {
        Self {
            family: Some(family.into()),
            ..Self::sans()
        }
    }

    #[must_use]
    pub const fn weight(mut self, weight: FontWeight) -> Self {
        self.weight = weight;
        self
    }

    #[must_use]
    pub const fn style(mut self, style: FontStyle) -> Self {
        self.style = style;
        self
    }

    /// Enables or disables OpenType tabular numerals (`tnum`) so changing digits keep constant
    /// horizontal advance widths in clocks, timers, and numeric telemetry readouts.
    #[must_use]
    pub const fn tabular_nums(mut self, enabled: bool) -> Self {
        self.tabular_nums = enabled;
        self
    }
}

/// Drop shadow rendered behind [`Text`](super::element::Text) glyphs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextShadow {
    pub offset_x: LogicalPx,
    pub offset_y: LogicalPx,
    pub blur_radius: LogicalPx,
    pub color: Color,
}

impl TextShadow {
    pub const NONE: Self = Self {
        offset_x: LogicalPx::ZERO,
        offset_y: LogicalPx::ZERO,
        blur_radius: LogicalPx::ZERO,
        color: Color::TRANSPARENT,
    };

    /// Creates a text drop shadow with `(offset_x, offset_y)`, `blur_radius`, and `color`.
    #[inline]
    #[must_use]
    pub const fn new(
        offset_x: LogicalPx,
        offset_y: LogicalPx,
        blur_radius: LogicalPx,
        color: Color,
    ) -> Self {
        Self {
            offset_x,
            offset_y,
            blur_radius,
            color,
        }
    }

    #[inline]
    #[must_use]
    pub fn is_visible(&self) -> bool {
        self.color.a > 0
            && self.offset_x.0.is_finite()
            && self.offset_y.0.is_finite()
            && self.blur_radius.0.is_finite()
            && (self.blur_radius.0 > 0.0 || self.offset_x.0 != 0.0 || self.offset_y.0 != 0.0)
    }

    /// Expands `bounds` to conservatively enclose the rendered text shadow (for dirty rects).
    #[must_use]
    pub fn expand_bounds(&self, bounds: Bounds) -> Bounds {
        if !self.is_visible() {
            return bounds;
        }
        // 3-pass separable box blur with radius `round(blur * 0.5)` spreads up to ~1.5 * blur.
        let pad = self.blur_radius.0.max(0.0) * 1.5 + 2.0;
        let sx = bounds.x.0 + self.offset_x.0 - pad;
        let sy = bounds.y.0 + self.offset_y.0 - pad;
        let sx2 = bounds.x.0 + bounds.width.0 + self.offset_x.0 + pad;
        let sy2 = bounds.y.0 + bounds.height.0 + self.offset_y.0 + pad;
        let min_x = bounds.x.0.min(sx);
        let min_y = bounds.y.0.min(sy);
        let max_x = (bounds.x.0 + bounds.width.0).max(sx2);
        let max_y = (bounds.y.0 + bounds.height.0).max(sy2);
        Bounds::new(
            LogicalPx(min_x),
            LogicalPx(min_y),
            LogicalPx((max_x - min_x).max(0.0)),
            LogicalPx((max_y - min_y).max(0.0)),
        )
    }
}

impl Default for TextShadow {
    fn default() -> Self {
        Self::NONE
    }
}

/// Horizontal text alignment within the text layout box.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
}

/// Bounding-box metric used to measure and position [`Text`](super::element::Text) elements.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TextBoundsMode {
    /// Standard typographic advance width and line-height box (default).
    #[default]
    Typographic,
    /// Tight actual glyph ink bounding box measured from rasterized glyph extents.
    Optical,
}

/// Overflow truncation behavior when shaped text exceeds its layout width or `max_lines` limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TextOverflow {
    /// Wrap or clip text without inserting an ellipsis (default).
    #[default]
    Clip,
    /// Truncate the start of the final visible line with an ellipsis (`…end`).
    EllipsisStart,
    /// Truncate the middle of the final visible line with an ellipsis (`sta…end`).
    EllipsisMiddle,
    /// Truncate the end of the final visible line with an ellipsis (`start…`).
    EllipsisEnd,
}

/// Styled inline span inside a multi-style [`Text`](super::element::Text) element.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TextSpan {
    /// Text content of this span.
    pub text: SharedStr,
    /// Optional color override (`None` inherits the parent [`Text`](super::element::Text) color).
    pub color: Option<Color>,
    /// Optional font override (`None` inherits the parent [`Text`](super::element::Text) font).
    pub font: Option<Font>,
    /// Draws a single underline beneath this span when `true`.
    pub underline: bool,
    /// Draws a horizontal strikethrough line across this span when `true`.
    pub strikethrough: bool,
}

impl TextSpan {
    /// Creates an unstyled text span inheriting the parent `Text` color and font.
    #[must_use]
    pub fn new(text: impl Into<SharedStr>) -> Self {
        Self {
            text: text.into(),
            color: None,
            font: None,
            underline: false,
            strikethrough: false,
        }
    }

    /// Overrides the text color for this span.
    #[must_use]
    pub const fn color(mut self, color: Color) -> Self {
        self.color = Some(color);
        self
    }

    /// Overrides the font descriptor for this span.
    #[must_use]
    pub fn font(mut self, font: Font) -> Self {
        self.font = Some(font);
        self
    }

    /// Enables or disables single-line underline decoration for this span.
    #[must_use]
    pub const fn underline(mut self, underline: bool) -> Self {
        self.underline = underline;
        self
    }

    /// Enables or disables strikethrough decoration for this span.
    #[must_use]
    pub const fn strikethrough(mut self, strikethrough: bool) -> Self {
        self.strikethrough = strikethrough;
        self
    }
}

impl From<&'static str> for TextSpan {
    fn from(s: &'static str) -> Self {
        Self::new(s)
    }
}

impl From<String> for TextSpan {
    fn from(s: String) -> Self {
        Self::new(s)
    }
}

impl From<SharedStr> for TextSpan {
    fn from(s: SharedStr) -> Self {
        Self::new(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_shadow_rejects_non_finite_values_and_expands_bounds_for_blur_reach() {
        let nan_shadow = TextShadow::new(
            LogicalPx(f32::NAN),
            LogicalPx(2.0),
            LogicalPx(4.0),
            Color::BLACK,
        );
        let inf_shadow = TextShadow::new(
            LogicalPx(0.0),
            LogicalPx(0.0),
            LogicalPx(f32::INFINITY),
            Color::BLACK,
        );
        assert!(!nan_shadow.is_visible());
        assert!(!inf_shadow.is_visible());

        let rect = Bounds::from_xywh(10.0, 20.0, 50.0, 16.0);
        assert_eq!(nan_shadow.expand_bounds(rect), rect);

        let valid = TextShadow::new(LogicalPx(4.0), LogicalPx(6.0), LogicalPx(8.0), Color::BLACK);
        assert!(valid.is_visible());
        let expanded = valid.expand_bounds(rect);
        // pad = 8.0 * 1.5 + 2.0 = 14.0
        assert!((expanded.x.0 - 0.0).abs() < 1e-4);
        assert!((expanded.y.0 - 12.0).abs() < 1e-4);
        assert!((expanded.width.0 - 78.0).abs() < 1e-4);
        assert!((expanded.height.0 - 44.0).abs() < 1e-4);
    }
}

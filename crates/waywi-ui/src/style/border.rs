use waywi_core::color::Color;
use waywi_core::geometry::{Bounds, LogicalPx, LogicalSize};

/// Per-corner radii for rectangles and clip masks.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CornerRadius {
    pub top_left: LogicalPx,
    pub top_right: LogicalPx,
    pub bottom_right: LogicalPx,
    pub bottom_left: LogicalPx,
}

impl CornerRadius {
    pub const ZERO: Self = Self::all(LogicalPx::ZERO);

    #[inline]
    #[must_use]
    pub const fn all(radius: LogicalPx) -> Self {
        Self {
            top_left: radius,
            top_right: radius,
            bottom_right: radius,
            bottom_left: radius,
        }
    }

    #[inline]
    #[must_use]
    pub const fn new(
        top_left: LogicalPx,
        top_right: LogicalPx,
        bottom_right: LogicalPx,
        bottom_left: LogicalPx,
    ) -> Self {
        Self {
            top_left,
            top_right,
            bottom_right,
            bottom_left,
        }
    }

    #[inline]
    #[must_use]
    pub fn is_zero(&self) -> bool {
        self.top_left.0 <= 0.0
            && self.top_right.0 <= 0.0
            && self.bottom_right.0 <= 0.0
            && self.bottom_left.0 <= 0.0
    }

    /// Returns `[top_left, top_right, bottom_right, bottom_left]` scaled by `scale` and clamped to
    /// half the minimum logical box dimension (in scaled units).
    #[inline]
    #[must_use]
    pub fn clamped(self, logical_size: LogicalSize, scale: f32) -> [f32; 4] {
        let max_r = (logical_size.width.0.min(logical_size.height.0) * scale * 0.5).max(0.0);
        [
            (self.top_left.0 * scale).clamp(0.0, max_r),
            (self.top_right.0 * scale).clamp(0.0, max_r),
            (self.bottom_right.0 * scale).clamp(0.0, max_r),
            (self.bottom_left.0 * scale).clamp(0.0, max_r),
        ]
    }
}

impl From<LogicalPx> for CornerRadius {
    #[inline]
    fn from(value: LogicalPx) -> Self {
        Self::all(value)
    }
}

/// Border stroke style for [`Container`](crate::elements::Container) edges.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Border {
    pub width: LogicalPx,
    pub color: Color,
}

impl Border {
    pub const NONE: Self = Self {
        width: LogicalPx::ZERO,
        color: Color::TRANSPARENT,
    };

    #[inline]
    #[must_use]
    pub const fn new(width: LogicalPx, color: Color) -> Self {
        Self { width, color }
    }

    #[inline]
    #[must_use]
    pub fn is_visible(&self) -> bool {
        self.width.0 > 0.0 && self.color.a > 0
    }
}

impl Default for Border {
    fn default() -> Self {
        Self::NONE
    }
}

/// Per-side borders for a [`BoxStyle`](super::BoxStyle) (zero heap allocations for none or uniform
/// borders).
#[derive(Debug, Clone, PartialEq, Default)]
pub enum BorderSides {
    #[default]
    None,
    /// Identical border around all four sides (inline, zero heap allocation).
    Uniform(Border),
    /// Explicit `[top, right, bottom, left]` borders (boxed only when sides differ).
    PerSide(Box<[Border; 4]>),
}

impl BorderSides {
    pub const NONE: Self = Self::None;

    #[inline]
    #[must_use]
    pub fn all(border: Border) -> Self {
        if border.is_visible() {
            Self::Uniform(border)
        } else {
            Self::None
        }
    }

    #[must_use]
    pub fn per_side(top: Border, right: Border, bottom: Border, left: Border) -> Self {
        if top == right && top == bottom && top == left {
            return Self::all(top);
        }
        Self::PerSide(Box::new([top, right, bottom, left]))
    }

    #[inline]
    #[must_use]
    pub fn sides(&self) -> [Border; 4] {
        match self {
            Self::None => [Border::NONE; 4],
            Self::Uniform(b) => [*b; 4],
            Self::PerSide(s) => **s,
        }
    }

    #[inline]
    #[must_use]
    pub fn top(&self) -> Border {
        self.sides()[0]
    }

    #[inline]
    #[must_use]
    pub fn right(&self) -> Border {
        self.sides()[1]
    }

    #[inline]
    #[must_use]
    pub fn bottom(&self) -> Border {
        self.sides()[2]
    }

    #[inline]
    #[must_use]
    pub fn left(&self) -> Border {
        self.sides()[3]
    }

    #[inline]
    #[must_use]
    pub fn is_visible(&self) -> bool {
        match self {
            Self::None => false,
            Self::Uniform(b) => b.is_visible(),
            Self::PerSide(s) => s.iter().any(Border::is_visible),
        }
    }

    /// Returns `Some(border)` when all four sides share the same visible [`Border`].
    #[inline]
    #[must_use]
    pub fn uniform(&self) -> Option<Border> {
        match self {
            Self::Uniform(b) if b.is_visible() => Some(*b),
            Self::PerSide(s)
                if s[0] == s[1] && s[0] == s[2] && s[0] == s[3] && s[0].is_visible() =>
            {
                Some(s[0])
            }
            _ => None,
        }
    }
}

impl From<Border> for BorderSides {
    #[inline]
    fn from(border: Border) -> Self {
        Self::all(border)
    }
}

/// Non-layout outline ring drawn around a [`Container`](crate::elements::Container) border box
/// (useful for keyboard focus rings or selection highlights without affecting layout).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Outline {
    pub width: LogicalPx,
    pub offset: LogicalPx,
    pub color: Color,
}

impl Outline {
    pub const NONE: Self = Self {
        width: LogicalPx::ZERO,
        offset: LogicalPx::ZERO,
        color: Color::TRANSPARENT,
    };

    /// Creates an outline with `width` and `color` flush against the border box (`offset = 0`).
    #[inline]
    #[must_use]
    pub const fn new(width: LogicalPx, color: Color) -> Self {
        Self {
            width,
            offset: LogicalPx::ZERO,
            color,
        }
    }

    /// Sets the gap between the container's border box and the inner edge of the outline (positive
    /// offsets expand outward, negative offsets inset inward).
    #[inline]
    #[must_use]
    pub const fn offset(mut self, offset: LogicalPx) -> Self {
        self.offset = offset;
        self
    }

    #[inline]
    #[must_use]
    pub fn is_visible(&self) -> bool {
        self.width.0 > 0.0 && self.color.a > 0
    }

    /// Expands `bounds` to conservatively enclose the outline when it extends beyond the box.
    #[must_use]
    pub fn expand_bounds(&self, bounds: Bounds) -> Bounds {
        if !self.is_visible() {
            return bounds;
        }
        let pad = (self.offset.0 + self.width.0).max(0.0);
        if pad <= 0.0 {
            return bounds;
        }
        let margin = pad + 1.0;
        Bounds::new(
            LogicalPx(bounds.x.0 - margin),
            LogicalPx(bounds.y.0 - margin),
            LogicalPx((bounds.width.0 + margin * 2.0).max(0.0)),
            LogicalPx((bounds.height.0 + margin * 2.0).max(0.0)),
        )
    }
}

impl Default for Outline {
    fn default() -> Self {
        Self::NONE
    }
}

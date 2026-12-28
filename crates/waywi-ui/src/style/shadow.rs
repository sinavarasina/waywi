use waywi_core::color::Color;
use waywi_core::geometry::{Bounds, LogicalPx};

/// Outer or inset box shadow attached to a [`Container`](crate::elements::Container).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoxShadow {
    pub offset_x: LogicalPx,
    pub offset_y: LogicalPx,
    pub blur_radius: LogicalPx,
    pub spread: LogicalPx,
    pub color: Color,
    /// When `true`, renders inside the container's border box rather than outside it.
    pub inset: bool,
}

impl BoxShadow {
    /// Creates an outer drop shadow with `(offset_x, offset_y)`, `blur_radius`, and `color` (zero spread).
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
            spread: LogicalPx::ZERO,
            color,
            inset: false,
        }
    }

    /// Creates an inset shadow rendered inside the container's rounded bounds.
    #[inline]
    #[must_use]
    pub const fn inset(
        offset_x: LogicalPx,
        offset_y: LogicalPx,
        blur_radius: LogicalPx,
        color: Color,
    ) -> Self {
        Self {
            offset_x,
            offset_y,
            blur_radius,
            spread: LogicalPx::ZERO,
            color,
            inset: true,
        }
    }

    /// Sets the shadow spread expansion in logical pixels.
    #[inline]
    #[must_use]
    pub const fn spread(mut self, spread: LogicalPx) -> Self {
        self.spread = spread;
        self
    }

    #[inline]
    #[must_use]
    pub fn is_visible(&self) -> bool {
        self.color.a > 0
            && (self.blur_radius.0 > 0.0
                || self.spread.0 != 0.0
                || self.offset_x.0 != 0.0
                || self.offset_y.0 != 0.0)
    }

    /// Expands `bounds` to conservatively enclose the rendered shadow region (for dirty rects).
    /// Inset shadows are clipped strictly inside `bounds` and never expand dirty bounds.
    #[must_use]
    pub fn expand_bounds(&self, bounds: Bounds) -> Bounds {
        if self.inset {
            return bounds;
        }
        let pad = self.blur_radius.0.max(0.0) + self.spread.0.max(0.0) + 1.0;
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

/// Stack-friendly shadow list for [`BoxStyle`](super::BoxStyle) (zero heap allocation for 0 or 1
/// shadow).
#[derive(Debug, Clone, PartialEq, Default)]
pub enum BoxShadows {
    #[default]
    None,
    One(BoxShadow),
    Many(Vec<BoxShadow>),
}

impl BoxShadows {
    pub fn push(&mut self, shadow: BoxShadow) {
        match self {
            Self::None => *self = Self::One(shadow),
            Self::One(existing) => {
                let first = *existing;
                *self = Self::Many(vec![first, shadow]);
            }
            Self::Many(list) => list.push(shadow),
        }
    }

    #[inline]
    #[must_use]
    pub fn as_slice(&self) -> &[BoxShadow] {
        match self {
            Self::None => &[],
            Self::One(s) => std::slice::from_ref(s),
            Self::Many(v) => v.as_slice(),
        }
    }

    #[inline]
    #[must_use]
    pub fn is_visible(&self) -> bool {
        self.as_slice().iter().any(BoxShadow::is_visible)
    }

    #[must_use]
    pub fn expand_bounds(&self, mut bounds: Bounds) -> Bounds {
        for s in self.as_slice() {
            if s.is_visible() {
                bounds = bounds.union(s.expand_bounds(bounds));
            }
        }
        bounds
    }
}

//! Interpolation trait ([`Lerp`]) across WayWi scalars, geometry, colors (Oklab default),
//! style primitives, fills, and transforms.

use waywi_core::color::{Color, NormalizedPoint};
use waywi_core::geometry::{Bounds, Edges, LogicalPx, LogicalSize, Percent, Point, Transform};

use crate::style::{
    Border, BorderSides, BoxShadow, BoxShadows, CornerRadius, Fill, GradientStop, LinearGradient,
    Outline, RadialGradient,
};

/// Interpolation trait for core WayWi scalar, geometry, color, style, and transform types.
pub trait Lerp: Clone {
    /// Interpolates between `self` (`t = 0.0`) and `other` (`t = 1.0`).
    ///
    /// Note: `t` may overshoot `[0.0, 1.0]` for curves such as
    /// [`Easing::BackOut`](super::Easing::BackOut) or springs.
    #[must_use]
    fn lerp(&self, other: &Self, t: f32) -> Self;
}

impl Lerp for f32 {
    #[inline]
    fn lerp(&self, other: &Self, t: f32) -> Self {
        *self + (*other - *self) * t
    }
}

impl Lerp for f64 {
    #[inline]
    fn lerp(&self, other: &Self, t: f32) -> Self {
        *self + (*other - *self) * f64::from(t)
    }
}

impl Lerp for LogicalPx {
    #[inline]
    fn lerp(&self, other: &Self, t: f32) -> Self {
        LogicalPx(self.0.lerp(&other.0, t))
    }
}

impl Lerp for Percent {
    #[inline]
    fn lerp(&self, other: &Self, t: f32) -> Self {
        Percent(self.0.lerp(&other.0, t))
    }
}

impl Lerp for Point {
    #[inline]
    fn lerp(&self, other: &Self, t: f32) -> Self {
        Point::new(self.x.lerp(&other.x, t), self.y.lerp(&other.y, t))
    }
}

impl Lerp for LogicalSize {
    #[inline]
    fn lerp(&self, other: &Self, t: f32) -> Self {
        LogicalSize::new(
            LogicalPx(self.width.0.lerp(&other.width.0, t).max(0.0)),
            LogicalPx(self.height.0.lerp(&other.height.0, t).max(0.0)),
        )
    }
}

impl Lerp for Edges {
    #[inline]
    fn lerp(&self, other: &Self, t: f32) -> Self {
        Edges::new(
            self.top.lerp(&other.top, t),
            self.right.lerp(&other.right, t),
            self.bottom.lerp(&other.bottom, t),
            self.left.lerp(&other.left, t),
        )
    }
}

impl Lerp for Bounds {
    #[inline]
    fn lerp(&self, other: &Self, t: f32) -> Self {
        Bounds::new(
            self.x.lerp(&other.x, t),
            self.y.lerp(&other.y, t),
            LogicalPx(self.width.0.lerp(&other.width.0, t).max(0.0)),
            LogicalPx(self.height.0.lerp(&other.height.0, t).max(0.0)),
        )
    }
}

impl Lerp for Color {
    /// Interpolates colors in perceptually uniform [`Oklab`](waywi_core::color::Oklab) space with
    /// premultiplied-alpha weighting. Use [`Color::lerp_srgb`] when legacy sRGB mixing is required.
    #[inline]
    fn lerp(&self, other: &Self, t: f32) -> Self {
        self.lerp_oklab(*other, t)
    }
}

impl Lerp for CornerRadius {
    #[inline]
    fn lerp(&self, other: &Self, t: f32) -> Self {
        CornerRadius::new(
            LogicalPx(self.top_left.0.lerp(&other.top_left.0, t).max(0.0)),
            LogicalPx(self.top_right.0.lerp(&other.top_right.0, t).max(0.0)),
            LogicalPx(self.bottom_right.0.lerp(&other.bottom_right.0, t).max(0.0)),
            LogicalPx(self.bottom_left.0.lerp(&other.bottom_left.0, t).max(0.0)),
        )
    }
}

impl Lerp for Border {
    #[inline]
    fn lerp(&self, other: &Self, t: f32) -> Self {
        Border {
            width: LogicalPx(self.width.0.lerp(&other.width.0, t).max(0.0)),
            color: self.color.lerp(&other.color, t),
        }
    }
}

impl Lerp for BorderSides {
    fn lerp(&self, other: &Self, t: f32) -> Self {
        if self == other || t <= 0.0 || !t.is_finite() {
            return self.clone();
        }
        if t >= 1.0 {
            return other.clone();
        }
        match (self, other) {
            (Self::None, Self::None) => Self::None,
            (Self::Uniform(a), Self::Uniform(b)) => Self::Uniform(a.lerp(b, t)),
            (Self::None, Self::Uniform(b)) => {
                let start = Border::new(
                    LogicalPx::ZERO,
                    Color::rgba(b.color.r, b.color.g, b.color.b, 0),
                );
                Self::Uniform(start.lerp(b, t))
            }
            (Self::Uniform(a), Self::None) => {
                let end = Border::new(
                    LogicalPx::ZERO,
                    Color::rgba(a.color.r, a.color.g, a.color.b, 0),
                );
                Self::Uniform(a.lerp(&end, t))
            }
            _ => {
                let a = self.sides();
                let b = other.sides();
                let lerp_side = |sa: Border, sb: Border| -> Border {
                    if !sa.is_visible() && !sb.is_visible() {
                        Border::NONE
                    } else if !sa.is_visible() {
                        Border::new(
                            LogicalPx::ZERO,
                            Color::rgba(sb.color.r, sb.color.g, sb.color.b, 0),
                        )
                        .lerp(&sb, t)
                    } else if !sb.is_visible() {
                        sa.lerp(
                            &Border::new(
                                LogicalPx::ZERO,
                                Color::rgba(sa.color.r, sa.color.g, sa.color.b, 0),
                            ),
                            t,
                        )
                    } else {
                        sa.lerp(&sb, t)
                    }
                };
                Self::PerSide(Box::new([
                    lerp_side(a[0], b[0]),
                    lerp_side(a[1], b[1]),
                    lerp_side(a[2], b[2]),
                    lerp_side(a[3], b[3]),
                ]))
            }
        }
    }
}

impl Lerp for Outline {
    #[inline]
    fn lerp(&self, other: &Self, t: f32) -> Self {
        if !self.is_visible() && !other.is_visible() {
            return Outline::NONE;
        }
        let (a, b) = if !self.is_visible() {
            (
                Outline {
                    width: LogicalPx::ZERO,
                    offset: other.offset,
                    color: Color::rgba(other.color.r, other.color.g, other.color.b, 0),
                },
                *other,
            )
        } else if !other.is_visible() {
            (
                *self,
                Outline {
                    width: LogicalPx::ZERO,
                    offset: self.offset,
                    color: Color::rgba(self.color.r, self.color.g, self.color.b, 0),
                },
            )
        } else {
            (*self, *other)
        };
        Outline {
            width: LogicalPx(a.width.0.lerp(&b.width.0, t).max(0.0)),
            offset: a.offset.lerp(&b.offset, t),
            color: a.color.lerp(&b.color, t),
        }
    }
}

impl Lerp for BoxShadow {
    #[inline]
    fn lerp(&self, other: &Self, t: f32) -> Self {
        if self.inset != other.inset {
            return if t < 0.5 { *self } else { *other };
        }
        BoxShadow {
            offset_x: self.offset_x.lerp(&other.offset_x, t),
            offset_y: self.offset_y.lerp(&other.offset_y, t),
            blur_radius: LogicalPx(self.blur_radius.0.lerp(&other.blur_radius.0, t).max(0.0)),
            spread: self.spread.lerp(&other.spread, t),
            color: self.color.lerp(&other.color, t),
            inset: self.inset,
        }
    }
}

impl Lerp for BoxShadows {
    fn lerp(&self, other: &Self, t: f32) -> Self {
        if self == other || t <= 0.0 || !t.is_finite() {
            return self.clone();
        }
        if t >= 1.0 {
            return other.clone();
        }
        match (self, other) {
            (Self::None, Self::None) => Self::None,
            (Self::One(a), Self::One(b)) => Self::One(a.lerp(b, t)),
            (Self::None, Self::One(b)) => {
                let start = BoxShadow {
                    color: Color::rgba(b.color.r, b.color.g, b.color.b, 0),
                    ..*b
                };
                Self::One(start.lerp(b, t))
            }
            (Self::One(a), Self::None) => {
                let end = BoxShadow {
                    color: Color::rgba(a.color.r, a.color.g, a.color.b, 0),
                    ..*a
                };
                Self::One(a.lerp(&end, t))
            }
            _ => {
                let sa = self.as_slice();
                let sb = other.as_slice();
                let len = sa.len().max(sb.len());
                let mut out = Vec::with_capacity(len);
                for i in 0..len {
                    let s = match (sa.get(i), sb.get(i)) {
                        (Some(a), Some(b)) => a.lerp(b, t),
                        (Some(a), None) => a.lerp(
                            &BoxShadow {
                                color: Color::rgba(a.color.r, a.color.g, a.color.b, 0),
                                ..*a
                            },
                            t,
                        ),
                        (None, Some(b)) => BoxShadow {
                            color: Color::rgba(b.color.r, b.color.g, b.color.b, 0),
                            ..*b
                        }
                        .lerp(b, t),
                        (None, None) => unreachable!(),
                    };
                    out.push(s);
                }
                Self::Many(out)
            }
        }
    }
}

impl Lerp for NormalizedPoint {
    #[inline]
    fn lerp(&self, other: &Self, t: f32) -> Self {
        NormalizedPoint::new(self.x.lerp(&other.x, t), self.y.lerp(&other.y, t))
    }
}

impl Lerp for GradientStop {
    #[inline]
    fn lerp(&self, other: &Self, t: f32) -> Self {
        GradientStop::new(
            self.offset.lerp(&other.offset, t),
            self.color.lerp(&other.color, t),
        )
    }
}

impl Lerp for Fill {
    /// Interpolates solid↔solid via Oklab, and linear↔linear or radial↔radial gradients with equal
    /// stop counts per stop. Mismatched fill variants or differing stop counts snap cleanly at
    /// `t >= 0.5`.
    fn lerp(&self, other: &Self, t: f32) -> Self {
        if self == other || t <= 0.0 || !t.is_finite() {
            return self.clone();
        }
        if t >= 1.0 {
            return other.clone();
        }
        match (self, other) {
            (Fill::Solid(a), Fill::Solid(b)) => Fill::Solid(a.lerp(b, t)),
            (Fill::Linear(a), Fill::Linear(b)) if a.stops.len() == b.stops.len() => {
                let stops = a.stops.iter().zip(&b.stops).map(|(sa, sb)| sa.lerp(sb, t));
                Fill::Linear(LinearGradient::new(
                    a.start.lerp(&b.start, t),
                    a.end.lerp(&b.end, t),
                    stops,
                ))
            }
            (Fill::Radial(a), Fill::Radial(b)) if a.stops.len() == b.stops.len() => {
                let stops = a.stops.iter().zip(&b.stops).map(|(sa, sb)| sa.lerp(sb, t));
                Fill::Radial(RadialGradient::new(
                    a.center.lerp(&b.center, t),
                    a.radius.lerp(&b.radius, t).max(0.001),
                    stops,
                ))
            }
            _ => {
                if t < 0.5 {
                    self.clone()
                } else {
                    other.clone()
                }
            }
        }
    }
}

impl Lerp for Transform {
    #[inline]
    fn lerp(&self, other: &Self, t: f32) -> Self {
        Transform {
            translate_x: self.translate_x.lerp(&other.translate_x, t),
            translate_y: self.translate_y.lerp(&other.translate_y, t),
            scale_x: self.scale_x.lerp(&other.scale_x, t),
            scale_y: self.scale_y.lerp(&other.scale_y, t),
            rotation_rad: self.rotation_rad.lerp(&other.rotation_rad, t),
            pivot_x: self.pivot_x.lerp(&other.pivot_x, t),
            pivot_y: self.pivot_y.lerp(&other.pivot_y, t),
        }
    }
}

use waywi_core::color::{Color, NormalizedPoint};

/// Color stop along a [`LinearGradient`] or [`RadialGradient`] (`offset` in `0.0..=1.0`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GradientStop {
    pub offset: f32,
    pub color: Color,
}

impl GradientStop {
    #[inline]
    #[must_use]
    pub fn new(offset: f32, color: Color) -> Self {
        Self {
            offset: offset.clamp(0.0, 1.0),
            color,
        }
    }
}

/// Linear color gradient using normalized `[0.0, 1.0]` coordinates relative to the target bounds.
#[derive(Debug, Clone, PartialEq)]
pub struct LinearGradient {
    /// Start point in normalized `[0.0, 1.0]` box coordinates (`(0, 0)` = top-left).
    pub start: NormalizedPoint,
    /// End point in normalized `[0.0, 1.0]` box coordinates (`(1, 1)` = bottom-right).
    pub end: NormalizedPoint,
    /// Pre-sorted color stops (`offset` in `0.0..=1.0`).
    pub stops: Vec<GradientStop>,
}

impl LinearGradient {
    /// Creates a linear gradient between normalized `start` and `end` coordinates.
    #[must_use]
    pub fn new(
        start: impl Into<NormalizedPoint>,
        end: impl Into<NormalizedPoint>,
        stops: impl IntoIterator<Item = GradientStop>,
    ) -> Self {
        let mut stops: Vec<GradientStop> = stops.into_iter().collect();
        stops.sort_by(|a, b| a.offset.total_cmp(&b.offset));
        Self {
            start: start.into(),
            end: end.into(),
            stops,
        }
    }

    /// Creates a left-to-right linear gradient from `from` to `to`.
    #[must_use]
    pub fn horizontal(from: Color, to: Color) -> Self {
        Self::new(
            NormalizedPoint::new(0.0, 0.5),
            NormalizedPoint::new(1.0, 0.5),
            [GradientStop::new(0.0, from), GradientStop::new(1.0, to)],
        )
    }

    /// Creates a top-to-bottom linear gradient from `from` to `to`.
    #[must_use]
    pub fn vertical(from: Color, to: Color) -> Self {
        Self::new(
            NormalizedPoint::new(0.5, 0.0),
            NormalizedPoint::new(0.5, 1.0),
            [GradientStop::new(0.0, from), GradientStop::new(1.0, to)],
        )
    }

    /// Creates a linear gradient at `angle_deg` degrees (`0°` = left-to-right, `90°` = top-to-bottom).
    #[must_use]
    pub fn angle_deg(angle_deg: f32, stops: impl IntoIterator<Item = GradientStop>) -> Self {
        let rad = angle_deg.to_radians();
        let dx = rad.cos() * 0.5;
        let dy = rad.sin() * 0.5;
        Self::new(
            NormalizedPoint::new(0.5 - dx, 0.5 - dy),
            NormalizedPoint::new(0.5 + dx, 0.5 + dy),
            stops,
        )
    }

    #[must_use]
    pub fn is_visible(&self) -> bool {
        !self.stops.is_empty() && self.stops.iter().any(|s| s.color.a > 0)
    }
}

/// Radial color gradient using normalized `[0.0, 1.0]` center coordinates and radius relative to
/// the target box's longest edge.
#[derive(Debug, Clone, PartialEq)]
pub struct RadialGradient {
    /// Center point in normalized `[0.0, 1.0]` box coordinates (`(0.5, 0.5)` = center).
    pub center: NormalizedPoint,
    /// Radius normalized to `max(width, height)` (`0.5` reaches the edge of a square box).
    pub radius: f32,
    /// Pre-sorted color stops (`offset` in `0.0..=1.0`).
    pub stops: Vec<GradientStop>,
}

impl RadialGradient {
    /// Creates a radial gradient centered at `center` with normalized `radius`.
    #[must_use]
    pub fn new(
        center: impl Into<NormalizedPoint>,
        radius: f32,
        stops: impl IntoIterator<Item = GradientStop>,
    ) -> Self {
        let mut stops: Vec<GradientStop> = stops.into_iter().collect();
        stops.sort_by(|a, b| a.offset.total_cmp(&b.offset));
        Self {
            center: center.into(),
            radius: radius.max(0.001),
            stops,
        }
    }

    /// Creates a centered radial gradient from `inner` (`offset 0.0`) to `outer` (`offset 1.0`).
    #[must_use]
    pub fn centered(inner: Color, outer: Color) -> Self {
        Self::new(
            NormalizedPoint::CENTER,
            0.5,
            [GradientStop::new(0.0, inner), GradientStop::new(1.0, outer)],
        )
    }

    #[must_use]
    pub fn is_visible(&self) -> bool {
        !self.stops.is_empty() && self.stops.iter().any(|s| s.color.a > 0)
    }
}

/// Fill brush for [`Container`](crate::elements::Container) and [`Painter`](crate::canvas::Painter)
/// primitives.
#[derive(Debug, Clone, PartialEq)]
pub enum Fill {
    Solid(Color),
    Linear(LinearGradient),
    Radial(RadialGradient),
}

impl Default for Fill {
    fn default() -> Self {
        Self::Solid(Color::TRANSPARENT)
    }
}

impl Fill {
    /// Returns `true` when the fill has at least one non-transparent color/stop.
    #[must_use]
    pub fn is_visible(&self) -> bool {
        match self {
            Self::Solid(c) => c.a > 0,
            Self::Linear(g) => g.is_visible(),
            Self::Radial(g) => g.is_visible(),
        }
    }
}

impl From<Color> for Fill {
    #[inline]
    fn from(color: Color) -> Self {
        Self::Solid(color)
    }
}

impl From<LinearGradient> for Fill {
    #[inline]
    fn from(gradient: LinearGradient) -> Self {
        Self::Linear(gradient)
    }
}

impl From<RadialGradient> for Fill {
    #[inline]
    fn from(gradient: RadialGradient) -> Self {
        Self::Radial(gradient)
    }
}

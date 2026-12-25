use waywi_core::geometry::LogicalPx;

/// Stroke line-ending style for [`Painter`](crate::canvas::Painter) vector strokes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LineCap {
    #[default]
    Butt,
    Round,
    Square,
}

/// Stroke corner-join style for [`Painter`](crate::canvas::Painter) vector strokes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LineJoin {
    #[default]
    Miter,
    Round,
    Bevel,
}

/// Repeating dash pattern for [`StrokeStyle`].
#[derive(Debug, Clone, PartialEq)]
pub struct Dash {
    /// Alternating on/off dash lengths in logical pixels.
    pub intervals: Vec<LogicalPx>,
    /// Starting phase offset into `intervals` in logical pixels.
    pub offset: LogicalPx,
}

impl Dash {
    /// Creates a dash pattern from alternating on/off logical pixel intervals.
    #[must_use]
    pub fn new(intervals: impl IntoIterator<Item = LogicalPx>) -> Self {
        Self {
            intervals: intervals.into_iter().collect(),
            offset: LogicalPx::ZERO,
        }
    }

    /// Sets the dash phase offset in logical pixels.
    #[must_use]
    pub fn offset(mut self, offset: LogicalPx) -> Self {
        self.offset = offset;
        self
    }
}

/// Full vector stroke configuration for [`Painter`](crate::canvas::Painter) (`width`, `cap`,
/// `join`, `miter_limit`, and optional `dash` pattern).
#[derive(Debug, Clone, PartialEq)]
pub struct StrokeStyle {
    pub width: LogicalPx,
    pub cap: LineCap,
    pub join: LineJoin,
    pub miter_limit: f32,
    pub dash: Option<Dash>,
}

impl Default for StrokeStyle {
    fn default() -> Self {
        Self {
            width: LogicalPx(1.0),
            cap: LineCap::Butt,
            join: LineJoin::Miter,
            miter_limit: 4.0,
            dash: None,
        }
    }
}

impl StrokeStyle {
    /// Creates a solid stroke style with the given `width` in logical pixels.
    #[must_use]
    pub fn new(width: LogicalPx) -> Self {
        Self {
            width,
            ..Self::default()
        }
    }

    #[must_use]
    pub fn cap(mut self, cap: LineCap) -> Self {
        self.cap = cap;
        self
    }

    #[must_use]
    pub fn join(mut self, join: LineJoin) -> Self {
        self.join = join;
        self
    }

    #[must_use]
    pub fn miter_limit(mut self, limit: f32) -> Self {
        self.miter_limit = limit.max(1.0);
        self
    }

    #[must_use]
    pub fn dash(mut self, dash: Dash) -> Self {
        self.dash = Some(dash);
        self
    }
}

impl From<LogicalPx> for StrokeStyle {
    #[inline]
    fn from(width: LogicalPx) -> Self {
        Self::new(width)
    }
}

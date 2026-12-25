use waywi_core::geometry::Bounds;

use super::border::{BorderSides, CornerRadius};
use super::fill::Fill;
use super::shadow::BoxShadows;

/// Unified box paint style owned by [`Container`](crate::elements::Container) (fill, corner
/// radius, per-side borders, drop shadows, and child clipping).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BoxStyle {
    pub fill: Fill,
    pub corner_radius: CornerRadius,
    pub border: BorderSides,
    pub shadows: BoxShadows,
    pub clip: bool,
}

impl BoxStyle {
    /// Returns `true` when this box has any visible fill, border, or shadow to draw.
    #[inline]
    #[must_use]
    pub fn has_paint(&self) -> bool {
        self.fill.is_visible() || self.border.is_visible() || self.shadows.is_visible()
    }

    /// Expands `world_bounds` to enclose all visible drop shadows attached to this box.
    #[inline]
    #[must_use]
    pub fn dirty_bounds(&self, world_bounds: Bounds) -> Bounds {
        self.shadows.expand_bounds(world_bounds)
    }
}

use waywi_core::geometry::Bounds;

use super::border::{BorderSides, CornerRadius, Outline};
use super::fill::Fill;
use super::shadow::BoxShadows;
use super::stroke::Dash;

/// Optional cold visual decorations on a [`BoxStyle`]: non-layout [`Outline`] and dashed border
/// pattern ([`Dash`]).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BoxDecorations {
    pub outline: Option<Outline>,
    pub border_dash: Option<Dash>,
}

impl BoxDecorations {
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.outline.is_none() && self.border_dash.is_none()
    }
}

/// Unified box paint style owned by [`Container`](crate::elements::Container) (fill, corner
/// radius, per-side borders, drop/inset shadows, optional outline/dashed borders, and child
/// clipping).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BoxStyle {
    pub fill: Fill,
    pub corner_radius: CornerRadius,
    pub border: BorderSides,
    pub shadows: BoxShadows,
    pub decorations: Option<Box<BoxDecorations>>,
    pub clip: bool,
}

impl BoxStyle {
    /// Returns the optional non-layout [`Outline`] attached to this box.
    #[inline]
    #[must_use]
    pub fn outline(&self) -> Option<Outline> {
        self.decorations.as_deref().and_then(|d| d.outline)
    }

    /// Sets or clears the optional non-layout [`Outline`] on this box.
    pub fn set_outline(&mut self, outline: Option<Outline>) {
        let normalized = outline.filter(Outline::is_visible);
        match (normalized, self.decorations.as_deref_mut()) {
            (Some(o), Some(dec)) => dec.outline = Some(o),
            (Some(o), None) => {
                self.decorations = Some(Box::new(BoxDecorations {
                    outline: Some(o),
                    border_dash: None,
                }));
            }
            (None, Some(dec)) => {
                dec.outline = None;
                if dec.is_empty() {
                    self.decorations = None;
                }
            }
            (None, None) => {}
        }
    }

    /// Returns the optional [`Dash`] pattern applied to this box's border.
    #[inline]
    #[must_use]
    pub fn border_dash(&self) -> Option<&Dash> {
        self.decorations
            .as_deref()
            .and_then(|d| d.border_dash.as_ref())
    }

    /// Sets or clears the optional [`Dash`] pattern applied to this box's border.
    pub fn set_border_dash(&mut self, dash: Option<Dash>) {
        let normalized = dash.filter(|d| !d.intervals.is_empty());
        match (normalized, self.decorations.as_deref_mut()) {
            (Some(d), Some(dec)) => dec.border_dash = Some(d),
            (Some(d), None) => {
                self.decorations = Some(Box::new(BoxDecorations {
                    outline: None,
                    border_dash: Some(d),
                }));
            }
            (None, Some(dec)) => {
                dec.border_dash = None;
                if dec.is_empty() {
                    self.decorations = None;
                }
            }
            (None, None) => {}
        }
    }

    /// Returns `true` when this box has any visible fill, border, shadow, or outline to draw.
    #[inline]
    #[must_use]
    pub fn has_paint(&self) -> bool {
        self.fill.is_visible()
            || self.border.is_visible()
            || self.shadows.is_visible()
            || self.outline().is_some_and(|o| o.is_visible())
    }

    /// Expands `world_bounds` to enclose all visible outer shadows and outlines attached to this
    /// box.
    #[inline]
    #[must_use]
    pub fn dirty_bounds(&self, world_bounds: Bounds) -> Bounds {
        let mut expanded = self.shadows.expand_bounds(world_bounds);
        if let Some(outline) = self.outline() {
            expanded = expanded.union(outline.expand_bounds(world_bounds));
        }
        expanded
    }
}

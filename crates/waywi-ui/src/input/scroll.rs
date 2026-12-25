use std::ops::Range;

use waywi_core::geometry::LogicalPx;

use super::events::ScrollEvent;

/// Headless scroll offset and viewport range tracker for custom UI containers.
///
/// Tracks `offset`, `viewport`, and `content` extents in [`LogicalPx`] without imposing any
/// scrollbar visuals or element structure. Designed to pair with
/// [`Container::clip`](crate::elements::Container::clip) and
/// [`Transform::translate`](waywi_core::geometry::Transform::translate).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ScrollState {
    offset: LogicalPx,
    viewport: LogicalPx,
    content: LogicalPx,
}

impl ScrollState {
    /// Creates a scroll state initialized at offset `LogicalPx::ZERO` with sanitized extents.
    #[must_use]
    pub fn new(viewport: LogicalPx, content: LogicalPx) -> Self {
        Self {
            offset: LogicalPx::ZERO,
            viewport: sanitize_extent(viewport),
            content: sanitize_extent(content),
        }
    }

    /// Current clamped scroll offset (`LogicalPx::ZERO..=max_offset()`).
    #[inline]
    #[must_use]
    pub const fn offset(&self) -> LogicalPx {
        self.offset
    }

    /// Viewport extent along the scroll axis.
    #[inline]
    #[must_use]
    pub const fn viewport(&self) -> LogicalPx {
        self.viewport
    }

    /// Total scrollable content extent along the scroll axis.
    #[inline]
    #[must_use]
    pub const fn content(&self) -> LogicalPx {
        self.content
    }

    /// Maximum reachable scroll offset (`(content - viewport).max(LogicalPx::ZERO)`).
    #[inline]
    #[must_use]
    pub fn max_offset(&self) -> LogicalPx {
        LogicalPx((self.content.0 - self.viewport.0).max(0.0))
    }

    /// Returns `true` when content exceeds the viewport.
    #[inline]
    #[must_use]
    pub fn can_scroll(&self) -> bool {
        self.max_offset().0 > 0.0
    }

    /// Normalized scroll progress in `0.0..=1.0` (`0.0` when not scrollable).
    #[must_use]
    pub fn progress(&self) -> f32 {
        let max = self.max_offset().0;
        if max <= 0.0 {
            0.0
        } else {
            (self.offset.0 / max).clamp(0.0, 1.0)
        }
    }

    /// Updates viewport and content extents and re-clamps `offset` into bounds.
    pub fn set_bounds(&mut self, viewport: LogicalPx, content: LogicalPx) {
        self.viewport = sanitize_extent(viewport);
        self.content = sanitize_extent(content);
        self.offset = self.clamp_offset(self.offset);
    }

    /// Sets `offset` clamped to `LogicalPx::ZERO..=max_offset()` and returns `true` if changed.
    pub fn set_offset(&mut self, offset: LogicalPx) -> bool {
        let next = if offset.0.is_finite() {
            self.clamp_offset(offset)
        } else {
            self.offset
        };
        if (next.0 - self.offset.0).abs() > f32::EPSILON {
            self.offset = next;
            true
        } else {
            false
        }
    }

    /// Shifts the scroll offset by `delta` and clamps to valid bounds.
    pub fn scroll_by(&mut self, delta: LogicalPx) -> bool {
        if !delta.0.is_finite() {
            return false;
        }
        self.set_offset(LogicalPx(self.offset.0 + delta.0))
    }

    /// Applies a vertical [`ScrollEvent`] using `wheel_step` per discrete wheel notch (falling
    /// back to `delta_y` for smooth trackpad scrolling). Returns `true` if the offset changed.
    pub fn apply_scroll(&mut self, ev: &ScrollEvent, wheel_step: LogicalPx) -> bool {
        let delta = resolve_axis_delta(ev.discrete_y, ev.delta_y, wheel_step);
        self.scroll_by(delta)
    }

    /// Applies a horizontal [`ScrollEvent`] using `wheel_step` per discrete notch.
    pub fn apply_scroll_x(&mut self, ev: &ScrollEvent, wheel_step: LogicalPx) -> bool {
        let delta = resolve_axis_delta(ev.discrete_x, ev.delta_x, wheel_step);
        self.scroll_by(delta)
    }

    /// Adjusts `offset` by the minimal amount needed so `[item_start, item_end]` is inside the
    /// viewport (useful when moving selection with `Up`/`Down` keys).
    pub fn ensure_visible(&mut self, item_start: LogicalPx, item_end: LogicalPx) -> bool {
        if !item_start.0.is_finite()
            || !item_end.0.is_finite()
            || item_end.0 <= item_start.0
            || self.viewport.0 <= 0.0
        {
            return false;
        }
        let target = if item_start.0 < self.offset.0 {
            item_start
        } else if item_end.0 > self.offset.0 + self.viewport.0 {
            LogicalPx(item_end.0 - self.viewport.0)
        } else {
            return false;
        };
        self.set_offset(target)
    }

    /// Returns the `start..end` index slice of uniform-extent items visible in the current
    /// viewport plus `overscan` items on each side (for list virtualization).
    #[must_use]
    pub fn visible_range(
        &self,
        item_count: usize,
        item_extent: LogicalPx,
        overscan: usize,
    ) -> Range<usize> {
        if item_count == 0
            || self.viewport.0 <= 0.0
            || !item_extent.0.is_finite()
            || item_extent.0 <= 0.0
        {
            return 0..0;
        }
        let first = (self.offset.0 / item_extent.0).floor().max(0.0) as usize;
        let last_excl = ((self.offset.0 + self.viewport.0) / item_extent.0)
            .ceil()
            .max(0.0) as usize;
        let start = first.saturating_sub(overscan).min(item_count);
        let end = last_excl.saturating_add(overscan).min(item_count);
        start..end.max(start)
    }

    /// Computes `(thumb_offset, thumb_size)` along a scrollbar track of `track_extent`, or `None`
    /// when content fits inside the viewport.
    #[must_use]
    pub fn thumb_metrics(
        &self,
        track_extent: LogicalPx,
        min_thumb_extent: LogicalPx,
    ) -> Option<(LogicalPx, LogicalPx)> {
        if !self.can_scroll() || !track_extent.0.is_finite() || track_extent.0 <= 0.0 {
            return None;
        }
        let min_thumb = sanitize_extent(min_thumb_extent).0.min(track_extent.0);
        let ratio = (self.viewport.0 / self.content.0).clamp(0.0, 1.0);
        let thumb_size = (track_extent.0 * ratio).clamp(min_thumb, track_extent.0);
        let travel = (track_extent.0 - thumb_size).max(0.0);
        let thumb_offset = travel * self.progress();
        Some((LogicalPx(thumb_offset), LogicalPx(thumb_size)))
    }

    #[inline]
    fn clamp_offset(&self, offset: LogicalPx) -> LogicalPx {
        LogicalPx(offset.0.clamp(0.0, self.max_offset().0))
    }
}

fn sanitize_extent(val: LogicalPx) -> LogicalPx {
    if val.0.is_finite() && val.0 > 0.0 {
        val
    } else {
        LogicalPx::ZERO
    }
}

fn resolve_axis_delta(discrete: i32, smooth: LogicalPx, wheel_step: LogicalPx) -> LogicalPx {
    if discrete != 0 && wheel_step.0.is_finite() {
        LogicalPx(discrete as f32 * wheel_step.0)
    } else if smooth.0.is_finite() {
        smooth
    } else {
        LogicalPx::ZERO
    }
}

#[cfg(test)]
mod tests {
    use crate::input::Modifiers;
    use waywi_core::geometry::{LogicalPxExt, Point};

    use super::*;

    fn scroll_ev(delta_y: f32, discrete_y: i32) -> ScrollEvent {
        ScrollEvent {
            position: Point::ZERO,
            local_position: Point::ZERO,
            delta_x: LogicalPx::ZERO,
            delta_y: LogicalPx(delta_y),
            discrete_x: 0,
            discrete_y,
            source: super::super::events::ScrollSource::Unknown,
            stop_x: false,
            stop_y: false,
            modifiers: Modifiers::empty(),
        }
    }

    #[test]
    fn scroll_clamps_bounds_and_handles_wheel_vs_smooth_events() {
        let mut s = ScrollState::new(200.0.logical_px(), 500.0.logical_px());
        assert!(s.can_scroll());
        assert_eq!(s.max_offset(), 300.0.logical_px());

        // Discrete wheel notches advance by wheel_step and clamp at bounds.
        assert!(s.apply_scroll(&scroll_ev(15.0, 2), 40.0.logical_px()));
        assert_eq!(s.offset(), 80.0.logical_px());

        assert!(s.apply_scroll(&scroll_ev(15.0, 10), 40.0.logical_px()));
        assert_eq!(s.offset(), 300.0.logical_px());
        assert!(!s.apply_scroll(&scroll_ev(15.0, 1), 40.0.logical_px()));

        // Smooth trackpad scroll when discrete_y == 0 uses delta_y directly.
        assert!(s.apply_scroll(&scroll_ev(-25.5, 0), 40.0.logical_px()));
        assert_eq!(s.offset(), 274.5.logical_px());

        // Shrinking content re-clamps offset.
        s.set_bounds(200.0.logical_px(), 250.0.logical_px());
        assert_eq!(s.offset(), 50.0.logical_px());
        s.set_bounds(200.0.logical_px(), 100.0.logical_px());
        assert_eq!(s.offset(), LogicalPx::ZERO);
        assert!(!s.can_scroll());
    }

    #[test]
    fn ensure_visible_visible_range_and_thumb_metrics() {
        let mut s = ScrollState::new(100.0.logical_px(), 500.0.logical_px());
        // Item already in view -> unchanged.
        assert!(!s.ensure_visible(30.0.logical_px(), 60.0.logical_px()));
        assert_eq!(s.offset(), LogicalPx::ZERO);

        // Item below viewport -> minimal downward scroll.
        assert!(s.ensure_visible(120.0.logical_px(), 150.0.logical_px()));
        assert_eq!(s.offset(), 50.0.logical_px());

        // Item above viewport -> scroll up to item_start.
        assert!(s.ensure_visible(20.0.logical_px(), 50.0.logical_px()));
        assert_eq!(s.offset(), 20.0.logical_px());

        // Virtualized range with 25px rows at offset 20..120 -> rows 0..5 + overscan 1 = 0..6.
        assert_eq!(s.visible_range(20, 25.0.logical_px(), 1), 0..6);
        s.set_offset(100.0.logical_px());
        // Visible 100..200 -> rows 4..8, overscan 1 -> 3..9.
        assert_eq!(s.visible_range(20, 25.0.logical_px(), 1), 3..9);

        let (thumb_off, thumb_sz) = s
            .thumb_metrics(100.0.logical_px(), 12.0.logical_px())
            .expect("scrollable");
        assert!((thumb_sz.0 - 20.0).abs() < 1e-4);
        // offset 100 / max 400 = 0.25 of remaining 80px track = 20.0.
        assert!((thumb_off.0 - 20.0).abs() < 1e-4);
    }
}

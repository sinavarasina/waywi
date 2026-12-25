//! Headless numeric range / slider controller ([`SliderState`]) supporting pointer drags,
//! scroll wheel adjustments, keyboard stepping, and optional quantization without imposing visuals.

use waywi_core::geometry::LogicalPx;

use super::events::ScrollEvent;
use super::keys::{Key, KeyEvent};

/// Headless slider value, bounds, step, and drag tracker for custom range controls.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SliderState {
    min: f32,
    max: f32,
    value: f32,
    step: Option<f32>,
    dragging: bool,
}

impl Default for SliderState {
    fn default() -> Self {
        Self::new(0.0, 1.0, 0.0)
    }
}

impl SliderState {
    /// Creates a slider state over `[min, max]` initialized to `value` (clamped and sanitized).
    #[must_use]
    pub fn new(min: f32, max: f32, value: f32) -> Self {
        let (lo, hi) = sanitize_range(min, max);
        let mut s = Self {
            min: lo,
            max: hi,
            value: lo,
            step: None,
            dragging: false,
        };
        let _ = s.set_value(value);
        s
    }

    /// Configures a positive snapping step increment (non-positive or non-finite values disable snapping).
    #[must_use]
    pub fn with_step(mut self, step: f32) -> Self {
        self.step = (step.is_finite() && step > 0.0).then_some(step);
        let snapped = self.sanitize_value(self.value);
        self.value = snapped;
        self
    }

    #[inline]
    #[must_use]
    pub const fn value(&self) -> f32 {
        self.value
    }

    #[inline]
    #[must_use]
    pub const fn min(&self) -> f32 {
        self.min
    }

    #[inline]
    #[must_use]
    pub const fn max(&self) -> f32 {
        self.max
    }

    #[inline]
    #[must_use]
    pub const fn step(&self) -> Option<f32> {
        self.step
    }

    #[inline]
    #[must_use]
    pub const fn is_dragging(&self) -> bool {
        self.dragging
    }

    /// Normalized position in `0.0..=1.0` (`0.0` when `min == max`).
    #[must_use]
    pub fn fraction(&self) -> f32 {
        let span = self.max - self.min;
        if span <= f32::EPSILON {
            0.0
        } else {
            ((self.value - self.min) / span).clamp(0.0, 1.0)
        }
    }

    /// Updates `[min, max]` and re-clamps `value` into the new range.
    pub fn set_range(&mut self, min: f32, max: f32) {
        let (lo, hi) = sanitize_range(min, max);
        self.min = lo;
        self.max = hi;
        self.value = self.sanitize_value(self.value);
    }

    /// Sets `value` (sanitized, step-snapped, and clamped to `[min, max]`). Returns `true` if changed.
    pub fn set_value(&mut self, value: f32) -> bool {
        if !value.is_finite() {
            return false;
        }
        let next = self.sanitize_value(value);
        if (next - self.value).abs() > f32::EPSILON {
            self.value = next;
            true
        } else {
            false
        }
    }

    /// Sets value from a normalized `0.0..=1.0` fraction. Returns `true` if changed.
    pub fn set_fraction(&mut self, fraction: f32) -> bool {
        if !fraction.is_finite() {
            return false;
        }
        let f = fraction.clamp(0.0, 1.0);
        self.set_value(self.min + (self.max - self.min) * f)
    }

    /// Begins a pointer drag at `local_pos` along a track of `track_extent`, updating the value.
    pub fn begin_drag(&mut self, local_pos: LogicalPx, track_extent: LogicalPx) -> bool {
        self.dragging = true;
        self.update_from_track_pos(local_pos, track_extent)
    }

    /// Updates the value during an active pointer drag. No-op while not dragging.
    pub fn drag_to(&mut self, local_pos: LogicalPx, track_extent: LogicalPx) -> bool {
        if !self.dragging {
            return false;
        }
        self.update_from_track_pos(local_pos, track_extent)
    }

    /// Ends an active pointer drag, returning `true` if a drag was in progress.
    pub fn end_drag(&mut self) -> bool {
        let was = self.dragging;
        self.dragging = false;
        was
    }

    /// Applies a scroll event (wheel up / negative `delta_y` increases value by `step_delta`).
    pub fn apply_scroll(&mut self, ev: &ScrollEvent, step_delta: f32) -> bool {
        if !step_delta.is_finite() || step_delta <= 0.0 {
            return false;
        }
        let ticks = if ev.discrete_y != 0 {
            -(ev.discrete_y as f32)
        } else if ev.delta_y.0.abs() > f32::EPSILON {
            -(ev.delta_y.0 / 15.0)
        } else {
            0.0
        };
        if ticks.abs() <= f32::EPSILON {
            return false;
        }
        self.set_value(self.value + ticks * step_delta)
    }

    /// Applies standard slider keyboard controls (`Left`/`Right`/`Up`/`Down`/`PageUp`/`PageDown`/`Home`/`End`).
    pub fn apply_key(&mut self, ev: &KeyEvent) -> bool {
        let base_step = self
            .step
            .unwrap_or_else(|| ((self.max - self.min) * 0.05).max(f32::EPSILON));
        match ev.key {
            Key::Right | Key::Up | Key::Plus => self.set_value(self.value + base_step),
            Key::Left | Key::Down | Key::Minus => self.set_value(self.value - base_step),
            Key::PageUp => self.set_value(self.value + base_step * 10.0),
            Key::PageDown => self.set_value(self.value - base_step * 10.0),
            Key::Home => self.set_value(self.min),
            Key::End => self.set_value(self.max),
            _ => false,
        }
    }

    fn update_from_track_pos(&mut self, local_pos: LogicalPx, track_extent: LogicalPx) -> bool {
        if !local_pos.0.is_finite() || !track_extent.0.is_finite() || track_extent.0 <= 0.0 {
            return false;
        }
        self.set_fraction(local_pos.0 / track_extent.0)
    }

    fn sanitize_value(&self, raw: f32) -> f32 {
        let clamped = raw.clamp(self.min, self.max);
        if let Some(step) = self.step {
            let steps = ((clamped - self.min) / step).round();
            (self.min + steps * step).clamp(self.min, self.max)
        } else {
            clamped
        }
    }
}

fn sanitize_range(min: f32, max: f32) -> (f32, f32) {
    let a = if min.is_finite() { min } else { 0.0 };
    let b = if max.is_finite() { max } else { a };
    if a <= b { (a, b) } else { (b, a) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{Modifiers, ScrollSource};
    use waywi_core::geometry::Point;

    #[test]
    fn slider_drag_step_scroll_key_and_nan_safety() {
        let mut s = SliderState::new(0.0, 100.0, 50.0).with_step(5.0);
        assert_eq!(s.value(), 50.0);
        assert!((s.fraction() - 0.5).abs() < 1e-5);

        // NaN / Inf ignored safely.
        assert!(!s.set_value(f32::NAN));
        assert!(!s.set_value(f32::INFINITY));
        assert_eq!(s.value(), 50.0);

        // Drag outside active drag is a no-op.
        assert!(!s.drag_to(LogicalPx(100.0), LogicalPx(200.0)));
        assert!(s.begin_drag(LogicalPx(54.0), LogicalPx(200.0))); // 27% -> snaps to 25
        assert_eq!(s.value(), 25.0);
        assert!(s.is_dragging());
        assert!(s.drag_to(LogicalPx(190.0), LogicalPx(200.0))); // 95% -> 95
        assert_eq!(s.value(), 95.0);
        assert!(s.end_drag());
        assert!(!s.is_dragging());

        // Keyboard stepping.
        let key_ev = |k: Key| KeyEvent {
            key: k,
            modifiers: Modifiers::empty(),
            repeat: false,
            utf8: None,
        };
        assert!(s.apply_key(&key_ev(Key::Right)));
        assert_eq!(s.value(), 100.0);
        assert!(!s.apply_key(&key_ev(Key::Right))); // already at max
        assert!(s.apply_key(&key_ev(Key::Home)));
        assert_eq!(s.value(), 0.0);
        assert!(s.apply_key(&key_ev(Key::PageUp)));
        assert_eq!(s.value(), 50.0);

        // Wheel scroll up (discrete_y = -1) increases value.
        let scroll = ScrollEvent {
            position: Point::ZERO,
            local_position: Point::ZERO,
            delta_x: LogicalPx::ZERO,
            delta_y: LogicalPx(-15.0),
            discrete_x: 0,
            discrete_y: -1,
            source: ScrollSource::Wheel,
            stop_x: false,
            stop_y: false,
            modifiers: Modifiers::empty(),
        };
        assert!(s.apply_scroll(&scroll, 10.0));
        assert_eq!(s.value(), 60.0);
    }
}

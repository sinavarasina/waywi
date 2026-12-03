//! Stateless time-based [`Tween`] and multi-stop [`Keyframes`] samplers.

use std::time::Duration;

use super::easing::Easing;
use super::lerp::Lerp;
use super::transition::RepeatMode;

/// Stateless time-based interpolation descriptor between two [`Lerp`] values, with optional
/// start `delay` and [`RepeatMode`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tween<T: Lerp> {
    pub from: T,
    pub to: T,
    pub duration: Duration,
    pub easing: Easing,
    pub delay: Duration,
    pub repeat: RepeatMode,
}

impl<T: Lerp> Tween<T> {
    #[must_use]
    pub const fn new(from: T, to: T, duration: Duration, easing: Easing) -> Self {
        Self {
            from,
            to,
            duration,
            easing,
            delay: Duration::ZERO,
            repeat: RepeatMode::Once,
        }
    }

    #[must_use]
    pub const fn delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    #[must_use]
    pub const fn repeat(mut self, repeat: RepeatMode) -> Self {
        self.repeat = repeat;
        self
    }

    #[must_use]
    pub fn sample_at(&self, elapsed: Duration) -> T {
        if elapsed < self.delay {
            return self.from.clone();
        }
        let active_elapsed = elapsed.saturating_sub(self.delay);
        let dur = self.duration.as_secs_f32();
        if dur <= 0.0 {
            return self.to.clone();
        }
        let raw_t = match self.repeat {
            RepeatMode::Once => {
                if active_elapsed >= self.duration {
                    return self.to.clone();
                }
                (active_elapsed.as_secs_f32() / dur).clamp(0.0, 1.0)
            }
            RepeatMode::Loop => {
                let cycles = active_elapsed.as_secs_f32() / dur;
                cycles.fract().clamp(0.0, 1.0)
            }
            RepeatMode::PingPong => {
                let cycles = active_elapsed.as_secs_f32() / dur;
                let phase = cycles.fract().clamp(0.0, 1.0);
                if (cycles.floor() as u64).is_multiple_of(2) {
                    phase
                } else {
                    1.0 - phase
                }
            }
        };
        let eased = self.easing.sample(raw_t);
        self.from.lerp(&self.to, eased)
    }

    /// Returns `true` when this tween has settled.
    ///
    /// Note: [`RepeatMode::Loop`] and [`RepeatMode::PingPong`] never finish automatically when
    /// `duration > 0`.
    #[must_use]
    pub fn is_finished(&self, elapsed: Duration) -> bool {
        if self.duration.is_zero() {
            return elapsed >= self.delay;
        }
        match self.repeat {
            RepeatMode::Once => elapsed >= self.delay.saturating_add(self.duration),
            RepeatMode::Loop | RepeatMode::PingPong => false,
        }
    }
}

/// Single stop inside a [`Keyframes`] timeline (`offset` in `0.0..=1.0`, `easing` applied when
/// interpolating *into* this keyframe from the previous stop).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Keyframe<T: Lerp> {
    pub offset: f32,
    pub value: T,
    pub easing: Easing,
}

impl<T: Lerp> Keyframe<T> {
    #[must_use]
    pub fn new(offset: f32, value: T, easing: Easing) -> Self {
        Self {
            offset: offset.clamp(0.0, 1.0),
            value,
            easing,
        }
    }
}

/// Multi-stop keyframe timeline sorted by normalized `offset` in `0.0..=1.0` with $O(\log N)$
/// zero-allocation sampling.
#[derive(Debug, Clone, PartialEq)]
pub struct Keyframes<T: Lerp> {
    stops: Vec<Keyframe<T>>,
}

impl<T: Lerp> Keyframes<T> {
    /// Builds a sorted [`Keyframes`] sequence from an iterator of [`Keyframe`] stops.
    #[must_use]
    pub fn new(stops: impl IntoIterator<Item = Keyframe<T>>) -> Self {
        let mut stops: Vec<Keyframe<T>> = stops.into_iter().collect();
        stops.sort_by(|a, b| a.offset.total_cmp(&b.offset));
        Self { stops }
    }

    #[must_use]
    pub fn stops(&self) -> &[Keyframe<T>] {
        &self.stops
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.stops.is_empty()
    }

    /// Evaluates the keyframe sequence at normalized progress `t` in `0.0..=1.0`.
    /// Returns `None` only when `self` contains zero stops.
    #[must_use]
    pub fn sample(&self, t: f32) -> Option<T> {
        let first = self.stops.first()?;
        if self.stops.len() == 1 || !t.is_finite() || t <= first.offset {
            return Some(first.value.clone());
        }
        let last = self.stops.last()?;
        if t >= last.offset {
            return Some(last.value.clone());
        }
        // Binary search for the first stop with `offset >= t`.
        let idx = self.stops.partition_point(|kf| kf.offset < t);
        let prev = &self.stops[idx.saturating_sub(1)];
        let next = &self.stops[idx];
        let span = next.offset - prev.offset;
        if span <= f32::EPSILON {
            return Some(next.value.clone());
        }
        let local_t = ((t - prev.offset) / span).clamp(0.0, 1.0);
        let eased = next.easing.sample(local_t);
        Some(prev.value.lerp(&next.value, eased))
    }
}

//! Headless animated value controller ([`Animated<T>`]) backed by [`Motion<T>`].

use std::time::{Duration, Instant};

use super::easing::Easing;
use super::lerp::Lerp;
use super::motion::Motion;
use super::spring::SpringConfig;
use super::transition::TransitionSpec;

/// Headless, pure-mechanism animated value controller for `Application::State` (peer of
/// [`ScrollState`](crate::input::ScrollState) and
/// [`TextInputState`](crate::input::TextInputState)).
///
/// Wraps [`Motion<T>`] so any [`Lerp`] value supports eased tweens, damped harmonic springs,
/// start delays, repetition modes, and velocity-preserving mid-flight retargeting.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Animated<T: Lerp + PartialEq> {
    motion: Motion<T>,
}

impl<T: Lerp + PartialEq> Animated<T> {
    #[must_use]
    pub fn new(initial: T) -> Self {
        Self {
            motion: Motion::new(initial),
        }
    }

    /// Starts or retargets an animation toward `target` using any [`TransitionSpec`] (tween or
    /// spring, with optional delay/repeat).
    pub fn animate_to(&mut self, target: T, spec: TransitionSpec, now: Instant) {
        self.motion.retarget(target, spec, now);
    }

    /// Convenience helper for starting or retargeting a damped spring transition toward `target`.
    pub fn spring_to(&mut self, target: T, config: SpringConfig, now: Instant) {
        self.motion
            .retarget(target, TransitionSpec::spring(config), now);
    }

    /// Convenience helper for starting or retargeting a one-shot eased tween toward `target`.
    pub fn transition_to(&mut self, target: T, duration: Duration, easing: Easing, now: Instant) {
        self.motion
            .retarget(target, TransitionSpec::tween(duration, easing), now);
    }

    /// Immediately jumps to `value` and stops animating.
    pub fn snap_to(&mut self, value: T) {
        self.motion.snap_to(value);
    }

    /// Samples and updates the current value at `now`, returning the interpolated value.
    pub fn sample(&mut self, now: Instant) -> T {
        let _ = self.motion.advance(now);
        self.motion.value().clone()
    }

    #[inline]
    #[must_use]
    pub fn value(&self) -> T {
        self.motion.value().clone()
    }

    #[inline]
    #[must_use]
    pub fn target(&self) -> T {
        self.motion.target().clone()
    }

    #[inline]
    #[must_use]
    pub fn is_animating(&self, now: Instant) -> bool {
        self.motion.is_active_at(now)
    }
}

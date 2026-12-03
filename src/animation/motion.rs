//! Unified [`Motion<T>`] animation driver supporting eased tweens, damped springs, start delays,
//! repetition modes, and velocity-preserving mid-flight retargeting.

use std::time::{Duration, Instant};

use super::easing::Easing;
use super::lerp::Lerp;
use super::spring::{Spring, SpringConfig};
use super::transition::{RepeatMode, TransitionKind, TransitionSpec};
use super::tween::Tween;

/// Result returned by [`Motion::tick`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MotionTick<T> {
    /// Current interpolated value at the ticked timestamp.
    pub value: T,
    /// `true` when the value moved or the motion settled on this tick.
    pub changed: bool,
    /// `true` when the motion still needs future animation ticks.
    pub active: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum MotionDriver {
    Tween {
        duration: Duration,
        easing: Easing,
        delay: Duration,
        repeat: RepeatMode,
        started_at: Instant,
    },
    Spring {
        /// Normalized progress spring advancing from `0.0` (`from`) to `1.0` (`target`).
        spring: Spring,
        delay: Duration,
        started_at: Instant,
        last_tick: Instant,
    },
}

/// Unified motion controller driving any [`Lerp`] value with either an eased tween or a damped
/// harmonic spring, preserving position and scalar momentum across mid-flight retargets.
///
/// Used as the single underlying engine for both [`Animated<T>`](super::Animated) and WayWi's
/// opt-in retained element transitions.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Motion<T: Lerp + PartialEq> {
    from: T,
    target: T,
    current: T,
    driver: Option<MotionDriver>,
}

impl<T: Lerp + PartialEq> Motion<T> {
    /// Creates a settled motion at `initial` with zero active drivers.
    #[must_use]
    pub fn new(initial: T) -> Self {
        Self {
            from: initial.clone(),
            target: initial.clone(),
            current: initial,
            driver: None,
        }
    }

    #[inline]
    #[must_use]
    pub fn value(&self) -> &T {
        &self.current
    }

    #[inline]
    #[must_use]
    pub fn target(&self) -> &T {
        &self.target
    }

    /// Returns `true` when a tween or spring driver is still active.
    #[inline]
    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.driver.is_some()
    }

    /// Immediately jumps to `value` and clears any active motion driver.
    pub fn snap_to(&mut self, value: T) {
        self.from = value.clone();
        self.target = value.clone();
        self.current = value;
        self.driver = None;
    }

    /// Retargets this motion to `new_target` using `spec` starting at `now`.
    ///
    /// If the motion is already in flight, it first evaluates up to `now` so `from` rebases
    /// continuously from the current visual value; for spring transitions, scalar progress
    /// velocity is preserved across retargets.
    pub fn retarget(&mut self, new_target: T, spec: TransitionSpec, now: Instant) {
        if self.target == new_target {
            return;
        }
        // Advance up to `now` so rebasing starts from the exact visual position at `now`.
        let prev_spring_vel = if self.driver.is_some() {
            let _ = self.advance(now);
            match self.driver {
                Some(MotionDriver::Spring { spring, .. }) => {
                    Some((spring.value(), spring.velocity()))
                }
                _ => None,
            }
        } else {
            None
        };

        let reversed = new_target == self.from;
        self.from = self.current.clone();
        self.target = new_target;

        if self.current == self.target {
            self.driver = None;
            return;
        }

        match spec.kind {
            TransitionKind::Tween { duration, easing } => {
                if duration.is_zero() && spec.delay.is_zero() {
                    self.current = self.target.clone();
                    self.driver = None;
                } else {
                    self.driver = Some(MotionDriver::Tween {
                        duration,
                        easing,
                        delay: spec.delay,
                        repeat: spec.repeat,
                        started_at: now,
                    });
                }
            }
            TransitionKind::Spring(cfg) => {
                let mut spring = Spring::new(0.0, cfg);
                spring.set_target(1.0);
                if let Some((prev_p, prev_v)) = prev_spring_vel {
                    // Scale progress velocity smoothly when reversing or retargeting mid-flight.
                    let carry = if reversed {
                        let span = prev_p.abs().max(0.25);
                        (-prev_v / span).clamp(-20.0, 20.0)
                    } else {
                        let remaining = (1.0 - prev_p).abs().max(0.25);
                        (prev_v / remaining).clamp(-20.0, 20.0)
                    };
                    spring.impulse(carry);
                }
                self.driver = Some(MotionDriver::Spring {
                    spring,
                    delay: spec.delay,
                    started_at: now,
                    last_tick: now,
                });
            }
        }
    }

    /// Advances the motion up to `now`, returning `true` if `value()` changed or the motion
    /// settled on this step.
    pub fn advance(&mut self, now: Instant) -> bool {
        let Some(driver) = self.driver else {
            return false;
        };
        let prev = self.current.clone();
        match driver {
            MotionDriver::Tween {
                duration,
                easing,
                delay,
                repeat,
                started_at,
            } => {
                let elapsed = now.saturating_duration_since(started_at);
                let tw = Tween::new(self.from.clone(), self.target.clone(), duration, easing)
                    .delay(delay)
                    .repeat(repeat);
                self.current = tw.sample_at(elapsed);
                if tw.is_finished(elapsed) {
                    self.current = self.target.clone();
                    self.driver = None;
                }
                self.current != prev || self.driver.is_none()
            }
            MotionDriver::Spring {
                mut spring,
                delay,
                started_at,
                last_tick,
            } => {
                let active_start = started_at.checked_add(delay).unwrap_or(started_at);
                if now <= active_start {
                    self.driver = Some(MotionDriver::Spring {
                        spring,
                        delay,
                        started_at,
                        last_tick: active_start,
                    });
                    return false;
                }
                let effective_prev = last_tick.max(active_start);
                let dt = now.saturating_duration_since(effective_prev);
                let p = spring.advance(dt);
                if spring.is_settled() {
                    self.current = self.target.clone();
                    self.driver = None;
                } else {
                    self.current = self.from.lerp(&self.target, p);
                    self.driver = Some(MotionDriver::Spring {
                        spring,
                        delay,
                        started_at,
                        last_tick: now,
                    });
                }
                self.current != prev || self.driver.is_none()
            }
        }
    }

    /// Advances up to `now` and returns a structured [`MotionTick`] snapshot.
    pub fn tick(&mut self, now: Instant) -> MotionTick<T> {
        let changed = self.advance(now);
        MotionTick {
            value: self.current.clone(),
            changed,
            active: self.driver.is_some(),
        }
    }

    /// Returns whether this motion would still be active at timestamp `now` without mutating state.
    #[must_use]
    pub fn is_active_at(&self, now: Instant) -> bool {
        match self.driver {
            None => false,
            Some(MotionDriver::Tween {
                duration,
                delay,
                repeat,
                started_at,
                ..
            }) => {
                let elapsed = now.saturating_duration_since(started_at);
                if duration.is_zero() {
                    return elapsed < delay;
                }
                match repeat {
                    RepeatMode::Once => elapsed < delay.saturating_add(duration),
                    RepeatMode::Loop | RepeatMode::PingPong => true,
                }
            }
            Some(MotionDriver::Spring { spring, .. }) => !spring.is_settled(),
        }
    }
}

/// Scalar `f32` motion helper preserving exact physical spring units (`value` & `velocity`) for
/// component-wise transform/scalar retained transitions.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ScalarMotion {
    from: f32,
    target: f32,
    current: f32,
    driver: Option<MotionDriver>,
}

impl ScalarMotion {
    pub(crate) fn new(initial: f32) -> Self {
        Self {
            from: initial,
            target: initial,
            current: initial,
            driver: None,
        }
    }

    #[inline]
    pub(crate) fn value(&self) -> f32 {
        self.current
    }

    #[inline]
    pub(crate) fn is_active(&self) -> bool {
        self.driver.is_some()
    }

    pub(crate) fn retarget(&mut self, new_target: f32, spec: TransitionSpec, now: Instant) {
        if (self.target - new_target).abs() <= f32::EPSILON {
            return;
        }
        let prev_spring = if self.driver.is_some() {
            let _ = self.advance(now);
            match self.driver {
                Some(MotionDriver::Spring { spring, .. }) => Some(spring),
                _ => None,
            }
        } else {
            None
        };
        self.from = self.current;
        self.target = new_target;
        if (self.current - new_target).abs() <= 1e-4 && spec.delay.is_zero() {
            self.current = new_target;
            self.driver = None;
            return;
        }
        match spec.kind {
            TransitionKind::Tween { duration, easing } => {
                if duration.is_zero() && spec.delay.is_zero() {
                    self.current = new_target;
                    self.driver = None;
                } else {
                    self.driver = Some(MotionDriver::Tween {
                        duration,
                        easing,
                        delay: spec.delay,
                        repeat: spec.repeat,
                        started_at: now,
                    });
                }
            }
            TransitionKind::Spring(cfg) => {
                let mut sp = match prev_spring {
                    Some(prev) => {
                        let mut s = Spring::new(self.current, cfg);
                        s.impulse(prev.velocity());
                        s
                    }
                    None => Spring::new(self.current, cfg),
                };
                sp.set_target(new_target);
                self.driver = Some(MotionDriver::Spring {
                    spring: sp,
                    delay: spec.delay,
                    started_at: now,
                    last_tick: now,
                });
            }
        }
    }

    pub(crate) fn advance(&mut self, now: Instant) -> bool {
        let Some(driver) = self.driver else {
            return false;
        };
        let prev = self.current;
        match driver {
            MotionDriver::Tween {
                duration,
                easing,
                delay,
                repeat,
                started_at,
            } => {
                let elapsed = now.saturating_duration_since(started_at);
                let tw = Tween::new(self.from, self.target, duration, easing)
                    .delay(delay)
                    .repeat(repeat);
                self.current = tw.sample_at(elapsed);
                if tw.is_finished(elapsed) {
                    self.current = self.target;
                    self.driver = None;
                }
                (self.current - prev).abs() > f32::EPSILON || self.driver.is_none()
            }
            MotionDriver::Spring {
                mut spring,
                delay,
                started_at,
                last_tick,
            } => {
                let active_start = started_at.checked_add(delay).unwrap_or(started_at);
                if now <= active_start {
                    self.driver = Some(MotionDriver::Spring {
                        spring,
                        delay,
                        started_at,
                        last_tick: active_start,
                    });
                    return false;
                }
                let effective_prev = last_tick.max(active_start);
                let dt = now.saturating_duration_since(effective_prev);
                self.current = spring.advance(dt);
                if spring.is_settled() {
                    self.current = self.target;
                    self.driver = None;
                } else {
                    self.driver = Some(MotionDriver::Spring {
                        spring,
                        delay,
                        started_at,
                        last_tick: now,
                    });
                }
                (self.current - prev).abs() > f32::EPSILON || self.driver.is_none()
            }
        }
    }
}

#[allow(dead_code)]
const _: fn(SpringConfig) -> TransitionSpec = TransitionSpec::spring;

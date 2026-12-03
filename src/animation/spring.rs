//! Sub-stepped damped harmonic [`Spring`] physics and [`SpringConfig`].

use std::time::Duration;

/// Maximum physics sub-step (4 ms) for unconditional spring stability across frame hitches.
const SPRING_MAX_STEP_SECS: f32 = 0.004;

/// Physical parameters for damped harmonic [`Spring`] integration.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringConfig {
    pub stiffness: f32,
    pub damping: f32,
    pub mass: f32,
    pub rest_delta: f32,
    pub rest_velocity: f32,
}

impl Default for SpringConfig {
    fn default() -> Self {
        Self::critically_damped(220.0)
    }
}

impl SpringConfig {
    /// Creates a spring with explicit `stiffness` (`k`) and `damping` (`c`), `mass = 1.0`.
    #[must_use]
    pub const fn new(stiffness: f32, damping: f32) -> Self {
        Self {
            stiffness,
            damping,
            mass: 1.0,
            rest_delta: 0.001,
            rest_velocity: 0.001,
        }
    }

    /// Creates a critically damped spring (`c = 2 * sqrt(k * m)`) with zero overshoot.
    #[must_use]
    pub fn critically_damped(stiffness: f32) -> Self {
        let k = stiffness.max(1e-3);
        Self::new(k, 2.0 * k.sqrt())
    }

    #[must_use]
    pub const fn with_mass(mut self, mass: f32) -> Self {
        self.mass = mass;
        self
    }

    #[must_use]
    pub const fn with_precision(mut self, rest_delta: f32, rest_velocity: f32) -> Self {
        self.rest_delta = rest_delta;
        self.rest_velocity = rest_velocity;
        self
    }
}

/// Sub-stepped damped harmonic spring controller (`Copy`, zero allocations) with automatic
/// settlement detection so animations reach exact targets and stop waking the event loop.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spring {
    value: f32,
    target: f32,
    velocity: f32,
    config: SpringConfig,
    settled: bool,
}

impl Spring {
    #[must_use]
    pub const fn new(initial: f32, config: SpringConfig) -> Self {
        Self {
            value: initial,
            target: initial,
            velocity: 0.0,
            config,
            settled: true,
        }
    }

    #[inline]
    #[must_use]
    pub const fn value(&self) -> f32 {
        self.value
    }

    #[inline]
    #[must_use]
    pub const fn target(&self) -> f32 {
        self.target
    }

    #[inline]
    #[must_use]
    pub const fn velocity(&self) -> f32 {
        self.velocity
    }

    #[inline]
    #[must_use]
    pub const fn config(&self) -> SpringConfig {
        self.config
    }

    #[inline]
    #[must_use]
    pub const fn is_settled(&self) -> bool {
        self.settled
    }

    /// Sets a new target value, preserving current position and velocity for smooth retargeting.
    pub fn set_target(&mut self, target: f32) {
        if !target.is_finite() {
            return;
        }
        if (self.target - target).abs() > f32::EPSILON {
            self.target = target;
            self.settled = false;
        }
    }

    /// Updates spring physical parameters while preserving current value and velocity.
    pub fn set_config(&mut self, config: SpringConfig) {
        self.config = config;
    }

    /// Immediately jumps to `value` with zero velocity (`is_settled() == true`).
    pub fn snap_to(&mut self, value: f32) {
        if !value.is_finite() {
            return;
        }
        self.value = value;
        self.target = value;
        self.velocity = 0.0;
        self.settled = true;
    }

    /// Adds an instantaneous velocity impulse (in units/second), waking the spring.
    pub fn impulse(&mut self, velocity_delta: f32) {
        if velocity_delta.is_finite() && velocity_delta.abs() > f32::EPSILON {
            self.velocity += velocity_delta;
            self.settled = false;
        }
    }

    /// Advances the spring physics by `dt` (clamped at 250 ms and sub-stepped at <= 4 ms for
    /// unconditional numerical stability) and returns the updated value.
    pub fn advance(&mut self, dt: Duration) -> f32 {
        if self.settled {
            return self.value;
        }
        if !self.target.is_finite() {
            self.velocity = 0.0;
            self.settled = true;
            return self.value;
        }
        if !self.value.is_finite() || !self.velocity.is_finite() {
            self.value = self.target;
            self.velocity = 0.0;
            self.settled = true;
            return self.value;
        }
        let mut remaining = dt.as_secs_f32().min(0.25);
        if !remaining.is_finite() || remaining <= 0.0 {
            return self.value;
        }
        let k = if self.config.stiffness.is_finite() {
            self.config.stiffness.clamp(1e-3, 1e6)
        } else {
            220.0
        };
        let c = if self.config.damping.is_finite() {
            self.config.damping.clamp(0.0, 1e5)
        } else {
            2.0 * k.sqrt()
        };
        let inv_m = 1.0
            / if self.config.mass.is_finite() {
                self.config.mass.clamp(1e-3, 1e4)
            } else {
                1.0
            };
        let rest_delta = if self.config.rest_delta.is_finite() {
            self.config.rest_delta.max(1e-6)
        } else {
            0.001
        };
        let rest_velocity = if self.config.rest_velocity.is_finite() {
            self.config.rest_velocity.max(1e-6)
        } else {
            0.001
        };

        while remaining > 0.0 {
            let step = remaining.min(SPRING_MAX_STEP_SECS);
            remaining -= step;

            let disp = self.value - self.target;
            let accel = (-k * disp - c * self.velocity) * inv_m;
            self.velocity += accel * step;
            self.value += self.velocity * step;
            if !self.value.is_finite() || !self.velocity.is_finite() {
                self.value = self.target;
                self.velocity = 0.0;
                self.settled = true;
                return self.value;
            }
        }

        if (self.value - self.target).abs() <= rest_delta && self.velocity.abs() <= rest_velocity {
            self.value = self.target;
            self.velocity = 0.0;
            self.settled = true;
        }
        self.value
    }
}

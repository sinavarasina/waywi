//! Declarative transition specifications ([`TransitionSpec`], [`TransitionKind`], [`RepeatMode`],
//! and [`MotionPreference`]).

use std::time::Duration;

use super::easing::Easing;
use super::spring::SpringConfig;

/// Controls whether opt-in retained element transitions animate smoothly or snap immediately to
/// their declared target values (accessibility reduced-motion support).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum MotionPreference {
    /// Run all opt-in retained transitions normally.
    #[default]
    Full,
    /// Snap retained transitions immediately to their declared targets (zero animation frames).
    Reduced,
}

/// Repetition behavior for time-based [`Tween`](super::Tween) and [`Motion`](super::Motion)
/// animations.
///
/// Note: [`RepeatMode::Loop`] and [`RepeatMode::PingPong`] never finish on their own; to preserve
/// WayWi's zero-idle-CPU policy, remove [`Animation::frames`](super::Animation::frames) or stop
/// the transition once no longer needed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum RepeatMode {
    /// Play once from start to end and settle cleanly (default).
    #[default]
    Once,
    /// Repeat indefinitely from `from -> to`, wrapping back to `from` after each cycle.
    Loop,
    /// Oscillate indefinitely `from -> to -> from -> ...`.
    PingPong,
}

/// Underlying interpolation driver selected by a [`TransitionSpec`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TransitionKind {
    Tween { duration: Duration, easing: Easing },
    Spring(SpringConfig),
}

/// Declarative transition specification for [`Motion`](super::Motion), [`Animated`](super::Animated),
/// and opt-in retained element transitions.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransitionSpec {
    pub kind: TransitionKind,
    pub delay: Duration,
    pub repeat: RepeatMode,
}

impl Default for TransitionSpec {
    fn default() -> Self {
        Self::tween(Duration::from_millis(180), Easing::CubicOut)
    }
}

impl TransitionSpec {
    /// Creates a time-based tween specification with zero delay and [`RepeatMode::Once`].
    #[must_use]
    pub const fn tween(duration: Duration, easing: Easing) -> Self {
        Self {
            kind: TransitionKind::Tween { duration, easing },
            delay: Duration::ZERO,
            repeat: RepeatMode::Once,
        }
    }

    /// Creates a physics-driven spring specification with zero delay and [`RepeatMode::Once`].
    #[must_use]
    pub const fn spring(config: SpringConfig) -> Self {
        Self {
            kind: TransitionKind::Spring(config),
            delay: Duration::ZERO,
            repeat: RepeatMode::Once,
        }
    }

    /// Delays the start of this transition by `delay`.
    #[must_use]
    pub const fn delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    /// Sets the repetition mode ([`RepeatMode::Once`], [`RepeatMode::Loop`], or
    /// [`RepeatMode::PingPong`]) for tween-based transitions.
    #[must_use]
    pub const fn repeat(mut self, repeat: RepeatMode) -> Self {
        self.repeat = repeat;
        self
    }
}

/// Controls how a departing ghost element participates in sibling layout during its `.exit(...)`
/// animation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ExitLayout {
    /// Departing ghost remains in sibling flow until its exit animation finishes (default).
    #[default]
    InFlow,
    /// Departing ghost detaches out of flow at its last resolved bounds while remaining siblings
    /// reflow immediately (pairs cleanly with `.transition_layout(...)` on siblings).
    OutOfFlow,
}

/// Declarative mount (`.enter(...)`) or unmount (`.exit(...)`) transition specification driving
/// `opacity` and/or `transform` with a [`TransitionSpec`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PresenceTransition {
    pub spec: TransitionSpec,
    /// Initial opacity on mount (for `.enter`) or target opacity on unmount (for `.exit`).
    pub opacity: Option<f32>,
    /// Initial transform on mount (for `.enter`) or target transform on unmount (for `.exit`).
    pub transform: Option<crate::geometry::Transform>,
}

impl PresenceTransition {
    /// Creates an empty presence transition with `spec`; chain `.opacity(...)` and/or
    /// `.transform(...)`.
    #[must_use]
    pub const fn new(spec: TransitionSpec) -> Self {
        Self {
            spec,
            opacity: None,
            transform: None,
        }
    }

    /// Creates a pure fade transition (`opacity = 0.0`).
    #[must_use]
    pub const fn fade(spec: TransitionSpec) -> Self {
        Self {
            spec,
            opacity: Some(0.0),
            transform: None,
        }
    }

    /// Creates a combined fade + translation slide transition (`opacity = 0.0`,
    /// `Transform::translate(dx, dy)`).
    #[must_use]
    pub fn fade_slide(
        spec: TransitionSpec,
        dx: crate::geometry::LogicalPx,
        dy: crate::geometry::LogicalPx,
    ) -> Self {
        Self {
            spec,
            opacity: Some(0.0),
            transform: Some(crate::geometry::Transform::identity().translate(dx, dy)),
        }
    }

    /// Creates a combined fade + uniform scale transition (`opacity = 0.0`,
    /// `Transform::identity().scale(scale)`).
    #[must_use]
    pub fn fade_scale(spec: TransitionSpec, scale: f32) -> Self {
        Self {
            spec,
            opacity: Some(0.0),
            transform: Some(crate::geometry::Transform::identity().scale(scale)),
        }
    }

    /// Sets the enter-from / exit-to opacity (`0.0..=1.0`).
    #[must_use]
    pub fn opacity(mut self, opacity: f32) -> Self {
        self.opacity = Some(opacity.clamp(0.0, 1.0));
        self
    }

    /// Sets the enter-from / exit-to [`Transform`](crate::geometry::Transform).
    #[must_use]
    pub const fn transform(mut self, transform: crate::geometry::Transform) -> Self {
        self.transform = Some(transform);
        self
    }
}

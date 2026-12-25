//! Pure-mechanism animation primitives, unified [`Motion<T>`] engine, and declarative
//! [`TransitionSpec`] descriptors.
//!
//! Designed around WayWi's zero-idle-CPU policy:
//! - Mathematical primitives ([`Easing`], [`Lerp`], [`SpringConfig`], [`Spring`], [`Tween`],
//!   [`Keyframes`], [`Motion`], [`Animated`]) are zero-dependency and deterministic.
//! - Opt-in retained element transitions advance directly on retained nodes without rebuilding
//!   `view(state)` and stop completely the instant they settle.

mod animated;
mod easing;
mod lerp;
mod motion;
mod spring;
mod transition;
mod tween;

pub use animated::Animated;
pub use easing::Easing;
pub use lerp::Lerp;
pub(crate) use motion::ScalarMotion;
pub use motion::{Motion, MotionTick};
pub use spring::{Spring, SpringConfig};
pub use transition::{
    ExitLayout, MotionPreference, PresenceTransition, RepeatMode, TransitionKind, TransitionSpec,
};
pub use tween::{Keyframe, Keyframes, Tween};

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use waywi_core::color::Color;
    use waywi_core::geometry::LogicalPx;

    use super::*;
    use crate::style::{CornerRadius, Fill, GradientStop, LinearGradient};

    #[test]
    fn easing_curves_satisfy_endpoints_and_cubic_bezier() {
        let curves = [
            Easing::Linear,
            Easing::QuadIn,
            Easing::QuadOut,
            Easing::QuadInOut,
            Easing::CubicIn,
            Easing::CubicOut,
            Easing::CubicInOut,
            Easing::QuartOut,
            Easing::ExpoOut,
            Easing::BackOut,
            Easing::CubicBezier(0.25, 0.1, 0.25, 1.0),
        ];
        for c in curves {
            assert!((c.sample(0.0) - 0.0).abs() <= f32::EPSILON);
            assert!((c.sample(1.0) - 1.0).abs() <= f32::EPSILON);
        }
        assert!(Easing::CubicOut.sample(0.5) > 0.5);
        assert!(Easing::CubicIn.sample(0.5) < 0.5);
        assert!(Easing::BackOut.sample(0.7) > 1.0);
        assert!((Easing::CubicBezier(0.0, 0.0, 1.0, 1.0).sample(0.35) - 0.35).abs() < 1e-4);
    }

    #[test]
    fn spring_guards_against_nan_and_extreme_stiffness() {
        let mut s = Spring::new(1.0, SpringConfig::new(f32::NAN, f32::INFINITY));
        s.set_target(f32::NAN);
        assert!(s.is_settled());
        s.set_target(2.0);
        s.impulse(f32::NAN);
        for _ in 0..400 {
            let v = s.advance(Duration::from_millis(16));
            assert!(v.is_finite());
            if s.is_settled() {
                break;
            }
        }
        assert!(s.is_settled());
        assert!((s.value() - 2.0).abs() < 1e-4);

        let mut extreme = Spring::new(0.0, SpringConfig::new(1e12, 0.0).with_mass(1e-9));
        extreme.set_target(1.0);
        for _ in 0..50 {
            let v = extreme.advance(Duration::from_millis(16));
            assert!(v.is_finite());
        }
    }

    #[test]
    fn spring_integrates_smoothly_and_auto_settles_to_exact_target() {
        let mut spring = Spring::new(0.0, SpringConfig::critically_damped(300.0));
        assert!(spring.is_settled());
        spring.set_target(100.0);
        assert!(!spring.is_settled());

        for _ in 0..200 {
            spring.advance(Duration::from_millis(8));
            if spring.is_settled() {
                break;
            }
        }
        assert!(spring.is_settled(), "spring should settle cleanly");
        assert!((spring.value() - 100.0).abs() <= f32::EPSILON);
        assert!(spring.velocity().abs() <= f32::EPSILON);
    }

    #[test]
    fn oklab_roundtrip_premultiplied_alpha_and_fast_paths() {
        let samples = [
            Color::BLACK,
            Color::WHITE,
            Color::RED,
            Color::GREEN,
            Color::BLUE,
            Color::rgba(42, 128, 219, 180),
            Color::rgba(240, 195, 30, 255),
        ];
        for c in samples {
            let rt = Color::from_oklab(c.to_oklab(), c.a);
            assert!(
                c.r.abs_diff(rt.r) <= 1,
                "r roundtrip mismatch for {c:?} -> {rt:?}"
            );
            assert!(
                c.g.abs_diff(rt.g) <= 1,
                "g roundtrip mismatch for {c:?} -> {rt:?}"
            );
            assert!(
                c.b.abs_diff(rt.b) <= 1,
                "b roundtrip mismatch for {c:?} -> {rt:?}"
            );
            assert_eq!(c.a, rt.a);
            assert_eq!(c.lerp(&Color::WHITE, 0.0), c);
            assert_eq!(c.lerp(&Color::WHITE, 1.0), Color::WHITE);
            assert_eq!(c.lerp(&c, 0.5), c);
        }

        let mid_fade = Color::TRANSPARENT.lerp(&Color::RED, 0.5);
        assert_eq!(mid_fade, Color::rgba(255, 0, 0, 128));

        assert_eq!(
            Color::rgba(0, 0, 0, 0).lerp_srgb(Color::rgba(200, 100, 50, 255), 0.5),
            Color::rgba(100, 50, 25, 128)
        );
    }

    #[test]
    fn tween_delay_repeat_and_keyframes_sampling() {
        let tw = Tween::new(0.0_f32, 100.0, Duration::from_millis(100), Easing::Linear)
            .delay(Duration::from_millis(50));
        assert!(tw.sample_at(Duration::from_millis(25)).abs() <= f32::EPSILON);
        assert!(!tw.is_finished(Duration::from_millis(100)));
        assert!((tw.sample_at(Duration::from_millis(100)) - 50.0).abs() < 1e-3);
        assert!(tw.is_finished(Duration::from_millis(150)));
        assert!((tw.sample_at(Duration::from_millis(150)) - 100.0).abs() <= f32::EPSILON);

        let pp = Tween::new(0.0_f32, 100.0, Duration::from_millis(100), Easing::Linear)
            .repeat(RepeatMode::PingPong);
        assert!(!pp.is_finished(Duration::from_secs(10)));
        assert!((pp.sample_at(Duration::from_millis(50)) - 50.0).abs() < 1e-3);
        assert!((pp.sample_at(Duration::from_millis(150)) - 50.0).abs() < 1e-3);
        assert!(pp.sample_at(Duration::from_millis(175)) < 30.0);

        let kf = Keyframes::new([
            Keyframe::new(1.0, 200.0_f32, Easing::Linear),
            Keyframe::new(0.0, 0.0_f32, Easing::Linear),
            Keyframe::new(0.5, 50.0_f32, Easing::Linear),
        ]);
        assert!((kf.sample(0.0).unwrap_or(-1.0) - 0.0).abs() <= f32::EPSILON);
        assert!((kf.sample(0.25).unwrap_or(-1.0) - 25.0).abs() <= f32::EPSILON);
        assert!((kf.sample(0.75).unwrap_or(-1.0) - 125.0).abs() <= f32::EPSILON);
        assert!((kf.sample(1.0).unwrap_or(-1.0) - 200.0).abs() <= f32::EPSILON);
    }

    #[test]
    fn animated_controller_supports_tween_spring_retarget_and_fills() {
        let t0 = Instant::now();
        let mut anim = Animated::new(Color::TRANSPARENT);
        anim.transition_to(
            Color::rgba(200, 100, 50, 255),
            Duration::from_millis(200),
            Easing::Linear,
            t0,
        );
        assert!(anim.is_animating(t0 + Duration::from_millis(50)));
        assert_eq!(
            anim.sample(t0 + Duration::from_millis(100)),
            Color::rgba(200, 100, 50, 128)
        );
        assert_eq!(
            anim.sample(t0 + Duration::from_millis(250)),
            Color::rgba(200, 100, 50, 255)
        );
        assert!(!anim.is_animating(t0 + Duration::from_millis(250)));

        let mut sp = Animated::new(0.0_f32);
        sp.spring_to(100.0, SpringConfig::critically_damped(300.0), t0);
        let mid = sp.sample(t0 + Duration::from_millis(60));
        assert!(
            mid > 10.0 && mid < 99.0,
            "expected mid-flight spring, got {mid}"
        );
        sp.spring_to(
            0.0,
            SpringConfig::critically_damped(300.0),
            t0 + Duration::from_millis(60),
        );
        let immediately_after = sp.sample(t0 + Duration::from_millis(60));
        assert!(
            (immediately_after - mid).abs() < 1e-4,
            "retarget must preserve position continuously"
        );
        let mut now = t0 + Duration::from_millis(60);
        for _ in 0..120 {
            now += Duration::from_millis(16);
            let _ = sp.sample(now);
            if !sp.is_animating(now) {
                break;
            }
        }
        assert!(!sp.is_animating(now));
        assert!(sp.value().abs() <= f32::EPSILON);

        let r0 = CornerRadius::all(LogicalPx(0.0));
        let r1 = CornerRadius::all(LogicalPx(12.0));
        assert_eq!(r0.lerp(&r1, 0.5), CornerRadius::all(LogicalPx(6.0)));

        let g0 = Fill::Linear(LinearGradient::horizontal(Color::BLACK, Color::WHITE));
        let g1 = Fill::Linear(LinearGradient::horizontal(Color::RED, Color::BLUE));
        let gm = g0.lerp(&g1, 0.5);
        assert!(matches!(gm, Fill::Linear(ref g) if g.stops.len() == 2));
        let g2 = Fill::Linear(LinearGradient::new(
            (0.0, 0.0),
            (1.0, 0.0),
            [
                GradientStop::new(0.0, Color::RED),
                GradientStop::new(0.5, Color::GREEN),
                GradientStop::new(1.0, Color::BLUE),
            ],
        ));
        assert_eq!(g0.lerp(&g2, 0.25), g0);
        assert_eq!(g0.lerp(&g2, 0.75), g2);
    }
}

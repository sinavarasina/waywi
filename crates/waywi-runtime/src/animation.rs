//! Animation primitives, [`Motion<T>`], [`Animated<T>`], and VSync [`Animation::frames`].

mod frames;

pub use self::frames::Animation;
pub use waywi_ui::animation::{
    Animated, Easing, ExitLayout, Keyframe, Keyframes, Lerp, Motion, MotionPreference, MotionTick,
    PresenceTransition, RepeatMode, Spring, SpringConfig, TransitionKind, TransitionSpec, Tween,
};

//! Accessibility reduced-motion preference shared across UI, portals, and runtime.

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

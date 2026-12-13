//! Public types for `net.reactivated.Fprint` (`fprintd`) inspection, verification, and enrollment.

/// Standard finger identifier names defined by `fprintd` (`net.reactivated.Fprint.Device`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FprintFinger {
    LeftThumb,
    LeftIndexFinger,
    LeftMiddleFinger,
    LeftRingFinger,
    LeftLittleFinger,
    RightThumb,
    RightIndexFinger,
    RightMiddleFinger,
    RightRingFinger,
    RightLittleFinger,
}

impl FprintFinger {
    /// All 10 standard `fprintd` fingers in anatomical left-to-right order.
    pub const ALL: [Self; 10] = [
        Self::LeftThumb,
        Self::LeftIndexFinger,
        Self::LeftMiddleFinger,
        Self::LeftRingFinger,
        Self::LeftLittleFinger,
        Self::RightThumb,
        Self::RightIndexFinger,
        Self::RightMiddleFinger,
        Self::RightRingFinger,
        Self::RightLittleFinger,
    ];

    /// Canonical D-Bus wire string expected by `fprintd` (`EnrollStart`, `VerifyStart`,
    /// `DeleteEnrolledFinger`).
    #[inline]
    #[must_use]
    pub const fn as_fprint_str(self) -> &'static str {
        match self {
            Self::LeftThumb => "left-thumb",
            Self::LeftIndexFinger => "left-index-finger",
            Self::LeftMiddleFinger => "left-middle-finger",
            Self::LeftRingFinger => "left-ring-finger",
            Self::LeftLittleFinger => "left-little-finger",
            Self::RightThumb => "right-thumb",
            Self::RightIndexFinger => "right-index-finger",
            Self::RightMiddleFinger => "right-middle-finger",
            Self::RightRingFinger => "right-ring-finger",
            Self::RightLittleFinger => "right-little-finger",
        }
    }

    /// Parses a canonical `fprintd` finger string into [`FprintFinger`].
    #[must_use]
    pub fn from_fprint_str(raw: &str) -> Option<Self> {
        match raw {
            "left-thumb" => Some(Self::LeftThumb),
            "left-index-finger" => Some(Self::LeftIndexFinger),
            "left-middle-finger" => Some(Self::LeftMiddleFinger),
            "left-ring-finger" => Some(Self::LeftRingFinger),
            "left-little-finger" => Some(Self::LeftLittleFinger),
            "right-thumb" => Some(Self::RightThumb),
            "right-index-finger" => Some(Self::RightIndexFinger),
            "right-middle-finger" => Some(Self::RightMiddleFinger),
            "right-ring-finger" => Some(Self::RightRingFinger),
            "right-little-finger" => Some(Self::RightLittleFinger),
            _ => None,
        }
    }
}

/// Target finger selection for `net.reactivated.Fprint.Device.VerifyStart`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum FprintVerifyFinger {
    /// Verify against any enrolled finger (`"any"`).
    #[default]
    Any,
    /// Verify against one specific enrolled finger.
    Specific(FprintFinger),
}

impl FprintVerifyFinger {
    #[inline]
    #[must_use]
    pub const fn as_fprint_str(self) -> &'static str {
        match self {
            Self::Any => "any",
            Self::Specific(finger) => finger.as_fprint_str(),
        }
    }
}

/// Metadata and live sensor properties for a fingerprint reader (`net.reactivated.Fprint.Device`).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FprintDeviceInfo {
    pub object_path: String,
    pub name: String,
    pub num_enroll_stages: i32,
    pub scan_type: String,
    /// Whether a finger is currently detected on the sensor (`finger-present`, `fprintd` 1.90+).
    pub finger_present: bool,
    /// Whether the sensor is waiting for the user to place a finger (`finger-needed`, `fprintd` 1.90+).
    pub finger_needed: bool,
}

/// Decoded verification status from `net.reactivated.Fprint.Device.VerifyStatus`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FprintVerifyResult {
    Match,
    NoMatch,
    RetryScan,
    SwipeTooShort,
    FingerNotCentered,
    RemoveAndRetry,
    Disconnected,
    UnknownError,
    Other(String),
}

impl FprintVerifyResult {
    #[must_use]
    pub fn from_fprint_str(raw: &str) -> Self {
        match raw {
            "verify-match" => Self::Match,
            "verify-no-match" => Self::NoMatch,
            "verify-retry-scan" => Self::RetryScan,
            "verify-swipe-too-short" => Self::SwipeTooShort,
            "verify-finger-not-centered" => Self::FingerNotCentered,
            "verify-remove-and-retry" => Self::RemoveAndRetry,
            "verify-disconnected" => Self::Disconnected,
            "verify-unknown-error" => Self::UnknownError,
            other => Self::Other(other.to_owned()),
        }
    }
}

/// Configuration for [`Dbus::fprint_verify_with`](super::super::Dbus::fprint_verify_with).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct FprintVerifyOptions {
    /// Target Unix username (empty string `""` selects the calling user).
    pub username: String,
    /// Optional explicit `net.reactivated.Fprint.Device` object path (`None` = `GetDefaultDevice`).
    pub device_path: Option<String>,
    /// Which finger to verify (`Any` by default).
    pub finger: FprintVerifyFinger,
}

impl FprintVerifyOptions {
    #[must_use]
    pub fn new(username: impl Into<String>) -> Self {
        Self {
            username: username.into(),
            device_path: None,
            finger: FprintVerifyFinger::Any,
        }
    }

    #[must_use]
    pub fn device_path(mut self, path: impl Into<String>) -> Self {
        self.device_path = Some(path.into());
        self
    }

    #[must_use]
    pub const fn finger(mut self, finger: FprintVerifyFinger) -> Self {
        self.finger = finger;
        self
    }
}

/// Events emitted by [`Dbus::fprint_verify`](super::super::Dbus::fprint_verify) and
/// [`Dbus::fprint_verify_with`](super::super::Dbus::fprint_verify_with).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FprintEvent {
    Ready {
        device_path: String,
    },
    FingerSelected {
        finger: String,
    },
    /// Live `finger-present` / `finger-needed` property change on the claimed sensor.
    SensorState {
        finger_present: bool,
        finger_needed: bool,
    },
    VerifyStatus {
        result: FprintVerifyResult,
        done: bool,
    },
    Error(String),
}

/// Decoded enrollment status from `net.reactivated.Fprint.Device.EnrollStatus`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FprintEnrollResult {
    Completed,
    Failed,
    StagePassed,
    RetryScan,
    SwipeTooShort,
    FingerNotCentered,
    RemoveAndRetry,
    DataFull,
    Duplicate,
    Disconnected,
    UnknownError,
    Other(String),
}

impl FprintEnrollResult {
    #[must_use]
    pub fn from_fprint_str(raw: &str) -> Self {
        match raw {
            "enroll-completed" => Self::Completed,
            "enroll-failed" => Self::Failed,
            "enroll-stage-passed" => Self::StagePassed,
            "enroll-retry-scan" => Self::RetryScan,
            "enroll-swipe-too-short" => Self::SwipeTooShort,
            "enroll-finger-not-centered" => Self::FingerNotCentered,
            "enroll-remove-and-retry" => Self::RemoveAndRetry,
            "enroll-data-full" => Self::DataFull,
            "enroll-duplicate" => Self::Duplicate,
            "enroll-disconnected" => Self::Disconnected,
            "enroll-unknown-error" => Self::UnknownError,
            other => Self::Other(other.to_owned()),
        }
    }
}

/// Configuration for [`Dbus::fprint_enroll_with`](super::super::Dbus::fprint_enroll_with).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FprintEnrollOptions {
    /// Target Unix username (empty string `""` selects the calling user).
    pub username: String,
    /// Optional explicit `net.reactivated.Fprint.Device` object path (`None` = `GetDefaultDevice`).
    pub device_path: Option<String>,
    /// Finger to enroll.
    pub finger: FprintFinger,
}

impl FprintEnrollOptions {
    #[must_use]
    pub fn new(username: impl Into<String>, finger: FprintFinger) -> Self {
        Self {
            username: username.into(),
            device_path: None,
            finger,
        }
    }

    #[must_use]
    pub fn device_path(mut self, path: impl Into<String>) -> Self {
        self.device_path = Some(path.into());
        self
    }
}

/// Events emitted by [`Dbus::fprint_enroll`](super::super::Dbus::fprint_enroll) and
/// [`Dbus::fprint_enroll_with`](super::super::Dbus::fprint_enroll_with).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FprintEnrollEvent {
    Ready {
        device_path: String,
        finger: FprintFinger,
        num_stages: u32,
    },
    /// Live `finger-present` / `finger-needed` property change on the claimed sensor.
    SensorState {
        finger_present: bool,
        finger_needed: bool,
    },
    Progress {
        result: FprintEnrollResult,
        stages_completed: u32,
        num_stages: u32,
        done: bool,
    },
    Error(String),
}

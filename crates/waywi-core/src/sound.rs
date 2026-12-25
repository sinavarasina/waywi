//! Pure sound trigger descriptors shared between declarative UI hooks and audio backends.

use std::time::Duration;

/// Unique monotonic identifier referencing a cached sound inside `AudioPlayer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SoundId(pub u64);

impl SoundId {
    /// Creates a [`SoundId`] from a raw monotonic identifier.
    #[inline]
    #[must_use]
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    /// Returns the underlying numeric identifier.
    #[inline]
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// `Copy` handle referencing a decoded audio buffer cached inside `AudioPlayer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SoundAsset {
    pub id: SoundId,
    pub duration: Duration,
}

/// Built-in procedural audio presets requiring no external asset files.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SoundPreset {
    /// Crisp short tactile click pop (~18 ms).
    Click,
    /// Subtle low-frequency detent tick (~10 ms, suited for drag snaps/sliders).
    DragTick,
    /// Soft airy hover tick (~10 ms).
    Hover,
    /// Two-note rising chime (~240 ms, suited for incoming notifications).
    Notification,
    /// Dual-pulse warning tone (~220 ms).
    Warning,
}

/// Sound playback trigger accepted by `AudioPlayer::play_trigger` and declarative UI hooks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SoundPlay {
    Asset { asset: SoundAsset, volume: f32 },
    Preset { preset: SoundPreset, volume: f32 },
}

impl From<SoundAsset> for SoundPlay {
    fn from(asset: SoundAsset) -> Self {
        Self::Asset { asset, volume: 1.0 }
    }
}

impl From<(SoundAsset, f32)> for SoundPlay {
    fn from((asset, volume): (SoundAsset, f32)) -> Self {
        Self::Asset { asset, volume }
    }
}

impl From<SoundPreset> for SoundPlay {
    fn from(preset: SoundPreset) -> Self {
        Self::Preset {
            preset,
            volume: 1.0,
        }
    }
}

impl From<(SoundPreset, f32)> for SoundPlay {
    fn from((preset, volume): (SoundPreset, f32)) -> Self {
        Self::Preset { preset, volume }
    }
}

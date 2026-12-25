//! Audio system domain: backend-agnostic mixer/device control and audio playback.
//!
//! Pure types, clients, capture, sound decoding, and playback live in `waywi-audio`; Layer-4
//! [`Audio`] subscription builders are provided here until Layer-4 `waywi-runtime` extraction.

#[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
use std::sync::Arc;

#[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
use crate::arena::FrameSharedFn;
#[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
use crate::subscription::{IntoSubscriptionKey, Subscription, SubscriptionSpec};

#[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
pub use waywi_audio::{backend, capture, client, types};
pub use waywi_audio::{player, sound};

#[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
pub use waywi_audio::{
    AudioCaptureConfig, AudioCaptureFrame, AudioCaptureTarget, AudioCard, AudioChannelPosition,
    AudioClient, AudioDevice, AudioDirection, AudioEvent, AudioPort, AudioPortAvailability,
    AudioPortTarget, AudioProfile, AudioSnapshot, AudioStream, AudioTarget, AudioVolume,
    compute_balance_with_map, compute_stereo_balance,
};
pub use waywi_audio::{
    AudioPlayer, SoundAsset, SoundData, SoundId, SoundPlay, SoundPreset, default_sound_dirs,
    resolve_sound_theme_path,
};

/// Audio subscription constructors.
#[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
#[derive(Debug, Clone, Copy, Default)]
pub struct Audio;

#[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
impl Audio {
    /// Subscribes to full audio state snapshots (`Arc<AudioSnapshot>`) whenever sinks, sources,
    /// streams, cards, volumes, or defaults change.
    pub fn subscribe<M: 'static>(
        map: impl Fn(Arc<AudioSnapshot>) -> M + 'static,
    ) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::AudioSnapshot {
                map: FrameSharedFn::new(map),
            },
        }
    }

    /// Subscribes to discrete audio lifecycle and device/volume change events.
    pub fn events<M: 'static>(map: impl Fn(AudioEvent) -> M + 'static) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::AudioEvent {
                map: FrameSharedFn::new(map),
            },
        }
    }

    /// Subscribes to a live audio capture or output-monitor stream producing VU peak/RMS levels
    /// and optional raw interleaved `f32` PCM samples.
    pub fn capture<M: 'static>(
        key: impl IntoSubscriptionKey,
        target: AudioCaptureTarget,
        config: AudioCaptureConfig,
        map: impl Fn(AudioCaptureFrame) -> M + 'static,
    ) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::AudioCapture(Box::new(
                crate::subscription::spec::AudioCaptureSpec {
                    key: key.into_subscription_key(),
                    target,
                    config: config.normalized(),
                    map: FrameSharedFn::new(map),
                },
            )),
        }
    }
}

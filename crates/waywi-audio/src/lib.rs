//! Audio mixer and device control, real-time audio capture, sound decoding/playback, and
//! PipeWire privacy graph monitoring.
//!
//! Standalone audio crate with no Wayland, D-Bus, desktop, or system-telemetry dependencies.

#[cfg(feature = "alsa")]
pub(crate) mod alsa;
#[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
pub mod backend;
#[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
pub mod capture;
#[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
pub mod client;
#[cfg(feature = "pipewire")]
pub mod pipewire;
pub mod player;
#[cfg(feature = "pipewire")]
pub mod privacy;
#[cfg(feature = "pulseaudio")]
pub(crate) mod pulse;
pub mod sound;
#[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
pub mod types;

#[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
pub use self::capture::{
    AudioCaptureConfig, AudioCaptureConfigKey, AudioCaptureFrame, AudioCaptureTarget,
    AudioCaptureWorker,
};
#[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
pub use self::client::AudioClient;
#[cfg(feature = "pipewire")]
pub use self::pipewire::ensure_pipewire_init;
pub use self::player::AudioPlayer;
#[cfg(feature = "pipewire")]
pub use self::privacy::{PipeWireNodeObservation, PipeWirePrivacyMonitor};
pub use self::sound::{
    SoundAsset, SoundData, SoundId, SoundPlay, SoundPreset, default_sound_dirs,
    resolve_sound_theme_path,
};
#[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
pub use self::types::{
    AudioCard, AudioChannelPosition, AudioDevice, AudioDirection, AudioEvent, AudioPort,
    AudioPortAvailability, AudioPortTarget, AudioProfile, AudioSnapshot, AudioStream, AudioTarget,
    AudioVolume, compute_balance_with_map, compute_stereo_balance,
};

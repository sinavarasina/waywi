//! Consolidated headless integration and property tests for `waywi-audio`.

use std::time::Duration;

use proptest::prelude::*;
use waywi_audio::{AudioPlayer, SoundData, SoundPreset};

#[test]
fn sound_presets_and_player_cache_work_headlessly() {
    let click = SoundData::from_preset(SoundPreset::Click);
    assert!(click.sample_rate > 0);
    let tone = SoundData::tone(440.0, Duration::from_millis(20), 0.25);
    assert!(tone.samples.len() >= 2);

    let player = AudioPlayer::with_cache_limit(256 * 1024);
    let asset = player.load_preset(SoundPreset::Click);
    player.trim_memory();
    assert!(player.unload(asset));
    player.clear_cache();
}

proptest! {
    #[test]
    fn wav_decoder_never_panics_on_arbitrary_bytes(
        bytes in proptest::collection::vec(any::<u8>(), 0..512),
    ) {
        let _res = SoundData::from_wav_bytes(&bytes);
    }

    #[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
    #[test]
    fn stereo_balance_is_always_finite_and_bounded(
        left in 0.0f32..=1.5f32,
        right in 0.0f32..=1.5f32,
    ) {
        let bal = waywi_audio::compute_stereo_balance(&[left, right]);
        prop_assert!(bal.is_finite());
        prop_assert!((-1.0..=1.0).contains(&bal));
    }
}

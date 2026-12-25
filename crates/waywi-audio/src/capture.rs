//! On-demand audio capture & output-monitor streaming (VU peak/RMS metering and optional raw
//! interleaved PCM frames) across PipeWire, PulseAudio, and ALSA.
//!
//! Capture workers are spawned lazily only while an audio capture subscription
//! is active, emit zero wakeups during sustained silence, and tear down immediately on
//! unsubscribe. Higher-level DSP (such as FFT spectrum analysis or smoothing) is intentionally
//! left to the application.

pub(crate) mod backends;
pub(crate) mod fft;

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use calloop::channel as calloop_channel;

#[cfg(feature = "alsa")]
use self::backends::run_alsa_capture;
#[cfg(feature = "pipewire")]
use self::backends::run_pipewire_capture;
#[cfg(feature = "pulseaudio")]
use self::backends::run_pulse_capture;
#[cfg(test)]
use self::fft::CaptureAnalyzer;

/// Source target for `Audio::capture`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum AudioCaptureTarget {
    /// Loopback monitor of the active default output sink (ideal for audio visualizers / VU meters).
    DefaultOutputMonitor,
    /// Active default input source (microphone).
    DefaultInput,
    /// Loopback monitor of a specific output sink by backend device ID (`AudioDevice::id`).
    SinkMonitor(u32),
    /// Specific input source by backend device ID (`AudioDevice::id`).
    Source(u32),
    /// Explicit backend device/node name (PipeWire `node.name`, PulseAudio source/monitor name,
    /// or ALSA PCM device string).
    DeviceName(String),
}

/// Configuration for `Audio::capture`.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct AudioCaptureConfig {
    /// Requested sample rate in Hz, or `None` (default) to follow the native audio graph /
    /// device sample rate without unnecessary resampling.
    ///
    /// Explicit rates are clamped to `8_000..=384_000` Hz. On backends without dynamic graph rate
    /// negotiation (such as ALSA), `None` requests `48_000` Hz with `ValueOr::Nearest` and
    /// reports the actual negotiated hardware rate in [`AudioCaptureFrame::sample_rate`].
    pub sample_rate: Option<u32>,
    /// Requested channel count (`1` for mono, `2` for stereo; default `2`).
    pub channels: u16,
    /// Capture window size in frames (clamped to `64..=4096`; default `1024`).
    pub frame_size: usize,
    /// Minimum interval between emitted [`AudioCaptureFrame`] messages (default `33 ms` / ~30 Hz).
    pub update_interval: Duration,
    /// Include raw interleaved `f32` PCM samples in [`AudioCaptureFrame::pcm`] (default `false`).
    pub include_pcm: bool,
    /// Peak amplitude below which a frame is treated as silent (default `1e-4`).
    ///
    /// WayWi emits one `silent: true` frame upon transitioning from audio to silence, then
    /// suppresses further messages and event-loop wakeups until audio resumes.
    pub silence_threshold: f32,
}

impl Default for AudioCaptureConfig {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioCaptureConfig {
    /// Creates a default capture configuration following the native graph/device sample rate.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            sample_rate: None,
            channels: 2,
            frame_size: 1024,
            update_interval: Duration::from_millis(33),
            include_pcm: false,
            silence_threshold: 1e-4,
        }
    }

    /// Locks an explicit requested sample rate in Hz (clamped to `8_000..=384_000`).
    #[must_use]
    pub const fn sample_rate(mut self, hz: u32) -> Self {
        self.sample_rate = Some(if hz < 8_000 {
            8_000
        } else if hz > 384_000 {
            384_000
        } else {
            hz
        });
        self
    }

    /// Follows the native audio graph / device sample rate (`sample_rate = None`, the default)
    /// to avoid unnecessary resampling.
    #[must_use]
    pub const fn native_sample_rate(mut self) -> Self {
        self.sample_rate = None;
        self
    }

    /// Sets the requested channel count (`1` mono or `2` stereo).
    #[must_use]
    pub const fn channels(mut self, channels: u16) -> Self {
        self.channels = if channels <= 1 { 1 } else { 2 };
        self
    }

    /// Sets the capture window size in frames (clamped to `64..=4096`).
    #[must_use]
    pub const fn frame_size(mut self, frames: usize) -> Self {
        self.frame_size = if frames < 64 {
            64
        } else if frames > 4096 {
            4096
        } else {
            frames
        };
        self
    }

    /// Sets the minimum emission interval between UI frames.
    #[must_use]
    pub const fn update_interval(mut self, interval: Duration) -> Self {
        self.update_interval = interval;
        self
    }

    /// Enables or disables copying raw interleaved PCM samples into [`AudioCaptureFrame::pcm`].
    #[must_use]
    pub const fn include_pcm(mut self, include: bool) -> Self {
        self.include_pcm = include;
        self
    }

    /// Sets the peak silence gate threshold (`0.0..=1.0`).
    #[must_use]
    pub fn silence_threshold(mut self, threshold: f32) -> Self {
        self.silence_threshold = if threshold.is_finite() {
            threshold.clamp(0.0, 1.0)
        } else {
            1e-4
        };
        self
    }

    /// Returns a normalized copy of this configuration with all parameters clamped to safe bounds.
    #[must_use]
    pub fn normalized(&self) -> Self {
        Self {
            sample_rate: self.sample_rate.map(|hz| hz.clamp(8_000, 384_000)),
            channels: self.channels.clamp(1, 2),
            frame_size: self.frame_size.clamp(64, 4096),
            update_interval: self.update_interval,
            include_pcm: self.include_pcm,
            silence_threshold: if self.silence_threshold.is_finite() {
                self.silence_threshold.clamp(0.0, 1.0)
            } else {
                1e-4
            },
        }
    }

    /// Returns an exact comparable key for subscription worker reconciliation.
    /// Returns a comparable key identifying this capture configuration.
    #[must_use]
    pub fn eq_key(&self) -> AudioCaptureConfigKey {
        let n = self.normalized();
        (
            n.sample_rate,
            n.channels,
            n.frame_size,
            n.update_interval,
            n.include_pcm,
            n.silence_threshold.to_bits(),
        )
    }
}

/// Comparable reconciliation key derived from [`AudioCaptureConfig`].
pub type AudioCaptureConfigKey = (Option<u32>, u16, usize, Duration, bool, u32);

/// Real-time audio capture frame emitted by `Audio::capture`.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioCaptureFrame {
    /// Peak amplitude on the left (or mono) channel (`0.0..=1.0+`).
    pub peak_left: f32,
    /// Peak amplitude on the right channel (equals `peak_left` for mono).
    pub peak_right: f32,
    /// Root-mean-square level on the left (or mono) channel.
    pub rms_left: f32,
    /// Root-mean-square level on the right channel (equals `rms_left` for mono).
    pub rms_right: f32,
    /// Combined peak level in decibels relative to full scale (`-96.0..=0.0+` dBFS).
    pub peak_db: f32,
    /// `true` when peak amplitude is below [`AudioCaptureConfig::silence_threshold`].
    pub silent: bool,
    /// Effective capture sample rate in Hz.
    pub sample_rate: u32,
    /// Effective capture channel count (`1` or `2`).
    pub channels: u16,
    /// Interleaved `f32` PCM samples when [`AudioCaptureConfig::include_pcm`] is `true`; empty otherwise.
    pub pcm: Arc<[f32]>,
}

impl AudioCaptureFrame {
    /// Combined peak amplitude across channels.
    #[must_use]
    pub fn peak(&self) -> f32 {
        self.peak_left.max(self.peak_right)
    }

    /// Combined RMS amplitude across channels.
    #[must_use]
    pub fn rms(&self) -> f32 {
        0.5 * (self.rms_left + self.rms_right)
    }
}

/// Lazy real-time audio capture worker feeding analyzed spectrum/waveform frames.
pub struct AudioCaptureWorker {
    stop: Arc<AtomicBool>,
    #[cfg(feature = "pipewire")]
    pw_stop_tx: Option<pipewire::channel::Sender<()>>,
    #[cfg(feature = "pulseaudio")]
    pa_wake: Option<Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>>,
    join: Option<JoinHandle<()>>,
}

impl fmt::Debug for AudioCaptureWorker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AudioCaptureWorker")
            .field("active", &self.join.is_some())
            .finish_non_exhaustive()
    }
}

impl Drop for AudioCaptureWorker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        #[cfg(feature = "pipewire")]
        if let Some(ref tx) = self.pw_stop_tx {
            let _ = tx.send(());
        }
        #[cfg(feature = "pulseaudio")]
        if let Some(ref wake) = self.pa_wake {
            if let Ok(mut g) = wake.0.lock() {
                *g = true;
            }
            wake.1.notify_all();
        }
        if let Some(handle) = self.join.take() {
            waywi_core::sync::retire_thread(handle);
        }
    }
}

impl AudioCaptureWorker {
    /// Spawns a single non-blocking capture worker thread that probes and falls back across
    /// available audio backends (`PipeWire -> PulseAudio -> ALSA`) entirely off the UI thread.
    pub fn spawn(
        target: AudioCaptureTarget,
        config: AudioCaptureConfig,
        tx: calloop_channel::Sender<AudioCaptureFrame>,
    ) -> Self {
        let cfg = config.normalized();
        let stop = Arc::new(AtomicBool::new(false));

        #[cfg(feature = "pipewire")]
        let (pw_tx, pw_rx) = pipewire::channel::channel::<()>();
        #[cfg(feature = "pulseaudio")]
        let pa_wake = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));

        let stop_cl = Arc::clone(&stop);
        #[cfg(feature = "pulseaudio")]
        let wake_cl = Arc::clone(&pa_wake);

        let join = thread::Builder::new()
            .name("waywi-capture".to_owned())
            .spawn(move || {
                #[cfg(feature = "pipewire")]
                if !stop_cl.load(Ordering::Acquire) && super::backend::pipewire_runtime_available()
                {
                    let (init_tx, init_rx) = std::sync::mpsc::sync_channel::<bool>(1);
                    run_pipewire_capture(
                        target.clone(),
                        cfg,
                        tx.clone(),
                        Arc::clone(&stop_cl),
                        pw_rx,
                        init_tx,
                    );
                    let _ = &init_rx;
                    #[cfg(any(feature = "pulseaudio", feature = "alsa"))]
                    if init_rx.try_recv() == Ok(true) || stop_cl.load(Ordering::Acquire) {
                        return;
                    }
                }

                #[cfg(feature = "pulseaudio")]
                if !stop_cl.load(Ordering::Acquire)
                    && super::backend::pulseaudio_runtime_available()
                {
                    let (init_tx, init_rx) = std::sync::mpsc::sync_channel::<bool>(1);
                    run_pulse_capture(
                        target.clone(),
                        cfg,
                        tx.clone(),
                        Arc::clone(&stop_cl),
                        wake_cl,
                        init_tx,
                    );
                    let _ = &init_rx;
                    #[cfg(feature = "alsa")]
                    if init_rx.try_recv() == Ok(true) || stop_cl.load(Ordering::Acquire) {
                        return;
                    }
                }

                #[cfg(feature = "alsa")]
                if !stop_cl.load(Ordering::Acquire)
                    && super::backend::alsa_runtime_available()
                    && let Some(dev_name) = match &target {
                        AudioCaptureTarget::DefaultInput => Some("default".to_owned()),
                        AudioCaptureTarget::DeviceName(name) if !name.is_empty() => {
                            Some(name.clone())
                        }
                        AudioCaptureTarget::DefaultOutputMonitor
                        | AudioCaptureTarget::SinkMonitor(_)
                        | AudioCaptureTarget::Source(_)
                        | AudioCaptureTarget::DeviceName(_) => None,
                    }
                {
                    let (init_tx, _init_rx) = std::sync::mpsc::sync_channel::<bool>(1);
                    run_alsa_capture(dev_name, cfg, tx, stop_cl, init_tx);
                }
            })
            .ok();

        Self {
            stop,
            #[cfg(feature = "pipewire")]
            pw_stop_tx: Some(pw_tx),
            #[cfg(feature = "pulseaudio")]
            pa_wake: Some(pa_wake),
            join,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::f32::consts::PI;
    use std::time::Instant;

    use super::*;

    #[test]
    fn analyzer_computes_levels_pcm_and_suppresses_sustained_silence() {
        let cfg = AudioCaptureConfig::default()
            .sample_rate(48_000)
            .channels(2)
            .frame_size(1024)
            .update_interval(Duration::from_millis(10))
            .include_pcm(true);
        let mut analyzer = CaptureAnalyzer::new(cfg);

        // Generate 1024 stereo frames of a 1 kHz sine wave (left = 0.8, right = 0.4).
        let mut samples = Vec::with_capacity(1024 * 2);
        for i in 0..1024 {
            let phase = 2.0 * PI * 1000.0 * (i as f32) / 48_000.0;
            let s = phase.sin();
            samples.push(s * 0.8);
            samples.push(s * 0.4);
        }

        let t0 = Instant::now();
        let frame = analyzer
            .push_interleaved(&samples, t0)
            .expect("full window emits frame");
        assert!(!frame.silent);
        assert!((frame.peak_left - 0.8).abs() < 0.02);
        assert!((frame.peak_right - 0.4).abs() < 0.02);
        assert!((frame.rms_left - 0.8 / 2.0_f32.sqrt()).abs() < 0.03);
        assert_eq!(frame.pcm.len(), 2048);

        // Transition to silence emits exactly ONE silent frame, then suppresses wakeups.
        let zeros = vec![0.0_f32; 1024 * 2];
        let silent1 = analyzer
            .push_interleaved(&zeros, t0 + Duration::from_millis(20))
            .expect("first silence transition emits one frame");
        assert!(silent1.silent);
        assert_eq!(silent1.peak(), 0.0);
        assert!(silent1.pcm.is_empty());

        let silent2 = analyzer.push_interleaved(&zeros, t0 + Duration::from_millis(40));
        assert!(
            silent2.is_none(),
            "sustained silence must emit zero wakeups"
        );

        // Resuming audio wakes immediately again.
        let resumed = analyzer
            .push_interleaved(&samples, t0 + Duration::from_millis(60))
            .expect("audio resume emits frame");
        assert!(!resumed.silent);
    }

    #[test]
    fn capture_config_defaults_to_native_rate_and_clamps_explicit_rates() {
        let def = AudioCaptureConfig::default();
        assert_eq!(def.sample_rate, None);
        assert_eq!(def, AudioCaptureConfig::new());

        let low = AudioCaptureConfig::new().sample_rate(1_000);
        assert_eq!(low.sample_rate, Some(8_000));

        let hires = AudioCaptureConfig::new().sample_rate(384_000);
        assert_eq!(hires.sample_rate, Some(384_000));

        let clamped_high = AudioCaptureConfig::new().sample_rate(768_000);
        assert_eq!(clamped_high.sample_rate, Some(384_000));

        let back_to_native = hires.native_sample_rate();
        assert_eq!(back_to_native.sample_rate, None);
        assert_ne!(
            AudioCaptureConfig::new().eq_key(),
            AudioCaptureConfig::new().sample_rate(48_000).eq_key()
        );
    }

    #[test]
    fn analyzer_tracks_negotiated_rate_and_force_silent_emits_once() {
        let cfg = AudioCaptureConfig::new()
            .channels(2)
            .frame_size(64)
            .update_interval(Duration::from_millis(10));
        let mut analyzer = CaptureAnalyzer::new(cfg);
        analyzer.set_effective_sample_rate(192_000);
        analyzer.set_effective_sample_rate(0); // ignored

        let active_samples = vec![0.5_f32; 64 * 2];
        let t0 = Instant::now();
        let active = analyzer
            .push_interleaved(&active_samples, t0)
            .expect("active window emits");
        assert!(!active.silent);
        assert_eq!(active.sample_rate, 192_000);

        // Passive monitor suspend zeroes VU state with exactly one silent frame, then stays quiet.
        let paused = analyzer
            .force_silent(t0 + Duration::from_millis(20))
            .expect("active -> paused emits single silent frame");
        assert!(paused.silent);
        assert_eq!(paused.sample_rate, 192_000);
        assert_eq!(paused.peak(), 0.0);
        assert!(
            analyzer
                .force_silent(t0 + Duration::from_millis(40))
                .is_none(),
            "repeated suspend/pause must not emit duplicate silent wakeups"
        );
    }
}

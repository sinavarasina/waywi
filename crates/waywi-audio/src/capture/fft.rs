//! Real-time Hann-windowed radix-2 FFT, logarithmic frequency binning, RMS, and peak metering.

use std::sync::Arc;
use std::time::Instant;

use super::{AudioCaptureConfig, AudioCaptureFrame};

pub(crate) struct CaptureAnalyzer {
    cfg: AudioCaptureConfig,
    effective_sample_rate: u32,
    ring: Vec<f32>,
    write_pos: usize,
    filled: usize,
    last_emit: Option<Instant>,
    was_silent: bool,
}

impl CaptureAnalyzer {
    pub(crate) fn new(cfg: AudioCaptureConfig) -> Self {
        let cfg = cfg.normalized();
        let ch = usize::from(cfg.channels);
        Self {
            effective_sample_rate: cfg.sample_rate.unwrap_or(48_000),
            cfg,
            ring: vec![0.0; cfg.frame_size * ch],
            write_pos: 0,
            filled: 0,
            last_emit: None,
            was_silent: false,
        }
    }

    /// Updates the effective negotiated sample rate reported on emitted [`AudioCaptureFrame`]s.
    pub(crate) fn set_effective_sample_rate(&mut self, rate: u32) {
        if rate > 0 {
            self.effective_sample_rate = rate;
        }
    }

    /// Clears the capture ring buffer and emits a single `silent: true` frame if the analyzer was
    /// not already silent (used when a passive monitor stream suspends or pauses mid-window so VU
    /// meters never freeze on stale non-zero levels).
    #[cfg(any(test, feature = "pipewire", feature = "pulseaudio"))]
    pub(crate) fn force_silent(&mut self, now: Instant) -> Option<AudioCaptureFrame> {
        self.ring.fill(0.0);
        self.write_pos = 0;
        self.filled = 0;
        if self.was_silent {
            return None;
        }
        self.was_silent = true;
        self.last_emit = Some(now);
        Some(AudioCaptureFrame {
            peak_left: 0.0,
            peak_right: 0.0,
            rms_left: 0.0,
            rms_right: 0.0,
            peak_db: -96.0,
            silent: true,
            sample_rate: self.effective_sample_rate,
            channels: self.cfg.channels,
            pcm: Arc::from([]),
        })
    }

    /// Pushes interleaved `f32` samples and returns a ready [`AudioCaptureFrame`] when the cadence
    /// interval has elapsed and the silence gate permits emission.
    pub(crate) fn push_interleaved(
        &mut self,
        samples: &[f32],
        now: Instant,
    ) -> Option<AudioCaptureFrame> {
        let ch = usize::from(self.cfg.channels);
        let frame_count = samples.len() / ch;
        if frame_count == 0 {
            return None;
        }
        let cap = self.ring.len();
        let total = frame_count * ch;
        let slice = &samples[..total];
        if total >= cap {
            self.ring.copy_from_slice(&slice[total - cap..]);
            self.write_pos = 0;
            self.filled = cap;
        } else {
            let first = (cap - self.write_pos).min(total);
            self.ring[self.write_pos..self.write_pos + first].copy_from_slice(&slice[..first]);
            let rem = total - first;
            if rem > 0 {
                self.ring[..rem].copy_from_slice(&slice[first..]);
            }
            self.write_pos = (self.write_pos + total) % cap;
            self.filled = (self.filled + total).min(cap);
        }

        if self.filled < cap {
            return None;
        }
        if let Some(prev) = self.last_emit
            && now.saturating_duration_since(prev) < self.cfg.update_interval
        {
            return None;
        }

        self.emit_window(now)
    }

    fn emit_window(&mut self, now: Instant) -> Option<AudioCaptureFrame> {
        let ch = usize::from(self.cfg.channels);
        let n = self.cfg.frame_size;
        let cap = self.ring.len();

        let mut peak_l = 0.0_f32;
        let mut peak_r = 0.0_f32;
        let mut sum_sq_l = 0.0_f32;
        let mut sum_sq_r = 0.0_f32;

        let mut idx = self.write_pos;
        for _ in 0..n {
            let l = self.ring[idx];
            let l = if l.is_finite() { l } else { 0.0 };
            let r = if ch == 2 {
                let v = self.ring[idx + 1];
                if v.is_finite() { v } else { 0.0 }
            } else {
                l
            };
            idx += ch;
            if idx >= cap {
                idx = 0;
            }
            let al = l.abs();
            let ar = r.abs();
            if al > peak_l {
                peak_l = al;
            }
            if ar > peak_r {
                peak_r = ar;
            }
            sum_sq_l += l * l;
            sum_sq_r += r * r;
        }

        let max_peak = peak_l.max(peak_r);
        let silent = max_peak < self.cfg.silence_threshold;
        if silent {
            if self.was_silent {
                return None;
            }
            self.was_silent = true;
            self.last_emit = Some(now);
            return Some(AudioCaptureFrame {
                peak_left: 0.0,
                peak_right: 0.0,
                rms_left: 0.0,
                rms_right: 0.0,
                peak_db: -96.0,
                silent: true,
                sample_rate: self.effective_sample_rate,
                channels: self.cfg.channels,
                pcm: Arc::from([]),
            });
        }

        self.was_silent = false;
        self.last_emit = Some(now);

        let inv_n = 1.0 / (n as f32);
        let rms_left = (sum_sq_l * inv_n).sqrt();
        let rms_right = (sum_sq_r * inv_n).sqrt();
        let peak_db = if max_peak > 1e-5 {
            (20.0 * max_peak.log10()).max(-96.0)
        } else {
            -96.0
        };

        let pcm: Arc<[f32]> = if self.cfg.include_pcm {
            let mut out = Vec::with_capacity(cap);
            out.extend_from_slice(&self.ring[self.write_pos..]);
            out.extend_from_slice(&self.ring[..self.write_pos]);
            Arc::from(out)
        } else {
            Arc::from([])
        };

        Some(AudioCaptureFrame {
            peak_left: peak_l,
            peak_right: peak_r,
            rms_left,
            rms_right,
            peak_db,
            silent: false,
            sample_rate: self.effective_sample_rate,
            channels: self.cfg.channels,
            pcm,
        })
    }
}

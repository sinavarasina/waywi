//! Lazy background audio playback engine supporting both `rodio` (`audio-playback`) and
//! dependency-light native PipeWire / PulseAudio / ALSA PCM output.

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use waywi_core::error::{Result, WaywiError};

mod drivers;

use self::drivers::start_playback_driver;
use crate::sound::{
    DEFAULT_SOUND_CACHE_BYTES, MAX_SOUND_FILE_BYTES, SoundAsset, SoundAssetStore, SoundCacheKey,
    SoundData, SoundPlay, SoundPreset, SoundSource,
};

#[cfg(test)]
use self::drivers::resolve_pipewire_playback_frames;

#[cfg(feature = "audio-playback")]
pub(super) enum PlayerCommand {
    Play { stereo_48k: Arc<[f32]>, volume: f32 },
    StopAll,
    Shutdown,
}

pub(super) trait PlaybackDriver: Send {
    fn is_alive(&self) -> bool;
    fn send_play(&mut self, stereo_48k: Arc<[f32]>, volume: f32);
    fn send_stop(&mut self);
    fn shutdown(&mut self);
}

/// RAII guard marking a background audio playback thread as dead on any exit path.
pub(super) struct AliveGuard(pub(super) Arc<AtomicBool>);

impl Drop for AliveGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

enum DispatchCommand {
    PlayStored {
        id: super::sound::SoundId,
        volume: f32,
    },
    PlayRaw {
        stereo_48k: Arc<[f32]>,
        volume: f32,
    },
    StopAll,
    Shutdown,
}

struct PlaybackDispatcher {
    tx: std::sync::mpsc::Sender<DispatchCommand>,
    alive: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl PlaybackDispatcher {
    fn spawn(
        store: Arc<Mutex<SoundAssetStore>>,
        driver: Arc<Mutex<Option<Box<dyn PlaybackDriver>>>>,
    ) -> Option<Self> {
        let (tx, rx) = std::sync::mpsc::channel::<DispatchCommand>();
        let alive = Arc::new(AtomicBool::new(true));
        let alive_worker = Arc::clone(&alive);
        let join = thread::Builder::new()
            .name("waywi-audio-play".to_owned())
            .spawn(move || {
                let _alive_guard = AliveGuard(alive_worker);
                while let Ok(cmd) = rx.recv() {
                    match cmd {
                        DispatchCommand::PlayStored { id, volume } => {
                            if let Some(buf) = resolve_stereo_from_store(&store, id) {
                                dispatch_to_driver(&driver, buf, volume);
                            }
                        }
                        DispatchCommand::PlayRaw { stereo_48k, volume } => {
                            dispatch_to_driver(&driver, stereo_48k, volume);
                        }
                        DispatchCommand::StopAll => {
                            if let Ok(mut guard) = driver.lock()
                                && let Some(ref mut drv) = *guard
                            {
                                drv.send_stop();
                            }
                        }
                        DispatchCommand::Shutdown => break,
                    }
                }
                if let Ok(mut guard) = driver.lock()
                    && let Some(mut drv) = guard.take()
                {
                    drv.shutdown();
                }
            })
            .ok()?;
        Some(Self {
            tx,
            alive,
            join: Some(join),
        })
    }

    fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    fn shutdown(&mut self) {
        let _ = self.tx.send(DispatchCommand::Shutdown);
        if let Some(handle) = self.join.take() {
            waywi_core::sync::retire_thread(handle);
        }
    }
}

/// Audio asset cache and low-latency polyphonic playback engine.
#[derive(Clone)]
pub struct AudioPlayer {
    inner: Arc<AudioPlayerInner>,
}

struct AudioPlayerInner {
    store: Arc<Mutex<SoundAssetStore>>,
    driver: Arc<Mutex<Option<Box<dyn PlaybackDriver>>>>,
    dispatcher: Mutex<Option<PlaybackDispatcher>>,
}

impl Drop for AudioPlayerInner {
    fn drop(&mut self) {
        let mut had_dispatcher = false;
        if let Ok(mut guard) = self.dispatcher.lock()
            && let Some(mut disp) = guard.take()
        {
            had_dispatcher = true;
            disp.shutdown();
        }
        if !had_dispatcher
            && let Ok(mut guard) = self.driver.lock()
            && let Some(mut drv) = guard.take()
        {
            drv.shutdown();
        }
    }
}

impl Default for AudioPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for AudioPlayer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AudioPlayer").finish_non_exhaustive()
    }
}

impl AudioPlayer {
    /// Creates an idle audio player with the default 8 MiB decoded PCM cache budget that opens a
    /// playback stream lazily on first play without blocking the calling thread.
    #[must_use]
    pub fn new() -> Self {
        Self::with_cache_limit(DEFAULT_SOUND_CACHE_BYTES)
    }

    /// Creates an idle audio player with an explicit decoded PCM cache byte limit.
    #[must_use]
    pub fn with_cache_limit(max_bytes: usize) -> Self {
        Self {
            inner: Arc::new(AudioPlayerInner {
                store: Arc::new(Mutex::new(SoundAssetStore::with_cache_limit(max_bytes))),
                driver: Arc::new(Mutex::new(None)),
                dispatcher: Mutex::new(None),
            }),
        }
    }

    /// Canonicalizes, reads, hashes file bytes for content deduplication, decodes, and caches a
    /// sound file from disk (bounded to 16 MiB).
    pub fn load_file(&self, path: impl AsRef<Path>) -> Result<SoundAsset> {
        let path_ref = path.as_ref();
        {
            let mut store = self.inner.store.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = store.get_by_path(path_ref) {
                return Ok(existing);
            }
        }
        let canonical = fs::canonicalize(path_ref)?;
        if canonical != path_ref {
            let mut store = self.inner.store.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = store.get_by_path(&canonical) {
                return Ok(existing);
            }
        }
        let meta = fs::metadata(&canonical)?;
        if meta.len() > MAX_SOUND_FILE_BYTES {
            return Err(WaywiError::audio(format!(
                "sound {} exceeds max size ({} > {MAX_SOUND_FILE_BYTES} bytes)",
                canonical.display(),
                meta.len()
            )));
        }
        let bytes = fs::read(&canonical)?;
        let key = SoundCacheKey::ContentHash(hash_bytes(&bytes));
        {
            let mut store = self.inner.store.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = store.get_by_key(key) {
                store.register_path(canonical, existing.id);
                return Ok(existing);
            }
        }
        let hint = canonical
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_owned);
        let data = SoundData::from_vec_with_hint(bytes, hint.as_deref())?;
        let source = SoundSource::File {
            path: canonical.clone(),
            ext_hint: hint,
        };
        let mut store = self.inner.store.lock().unwrap_or_else(|e| e.into_inner());
        let asset = store.insert_sound_data(key, source, &data);
        store.register_path(canonical, asset.id);
        Ok(asset)
    }

    /// Decodes and caches an in-memory audio buffer (`WAV` always; `OGG`/`MP3`/`FLAC` with
    /// `audio-playback`), deduplicating by content hash.
    pub fn load_bytes(&self, bytes: &[u8]) -> Result<SoundAsset> {
        let key = SoundCacheKey::ContentHash(hash_bytes(bytes));
        {
            let mut store = self.inner.store.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = store.get_by_key(key) {
                return Ok(existing);
            }
        }
        let data = SoundData::from_bytes(bytes)?;
        let source = SoundSource::EncodedBytes(Arc::from(bytes));
        let mut store = self.inner.store.lock().unwrap_or_else(|e| e.into_inner());
        Ok(store.insert_sound_data(key, source, &data))
    }

    /// Resolves and caches a freedesktop XDG Sound Theme event sound (e.g. `"message-new-instant"`).
    pub fn load_system_sound(&self, name: &str) -> Result<SoundAsset> {
        let path = {
            let mut store = self.inner.store.lock().unwrap_or_else(|e| e.into_inner());
            store.resolve_theme_cached(name)
        }
        .ok_or_else(|| {
            WaywiError::audio(format!(
                "system sound `{name}` not found in XDG sound themes"
            ))
        })?;
        self.load_file(path)
    }

    /// Caches and returns a procedural sound preset without external files.
    #[must_use]
    pub fn load_preset(&self, preset: SoundPreset) -> SoundAsset {
        let key = SoundCacheKey::Preset(preset);
        {
            let mut store = self.inner.store.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = store.get_by_key(key) {
                return existing;
            }
        }
        let data = SoundData::from_preset(preset);
        let mut store = self.inner.store.lock().unwrap_or_else(|e| e.into_inner());
        store.insert_sound_data(key, SoundSource::Preset(preset), &data)
    }

    /// Removes a cached [`SoundAsset`] from memory, returning `true` if it was present.
    pub fn unload(&self, sound: SoundAsset) -> bool {
        let mut store = self.inner.store.lock().unwrap_or_else(|e| e.into_inner());
        store.remove(sound.id)
    }

    /// Frees all cached decoded PCM buffers and invalidates all [`SoundAsset`] handles.
    pub fn clear_cache(&self) {
        let mut store = self.inner.store.lock().unwrap_or_else(|e| e.into_inner());
        store.clear();
    }

    /// Releases resident decoded PCM buffers while preserving all [`SoundAsset`] handles and
    /// their backing sources for transparent on-demand re-decoding (called by `trim_memory()`).
    /// Reclaims idle playback buffers and trims decoded sound cache entries.
    pub fn trim_memory(&self) {
        let mut store = self.inner.store.lock().unwrap_or_else(|e| e.into_inner());
        store.trim_reclaimable();
    }

    /// Resolves a live [`SoundId`]'s decoded stereo PCM buffer (test helper exercising the same
    /// cache/re-decode path used by the background playback dispatcher).
    #[cfg(test)]
    fn resolve_stereo(&self, id: super::sound::SoundId) -> Option<Arc<[f32]>> {
        resolve_stereo_from_store(&self.inner.store, id)
    }

    /// Plays a cached [`SoundAsset`] at full volume (`1.0`) without blocking the calling thread.
    pub fn play(&self, sound: SoundAsset) {
        self.play_at(sound, 1.0);
    }

    /// Plays a cached [`SoundAsset`] scaled by `volume` (`0.0..=2.0`) without blocking the calling
    /// thread; backend probing and any evicted-asset re-decoding occur on the background playback
    /// worker thread.
    pub fn play_at(&self, sound: SoundAsset, volume: f32) {
        if !volume.is_finite() || volume <= 0.0 {
            return;
        }
        self.send_dispatch(DispatchCommand::PlayStored {
            id: sound.id,
            volume: volume.clamp(0.0, 2.0),
        });
    }

    /// Plays a [`SoundPlay`] trigger (either a cached [`SoundAsset`] or a [`SoundPreset`]).
    pub fn play_trigger(&self, play: SoundPlay) {
        match play {
            SoundPlay::Asset { asset, volume } => self.play_at(asset, volume),
            SoundPlay::Preset { preset, volume } => self.play_preset(preset, volume),
        }
    }

    /// Plays an ad-hoc decoded or synthesized [`SoundData`] buffer immediately without blocking
    /// the calling thread on audio backend initialization.
    pub fn play_data(&self, data: &SoundData, volume: f32) {
        let buf = data.to_stereo_48k_arc();
        if buf.is_empty() || !volume.is_finite() || volume <= 0.0 {
            return;
        }
        self.send_dispatch(DispatchCommand::PlayRaw {
            stereo_48k: buf,
            volume: volume.clamp(0.0, 2.0),
        });
    }

    /// Synthesizes (and caches) a [`SoundPreset`] and plays it immediately.
    pub fn play_preset(&self, preset: SoundPreset, volume: f32) {
        let asset = self.load_preset(preset);
        self.play_at(asset, volume);
    }

    /// Resolves and plays a freedesktop XDG Sound Theme sound if found on the system.
    ///
    /// Note: resolving and decoding the sound file from disk is synchronous (same as
    /// [`Self::load_system_sound`]); prefer pre-loading in `init()` or via
    /// `EffectCtx::spawn_blocking` and calling
    /// [`Self::play`] in hot interactive paths.
    pub fn play_system_sound(&self, name: &str, volume: f32) -> Result<()> {
        let asset = self.load_system_sound(name)?;
        self.play_at(asset, volume);
        Ok(())
    }

    /// Stops all currently playing voices immediately.
    pub fn stop_all(&self) {
        if let Ok(guard) = self.inner.dispatcher.lock()
            && let Some(ref disp) = *guard
        {
            let _ = disp.tx.send(DispatchCommand::StopAll);
        }
    }

    /// Queries the decoded buffer sample count for `id` (used for diagnostics/testing).
    #[cfg(test)]
    pub(crate) fn cached_sample_count(&self, id: super::sound::SoundId) -> Option<usize> {
        let mut store = self.inner.store.lock().unwrap_or_else(|e| e.into_inner());
        store.get_stereo(id).map(|b| b.len())
    }

    fn send_dispatch(&self, cmd: DispatchCommand) {
        let mut guard = self
            .inner
            .dispatcher
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if guard.as_ref().is_some_and(|d| !d.is_alive())
            && let Some(mut dead) = guard.take()
        {
            dead.shutdown();
        }
        if guard.is_none() {
            *guard = PlaybackDispatcher::spawn(
                Arc::clone(&self.inner.store),
                Arc::clone(&self.inner.driver),
            );
        }
        if let Some(ref disp) = *guard {
            let _ = disp.tx.send(cmd);
        }
    }
}

/// Resolves a live [`SoundId`]'s decoded stereo PCM buffer, transparently re-decoding from its
/// [`SoundSource`] without holding the store mutex if it was trimmed or LRU-evicted.
fn resolve_stereo_from_store(
    store_mutex: &Mutex<SoundAssetStore>,
    id: super::sound::SoundId,
) -> Option<Arc<[f32]>> {
    let source = {
        let mut store = store_mutex.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(buf) = store.get_stereo(id) {
            return Some(buf);
        }
        store.source_for(id)?
    };
    let decoded = match source {
        SoundSource::File { path, ext_hint } => {
            let meta = fs::metadata(&path).ok()?;
            if meta.len() > MAX_SOUND_FILE_BYTES {
                return None;
            }
            let bytes = fs::read(&path).ok()?;
            SoundData::from_vec_with_hint(bytes, ext_hint.as_deref()).ok()?
        }
        SoundSource::EncodedBytes(bytes) => SoundData::from_bytes(&bytes).ok()?,
        SoundSource::Preset(preset) => SoundData::from_preset(preset),
    };
    let stereo_48k = decoded.to_stereo_48k_arc();
    let mut store = store_mutex.lock().unwrap_or_else(|e| e.into_inner());
    store.restore_stereo(id, stereo_48k)
}

fn dispatch_to_driver(
    driver_mutex: &Mutex<Option<Box<dyn PlaybackDriver>>>,
    stereo_48k: Arc<[f32]>,
    volume: f32,
) {
    if stereo_48k.is_empty() || !volume.is_finite() || volume <= 0.0 {
        return;
    }
    let mut guard = driver_mutex.lock().unwrap_or_else(|e| e.into_inner());
    if guard.as_ref().is_some_and(|drv| !drv.is_alive())
        && let Some(mut dead) = guard.take()
    {
        dead.shutdown();
    }
    if guard.is_none() {
        *guard = start_playback_driver();
    }
    if let Some(ref mut drv) = *guard {
        drv.send_play(stereo_48k, volume.clamp(0.0, 2.0));
    }
}

fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_wav_16bit(sample_rate: u32, samples: &[i16]) -> Vec<u8> {
        let data_bytes = (samples.len() * 2) as u32;
        let byte_rate = sample_rate * 2;
        let riff_len = 36 + data_bytes;
        let mut out = Vec::with_capacity((riff_len + 8) as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&riff_len.to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&byte_rate.to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_bytes.to_le_bytes());
        for s in samples {
            out.extend_from_slice(&s.to_le_bytes());
        }
        out
    }

    #[test]
    fn caches_presets_and_supports_unload_and_clear() {
        let engine = AudioPlayer::new();
        let a = engine.load_preset(SoundPreset::Click);
        let b = engine.load_preset(SoundPreset::Click);
        assert_eq!(a.id, b.id);
        assert!(engine.cached_sample_count(a.id).unwrap_or(0) > 0);
        let _ = a.id.get();

        assert!(engine.unload(a));
        assert!(!engine.unload(a));
        assert!(engine.cached_sample_count(a.id).is_none());

        let c = engine.load_preset(SoundPreset::Hover);
        assert_ne!(c.id, a.id);
        engine.clear_cache();
        assert!(engine.cached_sample_count(c.id).is_none());
    }

    #[test]
    fn load_file_deduplicates_by_content_bytes_and_propagates_io_errors() {
        let engine = AudioPlayer::new();
        let dir = std::env::temp_dir().join(format!("waywi-player-dedup-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let wav = build_wav_16bit(48_000, &[1000, -1000, 500, -500]);
        let path_a = dir.join("a.wav");
        let path_b = dir.join("b.wav");
        fs::write(&path_a, &wav).unwrap();
        fs::write(&path_b, &wav).unwrap();

        let asset_a = engine.load_file(&path_a).expect("load a.wav");
        let asset_b = engine.load_file(&path_b).expect("load b.wav");
        let asset_mem = engine.load_bytes(&wav).expect("load wav bytes");
        assert_eq!(asset_a.id, asset_b.id);
        assert_eq!(asset_a.id, asset_mem.id);

        let missing_err = engine
            .load_file(dir.join("missing.wav"))
            .expect_err("missing file must error");
        assert!(
            missing_err
                .io_source()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn with_cache_limit_evicts_oldest_sound_and_redecodes_lazily() {
        let wav_a = build_wav_16bit(48_000, &[100; 32]);
        let wav_b = build_wav_16bit(48_000, &[200; 32]);
        let wav_c = build_wav_16bit(48_000, &[300; 32]);
        // Each 32-frame mono 48kHz WAV resamples to 64 stereo f32 samples = 256 bytes.
        let engine = AudioPlayer::with_cache_limit(512);
        let a = engine.load_bytes(&wav_a).unwrap();
        let b = engine.load_bytes(&wav_b).unwrap();
        let c = engine.load_bytes(&wav_c).unwrap();
        // `a`'s decoded PCM was evicted to honor the 512-byte budget, while `b` & `c` stay cached.
        assert!(engine.cached_sample_count(a.id).is_none());
        assert!(engine.cached_sample_count(b.id).is_some());
        assert!(engine.cached_sample_count(c.id).is_some());
        // Playing/resolving `a` transparently re-decodes without invalidating its handle.
        let redecoded = engine
            .resolve_stereo(a.id)
            .expect("lazy re-decode of evicted sound");
        assert_eq!(redecoded.len(), 64);
        assert_eq!(engine.cached_sample_count(a.id), Some(64));
    }

    #[test]
    fn trim_memory_releases_pcm_but_keeps_file_bytes_and_preset_handles_live() {
        let engine = AudioPlayer::new();
        let dir = std::env::temp_dir().join(format!("waywi-player-trim-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let wav_file = build_wav_16bit(48_000, &[500, -500, 250, -250]);
        let wav_mem = build_wav_16bit(48_000, &[900, -900, 100, -100]);
        let path = dir.join("cue.wav");
        fs::write(&path, &wav_file).unwrap();

        let file_snd = engine.load_file(&path).expect("load file");
        let mem_snd = engine.load_bytes(&wav_mem).expect("load bytes");
        let preset_snd = engine.load_preset(SoundPreset::Click);

        assert!(engine.cached_sample_count(file_snd.id).is_some());
        assert!(engine.cached_sample_count(mem_snd.id).is_some());
        assert!(engine.cached_sample_count(preset_snd.id).is_some());

        engine.trim_memory();
        assert!(engine.cached_sample_count(file_snd.id).is_none());
        assert!(engine.cached_sample_count(mem_snd.id).is_none());
        assert!(engine.cached_sample_count(preset_snd.id).is_none());

        // All handles survive trim_memory() and transparently re-decode on demand.
        assert!(engine.resolve_stereo(file_snd.id).is_some());
        assert!(engine.resolve_stereo(mem_snd.id).is_some());
        assert!(engine.resolve_stereo(preset_snd.id).is_some());

        // Explicit unload / clear_cache permanently invalidate handles.
        assert!(engine.unload(file_snd));
        assert!(engine.resolve_stereo(file_snd.id).is_none());
        engine.clear_cache();
        assert!(engine.resolve_stereo(mem_snd.id).is_none());
        assert!(engine.resolve_stereo(preset_snd.id).is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn dead_playback_driver_is_torn_down_before_respawn() {
        struct DeadDriver {
            shutdown_called: Arc<AtomicBool>,
        }
        impl PlaybackDriver for DeadDriver {
            fn is_alive(&self) -> bool {
                false
            }
            fn send_play(&mut self, _stereo_48k: Arc<[f32]>, _volume: f32) {
                panic!("dead driver must not receive play commands");
            }
            fn send_stop(&mut self) {}
            fn shutdown(&mut self) {
                self.shutdown_called.store(true, Ordering::Release);
            }
        }

        let shutdown_called = Arc::new(AtomicBool::new(false));
        let engine = AudioPlayer::new();
        *engine.inner.driver.lock().unwrap() = Some(Box::new(DeadDriver {
            shutdown_called: Arc::clone(&shutdown_called),
        }));
        dispatch_to_driver(&engine.inner.driver, Arc::from([0.1_f32, 0.1_f32]), 0.5);
        assert!(
            shutdown_called.load(Ordering::Acquire),
            "dead driver must be shut down and evicted on next play"
        );
    }

    #[test]
    fn play_at_returns_nonblocking_and_redecodes_evicted_sound_on_worker() {
        use std::sync::Condvar;
        use std::time::Duration;

        struct RecordingDriver {
            played: Arc<(Mutex<usize>, Condvar)>,
        }
        impl PlaybackDriver for RecordingDriver {
            fn is_alive(&self) -> bool {
                true
            }
            fn send_play(&mut self, stereo_48k: Arc<[f32]>, _volume: f32) {
                if !stereo_48k.is_empty() {
                    let mut g = self.played.0.lock().unwrap();
                    *g += 1;
                    self.played.1.notify_all();
                }
            }
            fn send_stop(&mut self) {}
            fn shutdown(&mut self) {}
        }

        let played = Arc::new((Mutex::new(0usize), Condvar::new()));
        let engine = AudioPlayer::new();
        *engine.inner.driver.lock().unwrap() = Some(Box::new(RecordingDriver {
            played: Arc::clone(&played),
        }));

        let snd = engine.load_preset(SoundPreset::Click);
        engine.trim_memory();
        assert!(engine.cached_sample_count(snd.id).is_none());

        let t0 = std::time::Instant::now();
        engine.play_at(snd, 0.8);
        assert!(
            t0.elapsed() < Duration::from_millis(20),
            "play_at must return without blocking UI thread: {:?}",
            t0.elapsed()
        );

        let g = played.0.lock().unwrap();
        let (count, _) = played
            .1
            .wait_timeout_while(g, Duration::from_secs(1), |c| *c == 0)
            .unwrap();
        assert_eq!(*count, 1);
        assert!(engine.cached_sample_count(snd.id).is_some());
    }

    #[test]
    fn pipewire_playback_frames_honor_requested_and_large_quantums() {
        let stride = std::mem::size_of::<f32>() * 2;
        let max_buf_bytes = 8192 * stride;

        // Honors exact PipeWire requested frame counts across all common & Hi-Res quantums.
        for q in [256_u64, 512, 1024, 2048, 4096, 8192] {
            assert_eq!(
                resolve_pipewire_playback_frames(q, max_buf_bytes, stride),
                q as usize
            );
        }

        // Clamps strictly to physical buffer capacity when requested exceeds allocated slice.
        assert_eq!(
            resolve_pipewire_playback_frames(8192, 4096 * stride, stride),
            4096
        );

        // Falls back to full physical frame capacity when requested == 0 (legacy/unspecified).
        assert_eq!(
            resolve_pipewire_playback_frames(0, max_buf_bytes, stride),
            8192
        );

        // Zero-size guards never underflow or divide by zero.
        assert_eq!(
            resolve_pipewire_playback_frames(1024, stride - 1, stride),
            0
        );
        assert_eq!(resolve_pipewire_playback_frames(1024, max_buf_bytes, 0), 0);
    }
}

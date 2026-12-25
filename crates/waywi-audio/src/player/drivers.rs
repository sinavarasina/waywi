//! Playback output drivers (`rodio`, PipeWire, PulseAudio, and ALSA).

#[cfg(any(
    feature = "audio-playback",
    feature = "pipewire",
    feature = "pulseaudio",
    feature = "alsa"
))]
use std::sync::Arc;
#[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
use std::sync::Mutex;
#[cfg(any(
    feature = "audio-playback",
    feature = "pipewire",
    feature = "pulseaudio",
    feature = "alsa"
))]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(any(
    feature = "audio-playback",
    feature = "pipewire",
    feature = "pulseaudio",
    feature = "alsa"
))]
use std::thread::{self, JoinHandle};

#[cfg(any(
    feature = "audio-playback",
    feature = "pipewire",
    feature = "pulseaudio",
    feature = "alsa"
))]
use crate::sound::MIXER_SAMPLE_RATE;
#[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
use crate::sound::PolyphonicMixer;

#[cfg(any(
    feature = "audio-playback",
    feature = "pipewire",
    feature = "pulseaudio",
    feature = "alsa"
))]
use super::AliveGuard;
use super::PlaybackDriver;
#[cfg(feature = "audio-playback")]
use super::PlayerCommand;

pub(super) fn start_playback_driver() -> Option<Box<dyn PlaybackDriver>> {
    #[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
    if let Some(drv) = NativeDriver::spawn() {
        return Some(Box::new(drv));
    }
    #[cfg(feature = "audio-playback")]
    if let Some(drv) = RodioDriver::spawn() {
        return Some(Box::new(drv));
    }
    None
}

/// Zero-clone `rodio::Source` streaming directly out of a shared `Arc<[f32]>` PCM buffer.
#[cfg(feature = "audio-playback")]
struct ArcSliceSource {
    data: Arc<[f32]>,
    pos: usize,
    channels: rodio::ChannelCount,
    sample_rate: rodio::SampleRate,
    duration: std::time::Duration,
}

#[cfg(feature = "audio-playback")]
impl ArcSliceSource {
    fn new(
        channels: rodio::ChannelCount,
        sample_rate: rodio::SampleRate,
        data: Arc<[f32]>,
    ) -> Self {
        let frames = data.len() / usize::from(channels.get());
        let duration =
            std::time::Duration::from_secs_f64(frames as f64 / f64::from(sample_rate.get()));
        Self {
            data,
            pos: 0,
            channels,
            sample_rate,
            duration,
        }
    }
}

#[cfg(feature = "audio-playback")]
impl Iterator for ArcSliceSource {
    type Item = rodio::Sample;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let sample = *self.data.get(self.pos)?;
        self.pos += 1;
        Some(sample)
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.data.len().saturating_sub(self.pos);
        (remaining, Some(remaining))
    }
}

#[cfg(feature = "audio-playback")]
impl ExactSizeIterator for ArcSliceSource {}

#[cfg(feature = "audio-playback")]
impl rodio::Source for ArcSliceSource {
    #[inline]
    fn current_span_len(&self) -> Option<usize> {
        if self.pos >= self.data.len() {
            Some(0)
        } else {
            Some(self.data.len())
        }
    }

    #[inline]
    fn channels(&self) -> rodio::ChannelCount {
        self.channels
    }

    #[inline]
    fn sample_rate(&self) -> rodio::SampleRate {
        self.sample_rate
    }

    #[inline]
    fn total_duration(&self) -> Option<std::time::Duration> {
        Some(self.duration)
    }
}

/// Idle timeout after which an open `rodio` output sink is released so hardware sinks can suspend
/// and dynamically switch sample rates when no UI SFX are playing.
#[cfg(feature = "audio-playback")]
const RODIO_IDLE_CLOSE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

#[cfg(feature = "audio-playback")]
struct RodioDriver {
    tx: std::sync::mpsc::Sender<PlayerCommand>,
    alive: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

#[cfg(feature = "audio-playback")]
impl RodioDriver {
    fn open_sink() -> Option<rodio::MixerDeviceSink> {
        let mut sink = rodio::DeviceSinkBuilder::open_default_sink().ok()?;
        sink.log_on_drop(false);
        Some(sink)
    }

    fn spawn() -> Option<Self> {
        let (tx, rx) = std::sync::mpsc::channel::<PlayerCommand>();
        let (init_tx, init_rx) = std::sync::mpsc::sync_channel::<bool>(1);
        let alive = Arc::new(AtomicBool::new(true));
        let alive_worker = Arc::clone(&alive);
        let join = thread::Builder::new()
            .name("waywi-audio-rodio".to_owned())
            .spawn(move || {
                let _alive_guard = AliveGuard(alive_worker);
                let Some(initial_sink) = Self::open_sink() else {
                    let _ = init_tx.send(false);
                    return;
                };
                let _ = init_tx.send(true);
                const MIXER_CH: std::num::NonZero<u16> = match std::num::NonZero::new(2) {
                    Some(v) => v,
                    None => unreachable!(),
                };
                const MIXER_RATE: std::num::NonZero<u32> =
                    match std::num::NonZero::new(MIXER_SAMPLE_RATE) {
                        Some(v) => v,
                        None => unreachable!(),
                    };
                let channels = MIXER_CH;
                let rate = MIXER_RATE;
                let mut sink = Some(initial_sink);
                let mut active_players: Vec<rodio::Player> = Vec::new();
                loop {
                    let cmd = if sink.is_some() {
                        match rx.recv_timeout(RODIO_IDLE_CLOSE_TIMEOUT) {
                            Ok(cmd) => cmd,
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                                active_players.retain(|p| !p.empty());
                                if active_players.is_empty() {
                                    sink = None;
                                }
                                continue;
                            }
                            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                        }
                    } else {
                        match rx.recv() {
                            Ok(cmd) => cmd,
                            Err(_) => break,
                        }
                    };
                    match cmd {
                        PlayerCommand::Play { stereo_48k, volume } => {
                            active_players.retain(|p| !p.empty());
                            if sink.is_none() {
                                sink = Self::open_sink();
                            }
                            if let Some(ref active_sink) = sink {
                                let src = ArcSliceSource::new(channels, rate, stereo_48k);
                                let player = rodio::Player::connect_new(active_sink.mixer());
                                player.set_volume(volume);
                                player.append(src);
                                active_players.push(player);
                            }
                        }
                        PlayerCommand::StopAll => {
                            for p in active_players.drain(..) {
                                p.stop();
                            }
                            sink = None;
                        }
                        PlayerCommand::Shutdown => break,
                    }
                }
            })
            .ok()?;
        if !init_rx.recv().unwrap_or(false) {
            let _ = join.join();
            return None;
        }
        Some(Self {
            tx,
            alive,
            join: Some(join),
        })
    }
}

#[cfg(feature = "audio-playback")]
impl PlaybackDriver for RodioDriver {
    fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    fn send_play(&mut self, stereo_48k: Arc<[f32]>, volume: f32) {
        if self
            .tx
            .send(PlayerCommand::Play { stereo_48k, volume })
            .is_err()
        {
            self.alive.store(false, Ordering::Release);
        }
    }

    fn send_stop(&mut self) {
        if self.tx.send(PlayerCommand::StopAll).is_err() {
            self.alive.store(false, Ordering::Release);
        }
    }

    fn shutdown(&mut self) {
        let _ = self.tx.send(PlayerCommand::Shutdown);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

#[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
use std::sync::Condvar;
#[cfg(feature = "pipewire")]
use std::sync::atomic::AtomicUsize;

/// Silent frames (~250 ms at 48 kHz) drained after the last voice finishes before corking the
/// PipeWire stream so short tactile clicks never clip at the tail while idle sinks can suspend.
#[cfg(feature = "pipewire")]
const IDLE_CORK_FRAMES: usize = (MIXER_SAMPLE_RATE / 4) as usize;

/// Maximum time to wait for PulseAudio server latency drain before corking an idle stream.
#[cfg(feature = "pulseaudio")]
const PULSE_DRAIN_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(350);

/// Idle timeout after which an open ALSA hardware PCM device is drained and closed until needed.
#[cfg(feature = "alsa")]
const ALSA_IDLE_CLOSE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

#[cfg(feature = "pipewire")]
enum PwPlaySignal {
    EnsureActive,
    CheckIdleCork,
    StopAll,
    Shutdown,
}

/// Mixer state shared between the player driver and the native output threads.
#[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
type SharedMixer = Arc<(Mutex<PolyphonicMixer>, Condvar)>;

#[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
struct NativeDriver {
    mixer: SharedMixer,
    stop: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
    #[cfg(feature = "pipewire")]
    pw_wake: Option<pipewire::channel::Sender<PwPlaySignal>>,
    #[cfg(feature = "pipewire")]
    idle_frames: Arc<AtomicUsize>,
    join: Option<JoinHandle<()>>,
}

#[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
impl NativeDriver {
    fn spawn() -> Option<Self> {
        #[cfg(feature = "pipewire")]
        let pw_avail = crate::backend::pipewire_runtime_available();
        #[cfg(feature = "pulseaudio")]
        let pulse_avail = crate::backend::pulseaudio_runtime_available();
        #[cfg(feature = "alsa")]
        let alsa_avail = crate::backend::alsa_runtime_available();

        #[cfg(feature = "pipewire")]
        if pw_avail && let Some(drv) = Self::try_spawn_pipewire() {
            return Some(drv);
        }

        #[cfg(feature = "pulseaudio")]
        if pulse_avail
            && let Some(drv) = Self::try_spawn_worker("waywi-audio-pulse", run_pulse_playback)
        {
            return Some(drv);
        }

        #[cfg(feature = "alsa")]
        if alsa_avail
            && let Some(drv) = Self::try_spawn_worker("waywi-audio-alsa", run_alsa_playback)
        {
            return Some(drv);
        }

        // Runtime fallback pass for non-standard socket environments where the fast path skipped
        // a compiled-in backend.
        #[cfg(feature = "pipewire")]
        if !pw_avail && let Some(drv) = Self::try_spawn_pipewire() {
            return Some(drv);
        }

        #[cfg(feature = "pulseaudio")]
        if !pulse_avail
            && let Some(drv) = Self::try_spawn_worker("waywi-audio-pulse", run_pulse_playback)
        {
            return Some(drv);
        }

        #[cfg(feature = "alsa")]
        if !alsa_avail
            && let Some(drv) = Self::try_spawn_worker("waywi-audio-alsa", run_alsa_playback)
        {
            return Some(drv);
        }

        None
    }

    #[cfg(feature = "pipewire")]
    fn try_spawn_pipewire() -> Option<Self> {
        let mixer = Arc::new((Mutex::new(PolyphonicMixer::default()), Condvar::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let alive = Arc::new(AtomicBool::new(true));
        let idle_frames = Arc::new(AtomicUsize::new(0));
        let (pw_tx, pw_rx) = pipewire::channel::channel::<PwPlaySignal>();
        let (init_tx, init_rx) = std::sync::mpsc::sync_channel::<bool>(1);

        let m = Arc::clone(&mixer);
        let s = Arc::clone(&stop);
        let a = Arc::clone(&alive);
        let idle = Arc::clone(&idle_frames);
        let tx_proc = pw_tx.clone();
        let join = thread::Builder::new()
            .name("waywi-audio-pw".to_owned())
            .spawn(move || run_pipewire_playback(m, s, a, idle, tx_proc, pw_rx, init_tx))
            .ok()?;

        if !init_rx.recv().unwrap_or(false) {
            let _ = join.join();
            return None;
        }

        Some(Self {
            mixer,
            stop,
            alive,
            pw_wake: Some(pw_tx),
            idle_frames,
            join: Some(join),
        })
    }

    #[cfg(any(feature = "pulseaudio", feature = "alsa"))]
    fn try_spawn_worker(
        name: &'static str,
        f: fn(SharedMixer, Arc<AtomicBool>, Arc<AtomicBool>, std::sync::mpsc::SyncSender<bool>),
    ) -> Option<Self> {
        let mixer = Arc::new((Mutex::new(PolyphonicMixer::default()), Condvar::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let alive = Arc::new(AtomicBool::new(true));
        let (init_tx, init_rx) = std::sync::mpsc::sync_channel::<bool>(1);
        let m = Arc::clone(&mixer);
        let s = Arc::clone(&stop);
        let a = Arc::clone(&alive);
        let join = thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || f(m, s, a, init_tx))
            .ok()?;

        if !init_rx.recv().unwrap_or(false) {
            let _ = join.join();
            return None;
        }

        Some(Self {
            mixer,
            stop,
            alive,
            #[cfg(feature = "pipewire")]
            pw_wake: None,
            #[cfg(feature = "pipewire")]
            idle_frames: Arc::new(AtomicUsize::new(0)),
            join: Some(join),
        })
    }
}

#[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
impl PlaybackDriver for NativeDriver {
    fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    fn send_play(&mut self, stereo_48k: Arc<[f32]>, volume: f32) {
        #[cfg(feature = "pipewire")]
        self.idle_frames.store(0, Ordering::Release);
        if let Ok(mut g) = self.mixer.0.lock() {
            g.push(stereo_48k, volume);
            self.mixer.1.notify_one();
        }
        #[cfg(feature = "pipewire")]
        if let Some(ref tx) = self.pw_wake
            && tx.send(PwPlaySignal::EnsureActive).is_err()
        {
            self.alive.store(false, Ordering::Release);
        }
    }

    fn send_stop(&mut self) {
        if let Ok(mut g) = self.mixer.0.lock() {
            g.clear();
        }
        #[cfg(feature = "pipewire")]
        if let Some(ref tx) = self.pw_wake {
            let _ = tx.send(PwPlaySignal::StopAll);
        }
    }

    fn shutdown(&mut self) {
        let guard = self.mixer.0.lock();
        self.stop.store(true, Ordering::Release);
        self.mixer.1.notify_all();
        drop(guard);
        #[cfg(feature = "pipewire")]
        if let Some(ref tx) = self.pw_wake {
            let _ = tx.send(PwPlaySignal::Shutdown);
        }
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

#[cfg(feature = "pulseaudio")]
fn mix_next_chunk(mixer: &SharedMixer, stop: &AtomicBool, out: &mut [f32]) -> bool {
    let mut g = mixer.0.lock().unwrap_or_else(|e| e.into_inner());
    g = mixer
        .1
        .wait_while(g, |m| m.is_empty() && !stop.load(Ordering::Acquire))
        .unwrap_or_else(|e| e.into_inner());
    if stop.load(Ordering::Acquire) {
        return false;
    }
    g.mix_f32(out)
}

/// Resolves how many audio frames to render into a dequeued PipeWire playback buffer, honoring
/// `pw_buffer::requested` while clamping strictly to the physical buffer slice capacity.
#[cfg(any(feature = "pipewire", test))]
pub(super) fn resolve_pipewire_playback_frames(
    requested: u64,
    slice_bytes: usize,
    stride: usize,
) -> usize {
    if stride == 0 {
        return 0;
    }
    let max_frames = slice_bytes / stride;
    if max_frames == 0 {
        return 0;
    }
    if requested > 0 {
        usize::try_from(requested)
            .unwrap_or(max_frames)
            .min(max_frames)
    } else {
        max_frames
    }
}

#[cfg(feature = "pipewire")]
fn run_pipewire_playback(
    mixer: SharedMixer,
    stop: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
    idle_frames: Arc<AtomicUsize>,
    pw_tx: pipewire::channel::Sender<PwPlaySignal>,
    pw_rx: pipewire::channel::Receiver<PwPlaySignal>,
    init_tx: std::sync::mpsc::SyncSender<bool>,
) {
    use std::cell::Cell;
    use std::rc::Rc;

    use pipewire as pw;
    use pw::spa;
    use spa::param::ParamType;
    use spa::param::audio::{AudioFormat, AudioInfoRaw};
    use spa::pod::Value as PodValue;
    use spa::pod::serialize::PodSerializer;
    use spa::utils::{Direction, SpaTypes};

    let _alive_guard = AliveGuard(Arc::clone(&alive));
    crate::pipewire::ensure_pipewire_init();
    let Ok(mainloop) = pw::main_loop::MainLoopRc::new(None) else {
        let _ = init_tx.send(false);
        return;
    };
    let Ok(ctx) = pw::context::ContextRc::new(&mainloop, None) else {
        let _ = init_tx.send(false);
        return;
    };
    let Ok(core) = ctx.connect_rc(None) else {
        let _ = init_tx.send(false);
        return;
    };

    let props = pw::properties::properties! {
        *pw::keys::MEDIA_TYPE => "Audio",
        *pw::keys::MEDIA_CATEGORY => "Playback",
        *pw::keys::MEDIA_ROLE => "Event",
        *pw::keys::APP_NAME => "waywi",
        *pw::keys::NODE_NAME => "waywi-audio",
    };
    let Ok(stream) = pw::stream::StreamRc::new(core, "waywi-audio", props) else {
        let _ = init_tx.send(false);
        return;
    };

    let is_active = Rc::new(Cell::new(false));
    let active_state = Rc::clone(&is_active);
    let alive_state = Arc::clone(&alive);
    let mainloop_err = mainloop.clone();
    let m_proc = Arc::clone(&mixer);
    let idle_proc = Arc::clone(&idle_frames);
    let _listener = stream
        .add_local_listener_with_user_data(vec![0.0_f32; 2048 * 2])
        .state_changed(move |_stream, _fbuf, _old, new_state| match new_state {
            pw::stream::StreamState::Streaming => active_state.set(true),
            pw::stream::StreamState::Paused | pw::stream::StreamState::Unconnected => {
                active_state.set(false);
            }
            pw::stream::StreamState::Error(_) => {
                active_state.set(false);
                alive_state.store(false, Ordering::Release);
                mainloop_err.quit();
            }
            pw::stream::StreamState::Connecting => {}
        })
        .process(move |stream, fbuf| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let requested = buffer.requested();
            let datas = buffer.datas_mut();
            let Some(data) = datas.first_mut() else {
                return;
            };
            let stride = std::mem::size_of::<f32>() * 2;
            let Some(slice) = data.data() else {
                return;
            };
            let frame_count = resolve_pipewire_playback_frames(requested, slice.len(), stride);
            if frame_count == 0 {
                return;
            }
            let float_count = frame_count * 2;
            if fbuf.len() < float_count {
                fbuf.resize(float_count, 0.0);
            }
            let out_slice = &mut fbuf[..float_count];
            let has_audio = if let Ok(mut g) = m_proc.0.lock() {
                g.mix_f32(out_slice)
            } else {
                out_slice.fill(0.0);
                false
            };
            for (dst, &sample) in slice.as_chunks_mut::<4>().0.iter_mut().zip(&*out_slice) {
                *dst = sample.to_le_bytes();
            }
            let chunk = data.chunk_mut();
            *chunk.offset_mut() = 0;
            *chunk.stride_mut() = stride as i32;
            *chunk.size_mut() = (float_count * std::mem::size_of::<f32>()) as u32;

            if has_audio {
                idle_proc.store(0, Ordering::Release);
            } else {
                let prev = idle_proc.fetch_add(frame_count, Ordering::AcqRel);
                if prev < IDLE_CORK_FRAMES && prev + frame_count >= IDLE_CORK_FRAMES {
                    let _ = pw_tx.send(PwPlaySignal::CheckIdleCork);
                }
            }
        })
        .register();

    let mut audio_info = AudioInfoRaw::new();
    audio_info.set_format(AudioFormat::F32LE);
    audio_info.set_rate(MIXER_SAMPLE_RATE);
    audio_info.set_channels(2);
    let pod_obj = PodValue::Object(spa::pod::Object {
        type_: SpaTypes::ObjectParamFormat.as_raw(),
        id: ParamType::EnumFormat.as_raw(),
        properties: audio_info.into(),
    });
    let Ok((pod_bytes, _)) = PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &pod_obj)
    else {
        let _ = init_tx.send(false);
        return;
    };
    let Some(pod) = spa::pod::Pod::from_bytes(pod_bytes.get_ref()) else {
        let _ = init_tx.send(false);
        return;
    };
    let mut params = [pod];
    // Omit `RT_PROCESS` so PipeWire enables `PW_STREAM_FLAG_ASYNC` and dispatches `.process()` on
    // this dedicated non-RT mainloop thread, preventing mutex priority inversion on the RT graph.
    let flags = pw::stream::StreamFlags::AUTOCONNECT
        | pw::stream::StreamFlags::MAP_BUFFERS
        | pw::stream::StreamFlags::INACTIVE;
    if stream
        .connect(Direction::Output, None, flags, &mut params)
        .is_err()
    {
        let _ = init_tx.send(false);
        return;
    }

    let stream_ctl = stream.clone();
    let active_ctl = Rc::clone(&is_active);
    let mixer_ctl = Arc::clone(&mixer);
    let idle_ctl = Arc::clone(&idle_frames);
    let stop_ctl = Arc::clone(&stop);
    let mainloop_quit = mainloop.clone();
    let _attached_rx = pw_rx.attach(mainloop.loop_(), move |sig| {
        if stop_ctl.load(Ordering::Acquire) {
            let _ = stream_ctl.disconnect();
            mainloop_quit.quit();
            return;
        }
        match sig {
            PwPlaySignal::EnsureActive => {
                if !active_ctl.get() && stream_ctl.set_active(true).is_ok() {
                    active_ctl.set(true);
                }
            }
            PwPlaySignal::CheckIdleCork => {
                let empty = mixer_ctl.0.lock().map(|g| g.is_empty()).unwrap_or(true);
                if empty
                    && idle_ctl.load(Ordering::Acquire) >= IDLE_CORK_FRAMES
                    && active_ctl.get()
                    && stream_ctl.set_active(false).is_ok()
                {
                    active_ctl.set(false);
                }
            }
            PwPlaySignal::StopAll => {
                if active_ctl.get() {
                    let _ = stream_ctl.flush(false);
                    if stream_ctl.set_active(false).is_ok() {
                        active_ctl.set(false);
                    }
                }
            }
            PwPlaySignal::Shutdown => {
                let _ = stream_ctl.disconnect();
                mainloop_quit.quit();
            }
        }
    });

    let _ = init_tx.send(true);
    mainloop.run();
}

#[cfg(feature = "pulseaudio")]
fn run_pulse_playback(
    mixer: SharedMixer,
    stop: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
    init_tx: std::sync::mpsc::SyncSender<bool>,
) {
    use libpulse_binding as pa;
    use pa::mainloop::threaded::Mainloop;
    use pa::proplist::Proplist;
    use pa::sample::{Format, Spec};
    use pa::stream::{FlagSet as StreamFlags, SeekMode, State as StreamState, Stream};

    let _alive_guard = AliveGuard(alive);

    let Some(mut ml) = Mainloop::new() else {
        let _ = init_tx.send(false);
        return;
    };
    let Some(mut ctx) = pa::context::Context::new(&ml, "waywi-audio") else {
        let _ = init_tx.send(false);
        return;
    };
    let wake = Arc::new((Mutex::new(false), Condvar::new()));
    let wake_cb = Arc::clone(&wake);
    ctx.set_state_callback(Some(Box::new(move || {
        if let Ok(mut g) = wake_cb.0.lock() {
            *g = true;
        }
        wake_cb.1.notify_all();
    })));
    if ctx
        .connect(None, pa::context::FlagSet::NOFLAGS, None)
        .is_err()
        || ml.start().is_err()
    {
        ctx.set_state_callback(None);
        let _ = init_tx.send(false);
        return;
    }

    let connect_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if stop.load(Ordering::Acquire) {
            ml.lock();
            ctx.set_state_callback(None);
            ctx.disconnect();
            ml.unlock();
            ml.stop();
            let _ = init_tx.send(false);
            return;
        }
        ml.lock();
        let st = ctx.get_state();
        ml.unlock();
        match st {
            pa::context::State::Ready => break,
            pa::context::State::Failed | pa::context::State::Terminated => {
                ml.lock();
                ctx.set_state_callback(None);
                ctx.disconnect();
                ml.unlock();
                ml.stop();
                let _ = init_tx.send(false);
                return;
            }
            _ => {
                let Some(rem) = connect_deadline.checked_duration_since(std::time::Instant::now())
                else {
                    ml.lock();
                    ctx.set_state_callback(None);
                    ctx.disconnect();
                    ml.unlock();
                    ml.stop();
                    let _ = init_tx.send(false);
                    return;
                };
                let mut g = wake.0.lock().unwrap_or_else(|e| e.into_inner());
                if !*g && !stop.load(Ordering::Acquire) {
                    let (next_g, _) = wake
                        .1
                        .wait_timeout(g, rem)
                        .unwrap_or_else(|e| e.into_inner());
                    g = next_g;
                }
                *g = false;
            }
        }
    }
    ml.lock();
    ctx.set_state_callback(None);

    let spec = Spec {
        format: Format::F32le,
        channels: 2,
        rate: MIXER_SAMPLE_RATE,
    };
    let Some(mut proplist) = Proplist::new() else {
        ml.unlock();
        ml.stop();
        let _ = init_tx.send(false);
        return;
    };
    let _ = proplist.set_str(pa::proplist::properties::MEDIA_ROLE, "event");
    let _ = proplist.set_str(pa::proplist::properties::APPLICATION_NAME, "waywi");
    let Some(mut stream) =
        Stream::new_with_proplist(&mut ctx, "waywi-audio", &spec, None, &mut proplist)
    else {
        ml.unlock();
        ml.stop();
        let _ = init_tx.send(false);
        return;
    };
    if stream
        .connect_playback(None, None, StreamFlags::START_CORKED, None, None)
        .is_err()
    {
        ml.unlock();
        ml.stop();
        let _ = init_tx.send(false);
        return;
    }
    ml.unlock();
    let _ = init_tx.send(true);

    let mut is_corked = true;
    let mut fbuf = [0.0f32; 512];
    let mut bbuf = [0u8; 512 * 4];
    while !stop.load(Ordering::Acquire) {
        let empty = mixer.0.lock().map(|g| g.is_empty()).unwrap_or(true);
        if empty && !is_corked {
            // Drain server playback latency briefly before corking so tail audio is never clipped.
            let drain_done = Arc::new(AtomicBool::new(false));
            let drain_done_cb = Arc::clone(&drain_done);
            let mixer_cb = Arc::clone(&mixer);
            ml.lock();
            let drain_op = if stream.get_state() == StreamState::Ready {
                Some(stream.drain(Some(Box::new(move |_| {
                    drain_done_cb.store(true, Ordering::Release);
                    if let Ok(_g) = mixer_cb.0.lock() {
                        mixer_cb.1.notify_one();
                    }
                }))))
            } else {
                None
            };
            ml.unlock();

            let still_empty = if drain_op.is_some() {
                let deadline = std::time::Instant::now() + PULSE_DRAIN_TIMEOUT;
                let mut g = mixer.0.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if stop.load(Ordering::Acquire)
                        || !g.is_empty()
                        || drain_done.load(Ordering::Acquire)
                    {
                        break g.is_empty();
                    }
                    let Some(rem) = deadline.checked_duration_since(std::time::Instant::now())
                    else {
                        break g.is_empty();
                    };
                    let (next_g, _) = mixer
                        .1
                        .wait_timeout(g, rem)
                        .unwrap_or_else(|e| e.into_inner());
                    g = next_g;
                }
            } else {
                true
            };

            ml.lock();
            if let Some(mut op) = drain_op
                && op.get_state() == pa::operation::State::Running
            {
                op.cancel();
            }
            if still_empty
                && !stop.load(Ordering::Acquire)
                && stream.get_state() == StreamState::Ready
            {
                let _ = stream.cork(None);
                is_corked = true;
            }
            ml.unlock();
        }
        if !mix_next_chunk(&mixer, &stop, &mut fbuf) {
            continue;
        }
        for (dst, &s) in bbuf.as_chunks_mut::<4>().0.iter_mut().zip(&fbuf) {
            *dst = s.to_le_bytes();
        }
        ml.lock();
        let ctx_dead = matches!(
            ctx.get_state(),
            pa::context::State::Failed | pa::context::State::Terminated
        );
        let stream_dead = matches!(
            stream.get_state(),
            StreamState::Failed | StreamState::Terminated
        );
        if ctx_dead || stream_dead {
            ml.unlock();
            break;
        }
        if stream.get_state() == StreamState::Ready {
            if is_corked {
                let _ = stream.uncork(None);
                is_corked = false;
            }
            let _ = stream.write_copy(&bbuf, 0, SeekMode::Relative);
        }
        ml.unlock();
    }
    ml.lock();
    if stream.get_state() != StreamState::Unconnected {
        let _ = stream.disconnect();
    }
    ctx.disconnect();
    ml.unlock();
    ml.stop();
}

#[cfg(feature = "alsa")]
fn open_alsa_pcm() -> Option<alsa::pcm::PCM> {
    use alsa::pcm::{Access, Format, HwParams, PCM};
    use alsa::{Direction, ValueOr};

    let pcm = PCM::new("default", Direction::Playback, false).ok()?;
    {
        let hwp = HwParams::any(&pcm).ok()?;
        hwp.set_access(Access::RWInterleaved).ok()?;
        hwp.set_format(Format::s16()).ok()?;
        hwp.set_channels(2).ok()?;
        hwp.set_rate(MIXER_SAMPLE_RATE, ValueOr::Nearest).ok()?;
        pcm.hw_params(&hwp).ok()?;
    }
    // Verify i16 I/O is supported on the configured device before returning.
    pcm.io_i16().ok()?;
    Some(pcm)
}

#[cfg(feature = "alsa")]
fn run_alsa_playback(
    mixer: SharedMixer,
    stop: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
    init_tx: std::sync::mpsc::SyncSender<bool>,
) {
    let _alive_guard = AliveGuard(alive);
    let Some(initial_pcm) = open_alsa_pcm() else {
        let _ = init_tx.send(false);
        return;
    };
    let _ = init_tx.send(true);

    let mut pcm = Some(initial_pcm);
    let mut fbuf = [0.0f32; 512];
    let mut ibuf = [0i16; 512];
    while !stop.load(Ordering::Acquire) {
        let has_chunk = {
            let mut g = mixer.0.lock().unwrap_or_else(|e| e.into_inner());
            if pcm.is_some() {
                let (next_g, _) = mixer
                    .1
                    .wait_timeout_while(g, ALSA_IDLE_CLOSE_TIMEOUT, |m| {
                        m.is_empty() && !stop.load(Ordering::Acquire)
                    })
                    .unwrap_or_else(|e| e.into_inner());
                g = next_g;
            } else {
                g = mixer
                    .1
                    .wait_while(g, |m| m.is_empty() && !stop.load(Ordering::Acquire))
                    .unwrap_or_else(|e| e.into_inner());
            }
            if stop.load(Ordering::Acquire) {
                break;
            }
            if g.is_empty() {
                false
            } else {
                g.mix_f32(&mut fbuf)
            }
        };

        if !has_chunk {
            // Release hardware PCM handle after idle timeout so other apps/power management can
            // use or suspend the ALSA device.
            if let Some(handle) = pcm.take() {
                let _ = handle.drain();
                drop(handle);
            }
            continue;
        }

        if pcm.is_none() {
            pcm = open_alsa_pcm();
        }
        let Some(ref handle) = pcm else {
            continue;
        };
        for (dst, &src) in ibuf.iter_mut().zip(&fbuf) {
            *dst = (src * 32767.0).clamp(-32768.0, 32767.0) as i16;
        }
        let write_failed = if let Ok(io) = handle.io_i16() {
            if let Err(err) = io.writei(&ibuf) {
                handle.try_recover(err, true).is_err()
            } else {
                false
            }
        } else {
            true
        };
        if write_failed {
            // Drop dead hardware handle (e.g. HDMI/USB DAC disconnected on DPMS) so the next
            // chunk re-opens the default ALSA device cleanly.
            pcm = None;
        }
    }
    if let Some(handle) = pcm.take() {
        let _ = handle.drain();
    }
}

//! PipeWire, PulseAudio, and ALSA real-time audio capture worker loops.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(feature = "pulseaudio")]
use std::time::Duration;
use std::time::Instant;

use calloop::channel as calloop_channel;

#[cfg(any(feature = "pipewire", feature = "pulseaudio"))]
use super::AudioCaptureTarget;
use super::fft::CaptureAnalyzer;
use super::{AudioCaptureConfig, AudioCaptureFrame};

#[cfg(feature = "pipewire")]
pub(super) fn run_pipewire_capture(
    target: AudioCaptureTarget,
    cfg: AudioCaptureConfig,
    tx: calloop_channel::Sender<AudioCaptureFrame>,
    stop: Arc<AtomicBool>,
    pw_rx: pipewire::channel::Receiver<()>,
    init_tx: std::sync::mpsc::SyncSender<bool>,
) {
    use pipewire as pw;
    use pw::spa;
    use spa::param::ParamType;
    use spa::param::audio::{AudioFormat, AudioInfoRaw};
    use spa::param::format::{MediaSubtype, MediaType};
    use spa::param::format_utils;
    use spa::pod::Value as PodValue;
    use spa::pod::serialize::PodSerializer;
    use spa::utils::{Direction, SpaTypes};

    struct PipeWireCaptureState {
        analyzer: CaptureAnalyzer,
        scratch: Vec<f32>,
        tx: calloop_channel::Sender<AudioCaptureFrame>,
    }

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

    let mut props = pw::properties::properties! {
        *pw::keys::MEDIA_TYPE => "Audio",
        *pw::keys::MEDIA_CATEGORY => "Capture",
        *pw::keys::APP_NAME => "waywi",
        *pw::keys::NODE_NAME => "waywi-capture",
    };
    match &target {
        AudioCaptureTarget::DefaultOutputMonitor => {
            props.insert(*pw::keys::STREAM_CAPTURE_SINK, "true");
            props.insert(*pw::keys::NODE_PASSIVE, "true");
            props.insert(*pw::keys::MEDIA_ROLE, "Monitor");
        }
        AudioCaptureTarget::DefaultInput => {
            props.insert(*pw::keys::MEDIA_ROLE, "Communication");
        }
        AudioCaptureTarget::SinkMonitor(id) => {
            props.insert(*pw::keys::STREAM_CAPTURE_SINK, "true");
            props.insert(*pw::keys::NODE_PASSIVE, "true");
            props.insert(*pw::keys::TARGET_OBJECT, id.to_string());
            props.insert(*pw::keys::MEDIA_ROLE, "Monitor");
        }
        AudioCaptureTarget::Source(id) => {
            props.insert(*pw::keys::TARGET_OBJECT, id.to_string());
            props.insert(*pw::keys::MEDIA_ROLE, "Communication");
        }
        AudioCaptureTarget::DeviceName(name) => {
            if !name.is_empty() {
                props.insert(*pw::keys::TARGET_OBJECT, name.as_str());
            }
        }
    }

    let Ok(stream) = pw::stream::StreamRc::new(core, "waywi-capture", props) else {
        let _ = init_tx.send(false);
        return;
    };

    let mainloop_err = mainloop.clone();
    let stop_proc = Arc::clone(&stop);
    let capture_state = PipeWireCaptureState {
        analyzer: CaptureAnalyzer::new(cfg),
        scratch: Vec::with_capacity(cfg.frame_size * usize::from(cfg.channels)),
        tx,
    };
    let _listener = stream
        .add_local_listener_with_user_data(capture_state)
        .state_changed(move |_stream, state, old_state, new_state| {
            if matches!(old_state, pw::stream::StreamState::Streaming)
                && matches!(
                    new_state,
                    pw::stream::StreamState::Paused | pw::stream::StreamState::Unconnected
                )
                && let Some(frame) = state.analyzer.force_silent(Instant::now())
            {
                let _ = state.tx.send(frame);
            }
            if matches!(new_state, pw::stream::StreamState::Error(_)) {
                mainloop_err.quit();
            }
        })
        .param_changed(move |_stream, state, id, param| {
            let Some(param) = param else {
                return;
            };
            if id != ParamType::Format.as_raw() {
                return;
            }
            let Ok((MediaType::Audio, MediaSubtype::Raw)) = format_utils::parse_format(param)
            else {
                return;
            };
            let mut negotiated = AudioInfoRaw::new();
            if negotiated.parse(param).is_ok() {
                state.analyzer.set_effective_sample_rate(negotiated.rate());
            }
        })
        .process(move |stream, state| {
            if stop_proc.load(Ordering::Acquire) {
                return;
            }
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let datas = buffer.datas_mut();
            let Some(data) = datas.first_mut() else {
                return;
            };
            let chunk = data.chunk();
            let offset = chunk.offset() as usize;
            let size = chunk.size() as usize;
            let Some(raw) = data.data() else {
                return;
            };
            let Some(valid) = raw.get(offset..offset.saturating_add(size)) else {
                return;
            };
            if valid.len() < 4 {
                return;
            }
            state.scratch.clear();
            let (chunks, _) = valid.as_chunks::<4>();
            state.scratch.reserve(chunks.len());
            for bytes in chunks {
                state.scratch.push(f32::from_le_bytes(*bytes));
            }
            if let Some(frame) = state
                .analyzer
                .push_interleaved(&state.scratch, Instant::now())
            {
                let _ = state.tx.send(frame);
            }
        })
        .register();

    let mut audio_info = AudioInfoRaw::new();
    audio_info.set_format(AudioFormat::F32LE);
    if let Some(hz) = cfg.sample_rate {
        audio_info.set_rate(hz);
    }
    audio_info.set_channels(u32::from(cfg.channels));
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
    // this dedicated non-RT mainloop thread, isolating visual/PCM capture from the RT audio graph.
    let flags = pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS;
    if stream
        .connect(Direction::Input, None, flags, &mut params)
        .is_err()
    {
        let _ = init_tx.send(false);
        return;
    }

    let stream_ctl = stream.clone();
    let mainloop_quit = mainloop.clone();
    let _attached_rx = pw_rx.attach(mainloop.loop_(), move |()| {
        let _ = stream_ctl.disconnect();
        mainloop_quit.quit();
    });

    let _ = init_tx.send(true);
    mainloop.run();
    let _ = stream.disconnect();
}

#[cfg(feature = "pulseaudio")]
fn notify_pa_wake(wake: &(std::sync::Mutex<bool>, std::sync::Condvar)) {
    if let Ok(mut g) = wake.0.lock() {
        *g = true;
    }
    wake.1.notify_all();
}

#[cfg(feature = "pulseaudio")]
fn wait_pa_wake(
    wake: &(std::sync::Mutex<bool>, std::sync::Condvar),
    stop: &AtomicBool,
    timeout: Option<Duration>,
) {
    let mut guard = wake.0.lock().unwrap_or_else(|e| e.into_inner());
    if *guard || stop.load(Ordering::Acquire) {
        *guard = false;
        return;
    }
    guard = match timeout {
        Some(dur) => {
            wake.1
                .wait_timeout(guard, dur)
                .unwrap_or_else(|e| e.into_inner())
                .0
        }
        None => wake.1.wait(guard).unwrap_or_else(|e| e.into_inner()),
    };
    *guard = false;
}

#[cfg(feature = "pulseaudio")]
pub(super) fn run_pulse_capture(
    target: AudioCaptureTarget,
    cfg: AudioCaptureConfig,
    tx: calloop_channel::Sender<AudioCaptureFrame>,
    stop: Arc<AtomicBool>,
    wake: Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
    init_tx: std::sync::mpsc::SyncSender<bool>,
) {
    use libpulse_binding as pa;
    use pa::callbacks::ListResult;
    use pa::def::BufferAttr;
    use pa::mainloop::threaded::Mainloop;
    use pa::proplist::Proplist;
    use pa::sample::{Format, Spec};
    use pa::stream::{FlagSet as StreamFlags, PeekResult, State as StreamState, Stream};

    let Some(mut ml) = Mainloop::new() else {
        let _ = init_tx.send(false);
        return;
    };
    let Some(mut ctx) = pa::context::Context::new(&ml, "waywi-capture") else {
        let _ = init_tx.send(false);
        return;
    };
    let wake_state = Arc::clone(&wake);
    ctx.set_state_callback(Some(Box::new(move || {
        notify_pa_wake(&wake_state);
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

    let connect_deadline = Instant::now() + Duration::from_secs(5);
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
                let Some(rem) = connect_deadline.checked_duration_since(Instant::now()) else {
                    ml.lock();
                    ctx.set_state_callback(None);
                    ctx.disconnect();
                    ml.unlock();
                    ml.stop();
                    let _ = init_tx.send(false);
                    return;
                };
                wait_pa_wake(&wake, &stop, Some(rem));
            }
        }
    }

    let is_monitor = matches!(
        target,
        AudioCaptureTarget::DefaultOutputMonitor | AudioCaptureTarget::SinkMonitor(_)
    );
    let is_input = matches!(
        target,
        AudioCaptureTarget::DefaultInput | AudioCaptureTarget::Source(_)
    );

    // Resolve target source/monitor device name cleanly.
    let resolved_dev: Option<String> = match target {
        AudioCaptureTarget::DefaultOutputMonitor => Some("@DEFAULT_MONITOR@".to_owned()),
        AudioCaptureTarget::DefaultInput => Some("@DEFAULT_SOURCE@".to_owned()),
        AudioCaptureTarget::DeviceName(name) if !name.is_empty() => Some(name),
        AudioCaptureTarget::DeviceName(_) => None,
        AudioCaptureTarget::SinkMonitor(id) => {
            let found = Arc::new(std::sync::Mutex::new(None::<String>));
            let found_cb = Arc::clone(&found);
            let done = Arc::new(AtomicBool::new(false));
            let done_cb = Arc::clone(&done);
            let wake_cb = Arc::clone(&wake);
            ml.lock();
            let op = ctx
                .introspect()
                .get_sink_info_by_index(id, move |res| match res {
                    ListResult::Item(info) => {
                        if let Some(mon) = info.monitor_source_name.as_deref()
                            && let Ok(mut g) = found_cb.lock()
                        {
                            *g = Some(mon.to_owned());
                        }
                    }
                    ListResult::End | ListResult::Error => {
                        done_cb.store(true, Ordering::Release);
                        notify_pa_wake(&wake_cb);
                    }
                });
            ml.unlock();
            let op_deadline = Instant::now() + Duration::from_secs(5);
            while !done.load(Ordering::Acquire) && !stop.load(Ordering::Acquire) {
                ml.lock();
                let running = op.get_state() == pa::operation::State::Running;
                ml.unlock();
                if !running {
                    break;
                }
                let Some(rem) = op_deadline.checked_duration_since(Instant::now()) else {
                    break;
                };
                wait_pa_wake(&wake, &stop, Some(rem));
            }
            found.lock().ok().and_then(|g| g.clone())
        }
        AudioCaptureTarget::Source(id) => {
            let found = Arc::new(std::sync::Mutex::new(None::<String>));
            let found_cb = Arc::clone(&found);
            let done = Arc::new(AtomicBool::new(false));
            let done_cb = Arc::clone(&done);
            let wake_cb = Arc::clone(&wake);
            ml.lock();
            let op = ctx
                .introspect()
                .get_source_info_by_index(id, move |res| match res {
                    ListResult::Item(info) => {
                        if let Some(name) = info.name.as_deref()
                            && let Ok(mut g) = found_cb.lock()
                        {
                            *g = Some(name.to_owned());
                        }
                    }
                    ListResult::End | ListResult::Error => {
                        done_cb.store(true, Ordering::Release);
                        notify_pa_wake(&wake_cb);
                    }
                });
            ml.unlock();
            let op_deadline = Instant::now() + Duration::from_secs(5);
            while !done.load(Ordering::Acquire) && !stop.load(Ordering::Acquire) {
                ml.lock();
                let running = op.get_state() == pa::operation::State::Running;
                ml.unlock();
                if !running {
                    break;
                }
                let Some(rem) = op_deadline.checked_duration_since(Instant::now()) else {
                    break;
                };
                wait_pa_wake(&wake, &stop, Some(rem));
            }
            found.lock().ok().and_then(|g| g.clone())
        }
    };

    let spec = Spec {
        format: Format::F32le,
        channels: cfg.channels as u8,
        rate: cfg.sample_rate.unwrap_or(48_000),
    };
    ml.lock();
    let Some(mut proplist) = Proplist::new() else {
        ctx.set_state_callback(None);
        ctx.disconnect();
        ml.unlock();
        ml.stop();
        let _ = init_tx.send(false);
        return;
    };
    let _ = proplist.set_str(pa::proplist::properties::APPLICATION_NAME, "waywi");
    if is_monitor {
        let _ = proplist.set_str(pa::proplist::properties::MEDIA_ROLE, "monitor");
    } else if is_input {
        let _ = proplist.set_str(pa::proplist::properties::MEDIA_ROLE, "communication");
    }
    let Some(mut stream) =
        Stream::new_with_proplist(&mut ctx, "waywi-capture", &spec, None, &mut proplist)
    else {
        ctx.set_state_callback(None);
        ctx.disconnect();
        ml.unlock();
        ml.stop();
        let _ = init_tx.send(false);
        return;
    };

    let wake_stream_state = Arc::clone(&wake);
    stream.set_state_callback(Some(Box::new(move || {
        notify_pa_wake(&wake_stream_state);
    })));
    let wake_read = Arc::clone(&wake);
    stream.set_read_callback(Some(Box::new(move |_| {
        notify_pa_wake(&wake_read);
    })));
    let wake_suspended = Arc::clone(&wake);
    stream.set_suspended_callback(Some(Box::new(move || {
        notify_pa_wake(&wake_suspended);
    })));

    let frag_bytes = (cfg.frame_size * usize::from(cfg.channels) * 4) as u32;
    let attr = BufferAttr {
        maxlength: u32::MAX,
        tlength: u32::MAX,
        prebuf: u32::MAX,
        minreq: u32::MAX,
        fragsize: frag_bytes,
    };
    let mut stream_flags = StreamFlags::ADJUST_LATENCY;
    if is_monitor {
        stream_flags |= StreamFlags::DONT_INHIBIT_AUTO_SUSPEND;
    }
    if cfg.sample_rate.is_none() {
        stream_flags |= StreamFlags::FIX_RATE;
    }
    if stream
        .connect_record(resolved_dev.as_deref(), Some(&attr), stream_flags)
        .is_err()
    {
        stream.set_suspended_callback(None);
        stream.set_read_callback(None);
        stream.set_state_callback(None);
        ctx.set_state_callback(None);
        ctx.disconnect();
        ml.unlock();
        ml.stop();
        let _ = init_tx.send(false);
        return;
    }

    ml.unlock();
    let _ = init_tx.send(true);

    let mut analyzer = CaptureAnalyzer::new(cfg);
    let mut scratch: Vec<f32> = Vec::with_capacity(cfg.frame_size * usize::from(cfg.channels));
    let mut rate_synced = false;
    while !stop.load(Ordering::Acquire) {
        ml.lock();
        let dead = matches!(
            ctx.get_state(),
            pa::context::State::Failed | pa::context::State::Terminated
        ) || matches!(
            stream.get_state(),
            StreamState::Failed | StreamState::Terminated
        );
        if dead {
            ml.unlock();
            break;
        }
        let mut read_any = false;
        if stream.get_state() == StreamState::Ready {
            if !rate_synced {
                if let Some(actual) = stream.get_sample_spec() {
                    analyzer.set_effective_sample_rate(actual.rate);
                }
                rate_synced = true;
            }
            if stream.is_suspended() == Ok(true)
                && let Some(frame) = analyzer.force_silent(Instant::now())
            {
                let _ = tx.send(frame);
            }
            while let Ok(peek) = stream.peek() {
                match peek {
                    PeekResult::Empty => break,
                    PeekResult::Hole(_) => {
                        let _ = stream.discard();
                    }
                    PeekResult::Data(bytes) => {
                        read_any = true;
                        scratch.clear();
                        let (chunks, _) = bytes.as_chunks::<4>();
                        scratch.reserve(chunks.len());
                        for b in chunks {
                            scratch.push(f32::from_le_bytes(*b));
                        }
                        let _ = stream.discard();
                        if let Some(frame) = analyzer.push_interleaved(&scratch, Instant::now()) {
                            let _ = tx.send(frame);
                        }
                    }
                }
            }
        }
        ml.unlock();
        if !read_any {
            wait_pa_wake(&wake, &stop, None);
        }
    }

    ml.lock();
    stream.set_suspended_callback(None);
    stream.set_read_callback(None);
    stream.set_state_callback(None);
    ctx.set_state_callback(None);
    if stream.get_state() != StreamState::Unconnected {
        let _ = stream.disconnect();
    }
    ctx.disconnect();
    ml.unlock();
    ml.stop();
}

#[cfg(feature = "alsa")]
pub(super) fn run_alsa_capture(
    dev_name: String,
    cfg: AudioCaptureConfig,
    tx: calloop_channel::Sender<AudioCaptureFrame>,
    stop: Arc<AtomicBool>,
    init_tx: std::sync::mpsc::SyncSender<bool>,
) {
    use alsa::pcm::{Access, Format, HwParams, PCM};
    use alsa::{Direction, ValueOr};

    let Ok(pcm) = PCM::new(&dev_name, Direction::Capture, false) else {
        let _ = init_tx.send(false);
        return;
    };
    let target_rate = cfg.sample_rate.unwrap_or(48_000);
    let (use_f32, actual_rate) = {
        let Ok(hwp) = HwParams::any(&pcm) else {
            let _ = init_tx.send(false);
            return;
        };
        if hwp.set_access(Access::RWInterleaved).is_err() {
            let _ = init_tx.send(false);
            return;
        }
        let f32_ok = hwp.set_format(Format::float()).is_ok();
        if !f32_ok && hwp.set_format(Format::s16()).is_err() {
            let _ = init_tx.send(false);
            return;
        }
        if hwp.set_channels(u32::from(cfg.channels)).is_err()
            || hwp.set_rate(target_rate, ValueOr::Nearest).is_err()
            || pcm.hw_params(&hwp).is_err()
        {
            let _ = init_tx.send(false);
            return;
        }
        let negotiated_rate = hwp.get_rate().unwrap_or(target_rate);
        (f32_ok, negotiated_rate)
    };
    let _ = init_tx.send(true);

    let ch = usize::from(cfg.channels);
    let chunk_frames = cfg.frame_size.min(512);
    let mut analyzer = CaptureAnalyzer::new(cfg);
    analyzer.set_effective_sample_rate(actual_rate);

    if use_f32 {
        let Ok(io) = pcm.io_f32() else {
            return;
        };
        let mut buf = vec![0.0_f32; chunk_frames * ch];
        while !stop.load(Ordering::Acquire) {
            match io.readi(&mut buf) {
                Ok(n) if n > 0 => {
                    if let Some(frame) = analyzer.push_interleaved(&buf[..n * ch], Instant::now()) {
                        let _ = tx.send(frame);
                    }
                }
                Ok(_) => {}
                Err(err) => {
                    if pcm.try_recover(err, true).is_err() {
                        break;
                    }
                }
            }
        }
    } else {
        let Ok(io) = pcm.io_i16() else {
            return;
        };
        let mut ibuf = vec![0_i16; chunk_frames * ch];
        let mut fbuf = vec![0.0_f32; chunk_frames * ch];
        while !stop.load(Ordering::Acquire) {
            match io.readi(&mut ibuf) {
                Ok(n) if n > 0 => {
                    let count = n * ch;
                    for (dst, &s) in fbuf[..count].iter_mut().zip(&ibuf[..count]) {
                        *dst = f32::from(s) / 32768.0;
                    }
                    if let Some(frame) = analyzer.push_interleaved(&fbuf[..count], Instant::now()) {
                        let _ = tx.send(frame);
                    }
                }
                Ok(_) => {}
                Err(err) => {
                    if pcm.try_recover(err, true).is_err() {
                        break;
                    }
                }
            }
        }
    }
}

//! Persistent screen-capture stream coordinator and dedicated coalescing SHM decode worker.
//!
//! Orchestrates the Wayland `waywi-wayland` capture backend with `waywi-render`'s `LiveTextureStore`
//! and `AssetCache` while enforcing zero-idle teardown and bounded single-slot SHM coalescing so
//! high-resolution live captures never starve `AsyncTaskWorker` or accumulate multi-megabyte buffers.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use wayland_client::QueueHandle;

use crate::arena::FrameSharedFn;
use crate::asset::AssetCache;
use crate::geometry::BufferRect;
use crate::image::{ImageAsset, ImageFilter};
use crate::reconcile::{Reconciler, RetainedSurfaceKey};
use crate::render::{ActiveRenderer, DmabufPresentParams, RenderBackend};
use crate::subscription::SubscriptionKey;
use crate::wayland::WaylandState;
use crate::wayland_ext::{
    CaptureFrameMeta, CaptureOutputMode, CaptureStreamConfig, CaptureStreamEvent,
    CaptureStreamFrame, CaptureTransport, ScreencopyFrame, ScreencopyTarget,
};
use waywi_core::capture::DmabufBufferSpec;
use waywi_core::display::OutputTransform;
use waywi_core::error::Error as WaywiError;
use waywi_core::sync::retire_thread;
use waywi_wayland::screencopy::{RawScreencopyBuffer, RawShmStreamFrame};

type WakeupHook = Arc<Mutex<Option<Box<dyn Fn() + Send + Sync>>>>;

fn fire_wakeup(hook: &WakeupHook) {
    if let Ok(guard) = hook.lock()
        && let Some(wake) = &*guard
    {
        wake();
    }
}

enum DecodeJob {
    Stream {
        stream_id: u64,
        slot_id: u32,
        frame: RawShmStreamFrame,
        output_mode: CaptureOutputMode,
    },
    OneShot {
        request_id: u64,
        raw: RawScreencopyBuffer,
    },
}

pub(crate) enum DecodeCompletion {
    StreamFrame {
        stream_id: u64,
        slot_id: u32,
        decoded: ScreencopyFrame,
        transform: OutputTransform,
        damage: Vec<BufferRect>,
        presentation_time_ns: Option<u64>,
        output_mode: CaptureOutputMode,
    },
    OneShot {
        request_id: u64,
        frame: ScreencopyFrame,
    },
}

struct CoalescingQueue {
    /// Latest-frame-wins pending SHM decode slot per active stream (bounded to 1 per stream).
    stream_latest: HashMap<u64, (u32, RawShmStreamFrame, CaptureOutputMode)>,
    stream_order: VecDeque<u64>,
    oneshots: VecDeque<(u64, RawScreencopyBuffer)>,
    stopped: bool,
}

/// Lazy single-thread SHM pixel decoder with per-stream latest-frame-wins coalescing.
///
/// Spawns zero threads until an SHM capture actually arrives, and retires non-blockingly on drop.
pub(crate) struct CaptureDecodeWorker {
    shared: Arc<(Mutex<CoalescingQueue>, Condvar)>,
    tx_done: mpsc::Sender<DecodeCompletion>,
    rx_done: mpsc::Receiver<DecodeCompletion>,
    wakeup: WakeupHook,
    handle: Mutex<Option<JoinHandle<()>>>,
}

impl Default for CaptureDecodeWorker {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for CaptureDecodeWorker {
    fn drop(&mut self) {
        {
            let mut guard = self.shared.0.lock().unwrap_or_else(|e| e.into_inner());
            guard.stopped = true;
            guard.stream_latest.clear();
            guard.stream_order.clear();
            guard.oneshots.clear();
            self.shared.1.notify_all();
        }
        if let Some(h) = self.handle.lock().unwrap_or_else(|e| e.into_inner()).take() {
            retire_thread(h);
        }
    }
}

impl CaptureDecodeWorker {
    pub(crate) fn new() -> Self {
        let (tx_done, rx_done) = mpsc::channel();
        Self {
            shared: Arc::new((
                Mutex::new(CoalescingQueue {
                    stream_latest: HashMap::new(),
                    stream_order: VecDeque::new(),
                    oneshots: VecDeque::new(),
                    stopped: false,
                }),
                Condvar::new(),
            )),
            tx_done,
            rx_done,
            wakeup: Arc::new(Mutex::new(None)),
            handle: Mutex::new(None),
        }
    }

    pub(crate) fn set_wakeup<F>(&self, wake: F)
    where
        F: Fn() + Send + Sync + 'static,
    {
        if let Ok(mut guard) = self.wakeup.lock() {
            *guard = Some(Box::new(wake));
        }
    }

    fn ensure_started(&self) -> bool {
        let mut hguard = self.handle.lock().unwrap_or_else(|e| e.into_inner());
        if hguard.is_some() {
            return true;
        }
        let shared = Arc::clone(&self.shared);
        let tx = self.tx_done.clone();
        let wakeup = Arc::clone(&self.wakeup);
        let spawned = thread::Builder::new()
            .name("waywi-capture-decode".to_owned())
            .spawn(move || {
                loop {
                    let job = {
                        let (lock, cvar) = &*shared;
                        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                        while guard.oneshots.is_empty()
                            && guard.stream_order.is_empty()
                            && !guard.stopped
                        {
                            guard = cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
                        }
                        if guard.stopped {
                            break;
                        }
                        if let Some((request_id, raw)) = guard.oneshots.pop_front() {
                            Some(DecodeJob::OneShot { request_id, raw })
                        } else if let Some(stream_id) = guard.stream_order.pop_front() {
                            guard.stream_latest.remove(&stream_id).map(
                                |(slot_id, frame, output_mode)| DecodeJob::Stream {
                                    stream_id,
                                    slot_id,
                                    frame,
                                    output_mode,
                                },
                            )
                        } else {
                            None
                        }
                    };

                    let Some(job) = job else {
                        continue;
                    };

                    let completion = match job {
                        DecodeJob::OneShot { request_id, raw } => DecodeCompletion::OneShot {
                            request_id,
                            frame: raw.decode_to_rgba(),
                        },
                        DecodeJob::Stream {
                            stream_id,
                            slot_id,
                            frame,
                            output_mode,
                        } => {
                            let transform = frame.transform();
                            let damage = frame.damage().to_vec();
                            let presentation_time_ns = frame.presentation_time_ns();
                            let decoded = frame.decode_full();
                            DecodeCompletion::StreamFrame {
                                stream_id,
                                slot_id,
                                decoded,
                                transform,
                                damage,
                                presentation_time_ns,
                                output_mode,
                            }
                        }
                    };

                    if tx.send(completion).is_err() {
                        break;
                    }
                    fire_wakeup(&wakeup);
                }
            });
        match spawned {
            Ok(h) => {
                *hguard = Some(h);
                true
            }
            Err(_) => false,
        }
    }

    /// Submits a one-shot SHM capture buffer for off-thread decoding.
    pub(crate) fn submit_oneshot(&self, request_id: u64, raw: RawScreencopyBuffer) -> bool {
        if !self.ensure_started() {
            return false;
        }
        let (lock, cvar) = &*self.shared;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.oneshots.push_back((request_id, raw));
        cvar.notify_one();
        true
    }

    /// Submits a persistent stream SHM slot for off-thread decoding, replacing any unstarted
    /// pending frame for the same `stream_id` and returning the displaced `slot_id` (if any) so
    /// the Wayland ring can release it immediately.
    pub(crate) fn submit_stream_shm(
        &self,
        stream_id: u64,
        slot_id: u32,
        frame: RawShmStreamFrame,
        output_mode: CaptureOutputMode,
    ) -> (bool, Option<u32>) {
        if !self.ensure_started() {
            return (false, None);
        }
        let (lock, cvar) = &*self.shared;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let displaced = guard
            .stream_latest
            .insert(stream_id, (slot_id, frame, output_mode))
            .map(|(old_slot, _, _)| old_slot);
        if displaced.is_none() {
            guard.stream_order.push_back(stream_id);
        }
        cvar.notify_one();
        (true, displaced)
    }

    /// Discards any unstarted queued decode job for `stream_id` when the stream stops.
    pub(crate) fn cancel_stream(&self, stream_id: u64) {
        let mut guard = self.shared.0.lock().unwrap_or_else(|e| e.into_inner());
        guard.stream_latest.remove(&stream_id);
        guard.stream_order.retain(|&id| id != stream_id);
    }

    pub(crate) fn drain_completions(&self, out: &mut Vec<DecodeCompletion>) {
        while let Ok(item) = self.rx_done.try_recv() {
            out.push(item);
        }
    }
}

struct ActiveCaptureStream<M> {
    stream_id: u64,
    target: ScreencopyTarget,
    config: CaptureStreamConfig,
    map: FrameSharedFn<CaptureStreamEvent, M>,
    live_asset: Option<ImageAsset>,
    next_resume_at: Option<Instant>,
}

/// Manages active `Screencopy::stream` subscriptions, their stable live `ImageAsset` handles,
/// DMA-BUF handshakes, SHM coalescing decode jobs, and rate-limit deadlines.
pub(crate) struct CaptureStreamCoordinator<M> {
    next_stream_id: u64,
    by_key: HashMap<SubscriptionKey, ActiveCaptureStream<M>>,
    key_by_id: HashMap<u64, SubscriptionKey>,
    pub(crate) decode_worker: CaptureDecodeWorker,
}

impl<M> Default for CaptureStreamCoordinator<M> {
    fn default() -> Self {
        Self::new()
    }
}

impl<M> CaptureStreamCoordinator<M> {
    pub(crate) fn new() -> Self {
        Self {
            next_stream_id: 1,
            by_key: HashMap::new(),
            key_by_id: HashMap::new(),
            decode_worker: CaptureDecodeWorker::new(),
        }
    }

    /// Synchronizes declared `Screencopy::stream` subscriptions against active Wayland streams.
    pub(crate) fn sync(
        &mut self,
        declared: &[(
            SubscriptionKey,
            ScreencopyTarget,
            CaptureStreamConfig,
            FrameSharedFn<CaptureStreamEvent, M>,
        )],
        wl: &mut WaylandState,
        qh: &QueueHandle<WaylandState>,
        renderer: &mut ActiveRenderer,
        assets: &mut AssetCache,
        out_messages: &mut VecDeque<M>,
    ) where
        M: 'static,
    {
        let mut wanted_keys: HashSet<SubscriptionKey> = HashSet::with_capacity(declared.len());
        let mut latest_by_key: HashMap<
            SubscriptionKey,
            (
                ScreencopyTarget,
                CaptureStreamConfig,
                FrameSharedFn<CaptureStreamEvent, M>,
            ),
        > = HashMap::with_capacity(declared.len());
        for (key, target, cfg, map) in declared {
            wanted_keys.insert(*key);
            latest_by_key.insert(*key, (target.clone(), *cfg, map.clone()));
        }

        // Teardown unsubscribed streams immediately (Zero-Idle guarantee).
        let to_remove: Vec<SubscriptionKey> = self
            .by_key
            .keys()
            .filter(|k| !wanted_keys.contains(k))
            .copied()
            .collect();
        for key in to_remove {
            self.teardown_key(key, wl, renderer, assets);
        }

        let dmabuf_allowed = wl.supports_dmabuf_capture() && renderer.supports_dmabuf_import();

        for (key, (target, config, map)) in latest_by_key {
            let needs_restart = self
                .by_key
                .get(&key)
                .is_some_and(|existing| existing.target != target || existing.config != config);
            if needs_restart {
                self.teardown_key(key, wl, renderer, assets);
            }

            if let Some(existing) = self.by_key.get_mut(&key) {
                existing.map = map;
                continue;
            }

            let stream_id = self.next_stream_id;
            self.next_stream_id = self.next_stream_id.wrapping_add(1).max(1);
            match wl.start_capture_stream(qh, stream_id, &target, config, dmabuf_allowed) {
                Ok(()) => {
                    self.key_by_id.insert(stream_id, key);
                    self.by_key.insert(
                        key,
                        ActiveCaptureStream {
                            stream_id,
                            target,
                            config,
                            map,
                            live_asset: None,
                            next_resume_at: None,
                        },
                    );
                }
                Err(err) => {
                    out_messages.push_back(map.call(CaptureStreamEvent::Error(Arc::new(err))));
                }
            }
        }
    }

    fn teardown_key(
        &mut self,
        key: SubscriptionKey,
        wl: &mut WaylandState,
        renderer: &mut ActiveRenderer,
        assets: &mut AssetCache,
    ) {
        if let Some(active) = self.by_key.remove(&key) {
            self.key_by_id.remove(&active.stream_id);
            wl.stop_capture_stream(active.stream_id);
            self.decode_worker.cancel_stream(active.stream_id);
            renderer.drop_dmabuf_slots(active.stream_id);
            if let Some(asset) = active.live_asset {
                renderer.drop_live_texture(asset.id);
                assets.unload(asset.id);
            }
        }
    }

    /// Stops all active streams and releases all Wayland/GPU/CPU capture resources on shutdown.
    pub(crate) fn cleanup_all(
        &mut self,
        wl: &mut WaylandState,
        renderer: &mut ActiveRenderer,
        assets: &mut AssetCache,
    ) {
        let keys: Vec<SubscriptionKey> = self.by_key.keys().copied().collect();
        for k in keys {
            self.teardown_key(k, wl, renderer, assets);
        }
    }

    /// Returns the earliest `min_frame_interval` resume deadline across all rate-limited streams.
    #[must_use]
    pub(crate) fn earliest_resume_deadline(&self) -> Option<Instant> {
        self.by_key.values().filter_map(|s| s.next_resume_at).min()
    }

    /// Resumes any rate-limited capture streams whose `min_frame_interval` has elapsed.
    pub(crate) fn tick_rate_limits(
        &mut self,
        now: Instant,
        wl: &mut WaylandState,
        qh: &QueueHandle<WaylandState>,
    ) {
        let due_ids: Vec<u64> = self
            .by_key
            .values_mut()
            .filter_map(|s| {
                if s.next_resume_at.is_some_and(|dl| now >= dl) {
                    s.next_resume_at = None;
                    Some(s.stream_id)
                } else {
                    None
                }
            })
            .collect();
        for id in due_ids {
            wl.resume_capture_stream(qh, id);
        }
    }

    /// Handles `WaylandEvent::CaptureStreamDmabufSlots`: attempts Vulkan import and confirms or
    /// rejects the DMA-BUF ring back to `waywi-wayland`.
    pub(crate) fn on_dmabuf_slots(
        &mut self,
        stream_id: u64,
        generation: u64,
        slots: Vec<(u32, DmabufBufferSpec)>,
        wl: &mut WaylandState,
        qh: &QueueHandle<WaylandState>,
        renderer: &mut ActiveRenderer,
    ) {
        if !self.key_by_id.contains_key(&stream_id) {
            return;
        }
        match renderer.register_dmabuf_slots(stream_id, slots) {
            Ok(()) => {
                wl.confirm_capture_stream_dmabuf(qh, stream_id, generation);
            }
            Err(_err) => {
                renderer.drop_dmabuf_slots(stream_id);
                wl.reject_capture_stream_dmabuf(qh, stream_id, generation);
            }
        }
    }

    /// Handles `WaylandEvent::CaptureStreamDmabufReady`: blits on GPU into the stream's live
    /// texture, invalidates only referencing image bounds, releases the capture slot, and delivers
    /// the frame event.
    #[expect(
        clippy::too_many_arguments,
        reason = "orchestrates GPU blit, AssetCache metadata, localized reconciler invalidation, and Wayland slot release"
    )]
    pub(crate) fn on_dmabuf_ready(
        &mut self,
        stream_id: u64,
        slot_id: u32,
        width: u32,
        height: u32,
        transform: OutputTransform,
        crop_uv: [f32; 4],
        damage: Vec<BufferRect>,
        presentation_time_ns: Option<u64>,
        wl: &mut WaylandState,
        qh: &QueueHandle<WaylandState>,
        renderer: &mut ActiveRenderer,
        assets: &mut AssetCache,
        reconciler: &mut Reconciler<M>,
        out_messages: &mut VecDeque<M>,
    ) where
        M: Clone + 'static,
    {
        let Some(&key) = self.key_by_id.get(&stream_id) else {
            return;
        };
        let Some(stream) = self.by_key.get_mut(&key) else {
            return;
        };

        let (asset, size_changed) = match stream.live_asset {
            Some(prev) => match assets.update_gpu_external(prev.id, width, height) {
                Some(pair) => pair,
                None => (assets.register_gpu_external(width, height), true),
            },
            None => (assets.register_gpu_external(width, height), true),
        };
        stream.live_asset = Some(asset);

        if let Err(err) = renderer.present_dmabuf_slot(
            stream_id,
            slot_id,
            asset.id,
            DmabufPresentParams {
                dst_width: width,
                dst_height: height,
                transform,
                crop_uv,
            },
        ) {
            wl.release_capture_stream_slot(qh, stream_id, slot_id);
            out_messages.push_back(stream.map.call(CaptureStreamEvent::Error(Arc::new(err))));
            return;
        }

        let rev = assets.revision_of(asset.id);
        let new_dims = size_changed.then_some((width, height));
        let mut dirty_surfaces: Vec<RetainedSurfaceKey> = Vec::new();
        reconciler.invalidate_asset_in_place(asset.id, rev, new_dims, &mut dirty_surfaces);
        for rk in dirty_surfaces {
            if let Some(s) = reconciler.surfaces.get(&rk) {
                let rects = s.dirty_buffer_rects();
                wl.notify_surface_damage(rk, &rects, s.full_redraw);
            }
        }

        if let Some(interval) = stream.config.min_frame_interval {
            stream.next_resume_at = Some(Instant::now() + interval);
        }
        wl.release_capture_stream_slot(qh, stream_id, slot_id);

        let meta = CaptureFrameMeta::new(
            width,
            height,
            CaptureTransport::Dmabuf,
            transform,
            damage,
            presentation_time_ns,
        );
        out_messages.push_back(
            stream
                .map
                .call(CaptureStreamEvent::Frame(CaptureStreamFrame {
                    asset: Some(asset),
                    pixels: None,
                    meta,
                })),
        );
    }

    /// Handles `WaylandEvent::CaptureStreamShmReady`: tries fast in-place partial-damage decode
    /// on unscaled live images or offloads full/scaled decoding to the coalescing worker.
    #[expect(
        clippy::too_many_arguments,
        reason = "coordinates fast partial-damage SHM path and coalescing background worker fallback"
    )]
    pub(crate) fn on_shm_ready(
        &mut self,
        stream_id: u64,
        slot_id: u32,
        frame: RawShmStreamFrame,
        wl: &mut WaylandState,
        qh: &QueueHandle<WaylandState>,
        renderer: &mut ActiveRenderer,
        assets: &mut AssetCache,
        reconciler: &mut Reconciler<M>,
        out_messages: &mut VecDeque<M>,
    ) where
        M: Clone + 'static,
    {
        let Some(&key) = self.key_by_id.get(&stream_id) else {
            wl.release_capture_stream_slot(qh, stream_id, slot_id);
            return;
        };
        let Some(stream) = self.by_key.get_mut(&key) else {
            wl.release_capture_stream_slot(qh, stream_id, slot_id);
            return;
        };

        // Fast path: when `LiveImage` already has a same-sized dynamic CPU buffer and the
        // compositor reported bounded partial damage (unscaled), decode only the damaged
        // sub-rects directly into `AssetCache` and upload only the union rect to the GPU!
        let (out_w, out_h) = frame.output_dimensions();
        if stream.config.output_mode == CaptureOutputMode::LiveImage
            && !frame.damage().is_empty()
            && let Some(existing) = stream.live_asset
            && existing.width == out_w
            && existing.height == out_h
            && assets.is_dynamic(existing.id)
        {
            let full_area = u64::from(out_w).saturating_mul(u64::from(out_h));
            let dmg_area: u64 = frame
                .damage()
                .iter()
                .map(|r| u64::from(r.width.max(0) as u32) * u64::from(r.height.max(0) as u32))
                .sum();
            // Run inline partial decode only when damaged area is <= 25% of frame (bounded UI latency).
            if full_area > 0 && dmg_area.saturating_mul(4) <= full_area {
                let mut partial_ok = None;
                if let Some(decoded_img) = assets.get(existing.id) {
                    let mut buf = decoded_img.pixels.to_vec();
                    if let Some(union_rect) = frame.decode_damage_into(&mut buf, out_w, out_h) {
                        partial_ok = Some((buf, union_rect));
                    }
                }
                if let Some((buf, union_rect)) = partial_ok
                    && let Ok((updated, _)) =
                        assets.update_dynamic_premultiplied_owned(existing.id, out_w, out_h, buf)
                {
                    if let Some(img) = assets.get(updated.id) {
                        renderer.sync_dynamic_rgba(
                            updated.id,
                            out_w,
                            out_h,
                            img.pixels.as_ref(),
                            Some(union_rect),
                            ImageFilter::Bilinear,
                        );
                    }
                    let rev = assets.revision_of(updated.id);
                    let mut dirty_surfaces = Vec::new();
                    reconciler.invalidate_asset_in_place(
                        updated.id,
                        rev,
                        None,
                        &mut dirty_surfaces,
                    );
                    for rk in dirty_surfaces {
                        if let Some(s) = reconciler.surfaces.get(&rk) {
                            let rects = s.dirty_buffer_rects();
                            wl.notify_surface_damage(rk, &rects, s.full_redraw);
                        }
                    }
                    if let Some(interval) = stream.config.min_frame_interval {
                        stream.next_resume_at = Some(Instant::now() + interval);
                    }
                    wl.release_capture_stream_slot(qh, stream_id, slot_id);
                    let meta = CaptureFrameMeta::new(
                        out_w,
                        out_h,
                        CaptureTransport::Shm,
                        frame.transform(),
                        frame.damage().to_vec(),
                        frame.presentation_time_ns(),
                    );
                    out_messages.push_back(stream.map.call(CaptureStreamEvent::Frame(
                        CaptureStreamFrame {
                            asset: Some(updated),
                            pixels: None,
                            meta,
                        },
                    )));
                    return;
                }
            }
        }

        let (submitted, displaced_slot) = self.decode_worker.submit_stream_shm(
            stream_id,
            slot_id,
            frame,
            stream.config.output_mode,
        );
        if let Some(old_slot) = displaced_slot {
            wl.release_capture_stream_slot(qh, stream_id, old_slot);
        }
        if !submitted {
            wl.release_capture_stream_slot(qh, stream_id, slot_id);
        }
    }

    /// Commits a decoded SHM stream frame returned by [`CaptureDecodeWorker`].
    #[expect(
        clippy::too_many_arguments,
        reason = "commits decoded SHM frame to AssetCache, GPU LiveTextureStore, Reconciler, and Wayland ring"
    )]
    pub(crate) fn on_shm_decoded(
        &mut self,
        stream_id: u64,
        slot_id: u32,
        decoded: ScreencopyFrame,
        transform: OutputTransform,
        damage: Vec<BufferRect>,
        presentation_time_ns: Option<u64>,
        output_mode: CaptureOutputMode,
        wl: &mut WaylandState,
        qh: &QueueHandle<WaylandState>,
        renderer: &mut ActiveRenderer,
        assets: &mut AssetCache,
        reconciler: &mut Reconciler<M>,
        out_messages: &mut VecDeque<M>,
    ) where
        M: Clone + 'static,
    {
        wl.release_capture_stream_slot(qh, stream_id, slot_id);
        let Some(&key) = self.key_by_id.get(&stream_id) else {
            return;
        };
        let Some(stream) = self.by_key.get_mut(&key) else {
            return;
        };

        if let Some(interval) = stream.config.min_frame_interval {
            stream.next_resume_at = Some(Instant::now() + interval);
        }

        let meta = CaptureFrameMeta::new(
            decoded.width,
            decoded.height,
            CaptureTransport::Shm,
            transform,
            damage,
            presentation_time_ns,
        );

        match output_mode {
            CaptureOutputMode::LiveImage => {
                if decoded.width == 0 || decoded.height == 0 {
                    return;
                }
                let (asset, size_changed) = match stream.live_asset {
                    Some(prev) => match assets.update_dynamic_premultiplied_owned(
                        prev.id,
                        decoded.width,
                        decoded.height,
                        decoded.rgba,
                    ) {
                        Ok(pair) => pair,
                        Err(_) => return,
                    },
                    None => (
                        assets.insert_dynamic_premultiplied(
                            decoded.width,
                            decoded.height,
                            decoded.rgba,
                        ),
                        true,
                    ),
                };
                stream.live_asset = Some(asset);
                if let Some(img) = assets.get(asset.id) {
                    renderer.sync_dynamic_rgba(
                        asset.id,
                        asset.width,
                        asset.height,
                        img.pixels.as_ref(),
                        None,
                        ImageFilter::Bilinear,
                    );
                }
                let rev = assets.revision_of(asset.id);
                let new_dims = size_changed.then_some((asset.width, asset.height));
                let mut dirty_surfaces = Vec::new();
                reconciler.invalidate_asset_in_place(asset.id, rev, new_dims, &mut dirty_surfaces);
                for rk in dirty_surfaces {
                    if let Some(s) = reconciler.surfaces.get(&rk) {
                        let rects = s.dirty_buffer_rects();
                        wl.notify_surface_damage(rk, &rects, s.full_redraw);
                    }
                }
                out_messages.push_back(stream.map.call(CaptureStreamEvent::Frame(
                    CaptureStreamFrame {
                        asset: Some(asset),
                        pixels: None,
                        meta,
                    },
                )));
            }
            CaptureOutputMode::CpuPixels => {
                out_messages.push_back(stream.map.call(CaptureStreamEvent::Frame(
                    CaptureStreamFrame {
                        asset: None,
                        pixels: Some(decoded),
                        meta,
                    },
                )));
            }
            _ => {}
        }
    }

    pub(crate) fn on_stream_stopped(
        &mut self,
        stream_id: u64,
        renderer: &mut ActiveRenderer,
        assets: &mut AssetCache,
        out_messages: &mut VecDeque<M>,
    ) where
        M: 'static,
    {
        if let Some(key) = self.key_by_id.remove(&stream_id)
            && let Some(active) = self.by_key.remove(&key)
        {
            self.decode_worker.cancel_stream(stream_id);
            renderer.drop_dmabuf_slots(stream_id);
            if let Some(asset) = active.live_asset {
                renderer.drop_live_texture(asset.id);
                assets.unload(asset.id);
            }
            out_messages.push_back(active.map.call(CaptureStreamEvent::Stopped));
        }
    }

    pub(crate) fn on_stream_error(
        &mut self,
        stream_id: u64,
        error: WaywiError,
        renderer: &mut ActiveRenderer,
        assets: &mut AssetCache,
        out_messages: &mut VecDeque<M>,
    ) where
        M: 'static,
    {
        if let Some(key) = self.key_by_id.remove(&stream_id)
            && let Some(active) = self.by_key.remove(&key)
        {
            self.decode_worker.cancel_stream(stream_id);
            renderer.drop_dmabuf_slots(stream_id);
            if let Some(asset) = active.live_asset {
                renderer.drop_live_texture(asset.id);
                assets.unload(asset.id);
            }
            out_messages.push_back(active.map.call(CaptureStreamEvent::Error(Arc::new(error))));
        }
    }
}

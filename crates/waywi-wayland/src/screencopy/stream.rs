//! Persistent damage-tracked screen capture streams over `ext_image_copy_capture_v1` (with
//! zero-copy DMA-BUF or reusable 2-slot SHM rings) and `zwlr_screencopy_manager_v1` v2/v3.

use std::os::fd::AsFd;
use std::rc::Rc;
use std::sync::Arc;

use memmap2::Mmap;
use wayland_client::protocol::{wl_buffer, wl_output, wl_shm};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum, event_created_child};
use wayland_protocols::ext::image_capture_source::v1::client::ext_image_capture_source_v1::ExtImageCaptureSourceV1;
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1, FailureReason},
    ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1::{self, ZwpLinuxBufferParamsV1},
    zwp_linux_dmabuf_v1::{self, ZwpLinuxDmabufV1},
};
use wayland_protocols_wlr::screencopy::v1::client::zwlr_screencopy_frame_v1::{
    self, Flags as WlrFlags, ZwlrScreencopyFrameV1,
};

use waywi_core::capture::{
    CaptureAlpha, CaptureOutputMode, CaptureTransportPreference, DRM_FORMAT_ABGR8888,
    DRM_FORMAT_ARGB8888, DRM_FORMAT_XBGR8888, DRM_FORMAT_XRGB8888, DmabufBufferSpec,
};
use waywi_core::display::{OutputId, OutputTransform};
use waywi_core::error::Error as WaywiError;
use waywi_core::geometry::{Bounds, BufferRect, LogicalSize};

use crate::connection::WaylandState;
use crate::ext::{CaptureStreamConfig, ScreencopyFrame};
use crate::output::map_transform;
use crate::surface_state::WaylandEvent;

use super::decode::{
    ReusableShmRing, SlotDamageTracker, compute_scaled_dimensions, decode_raw_shm_to_rgba,
    decode_region_unscaled_into, format_alpha, format_priority, map_buffer_damage_to_upright,
    sanitize_capture_region, upright_dimensions_core,
};
use super::gbm::{GbmBo, GbmDevice, allocate_single_plane_dmabuf, open_gbm_device};
use super::{DmabufParamsData, ExtFrameData, ScreencopyBufferData, WlrFrameData};

/// Detached read-only slice of a reusable SHM ring slot handed off to the capture decode worker.
#[derive(Debug)]
pub struct RawShmStreamFrame {
    pub(crate) mmap: Arc<Mmap>,
    pub(crate) slot_offset: usize,
    pub(crate) slot_bytes: usize,
    pub(crate) format: wl_shm::Format,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) stride: u32,
    pub(crate) transform: wl_output::Transform,
    pub(crate) crop: Option<(u32, u32, u32, u32)>,
    pub(crate) max_size: Option<(u32, u32)>,
    pub(crate) damage: Vec<BufferRect>,
    pub(crate) presentation_time_ns: Option<u64>,
}

impl RawShmStreamFrame {
    /// Returns the upright output `(width, height)` after transform, crop, and optional `max_size`.
    #[must_use]
    pub fn output_dimensions(&self) -> (u32, u32) {
        let tr = map_transform(self.transform);
        let (up_w, up_h) = upright_dimensions_core(self.width, self.height, tr);
        let (cw, ch) = match self.crop {
            Some((x, y, w, h)) => {
                let x = x.min(up_w.saturating_sub(1));
                let y = y.min(up_h.saturating_sub(1));
                (
                    w.min(up_w.saturating_sub(x)).max(1),
                    h.min(up_h.saturating_sub(y)).max(1),
                )
            }
            None => (up_w, up_h),
        };
        compute_scaled_dimensions(cw, ch, self.max_size)
    }

    #[must_use]
    pub fn transform(&self) -> OutputTransform {
        map_transform(self.transform)
    }

    #[must_use]
    pub fn alpha(&self) -> CaptureAlpha {
        format_alpha(self.format)
    }

    #[must_use]
    pub fn damage(&self) -> &[BufferRect] {
        &self.damage
    }

    #[must_use]
    pub fn presentation_time_ns(&self) -> Option<u64> {
        self.presentation_time_ns
    }

    /// Decodes the entire captured frame into a fresh [`ScreencopyFrame`].
    #[must_use]
    pub fn decode_full(&self) -> ScreencopyFrame {
        let end = self
            .slot_offset
            .saturating_add(self.slot_bytes)
            .min(self.mmap.len());
        let src = self.mmap.get(self.slot_offset..end).unwrap_or(&[]);
        decode_raw_shm_to_rgba(
            src,
            self.format,
            self.width,
            self.height,
            self.stride,
            self.transform,
            self.crop,
            self.max_size,
        )
    }

    /// Decodes only the compositor-reported damaged sub-rectangles directly into an existing
    /// unscaled `dst` buffer (`dst_w * dst_h * 4` bytes), returning the union dirty [`BufferRect`]
    /// for partial GPU texture upload, or `None` when a full decode is required (scaling active,
    /// dimension mismatch, or full-frame damage).
    pub fn decode_damage_into(&self, dst: &mut [u8], dst_w: u32, dst_h: u32) -> Option<BufferRect> {
        if self.max_size.is_some() || self.damage.is_empty() {
            return None;
        }
        let tr = map_transform(self.transform);
        let (up_w, up_h) = upright_dimensions_core(self.width, self.height, tr);
        let (cx, cy, cw, ch) = match self.crop {
            Some((x, y, w, h)) => {
                let x = x.min(up_w.saturating_sub(1));
                let y = y.min(up_h.saturating_sub(1));
                (
                    x,
                    y,
                    w.min(up_w.saturating_sub(x)).max(1),
                    h.min(up_h.saturating_sub(y)).max(1),
                )
            }
            None => (0, 0, up_w, up_h),
        };
        if cw != dst_w || ch != dst_h {
            return None;
        }
        let expected_len = (cw as usize).checked_mul(ch as usize)?.checked_mul(4)?;
        if dst.len() < expected_len {
            return None;
        }
        let end = self
            .slot_offset
            .saturating_add(self.slot_bytes)
            .min(self.mmap.len());
        let src = self.mmap.get(self.slot_offset..end)?;
        let crop_rect = BufferRect {
            x: cx as i32,
            y: cy as i32,
            width: cw as i32,
            height: ch as i32,
        };
        let dst_stride = (cw as usize) * 4;
        let mut union: Option<BufferRect> = None;

        for &buf_dmg in &self.damage {
            let Some(up_dmg) = map_buffer_damage_to_upright(buf_dmg, self.width, self.height, tr)
            else {
                continue;
            };
            let Some(clipped) = up_dmg.intersect(crop_rect) else {
                continue;
            };
            let rel = BufferRect {
                x: clipped.x - cx as i32,
                y: clipped.y - cy as i32,
                width: clipped.width,
                height: clipped.height,
            };
            decode_region_unscaled_into(
                src,
                self.format,
                self.width,
                self.height,
                self.stride,
                tr,
                (cx, cy, cw, ch),
                rel,
                dst,
                dst_stride,
            );
            union = Some(match union {
                Some(prev) => prev.union(rel),
                None => rel,
            });
        }
        union
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct ExtConstraintBatch {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) shm_format: Option<wl_shm::Format>,
    pub(super) dmabuf_device: Option<Vec<u8>>,
    pub(super) dmabuf_formats: Vec<(u32, Vec<u64>)>,
}

impl ExtConstraintBatch {
    pub(super) fn reset(&mut self) {
        self.width = 0;
        self.height = 0;
        self.shm_format = None;
        self.dmabuf_device = None;
        self.dmabuf_formats.clear();
    }

    pub(super) fn offer_shm_format(&mut self, fmt: wl_shm::Format) {
        if let Some(prio) = format_priority(fmt) {
            let better = self
                .shm_format
                .and_then(format_priority)
                .is_none_or(|cur| prio > cur);
            if better {
                self.shm_format = Some(fmt);
            }
        }
    }

    pub(super) fn best_dmabuf_format(&self) -> Option<(u32, &[u64])> {
        const ORDER: [u32; 4] = [
            DRM_FORMAT_ARGB8888,
            DRM_FORMAT_XRGB8888,
            DRM_FORMAT_ABGR8888,
            DRM_FORMAT_XBGR8888,
        ];
        for wanted in ORDER {
            if let Some((_, mods)) = self.dmabuf_formats.iter().find(|(f, _)| *f == wanted) {
                return Some((wanted, mods.as_slice()));
            }
        }
        None
    }
}

struct DmabufSlot {
    // DROP ORDER MATTERS:
    // `buffer` destroys before `_bo` (`gbm_bo_destroy`) before parent `GbmDevice`.
    buffer: wl_buffer::WlBuffer,
    _bo: GbmBo,
    busy: bool,
    damage: SlotDamageTracker,
}

impl Drop for DmabufSlot {
    fn drop(&mut self) {
        self.buffer.destroy();
    }
}

struct PendingDmabufSlot {
    params: ZwpLinuxBufferParamsV1,
    bo: Option<GbmBo>,
    spec: Option<DmabufBufferSpec>,
    buffer: Option<wl_buffer::WlBuffer>,
}

impl Drop for PendingDmabufSlot {
    fn drop(&mut self) {
        self.params.destroy();
        if let Some(buf) = self.buffer.take() {
            buf.destroy();
        }
    }
}

enum DmabufRingState {
    Allocating {
        generation: u64,
        _device: Rc<GbmDevice>,
        pending: [Option<PendingDmabufSlot>; 2],
        tried_linear: bool,
    },
    AwaitingGpuConfirm {
        generation: u64,
        _device: Rc<GbmDevice>,
        slots: [DmabufSlot; 2],
        tried_linear: bool,
    },
    Active {
        _device: Rc<GbmDevice>,
        slots: [DmabufSlot; 2],
    },
}

pub(super) struct ExtStreamBackend {
    // DROP ORDER MATTERS:
    // Active frame and buffer rings drop before `session` and `source`.
    frame: Option<ExtImageCopyCaptureFrameV1>,
    dmabuf: Option<DmabufRingState>,
    shm_ring: Option<ReusableShmRing>,
    session: ExtImageCopyCaptureSessionV1,
    source: ExtImageCaptureSourceV1,
    receiving_constraints: bool,
    pending_batch: ExtConstraintBatch,
    active_constraints: ExtConstraintBatch,
    constraints_dirty: bool,
    in_flight_slot: Option<usize>,
    in_flight_is_dmabuf: bool,
    next_slot_hint: usize,
    frame_transform: wl_output::Transform,
    frame_damage: Vec<BufferRect>,
    frame_presentation_ns: Option<u64>,
    dmabuf_disabled: bool,
    dmabuf_generation: u64,
}

impl Drop for ExtStreamBackend {
    fn drop(&mut self) {
        if let Some(f) = self.frame.take() {
            f.destroy();
        }
        self.dmabuf = None;
        self.shm_ring = None;
        self.session.destroy();
        self.source.destroy();
    }
}

pub(super) struct WlrStreamBackend {
    // DROP ORDER MATTERS:
    // `frame` and `shm_ring` drop before output handle.
    frame: Option<ZwlrScreencopyFrameV1>,
    shm_ring: Option<ReusableShmRing>,
    output: wl_output::WlOutput,
    region: Option<(i32, i32, i32, i32)>,
    chosen_format: Option<(wl_shm::Format, u32, u32, u32)>,
    in_flight_slot: Option<usize>,
    next_slot_hint: usize,
    y_invert: bool,
    copied: bool,
    had_first_frame: bool,
    frame_damage: Vec<BufferRect>,
}

impl Drop for WlrStreamBackend {
    fn drop(&mut self) {
        if let Some(f) = self.frame.take() {
            f.destroy();
        }
        self.shm_ring = None;
    }
}

pub(super) enum StreamBackend {
    Ext(Box<ExtStreamBackend>),
    Wlr(Box<WlrStreamBackend>),
}

pub(crate) struct CaptureStreamSession {
    pub(super) output_id: Option<OutputId>,
    pub(super) config: CaptureStreamConfig,
    pub(super) dmabuf_allowed: bool,
    pub(super) crop: Option<Bounds>,
    pub(super) output_logical_size: LogicalSize,
    pub(super) waiting_for_rate_limit: bool,
    pub(super) stopped: bool,
    pub(super) backend: StreamBackend,
}

struct ResolvedCrop {
    px: Option<(u32, u32, u32, u32)>,
    uv: [f32; 4],
    width: u32,
    height: u32,
}

fn parse_dmabuf_modifiers(bytes: &[u8]) -> Vec<u64> {
    bytes
        .as_chunks::<8>()
        .0
        .iter()
        .map(|chunk| u64::from_ne_bytes(*chunk))
        .collect()
}

fn compute_crop_pixels_and_uv(
    crop: Option<Bounds>,
    output_logical_size: LogicalSize,
    bw: u32,
    bh: u32,
    transform: OutputTransform,
) -> ResolvedCrop {
    let (up_w, up_h) = upright_dimensions_core(bw, bh, transform);
    if up_w == 0 || up_h == 0 {
        return ResolvedCrop {
            px: None,
            uv: [0.0, 0.0, 1.0, 1.0],
            width: 0,
            height: 0,
        };
    }
    let Some(b) = crop else {
        return ResolvedCrop {
            px: None,
            uv: [0.0, 0.0, 1.0, 1.0],
            width: up_w,
            height: up_h,
        };
    };
    let sx = if output_logical_size.width.0 > 0.0 {
        up_w as f32 / output_logical_size.width.0
    } else {
        1.0
    };
    let sy = if output_logical_size.height.0 > 0.0 {
        up_h as f32 / output_logical_size.height.0
    } else {
        1.0
    };
    let cx = (b.x.0 * sx).floor().clamp(0.0, (up_w - 1) as f32) as u32;
    let cy = (b.y.0 * sy).floor().clamp(0.0, (up_h - 1) as f32) as u32;
    let cw = (b.width.0 * sx).ceil().clamp(1.0, (up_w - cx) as f32) as u32;
    let ch = (b.height.0 * sy).ceil().clamp(1.0, (up_h - cy) as f32) as u32;
    let uv = [
        cx as f32 / up_w as f32,
        cy as f32 / up_h as f32,
        cw as f32 / up_w as f32,
        ch as f32 / up_h as f32,
    ];
    ResolvedCrop {
        px: Some((cx, cy, cw, ch)),
        uv,
        width: cw,
        height: ch,
    }
}

impl CaptureStreamSession {
    pub(super) fn new_ext(
        output_id: Option<OutputId>,
        source: ExtImageCaptureSourceV1,
        session: ExtImageCopyCaptureSessionV1,
        config: CaptureStreamConfig,
        dmabuf_allowed: bool,
        crop: Option<(Bounds, LogicalSize)>,
    ) -> Self {
        let (crop_bounds, output_logical_size) = match crop {
            Some((b, sz)) => (Some(b), sz),
            None => (None, LogicalSize::ZERO),
        };
        Self {
            output_id,
            config,
            dmabuf_allowed,
            crop: crop_bounds,
            output_logical_size,
            waiting_for_rate_limit: false,
            stopped: false,
            backend: StreamBackend::Ext(Box::new(ExtStreamBackend {
                frame: None,
                dmabuf: None,
                shm_ring: None,
                session,
                source,
                receiving_constraints: false,
                pending_batch: ExtConstraintBatch::default(),
                active_constraints: ExtConstraintBatch::default(),
                constraints_dirty: false,
                in_flight_slot: None,
                in_flight_is_dmabuf: false,
                next_slot_hint: 0,
                frame_transform: wl_output::Transform::Normal,
                frame_damage: Vec::new(),
                frame_presentation_ns: None,
                dmabuf_disabled: false,
                dmabuf_generation: 0,
            })),
        }
    }

    pub(super) fn new_wlr(
        output_id: OutputId,
        output: wl_output::WlOutput,
        region: Option<Bounds>,
        config: CaptureStreamConfig,
    ) -> waywi_core::error::Result<Self> {
        let sanitized = match region {
            Some(b) => Some(sanitize_capture_region(b)?),
            None => None,
        };
        Ok(Self {
            output_id: Some(output_id),
            config,
            dmabuf_allowed: false,
            crop: None,
            output_logical_size: LogicalSize::ZERO,
            waiting_for_rate_limit: false,
            stopped: false,
            backend: StreamBackend::Wlr(Box::new(WlrStreamBackend {
                frame: None,
                shm_ring: None,
                output,
                region: sanitized,
                chosen_format: None,
                in_flight_slot: None,
                next_slot_hint: 0,
                y_invert: false,
                copied: false,
                had_first_frame: false,
                frame_damage: Vec::new(),
            })),
        })
    }
}

fn want_dmabuf_for_stream(state: &WaylandState, stream: &CaptureStreamSession) -> bool {
    if !stream.dmabuf_allowed || state.screencopy.dmabuf.is_none() {
        return false;
    }
    if stream.config.output_mode != CaptureOutputMode::LiveImage {
        return false;
    }
    if stream.config.transport == CaptureTransportPreference::ShmOnly {
        return false;
    }
    match &stream.backend {
        StreamBackend::Ext(ext) => {
            !ext.dmabuf_disabled && ext.active_constraints.best_dmabuf_format().is_some()
        }
        StreamBackend::Wlr(_) => false,
    }
}

fn begin_ext_dmabuf_allocation(
    state: &mut WaylandState,
    stream_id: u64,
    force_linear: bool,
    qh: &QueueHandle<WaylandState>,
) -> bool {
    let Some(dmabuf_global) = state.screencopy.dmabuf.clone() else {
        return false;
    };
    let Some(stream) = state.screencopy.streams.get_mut(&stream_id) else {
        return false;
    };
    let StreamBackend::Ext(ext) = &mut stream.backend else {
        return false;
    };
    let w = ext.active_constraints.width;
    let h = ext.active_constraints.height;
    let Some((fourcc, mods)) = ext.active_constraints.best_dmabuf_format() else {
        return false;
    };
    let mods_owned = mods.to_vec();
    let dev_bytes = ext.active_constraints.dmabuf_device.clone();

    let Ok(gbm_dev) = open_gbm_device(dev_bytes.as_deref()) else {
        return false;
    };

    let mut slots_alloc = Vec::with_capacity(2);
    for _ in 0..2 {
        match allocate_single_plane_dmabuf(&gbm_dev, w, h, fourcc, &mods_owned, force_linear) {
            Ok(pair) => slots_alloc.push(pair),
            Err(_) => return false,
        }
    }

    ext.dmabuf_generation = ext.dmabuf_generation.wrapping_add(1).max(1);
    let generation = ext.dmabuf_generation;
    let mut pending: [Option<PendingDmabufSlot>; 2] = [None, None];
    for (idx, (bo, wl_fd, spec)) in slots_alloc.into_iter().enumerate() {
        let params = dmabuf_global.create_params(
            qh,
            DmabufParamsData {
                stream_id,
                slot_id: idx as u32,
                generation,
            },
        );
        let mod_hi = (spec.drm_modifier >> 32) as u32;
        let mod_lo = (spec.drm_modifier & 0xffff_ffff) as u32;
        params.add(
            wl_fd.as_fd(),
            0,
            spec.plane.offset,
            spec.plane.stride,
            mod_hi,
            mod_lo,
        );
        params.create(
            w as i32,
            h as i32,
            fourcc,
            zwp_linux_buffer_params_v1::Flags::empty(),
        );
        // `wl_fd` is queued into the Wayland socket buffer on `params.add` and closed cleanly here.
        drop(wl_fd);
        pending[idx] = Some(PendingDmabufSlot {
            params,
            bo: Some(bo),
            spec: Some(spec),
            buffer: None,
        });
    }

    ext.shm_ring = None;
    ext.dmabuf = Some(DmabufRingState::Allocating {
        generation,
        _device: gbm_dev,
        pending,
        tried_linear: force_linear,
    });
    true
}

fn ensure_ext_stream_buffers_and_capture(
    state: &mut WaylandState,
    stream_id: u64,
    qh: &QueueHandle<WaylandState>,
) {
    let want_dmabuf = state
        .screencopy
        .streams
        .get(&stream_id)
        .is_some_and(|s| want_dmabuf_for_stream(state, s));

    let (need_alloc_dmabuf, dmabuf_only, need_shm) = {
        let Some(stream) = state.screencopy.streams.get(&stream_id) else {
            return;
        };
        if stream.stopped || stream.waiting_for_rate_limit {
            return;
        }
        let StreamBackend::Ext(ext) = &stream.backend else {
            return;
        };
        if ext.frame.is_some()
            || ext.active_constraints.width == 0
            || ext.active_constraints.height == 0
        {
            return;
        }
        let dmabuf_only = stream.config.transport == CaptureTransportPreference::DmabufOnly;
        match &ext.dmabuf {
            Some(DmabufRingState::Active { .. }) if want_dmabuf && !ext.constraints_dirty => {
                (false, dmabuf_only, false)
            }
            Some(
                DmabufRingState::Allocating { .. } | DmabufRingState::AwaitingGpuConfirm { .. },
            ) if want_dmabuf && !ext.constraints_dirty => {
                return;
            }
            _ if want_dmabuf => (true, dmabuf_only, false),
            _ => (false, dmabuf_only, true),
        }
    };

    if need_alloc_dmabuf {
        if begin_ext_dmabuf_allocation(state, stream_id, false, qh) {
            return;
        }
        if begin_ext_dmabuf_allocation(state, stream_id, true, qh) {
            return;
        }
        if dmabuf_only {
            fail_stream(
                state,
                stream_id,
                WaywiError::surface("DMA-BUF capture requested but GBM/DMA-BUF allocation failed"),
            );
            return;
        }
        if let Some(stream) = state.screencopy.streams.get_mut(&stream_id)
            && let StreamBackend::Ext(ext) = &mut stream.backend
        {
            ext.dmabuf_disabled = true;
            ext.dmabuf = None;
        }
    } else if need_shm && dmabuf_only {
        fail_stream(
            state,
            stream_id,
            WaywiError::surface("DMA-BUF capture requested but unavailable in this session"),
        );
        return;
    }

    // Submit capture on active DMA-BUF ring or allocate/reuse 2-slot SHM ring.
    let use_active_dmabuf = state.screencopy.streams.get(&stream_id).is_some_and(|s| {
        matches!(
            &s.backend,
            StreamBackend::Ext(ext) if matches!(ext.dmabuf, Some(DmabufRingState::Active { .. }))
        )
    });

    if use_active_dmabuf {
        submit_ext_stream_frame_dmabuf(state, stream_id, qh);
        return;
    }

    let Ok(wl_shm) = smithay_client_toolkit::globals::ProvidesBoundGlobal::bound_global(&state.shm)
    else {
        fail_stream(
            state,
            stream_id,
            WaywiError::wayland_connection("wl_shm not bound"),
        );
        return;
    };

    let Some(stream) = state.screencopy.streams.get_mut(&stream_id) else {
        return;
    };
    let StreamBackend::Ext(ext) = &mut stream.backend else {
        return;
    };
    let (Some(fmt), w, h) = (
        ext.active_constraints.shm_format,
        ext.active_constraints.width,
        ext.active_constraints.height,
    ) else {
        fail_stream(
            state,
            stream_id,
            WaywiError::surface("ext_image_copy_capture_v1 offered no supported SHM format"),
        );
        return;
    };
    let Some(stride) = w.checked_mul(4) else {
        fail_stream(
            state,
            stream_id,
            WaywiError::surface("ext_image_copy_capture_v1 width overflow"),
        );
        return;
    };

    let need_recreate = ext
        .shm_ring
        .as_ref()
        .is_none_or(|ring| !ring.matches(fmt, w, h, stride));
    if need_recreate {
        match ReusableShmRing::new(&wl_shm, qh, fmt, w, h, stride) {
            Ok(ring) => {
                ext.shm_ring = Some(ring);
                ext.constraints_dirty = false;
            }
            Err(err) => {
                fail_stream(state, stream_id, err);
                return;
            }
        }
    }

    submit_ext_stream_frame_shm(state, stream_id, qh);
}

fn submit_ext_stream_frame_dmabuf(
    state: &mut WaylandState,
    stream_id: u64,
    qh: &QueueHandle<WaylandState>,
) {
    let Some(stream) = state.screencopy.streams.get_mut(&stream_id) else {
        return;
    };
    if stream.stopped || stream.waiting_for_rate_limit {
        return;
    }
    let StreamBackend::Ext(ext) = &mut stream.backend else {
        return;
    };
    if ext.frame.is_some() {
        return;
    }
    let w = ext.active_constraints.width;
    let h = ext.active_constraints.height;
    if w == 0 || h == 0 {
        return;
    }
    let Some(DmabufRingState::Active { slots, .. }) = ext.dmabuf.as_mut() else {
        return;
    };
    let preferred = ext.next_slot_hint & 1;
    let slot_idx = if !slots[preferred].busy {
        preferred
    } else if !slots[preferred ^ 1].busy {
        preferred ^ 1
    } else {
        return;
    };

    let slot = &mut slots[slot_idx];
    slot.busy = true;
    let frame = ext
        .session
        .create_frame(qh, ExtFrameData::Stream(stream_id));
    frame.attach_buffer(&slot.buffer);
    if slot.damage.needs_full || slot.damage.rects.is_empty() {
        frame.damage_buffer(0, 0, w as i32, h as i32);
    } else {
        for r in &slot.damage.rects {
            let rx = r.x.max(0);
            let ry = r.y.max(0);
            let rw = r.width.max(1).min((w as i32).saturating_sub(rx).max(1));
            let rh = r.height.max(1).min((h as i32).saturating_sub(ry).max(1));
            frame.damage_buffer(rx, ry, rw, rh);
        }
    }
    frame.capture();
    ext.frame = Some(frame);
    ext.in_flight_slot = Some(slot_idx);
    ext.in_flight_is_dmabuf = true;
    ext.next_slot_hint = slot_idx ^ 1;
    ext.frame_transform = wl_output::Transform::Normal;
    ext.frame_damage.clear();
    ext.frame_presentation_ns = None;
}

fn submit_ext_stream_frame_shm(
    state: &mut WaylandState,
    stream_id: u64,
    qh: &QueueHandle<WaylandState>,
) {
    let Some(stream) = state.screencopy.streams.get_mut(&stream_id) else {
        return;
    };
    if stream.stopped || stream.waiting_for_rate_limit {
        return;
    }
    let StreamBackend::Ext(ext) = &mut stream.backend else {
        return;
    };
    if ext.frame.is_some() {
        return;
    }
    let Some(ring) = ext.shm_ring.as_mut() else {
        return;
    };
    let Some(slot_idx) = ring.acquire_idle_slot(ext.next_slot_hint) else {
        return;
    };
    ring.slot_busy[slot_idx] = true;
    let frame = ext
        .session
        .create_frame(qh, ExtFrameData::Stream(stream_id));
    frame.attach_buffer(&ring.buffers[slot_idx]);
    let dmg = &ring.slot_damage[slot_idx];
    if dmg.needs_full || dmg.rects.is_empty() {
        frame.damage_buffer(0, 0, ring.width as i32, ring.height as i32);
    } else {
        for r in &dmg.rects {
            let rx = r.x.max(0);
            let ry = r.y.max(0);
            let rw = r
                .width
                .max(1)
                .min((ring.width as i32).saturating_sub(rx).max(1));
            let rh = r
                .height
                .max(1)
                .min((ring.height as i32).saturating_sub(ry).max(1));
            frame.damage_buffer(rx, ry, rw, rh);
        }
    }
    frame.capture();
    ext.frame = Some(frame);
    ext.in_flight_slot = Some(slot_idx);
    ext.in_flight_is_dmabuf = false;
    ext.next_slot_hint = slot_idx ^ 1;
    ext.frame_transform = wl_output::Transform::Normal;
    ext.frame_damage.clear();
    ext.frame_presentation_ns = None;
}

pub(super) fn start_wlr_stream_frame(
    state: &mut WaylandState,
    stream_id: u64,
    qh: &QueueHandle<WaylandState>,
) {
    let Some(wlr_mgr) = state.screencopy.wlr_mgr.clone() else {
        return;
    };
    let Some(stream) = state.screencopy.streams.get_mut(&stream_id) else {
        return;
    };
    if stream.stopped || stream.waiting_for_rate_limit {
        return;
    }
    let oc = i32::from(stream.config.overlay_cursor);
    let StreamBackend::Wlr(wlr) = &mut stream.backend else {
        return;
    };
    if wlr.frame.is_some() {
        return;
    }
    if let Some(ring) = &wlr.shm_ring
        && ring.acquire_idle_slot(wlr.next_slot_hint).is_none()
    {
        return;
    }
    let frame = match wlr.region {
        Some((x, y, w, h)) => wlr_mgr.capture_output_region(
            oc,
            &wlr.output,
            x,
            y,
            w,
            h,
            qh,
            WlrFrameData::Stream(stream_id),
        ),
        None => wlr_mgr.capture_output(oc, &wlr.output, qh, WlrFrameData::Stream(stream_id)),
    };
    wlr.frame = Some(frame);
    wlr.chosen_format = None;
    wlr.y_invert = false;
    wlr.copied = false;
    wlr.frame_damage.clear();
}

fn fail_stream(state: &mut WaylandState, stream_id: u64, error: WaywiError) {
    if let Some(mut stream) = state.screencopy.streams.remove(&stream_id) {
        stream.stopped = true;
        state
            .events
            .push_back(WaylandEvent::CaptureStreamError { stream_id, error });
    }
}

pub(super) fn handle_ext_stream_session_event(
    state: &mut WaylandState,
    stream_id: u64,
    event: ext_image_copy_capture_session_v1::Event,
    qh: &QueueHandle<WaylandState>,
) {
    match event {
        ext_image_copy_capture_session_v1::Event::BufferSize { width, height } => {
            if let Some(stream) = state.screencopy.streams.get_mut(&stream_id)
                && let StreamBackend::Ext(ext) = &mut stream.backend
            {
                if !ext.receiving_constraints {
                    ext.pending_batch.reset();
                    ext.receiving_constraints = true;
                }
                ext.pending_batch.width = width;
                ext.pending_batch.height = height;
            }
        }
        ext_image_copy_capture_session_v1::Event::ShmFormat { format } => {
            if let WEnum::Value(fmt) = format
                && let Some(stream) = state.screencopy.streams.get_mut(&stream_id)
                && let StreamBackend::Ext(ext) = &mut stream.backend
            {
                if !ext.receiving_constraints {
                    ext.pending_batch.reset();
                    ext.receiving_constraints = true;
                }
                ext.pending_batch.offer_shm_format(fmt);
            }
        }
        ext_image_copy_capture_session_v1::Event::DmabufDevice { device } => {
            if let Some(stream) = state.screencopy.streams.get_mut(&stream_id)
                && let StreamBackend::Ext(ext) = &mut stream.backend
            {
                if !ext.receiving_constraints {
                    ext.pending_batch.reset();
                    ext.receiving_constraints = true;
                }
                ext.pending_batch.dmabuf_device = Some(device);
            }
        }
        ext_image_copy_capture_session_v1::Event::DmabufFormat { format, modifiers } => {
            if let Some(stream) = state.screencopy.streams.get_mut(&stream_id)
                && let StreamBackend::Ext(ext) = &mut stream.backend
            {
                if !ext.receiving_constraints {
                    ext.pending_batch.reset();
                    ext.receiving_constraints = true;
                }
                let parsed = parse_dmabuf_modifiers(&modifiers);
                ext.pending_batch.dmabuf_formats.push((format, parsed));
            }
        }
        ext_image_copy_capture_session_v1::Event::Done => {
            let should_submit = state.screencopy.streams.get_mut(&stream_id).map(|stream| {
                if let StreamBackend::Ext(ext) = &mut stream.backend {
                    ext.receiving_constraints = false;
                    ext.active_constraints = std::mem::take(&mut ext.pending_batch);
                    ext.constraints_dirty = true;
                    ext.frame.is_none()
                } else {
                    false
                }
            });
            if should_submit == Some(true) {
                ensure_ext_stream_buffers_and_capture(state, stream_id, qh);
            }
        }
        ext_image_copy_capture_session_v1::Event::Stopped => {
            if state.screencopy.streams.remove(&stream_id).is_some() {
                state
                    .events
                    .push_back(WaylandEvent::CaptureStreamStopped { stream_id });
            }
        }
        _ => {}
    }
}

pub(super) fn handle_ext_stream_frame_event(
    state: &mut WaylandState,
    stream_id: u64,
    event: ext_image_copy_capture_frame_v1::Event,
    qh: &QueueHandle<WaylandState>,
) {
    match event {
        ext_image_copy_capture_frame_v1::Event::Transform { transform } => {
            if let WEnum::Value(t) = transform
                && let Some(stream) = state.screencopy.streams.get_mut(&stream_id)
                && let StreamBackend::Ext(ext) = &mut stream.backend
            {
                ext.frame_transform = t;
            }
        }
        ext_image_copy_capture_frame_v1::Event::Damage {
            x,
            y,
            width,
            height,
        } => {
            if width > 0
                && height > 0
                && let Some(stream) = state.screencopy.streams.get_mut(&stream_id)
                && let StreamBackend::Ext(ext) = &mut stream.backend
            {
                ext.frame_damage.push(BufferRect {
                    x,
                    y,
                    width,
                    height,
                });
            }
        }
        ext_image_copy_capture_frame_v1::Event::PresentationTime {
            tv_sec_hi,
            tv_sec_lo,
            tv_nsec,
        } => {
            let secs = (u64::from(tv_sec_hi) << 32) | u64::from(tv_sec_lo);
            let ns = secs
                .saturating_mul(1_000_000_000)
                .saturating_add(u64::from(tv_nsec));
            if let Some(stream) = state.screencopy.streams.get_mut(&stream_id)
                && let StreamBackend::Ext(ext) = &mut stream.backend
            {
                ext.frame_presentation_ns = Some(ns);
            }
        }
        ext_image_copy_capture_frame_v1::Event::Ready => {
            let ev = {
                let Some(stream) = state.screencopy.streams.get_mut(&stream_id) else {
                    return;
                };
                let crop = stream.crop;
                let out_logical = stream.output_logical_size;
                let max_size = stream.config.max_size;
                let has_rate_limit = stream.config.min_frame_interval.is_some();
                let StreamBackend::Ext(ext) = &mut stream.backend else {
                    return;
                };
                if let Some(f) = ext.frame.take() {
                    f.destroy();
                }
                let Some(slot_idx) = ext.in_flight_slot.take() else {
                    return;
                };
                let damage = std::mem::take(&mut ext.frame_damage);
                let transform_wl = ext.frame_transform;
                let transform = map_transform(transform_wl);
                let presentation_time_ns = ext.frame_presentation_ns.take();
                if has_rate_limit {
                    stream.waiting_for_rate_limit = true;
                }

                if ext.in_flight_is_dmabuf {
                    if let Some(DmabufRingState::Active { slots, .. }) = ext.dmabuf.as_mut() {
                        slots[slot_idx].damage.clear_after_capture();
                        slots[slot_idx ^ 1].damage.accumulate(&damage);
                    }
                    let bw = ext.active_constraints.width;
                    let bh = ext.active_constraints.height;
                    let resolved = compute_crop_pixels_and_uv(crop, out_logical, bw, bh, transform);
                    let (dst_w, dst_h) =
                        compute_scaled_dimensions(resolved.width, resolved.height, max_size);
                    Some(WaylandEvent::CaptureStreamDmabufReady {
                        stream_id,
                        slot_id: slot_idx as u32,
                        width: dst_w,
                        height: dst_h,
                        transform,
                        crop_uv: resolved.uv,
                        damage,
                        presentation_time_ns,
                    })
                } else if let Some(ring) = ext.shm_ring.as_mut() {
                    ring.slot_damage[slot_idx].clear_after_capture();
                    ring.slot_damage[slot_idx ^ 1].accumulate(&damage);
                    let resolved = compute_crop_pixels_and_uv(
                        crop,
                        out_logical,
                        ring.width,
                        ring.height,
                        transform,
                    );
                    let frame = RawShmStreamFrame {
                        mmap: Arc::clone(&ring.mmap),
                        slot_offset: ring.slot_offsets[slot_idx],
                        slot_bytes: ring.slot_bytes,
                        format: ring.format,
                        width: ring.width,
                        height: ring.height,
                        stride: ring.stride,
                        transform: transform_wl,
                        crop: resolved.px,
                        max_size,
                        damage,
                        presentation_time_ns,
                    };
                    Some(WaylandEvent::CaptureStreamShmReady {
                        stream_id,
                        slot_id: slot_idx as u32,
                        frame,
                    })
                } else {
                    None
                }
            };
            if let Some(ev) = ev {
                state.events.push_back(ev);
            }
            // If no rate limit is set, immediately arm the alternate ring slot so the compositor
            // notifies us on the next source damage without any timer polling.
            ensure_ext_stream_buffers_and_capture(state, stream_id, qh);
        }
        ext_image_copy_capture_frame_v1::Event::Failed { reason } => match reason {
            WEnum::Value(FailureReason::Stopped) => {
                if state.screencopy.streams.remove(&stream_id).is_some() {
                    state
                        .events
                        .push_back(WaylandEvent::CaptureStreamStopped { stream_id });
                }
            }
            WEnum::Value(FailureReason::BufferConstraints) => {
                let retry_now = state.screencopy.streams.get_mut(&stream_id).map(|stream| {
                    let StreamBackend::Ext(ext) = &mut stream.backend else {
                        return false;
                    };
                    if let Some(f) = ext.frame.take() {
                        f.destroy();
                    }
                    ext.in_flight_slot = None;
                    ext.dmabuf = None;
                    ext.shm_ring = None;
                    ext.constraints_dirty
                });
                if retry_now == Some(true) {
                    ensure_ext_stream_buffers_and_capture(state, stream_id, qh);
                }
            }
            other => {
                fail_stream(
                    state,
                    stream_id,
                    WaywiError::surface(format!(
                        "ext_image_copy_capture_v1 stream frame failed: {other:?}"
                    )),
                );
            }
        },
        _ => {}
    }
}

pub(super) fn handle_wlr_stream_frame_event(
    state: &mut WaylandState,
    stream_id: u64,
    proxy: &ZwlrScreencopyFrameV1,
    event: zwlr_screencopy_frame_v1::Event,
    qh: &QueueHandle<WaylandState>,
) {
    match event {
        zwlr_screencopy_frame_v1::Event::Buffer {
            format,
            width,
            height,
            stride,
        } => {
            if let WEnum::Value(fmt) = format
                && let Some(prio) = format_priority(fmt)
                && let Some(stream) = state.screencopy.streams.get_mut(&stream_id)
                && let StreamBackend::Wlr(wlr) = &mut stream.backend
            {
                let better = wlr
                    .chosen_format
                    .and_then(|(cur, _, _, _)| format_priority(cur))
                    .is_none_or(|cur_p| prio > cur_p);
                if better {
                    wlr.chosen_format = Some((fmt, width, height, stride));
                }
            }
            if proxy.version() < 3 {
                trigger_wlr_stream_copy(state, stream_id, proxy.version(), qh);
            }
        }
        zwlr_screencopy_frame_v1::Event::BufferDone => {
            trigger_wlr_stream_copy(state, stream_id, proxy.version(), qh);
        }
        zwlr_screencopy_frame_v1::Event::Flags { flags } => {
            if let WEnum::Value(f) = flags
                && let Some(stream) = state.screencopy.streams.get_mut(&stream_id)
                && let StreamBackend::Wlr(wlr) = &mut stream.backend
            {
                wlr.y_invert = f.contains(WlrFlags::YInvert);
            }
        }
        zwlr_screencopy_frame_v1::Event::Damage {
            x,
            y,
            width,
            height,
        } => {
            if width > 0
                && height > 0
                && let Some(stream) = state.screencopy.streams.get_mut(&stream_id)
                && let StreamBackend::Wlr(wlr) = &mut stream.backend
            {
                wlr.frame_damage.push(BufferRect {
                    x: x as i32,
                    y: y as i32,
                    width: width as i32,
                    height: height as i32,
                });
            }
        }
        zwlr_screencopy_frame_v1::Event::Ready {
            tv_sec_hi,
            tv_sec_lo,
            tv_nsec,
        } => {
            let secs = (u64::from(tv_sec_hi) << 32) | u64::from(tv_sec_lo);
            let presentation_time_ns = Some(
                secs.saturating_mul(1_000_000_000)
                    .saturating_add(u64::from(tv_nsec)),
            );
            let ev = {
                let Some(stream) = state.screencopy.streams.get_mut(&stream_id) else {
                    return;
                };
                let max_size = stream.config.max_size;
                let has_rate_limit = stream.config.min_frame_interval.is_some();
                let StreamBackend::Wlr(wlr) = &mut stream.backend else {
                    return;
                };
                if let Some(f) = wlr.frame.take() {
                    f.destroy();
                }
                let Some(slot_idx) = wlr.in_flight_slot.take() else {
                    return;
                };
                wlr.had_first_frame = true;
                if has_rate_limit {
                    stream.waiting_for_rate_limit = true;
                }
                let transform_wl = if wlr.y_invert {
                    wl_output::Transform::Flipped180
                } else {
                    wl_output::Transform::Normal
                };
                let damage = std::mem::take(&mut wlr.frame_damage);
                wlr.shm_ring.as_ref().map(|ring| {
                    let frame = RawShmStreamFrame {
                        mmap: Arc::clone(&ring.mmap),
                        slot_offset: ring.slot_offsets[slot_idx],
                        slot_bytes: ring.slot_bytes,
                        format: ring.format,
                        width: ring.width,
                        height: ring.height,
                        stride: ring.stride,
                        transform: transform_wl,
                        crop: None,
                        max_size,
                        damage,
                        presentation_time_ns,
                    };
                    WaylandEvent::CaptureStreamShmReady {
                        stream_id,
                        slot_id: slot_idx as u32,
                        frame,
                    }
                })
            };
            if let Some(ev) = ev {
                state.events.push_back(ev);
            }
            start_wlr_stream_frame(state, stream_id, qh);
        }
        zwlr_screencopy_frame_v1::Event::Failed => {
            fail_stream(
                state,
                stream_id,
                WaywiError::surface("zwlr_screencopy_frame_v1 stream capture failed"),
            );
        }
        _ => {}
    }
}

fn trigger_wlr_stream_copy(
    state: &mut WaylandState,
    stream_id: u64,
    frame_version: u32,
    qh: &QueueHandle<WaylandState>,
) {
    let Ok(wl_shm) = smithay_client_toolkit::globals::ProvidesBoundGlobal::bound_global(&state.shm)
    else {
        fail_stream(
            state,
            stream_id,
            WaywiError::wayland_connection("wl_shm not bound"),
        );
        return;
    };

    let Some(stream) = state.screencopy.streams.get_mut(&stream_id) else {
        return;
    };
    let StreamBackend::Wlr(wlr) = &mut stream.backend else {
        return;
    };
    if wlr.copied {
        return;
    }
    let Some((fmt, w, h, stride)) = wlr.chosen_format else {
        fail_stream(
            state,
            stream_id,
            WaywiError::surface("zwlr_screencopy offered no supported SHM format"),
        );
        return;
    };

    let need_recreate = wlr
        .shm_ring
        .as_ref()
        .is_none_or(|ring| !ring.matches(fmt, w, h, stride));
    if need_recreate {
        match ReusableShmRing::new(&wl_shm, qh, fmt, w, h, stride) {
            Ok(ring) => wlr.shm_ring = Some(ring),
            Err(err) => {
                fail_stream(state, stream_id, err);
                return;
            }
        }
    }

    let Some(ring) = wlr.shm_ring.as_mut() else {
        return;
    };
    let Some(slot_idx) = ring.acquire_idle_slot(wlr.next_slot_hint) else {
        return;
    };
    let Some(frame) = wlr.frame.as_ref() else {
        return;
    };
    ring.slot_busy[slot_idx] = true;
    if wlr.had_first_frame && frame_version >= 2 {
        frame.copy_with_damage(&ring.buffers[slot_idx]);
    } else {
        frame.copy(&ring.buffers[slot_idx]);
    }
    wlr.in_flight_slot = Some(slot_idx);
    wlr.next_slot_hint = slot_idx ^ 1;
    wlr.copied = true;
}

/// Called by `waywi-runtime` once `GpuRenderer::register_dmabuf_slots` succeeds.
pub(crate) fn confirm_stream_dmabuf(
    state: &mut WaylandState,
    stream_id: u64,
    generation: u64,
    qh: &QueueHandle<WaylandState>,
) {
    let activated = state
        .screencopy
        .streams
        .get_mut(&stream_id)
        .is_some_and(|stream| {
            let StreamBackend::Ext(ext) = &mut stream.backend else {
                return false;
            };
            let matches_gen = matches!(
                ext.dmabuf,
                Some(DmabufRingState::AwaitingGpuConfirm { generation: g, .. }) if g == generation
            );
            if !matches_gen {
                return false;
            }
            if let Some(DmabufRingState::AwaitingGpuConfirm { _device, slots, .. }) =
                ext.dmabuf.take()
            {
                ext.dmabuf = Some(DmabufRingState::Active { _device, slots });
                ext.constraints_dirty = false;
                true
            } else {
                false
            }
        });
    if activated {
        submit_ext_stream_frame_dmabuf(state, stream_id, qh);
    }
}

/// Called by `waywi-runtime` when Vulkan DMA-BUF import fails (e.g. unsupported modifier or
/// multi-GPU mismatch), retrying once with `DRM_FORMAT_MOD_LINEAR` before falling back cleanly
/// to persistent reusable SHM.
pub(crate) fn reject_stream_dmabuf(
    state: &mut WaylandState,
    stream_id: u64,
    generation: u64,
    qh: &QueueHandle<WaylandState>,
) {
    let (retry_linear, dmabuf_only) = {
        let Some(stream) = state.screencopy.streams.get_mut(&stream_id) else {
            return;
        };
        let dmabuf_only = stream.config.transport == CaptureTransportPreference::DmabufOnly;
        let StreamBackend::Ext(ext) = &mut stream.backend else {
            return;
        };
        let tried_linear = match &ext.dmabuf {
            Some(
                DmabufRingState::Allocating {
                    generation: g,
                    tried_linear,
                    ..
                }
                | DmabufRingState::AwaitingGpuConfirm {
                    generation: g,
                    tried_linear,
                    ..
                },
            ) if *g == generation => *tried_linear,
            _ => return,
        };
        ext.dmabuf = None;
        (!tried_linear, dmabuf_only)
    };

    if retry_linear && begin_ext_dmabuf_allocation(state, stream_id, true, qh) {
        return;
    }

    if dmabuf_only {
        fail_stream(
            state,
            stream_id,
            WaywiError::surface("Vulkan DMA-BUF import rejected by GPU driver"),
        );
        return;
    }

    if let Some(stream) = state.screencopy.streams.get_mut(&stream_id)
        && let StreamBackend::Ext(ext) = &mut stream.backend
    {
        ext.dmabuf_disabled = true;
    }
    ensure_ext_stream_buffers_and_capture(state, stream_id, qh);
}

/// Releases a ring slot once GPU blit or SHM decode completes, scheduling the next capture if
/// the stream was waiting on a busy slot.
pub(crate) fn release_stream_slot(
    state: &mut WaylandState,
    stream_id: u64,
    slot_id: u32,
    qh: &QueueHandle<WaylandState>,
) {
    let idx = (slot_id as usize) & 1;
    let backend_kind = {
        let Some(stream) = state.screencopy.streams.get_mut(&stream_id) else {
            return;
        };
        match &mut stream.backend {
            StreamBackend::Ext(ext) => {
                if let Some(DmabufRingState::Active { slots, .. }) = ext.dmabuf.as_mut() {
                    slots[idx].busy = false;
                }
                if let Some(ring) = ext.shm_ring.as_mut() {
                    ring.slot_busy[idx] = false;
                }
                Some(true)
            }
            StreamBackend::Wlr(wlr) => {
                if let Some(ring) = wlr.shm_ring.as_mut() {
                    ring.slot_busy[idx] = false;
                }
                Some(false)
            }
        }
    };
    match backend_kind {
        Some(true) => ensure_ext_stream_buffers_and_capture(state, stream_id, qh),
        Some(false) => start_wlr_stream_frame(state, stream_id, qh),
        None => {}
    }
}

/// Clears `waiting_for_rate_limit` when a caller-configured `min_frame_interval` deadline fires
/// and submits the next capture frame.
pub(crate) fn resume_rate_limited_stream(
    state: &mut WaylandState,
    stream_id: u64,
    qh: &QueueHandle<WaylandState>,
) {
    let is_ext = {
        let Some(stream) = state.screencopy.streams.get_mut(&stream_id) else {
            return;
        };
        if !stream.waiting_for_rate_limit {
            return;
        }
        stream.waiting_for_rate_limit = false;
        matches!(stream.backend, StreamBackend::Ext(_))
    };
    if is_ext {
        ensure_ext_stream_buffers_and_capture(state, stream_id, qh);
    } else {
        start_wlr_stream_frame(state, stream_id, qh);
    }
}

impl Dispatch<ZwpLinuxDmabufV1, ()> for WaylandState {
    fn event(
        _state: &mut Self,
        _proxy: &ZwpLinuxDmabufV1,
        _event: zwp_linux_dmabuf_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwpLinuxBufferParamsV1, DmabufParamsData> for WaylandState {
    event_created_child!(WaylandState, ZwpLinuxBufferParamsV1, [
        zwp_linux_buffer_params_v1::EVT_CREATED_OPCODE => (wl_buffer::WlBuffer, ScreencopyBufferData),
    ]);

    fn event(
        state: &mut Self,
        _proxy: &ZwpLinuxBufferParamsV1,
        event: zwp_linux_buffer_params_v1::Event,
        data: &DmabufParamsData,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            zwp_linux_buffer_params_v1::Event::Created { buffer } => {
                let mut ready_payload = None;
                let mut buffer_opt = Some(buffer);
                if let Some(stream) = state.screencopy.streams.get_mut(&data.stream_id)
                    && let StreamBackend::Ext(ext) = &mut stream.backend
                    && matches!(
                        ext.dmabuf,
                        Some(DmabufRingState::Allocating { generation, .. })
                            if generation == data.generation
                    )
                    && let Some(DmabufRingState::Allocating { pending, .. }) = ext.dmabuf.as_mut()
                {
                    let idx = (data.slot_id as usize) & 1;
                    if let Some(slot) = pending[idx].as_mut() {
                        slot.buffer = buffer_opt.take();
                    }
                    let all_created = pending
                        .iter()
                        .all(|p| p.as_ref().is_some_and(|s| s.buffer.is_some()));
                    if all_created
                        && let Some(DmabufRingState::Allocating {
                            generation,
                            _device,
                            mut pending,
                            tried_linear,
                        }) = ext.dmabuf.take()
                        && let (Some(mut p0), Some(mut p1)) = (pending[0].take(), pending[1].take())
                        && let (Some(b0), Some(bo0), Some(s0), Some(b1), Some(bo1), Some(s1)) = (
                            p0.buffer.take(),
                            p0.bo.take(),
                            p0.spec.take(),
                            p1.buffer.take(),
                            p1.bo.take(),
                            p1.spec.take(),
                        )
                    {
                        ext.dmabuf = Some(DmabufRingState::AwaitingGpuConfirm {
                            generation,
                            _device,
                            slots: [
                                DmabufSlot {
                                    buffer: b0,
                                    _bo: bo0,
                                    busy: false,
                                    damage: SlotDamageTracker::default(),
                                },
                                DmabufSlot {
                                    buffer: b1,
                                    _bo: bo1,
                                    busy: false,
                                    damage: SlotDamageTracker::default(),
                                },
                            ],
                            tried_linear,
                        });
                        ready_payload = Some((generation, vec![(0u32, s0), (1u32, s1)]));
                    }
                }
                if let Some(unused_buf) = buffer_opt {
                    unused_buf.destroy();
                }
                if let Some((generation, slots)) = ready_payload {
                    state
                        .events
                        .push_back(WaylandEvent::CaptureStreamDmabufSlots {
                            stream_id: data.stream_id,
                            generation,
                            slots,
                        });
                }
            }
            zwp_linux_buffer_params_v1::Event::Failed => {
                reject_stream_dmabuf(state, data.stream_id, data.generation, qh);
            }
            _ => {}
        }
    }
}

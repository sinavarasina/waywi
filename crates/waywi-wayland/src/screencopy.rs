//! Wayland screen/output and per-window pixel capture backend supporting:
//! 1. `ext_image_copy_capture_v1` + `ext_output_image_capture_source_manager_v1` (one-shot and persistent damage-tracked streams)
//! 2. `ext_image_copy_capture_v1` + `ext_foreign_toplevel_image_capture_source_manager_v1` (per-window toplevel capture)
//! 3. Zero-copy GPU DMA-BUF capture via `zwp_linux_dmabuf_v1` + runtime `libgbm.so.1`
//! 4. `zwlr_screencopy_manager_v1` (fallback & native sub-region capture with v2 `copy_with_damage`)

mod decode;
mod ext;
pub(crate) mod gbm;
pub(crate) mod stream;
mod wlr;

use std::collections::{HashMap, VecDeque};

use memmap2::Mmap;
use wayland_client::QueueHandle;
use wayland_client::globals::GlobalList;
use wayland_client::protocol::{wl_buffer, wl_output, wl_shm, wl_shm_pool};
#[cfg(feature = "foreign-toplevel")]
use wayland_protocols::ext::foreign_toplevel_list::v1::client::ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1;
#[cfg(feature = "foreign-toplevel")]
use wayland_protocols::ext::image_capture_source::v1::client::ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1;
use wayland_protocols::ext::image_capture_source::v1::client::{
    ext_image_capture_source_v1::ExtImageCaptureSourceV1,
    ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1,
};
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_frame_v1::ExtImageCopyCaptureFrameV1,
    ext_image_copy_capture_manager_v1::{ExtImageCopyCaptureManagerV1, Options},
    ext_image_copy_capture_session_v1::ExtImageCopyCaptureSessionV1,
};
use wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1;
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1::ZwlrScreencopyFrameV1,
    zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
};

use waywi_core::capabilities::Capability;
use waywi_core::display::OutputId;
use waywi_core::error::{Error as WaywiError, Result};
use waywi_core::geometry::{Bounds, LogicalSize};

use self::decode::{decode_raw_shm_to_rgba, sanitize_capture_region};
use self::stream::{CaptureStreamSession, ExtConstraintBatch, start_wlr_stream_frame};
use crate::connection::WaylandState;
use crate::ext::{CaptureStreamConfig, ScreencopyFrame, ScreencopyOptions};
use crate::surface_state::WaylandEvent;

pub use self::stream::RawShmStreamFrame;

pub(super) const MAX_CAPTURE_BYTES: usize = 128 * 1024 * 1024;

/// User data tagging a temporary or ring `wl_buffer` created for screencopy.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ScreencopyBufferData;

/// User data tagging `ext_image_copy_capture_session_v1` as either one-shot or persistent stream.
#[derive(Debug, Clone, Copy)]
pub(crate) enum ExtSessionData {
    OneShot(u64),
    Stream(u64),
}

/// User data tagging `ext_image_copy_capture_frame_v1` as either one-shot or persistent stream.
#[derive(Debug, Clone, Copy)]
pub(crate) enum ExtFrameData {
    OneShot(u64),
    Stream(u64),
}

/// User data tagging `zwlr_screencopy_frame_v1` as either one-shot or persistent stream.
#[derive(Debug, Clone, Copy)]
pub(crate) enum WlrFrameData {
    OneShot(u64),
    Stream(u64),
}

/// User data tagging an async `zwp_linux_buffer_params_v1` import for a stream ring slot.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DmabufParamsData {
    pub(crate) stream_id: u64,
    pub(crate) slot_id: u32,
    pub(crate) generation: u64,
}

/// Detached read-only SHM mapping and metadata handed off to a background worker so 4K pixel
/// swizzling, flipping, rotation, cropping, and downscaling never stall the Wayland UI thread.
#[derive(Debug)]
pub struct RawScreencopyBuffer {
    pub(super) mmap: Mmap,
    pub(super) format: wl_shm::Format,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) stride: u32,
    pub(super) transform: wl_output::Transform,
    pub(super) crop: Option<(u32, u32, u32, u32)>,
    pub(super) max_size: Option<(u32, u32)>,
}

impl RawScreencopyBuffer {
    /// Decodes the captured SHM pixels into an upright RGBA8 [`ScreencopyFrame`].
    #[must_use]
    pub fn decode_to_rgba(self) -> ScreencopyFrame {
        decode_raw_shm_to_rgba(
            &self.mmap[..],
            self.format,
            self.width,
            self.height,
            self.stride,
            self.transform,
            self.crop,
            self.max_size,
        )
    }
}

// DROP ORDER MATTERS: `buffer` and `pool` drop before `mmap`.
pub(super) struct TempShmBuffer {
    pub(super) buffer: wl_buffer::WlBuffer,
    pub(super) pool: wl_shm_pool::WlShmPool,
    pub(super) mmap: Option<Mmap>,
    pub(super) format: wl_shm::Format,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) stride: u32,
}

impl TempShmBuffer {
    /// Destroys the Wayland `wl_buffer` and `wl_shm_pool` proxies on the UI thread immediately
    /// while detaching the read-only `Mmap` for off-thread pixel decoding.
    pub(super) fn into_raw(
        mut self,
        transform: wl_output::Transform,
        crop: Option<(u32, u32, u32, u32)>,
        max_size: Option<(u32, u32)>,
    ) -> Option<RawScreencopyBuffer> {
        let mmap = self.mmap.take()?;
        let raw = RawScreencopyBuffer {
            mmap,
            format: self.format,
            width: self.width,
            height: self.height,
            stride: self.stride,
            transform,
            crop,
            max_size,
        };
        drop(self);
        Some(raw)
    }
}

impl Drop for TempShmBuffer {
    fn drop(&mut self) {
        self.buffer.destroy();
        self.pool.destroy();
    }
}

pub(super) struct WlrPending {
    pub(super) output_id: OutputId,
    pub(super) frame: ZwlrScreencopyFrameV1,
    pub(super) chosen_format: Option<(wl_shm::Format, u32, u32, u32)>,
    pub(super) shm: Option<TempShmBuffer>,
    pub(super) y_invert: bool,
    pub(super) copied: bool,
    pub(super) max_size: Option<(u32, u32)>,
}

impl Drop for WlrPending {
    fn drop(&mut self) {
        self.frame.destroy();
    }
}

pub(super) struct ExtPending {
    pub(super) output_id: Option<OutputId>,
    pub(super) source: ExtImageCaptureSourceV1,
    pub(super) session: ExtImageCopyCaptureSessionV1,
    pub(super) frame: Option<ExtImageCopyCaptureFrameV1>,
    pub(super) receiving_constraints: bool,
    pub(super) pending_batch: ExtConstraintBatch,
    pub(super) active_constraints: ExtConstraintBatch,
    pub(super) shm: Option<TempShmBuffer>,
    pub(super) transform: wl_output::Transform,
    pub(super) crop: Option<Bounds>,
    pub(super) output_logical_size: LogicalSize,
    pub(super) max_size: Option<(u32, u32)>,
    pub(super) constraints_dirty: bool,
    pub(super) retried_constraints: bool,
}

impl Drop for ExtPending {
    fn drop(&mut self) {
        if let Some(f) = self.frame.take() {
            f.destroy();
        }
        self.session.destroy();
        self.source.destroy();
    }
}

/// Manages asynchronous non-blocking screencopy requests and persistent capture streams across
/// `ext`, `wlr`, and `zwp_linux_dmabuf_v1` backends.
pub(crate) struct WaylandScreencopyState {
    // DROP ORDER MATTERS:
    // Active streams and pending capture sessions/frames MUST drop before manager globals.
    pub(super) streams: HashMap<u64, CaptureStreamSession>,
    pub(super) wlr_pending: HashMap<u64, WlrPending>,
    pub(super) ext_pending: HashMap<u64, ExtPending>,
    pub(super) ext_mgr: Option<ExtImageCopyCaptureManagerV1>,
    pub(super) ext_output_src_mgr: Option<ExtOutputImageCaptureSourceManagerV1>,
    #[cfg(feature = "foreign-toplevel")]
    pub(super) ext_toplevel_src_mgr: Option<ExtForeignToplevelImageCaptureSourceManagerV1>,
    pub(super) wlr_mgr: Option<ZwlrScreencopyManagerV1>,
    pub(super) dmabuf: Option<ZwpLinuxDmabufV1>,
}

impl Drop for WaylandScreencopyState {
    fn drop(&mut self) {
        self.streams.clear();
        self.wlr_pending.clear();
        self.ext_pending.clear();
        if let Some(m) = self.dmabuf.take() {
            m.destroy();
        }
        if let Some(m) = self.ext_mgr.take() {
            m.destroy();
        }
        if let Some(m) = self.ext_output_src_mgr.take() {
            m.destroy();
        }
        #[cfg(feature = "foreign-toplevel")]
        if let Some(m) = self.ext_toplevel_src_mgr.take() {
            m.destroy();
        }
        if let Some(m) = self.wlr_mgr.take() {
            m.destroy();
        }
    }
}

impl WaylandScreencopyState {
    pub(crate) fn bind(globals: &GlobalList, qh: &QueueHandle<WaylandState>) -> Self {
        let ext_mgr = globals
            .bind::<ExtImageCopyCaptureManagerV1, _, _>(qh, 1..=1, ())
            .ok();
        let ext_output_src_mgr = globals
            .bind::<ExtOutputImageCaptureSourceManagerV1, _, _>(qh, 1..=1, ())
            .ok();
        #[cfg(feature = "foreign-toplevel")]
        let ext_toplevel_src_mgr = globals
            .bind::<ExtForeignToplevelImageCaptureSourceManagerV1, _, _>(qh, 1..=1, ())
            .ok();
        let wlr_mgr = globals
            .bind::<ZwlrScreencopyManagerV1, _, _>(qh, 1..=3, ())
            .ok();
        let dmabuf = globals.bind::<ZwpLinuxDmabufV1, _, _>(qh, 1..=5, ()).ok();
        Self {
            streams: HashMap::new(),
            wlr_pending: HashMap::new(),
            ext_pending: HashMap::new(),
            ext_mgr,
            ext_output_src_mgr,
            #[cfg(feature = "foreign-toplevel")]
            ext_toplevel_src_mgr,
            wlr_mgr,
            dmabuf,
        }
    }

    #[must_use]
    pub(crate) fn is_supported(&self) -> bool {
        (self.ext_mgr.is_some() && self.ext_output_src_mgr.is_some()) || self.wlr_mgr.is_some()
    }

    #[must_use]
    pub(crate) fn supports_dmabuf_capture(&self) -> bool {
        self.ext_mgr.is_some()
            && self.ext_output_src_mgr.is_some()
            && self.dmabuf.is_some()
            && gbm::is_gbm_available()
    }

    #[cfg(feature = "foreign-toplevel")]
    #[must_use]
    pub(crate) fn supports_toplevel_capture(&self) -> bool {
        self.ext_mgr.is_some() && self.ext_toplevel_src_mgr.is_some()
    }

    /// Fails any pending one-shot captures or stops persistent streams whose target `wl_output`
    /// disappeared on hot-unplug so callbacks and resources never leak.
    pub(crate) fn prune_outputs(
        &mut self,
        live_outputs: &HashMap<OutputId, wl_output::WlOutput>,
        events: &mut VecDeque<WaylandEvent>,
    ) {
        let stale_wlr: Vec<u64> = self
            .wlr_pending
            .iter()
            .filter(|(_, p)| !live_outputs.contains_key(&p.output_id))
            .map(|(&id, _)| id)
            .collect();
        for req_id in stale_wlr {
            if self.wlr_pending.remove(&req_id).is_some() {
                events.push_back(WaylandEvent::ScreencopyDone {
                    request_id: req_id,
                    result: Err(WaywiError::surface(
                        "screencopy target output was removed before completion",
                    )),
                });
            }
        }

        let stale_ext: Vec<u64> = self
            .ext_pending
            .iter()
            .filter(|(_, p)| {
                p.output_id
                    .is_some_and(|oid| !live_outputs.contains_key(&oid))
            })
            .map(|(&id, _)| id)
            .collect();
        for req_id in stale_ext {
            if self.ext_pending.remove(&req_id).is_some() {
                events.push_back(WaylandEvent::ScreencopyDone {
                    request_id: req_id,
                    result: Err(WaywiError::surface(
                        "screencopy target output was removed before completion",
                    )),
                });
            }
        }

        let stale_streams: Vec<u64> = self
            .streams
            .iter()
            .filter(|(_, s)| {
                s.output_id
                    .is_some_and(|oid| !live_outputs.contains_key(&oid))
            })
            .map(|(&id, _)| id)
            .collect();
        for stream_id in stale_streams {
            if self.streams.remove(&stream_id).is_some() {
                events.push_back(WaylandEvent::CaptureStreamStopped { stream_id });
            }
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "internal helper initializing one-shot ext_image_copy_capture_v1 state"
    )]
    fn begin_ext_session(
        &mut self,
        request_id: u64,
        output_id: Option<OutputId>,
        ext_mgr: &ExtImageCopyCaptureManagerV1,
        source: ExtImageCaptureSourceV1,
        crop: Option<(Bounds, LogicalSize)>,
        options: ScreencopyOptions,
        qh: &QueueHandle<WaylandState>,
    ) {
        let opts = if options.overlay_cursor {
            Options::PaintCursors
        } else {
            Options::empty()
        };
        let session =
            ext_mgr.create_session(&source, opts, qh, ExtSessionData::OneShot(request_id));
        let (crop_bounds, output_logical_size) = match crop {
            Some((b, sz)) => (Some(b), sz),
            None => (None, LogicalSize::ZERO),
        };
        self.ext_pending.insert(
            request_id,
            ExtPending {
                output_id,
                source,
                session,
                frame: None,
                receiving_constraints: false,
                pending_batch: ExtConstraintBatch::default(),
                active_constraints: ExtConstraintBatch::default(),
                shm: None,
                transform: wl_output::Transform::Normal,
                crop: crop_bounds,
                output_logical_size,
                max_size: options.max_size,
                constraints_dirty: false,
                retried_constraints: false,
            },
        );
    }

    /// Starts a non-blocking one-shot capture for `request_id` on `output` (optional logical `region`).
    #[expect(
        clippy::too_many_arguments,
        reason = "coordinates output handle, region bounds, logical dimensions, options, and queue"
    )]
    pub(crate) fn start_capture(
        &mut self,
        request_id: u64,
        output_id: OutputId,
        output: &wl_output::WlOutput,
        region: Option<Bounds>,
        output_logical_size: LogicalSize,
        options: ScreencopyOptions,
        qh: &QueueHandle<WaylandState>,
    ) -> Result<()> {
        if let Some(b) = region {
            // Validate finiteness upfront across both `ext` and `wlr` backends.
            let _ = sanitize_capture_region(b)?;
        }

        // Prefer `ext_image_copy_capture_v1` for full-output capture (or when `wlr` is absent).
        if let (Some(ext_mgr), Some(src_mgr)) = (self.ext_mgr.clone(), &self.ext_output_src_mgr)
            && (region.is_none() || self.wlr_mgr.is_none())
        {
            let source = src_mgr.create_source(output, qh, ());
            self.begin_ext_session(
                request_id,
                Some(output_id),
                &ext_mgr,
                source,
                region.map(|b| (b, output_logical_size)),
                options,
                qh,
            );
            return Ok(());
        }

        if let Some(ref wlr) = self.wlr_mgr {
            let oc = i32::from(options.overlay_cursor);
            let frame = match region {
                Some(b) => {
                    let (x, y, w, h) = sanitize_capture_region(b)?;
                    wlr.capture_output_region(
                        oc,
                        output,
                        x,
                        y,
                        w,
                        h,
                        qh,
                        WlrFrameData::OneShot(request_id),
                    )
                }
                None => wlr.capture_output(oc, output, qh, WlrFrameData::OneShot(request_id)),
            };
            self.wlr_pending.insert(
                request_id,
                WlrPending {
                    output_id,
                    frame,
                    chosen_format: None,
                    shm: None,
                    y_invert: false,
                    copied: false,
                    max_size: options.max_size,
                },
            );
            return Ok(());
        }

        Err(WaywiError::unsupported_capability(Capability::Screencopy))
    }

    /// Starts a non-blocking one-shot per-window capture for `request_id` targeting an
    /// `ext_foreign_toplevel_handle_v1`.
    #[cfg(feature = "foreign-toplevel")]
    pub(crate) fn start_toplevel_capture(
        &mut self,
        request_id: u64,
        toplevel: &ExtForeignToplevelHandleV1,
        options: ScreencopyOptions,
        qh: &QueueHandle<WaylandState>,
    ) -> Result<()> {
        let (Some(ext_mgr), Some(src_mgr)) = (self.ext_mgr.clone(), &self.ext_toplevel_src_mgr)
        else {
            return Err(WaywiError::unsupported_capability(
                Capability::ToplevelScreencopy,
            ));
        };
        let source = src_mgr.create_source(toplevel, qh, ());
        self.begin_ext_session(request_id, None, &ext_mgr, source, None, options, qh);
        Ok(())
    }

    /// Starts a persistent damage-tracked capture stream targeting an output or output sub-region.
    #[expect(
        clippy::too_many_arguments,
        reason = "initializes persistent output/region capture stream across ext or wlr backends"
    )]
    pub(crate) fn start_output_stream(
        state: &mut WaylandState,
        stream_id: u64,
        output_id: OutputId,
        output: &wl_output::WlOutput,
        region: Option<Bounds>,
        output_logical_size: LogicalSize,
        config: CaptureStreamConfig,
        dmabuf_allowed: bool,
        qh: &QueueHandle<WaylandState>,
    ) -> Result<()> {
        if let Some(b) = region {
            let _ = sanitize_capture_region(b)?;
        }

        if let (Some(ext_mgr), Some(src_mgr)) = (
            state.screencopy.ext_mgr.clone(),
            state.screencopy.ext_output_src_mgr.clone(),
        ) {
            let opts = if config.overlay_cursor {
                Options::PaintCursors
            } else {
                Options::empty()
            };
            let source = src_mgr.create_source(output, qh, ());
            let session =
                ext_mgr.create_session(&source, opts, qh, ExtSessionData::Stream(stream_id));
            let stream = CaptureStreamSession::new_ext(
                Some(output_id),
                source,
                session,
                config,
                dmabuf_allowed,
                region.map(|b| (b, output_logical_size)),
            );
            state.screencopy.streams.insert(stream_id, stream);
            return Ok(());
        }

        if state.screencopy.wlr_mgr.is_some() {
            let stream = CaptureStreamSession::new_wlr(output_id, output.clone(), region, config)?;
            state.screencopy.streams.insert(stream_id, stream);
            start_wlr_stream_frame(state, stream_id, qh);
            return Ok(());
        }

        Err(WaywiError::unsupported_capability(Capability::Screencopy))
    }

    /// Starts a persistent damage-tracked per-window capture stream targeting a foreign toplevel.
    #[cfg(feature = "foreign-toplevel")]
    pub(crate) fn start_toplevel_stream(
        &mut self,
        stream_id: u64,
        toplevel: &ExtForeignToplevelHandleV1,
        config: CaptureStreamConfig,
        dmabuf_allowed: bool,
        qh: &QueueHandle<WaylandState>,
    ) -> Result<()> {
        let (Some(ext_mgr), Some(src_mgr)) = (self.ext_mgr.clone(), &self.ext_toplevel_src_mgr)
        else {
            return Err(WaywiError::unsupported_capability(
                Capability::ToplevelScreencopy,
            ));
        };
        let opts = if config.overlay_cursor {
            Options::PaintCursors
        } else {
            Options::empty()
        };
        let source = src_mgr.create_source(toplevel, qh, ());
        let session = ext_mgr.create_session(&source, opts, qh, ExtSessionData::Stream(stream_id));
        let stream =
            CaptureStreamSession::new_ext(None, source, session, config, dmabuf_allowed, None);
        self.streams.insert(stream_id, stream);
        Ok(())
    }

    /// Stops and immediately frees a persistent capture stream and all its buffers.
    pub(crate) fn stop_stream(&mut self, stream_id: u64) -> bool {
        self.streams.remove(&stream_id).is_some()
    }
}

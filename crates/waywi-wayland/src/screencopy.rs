//! Wayland screen/output and per-window pixel capture backend supporting:
//! 1. `ext_image_copy_capture_v1` + `ext_output_image_capture_source_manager_v1` (preferred for outputs)
//! 2. `ext_image_copy_capture_v1` + `ext_foreign_toplevel_image_capture_source_manager_v1` (per-window toplevel capture)
//! 3. `zwlr_screencopy_manager_v1` (fallback & native sub-region capture)

mod decode;
mod ext;
mod wlr;

use std::collections::HashMap;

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
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1::ZwlrScreencopyFrameV1,
    zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
};

use waywi_core::capabilities::Capability;
use waywi_core::error::{Error as WaywiError, Result};
use waywi_core::geometry::{Bounds, LogicalSize};

use self::decode::decode_raw_shm_to_rgba;
use crate::connection::WaylandState;
use crate::ext::ScreencopyFrame;

pub(super) const MAX_CAPTURE_BYTES: usize = 128 * 1024 * 1024;

/// User data tagging a temporary `wl_buffer` created solely for one screencopy capture.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ScreencopyBufferData;

/// Detached read-only SHM mapping and metadata handed off to `AsyncTaskWorker` so 4K pixel
/// swizzling, flipping, rotation, and cropping never stall the Wayland UI thread.
#[derive(Debug)]
pub struct RawScreencopyBuffer {
    pub(super) mmap: Mmap,
    pub(super) format: wl_shm::Format,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) stride: u32,
    pub(super) transform: wl_output::Transform,
    pub(super) crop: Option<(u32, u32, u32, u32)>,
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
    pub(super) frame: ZwlrScreencopyFrameV1,
    pub(super) chosen_format: Option<(wl_shm::Format, u32, u32, u32)>,
    pub(super) shm: Option<TempShmBuffer>,
    pub(super) y_invert: bool,
    pub(super) copied: bool,
}

impl Drop for WlrPending {
    fn drop(&mut self) {
        self.frame.destroy();
    }
}

pub(super) struct ExtPending {
    pub(super) source: ExtImageCaptureSourceV1,
    pub(super) session: ExtImageCopyCaptureSessionV1,
    pub(super) frame: Option<ExtImageCopyCaptureFrameV1>,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) chosen_format: Option<wl_shm::Format>,
    pub(super) shm: Option<TempShmBuffer>,
    pub(super) transform: wl_output::Transform,
    pub(super) crop: Option<Bounds>,
    pub(super) output_logical_size: LogicalSize,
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

/// Manages asynchronous non-blocking screencopy requests across `ext` and `wlr` backends.
pub(crate) struct WaylandScreencopyState {
    // DROP ORDER MATTERS:
    // Pending capture sessions/frames MUST drop before manager globals.
    pub(super) wlr_pending: HashMap<u64, WlrPending>,
    pub(super) ext_pending: HashMap<u64, ExtPending>,
    pub(super) ext_mgr: Option<ExtImageCopyCaptureManagerV1>,
    pub(super) ext_output_src_mgr: Option<ExtOutputImageCaptureSourceManagerV1>,
    #[cfg(feature = "foreign-toplevel")]
    pub(super) ext_toplevel_src_mgr: Option<ExtForeignToplevelImageCaptureSourceManagerV1>,
    pub(super) wlr_mgr: Option<ZwlrScreencopyManagerV1>,
}

impl Drop for WaylandScreencopyState {
    fn drop(&mut self) {
        self.wlr_pending.clear();
        self.ext_pending.clear();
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
        Self {
            ext_mgr,
            ext_output_src_mgr,
            #[cfg(feature = "foreign-toplevel")]
            ext_toplevel_src_mgr,
            wlr_mgr,
            wlr_pending: HashMap::new(),
            ext_pending: HashMap::new(),
        }
    }

    #[must_use]
    pub(crate) fn is_supported(&self) -> bool {
        (self.ext_mgr.is_some() && self.ext_output_src_mgr.is_some()) || self.wlr_mgr.is_some()
    }

    #[cfg(feature = "foreign-toplevel")]
    #[must_use]
    pub(crate) fn supports_toplevel_capture(&self) -> bool {
        self.ext_mgr.is_some() && self.ext_toplevel_src_mgr.is_some()
    }

    fn begin_ext_session(
        &mut self,
        request_id: u64,
        ext_mgr: &ExtImageCopyCaptureManagerV1,
        source: ExtImageCaptureSourceV1,
        crop: Option<(Bounds, LogicalSize)>,
        overlay_cursor: bool,
        qh: &QueueHandle<WaylandState>,
    ) {
        let opts = if overlay_cursor {
            Options::PaintCursors
        } else {
            Options::empty()
        };
        let session = ext_mgr.create_session(&source, opts, qh, request_id);
        let (crop_bounds, output_logical_size) = match crop {
            Some((b, sz)) => (Some(b), sz),
            None => (None, LogicalSize::ZERO),
        };
        self.ext_pending.insert(
            request_id,
            ExtPending {
                source,
                session,
                frame: None,
                width: 0,
                height: 0,
                chosen_format: None,
                shm: None,
                transform: wl_output::Transform::Normal,
                crop: crop_bounds,
                output_logical_size,
                constraints_dirty: false,
                retried_constraints: false,
            },
        );
    }

    /// Starts a non-blocking capture for `request_id` on `output` (optional logical `region`).
    pub(crate) fn start_capture(
        &mut self,
        request_id: u64,
        output: &wl_output::WlOutput,
        region: Option<Bounds>,
        output_logical_size: LogicalSize,
        overlay_cursor: bool,
        qh: &QueueHandle<WaylandState>,
    ) -> Result<()> {
        // Prefer `ext_image_copy_capture_v1` for full-output capture (or when `wlr` is absent).
        if let (Some(ext_mgr), Some(src_mgr)) = (self.ext_mgr.clone(), &self.ext_output_src_mgr)
            && (region.is_none() || self.wlr_mgr.is_none())
        {
            let source = src_mgr.create_source(output, qh, ());
            self.begin_ext_session(
                request_id,
                &ext_mgr,
                source,
                region.map(|b| (b, output_logical_size)),
                overlay_cursor,
                qh,
            );
            return Ok(());
        }

        if let Some(ref wlr) = self.wlr_mgr {
            let oc = i32::from(overlay_cursor);
            let frame = match region {
                Some(b) => wlr.capture_output_region(
                    oc,
                    output,
                    b.x.0.floor() as i32,
                    b.y.0.floor() as i32,
                    b.width.0.ceil().max(1.0) as i32,
                    b.height.0.ceil().max(1.0) as i32,
                    qh,
                    request_id,
                ),
                None => wlr.capture_output(oc, output, qh, request_id),
            };
            self.wlr_pending.insert(
                request_id,
                WlrPending {
                    frame,
                    chosen_format: None,
                    shm: None,
                    y_invert: false,
                    copied: false,
                },
            );
            return Ok(());
        }

        Err(WaywiError::unsupported_capability(Capability::Screencopy))
    }

    /// Starts a non-blocking per-window capture for `request_id` targeting an
    /// `ext_foreign_toplevel_handle_v1` via `ext_foreign_toplevel_image_capture_source_manager_v1`.
    #[cfg(feature = "foreign-toplevel")]
    pub(crate) fn start_toplevel_capture(
        &mut self,
        request_id: u64,
        toplevel: &ExtForeignToplevelHandleV1,
        overlay_cursor: bool,
        qh: &QueueHandle<WaylandState>,
    ) -> Result<()> {
        let (Some(ext_mgr), Some(src_mgr)) = (self.ext_mgr.clone(), &self.ext_toplevel_src_mgr)
        else {
            return Err(WaywiError::unsupported_capability(
                Capability::ToplevelScreencopy,
            ));
        };
        let source = src_mgr.create_source(toplevel, qh, ());
        self.begin_ext_session(request_id, &ext_mgr, source, None, overlay_cursor, qh);
        Ok(())
    }
}

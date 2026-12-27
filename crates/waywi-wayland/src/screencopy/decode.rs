//! SHM buffer allocation, reusable 2-slot capture pools, and fast pixel-format/transform/damage
//! RGBA8 decoding for Wayland screencopy.

use std::ffi::CString;
use std::os::fd::{AsFd, OwnedFd};
use std::sync::Arc;

use memmap2::Mmap;
use rustix::fs::{MemfdFlags, ftruncate, memfd_create};
use wayland_client::QueueHandle;
use wayland_client::protocol::{wl_buffer, wl_output, wl_shm, wl_shm_pool};

use waywi_core::capture::CaptureAlpha;
use waywi_core::display::OutputTransform;
use waywi_core::error::{Error as WaywiError, Result};
use waywi_core::geometry::{Bounds, BufferRect};

use crate::connection::WaylandState;
use crate::ext::ScreencopyFrame;
use crate::output::map_transform;

use super::{MAX_CAPTURE_BYTES, ScreencopyBufferData, TempShmBuffer};

/// Maximum per-slot accumulated damage rectangles before collapsing to full-buffer damage.
pub(super) const MAX_SLOT_DAMAGE_RECTS: usize = 16;

pub(super) fn format_priority(fmt: wl_shm::Format) -> Option<u8> {
    match fmt {
        wl_shm::Format::Argb8888 => Some(4),
        wl_shm::Format::Xrgb8888 => Some(3),
        wl_shm::Format::Abgr8888 => Some(2),
        wl_shm::Format::Xbgr8888 => Some(1),
        _ => None,
    }
}

#[inline]
pub(super) fn format_alpha(fmt: wl_shm::Format) -> CaptureAlpha {
    match fmt {
        wl_shm::Format::Argb8888 | wl_shm::Format::Abgr8888 => CaptureAlpha::Premultiplied,
        _ => CaptureAlpha::Opaque,
    }
}

/// Validates and sanitizes a logical `Bounds` sub-region before sending to `zwlr_screencopy`.
pub(super) fn sanitize_capture_region(bounds: Bounds) -> Result<(i32, i32, i32, i32)> {
    let vals = [bounds.x.0, bounds.y.0, bounds.width.0, bounds.height.0];
    if !vals.iter().all(|v| v.is_finite()) {
        return Err(WaywiError::invalid_state(
            "screencopy region bounds must be finite".to_owned(),
        ));
    }
    let max_i32 = (i32::MAX / 2) as f32;
    let x = bounds.x.0.floor().clamp(-max_i32, max_i32) as i32;
    let y = bounds.y.0.floor().clamp(-max_i32, max_i32) as i32;
    let w = bounds.width.0.ceil().clamp(1.0, max_i32) as i32;
    let h = bounds.height.0.ceil().clamp(1.0, max_i32) as i32;
    Ok((x, y, w, h))
}

fn validate_shm_geometry(width: u32, height: u32, stride: u32) -> Result<usize> {
    if width == 0 || height == 0 {
        return Err(WaywiError::surface(
            "screencopy SHM dimensions must be non-zero",
        ));
    }
    let min_stride = width
        .checked_mul(4)
        .ok_or_else(|| WaywiError::surface("screencopy SHM width stride overflow"))?;
    if stride < min_stride {
        return Err(WaywiError::surface(format!(
            "screencopy SHM stride {stride} smaller than minimum row size {min_stride}"
        )));
    }
    let size = (stride as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| WaywiError::surface("screencopy buffer dimensions overflow"))?;
    if size == 0 || size > MAX_CAPTURE_BYTES {
        return Err(WaywiError::surface(format!(
            "screencopy buffer size {size} out of bounds"
        )));
    }
    Ok(size)
}

pub(super) fn allocate_capture_shm(
    wl_shm: &wl_shm::WlShm,
    qh: &QueueHandle<WaylandState>,
    format: wl_shm::Format,
    width: u32,
    height: u32,
    stride: u32,
) -> Result<TempShmBuffer> {
    let size = validate_shm_geometry(width, height, stride)?;
    let name = CString::new("waywi-screencopy").expect("valid cstr");
    let fd = memfd_create(&name, MemfdFlags::CLOEXEC)
        .map_err(|e| WaywiError::surface(format!("screencopy memfd_create failed: {e}")))?;
    ftruncate(&fd, size as u64)
        .map_err(|e| WaywiError::surface(format!("screencopy ftruncate failed: {e}")))?;
    let pool = wl_shm.create_pool(fd.as_fd(), size as i32, qh, ());
    let buffer = pool.create_buffer(
        0,
        width as i32,
        height as i32,
        stride as i32,
        format,
        qh,
        ScreencopyBufferData,
    );
    // SAFETY: `fd` is a freshly created `memfd` sized to `size` bytes; read-only mapping is
    // accessed only after the compositor signals `ready`.
    let mmap = unsafe {
        Mmap::map(&fd).map_err(|e| WaywiError::surface(format!("screencopy mmap failed: {e}")))?
    };
    Ok(TempShmBuffer {
        buffer,
        pool,
        mmap: Some(mmap),
        format,
        width,
        height,
        stride,
    })
}

/// Reusable 2-slot SHM capture ring backed by a single `memfd` and `wl_shm_pool`.
///
/// The backing `memfd` is never truncated in place: resizing or teardown destroys `wl_buffer`s
/// and `wl_shm_pool` and closes the `OwnedFd` cleanly so the compositor never encounters `SIGBUS`.
pub(crate) struct ReusableShmRing {
    // DROP ORDER MATTERS:
    // `buffers` and `pool` MUST destroy before `mmap` unmaps and `_fd` closes.
    pub(crate) buffers: [wl_buffer::WlBuffer; 2],
    pool: wl_shm_pool::WlShmPool,
    pub(crate) mmap: Arc<Mmap>,
    _fd: OwnedFd,
    pub(crate) format: wl_shm::Format,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) stride: u32,
    pub(crate) slot_bytes: usize,
    pub(crate) slot_offsets: [usize; 2],
    pub(crate) slot_busy: [bool; 2],
    pub(crate) slot_damage: [SlotDamageTracker; 2],
}

/// Tracks accumulated buffer damage for one reusable capture ring slot.
#[derive(Debug, Clone)]
pub(crate) struct SlotDamageTracker {
    pub(crate) needs_full: bool,
    pub(crate) rects: Vec<BufferRect>,
}

impl Default for SlotDamageTracker {
    fn default() -> Self {
        Self {
            needs_full: true,
            rects: Vec::new(),
        }
    }
}

impl SlotDamageTracker {
    pub(crate) fn mark_full(&mut self) {
        self.needs_full = true;
        self.rects.clear();
    }

    pub(crate) fn clear_after_capture(&mut self) {
        self.needs_full = false;
        self.rects.clear();
    }

    pub(crate) fn accumulate(&mut self, incoming: &[BufferRect]) {
        if self.needs_full {
            return;
        }
        if incoming.is_empty() {
            self.mark_full();
            return;
        }
        if self.rects.len().saturating_add(incoming.len()) > MAX_SLOT_DAMAGE_RECTS {
            self.mark_full();
        } else {
            self.rects.extend_from_slice(incoming);
        }
    }
}

impl Drop for ReusableShmRing {
    fn drop(&mut self) {
        for buf in &self.buffers {
            buf.destroy();
        }
        self.pool.destroy();
    }
}

fn align_64(n: usize) -> usize {
    (n + 63) & !63
}

impl ReusableShmRing {
    pub(crate) fn new(
        wl_shm: &wl_shm::WlShm,
        qh: &QueueHandle<WaylandState>,
        format: wl_shm::Format,
        width: u32,
        height: u32,
        stride: u32,
    ) -> Result<Self> {
        let single_bytes = validate_shm_geometry(width, height, stride)?;
        let slot_stride_bytes = align_64(single_bytes);
        let total_bytes = slot_stride_bytes
            .checked_mul(2)
            .ok_or_else(|| WaywiError::surface("screencopy ring buffer size overflow"))?;
        if total_bytes > MAX_CAPTURE_BYTES.saturating_mul(2) || total_bytes > i32::MAX as usize {
            return Err(WaywiError::surface(format!(
                "screencopy ring buffer size {total_bytes} out of bounds"
            )));
        }

        let fd = memfd_create(c"waywi-screencopy-ring", MemfdFlags::CLOEXEC).map_err(|e| {
            WaywiError::surface(format!("screencopy ring memfd_create failed: {e}"))
        })?;
        ftruncate(&fd, total_bytes as u64)
            .map_err(|e| WaywiError::surface(format!("screencopy ring ftruncate failed: {e}")))?;
        let pool = wl_shm.create_pool(fd.as_fd(), total_bytes as i32, qh, ());
        let buf0 = pool.create_buffer(
            0,
            width as i32,
            height as i32,
            stride as i32,
            format,
            qh,
            ScreencopyBufferData,
        );
        let buf1 = pool.create_buffer(
            slot_stride_bytes as i32,
            width as i32,
            height as i32,
            stride as i32,
            format,
            qh,
            ScreencopyBufferData,
        );
        // SAFETY: `fd` is a freshly created `memfd` sized to `total_bytes` bytes; read-only
        // mappings are read strictly per-slot after compositor `ready` and while `slot_busy`.
        let mmap = unsafe {
            Mmap::map(&fd)
                .map_err(|e| WaywiError::surface(format!("screencopy ring mmap failed: {e}")))?
        };
        Ok(Self {
            buffers: [buf0, buf1],
            pool,
            mmap: Arc::new(mmap),
            _fd: fd,
            format,
            width,
            height,
            stride,
            slot_bytes: single_bytes,
            slot_offsets: [0, slot_stride_bytes],
            slot_busy: [false, false],
            slot_damage: [SlotDamageTracker::default(), SlotDamageTracker::default()],
        })
    }

    #[must_use]
    pub(crate) fn matches(
        &self,
        format: wl_shm::Format,
        width: u32,
        height: u32,
        stride: u32,
    ) -> bool {
        self.format == format
            && self.width == width
            && self.height == height
            && self.stride == stride
    }

    #[must_use]
    pub(crate) fn acquire_idle_slot(&self, preferred: usize) -> Option<usize> {
        let a = preferred & 1;
        let b = a ^ 1;
        if !self.slot_busy[a] {
            Some(a)
        } else if !self.slot_busy[b] {
            Some(b)
        } else {
            None
        }
    }
}

/// Returns the upright `(width, height)` after normalizing `transform`.
#[inline]
#[must_use]
pub(crate) fn upright_dimensions(bw: u32, bh: u32, transform: wl_output::Transform) -> (u32, u32) {
    upright_dimensions_core(bw, bh, map_transform(transform))
}

/// Returns the upright `(width, height)` after normalizing [`OutputTransform`].
#[inline]
#[must_use]
pub(crate) const fn upright_dimensions_core(
    bw: u32,
    bh: u32,
    transform: OutputTransform,
) -> (u32, u32) {
    match transform {
        OutputTransform::Rotate90
        | OutputTransform::Rotate270
        | OutputTransform::Flipped90
        | OutputTransform::Flipped270 => (bh, bw),
        OutputTransform::Normal
        | OutputTransform::Rotate180
        | OutputTransform::Flipped
        | OutputTransform::Flipped180 => (bw, bh),
    }
}

/// Computes aspect-preserving output dimensions capped within `max_size` (never upscales).
#[must_use]
pub(crate) fn compute_scaled_dimensions(
    src_w: u32,
    src_h: u32,
    max_size: Option<(u32, u32)>,
) -> (u32, u32) {
    if src_w == 0 || src_h == 0 {
        return (0, 0);
    }
    let Some((mw, mh)) = max_size else {
        return (src_w, src_h);
    };
    if mw == 0 || mh == 0 || (src_w <= mw && src_h <= mh) {
        return (src_w, src_h);
    }
    let scale = (f64::from(mw) / f64::from(src_w)).min(f64::from(mh) / f64::from(src_h));
    let out_w = ((f64::from(src_w) * scale).round() as u32).clamp(1, mw);
    let out_h = ((f64::from(src_h) * scale).round() as u32).clamp(1, mh);
    (out_w, out_h)
}

/// Maps an upright pixel coordinate `(ux, uy)` into source buffer pixel coordinates `(bx, by)`.
#[inline]
fn map_upright_to_buffer(
    ux: u32,
    uy: u32,
    bw: u32,
    bh: u32,
    transform: OutputTransform,
) -> (u32, u32) {
    match transform {
        OutputTransform::Normal => (ux, uy),
        OutputTransform::Rotate90 => (uy, bh - 1 - ux),
        OutputTransform::Rotate180 => (bw - 1 - ux, bh - 1 - uy),
        OutputTransform::Rotate270 => (bw - 1 - uy, ux),
        OutputTransform::Flipped => (bw - 1 - ux, uy),
        OutputTransform::Flipped90 => (uy, ux),
        OutputTransform::Flipped180 => (ux, bh - 1 - uy),
        OutputTransform::Flipped270 => (bw - 1 - uy, bh - 1 - ux),
    }
}

/// Maps a buffer-coordinate damage rectangle into upright crop-relative coordinates.
#[must_use]
pub(crate) fn map_buffer_damage_to_upright(
    rect: BufferRect,
    bw: u32,
    bh: u32,
    transform: OutputTransform,
) -> Option<BufferRect> {
    if bw == 0 || bh == 0 || rect.width <= 0 || rect.height <= 0 {
        return None;
    }
    let bx0 = rect.x.max(0) as u32;
    let by0 = rect.y.max(0) as u32;
    let bx1 = (rect.x.saturating_add(rect.width)).min(bw as i32);
    let by1 = (rect.y.saturating_add(rect.height)).min(bh as i32);
    if bx1 <= bx0 as i32 || by1 <= by0 as i32 {
        return None;
    }
    let bx1 = (bx1 as u32) - 1;
    let by1 = (by1 as u32) - 1;

    let corners = [(bx0, by0), (bx1, by0), (bx0, by1), (bx1, by1)];
    let mut min_x = u32::MAX;
    let mut min_y = u32::MAX;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    for (bx, by) in corners {
        let (ux, uy) = match transform {
            OutputTransform::Normal => (bx, by),
            OutputTransform::Rotate90 => (bh - 1 - by, bx),
            OutputTransform::Rotate180 => (bw - 1 - bx, bh - 1 - by),
            OutputTransform::Rotate270 => (by, bw - 1 - bx),
            OutputTransform::Flipped => (bw - 1 - bx, by),
            OutputTransform::Flipped90 => (by, bx),
            OutputTransform::Flipped180 => (bx, bh - 1 - by),
            OutputTransform::Flipped270 => (bh - 1 - by, bw - 1 - bx),
        };
        min_x = min_x.min(ux);
        min_y = min_y.min(uy);
        max_x = max_x.max(ux);
        max_y = max_y.max(uy);
    }
    Some(BufferRect {
        x: min_x as i32,
        y: min_y as i32,
        width: (max_x - min_x + 1) as i32,
        height: (max_y - min_y + 1) as i32,
    })
}

/// Fast row converter hoisted by `wl_shm::Format` so LLVM auto-vectorizes 4-byte pixel swizzles.
#[inline]
fn convert_shm_row_normal(src_row: &[u8], dst_row: &mut [u8], format: wl_shm::Format) {
    match format {
        wl_shm::Format::Argb8888 => {
            for (s, d) in src_row
                .as_chunks::<4>()
                .0
                .iter()
                .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
            {
                *d = [s[2], s[1], s[0], s[3]];
            }
        }
        wl_shm::Format::Xrgb8888 => {
            for (s, d) in src_row
                .as_chunks::<4>()
                .0
                .iter()
                .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
            {
                *d = [s[2], s[1], s[0], 255];
            }
        }
        wl_shm::Format::Abgr8888 => {
            dst_row.copy_from_slice(src_row);
        }
        wl_shm::Format::Xbgr8888 => {
            for (s, d) in src_row
                .as_chunks::<4>()
                .0
                .iter()
                .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
            {
                *d = [s[0], s[1], s[2], 255];
            }
        }
        _ => {
            for (s, d) in src_row
                .as_chunks::<4>()
                .0
                .iter()
                .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
            {
                *d = [s[2], s[1], s[0], 255];
            }
        }
    }
}

#[inline]
fn convert_pixel(b0: u8, b1: u8, b2: u8, b3: u8, format: wl_shm::Format) -> [u8; 4] {
    match format {
        wl_shm::Format::Argb8888 => [b2, b1, b0, b3],
        wl_shm::Format::Xrgb8888 => [b2, b1, b0, 255],
        wl_shm::Format::Abgr8888 => [b0, b1, b2, b3],
        wl_shm::Format::Xbgr8888 => [b0, b1, b2, 255],
        _ => [b2, b1, b0, 255],
    }
}

/// Decodes raw SHM bytes into an upright RGBA8 [`ScreencopyFrame`], honoring `transform`,
/// optional upright `crop`, and optional aspect-preserving `max_size` downscaling.
#[expect(
    clippy::too_many_arguments,
    reason = "pure Sans-IO SHM pixel decoder taking buffer geometry, transform, crop, and target bounds"
)]
pub(crate) fn decode_raw_shm_to_rgba(
    src: &[u8],
    format: wl_shm::Format,
    bw: u32,
    bh: u32,
    stride: u32,
    transform: wl_output::Transform,
    crop: Option<(u32, u32, u32, u32)>,
    max_size: Option<(u32, u32)>,
) -> ScreencopyFrame {
    let alpha = format_alpha(format);
    if bw == 0 || bh == 0 || stride < bw.saturating_mul(4) {
        return ScreencopyFrame {
            width: 0,
            height: 0,
            stride: 0,
            alpha,
            rgba: Vec::new(),
        };
    }

    let tr = map_transform(transform);
    let (up_w, up_h) = upright_dimensions_core(bw, bh, tr);
    let (cx, cy, cw, ch) = match crop {
        Some((x, y, w, h)) => {
            let x = x.min(up_w.saturating_sub(1));
            let y = y.min(up_h.saturating_sub(1));
            let w = w.min(up_w.saturating_sub(x)).max(1);
            let h = h.min(up_h.saturating_sub(y)).max(1);
            (x, y, w, h)
        }
        None => (0, 0, up_w, up_h),
    };

    let (out_w, out_h) = compute_scaled_dimensions(cw, ch, max_size);
    let dst_stride = out_w.saturating_mul(4);
    let mut rgba = vec![0u8; (dst_stride as usize).saturating_mul(out_h as usize)];

    if out_w == cw && out_h == ch {
        decode_region_unscaled_into(
            src,
            format,
            bw,
            bh,
            stride,
            tr,
            (cx, cy, cw, ch),
            BufferRect {
                x: 0,
                y: 0,
                width: cw as i32,
                height: ch as i32,
            },
            &mut rgba,
            dst_stride as usize,
        );
    } else {
        // Fast box-sampled downscale directly from source buffer without allocating a full-res intermediate.
        let stride_u = stride as usize;
        let dst_stride_u = dst_stride as usize;
        for dy in 0..out_h {
            let sy = cy + ((u64::from(dy) * u64::from(ch)) / u64::from(out_h)) as u32;
            let dst_row_off = (dy as usize) * dst_stride_u;
            for dx in 0..out_w {
                let sx = cx + ((u64::from(dx) * u64::from(cw)) / u64::from(out_w)) as u32;
                let (bx, by) = map_upright_to_buffer(sx, sy, bw, bh, tr);
                let sp = (by as usize) * stride_u + (bx as usize) * 4;
                if sp + 4 > src.len() {
                    continue;
                }
                let dp = dst_row_off + (dx as usize) * 4;
                let px = convert_pixel(src[sp], src[sp + 1], src[sp + 2], src[sp + 3], format);
                rgba[dp..dp + 4].copy_from_slice(&px);
            }
        }
    }

    ScreencopyFrame {
        width: out_w,
        height: out_h,
        stride: dst_stride,
        alpha,
        rgba,
    }
}

/// Decodes a single unscaled upright sub-rectangle `sub` (relative to `crop_origin`) directly
/// into `dst` (packed `dst_stride` RGBA8).
#[expect(
    clippy::too_many_arguments,
    reason = "internal unscaled partial-damage SHM region decoder"
)]
pub(crate) fn decode_region_unscaled_into(
    src: &[u8],
    format: wl_shm::Format,
    bw: u32,
    bh: u32,
    stride: u32,
    transform: OutputTransform,
    crop: (u32, u32, u32, u32),
    sub: BufferRect,
    dst: &mut [u8],
    dst_stride: usize,
) {
    let (cx, cy, cw, ch) = crop;
    let rx0 = sub.x.max(0) as u32;
    let ry0 = sub.y.max(0) as u32;
    let rx1 = (sub.x.saturating_add(sub.width)).clamp(0, cw as i32) as u32;
    let ry1 = (sub.y.saturating_add(sub.height)).clamp(0, ch as i32) as u32;
    if rx1 <= rx0 || ry1 <= ry0 {
        return;
    }
    let stride_u = stride as usize;
    let row_bytes = ((rx1 - rx0) as usize) * 4;

    if transform == OutputTransform::Normal {
        for dy in ry0..ry1 {
            let src_off = ((cy + dy) as usize) * stride_u + ((cx + rx0) as usize) * 4;
            let dst_off = (dy as usize) * dst_stride + (rx0 as usize) * 4;
            if src_off + row_bytes <= src.len() && dst_off + row_bytes <= dst.len() {
                convert_shm_row_normal(
                    &src[src_off..src_off + row_bytes],
                    &mut dst[dst_off..dst_off + row_bytes],
                    format,
                );
            }
        }
        return;
    }

    if transform == OutputTransform::Flipped180 {
        for dy in ry0..ry1 {
            let by = bh - 1 - (cy + dy);
            let src_off = (by as usize) * stride_u + ((cx + rx0) as usize) * 4;
            let dst_off = (dy as usize) * dst_stride + (rx0 as usize) * 4;
            if src_off + row_bytes <= src.len() && dst_off + row_bytes <= dst.len() {
                convert_shm_row_normal(
                    &src[src_off..src_off + row_bytes],
                    &mut dst[dst_off..dst_off + row_bytes],
                    format,
                );
            }
        }
        return;
    }

    for dy in ry0..ry1 {
        let uy = cy + dy;
        let dst_row_off = (dy as usize) * dst_stride;
        for dx in rx0..rx1 {
            let ux = cx + dx;
            let (bx, by) = map_upright_to_buffer(ux, uy, bw, bh, transform);
            let sp = (by as usize) * stride_u + (bx as usize) * 4;
            let dp = dst_row_off + (dx as usize) * 4;
            if sp + 4 <= src.len() && dp + 4 <= dst.len() {
                let px = convert_pixel(src[sp], src[sp + 1], src[sp + 2], src[sp + 3], format);
                dst[dp..dp + 4].copy_from_slice(&px);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_normalizes_all_wl_output_transforms() {
        // Upright 2x2 image:
        //   (0,0) = Red   (1,0) = Green
        //   (0,1) = Blue  (1,1) = White
        // Little-endian ARGB8888 stores [B, G, R, A].
        let px = |r: u8, g: u8, b: u8| [b, g, r, 255u8];
        let red = px(255, 0, 0);
        let green = px(0, 255, 0);
        let blue = px(0, 0, 255);
        let white = px(255, 255, 255);

        let expected = vec![
            255, 0, 0, 255, 0, 255, 0, 255, // row 0: R, G
            0, 0, 255, 255, 255, 255, 255, 255, // row 1: B, W
        ];

        let cases: [(wl_output::Transform, [[u8; 4]; 4]); 8] = [
            (wl_output::Transform::Normal, [red, green, blue, white]),
            (wl_output::Transform::_90, [green, white, red, blue]),
            (wl_output::Transform::_180, [white, blue, green, red]),
            (wl_output::Transform::_270, [blue, red, white, green]),
            (wl_output::Transform::Flipped, [green, red, white, blue]),
            (wl_output::Transform::Flipped90, [red, blue, green, white]),
            (wl_output::Transform::Flipped180, [blue, white, red, green]),
            (wl_output::Transform::Flipped270, [white, green, blue, red]),
        ];

        for (transform, buf_pixels) in cases {
            let raw: Vec<u8> = buf_pixels.into_iter().flatten().collect();
            let frame = decode_raw_shm_to_rgba(
                &raw,
                wl_shm::Format::Argb8888,
                2,
                2,
                8,
                transform,
                None,
                None,
            );
            assert_eq!(frame.width, 2, "transform={transform:?}");
            assert_eq!(frame.height, 2, "transform={transform:?}");
            assert_eq!(frame.alpha, CaptureAlpha::Premultiplied);
            assert_eq!(frame.rgba, expected, "transform={transform:?}");
        }
    }

    #[test]
    fn decode_handles_zero_dims_bad_stride_downscale_and_partial_damage() {
        // Zero dimensions or invalid stride never panic.
        let empty = decode_raw_shm_to_rgba(
            &[],
            wl_shm::Format::Xrgb8888,
            0,
            0,
            0,
            wl_output::Transform::Normal,
            None,
            None,
        );
        assert_eq!((empty.width, empty.height), (0, 0));
        assert_eq!(empty.alpha, CaptureAlpha::Opaque);

        let bad_stride = decode_raw_shm_to_rgba(
            &[0u8; 16],
            wl_shm::Format::Argb8888,
            4,
            1,
            4,
            wl_output::Transform::Normal,
            None,
            None,
        );
        assert_eq!((bad_stride.width, bad_stride.height), (0, 0));

        // Aspect-preserving downscale caps within max_size without upscaling.
        assert_eq!(
            compute_scaled_dimensions(3840, 2160, Some((640, 360))),
            (640, 360)
        );
        assert_eq!(
            compute_scaled_dimensions(320, 180, Some((640, 360))),
            (320, 180)
        );

        // Partial damage decode updates only the damaged sub-rect in place.
        let mut dst = vec![0u8; 4 * 2 * 4];
        let mut src = vec![0u8; 4 * 2 * 4];
        // Write green (BGRX = [0, 255, 0, 0]) at pixel (2, 1).
        let off = (4 + 2) * 4;
        src[off..off + 4].copy_from_slice(&[0, 255, 0, 0]);
        decode_region_unscaled_into(
            &src,
            wl_shm::Format::Xrgb8888,
            4,
            2,
            16,
            OutputTransform::Normal,
            (0, 0, 4, 2),
            BufferRect {
                x: 2,
                y: 1,
                width: 1,
                height: 1,
            },
            &mut dst,
            16,
        );
        assert_eq!(&dst[off..off + 4], &[0, 255, 0, 255]);
        assert_eq!(&dst[0..4], &[0, 0, 0, 0]);

        // Slot damage tracker accumulates and collapses at cap.
        let mut tracker = SlotDamageTracker::default();
        assert!(tracker.needs_full);
        tracker.clear_after_capture();
        assert!(!tracker.needs_full);
        tracker.accumulate(&[BufferRect {
            x: 1,
            y: 2,
            width: 3,
            height: 4,
        }]);
        assert_eq!(tracker.rects.len(), 1);
        for _ in 0..MAX_SLOT_DAMAGE_RECTS {
            tracker.accumulate(&[BufferRect {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            }]);
        }
        assert!(tracker.needs_full);
        assert!(tracker.rects.is_empty());
    }
}

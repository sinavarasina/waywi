//! SHM buffer allocation and pixel-format/transform RGBA8 decoding for screencopy.

use std::ffi::CString;
use std::os::fd::AsFd;

use memmap2::Mmap;
use rustix::fs::{MemfdFlags, ftruncate, memfd_create};
use wayland_client::QueueHandle;
use wayland_client::protocol::{wl_output, wl_shm};

use waywi_core::error::{Error as WaywiError, Result};

use crate::connection::WaylandState;
use crate::ext::ScreencopyFrame;

use super::{MAX_CAPTURE_BYTES, ScreencopyBufferData, TempShmBuffer};

pub(super) fn format_priority(fmt: wl_shm::Format) -> Option<u8> {
    match fmt {
        wl_shm::Format::Argb8888 => Some(4),
        wl_shm::Format::Xrgb8888 => Some(3),
        wl_shm::Format::Abgr8888 => Some(2),
        wl_shm::Format::Xbgr8888 => Some(1),
        _ => None,
    }
}

pub(super) fn allocate_capture_shm(
    wl_shm: &wl_shm::WlShm,
    qh: &QueueHandle<WaylandState>,
    format: wl_shm::Format,
    width: u32,
    height: u32,
    stride: u32,
) -> Result<TempShmBuffer> {
    let size = (stride as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| WaywiError::surface("screencopy buffer dimensions overflow"))?;
    if size == 0 || size > MAX_CAPTURE_BYTES {
        return Err(WaywiError::surface(format!(
            "screencopy buffer size {size} out of bounds"
        )));
    }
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

/// Returns the upright `(width, height)` after normalizing `transform`.
pub(super) fn upright_dimensions(bw: u32, bh: u32, transform: wl_output::Transform) -> (u32, u32) {
    match transform {
        wl_output::Transform::_90
        | wl_output::Transform::_270
        | wl_output::Transform::Flipped90
        | wl_output::Transform::Flipped270 => (bh, bw),
        _ => (bw, bh),
    }
}

/// Maps an upright pixel coordinate `(ux, uy)` into source buffer pixel coordinates `(bx, by)`
/// according to the Wayland `wl_output::Transform` applied to the buffer.
#[inline]
fn map_upright_to_buffer(
    ux: u32,
    uy: u32,
    bw: u32,
    bh: u32,
    transform: wl_output::Transform,
) -> (u32, u32) {
    match transform {
        wl_output::Transform::Normal => (ux, uy),
        wl_output::Transform::_90 => (uy, bh - 1 - ux),
        wl_output::Transform::_180 => (bw - 1 - ux, bh - 1 - uy),
        wl_output::Transform::_270 => (bw - 1 - uy, ux),
        wl_output::Transform::Flipped => (bw - 1 - ux, uy),
        wl_output::Transform::Flipped90 => (uy, ux),
        wl_output::Transform::Flipped180 => (ux, bh - 1 - uy),
        wl_output::Transform::Flipped270 => (bw - 1 - uy, bh - 1 - ux),
        _ => (ux, uy),
    }
}

pub(super) fn decode_raw_shm_to_rgba(
    src: &[u8],
    format: wl_shm::Format,
    bw: u32,
    bh: u32,
    stride: u32,
    transform: wl_output::Transform,
    crop: Option<(u32, u32, u32, u32)>,
) -> ScreencopyFrame {
    let (up_w, up_h) = upright_dimensions(bw, bh, transform);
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

    let dst_stride = cw * 4;
    let mut rgba = vec![0u8; (dst_stride as usize) * (ch as usize)];

    for dy in 0..ch {
        let uy = cy + dy;
        let dst_row_off = (dy as usize) * (dst_stride as usize);
        for dx in 0..cw {
            let ux = cx + dx;
            let (bx, by) = map_upright_to_buffer(ux, uy, bw, bh, transform);
            let sp = (by as usize) * (stride as usize) + (bx as usize) * 4;
            let dp = dst_row_off + (dx as usize) * 4;
            if sp + 4 > src.len() {
                continue;
            }
            let b0 = src[sp];
            let b1 = src[sp + 1];
            let b2 = src[sp + 2];
            let b3 = src[sp + 3];
            // Little-endian DRM/wl_shm 32-bit layouts:
            // ARGB8888 / XRGB8888 -> memory bytes [B, G, R, A/X]
            // ABGR8888 / XBGR8888 -> memory bytes [R, G, B, A/X]
            let (r, g, b, a) = match format {
                wl_shm::Format::Argb8888 => (b2, b1, b0, b3),
                wl_shm::Format::Xrgb8888 => (b2, b1, b0, 255),
                wl_shm::Format::Abgr8888 => (b0, b1, b2, b3),
                wl_shm::Format::Xbgr8888 => (b0, b1, b2, 255),
                _ => (b2, b1, b0, 255),
            };
            rgba[dp] = r;
            rgba[dp + 1] = g;
            rgba[dp + 2] = b;
            rgba[dp + 3] = a;
        }
    }

    ScreencopyFrame {
        width: cw,
        height: ch,
        stride: dst_stride,
        rgba,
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
            let frame =
                decode_raw_shm_to_rgba(&raw, wl_shm::Format::Argb8888, 2, 2, 8, transform, None);
            assert_eq!(frame.width, 2, "transform={transform:?}");
            assert_eq!(frame.height, 2, "transform={transform:?}");
            assert_eq!(frame.rgba, expected, "transform={transform:?}");
        }
    }
}

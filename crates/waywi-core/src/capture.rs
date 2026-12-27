//! Neutral screen-capture transport, pixel-alpha, DMA-BUF descriptor, and frame metadata types.
//!
//! Shared across Wayland capture backends, GPU/software renderers, and runtime orchestrators
//! without coupling platform crates to one another.

use std::os::fd::OwnedFd;

use crate::asset::RawPixelFormat;
use crate::display::OutputTransform;
use crate::geometry::BufferRect;

/// DRM fourcc code for little-endian `ARGB8888` (`[B, G, R, A]` in memory, premultiplied).
pub const DRM_FORMAT_ARGB8888: u32 = u32::from_le_bytes(*b"AR24");
/// DRM fourcc code for little-endian `XRGB8888` (`[B, G, R, X]` in memory, opaque).
pub const DRM_FORMAT_XRGB8888: u32 = u32::from_le_bytes(*b"XR24");
/// DRM fourcc code for little-endian `ABGR8888` (`[R, G, B, A]` in memory, premultiplied).
pub const DRM_FORMAT_ABGR8888: u32 = u32::from_le_bytes(*b"AB24");
/// DRM fourcc code for little-endian `XBGR8888` (`[R, G, B, X]` in memory, opaque).
pub const DRM_FORMAT_XBGR8888: u32 = u32::from_le_bytes(*b"XB24");
/// Linear DRM format modifier (`DRM_FORMAT_MOD_LINEAR = 0`).
pub const DRM_FORMAT_MOD_LINEAR: u64 = 0;
/// Invalid / implicit DRM format modifier (`DRM_FORMAT_MOD_INVALID`).
pub const DRM_FORMAT_MOD_INVALID: u64 = 0x00ff_ffff_ffff_ffff;

/// Active buffer transport used for a captured frame.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CaptureTransport {
    /// Zero-copy GPU DMA-BUF imported directly into the GPU renderer.
    Dmabuf,
    /// Shared-memory (`wl_shm`) pixel buffer.
    Shm,
}

/// Caller preference for selecting a capture stream's buffer transport.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CaptureTransportPreference {
    /// Prefer zero-copy GPU DMA-BUF when supported and fall back automatically to reusable SHM.
    #[default]
    Auto,
    /// Require zero-copy GPU DMA-BUF (failing if DMA-BUF import or allocation is unavailable).
    DmabufOnly,
    /// Force reusable shared-memory (`wl_shm`) buffers even when GPU DMA-BUF is available.
    ShmOnly,
}

/// Alpha encoding of captured RGBA8 pixel data.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CaptureAlpha {
    /// Premultiplied alpha (`[R*A, G*A, B*A, A]`), matching Wayland `ARGB8888`/`ABGR8888`.
    Premultiplied,
    /// Straight (unpremultiplied) alpha (`[R, G, B, A]`).
    Straight,
    /// Opaque pixels with alpha forced to `255` (`XRGB8888`/`XBGR8888`).
    Opaque,
}

impl CaptureAlpha {
    /// Maps this capture alpha encoding to its matching [`RawPixelFormat`].
    #[inline]
    #[must_use]
    pub const fn to_raw_pixel_format(self) -> RawPixelFormat {
        match self {
            Self::Premultiplied | Self::Opaque => RawPixelFormat::Rgba8Premultiplied,
            Self::Straight => RawPixelFormat::Rgba8Straight,
        }
    }
}

/// Output delivery mode for a persistent screen-capture stream.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CaptureOutputMode {
    /// Deliver frames into a reusable live [`ImageAsset`](crate::asset::ImageAsset) handle
    /// backed by zero-copy DMA-BUF on GPU or damage-tracked reusable SHM on CPU.
    #[default]
    LiveImage,
    /// Deliver decoded CPU RGBA8 pixel buffers (`ScreencopyFrame`) for inspection or encoding.
    CpuPixels,
}

/// Single-plane Linux DMA-BUF handle and row layout exported by a capture allocator.
#[derive(Debug)]
pub struct DmabufPlane {
    /// Owned `CLOEXEC` DMA-BUF file descriptor.
    pub fd: OwnedFd,
    /// Byte offset of plane 0 inside the DMA-BUF.
    pub offset: u32,
    /// Row stride in bytes for plane 0.
    pub stride: u32,
}

/// Single-plane Linux DMA-BUF buffer descriptor exchanged between capture and GPU backends.
#[derive(Debug)]
pub struct DmabufBufferSpec {
    pub width: u32,
    pub height: u32,
    pub drm_fourcc: u32,
    pub drm_modifier: u64,
    pub plane: DmabufPlane,
}

impl DmabufBufferSpec {
    /// Returns `true` if `drm_fourcc` carries an undefined `X` alpha channel (`XRGB8888`/`XBGR8888`).
    #[inline]
    #[must_use]
    pub const fn is_opaque_fourcc(drm_fourcc: u32) -> bool {
        matches!(drm_fourcc, DRM_FORMAT_XRGB8888 | DRM_FORMAT_XBGR8888)
    }

    /// Returns `true` if `drm_fourcc` is one of the 32-bit RGB/BGR formats supported by WayWi.
    #[inline]
    #[must_use]
    pub const fn is_supported_fourcc(drm_fourcc: u32) -> bool {
        matches!(
            drm_fourcc,
            DRM_FORMAT_ARGB8888 | DRM_FORMAT_XRGB8888 | DRM_FORMAT_ABGR8888 | DRM_FORMAT_XBGR8888
        )
    }
}

/// Metadata accompanying a captured frame delivered by a persistent capture stream.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureFrameMeta {
    /// Upright frame width in pixels.
    pub width: u32,
    /// Upright frame height in pixels.
    pub height: u32,
    /// Buffer transport that produced this frame.
    pub transport: CaptureTransport,
    /// Source buffer transform normalized for display.
    pub transform: OutputTransform,
    /// Damaged rectangles reported by the compositor in buffer coordinates (empty when full frame).
    pub damage: Vec<BufferRect>,
    /// Optional monotonic presentation timestamp in nanoseconds reported by the compositor.
    pub presentation_time_ns: Option<u64>,
}

impl CaptureFrameMeta {
    /// Creates frame metadata for a captured frame.
    #[must_use]
    pub fn new(
        width: u32,
        height: u32,
        transport: CaptureTransport,
        transform: OutputTransform,
        damage: Vec<BufferRect>,
        presentation_time_ns: Option<u64>,
    ) -> Self {
        Self {
            width,
            height,
            transport,
            transform,
            damage,
            presentation_time_ns,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drm_fourcc_helpers_classify_supported_and_opaque_formats() {
        assert!(DmabufBufferSpec::is_supported_fourcc(DRM_FORMAT_ARGB8888));
        assert!(DmabufBufferSpec::is_supported_fourcc(DRM_FORMAT_XRGB8888));
        assert!(DmabufBufferSpec::is_supported_fourcc(DRM_FORMAT_ABGR8888));
        assert!(DmabufBufferSpec::is_supported_fourcc(DRM_FORMAT_XBGR8888));
        assert!(!DmabufBufferSpec::is_supported_fourcc(0));

        assert!(!DmabufBufferSpec::is_opaque_fourcc(DRM_FORMAT_ARGB8888));
        assert!(DmabufBufferSpec::is_opaque_fourcc(DRM_FORMAT_XRGB8888));
        assert!(!DmabufBufferSpec::is_opaque_fourcc(DRM_FORMAT_ABGR8888));
        assert!(DmabufBufferSpec::is_opaque_fourcc(DRM_FORMAT_XBGR8888));
        assert_eq!(
            CaptureAlpha::Premultiplied.to_raw_pixel_format(),
            RawPixelFormat::Rgba8Premultiplied
        );
        assert_eq!(
            CaptureAlpha::Straight.to_raw_pixel_format(),
            RawPixelFormat::Rgba8Straight
        );
        assert_eq!(
            CaptureAlpha::Opaque.to_raw_pixel_format(),
            RawPixelFormat::Rgba8Premultiplied
        );
    }
}

use std::path::PathBuf;
use std::sync::Arc;

pub use waywi_core::asset::{AssetId, ImageAsset, RawPixelFormat};
pub use waywi_core::memory::AssetRetention;

/// Decoded RGBA8 premultiplied bitmap stored once in the shared cache.
#[derive(Debug, Clone)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    /// Premultiplied `[R, G, B, A]` pixels (`width * height * 4` bytes).
    pub pixels: Arc<[u8]>,
    /// Monotonically incremented whenever this asset is reloaded.
    pub revision: u64,
}

/// Supported image format detected from magic bytes or extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Png,
    Jpeg,
    Svg,
    Gif,
    Webp,
}

/// Backing source for an image asset enabling on-demand re-decoding after eviction.
#[derive(Debug, Clone)]
pub enum AssetSource {
    Path {
        path: PathBuf,
        min_svg_px: u32,
    },
    EncodedBytes {
        bytes: Arc<[u8]>,
        format: ImageFormat,
        min_svg_px: u32,
    },
    StaticBytes {
        bytes: &'static [u8],
        format: ImageFormat,
        min_svg_px: u32,
    },
    RawPixels,
    /// Mutable in-place CPU RGBA8 asset owned by a unique `AssetId` (not content-deduplicated).
    DynamicRgba,
    /// GPU-resident external texture (for example an imported DMA-BUF capture stream) with no CPU
    /// pixel copy stored in `AssetCache`.
    GpuExternal,
}

impl AssetSource {
    #[inline]
    #[must_use]
    pub const fn is_reclaimable(&self) -> bool {
        !matches!(
            self,
            Self::RawPixels | Self::DynamicRgba | Self::GpuExternal
        )
    }

    #[inline]
    #[must_use]
    pub const fn is_dynamic(&self) -> bool {
        matches!(self, Self::DynamicRgba)
    }

    #[inline]
    #[must_use]
    pub const fn is_gpu_external(&self) -> bool {
        matches!(self, Self::GpuExternal)
    }
}

#[derive(Debug, Clone)]
pub(super) struct CacheEntry {
    pub(super) image: Option<DecodedImage>,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) revision: u64,
    pub(super) format: Option<ImageFormat>,
    pub(super) source: AssetSource,
    pub(super) content_hash: u64,
    pub(super) retention: AssetRetention,
}

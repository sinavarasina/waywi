//! Core image asset identifiers and pure value descriptors (zero decoder dependencies).

/// Unique identifier for a decoded asset inside the shared asset cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AssetId(pub u64);

impl AssetId {
    #[inline]
    #[must_use]
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    #[inline]
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// `Copy` handle referencing a preloaded or dynamically loaded image asset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ImageAsset {
    pub id: AssetId,
    pub width: u32,
    pub height: u32,
}

impl From<&ImageAsset> for ImageAsset {
    #[inline]
    fn from(value: &ImageAsset) -> Self {
        *value
    }
}

/// Pixel-space sub-rectangle `(x, y, width, height)` inside an [`ImageAsset`] texture atlas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SourceRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl SourceRect {
    #[inline]
    #[must_use]
    pub const fn new(x: u32, y: u32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    #[inline]
    #[must_use]
    pub const fn as_tuple(self) -> (u32, u32, u32, u32) {
        (self.x, self.y, self.width, self.height)
    }
}

impl From<(u32, u32, u32, u32)> for SourceRect {
    #[inline]
    fn from((x, y, width, height): (u32, u32, u32, u32)) -> Self {
        Self::new(x, y, width, height)
    }
}

/// Pixel layout and alpha encoding for raw uncompressed image uploads.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RawPixelFormat {
    /// Packed 24-bit RGB (`[R, G, B]`, 3 bytes per pixel, opaque).
    Rgb8,
    /// Straight (unpremultiplied) 32-bit RGBA (`[R, G, B, A]`, 4 bytes per pixel).
    Rgba8Straight,
    /// Premultiplied 32-bit RGBA (`[R*A, G*A, B*A, A]`, 4 bytes per pixel).
    Rgba8Premultiplied,
}

impl RawPixelFormat {
    /// Returns the number of bytes per pixel for this raw pixel layout.
    #[inline]
    #[must_use]
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Rgb8 => 3,
            Self::Rgba8Straight | Self::Rgba8Premultiplied => 4,
        }
    }
}

/// Resampling filter used when scaling or transforming an image or sprite.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ImageFilter {
    /// Smooth bilinear filtering (default for UI icons and photographs).
    #[default]
    Bilinear,
    /// High-quality 16-tap bicubic resampling in the software renderer.
    Bicubic,
    /// Crisp nearest-neighbor sampling (ideal for pixel art and retro sprites).
    Nearest,
}

/// How an image fits inside its declared bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ImageFit {
    /// Stretch/scale image to fill element bounds.
    #[default]
    Fill,
    /// Scale proportionally so the entire image fits inside bounds.
    Contain,
    /// Scale proportionally to cover bounds completely (excess clipped).
    Cover,
    /// Draw at original intrinsic asset size without scaling.
    Original,
}

impl ImageFit {
    /// Computes `(dx, dy, dw, dh)` for fitting `(src_w, src_h)` into `(dst_x, dst_y, dst_w, dst_h)`.
    #[inline]
    #[must_use]
    pub fn resolve_rect(
        self,
        dst_x: f32,
        dst_y: f32,
        dst_w: f32,
        dst_h: f32,
        src_w: f32,
        src_h: f32,
    ) -> (f32, f32, f32, f32) {
        match self {
            Self::Fill => (dst_x, dst_y, dst_w, dst_h),
            Self::Original => (dst_x, dst_y, src_w, src_h),
            Self::Contain => {
                let s = (dst_w / src_w).min(dst_h / src_h);
                let w = src_w * s;
                let h = src_h * s;
                (dst_x + (dst_w - w) * 0.5, dst_y + (dst_h - h) * 0.5, w, h)
            }
            Self::Cover => {
                let s = (dst_w / src_w).max(dst_h / src_h);
                let w = src_w * s;
                let h = src_h * s;
                (dst_x + (dst_w - w) * 0.5, dst_y + (dst_h - h) * 0.5, w, h)
            }
        }
    }
}

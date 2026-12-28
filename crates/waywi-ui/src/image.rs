//! Raster or vector [`Image<M>`] element backed by a core [`ImageAsset`].

pub use waywi_core::asset::{AssetId, ImageAsset, ImageFilter, ImageFit, SourceRect};
pub use waywi_core::memory::AssetRetention;

use waywi_core::arena::FrameSharedFn;
use waywi_core::color::Color;

use crate::input::{CommonProps, ElementProps, SealedElement};
use crate::style::CornerRadius;

/// Raster or vector image element backed by an [`ImageAsset`].
#[must_use]
#[derive(Clone)]
pub struct Image<M = ()> {
    pub(crate) common: CommonProps<M>,
    pub(crate) asset: ImageAsset,
    pub(crate) fit: ImageFit,
    pub(crate) filter: ImageFilter,
    pub(crate) source_rect: Option<SourceRect>,
    pub(crate) tint: Option<Color>,
    pub(crate) corner_radius: CornerRadius,
    pub(crate) flip_x: bool,
    pub(crate) flip_y: bool,
}

impl<M> std::fmt::Debug for Image<M> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Image")
            .field("asset", &self.asset)
            .field("fit", &self.fit)
            .field("filter", &self.filter)
            .field("source_rect", &self.source_rect)
            .finish_non_exhaustive()
    }
}

impl<M: 'static> Image<M> {
    pub fn new(asset: impl Into<ImageAsset>) -> Self {
        Self {
            common: CommonProps::default(),
            asset: asset.into(),
            fit: ImageFit::Fill,
            filter: ImageFilter::Bilinear,
            source_rect: None,
            tint: None,
            corner_radius: CornerRadius::ZERO,
            flip_x: false,
            flip_y: false,
        }
    }

    pub fn fit(mut self, fit: ImageFit) -> Self {
        self.fit = fit;
        self
    }

    pub fn filter(mut self, filter: ImageFilter) -> Self {
        self.filter = filter;
        self
    }

    pub fn region(mut self, rect: impl Into<SourceRect>) -> Self {
        self.source_rect = Some(rect.into());
        self
    }

    /// Applies a multiplicative RGBA channel tint to the rendered image (ideal for dynamically
    /// recoloring white monochrome icons or tinting textures).
    pub fn tint(mut self, color: Color) -> Self {
        self.tint = Some(color);
        self
    }

    /// Rounds the image's rendered bounds to `radius` without requiring an enclosing clipping
    /// container.
    pub fn corner_radius(mut self, radius: impl Into<CornerRadius>) -> Self {
        self.corner_radius = radius.into();
        self
    }

    pub fn flip_x(mut self, flip: bool) -> Self {
        self.flip_x = flip;
        self
    }

    pub fn flip_y(mut self, flip: bool) -> Self {
        self.flip_y = flip;
        self
    }

    pub fn map<N: 'static, F>(self, f: F) -> Image<N>
    where
        F: Fn(M) -> N + 'static,
    {
        let mapper = FrameSharedFn::new(f);
        self.map_with(&mapper)
    }

    pub(crate) fn map_with<N: 'static>(self, mapper: &FrameSharedFn<M, N>) -> Image<N> {
        Image {
            common: self.common.map_with(mapper),
            asset: self.asset,
            fit: self.fit,
            filter: self.filter,
            source_rect: self.source_rect,
            tint: self.tint,
            corner_radius: self.corner_radius,
            flip_x: self.flip_x,
            flip_y: self.flip_y,
        }
    }
}

impl<M> SealedElement<M> for Image<M> {
    #[inline]
    fn common_props_mut(&mut self) -> &mut CommonProps<M> {
        &mut self.common
    }
}

impl<M: 'static> ElementProps<M> for Image<M> {}

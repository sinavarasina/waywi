//! Rendering backends, text shaping/rasterization, and image asset decoding for `waywi`.
//!
//! Decoupled from `wayland-client` via `waywi_core::raw_wayland` and from UI tree layout via
//! `waywi_ui::traits::{CanvasSink, TextMeasurer, AssetMetadata}`.

pub mod active;
pub mod asset;
pub mod backend;
#[cfg(any(feature = "renderer-software", feature = "renderer-gpu", test))]
pub(crate) mod border;
#[cfg(feature = "renderer-gpu")]
pub mod gpu;
pub mod software;
pub mod text;

pub use self::active::ActiveRenderer;
pub use self::asset::{AssetCache, AssetSource, DecodedImage, ImageFormat, RawPixelFormat};
pub use self::backend::{
    DmabufPresentParams, FrameScene, RenderBackend, RendererPreference, WaylandPresentOutcome,
    WaylandPresentTarget,
};
#[cfg(feature = "renderer-gpu")]
pub use self::gpu::GpuRenderer;
pub use self::software::SoftwareRenderer;
pub use self::text::{TextCursorMetrics, TextLayoutOptions, TextSelectionMetrics};
#[cfg(feature = "text")]
pub use self::text::{TextDrawParams, TextEngine, TextRasterTarget, measure_style_from_options};

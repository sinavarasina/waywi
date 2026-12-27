//! Abstract rendering backend contract implemented by [`SoftwareRenderer`](crate::software::SoftwareRenderer),
//! [`GpuRenderer`](crate::gpu::GpuRenderer), and [`ActiveRenderer`](crate::ActiveRenderer).
//!
//! Decoupled from `wayland-client` via [`RawWaylandSurface`] and [`RawWaylandDisplayOwner`](waywi_core::raw_wayland::RawWaylandDisplayOwner).

use waywi_core::asset::{AssetId, ImageFilter};
use waywi_core::capture::DmabufBufferSpec;
use waywi_core::color::Color;
use waywi_core::display::{OutputTransform, RetainedSurfaceKey};
use waywi_core::error::{Error, Result};
use waywi_core::geometry::{BufferPx, BufferRect, LogicalSize, ScaleFactor};
pub use waywi_core::present::WaylandPresentOutcome;
use waywi_core::raw_wayland::RawWaylandSurface;
use waywi_core::shared_str::SharedStr;
use waywi_ui::input::NodeId;
use waywi_ui::reconcile::DrawCommand;
use waywi_ui::traits::TextMeasureStyle;

use crate::asset::AssetCache;

/// Preferred rendering pipeline selected at application startup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RendererPreference {
    /// Prefer hardware GPU rendering when enabled and a compatible adapter is available, falling
    /// back seamlessly to CPU `wl_shm` software rendering.
    #[default]
    Auto,
    /// Force CPU `wl_shm` software rendering.
    Software,
    /// Require GPU hardware rendering (`renderer-gpu` feature + available adapter).
    Gpu,
}

/// Per-frame scene parameters passed into [`RenderBackend`] methods.
#[derive(Debug, Clone, Copy)]
pub struct FrameScene<'a> {
    pub scale: ScaleFactor,
    pub background: Color,
    pub commands: &'a [DrawCommand],
    pub assets: &'a AssetCache,
    pub frame_seq: u64,
}

/// Raw Wayland surface presentation target passed to [`RenderBackend::present_wayland_surface`].
#[derive(Debug, Clone, Copy)]
pub struct WaylandPresentTarget {
    pub surface: RawWaylandSurface,
    pub key: RetainedSurfaceKey,
    pub logical_size: LogicalSize,
}

/// Parameters for normalizing an imported DMA-BUF slot into a GPU live display texture.
#[derive(Debug, Clone, Copy)]
pub struct DmabufPresentParams {
    pub dst_width: u32,
    pub dst_height: u32,
    pub transform: OutputTransform,
    /// Normalized `[x0, y0, width, height]` crop region in upright `[0.0, 1.0]` UV space.
    pub crop_uv: [f32; 4],
}

/// Unified renderer interface consumed by the Wayland/headless presentation loops.
pub trait RenderBackend {
    /// Returns `true` when the active renderer supports zero-copy Vulkan DMA-BUF texture import.
    fn supports_dmabuf_import(&self) -> bool {
        false
    }

    /// Imports DMA-BUF ring slots for a persistent capture stream.
    fn register_dmabuf_slots(
        &mut self,
        _stream_id: u64,
        _slots: Vec<(u32, DmabufBufferSpec)>,
    ) -> Result<()> {
        Err(Error::render(
            "active renderer does not support DMA-BUF import",
        ))
    }

    /// Releases imported DMA-BUF ring slots for `stream_id`.
    fn drop_dmabuf_slots(&mut self, _stream_id: u64) {}

    /// Normalizes a ready DMA-BUF slot into the live display texture bound to `asset_id`.
    fn present_dmabuf_slot(
        &mut self,
        _stream_id: u64,
        _slot_id: u32,
        _asset_id: AssetId,
        _params: DmabufPresentParams,
    ) -> Result<()> {
        Err(Error::render(
            "active renderer does not support DMA-BUF import",
        ))
    }

    /// Updates a dynamic CPU RGBA8 asset's GPU live texture in place (optional partial damage).
    fn sync_dynamic_rgba(
        &mut self,
        _asset_id: AssetId,
        _width: u32,
        _height: u32,
        _rgba: &[u8],
        _damage: Option<BufferRect>,
        _filter: ImageFilter,
    ) {
    }

    /// Releases any dedicated live texture associated with `asset_id`.
    fn drop_live_texture(&mut self, _asset_id: AssetId) {}

    /// Drops cached intermediate pixmaps/textures owned by retired canvas/text nodes.
    fn drop_canvas_cache_for(&mut self, node_ids: &[NodeId]);

    /// Drops any backend textures cached for `asset_id` (e.g. after pixel eviction/unload).
    fn evict_asset(&mut self, _asset_id: AssetId) {}

    /// Trims transient scratch buffers and stale renderer caches.
    fn trim_memory(&mut self) {}

    /// Measures wrapped/aligned text extents in logical coordinates for layout passes.
    fn measure_text(
        &mut self,
        content: &SharedStr,
        style: TextMeasureStyle<'_>,
        scale: ScaleFactor,
        frame_seq: u64,
    ) -> LogicalSize;

    /// Renders `scene` into an `ARGB8888` pre-multiplied pixel buffer across `dirty_rects`.
    fn render_argb8888(
        &mut self,
        dst_argb: &mut [u8],
        buf_w: BufferPx,
        buf_h: BufferPx,
        dirty_rects: &[BufferRect],
        scene: FrameScene<'_>,
    ) -> Result<()>;

    /// Presents directly to a live Wayland surface when supported by a GPU swapchain backend.
    fn present_wayland_surface(
        &mut self,
        _target: WaylandPresentTarget,
        _scene: FrameScene<'_>,
        _on_before_commit: &mut dyn FnMut(),
    ) -> Result<WaylandPresentOutcome> {
        Ok(WaylandPresentOutcome::FallbackToShm)
    }

    /// Releases any GPU swapchain resources associated with a destroyed Wayland surface.
    fn drop_surface_target(&mut self, _key: RetainedSurfaceKey) {}
}

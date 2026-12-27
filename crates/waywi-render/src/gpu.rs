//! Hardware-accelerated GPU renderer powered by `femtovg` + `wgpu` (zero `wayland-client`).

pub(crate) mod commands;
pub(crate) mod context;
pub(crate) mod dmabuf;
pub(crate) mod live;
pub(crate) mod textures;

use waywi_core::asset::{AssetId, ImageFilter};
use waywi_core::capture::DmabufBufferSpec;
use waywi_core::display::RetainedSurfaceKey;
use waywi_core::error::{Error, Result};
use waywi_core::geometry::{BufferPx, BufferRect};
use waywi_core::memory::GpuMemoryPolicy;
use waywi_core::raw_wayland::RawWaylandDisplayOwner;
use waywi_ui::input::NodeId;

use crate::backend::{
    DmabufPresentParams, FrameScene, WaylandPresentOutcome, WaylandPresentTarget,
};
#[cfg(feature = "text")]
use crate::text::TextEngine;

use self::context::GpuContext;
use self::live::LiveTextureStore;
use self::textures::GpuTextureCache;

/// GPU hardware vector renderer (`femtovg` + `wgpu`).
pub struct GpuRenderer {
    // DROP ORDER MATTERS:
    // `live` and `textures` MUST drop before `ctx` so imported DMA-BUF/live textures and
    // `femtovg` images are torn down while the `wgpu::Device` and `Canvas` are still alive.
    live: LiveTextureStore,
    textures: GpuTextureCache,
    ctx: GpuContext,
}

impl Drop for GpuRenderer {
    fn drop(&mut self) {
        self.live.clear_all(&mut self.ctx.canvas);
    }
}

impl std::fmt::Debug for GpuRenderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GpuRenderer").finish_non_exhaustive()
    }
}

impl GpuRenderer {
    /// Probes for a usable GPU adapter and initializes the hardware renderer, returning `None`
    /// if no compatible Vulkan/GLES adapter is available.
    pub fn try_new(
        wayland_display: Option<Box<dyn RawWaylandDisplayOwner>>,
        cache_max_bytes: usize,
        stale_age_frames: u64,
        memory_policy: GpuMemoryPolicy,
    ) -> Option<Self> {
        let ctx = GpuContext::new(wayland_display, memory_policy)?;
        Some(Self {
            live: LiveTextureStore::default(),
            textures: GpuTextureCache::with_limits(cache_max_bytes, stale_age_frames),
            ctx,
        })
    }

    #[must_use]
    pub fn supports_dmabuf_import(&self) -> bool {
        self.ctx.supports_dmabuf_import()
    }

    pub fn register_dmabuf_slots(
        &mut self,
        stream_id: u64,
        slots: Vec<(u32, DmabufBufferSpec)>,
    ) -> Result<()> {
        self.live
            .register_dmabuf_slots(&self.ctx.device, stream_id, slots)
    }

    pub fn drop_dmabuf_slots(&mut self, stream_id: u64) {
        self.live.drop_dmabuf_slots(stream_id);
    }

    pub fn present_dmabuf_slot(
        &mut self,
        stream_id: u64,
        slot_id: u32,
        asset_id: AssetId,
        params: DmabufPresentParams,
    ) -> Result<()> {
        self.live.present_dmabuf_slot(
            &self.ctx.device,
            &self.ctx.queue,
            &mut self.ctx.canvas,
            stream_id,
            slot_id,
            asset_id,
            params,
        )
    }

    pub fn sync_dynamic_rgba(
        &mut self,
        asset_id: AssetId,
        width: u32,
        height: u32,
        rgba: &[u8],
        damage: Option<BufferRect>,
        filter: ImageFilter,
    ) {
        self.live.sync_dynamic_rgba(
            &mut self.ctx.canvas,
            asset_id,
            live::DynamicRgbaUpload {
                width,
                height,
                rgba,
                damage,
                filter,
            },
        );
    }

    pub fn drop_live_texture(&mut self, asset_id: AssetId) {
        self.live.remove_asset(&mut self.ctx.canvas, asset_id);
    }

    pub fn drop_canvas_cache_for(&mut self, node_ids: &[NodeId]) {
        self.textures.drop_nodes(node_ids);
    }

    pub fn evict_asset(&mut self, asset_id: AssetId) {
        self.live.remove_asset(&mut self.ctx.canvas, asset_id);
        self.textures.evict_asset(&mut self.ctx.canvas, asset_id);
    }

    pub fn trim_memory(&mut self) {
        self.textures.trim(&mut self.ctx.canvas);
        self.ctx.trim_offscreen();
    }

    pub fn render_argb8888(
        &mut self,
        #[cfg(feature = "text")] text_engine: &mut TextEngine,
        dst: &mut [u8],
        buf_w: BufferPx,
        buf_h: BufferPx,
        scene: FrameScene<'_>,
    ) -> Result<()> {
        let w = buf_w.as_u32();
        let h = buf_h.as_u32();
        if w == 0 || h == 0 {
            return Ok(());
        }
        let expected = (w as usize)
            .checked_mul(h as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| Error::render("GPU offscreen destination size overflow"))?;
        if dst.len() < expected {
            return Err(Error::render(format!(
                "destination buffer too small: {} < {expected}",
                dst.len()
            )));
        }

        self.ctx
            .begin_frame(w, h, commands::to_femto_color(scene.background, 1.0));
        commands::encode_commands(
            &mut self.ctx.canvas,
            &mut self.textures,
            &mut self.live,
            #[cfg(feature = "text")]
            text_engine,
            scene,
        );
        self.ctx.flush_offscreen_pixels(w, h, dst)
    }

    pub fn present_wayland_surface(
        &mut self,
        #[cfg(feature = "text")] text_engine: &mut TextEngine,
        target: WaylandPresentTarget,
        scene: FrameScene<'_>,
        on_before_commit: &mut dyn FnMut(),
    ) -> Result<WaylandPresentOutcome> {
        let (buf_w, buf_h) = target.logical_size.to_buffer_ceil(scene.scale);
        let w = buf_w.as_u32();
        let h = buf_h.as_u32();
        if w == 0 || h == 0 {
            return Ok(if self.ctx.has_wayland_target(target.key) {
                WaylandPresentOutcome::Deferred
            } else {
                WaylandPresentOutcome::FallbackToShm
            });
        }
        if !self
            .ctx
            .ensure_wayland_target(target.surface, target.key, w, h)
        {
            return Ok(WaylandPresentOutcome::FallbackToShm);
        }
        let Some(frame) = self
            .ctx
            .acquire_surface_frame(target.surface, target.key, w, h)
        else {
            return Ok(WaylandPresentOutcome::Deferred);
        };
        self.ctx
            .begin_frame(w, h, commands::to_femto_color(scene.background, 1.0));
        commands::encode_commands(
            &mut self.ctx.canvas,
            &mut self.textures,
            &mut self.live,
            #[cfg(feature = "text")]
            text_engine,
            scene,
        );
        on_before_commit();
        self.ctx.present_acquired_frame(frame);
        Ok(WaylandPresentOutcome::Committed)
    }

    pub fn drop_surface_target(&mut self, key: RetainedSurfaceKey) {
        self.ctx.drop_surface(key);
    }
}

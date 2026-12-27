//! Unified runtime renderer owning one shared [`TextEngine`] (when `text` is enabled) and
//! dispatching between software (`tiny-skia`) and hardware GPU (`femtovg` + `wgpu`) backends.

use waywi_core::asset::{AssetId, ImageFilter};
use waywi_core::capabilities::Capability;
use waywi_core::capture::DmabufBufferSpec;
use waywi_core::display::RetainedSurfaceKey;
use waywi_core::error::{Error, Result};
#[cfg(not(feature = "text"))]
use waywi_core::geometry::LogicalPx;
use waywi_core::geometry::{BufferPx, BufferRect, LogicalSize, ScaleFactor};
use waywi_core::memory::MemoryConfig;
use waywi_core::raw_wayland::RawWaylandDisplayOwner;
use waywi_core::shared_str::SharedStr;
use waywi_ui::input::NodeId;
use waywi_ui::traits::{TextMeasureStyle, TextMeasurer};

use crate::backend::{
    DmabufPresentParams, FrameScene, RenderBackend, RendererPreference, WaylandPresentOutcome,
    WaylandPresentTarget,
};
#[cfg(feature = "renderer-gpu")]
use crate::gpu::GpuRenderer;
use crate::software::SoftwareRenderer;
#[cfg(feature = "text")]
use crate::text::TextEngine;

enum ActiveBackend {
    Software(Box<SoftwareRenderer>),
    #[cfg(feature = "renderer-gpu")]
    Gpu(Box<GpuRenderer>),
}

/// Unified runtime renderer dispatching to either GPU or CPU software rasterization.
pub struct ActiveRenderer {
    backend: ActiveBackend,
    #[cfg(feature = "text")]
    pub text_engine: TextEngine,
}

impl std::fmt::Debug for ActiveRenderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActiveRenderer")
            .field("is_gpu_active", &self.is_gpu_active())
            .finish_non_exhaustive()
    }
}

impl ActiveRenderer {
    /// Initializes an [`ActiveRenderer`] according to `pref`, optional owned Wayland display
    /// handle (for native GPU presentation), and `memory` budgets.
    pub fn from_preference(
        pref: RendererPreference,
        wayland_display: Option<Box<dyn RawWaylandDisplayOwner>>,
        memory: &MemoryConfig,
    ) -> Result<Self> {
        let make_software = || {
            ActiveBackend::Software(Box::new(SoftwareRenderer::with_limits(
                memory.software_scratch_max_bytes,
                memory.canvas_cache_max_bytes,
            )))
        };

        let backend = match pref {
            RendererPreference::Software => {
                if !cfg!(feature = "renderer-software") {
                    return Err(Error::unsupported_capability(Capability::SoftwareRenderer));
                }
                make_software()
            }
            #[cfg(feature = "renderer-gpu")]
            RendererPreference::Auto => {
                if let Some(gpu) = GpuRenderer::try_new(
                    wayland_display,
                    memory.gpu_cache_max_bytes,
                    memory.gpu_stale_frame_age,
                    memory.gpu_memory_policy,
                ) {
                    ActiveBackend::Gpu(Box::new(gpu))
                } else if cfg!(feature = "renderer-software") {
                    make_software()
                } else {
                    return Err(Error::unsupported_capability(Capability::SoftwareRenderer));
                }
            }
            #[cfg(not(feature = "renderer-gpu"))]
            RendererPreference::Auto => {
                drop(wayland_display);
                if !cfg!(feature = "renderer-software") {
                    return Err(Error::unsupported_capability(Capability::SoftwareRenderer));
                }
                make_software()
            }
            #[cfg(feature = "renderer-gpu")]
            RendererPreference::Gpu => {
                let gpu = GpuRenderer::try_new(
                    wayland_display,
                    memory.gpu_cache_max_bytes,
                    memory.gpu_stale_frame_age,
                    memory.gpu_memory_policy,
                )
                .ok_or(Error::unsupported_capability(Capability::GpuRenderer))?;
                ActiveBackend::Gpu(Box::new(gpu))
            }
            #[cfg(not(feature = "renderer-gpu"))]
            RendererPreference::Gpu => {
                drop(wayland_display);
                return Err(Error::unsupported_capability(Capability::GpuRenderer));
            }
        };

        Ok(Self {
            backend,
            #[cfg(feature = "text")]
            text_engine: TextEngine::with_config(
                memory.text_max_cached_buffers,
                memory.text_stale_frame_age,
                memory.load_system_fonts,
                memory.text_max_mapped_font_files,
            ),
        })
    }

    #[must_use]
    pub fn is_gpu_active(&self) -> bool {
        #[cfg(feature = "renderer-gpu")]
        {
            matches!(self.backend, ActiveBackend::Gpu(_))
        }
        #[cfg(not(feature = "renderer-gpu"))]
        {
            false
        }
    }
}

impl TextMeasurer for ActiveRenderer {
    fn measure_text(
        &mut self,
        content: &SharedStr,
        style: TextMeasureStyle<'_>,
        scale: ScaleFactor,
        frame_seq: u64,
    ) -> LogicalSize {
        RenderBackend::measure_text(self, content, style, scale, frame_seq)
    }

    fn drop_canvas_cache_for(&mut self, node_ids: &[NodeId]) {
        RenderBackend::drop_canvas_cache_for(self, node_ids);
    }
}

impl RenderBackend for ActiveRenderer {
    fn supports_dmabuf_import(&self) -> bool {
        #[cfg(feature = "renderer-gpu")]
        if let ActiveBackend::Gpu(r) = &self.backend {
            return r.supports_dmabuf_import();
        }
        false
    }

    fn register_dmabuf_slots(
        &mut self,
        stream_id: u64,
        slots: Vec<(u32, DmabufBufferSpec)>,
    ) -> Result<()> {
        #[cfg(feature = "renderer-gpu")]
        if let ActiveBackend::Gpu(r) = &mut self.backend {
            return r.register_dmabuf_slots(stream_id, slots);
        }
        let _unused = (stream_id, slots);
        Err(Error::render(
            "active renderer does not support DMA-BUF import",
        ))
    }

    fn drop_dmabuf_slots(&mut self, stream_id: u64) {
        #[cfg(feature = "renderer-gpu")]
        if let ActiveBackend::Gpu(r) = &mut self.backend {
            r.drop_dmabuf_slots(stream_id);
        }
        #[cfg(not(feature = "renderer-gpu"))]
        {
            let _unused = stream_id;
        }
    }

    fn present_dmabuf_slot(
        &mut self,
        stream_id: u64,
        slot_id: u32,
        asset_id: AssetId,
        params: DmabufPresentParams,
    ) -> Result<()> {
        #[cfg(feature = "renderer-gpu")]
        if let ActiveBackend::Gpu(r) = &mut self.backend {
            return r.present_dmabuf_slot(stream_id, slot_id, asset_id, params);
        }
        let _unused = (stream_id, slot_id, asset_id, params);
        Err(Error::render(
            "active renderer does not support DMA-BUF import",
        ))
    }

    fn sync_dynamic_rgba(
        &mut self,
        asset_id: AssetId,
        width: u32,
        height: u32,
        rgba: &[u8],
        damage: Option<BufferRect>,
        filter: ImageFilter,
    ) {
        #[cfg(feature = "renderer-gpu")]
        if let ActiveBackend::Gpu(r) = &mut self.backend {
            r.sync_dynamic_rgba(asset_id, width, height, rgba, damage, filter);
        }
        #[cfg(not(feature = "renderer-gpu"))]
        {
            let _unused = (asset_id, width, height, rgba, damage, filter);
        }
    }

    fn drop_live_texture(&mut self, asset_id: AssetId) {
        #[cfg(feature = "renderer-gpu")]
        if let ActiveBackend::Gpu(r) = &mut self.backend {
            r.drop_live_texture(asset_id);
        }
        #[cfg(not(feature = "renderer-gpu"))]
        {
            let _unused = asset_id;
        }
    }

    fn drop_canvas_cache_for(&mut self, node_ids: &[NodeId]) {
        match &mut self.backend {
            ActiveBackend::Software(r) => r.drop_canvas_cache_for(node_ids),
            #[cfg(feature = "renderer-gpu")]
            ActiveBackend::Gpu(r) => r.drop_canvas_cache_for(node_ids),
        }
    }

    fn evict_asset(&mut self, asset_id: AssetId) {
        #[cfg(feature = "renderer-gpu")]
        if let ActiveBackend::Gpu(r) = &mut self.backend {
            r.evict_asset(asset_id);
        }
        #[cfg(not(feature = "renderer-gpu"))]
        {
            let _unused = asset_id;
        }
    }

    fn trim_memory(&mut self) {
        match &mut self.backend {
            ActiveBackend::Software(r) => r.trim_memory(),
            #[cfg(feature = "renderer-gpu")]
            ActiveBackend::Gpu(r) => r.trim_memory(),
        }
        #[cfg(feature = "text")]
        self.text_engine.trim();
    }

    fn measure_text(
        &mut self,
        content: &SharedStr,
        style: TextMeasureStyle<'_>,
        scale: ScaleFactor,
        frame_seq: u64,
    ) -> LogicalSize {
        #[cfg(feature = "text")]
        {
            self.text_engine
                .measure_text(content, style, scale, frame_seq)
        }
        #[cfg(not(feature = "text"))]
        {
            let _unused = (
                style.line_height_multiplier,
                style.max_width,
                style.font,
                style.align,
                style.bounds_mode,
                style.overflow,
                style.max_lines,
                style.spans,
                scale,
                frame_seq,
            );
            let char_w = style.font_size.0 * 0.6;
            LogicalSize::new(
                LogicalPx((content.len() as f32 * char_w).ceil()),
                LogicalPx((style.font_size.0 * 1.25).ceil()),
            )
        }
    }

    fn render_argb8888(
        &mut self,
        dst_argb: &mut [u8],
        buf_w: BufferPx,
        buf_h: BufferPx,
        dirty_rects: &[BufferRect],
        scene: FrameScene<'_>,
    ) -> Result<()> {
        let res = match &mut self.backend {
            ActiveBackend::Software(r) => r.render_argb8888(
                #[cfg(feature = "text")]
                &mut self.text_engine,
                dst_argb,
                buf_w,
                buf_h,
                dirty_rects,
                scene,
            ),
            #[cfg(feature = "renderer-gpu")]
            ActiveBackend::Gpu(r) => r.render_argb8888(
                #[cfg(feature = "text")]
                &mut self.text_engine,
                dst_argb,
                buf_w,
                buf_h,
                scene,
            ),
        };
        #[cfg(feature = "text")]
        self.text_engine.finish_frame();
        res
    }

    fn present_wayland_surface(
        &mut self,
        target: WaylandPresentTarget,
        scene: FrameScene<'_>,
        on_before_commit: &mut dyn FnMut(),
    ) -> Result<WaylandPresentOutcome> {
        let res = match &mut self.backend {
            ActiveBackend::Software(_) => {
                let _unused = (target, scene, on_before_commit);
                Ok(WaylandPresentOutcome::FallbackToShm)
            }
            #[cfg(feature = "renderer-gpu")]
            ActiveBackend::Gpu(r) => r.present_wayland_surface(
                #[cfg(feature = "text")]
                &mut self.text_engine,
                target,
                scene,
                on_before_commit,
            ),
        };
        #[cfg(feature = "text")]
        if matches!(res, Ok(WaylandPresentOutcome::Committed)) {
            self.text_engine.finish_frame();
        }
        res
    }

    fn drop_surface_target(&mut self, key: RetainedSurfaceKey) {
        #[cfg(feature = "renderer-gpu")]
        if let ActiveBackend::Gpu(r) = &mut self.backend {
            r.drop_surface_target(key);
        }
        #[cfg(not(feature = "renderer-gpu"))]
        {
            let _unused = key;
        }
    }
}

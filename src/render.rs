//! Visual primitives, layout containers, procedural [`Canvas`], memoization, and
//! CPU/GPU rendering backends.

pub(crate) mod backend;
pub mod canvas;
pub mod elements;
#[cfg(feature = "renderer-gpu")]
pub(crate) mod gpu;
pub(crate) mod memo;
pub(crate) mod retained;
pub(crate) mod software;
pub mod style;

pub use backend::RendererPreference;
pub use canvas::{Canvas, Painter, PathBuilder, PathOp};
pub use elements::{Container, Element, column, row, stack};
pub use style::{
    Align, Border, BorderSides, BoxShadow, BoxShadows, BoxStyle, Color, CornerRadius, Dash, Fill,
    GradientStop, Justify, LineCap, LineJoin, LinearGradient, NormalizedPoint, Oklab,
    RadialGradient, StrokeStyle,
};

use wayland_client::Connection;

use crate::asset::AssetId;
use crate::capabilities::Capability;
use crate::display::RetainedSurfaceKey;
use crate::error::{Result, WaywiError};
#[cfg(not(feature = "text"))]
use crate::geometry::LogicalPx;
use crate::geometry::{BufferPx, BufferRect, LogicalSize, ScaleFactor};
use crate::input::NodeId;
use crate::memory::MemoryConfig;
#[cfg(feature = "text")]
use crate::text::TextEngine;
use crate::text::{SharedStr, TextMeasureStyle};

pub(crate) use backend::{FrameScene, RenderBackend, WaylandPresentOutcome, WaylandPresentTarget};
pub(crate) use elements::ElementKind;
#[cfg(feature = "renderer-gpu")]
pub(crate) use gpu::GpuRenderer;
pub(crate) use memo::{
    MemoStore, begin_surface_memo_check, enter_memo_scope, set_memo_surface_hash,
};
pub(crate) use retained::{
    CanvasDrawHandle, DrawCommand, RetainedNode, RetainedVisual, collect_draw_and_hit,
};
pub(crate) use software::SoftwareRenderer;

enum ActiveBackend {
    Software(Box<SoftwareRenderer>),
    #[cfg(feature = "renderer-gpu")]
    Gpu(Box<GpuRenderer>),
}

/// Unified runtime renderer owning one shared [`TextEngine`] and dispatching to either GPU or CPU.
pub(crate) struct ActiveRenderer {
    backend: ActiveBackend,
    #[cfg(feature = "text")]
    pub(crate) text_engine: TextEngine,
}

impl ActiveRenderer {
    pub(crate) fn from_preference(
        pref: RendererPreference,
        wayland_conn: Option<&Connection>,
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
                    return Err(WaywiError::UnsupportedCapability(
                        Capability::SoftwareRenderer,
                    ));
                }
                make_software()
            }
            #[cfg(feature = "renderer-gpu")]
            RendererPreference::Auto => {
                if let Some(gpu) = GpuRenderer::try_new(
                    wayland_conn,
                    memory.gpu_cache_max_bytes,
                    memory.gpu_stale_frame_age,
                    memory.gpu_memory_policy,
                ) {
                    ActiveBackend::Gpu(Box::new(gpu))
                } else if cfg!(feature = "renderer-software") {
                    make_software()
                } else {
                    return Err(WaywiError::UnsupportedCapability(
                        Capability::SoftwareRenderer,
                    ));
                }
            }
            #[cfg(not(feature = "renderer-gpu"))]
            RendererPreference::Auto => {
                let _ = wayland_conn;
                if !cfg!(feature = "renderer-software") {
                    return Err(WaywiError::UnsupportedCapability(
                        Capability::SoftwareRenderer,
                    ));
                }
                make_software()
            }
            #[cfg(feature = "renderer-gpu")]
            RendererPreference::Gpu => {
                let gpu = GpuRenderer::try_new(
                    wayland_conn,
                    memory.gpu_cache_max_bytes,
                    memory.gpu_stale_frame_age,
                    memory.gpu_memory_policy,
                )
                .ok_or(WaywiError::UnsupportedCapability(Capability::GpuRenderer))?;
                ActiveBackend::Gpu(Box::new(gpu))
            }
            #[cfg(not(feature = "renderer-gpu"))]
            RendererPreference::Gpu => {
                let _ = wayland_conn;
                return Err(WaywiError::UnsupportedCapability(Capability::GpuRenderer));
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

    pub(crate) fn is_gpu_active(&self) -> bool {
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

impl RenderBackend for ActiveRenderer {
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
        let _ = asset_id;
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
            let _ = (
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
        scene: backend::FrameScene<'_>,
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

    #[cfg_attr(not(feature = "renderer-gpu"), allow(unused_variables))]
    fn present_wayland_surface(
        &mut self,
        target: WaylandPresentTarget<'_>,
        scene: backend::FrameScene<'_>,
        on_before_commit: &mut dyn FnMut(),
    ) -> Result<WaylandPresentOutcome> {
        let res = match &mut self.backend {
            ActiveBackend::Software(_) => Ok(WaylandPresentOutcome::FallbackToShm),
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
        let _ = key;
    }
}

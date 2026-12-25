use std::collections::HashMap;
use std::fmt;

use waywi_core::capabilities::Capability;
use waywi_core::error::{Error as WaywiError, Result};
use waywi_core::geometry::{BufferPx, BufferRect};
use waywi_ui::input::NodeId;
use waywi_ui::reconcile::PaintPayload;

use crate::backend::FrameScene;
use crate::software::fast_path::PixelTarget;
use crate::software::raster::{TileRenderCtx, TileTarget};
#[cfg(feature = "text")]
use crate::text::TextEngine;

pub(crate) mod bitmap;
mod canvas_sink;
pub(crate) mod fast_path;
pub(crate) mod path;
pub(crate) mod raster;

/// Default upper bound retained on reusable software rasterization scratch buffers between frames.
const DEFAULT_SCRATCH_RETAIN_MAX_BYTES: usize = 512 * 1024;
const DEFAULT_CANVAS_CACHE_MAX_BYTES: usize = 8 * 1024 * 1024;
/// Consecutive frames where scratch buffers stay below `scratch_max_bytes` before shrinking
/// oversized allocations (prevents resize/realloc thrashing during animations).
const SCRATCH_SHRINK_HYSTERESIS_FRAMES: u32 = 60;

/// Cached rasterized `Canvas` output keyed by `(NodeId, cache_key, pixel_w, pixel_h)`.
pub(crate) struct CachedCanvasPixmap {
    pub(crate) cache_key: u64,
    pub(crate) width_px: u32,
    pub(crate) height_px: u32,
    pub(crate) last_used_frame: u64,
    pub(crate) rgba_pixels: Vec<u8>,
}

struct ClipStackEntry {
    rect: BufferRect,
    #[cfg(feature = "renderer-software")]
    mask: Option<tiny_skia::Mask>,
    has_non_rect: bool,
}

/// Software CPU renderer powered by `tiny-skia` + axis-aligned fast paths.
pub struct SoftwareRenderer {
    pub(crate) canvas_cache: HashMap<NodeId, CachedCanvasPixmap>,
    pub(crate) canvas_bytes: usize,
    pub(crate) canvas_max_bytes: usize,
    pub(crate) scratch_rgba: Vec<u8>,
    pub(crate) scratch_sprite_cell: Vec<u8>,
    pub(crate) scratch_canvas: Vec<u8>,
    pub(crate) scratch_max_bytes: usize,
    scratch_under_cap_streak: u32,
}

impl fmt::Debug for SoftwareRenderer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SoftwareRenderer")
            .field("canvas_cache_len", &self.canvas_cache.len())
            .field("canvas_bytes", &self.canvas_bytes)
            .field("canvas_max_bytes", &self.canvas_max_bytes)
            .field("scratch_max_bytes", &self.scratch_max_bytes)
            .finish_non_exhaustive()
    }
}

impl Default for SoftwareRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl SoftwareRenderer {
    /// Creates a software renderer with default scratch and canvas cache limits.
    #[must_use]
    pub fn new() -> Self {
        Self::with_limits(
            DEFAULT_SCRATCH_RETAIN_MAX_BYTES,
            DEFAULT_CANVAS_CACHE_MAX_BYTES,
        )
    }

    /// Creates a software renderer with explicit scratch and canvas cache byte limits.
    #[must_use]
    pub fn with_limits(scratch_max_bytes: usize, canvas_max_bytes: usize) -> Self {
        Self {
            canvas_cache: HashMap::new(),
            canvas_bytes: 0,
            canvas_max_bytes,
            scratch_rgba: Vec::new(),
            scratch_sprite_cell: Vec::new(),
            scratch_canvas: Vec::new(),
            scratch_max_bytes,
            scratch_under_cap_streak: 0,
        }
    }

    /// Evicts cached procedural canvas bitmaps for the specified UI nodes.
    pub fn drop_canvas_cache_for(&mut self, node_ids: &[NodeId]) {
        for id in node_ids {
            if let Some(old) = self.canvas_cache.remove(id) {
                self.canvas_bytes = self.canvas_bytes.saturating_sub(old.rgba_pixels.len());
            }
        }
    }

    /// Releases scratch buffers and cached procedural canvas pixmaps.
    pub fn trim_memory(&mut self) {
        self.scratch_rgba = Vec::new();
        self.scratch_sprite_cell = Vec::new();
        self.scratch_canvas = Vec::new();
        self.canvas_cache.clear();
        self.canvas_cache.shrink_to_fit();
        self.canvas_bytes = 0;
        self.scratch_under_cap_streak = 0;
    }

    fn shrink_scratch(&mut self, max_tile_bytes_this_frame: usize) {
        let cap = self.scratch_max_bytes;
        let any_oversized = self.scratch_rgba.capacity() > cap
            || self.scratch_sprite_cell.capacity() > cap
            || self.scratch_canvas.capacity() > cap;
        if !any_oversized || max_tile_bytes_this_frame > cap {
            self.scratch_under_cap_streak = 0;
            return;
        }
        self.scratch_under_cap_streak = self.scratch_under_cap_streak.saturating_add(1);
        if self.scratch_under_cap_streak < SCRATCH_SHRINK_HYSTERESIS_FRAMES {
            return;
        }
        self.scratch_under_cap_streak = 0;
        for buf in [
            &mut self.scratch_rgba,
            &mut self.scratch_sprite_cell,
            &mut self.scratch_canvas,
        ] {
            if buf.capacity() > cap {
                buf.clear();
                buf.shrink_to(cap);
            }
        }
    }

    /// Renders `scene` across `dirty_rects` into a `wl_shm` little-endian `Argb8888`
    /// (`[B, G, R, A]`) buffer.
    pub fn render_argb8888(
        &mut self,
        #[cfg(feature = "text")] text_engine: &mut TextEngine,
        dst_argb: &mut [u8],
        buf_w: BufferPx,
        buf_h: BufferPx,
        dirty_rects: &[BufferRect],
        scene: FrameScene<'_>,
    ) -> Result<()> {
        if !cfg!(feature = "renderer-software") {
            return Err(WaywiError::unsupported_capability(
                Capability::SoftwareRenderer,
            ));
        }
        let scale = scene.scale;
        let background = scene.background;
        let commands = scene.commands;
        let assets = scene.assets;
        let frame_seq = scene.frame_seq;

        let w_u32 = buf_w.as_u32();
        let h_u32 = buf_h.as_u32();
        if w_u32 == 0 || h_u32 == 0 {
            return Ok(());
        }
        let expected = (w_u32 as usize) * (h_u32 as usize) * 4;
        if dst_argb.len() < expected {
            return Err(WaywiError::render(format!(
                "destination buffer too small: {} < {expected}",
                dst_argb.len()
            )));
        }

        let full_rect = BufferRect {
            x: 0,
            y: 0,
            width: buf_w.0,
            height: buf_h.0,
        };
        let regions: &[BufferRect] = if dirty_rects.is_empty() {
            std::slice::from_ref(&full_rect)
        } else {
            dirty_rects
        };

        // When multiple dirty rects are present, pre-rasterize any uncached `Canvas` once per
        // frame so `Canvas::draw` is never invoked repeatedly across overlapping tiles.
        let mut frame_uncached_canvases: HashMap<NodeId, (u32, u32, Vec<u8>)> = HashMap::new();
        if regions.len() > 1 {
            let scale_f = scale.as_f32();
            for cmd in commands {
                if let PaintPayload::Canvas {
                    cache_key: None,
                    draw,
                } = &cmd.payload
                {
                    let cmd_buf = cmd.world_bounds.to_buffer_rect(scale, buf_w, buf_h);
                    let intersects = regions.iter().any(|r| {
                        r.intersect(full_rect)
                            .is_some_and(|c| cmd_buf.intersect(c).is_some())
                    });
                    if !intersects || frame_uncached_canvases.contains_key(&cmd.node_id) {
                        continue;
                    }
                    let px_w = cmd.local_rect.width.to_buffer_ceil(scale).as_u32().max(1);
                    let px_h = cmd.local_rect.height.to_buffer_ceil(scale).as_u32().max(1);
                    let needed = (px_w as usize) * (px_h as usize) * 4;
                    let mut buf = vec![0u8; needed];
                    let logical_size = waywi_core::geometry::LogicalSize::new(
                        cmd.local_rect.width,
                        cmd.local_rect.height,
                    );
                    let mut sink = canvas_sink::SoftwareCanvasSink::new(
                        logical_size,
                        scale_f,
                        &mut buf,
                        px_w,
                        px_h,
                    );
                    let mut painter = waywi_ui::canvas::Painter::new(logical_size, &mut sink);
                    draw.draw(&mut painter);
                    frame_uncached_canvases.insert(cmd.node_id, (px_w, px_h, buf));
                }
            }
        }

        let mut max_tile_bytes = 0usize;
        for &dirty in regions {
            let Some(clipped) = dirty.intersect(full_rect) else {
                continue;
            };
            if clipped.is_empty() {
                continue;
            }
            let rw = clipped.width as u32;
            let rh = clipped.height as u32;
            let needed = (rw as usize) * (rh as usize) * 4;
            max_tile_bytes = max_tile_bytes.max(needed);
            let mut scratch = std::mem::take(&mut self.scratch_rgba);
            if scratch.len() < needed {
                scratch.resize(needed, 0);
            }
            {
                let tile_rgba = &mut scratch[..needed];

                let bg_pm = background.to_premultiplied_rgba();
                if bg_pm == [0, 0, 0, 0] {
                    tile_rgba.fill(0);
                } else {
                    for px in tile_rgba.as_chunks_mut::<4>().0 {
                        px.copy_from_slice(&bg_pm);
                    }
                }

                let tile_local_clip = BufferRect {
                    x: 0,
                    y: 0,
                    width: rw as i32,
                    height: rh as i32,
                };

                let mut clip_stack: Vec<ClipStackEntry> = Vec::new();
                for cmd in commands {
                    let cmd_buf = cmd.world_bounds.to_buffer_rect(scale, buf_w, buf_h);
                    if cmd_buf.intersect(clipped).is_none()
                        && !matches!(
                            cmd.payload,
                            PaintPayload::ClipPush { .. } | PaintPayload::ClipPop
                        )
                    {
                        continue;
                    }
                    match &cmd.payload {
                        PaintPayload::ClipPush { corner_radius } => {
                            let c = cmd_buf.intersect(clipped).unwrap_or(BufferRect::default());
                            let shifted = BufferRect {
                                x: c.x - clipped.x,
                                y: c.y - clipped.y,
                                width: c.width,
                                height: c.height,
                            };
                            let prev_rect = clip_stack.last().map_or(tile_local_clip, |e| e.rect);
                            let prev_non_rect = clip_stack.last().is_some_and(|e| e.has_non_rect);
                            let next_rect = prev_rect.intersect(shifted).unwrap_or_default();
                            let is_non_rect = prev_non_rect
                                || !corner_radius.is_zero()
                                || !cmd.affine.is_axis_aligned_unscaled();
                            #[cfg(feature = "renderer-software")]
                            let mask = if next_rect.is_empty() {
                                None
                            } else {
                                let parent_mask = clip_stack.last().and_then(|e| e.mask.as_ref());
                                path::build_pushed_clip_mask(
                                    &path::ClipMaskParams {
                                        tile_w: rw,
                                        tile_h: rh,
                                        origin_x: clipped.x,
                                        origin_y: clipped.y,
                                        rect: cmd.local_rect,
                                        corner_radius: *corner_radius,
                                        affine: cmd.affine,
                                        scale_f: scale.as_f32(),
                                        intersected_rect: next_rect,
                                    },
                                    parent_mask,
                                )
                            };
                            clip_stack.push(ClipStackEntry {
                                rect: next_rect,
                                #[cfg(feature = "renderer-software")]
                                mask,
                                has_non_rect: is_non_rect,
                            });
                        }
                        PaintPayload::ClipPop => {
                            clip_stack.pop();
                        }
                        _ => {
                            let (active_clip, active_non_rect) = clip_stack
                                .last()
                                .map_or((tile_local_clip, false), |e| (e.rect, e.has_non_rect));
                            if active_clip.is_empty() {
                                continue;
                            }
                            #[cfg(feature = "renderer-software")]
                            let active_mask = clip_stack.last().and_then(|e| e.mask.as_ref());
                            let mut tile = TileTarget {
                                pixels: PixelTarget {
                                    dst: tile_rgba,
                                    width: rw,
                                    height: rh,
                                    clip: active_clip,
                                },
                                origin_x: clipped.x,
                                origin_y: clipped.y,
                                #[cfg(feature = "renderer-software")]
                                clip_mask: active_mask,
                                has_non_rect_clip: active_non_rect,
                            };
                            let ctx = TileRenderCtx {
                                scale,
                                assets,
                                frame_seq,
                                frame_uncached_canvases: &frame_uncached_canvases,
                            };
                            self.render_command_into_tile(
                                &mut tile,
                                #[cfg(feature = "text")]
                                text_engine,
                                cmd,
                                &ctx,
                            );
                        }
                    }
                }
            }
            self.scratch_rgba = scratch;
            let tile_rgba = &self.scratch_rgba[..needed];

            // Copy & swizzle RGBA -> BGRA (`wl_shm::Format::Argb8888`) for the dirty tile only.
            for row in 0..(rh as usize) {
                let src_off = row * (rw as usize) * 4;
                let dst_y = (clipped.y as usize) + row;
                let dst_off = (dst_y * (w_u32 as usize) + (clipped.x as usize)) * 4;
                let src_row = &tile_rgba[src_off..src_off + (rw as usize) * 4];
                let dst_row = &mut dst_argb[dst_off..dst_off + (rw as usize) * 4];
                for (s, d) in src_row
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst_row.as_chunks_mut::<4>().0)
                {
                    d[0] = s[2];
                    d[1] = s[1];
                    d[2] = s[0];
                    d[3] = s[3];
                }
            }
        }

        self.shrink_scratch(max_tile_bytes);

        Ok(())
    }
}

#[cfg(all(test, feature = "renderer-software"))]
mod tests {
    use super::*;
    use crate::asset::AssetCache;
    use waywi_core::color::Color;
    use waywi_core::geometry::ScaleFactor;

    #[test]
    fn software_scratch_buffer_shrinks_after_large_fullscreen_tile() {
        let mut renderer = SoftwareRenderer::new();
        #[cfg(feature = "text")]
        let mut text_engine = TextEngine::with_config(64, 60, false, 32);
        let assets = AssetCache::new();
        // 1920x400 RGBA = ~3.07 MiB (> configured retain cap).
        let (w, h) = (1920_i32, 400_i32);
        let mut dst = vec![0u8; (w as usize) * (h as usize) * 4];
        renderer
            .render_argb8888(
                #[cfg(feature = "text")]
                &mut text_engine,
                &mut dst,
                BufferPx(w),
                BufferPx(h),
                &[],
                FrameScene {
                    scale: ScaleFactor::ONE,
                    background: Color::BLACK,
                    commands: &[],
                    assets: &assets,
                    frame_seq: 1,
                },
            )
            .unwrap();
        // Hysteresis retains the oversized scratch buffer across immediate follow-up frames so
        // animations don't thrash allocator capacity.
        assert!(renderer.scratch_rgba.capacity() > DEFAULT_SCRATCH_RETAIN_MAX_BYTES);

        // After `SCRATCH_SHRINK_HYSTERESIS_FRAMES` consecutive small tiles, scratch shrinks below cap.
        let small_dirty = [BufferRect {
            x: 0,
            y: 0,
            width: 32,
            height: 32,
        }];
        for frame in 2..=(u64::from(SCRATCH_SHRINK_HYSTERESIS_FRAMES) + 1) {
            renderer
                .render_argb8888(
                    #[cfg(feature = "text")]
                    &mut text_engine,
                    &mut dst,
                    BufferPx(w),
                    BufferPx(h),
                    &small_dirty,
                    FrameScene {
                        scale: ScaleFactor::ONE,
                        background: Color::BLACK,
                        commands: &[],
                        assets: &assets,
                        frame_seq: frame,
                    },
                )
                .unwrap();
        }
        assert!(
            renderer.scratch_rgba.capacity() <= DEFAULT_SCRATCH_RETAIN_MAX_BYTES,
            "expected scratch_rgba capacity <= {DEFAULT_SCRATCH_RETAIN_MAX_BYTES}, got {}",
            renderer.scratch_rgba.capacity()
        );
    }
}

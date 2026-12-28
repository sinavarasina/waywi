//! Tile-level command rasterizer for [`SoftwareRenderer`].

use std::collections::HashMap;

use crate::asset::AssetCache;
#[cfg(feature = "renderer-software")]
use crate::border::{
    BorderFillRule, BorderPathSink, BorderRenderTarget, BorderStrokeTarget,
    emit_box_border_centerlines, emit_box_borders, emit_box_outline, sanitize_dash_intervals,
};
use crate::software::bitmap::{BitmapPaintOpts, draw_bitmap_region};
use crate::software::fast_path::{BlitSource, PixelTarget, fast_fill_rect_rgba};
#[cfg(feature = "renderer-software")]
use crate::software::path::{
    ShadowDrawParams, build_rounded_rect_path, build_skia_fill_paint, draw_skia_box_shadow,
};
use crate::software::{CachedCanvasPixmap, SoftwareRenderer};
use waywi_core::asset::{ImageFilter, ImageFit};
use waywi_core::geometry::{LogicalSize, ScaleFactor};
use waywi_ui::canvas::Painter;
use waywi_ui::input::NodeId;
use waywi_ui::reconcile::{DrawCommand, PaintPayload};
use waywi_ui::style::{CornerRadius, Fill};

#[cfg(feature = "text")]
use crate::text::TextEngine;

pub(super) struct TileTarget<'a> {
    pub(super) pixels: PixelTarget<'a>,
    pub(super) origin_x: i32,
    pub(super) origin_y: i32,
    #[cfg(feature = "renderer-software")]
    pub(super) clip_mask: Option<&'a tiny_skia::Mask>,
    pub(super) has_non_rect_clip: bool,
}

pub(super) struct TileRenderCtx<'a> {
    pub(super) scale: ScaleFactor,
    pub(super) assets: &'a AssetCache,
    pub(super) frame_seq: u64,
    pub(super) frame_uncached_canvases: &'a HashMap<NodeId, (u32, u32, Vec<u8>)>,
}

impl SoftwareRenderer {
    pub(super) fn render_command_into_tile(
        &mut self,
        tile: &mut TileTarget<'_>,
        #[cfg(feature = "text")] text_engine: &mut TextEngine,
        cmd: &DrawCommand,
        ctx: &TileRenderCtx<'_>,
    ) {
        let scale = ctx.scale;
        let assets = ctx.assets;
        let frame_seq = ctx.frame_seq;
        let frame_uncached_canvases = ctx.frame_uncached_canvases;
        let scale_f = scale.as_f32();
        let axis_aligned = cmd.affine.is_axis_aligned_unscaled();

        match &cmd.payload {
            PaintPayload::Box(style) => {
                if let Fill::Solid(solid) = &style.fill
                    && axis_aligned
                    && !tile.has_non_rect_clip
                    && style.corner_radius.is_zero()
                    && !style.border.is_visible()
                    && !style.shadows.is_visible()
                    && style.outline().is_none_or(|o| !o.is_visible())
                {
                    let eff_fill = solid.with_opacity(cmd.opacity);
                    let x = (cmd.local_rect.x.0 + cmd.affine.tx) * scale_f - tile.origin_x as f32;
                    let y = (cmd.local_rect.y.0 + cmd.affine.ty) * scale_f - tile.origin_y as f32;
                    let w = cmd.local_rect.width.0 * scale_f;
                    let h = cmd.local_rect.height.0 * scale_f;
                    fast_fill_rect_rgba(&mut tile.pixels, x, y, w, h, eff_fill);
                } else {
                    #[cfg(feature = "renderer-software")]
                    if let Some(mut pixmap) = tiny_skia::PixmapMut::from_bytes(
                        tile.pixels.dst,
                        tile.pixels.width,
                        tile.pixels.height,
                    ) {
                        let skia_transform = tiny_skia::Transform::from_row(
                            cmd.affine.a,
                            cmd.affine.b,
                            cmd.affine.c,
                            cmd.affine.d,
                            cmd.affine.tx * scale_f - tile.origin_x as f32,
                            cmd.affine.ty * scale_f - tile.origin_y as f32,
                        );
                        let mask_ref = tile.clip_mask;

                        for sh in style.shadows.as_slice() {
                            if !sh.inset && sh.is_visible() {
                                draw_skia_box_shadow(
                                    &mut pixmap,
                                    &ShadowDrawParams {
                                        rect: cmd.local_rect,
                                        corner_radius: style.corner_radius,
                                        shadow: *sh,
                                        scale: scale_f,
                                        opacity: cmd.opacity,
                                        transform: skia_transform,
                                    },
                                    mask_ref,
                                );
                            }
                        }

                        let fill_paint = if style.fill.is_visible() {
                            build_skia_fill_paint(&style.fill, cmd.local_rect, scale_f, cmd.opacity)
                        } else {
                            None
                        };
                        if let Some(paint) = fill_paint
                            && let Some(path) = build_rounded_rect_path(
                                cmd.local_rect,
                                style.corner_radius,
                                scale_f,
                            )
                        {
                            pixmap.fill_path(
                                &path,
                                &paint,
                                tiny_skia::FillRule::Winding,
                                skia_transform,
                                mask_ref,
                            );
                        }

                        for sh in style.shadows.as_slice() {
                            if sh.inset && sh.is_visible() {
                                draw_skia_box_shadow(
                                    &mut pixmap,
                                    &ShadowDrawParams {
                                        rect: cmd.local_rect,
                                        corner_radius: style.corner_radius,
                                        shadow: *sh,
                                        scale: scale_f,
                                        opacity: cmd.opacity,
                                        transform: skia_transform,
                                    },
                                    mask_ref,
                                );
                            }
                        }

                        let has_outline = style.outline().is_some_and(|o| o.is_visible());
                        if style.border.is_visible() || has_outline {
                            struct SkiaBorderTarget<'a, 'b> {
                                pixmap: &'a mut tiny_skia::PixmapMut<'b>,
                                scale: f32,
                                transform: tiny_skia::Transform,
                                mask: Option<&'a tiny_skia::Mask>,
                                pb: tiny_skia::PathBuilder,
                            }

                            impl BorderPathSink for SkiaBorderTarget<'_, '_> {
                                fn move_to(&mut self, x: f32, y: f32) {
                                    self.pb.move_to(x * self.scale, y * self.scale);
                                }

                                fn line_to(&mut self, x: f32, y: f32) {
                                    self.pb.line_to(x * self.scale, y * self.scale);
                                }

                                fn cubic_to(
                                    &mut self,
                                    cx1: f32,
                                    cy1: f32,
                                    cx2: f32,
                                    cy2: f32,
                                    x: f32,
                                    y: f32,
                                ) {
                                    self.pb.cubic_to(
                                        cx1 * self.scale,
                                        cy1 * self.scale,
                                        cx2 * self.scale,
                                        cy2 * self.scale,
                                        x * self.scale,
                                        y * self.scale,
                                    );
                                }

                                fn close(&mut self) {
                                    self.pb.close();
                                }
                            }

                            impl BorderRenderTarget for SkiaBorderTarget<'_, '_> {
                                fn begin_path(&mut self) {
                                    self.pb = tiny_skia::PathBuilder::new();
                                }

                                fn fill(
                                    &mut self,
                                    color: waywi_core::color::Color,
                                    rule: BorderFillRule,
                                ) {
                                    let pb = std::mem::replace(
                                        &mut self.pb,
                                        tiny_skia::PathBuilder::new(),
                                    );
                                    if let Some(path) = pb.finish() {
                                        let mut paint = tiny_skia::Paint::default();
                                        paint.set_color_rgba8(color.r, color.g, color.b, color.a);
                                        paint.anti_alias = true;
                                        let fill_rule = match rule {
                                            BorderFillRule::Winding => tiny_skia::FillRule::Winding,
                                            BorderFillRule::EvenOdd => tiny_skia::FillRule::EvenOdd,
                                        };
                                        self.pixmap.fill_path(
                                            &path,
                                            &paint,
                                            fill_rule,
                                            self.transform,
                                            self.mask,
                                        );
                                    }
                                }
                            }

                            if style.border.is_visible() {
                                if let Some(dash) = style.border_dash()
                                    && let Some((intervals, dash_offset)) =
                                        sanitize_dash_intervals(dash, scale_f)
                                {
                                    struct SkiaDashedBorderTarget<'a, 'b> {
                                        pixmap: &'a mut tiny_skia::PixmapMut<'b>,
                                        scale: f32,
                                        transform: tiny_skia::Transform,
                                        mask: Option<&'a tiny_skia::Mask>,
                                        intervals: Vec<f32>,
                                        dash_offset: f32,
                                        pb: tiny_skia::PathBuilder,
                                    }

                                    impl BorderPathSink for SkiaDashedBorderTarget<'_, '_> {
                                        fn move_to(&mut self, x: f32, y: f32) {
                                            self.pb.move_to(x * self.scale, y * self.scale);
                                        }

                                        fn line_to(&mut self, x: f32, y: f32) {
                                            self.pb.line_to(x * self.scale, y * self.scale);
                                        }

                                        fn cubic_to(
                                            &mut self,
                                            cx1: f32,
                                            cy1: f32,
                                            cx2: f32,
                                            cy2: f32,
                                            x: f32,
                                            y: f32,
                                        ) {
                                            self.pb.cubic_to(
                                                cx1 * self.scale,
                                                cy1 * self.scale,
                                                cx2 * self.scale,
                                                cy2 * self.scale,
                                                x * self.scale,
                                                y * self.scale,
                                            );
                                        }

                                        fn close(&mut self) {
                                            self.pb.close();
                                        }
                                    }

                                    impl BorderStrokeTarget for SkiaDashedBorderTarget<'_, '_> {
                                        fn begin_path(&mut self) {
                                            self.pb = tiny_skia::PathBuilder::new();
                                        }

                                        fn stroke(
                                            &mut self,
                                            width: f32,
                                            color: waywi_core::color::Color,
                                        ) {
                                            let pb = std::mem::replace(
                                                &mut self.pb,
                                                tiny_skia::PathBuilder::new(),
                                            );
                                            if let Some(path) = pb.finish() {
                                                let mut paint = tiny_skia::Paint::default();
                                                paint.set_color_rgba8(
                                                    color.r, color.g, color.b, color.a,
                                                );
                                                paint.anti_alias = true;
                                                let stroke = tiny_skia::Stroke {
                                                    width: (width * self.scale).max(0.5),
                                                    dash: tiny_skia::StrokeDash::new(
                                                        self.intervals.clone(),
                                                        self.dash_offset,
                                                    ),
                                                    ..Default::default()
                                                };
                                                self.pixmap.stroke_path(
                                                    &path,
                                                    &paint,
                                                    &stroke,
                                                    self.transform,
                                                    self.mask,
                                                );
                                            }
                                        }
                                    }

                                    let mut dashed_target = SkiaDashedBorderTarget {
                                        pixmap: &mut pixmap,
                                        scale: scale_f,
                                        transform: skia_transform,
                                        mask: mask_ref,
                                        intervals,
                                        dash_offset,
                                        pb: tiny_skia::PathBuilder::new(),
                                    };
                                    emit_box_border_centerlines(
                                        cmd.local_rect,
                                        style.corner_radius,
                                        &style.border,
                                        cmd.opacity,
                                        &mut dashed_target,
                                    );
                                } else {
                                    let mut border_target = SkiaBorderTarget {
                                        pixmap: &mut pixmap,
                                        scale: scale_f,
                                        transform: skia_transform,
                                        mask: mask_ref,
                                        pb: tiny_skia::PathBuilder::new(),
                                    };
                                    emit_box_borders(
                                        cmd.local_rect,
                                        style.corner_radius,
                                        &style.border,
                                        cmd.opacity,
                                        &mut border_target,
                                    );
                                }
                            }

                            if let Some(outline) = style.outline()
                                && outline.is_visible()
                            {
                                let mut outline_target = SkiaBorderTarget {
                                    pixmap: &mut pixmap,
                                    scale: scale_f,
                                    transform: skia_transform,
                                    mask: mask_ref,
                                    pb: tiny_skia::PathBuilder::new(),
                                };
                                emit_box_outline(
                                    cmd.local_rect,
                                    style.corner_radius,
                                    outline,
                                    cmd.opacity,
                                    &mut outline_target,
                                );
                            }
                        }
                    }
                }
            }
            PaintPayload::Text {
                content,
                spans,
                font_size,
                line_height_multiplier,
                color,
                font,
                align,
                bounds_mode,
                overflow,
                max_lines,
                wrap_to_width,
                underline,
                strikethrough,
                letter_spacing,
                shadow,
            } => {
                #[cfg(feature = "text")]
                {
                    let ox = cmd.local_rect.x.0 + cmd.affine.tx - (tile.origin_x as f32 / scale_f);
                    let oy = cmd.local_rect.y.0 + cmd.affine.ty - (tile.origin_y as f32 / scale_f);
                    let max_width = (cmd.local_rect.width.0 > 0.0).then_some(cmd.local_rect.width);
                    let mut text_target = crate::text::engine::TextRasterTarget {
                        dst: tile.pixels.dst,
                        width: tile.pixels.width,
                        height: tile.pixels.height,
                        clip: tile.pixels.clip,
                    };
                    let params = crate::text::engine::TextDrawParams {
                        content,
                        style: waywi_ui::traits::TextMeasureStyle {
                            font_size: *font_size,
                            line_height_multiplier: *line_height_multiplier,
                            max_width,
                            font,
                            align: *align,
                            bounds_mode: *bounds_mode,
                            overflow: *overflow,
                            max_lines: max_lines.map(std::num::NonZeroUsize::get),
                            spans: spans.as_deref(),
                            underline: *underline,
                            strikethrough: *strikethrough,
                            letter_spacing: *letter_spacing,
                        },
                        wrap_to_width: *wrap_to_width,
                        scale,
                        shadow: *shadow,
                    };
                    text_engine.draw_text_premultiplied_rgba(
                        &mut text_target,
                        (ox, oy),
                        params,
                        *color,
                        cmd.opacity,
                        frame_seq,
                    );
                }
                #[cfg(not(feature = "text"))]
                {
                    // Text rasterization is disabled when the `text` feature is off.
                    let _unused = (
                        content,
                        spans,
                        font_size,
                        line_height_multiplier,
                        color,
                        font,
                        align,
                        bounds_mode,
                        overflow,
                        max_lines,
                        wrap_to_width,
                        underline,
                        strikethrough,
                        letter_spacing,
                        shadow,
                        frame_seq,
                    );
                }
            }
            PaintPayload::Image {
                asset,
                fit,
                filter,
                source_rect,
                tint,
                corner_radius,
                ..
            } => {
                let Some(decoded) = assets.get(asset.id) else {
                    return;
                };
                let src_rect = source_rect.map_or(
                    (0, 0, decoded.width, decoded.height),
                    waywi_ui::image::SourceRect::as_tuple,
                );
                draw_bitmap_region(
                    tile,
                    scale_f,
                    cmd,
                    &BlitSource {
                        pixels: &decoded.pixels,
                        full_w: decoded.width,
                        full_h: decoded.height,
                        src_rect,
                    },
                    BitmapPaintOpts {
                        fit: *fit,
                        filter: *filter,
                        tint: *tint,
                        corner_radius: *corner_radius,
                    },
                    &mut self.scratch_sprite_cell,
                );
            }
            PaintPayload::Canvas { cache_key, draw } => {
                let px_w = cmd.local_rect.width.to_buffer_ceil(scale).as_u32().max(1);
                let px_h = cmd.local_rect.height.to_buffer_ceil(scale).as_u32().max(1);
                let needed = (px_w as usize) * (px_h as usize) * 4;

                let Some(cache_key) = *cache_key else {
                    if let Some((pre_w, pre_h, pre_pixels)) =
                        frame_uncached_canvases.get(&cmd.node_id)
                    {
                        draw_bitmap_region(
                            tile,
                            scale_f,
                            cmd,
                            &BlitSource {
                                pixels: pre_pixels,
                                full_w: *pre_w,
                                full_h: *pre_h,
                                src_rect: (0, 0, *pre_w, *pre_h),
                            },
                            BitmapPaintOpts {
                                fit: ImageFit::Fill,
                                filter: ImageFilter::Bilinear,
                                tint: None,
                                corner_radius: CornerRadius::ZERO,
                            },
                            &mut self.scratch_sprite_cell,
                        );
                        return;
                    }
                    let mut scratch = std::mem::take(&mut self.scratch_canvas);
                    scratch.resize(needed, 0);
                    scratch[..needed].fill(0);
                    {
                        let logical_size =
                            LogicalSize::new(cmd.local_rect.width, cmd.local_rect.height);
                        let mut sink = super::canvas_sink::SoftwareCanvasSink::new(
                            logical_size,
                            scale_f,
                            &mut scratch[..needed],
                            px_w,
                            px_h,
                        );
                        let mut painter = Painter::new(logical_size, &mut sink);
                        draw.draw(&mut painter);
                    }
                    draw_bitmap_region(
                        tile,
                        scale_f,
                        cmd,
                        &BlitSource {
                            pixels: &scratch[..needed],
                            full_w: px_w,
                            full_h: px_h,
                            src_rect: (0, 0, px_w, px_h),
                        },
                        BitmapPaintOpts {
                            fit: ImageFit::Fill,
                            filter: ImageFilter::Bilinear,
                            tint: None,
                            corner_radius: CornerRadius::ZERO,
                        },
                        &mut self.scratch_sprite_cell,
                    );
                    self.scratch_canvas = scratch;
                    return;
                };

                let cache_hit = self.canvas_cache.get(&cmd.node_id).is_some_and(|c| {
                    c.cache_key == cache_key && c.width_px == px_w && c.height_px == px_h
                });
                if !cache_hit {
                    if let Some(prev) = self.canvas_cache.remove(&cmd.node_id) {
                        self.canvas_bytes =
                            self.canvas_bytes.saturating_sub(prev.rgba_pixels.len());
                    }
                    while self.canvas_bytes.saturating_add(needed) > self.canvas_max_bytes {
                        let Some(oldest) = self
                            .canvas_cache
                            .iter()
                            .min_by_key(|(_, v)| v.last_used_frame)
                            .map(|(&k, _)| k)
                        else {
                            break;
                        };
                        if let Some(old) = self.canvas_cache.remove(&oldest) {
                            self.canvas_bytes =
                                self.canvas_bytes.saturating_sub(old.rgba_pixels.len());
                        }
                    }

                    let mut buf = vec![0u8; needed];
                    {
                        let logical_size =
                            LogicalSize::new(cmd.local_rect.width, cmd.local_rect.height);
                        let mut sink = super::canvas_sink::SoftwareCanvasSink::new(
                            logical_size,
                            scale_f,
                            &mut buf,
                            px_w,
                            px_h,
                        );
                        let mut painter = Painter::new(logical_size, &mut sink);
                        draw.draw(&mut painter);
                    }

                    self.canvas_bytes = self.canvas_bytes.saturating_add(buf.len());
                    self.canvas_cache.insert(
                        cmd.node_id,
                        CachedCanvasPixmap {
                            cache_key,
                            width_px: px_w,
                            height_px: px_h,
                            last_used_frame: frame_seq,
                            rgba_pixels: buf,
                        },
                    );
                }

                if let Some(cached) = self.canvas_cache.get_mut(&cmd.node_id) {
                    cached.last_used_frame = frame_seq;
                    draw_bitmap_region(
                        tile,
                        scale_f,
                        cmd,
                        &BlitSource {
                            pixels: &cached.rgba_pixels,
                            full_w: px_w,
                            full_h: px_h,
                            src_rect: (0, 0, px_w, px_h),
                        },
                        BitmapPaintOpts {
                            fit: ImageFit::Fill,
                            filter: ImageFilter::Bilinear,
                            tint: None,
                            corner_radius: CornerRadius::ZERO,
                        },
                        &mut self.scratch_sprite_cell,
                    );
                }
            }
            PaintPayload::ClipPush { .. } | PaintPayload::ClipPop => {}
        }
    }
}

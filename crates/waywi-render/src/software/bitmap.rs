//! Premultiplied bitmap/sprite/canvas blitting for [`SoftwareRenderer`].

use crate::software::fast_path::{BlitSource, fast_blit_premultiplied_1to1};
#[cfg(feature = "renderer-software")]
use crate::software::path::{ClipMaskParams, build_pushed_clip_mask};
use crate::software::raster::TileTarget;
use waywi_core::asset::{ImageFilter, ImageFit};
use waywi_core::color::Color;
use waywi_core::geometry::BufferRect;
use waywi_ui::reconcile::DrawCommand;
use waywi_ui::style::CornerRadius;

#[cfg(feature = "renderer-software")]
#[inline]
const fn div255(v: u32) -> u32 {
    let t = v + 128;
    (t + (t >> 8)) >> 8
}

/// Paint parameters for bitmap/image/sprite/canvas blitting in `SoftwareRenderer`.
#[derive(Clone, Copy)]
pub(super) struct BitmapPaintOpts {
    pub(super) fit: ImageFit,
    pub(super) filter: ImageFilter,
    pub(super) tint: Option<Color>,
    pub(super) corner_radius: CornerRadius,
}

pub(super) fn draw_bitmap_region(
    tile: &mut TileTarget<'_>,
    scale_f: f32,
    cmd: &DrawCommand,
    src: &BlitSource<'_>,
    opts: BitmapPaintOpts,
    scratch_cell: &mut Vec<u8>,
) {
    let fit = opts.fit;
    let filter = opts.filter;
    let tint = opts.tint;
    let corner_radius = opts.corner_radius;
    #[cfg(not(feature = "renderer-software"))]
    // Filtered / scaled / tinted fallback path is only compiled with `renderer-software`.
    let _unused = (filter, tint, corner_radius, scratch_cell);

    let (_, _, sw, sh) = src.src_rect;
    if sw == 0
        || sh == 0
        || src.full_w == 0
        || src.full_h == 0
        || cmd.local_rect.width.0 <= 0.0
        || cmd.local_rect.height.0 <= 0.0
    {
        return;
    }
    if tint.is_some_and(|t| t.a == 0) {
        return;
    }
    let effective_tint = tint.filter(|&t| t != Color::WHITE);
    let has_rounded_corners = !corner_radius.is_zero();

    // Resolve destination rect in element-local logical coordinates before applying `cmd.affine`
    // so arbitrary scaling, horizontal/vertical flips, and rotations map accurately around pivot.
    let (dx, dy, dw, dh) = fit.resolve_rect(
        cmd.local_rect.x.0,
        cmd.local_rect.y.0,
        cmd.local_rect.width.0.max(0.0),
        cmd.local_rect.height.0.max(0.0),
        sw as f32,
        sh as f32,
    );
    let draw_w_px = dw * scale_f;
    let draw_h_px = dh * scale_f;
    let overflows_box = dx < cmd.local_rect.x.0 - 1e-3
        || dy < cmd.local_rect.y.0 - 1e-3
        || dx + dw > cmd.local_rect.x.0 + cmd.local_rect.width.0 + 1e-3
        || dy + dh > cmd.local_rect.y.0 + cmd.local_rect.height.0 + 1e-3;
    let clip_to_box = has_rounded_corners
        || (matches!(fit, ImageFit::Cover | ImageFit::Original) && overflows_box);

    // Fast path: axis-aligned 1:1 untinted pixel blit with no scaling, flipping, rotation, or rounded clip.
    if cmd.affine.is_axis_aligned_unscaled()
        && !tile.has_non_rect_clip
        && !has_rounded_corners
        && effective_tint.is_none()
        && (draw_w_px - sw as f32).abs() < 0.5
        && (draw_h_px - sh as f32).abs() < 0.5
    {
        let draw_x_px = (dx + cmd.affine.tx) * scale_f - tile.origin_x as f32;
        let draw_y_px = (dy + cmd.affine.ty) * scale_f - tile.origin_y as f32;
        let prev_clip = tile.pixels.clip;
        if clip_to_box {
            let bx =
                ((cmd.local_rect.x.0 + cmd.affine.tx) * scale_f).floor() as i32 - tile.origin_x;
            let by =
                ((cmd.local_rect.y.0 + cmd.affine.ty) * scale_f).floor() as i32 - tile.origin_y;
            let bw = (cmd.local_rect.width.0 * scale_f).ceil().max(0.0) as i32;
            let bh = (cmd.local_rect.height.0 * scale_f).ceil().max(0.0) as i32;
            let box_rect = BufferRect {
                x: bx,
                y: by,
                width: bw,
                height: bh,
            };
            let Some(inter) = prev_clip.intersect(box_rect) else {
                return;
            };
            tile.pixels.clip = inter;
        }
        fast_blit_premultiplied_1to1(
            &mut tile.pixels,
            draw_x_px.round() as i32,
            draw_y_px.round() as i32,
            src,
            cmd.opacity,
        );
        tile.pixels.clip = prev_clip;
    } else {
        #[cfg(feature = "renderer-software")]
        {
            let axis_aligned_box_inter = if clip_to_box && cmd.affine.is_axis_aligned_unscaled() {
                let bx =
                    ((cmd.local_rect.x.0 + cmd.affine.tx) * scale_f).floor() as i32 - tile.origin_x;
                let by =
                    ((cmd.local_rect.y.0 + cmd.affine.ty) * scale_f).floor() as i32 - tile.origin_y;
                let bw = (cmd.local_rect.width.0 * scale_f).ceil().max(0.0) as i32;
                let bh = (cmd.local_rect.height.0 * scale_f).ceil().max(0.0) as i32;
                let Some(inter) = tile.pixels.clip.intersect(BufferRect {
                    x: bx,
                    y: by,
                    width: bw,
                    height: bh,
                }) else {
                    return;
                };
                Some(inter)
            } else {
                None
            };

            if let Some(mut pixmap) = tiny_skia::PixmapMut::from_bytes(
                tile.pixels.dst,
                tile.pixels.width,
                tile.pixels.height,
            ) {
                let (sx, sy, _, _) = src.src_rect;
                let (cell_pixels, cw, ch): (&[u8], u32, u32) = if sx == 0
                    && sy == 0
                    && sw == src.full_w
                    && sh == src.full_h
                    && effective_tint.is_none()
                {
                    (src.pixels, src.full_w, src.full_h)
                } else {
                    let cw = sw.min(src.full_w.saturating_sub(sx));
                    let ch = sh.min(src.full_h.saturating_sub(sy));
                    let needed = (cw as usize) * (ch as usize) * 4;
                    if scratch_cell.len() < needed {
                        scratch_cell.resize(needed, 0);
                    }
                    let cell_slice = &mut scratch_cell[..needed];
                    let row_bytes = (cw as usize) * 4;
                    for row in 0..ch {
                        let s_off = (((sy + row) * src.full_w + sx) as usize) * 4;
                        let d_off = (row as usize) * row_bytes;
                        if s_off + row_bytes <= src.pixels.len() {
                            cell_slice[d_off..d_off + row_bytes]
                                .copy_from_slice(&src.pixels[s_off..s_off + row_bytes]);
                        } else {
                            cell_slice[d_off..d_off + row_bytes].fill(0);
                        }
                    }
                    if let Some(tint_color) = effective_tint {
                        let pm = tint_color.to_premultiplied_rgba();
                        let tr = u32::from(pm[0]);
                        let tg = u32::from(pm[1]);
                        let tb = u32::from(pm[2]);
                        let ta = u32::from(pm[3]);
                        for px in cell_slice.as_chunks_mut::<4>().0 {
                            px[0] = div255(u32::from(px[0]) * tr) as u8;
                            px[1] = div255(u32::from(px[1]) * tg) as u8;
                            px[2] = div255(u32::from(px[2]) * tb) as u8;
                            px[3] = div255(u32::from(px[3]) * ta) as u8;
                        }
                    }
                    (&scratch_cell[..needed], cw, ch)
                };

                if cw > 0
                    && ch > 0
                    && let Some(src_ref) = tiny_skia::PixmapRef::from_bytes(cell_pixels, cw, ch)
                {
                    let sx_px = draw_w_px / (cw as f32);
                    let sy_px = draw_h_px / (ch as f32);
                    let tx = (cmd.affine.a * dx + cmd.affine.c * dy + cmd.affine.tx) * scale_f
                        - tile.origin_x as f32;
                    let ty = (cmd.affine.b * dx + cmd.affine.d * dy + cmd.affine.ty) * scale_f
                        - tile.origin_y as f32;
                    let transform = tiny_skia::Transform::from_row(
                        cmd.affine.a * sx_px,
                        cmd.affine.b * sx_px,
                        cmd.affine.c * sy_px,
                        cmd.affine.d * sy_px,
                        tx,
                        ty,
                    );
                    let quality = match filter {
                        ImageFilter::Bilinear => tiny_skia::FilterQuality::Bilinear,
                        ImageFilter::Bicubic => tiny_skia::FilterQuality::Bicubic,
                        ImageFilter::Nearest => tiny_skia::FilterQuality::Nearest,
                    };
                    let paint = tiny_skia::PixmapPaint {
                        opacity: cmd.opacity,
                        quality,
                        blend_mode: tiny_skia::BlendMode::SourceOver,
                    };
                    let box_mask = if clip_to_box {
                        let inter = axis_aligned_box_inter.unwrap_or(tile.pixels.clip);
                        build_pushed_clip_mask(
                            &ClipMaskParams {
                                tile_w: tile.pixels.width,
                                tile_h: tile.pixels.height,
                                origin_x: tile.origin_x,
                                origin_y: tile.origin_y,
                                rect: cmd.local_rect,
                                corner_radius,
                                affine: cmd.affine,
                                scale_f,
                                intersected_rect: inter,
                            },
                            tile.clip_mask,
                        )
                    } else {
                        None
                    };
                    let mask_ref = if clip_to_box {
                        box_mask.as_ref().or(tile.clip_mask)
                    } else {
                        tile.clip_mask
                    };
                    pixmap.draw_pixmap(0, 0, src_ref, &paint, transform, mask_ref);
                }
            }
        }
    }
}

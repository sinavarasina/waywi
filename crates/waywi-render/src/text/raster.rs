//! Premultiplied RGBA8888 glyph and text-decoration rasterization.

use waywi_core::color::Color;

use super::engine::{TextDrawParams, TextEngine, TextRasterTarget};
use super::fonts::exceeds_mapped_font_limit_db;
use super::shaping::shape_text_buffer;

const MAX_TEXT_SHADOW_BLUR_PX: f32 = 32.0;
const MAX_SHADOW_SCRATCH_RETAIN_BYTES: usize = 256 * 1024;

impl TextEngine {
    /// Rasterizes text directly onto an RGBA8888 premultiplied pixel slice clipped to `target.clip`.
    pub fn draw_text_premultiplied_rgba(
        &mut self,
        target: &mut TextRasterTarget<'_>,
        origin: (f32, f32),
        params: TextDrawParams<'_>,
        color: Color,
        opacity: f32,
        frame_seq: u64,
    ) {
        let has_opaque_span = params
            .style
            .spans
            .is_some_and(|spans| spans.iter().any(|sp| sp.color.is_some_and(|c| c.a > 0)));
        if params.content.is_empty()
            || (color.a == 0 && !has_opaque_span && !params.shadow.is_visible())
            || opacity <= 0.0
        {
            return;
        }
        if self.font_system_bloated && frame_seq > self.bloated_at_frame {
            self.rebuild_font_system();
        }
        let scale_f = params.scale.as_f32();
        let key = Self::make_key(params);
        if !self.buffer_cache.contains_key(&key)
            && (frame_seq.is_multiple_of(32) || self.buffer_cache.len() >= self.max_cached_buffers)
        {
            self.prune_buffer_cache(frame_seq);
        }

        let Self {
            font_system,
            swash_cache,
            buffer_cache,
            seen_font_ids,
            max_mapped_font_files,
            font_system_bloated,
            bloated_at_frame,
            shadow_alpha_a,
            shadow_alpha_b,
            ..
        } = self;

        let cached = match buffer_cache.entry(key) {
            std::collections::hash_map::Entry::Occupied(mut occ) => {
                occ.get_mut().last_used_frame = frame_seq;
                occ.into_mut()
            }
            std::collections::hash_map::Entry::Vacant(vac) => {
                let (cached, may_have_mapped_fonts) =
                    shape_text_buffer(font_system, swash_cache, seen_font_ids, params, frame_seq);
                if may_have_mapped_fonts
                    && !*font_system_bloated
                    && exceeds_mapped_font_limit_db(font_system.db(), *max_mapped_font_files)
                {
                    *font_system_bloated = true;
                    *bloated_at_frame = frame_seq;
                }
                vac.insert(cached)
            }
        };

        let clamped_opacity = opacity.clamp(0.0, 1.0);
        let text_color = cosmic_text::Color::rgba(color.r, color.g, color.b, color.a);
        let ox = ((origin.0 * scale_f).round() as i32).saturating_add(cached.draw_offset_px.0);
        let oy = ((origin.1 * scale_f).round() as i32).saturating_add(cached.draw_offset_px.1);

        if params.shadow.is_visible() {
            let shadow = params.shadow;
            let dx_px = (shadow.offset_x.0 * scale_f).round() as i32;
            let dy_px = (shadow.offset_y.0 * scale_f).round() as i32;
            let blur_px = (shadow.blur_radius.0.max(0.0) * scale_f).min(MAX_TEXT_SHADOW_BLUR_PX);
            let shadow_color = cosmic_text::Color::rgba(
                shadow.color.r,
                shadow.color.g,
                shadow.color.b,
                shadow.color.a,
            );
            let sh_ox = ox.saturating_add(dx_px);
            let sh_oy = oy.saturating_add(dy_px);

            if blur_px <= 0.5 {
                for run in cached.buffer.layout_runs() {
                    for glyph in run.glyphs {
                        let physical_glyph = glyph.physical((0.0, run.line_y), 1.0);
                        if let Some(image) =
                            swash_cache.get_image(font_system, physical_glyph.cache_key)
                        {
                            let gx = sh_ox
                                .saturating_add(physical_glyph.x)
                                .saturating_add(image.placement.left);
                            let gy = sh_oy
                                .saturating_add(physical_glyph.y)
                                .saturating_sub(image.placement.top);
                            blit_swash_alpha_tint(
                                target,
                                (gx, gy),
                                image,
                                shadow_color,
                                clamped_opacity,
                            );
                        }
                    }
                    if !run.decorations.is_empty() {
                        let mut deco = DecorationRectBlitter {
                            target,
                            ox: sh_ox,
                            oy: sh_oy,
                            opacity: clamped_opacity,
                            color_override: Some(shadow_color),
                        };
                        cosmic_text::render_decoration(&mut deco, &run, shadow_color);
                    }
                }
            } else {
                draw_blurred_text_shadow(
                    target,
                    &cached.buffer,
                    font_system,
                    swash_cache,
                    (sh_ox, sh_oy),
                    blur_px,
                    shadow_color,
                    clamped_opacity,
                    shadow_alpha_a,
                    shadow_alpha_b,
                );
            }
        }

        if color.a == 0 && !has_opaque_span {
            return;
        }

        for run in cached.buffer.layout_runs() {
            for glyph in run.glyphs {
                let physical_glyph = glyph.physical((0.0, run.line_y), 1.0);
                let glyph_color = glyph.color_opt.unwrap_or(text_color);
                if let Some(image) = swash_cache.get_image(font_system, physical_glyph.cache_key) {
                    let gx = ox
                        .saturating_add(physical_glyph.x)
                        .saturating_add(image.placement.left);
                    let gy = oy
                        .saturating_add(physical_glyph.y)
                        .saturating_sub(image.placement.top);
                    blit_swash_image(target, (gx, gy), image, glyph_color, clamped_opacity);
                }
            }
            if !run.decorations.is_empty() {
                let mut deco = DecorationRectBlitter {
                    target,
                    ox,
                    oy,
                    opacity: clamped_opacity,
                    color_override: None,
                };
                cosmic_text::render_decoration(&mut deco, &run, text_color);
            }
        }
    }
}

#[inline]
const fn div255(x: u32) -> u32 {
    let t = x + 128;
    (t + (t >> 8)) >> 8
}

struct DecorationRectBlitter<'a, 'b> {
    target: &'a mut TextRasterTarget<'b>,
    ox: i32,
    oy: i32,
    opacity: f32,
    color_override: Option<cosmic_text::Color>,
}

impl cosmic_text::Renderer for DecorationRectBlitter<'_, '_> {
    fn rectangle(&mut self, x: i32, y: i32, w: u32, h: u32, color: cosmic_text::Color) {
        if w == 0 || h == 0 {
            return;
        }
        blit_solid_rect(
            self.target,
            (self.ox.saturating_add(x), self.oy.saturating_add(y)),
            (w, h),
            self.color_override.unwrap_or(color),
            self.opacity,
        );
    }

    fn glyph(&mut self, _physical_glyph: cosmic_text::PhysicalGlyph, _color: cosmic_text::Color) {}
}

struct DecorationBoundsMeasurer {
    ox: i32,
    oy: i32,
    min_x: i32,
    min_y: i32,
    max_x: i32,
    max_y: i32,
}

impl cosmic_text::Renderer for DecorationBoundsMeasurer {
    fn rectangle(&mut self, x: i32, y: i32, w: u32, h: u32, _color: cosmic_text::Color) {
        if w == 0 || h == 0 {
            return;
        }
        let gx = self.ox.saturating_add(x);
        let gy = self.oy.saturating_add(y);
        let w_i = i32::try_from(w).unwrap_or(i32::MAX);
        let h_i = i32::try_from(h).unwrap_or(i32::MAX);
        self.min_x = self.min_x.min(gx);
        self.min_y = self.min_y.min(gy);
        self.max_x = self.max_x.max(gx.saturating_add(w_i));
        self.max_y = self.max_y.max(gy.saturating_add(h_i));
    }

    fn glyph(&mut self, _physical_glyph: cosmic_text::PhysicalGlyph, _color: cosmic_text::Color) {}
}

struct AlphaDecorationBlitter<'a> {
    buf: &'a mut [u8],
    width: usize,
    height: usize,
    base_x: i32,
    base_y: i32,
    ox: i32,
    oy: i32,
}

impl cosmic_text::Renderer for AlphaDecorationBlitter<'_> {
    fn rectangle(&mut self, x: i32, y: i32, w: u32, h: u32, _color: cosmic_text::Color) {
        if w == 0 || h == 0 {
            return;
        }
        let gx = self.ox.saturating_add(x).saturating_sub(self.base_x);
        let gy = self.oy.saturating_add(y).saturating_sub(self.base_y);
        let w_i = i32::try_from(w).unwrap_or(i32::MAX);
        let h_i = i32::try_from(h).unwrap_or(i32::MAX);
        let x0 = gx.max(0);
        let y0 = gy.max(0);
        let x1 = gx.saturating_add(w_i).min(self.width as i32);
        let y1 = gy.saturating_add(h_i).min(self.height as i32);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        for yy in (y0 as usize)..(y1 as usize) {
            let row = yy * self.width;
            self.buf[row + x0 as usize..row + x1 as usize].fill(255);
        }
    }

    fn glyph(&mut self, _physical_glyph: cosmic_text::PhysicalGlyph, _color: cosmic_text::Color) {}
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal helper borrowing disjoint TextEngine fields directly"
)]
fn draw_blurred_text_shadow(
    target: &mut TextRasterTarget<'_>,
    buffer: &cosmic_text::Buffer,
    font_system: &mut cosmic_text::FontSystem,
    swash_cache: &mut cosmic_text::SwashCache,
    origin: (i32, i32),
    blur_px: f32,
    color: cosmic_text::Color,
    opacity: f32,
    scratch_a: &mut Vec<u8>,
    scratch_b: &mut Vec<u8>,
) {
    let base_a = if opacity < 1.0 {
        (f32::from(color.a()) * opacity).round() as u32
    } else {
        u32::from(color.a())
    };
    if base_a == 0 {
        return;
    }

    let clip = target.clip;
    let clip_x0 = clip.x.max(0);
    let clip_y0 = clip.y.max(0);
    let clip_x1 = clip.x.saturating_add(clip.width).min(target.width as i32);
    let clip_y1 = clip.y.saturating_add(clip.height).min(target.height as i32);
    if clip_x1 <= clip_x0 || clip_y1 <= clip_y0 {
        return;
    }

    // 3-pass separable box blur with radius `box_r` spreads ink by `3 * box_r` pixels.
    let box_r = ((blur_px * 0.5).round() as usize).clamp(1, MAX_TEXT_SHADOW_BLUR_PX as usize);
    let pad = (box_r * 3) as i32;
    let (sh_ox, sh_oy) = origin;

    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;
    for run in buffer.layout_runs() {
        for glyph in run.glyphs {
            let physical = glyph.physical((0.0, run.line_y), 1.0);
            if let Some(img) = swash_cache.get_image(font_system, physical.cache_key)
                && img.placement.width > 0
                && img.placement.height > 0
            {
                let gx = sh_ox
                    .saturating_add(physical.x)
                    .saturating_add(img.placement.left);
                let gy = sh_oy
                    .saturating_add(physical.y)
                    .saturating_sub(img.placement.top);
                let w_i = i32::try_from(img.placement.width).unwrap_or(i32::MAX);
                let h_i = i32::try_from(img.placement.height).unwrap_or(i32::MAX);
                min_x = min_x.min(gx);
                min_y = min_y.min(gy);
                max_x = max_x.max(gx.saturating_add(w_i));
                max_y = max_y.max(gy.saturating_add(h_i));
            }
        }
        if !run.decorations.is_empty() {
            let mut measurer = DecorationBoundsMeasurer {
                ox: sh_ox,
                oy: sh_oy,
                min_x,
                min_y,
                max_x,
                max_y,
            };
            cosmic_text::render_decoration(&mut measurer, &run, color);
            min_x = measurer.min_x;
            min_y = measurer.min_y;
            max_x = measurer.max_x;
            max_y = measurer.max_y;
        }
    }
    if min_x >= max_x || min_y >= max_y {
        return;
    }

    let bx0 = min_x.saturating_sub(pad).max(clip_x0.saturating_sub(pad));
    let by0 = min_y.saturating_sub(pad).max(clip_y0.saturating_sub(pad));
    let bx1 = max_x.saturating_add(pad).min(clip_x1.saturating_add(pad));
    let by1 = max_y.saturating_add(pad).min(clip_y1.saturating_add(pad));
    let draw_x0 = bx0.max(clip_x0);
    let draw_y0 = by0.max(clip_y0);
    let draw_x1 = bx1.min(clip_x1);
    let draw_y1 = by1.min(clip_y1);
    if bx1 <= bx0 || by1 <= by0 || draw_x1 <= draw_x0 || draw_y1 <= draw_y0 {
        return;
    }

    let Ok(bw) = usize::try_from(i64::from(bx1) - i64::from(bx0)) else {
        return;
    };
    let Ok(bh) = usize::try_from(i64::from(by1) - i64::from(by0)) else {
        return;
    };
    let Some(len) = bw.checked_mul(bh) else {
        return;
    };
    if len == 0 {
        return;
    }

    scratch_a.clear();
    scratch_a.resize(len, 0);
    scratch_b.clear();
    scratch_b.resize(len, 0);

    for run in buffer.layout_runs() {
        for glyph in run.glyphs {
            let physical = glyph.physical((0.0, run.line_y), 1.0);
            if let Some(img) = swash_cache.get_image(font_system, physical.cache_key) {
                let gx = sh_ox
                    .saturating_add(physical.x)
                    .saturating_add(img.placement.left)
                    .saturating_sub(bx0);
                let gy = sh_oy
                    .saturating_add(physical.y)
                    .saturating_sub(img.placement.top)
                    .saturating_sub(by0);
                stamp_swash_alpha(scratch_a, bw, bh, gx, gy, img);
            }
        }
        if !run.decorations.is_empty() {
            let mut deco = AlphaDecorationBlitter {
                buf: scratch_a,
                width: bw,
                height: bh,
                base_x: bx0,
                base_y: by0,
                ox: sh_ox,
                oy: sh_oy,
            };
            cosmic_text::render_decoration(&mut deco, &run, color);
        }
    }

    // 3-pass separable box blur closely approximates a Gaussian kernel in O(W * H).
    for _ in 0..3 {
        box_blur_horizontal(scratch_a, scratch_b, bw, bh, box_r);
        box_blur_vertical(scratch_b, scratch_a, bw, bh, box_r);
    }

    let gr = u32::from(color.r());
    let gg = u32::from(color.g());
    let gb = u32::from(color.b());
    let dst_stride = target.width as usize * 4;
    let span = (draw_x1 - draw_x0) as usize;
    let src_col = (draw_x0 - bx0) as usize;

    for yy in draw_y0..draw_y1 {
        let src_row = (yy - by0) as usize * bw + src_col;
        let dst_off = yy as usize * dst_stride + draw_x0 as usize * 4;
        let dst_row = target.dst[dst_off..dst_off + span * 4]
            .as_chunks_mut::<4>()
            .0;
        for (&cov, d) in scratch_a[src_row..src_row + span].iter().zip(dst_row) {
            if cov == 0 {
                continue;
            }
            let sa = div255(u32::from(cov) * base_a);
            if sa == 0 {
                continue;
            }
            let inv = 255 - sa;
            d[0] = (div255(gr * sa) + div255(u32::from(d[0]) * inv)).min(255) as u8;
            d[1] = (div255(gg * sa) + div255(u32::from(d[1]) * inv)).min(255) as u8;
            d[2] = (div255(gb * sa) + div255(u32::from(d[2]) * inv)).min(255) as u8;
            d[3] = (sa + div255(u32::from(d[3]) * inv)).min(255) as u8;
        }
    }

    if scratch_a.capacity() > MAX_SHADOW_SCRATCH_RETAIN_BYTES
        && len <= MAX_SHADOW_SCRATCH_RETAIN_BYTES
    {
        scratch_a.clear();
        scratch_a.shrink_to(MAX_SHADOW_SCRATCH_RETAIN_BYTES);
        scratch_b.clear();
        scratch_b.shrink_to(MAX_SHADOW_SCRATCH_RETAIN_BYTES);
    }
}

fn stamp_swash_alpha(
    dst: &mut [u8],
    dst_w: usize,
    dst_h: usize,
    gx: i32,
    gy: i32,
    img: &cosmic_text::SwashImage,
) {
    let img_w = img.placement.width as usize;
    let img_h = img.placement.height as usize;
    if img_w == 0 || img_h == 0 {
        return;
    }
    let x0 = gx.max(0);
    let y0 = gy.max(0);
    let x1 = gx.saturating_add(img_w as i32).min(dst_w as i32);
    let y1 = gy.saturating_add(img_h as i32).min(dst_h as i32);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let src_x0 = (x0 - gx) as usize;
    let span = (x1 - x0) as usize;
    match img.content {
        cosmic_text::SwashContent::Mask => {
            for yy in y0..y1 {
                let s_off = (yy - gy) as usize * img_w + src_x0;
                let d_off = yy as usize * dst_w + x0 as usize;
                for (&cov, d) in img.data[s_off..s_off + span]
                    .iter()
                    .zip(&mut dst[d_off..d_off + span])
                {
                    *d = (*d).max(cov);
                }
            }
        }
        cosmic_text::SwashContent::Color => {
            for yy in y0..y1 {
                let s_off = ((yy - gy) as usize * img_w + src_x0) * 4;
                let d_off = yy as usize * dst_w + x0 as usize;
                for (px, d) in img.data[s_off..s_off + span * 4]
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(&mut dst[d_off..d_off + span])
                {
                    *d = (*d).max(px[3]);
                }
            }
        }
        cosmic_text::SwashContent::SubpixelMask => {
            for yy in y0..y1 {
                let s_off = ((yy - gy) as usize * img_w + src_x0) * 3;
                let d_off = yy as usize * dst_w + x0 as usize;
                for (px, d) in img.data[s_off..s_off + span * 3]
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .zip(&mut dst[d_off..d_off + span])
                {
                    let cov =
                        ((u32::from(px[0]) + u32::from(px[1]) + u32::from(px[2]) + 1) / 3) as u8;
                    *d = (*d).max(cov);
                }
            }
        }
    }
}

fn box_blur_horizontal(src: &[u8], dst: &mut [u8], w: usize, h: usize, radius: usize) {
    let denom = (radius * 2 + 1) as u32;
    let half = denom / 2;
    for y in 0..h {
        let row = y * w;
        let mut sum: u32 = 0;
        for dx in 0..=radius {
            let x_r = dx.min(w - 1);
            sum += u32::from(src[row + x_r]);
        }
        sum += u32::from(src[row]) * (radius as u32);
        for x in 0..w {
            dst[row + x] = ((sum + half) / denom).min(255) as u8;
            let remove_x = x.saturating_sub(radius);
            let add_x = (x + radius + 1).min(w - 1);
            sum = sum + u32::from(src[row + add_x]) - u32::from(src[row + remove_x]);
        }
    }
}

fn box_blur_vertical(src: &[u8], dst: &mut [u8], w: usize, h: usize, radius: usize) {
    let denom = (radius * 2 + 1) as u32;
    let half = denom / 2;
    for x in 0..w {
        let mut sum: u32 = 0;
        for dy in 0..=radius {
            let y_b = dy.min(h - 1);
            sum += u32::from(src[y_b * w + x]);
        }
        sum += u32::from(src[x]) * (radius as u32);
        for y in 0..h {
            dst[y * w + x] = ((sum + half) / denom).min(255) as u8;
            let remove_y = y.saturating_sub(radius);
            let add_y = (y + radius + 1).min(h - 1);
            sum = sum + u32::from(src[add_y * w + x]) - u32::from(src[remove_y * w + x]);
        }
    }
}

fn blit_swash_alpha_tint(
    target: &mut TextRasterTarget<'_>,
    pos: (i32, i32),
    img: &cosmic_text::SwashImage,
    color: cosmic_text::Color,
    opacity: f32,
) {
    if matches!(img.content, cosmic_text::SwashContent::Color) {
        // Tint color-emoji glyphs using their alpha channel so their shadow matches `color`.
        let (gx, gy) = pos;
        let img_w = img.placement.width as usize;
        let img_h = img.placement.height as usize;
        if img_w == 0 || img_h == 0 {
            return;
        }
        let base_a = if opacity < 1.0 {
            (f32::from(color.a()) * opacity).round() as u32
        } else {
            u32::from(color.a())
        };
        if base_a == 0 {
            return;
        }
        let clip = target.clip;
        let x0 = gx.max(clip.x).max(0);
        let y0 = gy.max(clip.y).max(0);
        let x1 = gx
            .saturating_add(img_w as i32)
            .min(clip.x.saturating_add(clip.width))
            .min(target.width as i32);
        let y1 = gy
            .saturating_add(img_h as i32)
            .min(clip.y.saturating_add(clip.height))
            .min(target.height as i32);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let src_x0 = (x0 - gx) as usize;
        let span_w = (x1 - x0) as usize;
        let dst_stride = target.width as usize * 4;
        let dst_x0_byte = x0 as usize * 4;
        let dst_x1_byte = x1 as usize * 4;
        let gr = u32::from(color.r());
        let gg = u32::from(color.g());
        let gb = u32::from(color.b());
        for yy in y0..y1 {
            let s_off = ((yy - gy) as usize * img_w + src_x0) * 4;
            let dst_off = yy as usize * dst_stride;
            let src_row = img.data[s_off..s_off + span_w * 4].as_chunks::<4>().0;
            let dst_row = target.dst[dst_off + dst_x0_byte..dst_off + dst_x1_byte]
                .as_chunks_mut::<4>()
                .0;
            for (s, d) in src_row.iter().zip(dst_row) {
                if s[3] == 0 {
                    continue;
                }
                let sa = div255(u32::from(s[3]) * base_a);
                if sa == 0 {
                    continue;
                }
                let inv = 255 - sa;
                d[0] = (div255(gr * sa) + div255(u32::from(d[0]) * inv)).min(255) as u8;
                d[1] = (div255(gg * sa) + div255(u32::from(d[1]) * inv)).min(255) as u8;
                d[2] = (div255(gb * sa) + div255(u32::from(d[2]) * inv)).min(255) as u8;
                d[3] = (sa + div255(u32::from(d[3]) * inv)).min(255) as u8;
            }
        }
    } else {
        blit_swash_image(target, pos, img, color, opacity);
    }
}

fn blit_solid_rect(
    target: &mut TextRasterTarget<'_>,
    pos: (i32, i32),
    size: (u32, u32),
    color: cosmic_text::Color,
    opacity: f32,
) {
    let (gx, gy) = pos;
    let (w, h) = size;
    let ga = if opacity < 1.0 {
        (f32::from(color.a()) * opacity).round() as u32
    } else {
        u32::from(color.a())
    };
    if ga == 0 {
        return;
    }
    let clip = target.clip;
    let w_i = i32::try_from(w).unwrap_or(i32::MAX);
    let h_i = i32::try_from(h).unwrap_or(i32::MAX);
    let x0 = gx.max(clip.x).max(0);
    let y0 = gy.max(clip.y).max(0);
    let x1 = gx
        .saturating_add(w_i)
        .min(clip.x.saturating_add(clip.width))
        .min(target.width as i32);
    let y1 = gy
        .saturating_add(h_i)
        .min(clip.y.saturating_add(clip.height))
        .min(target.height as i32);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let sr_pm = div255(u32::from(color.r()) * ga);
    let sg_pm = div255(u32::from(color.g()) * ga);
    let sb_pm = div255(u32::from(color.b()) * ga);
    let inv = 255 - ga;
    let dst_stride = target.width as usize * 4;
    let row_start_byte = x0 as usize * 4;
    let row_end_byte = x1 as usize * 4;
    if ga == 255 {
        let px = [color.r(), color.g(), color.b(), 255];
        for yy in y0..y1 {
            let off = yy as usize * dst_stride;
            for d in target.dst[off + row_start_byte..off + row_end_byte]
                .as_chunks_mut::<4>()
                .0
            {
                *d = px;
            }
        }
    } else {
        for yy in y0..y1 {
            let off = yy as usize * dst_stride;
            for d in target.dst[off + row_start_byte..off + row_end_byte]
                .as_chunks_mut::<4>()
                .0
            {
                d[0] = (sr_pm + div255(u32::from(d[0]) * inv)).min(255) as u8;
                d[1] = (sg_pm + div255(u32::from(d[1]) * inv)).min(255) as u8;
                d[2] = (sb_pm + div255(u32::from(d[2]) * inv)).min(255) as u8;
                d[3] = (ga + div255(u32::from(d[3]) * inv)).min(255) as u8;
            }
        }
    }
}

fn blit_swash_image(
    target: &mut TextRasterTarget<'_>,
    pos: (i32, i32),
    img: &cosmic_text::SwashImage,
    color: cosmic_text::Color,
    opacity: f32,
) {
    let (gx, gy) = pos;
    let img_w = img.placement.width as usize;
    let img_h = img.placement.height as usize;
    if img_w == 0 || img_h == 0 {
        return;
    }
    let clip = target.clip;
    let x0 = gx.max(clip.x).max(0);
    let y0 = gy.max(clip.y).max(0);
    let x1 = gx
        .saturating_add(img_w as i32)
        .min(clip.x.saturating_add(clip.width))
        .min(target.width as i32);
    let y1 = gy
        .saturating_add(img_h as i32)
        .min(clip.y.saturating_add(clip.height))
        .min(target.height as i32);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let src_x0 = (x0 - gx) as usize;
    let span_w = (x1 - x0) as usize;
    let dst_stride = target.width as usize * 4;
    let dst_x0_byte = x0 as usize * 4;
    let dst_x1_byte = x1 as usize * 4;

    match img.content {
        cosmic_text::SwashContent::Mask => {
            let base_a = if opacity < 1.0 {
                (f32::from(color.a()) * opacity).round() as u32
            } else {
                u32::from(color.a())
            };
            if base_a == 0 {
                return;
            }
            let gr = u32::from(color.r());
            let gg = u32::from(color.g());
            let gb = u32::from(color.b());
            if base_a == 255 {
                let opaque_px = [color.r(), color.g(), color.b(), 255];
                for yy in y0..y1 {
                    let src_row_off = (yy - gy) as usize * img_w + src_x0;
                    let src_row = &img.data[src_row_off..src_row_off + span_w];
                    let dst_off = yy as usize * dst_stride;
                    let dst_row = target.dst[dst_off + dst_x0_byte..dst_off + dst_x1_byte]
                        .as_chunks_mut::<4>()
                        .0;
                    for (&cov, d) in src_row.iter().zip(dst_row) {
                        if cov == 0 {
                            continue;
                        }
                        if cov == 255 {
                            *d = opaque_px;
                            continue;
                        }
                        let sa = u32::from(cov);
                        let inv = 255 - sa;
                        d[0] = (div255(gr * sa) + div255(u32::from(d[0]) * inv)).min(255) as u8;
                        d[1] = (div255(gg * sa) + div255(u32::from(d[1]) * inv)).min(255) as u8;
                        d[2] = (div255(gb * sa) + div255(u32::from(d[2]) * inv)).min(255) as u8;
                        d[3] = (sa + div255(u32::from(d[3]) * inv)).min(255) as u8;
                    }
                }
            } else {
                for yy in y0..y1 {
                    let src_row_off = (yy - gy) as usize * img_w + src_x0;
                    let src_row = &img.data[src_row_off..src_row_off + span_w];
                    let dst_off = yy as usize * dst_stride;
                    let dst_row = target.dst[dst_off + dst_x0_byte..dst_off + dst_x1_byte]
                        .as_chunks_mut::<4>()
                        .0;
                    for (&cov, d) in src_row.iter().zip(dst_row) {
                        if cov == 0 {
                            continue;
                        }
                        let sa = div255(u32::from(cov) * base_a);
                        if sa == 0 {
                            continue;
                        }
                        let inv = 255 - sa;
                        d[0] = (div255(gr * sa) + div255(u32::from(d[0]) * inv)).min(255) as u8;
                        d[1] = (div255(gg * sa) + div255(u32::from(d[1]) * inv)).min(255) as u8;
                        d[2] = (div255(gb * sa) + div255(u32::from(d[2]) * inv)).min(255) as u8;
                        d[3] = (sa + div255(u32::from(d[3]) * inv)).min(255) as u8;
                    }
                }
            }
        }
        cosmic_text::SwashContent::Color => {
            let op_255 = if opacity < 1.0 {
                (opacity * 255.0).round() as u32
            } else {
                255
            };
            if op_255 == 0 {
                return;
            }
            for yy in y0..y1 {
                let src_row_off = ((yy - gy) as usize * img_w + src_x0) * 4;
                let src_row = img.data[src_row_off..src_row_off + span_w * 4]
                    .as_chunks::<4>()
                    .0;
                let dst_off = yy as usize * dst_stride;
                let dst_row = target.dst[dst_off + dst_x0_byte..dst_off + dst_x1_byte]
                    .as_chunks_mut::<4>()
                    .0;
                for (s, d) in src_row.iter().zip(dst_row) {
                    if s[3] == 0 {
                        continue;
                    }
                    let sa = if op_255 == 255 {
                        u32::from(s[3])
                    } else {
                        div255(u32::from(s[3]) * op_255)
                    };
                    if sa == 0 {
                        continue;
                    }
                    if sa == 255 {
                        *d = [s[0], s[1], s[2], 255];
                        continue;
                    }
                    let inv = 255 - sa;
                    d[0] = (div255(u32::from(s[0]) * sa) + div255(u32::from(d[0]) * inv)).min(255)
                        as u8;
                    d[1] = (div255(u32::from(s[1]) * sa) + div255(u32::from(d[1]) * inv)).min(255)
                        as u8;
                    d[2] = (div255(u32::from(s[2]) * sa) + div255(u32::from(d[2]) * inv)).min(255)
                        as u8;
                    d[3] = (sa + div255(u32::from(d[3]) * inv)).min(255) as u8;
                }
            }
        }
        cosmic_text::SwashContent::SubpixelMask => {
            let base_a = if opacity < 1.0 {
                (f32::from(color.a()) * opacity).round() as u32
            } else {
                u32::from(color.a())
            };
            if base_a == 0 {
                return;
            }
            let gr = u32::from(color.r());
            let gg = u32::from(color.g());
            let gb = u32::from(color.b());
            for yy in y0..y1 {
                let src_row_off = ((yy - gy) as usize * img_w + src_x0) * 3;
                let src_row = img.data[src_row_off..src_row_off + span_w * 3]
                    .as_chunks::<3>()
                    .0;
                let dst_off = yy as usize * dst_stride;
                let dst_row = target.dst[dst_off + dst_x0_byte..dst_off + dst_x1_byte]
                    .as_chunks_mut::<4>()
                    .0;
                for (s, d) in src_row.iter().zip(dst_row) {
                    let cov = (u32::from(s[0]) + u32::from(s[1]) + u32::from(s[2]) + 1) / 3;
                    if cov == 0 {
                        continue;
                    }
                    let sa = div255(cov * base_a);
                    if sa == 0 {
                        continue;
                    }
                    let inv = 255 - sa;
                    d[0] = (div255(gr * sa) + div255(u32::from(d[0]) * inv)).min(255) as u8;
                    d[1] = (div255(gg * sa) + div255(u32::from(d[1]) * inv)).min(255) as u8;
                    d[2] = (div255(gb * sa) + div255(u32::from(d[2]) * inv)).min(255) as u8;
                    d[3] = (sa + div255(u32::from(d[3]) * inv)).min(255) as u8;
                }
            }
        }
    }
}

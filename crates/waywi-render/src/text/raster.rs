//! Premultiplied RGBA8888 glyph and text-decoration rasterization.

use waywi_core::color::Color;

use super::engine::{TextDrawParams, TextEngine, TextRasterTarget};
use super::fonts::exceeds_mapped_font_limit_db;
use super::shaping::shape_text_buffer;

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
        if params.content.is_empty() || (color.a == 0 && !has_opaque_span) || opacity <= 0.0 {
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
        let ox = (origin.0 * scale_f).round() as i32 + cached.draw_offset_px.0;
        let oy = (origin.1 * scale_f).round() as i32 + cached.draw_offset_px.1;

        for run in cached.buffer.layout_runs() {
            for glyph in run.glyphs {
                let physical_glyph = glyph.physical((0.0, run.line_y), 1.0);
                let glyph_color = glyph.color_opt.unwrap_or(text_color);
                if let Some(image) = swash_cache.get_image(font_system, physical_glyph.cache_key) {
                    let gx = ox + physical_glyph.x + image.placement.left;
                    let gy = oy + physical_glyph.y - image.placement.top;
                    blit_swash_image(target, (gx, gy), image, glyph_color, clamped_opacity);
                }
            }
            if !run.decorations.is_empty() {
                let mut deco = DecorationRectBlitter {
                    target,
                    ox,
                    oy,
                    opacity: clamped_opacity,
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
}

impl cosmic_text::Renderer for DecorationRectBlitter<'_, '_> {
    fn rectangle(&mut self, x: i32, y: i32, w: u32, h: u32, color: cosmic_text::Color) {
        if w == 0 || h == 0 {
            return;
        }
        blit_solid_rect(
            self.target,
            (self.ox + x, self.oy + y),
            (w, h),
            color,
            self.opacity,
        );
    }

    fn glyph(&mut self, _physical_glyph: cosmic_text::PhysicalGlyph, _color: cosmic_text::Color) {}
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
    let x0 = gx.max(clip.x).max(0);
    let y0 = gy.max(clip.y).max(0);
    let x1 = (gx + w as i32)
        .min(clip.x + clip.width)
        .min(target.width as i32);
    let y1 = (gy + h as i32)
        .min(clip.y + clip.height)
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
    let x1 = (gx + img_w as i32)
        .min(clip.x + clip.width)
        .min(target.width as i32);
    let y1 = (gy + img_h as i32)
        .min(clip.y + clip.height)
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

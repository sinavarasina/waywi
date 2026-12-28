//! Text shaping, optical ink-bounds measurement, cursor/selection metrics, and hit-testing.

use std::collections::HashSet;

use waywi_core::geometry::{Bounds, LogicalPx, LogicalSize, Point, ScaleFactor};
use waywi_core::shared_str::SharedStr;
use waywi_ui::input::text_input::snap_char_boundary;
use waywi_ui::text::{Font, FontStyle, TextAlign, TextBoundsMode, TextOverflow, TextShadow};
use waywi_ui::traits::TextMeasureStyle;

use super::engine::{CachedTextBuffer, TextDrawParams, TextEngine, TextShapeKey};
use super::fonts::exceeds_mapped_font_limit_db;
use super::{TextCursorMetrics, TextSelectionMetrics};

impl TextEngine {
    /// Measures the logical bounding size of shaped text.
    pub fn measure_text(
        &mut self,
        content: &SharedStr,
        style: TextMeasureStyle<'_>,
        scale: ScaleFactor,
        frame_seq: u64,
    ) -> LogicalSize {
        let params = TextDrawParams {
            content,
            style,
            wrap_to_width: style.max_width.is_some(),
            scale,
            shadow: TextShadow::NONE,
        };
        let key = Self::make_key(params);
        self.ensure_shaped(key, params, frame_seq).logical_size
    }

    /// Measures shaped text bounds together with the exact proportional `(x, y)` coordinates of
    /// `cursor_byte` (clamped safely to a UTF-8 char boundary).
    pub fn measure_text_cursor(
        &mut self,
        content: &SharedStr,
        style: TextMeasureStyle<'_>,
        cursor_byte: usize,
        scale: ScaleFactor,
        frame_seq: u64,
    ) -> TextCursorMetrics {
        let scale_f = scale.as_f32();
        let default_lh_logical =
            compute_line_height_px(style.font_size, style.line_height_multiplier, scale_f)
                / scale_f;
        let text = content.as_str();
        if text.is_empty() {
            let x = match style.align {
                TextAlign::Left => 0.0,
                TextAlign::Center => style.max_width.map_or(0.0, |w| w.0.max(0.0) * 0.5),
                TextAlign::Right => style.max_width.map_or(0.0, |w| w.0.max(0.0)),
            };
            return TextCursorMetrics {
                size: LogicalSize::new(LogicalPx::ZERO, LogicalPx(default_lh_logical.ceil())),
                cursor_x: LogicalPx(x),
                cursor_y: LogicalPx::ZERO,
                line_height: LogicalPx(default_lh_logical),
            };
        }

        let params = TextDrawParams {
            content,
            style,
            wrap_to_width: style.max_width.is_some(),
            scale,
            shadow: TextShadow::NONE,
        };
        let key = Self::make_key(params);
        let shaped = self.ensure_shaped(key, params, frame_seq);
        let size = shaped.logical_size;

        let clamped = snap_char_boundary(text, cursor_byte);
        let prefix = &text[..clamped];
        let line_i = prefix.bytes().filter(|&b| b == b'\n').count();
        let line_start = prefix.rfind('\n').map_or(0, |pos| pos + 1);
        let local_byte = clamped - line_start;

        let mut exact: Option<(f32, f32, f32)> = None;
        let mut line_fallback: Option<(f32, f32, f32)> = None;
        let mut last_run_line = None;

        for run in shaped.buffer.layout_runs() {
            last_run_line = Some((run.line_i, run.line_top, run.line_height));
            if run.line_i != line_i {
                continue;
            }
            let c_idx = local_byte.min(run.text.len());
            let cursor = cosmic_text::Cursor::new(line_i, c_idx);
            if let Some(x) = run.cursor_position(&cursor) {
                exact = Some((x, run.line_top, run.line_height));
                break;
            }
            line_fallback = Some((run.line_w, run.line_top, run.line_height));
        }

        let default_lh_px = default_lh_logical * scale_f;
        let (cx, cy, lh) = if let Some(hit) = exact {
            hit
        } else if let Some(fb) = line_fallback {
            fb
        } else {
            let y = last_run_line.map_or((line_i as f32) * default_lh_px, |(li, top, height)| {
                top + ((line_i.saturating_sub(li)) as f32) * height
            });
            (0.0, y, default_lh_px)
        };

        TextCursorMetrics {
            size,
            cursor_x: LogicalPx(cx / scale_f),
            cursor_y: LogicalPx(cy / scale_f),
            line_height: LogicalPx(lh / scale_f),
        }
    }

    /// Measures logical highlight rectangles for the UTF-8 byte range `start_byte..end_byte`
    /// across single-line and wrapped/multi-line shaped text.
    pub fn measure_text_selection(
        &mut self,
        content: &SharedStr,
        style: TextMeasureStyle<'_>,
        start_byte: usize,
        end_byte: usize,
        scale: ScaleFactor,
        frame_seq: u64,
    ) -> TextSelectionMetrics {
        let text = content.as_str();
        let scale_f = scale.as_f32();
        let default_lh_logical =
            compute_line_height_px(style.font_size, style.line_height_multiplier, scale_f)
                / scale_f;
        if text.is_empty() {
            return TextSelectionMetrics {
                size: LogicalSize::new(LogicalPx::ZERO, LogicalPx(default_lh_logical.ceil())),
                rects: Vec::new(),
            };
        }

        let (raw_lo, raw_hi) = if start_byte <= end_byte {
            (start_byte, end_byte)
        } else {
            (end_byte, start_byte)
        };
        let lo = snap_char_boundary(text, raw_lo);
        let hi = snap_char_boundary(text, raw_hi);

        let params = TextDrawParams {
            content,
            style,
            wrap_to_width: style.max_width.is_some(),
            scale,
            shadow: TextShadow::NONE,
        };
        let key = Self::make_key(params);
        let shaped = self.ensure_shaped(key, params, frame_seq);
        let size = shaped.logical_size;
        if lo >= hi {
            return TextSelectionMetrics {
                size,
                rects: Vec::new(),
            };
        }

        let line_starts = compute_line_byte_starts(text);
        let mut rects = Vec::new();
        for run in shaped.buffer.layout_runs() {
            let Some(&line_global_start) = line_starts.get(run.line_i) else {
                continue;
            };
            let line_len = run.text.len();
            let line_global_end = line_global_start + line_len;
            if hi <= line_global_start || lo >= line_global_end {
                continue;
            }

            let run_local_lo = lo.saturating_sub(line_global_start).min(line_len);
            let run_local_hi = hi.saturating_sub(line_global_start).min(line_len);
            if run_local_lo >= run_local_hi {
                continue;
            }

            let mut min_x = f32::INFINITY;
            let mut max_x = f32::NEG_INFINITY;
            for glyph in run.glyphs {
                if glyph.end <= run_local_lo || glyph.start >= run_local_hi {
                    continue;
                }
                min_x = min_x.min(glyph.x);
                max_x = max_x.max(glyph.x + glyph.w);
            }
            if !min_x.is_finite() || !max_x.is_finite() {
                let c0 = cosmic_text::Cursor::new(run.line_i, run_local_lo);
                let c1 = cosmic_text::Cursor::new(run.line_i, run_local_hi);
                if let (Some(x0), Some(x1)) = (run.cursor_position(&c0), run.cursor_position(&c1)) {
                    min_x = x0.min(x1);
                    max_x = x0.max(x1);
                }
            }
            if min_x.is_finite() && max_x.is_finite() && max_x > min_x {
                rects.push(Bounds::new(
                    LogicalPx(min_x / scale_f),
                    LogicalPx(run.line_top / scale_f),
                    LogicalPx((max_x - min_x) / scale_f),
                    LogicalPx(run.line_height / scale_f),
                ));
            }
        }

        TextSelectionMetrics { size, rects }
    }

    /// Maps a logical `(x, y)` point relative to the text origin to the nearest UTF-8 byte offset.
    pub fn hit_test_text_byte(
        &mut self,
        content: &SharedStr,
        style: TextMeasureStyle<'_>,
        point: Point,
        scale: ScaleFactor,
        frame_seq: u64,
    ) -> usize {
        let text = content.as_str();
        if text.is_empty() {
            return 0;
        }
        let scale_f = scale.as_f32();
        let px_x = point.x.0 * scale_f;
        let px_y = point.y.0 * scale_f;
        let params = TextDrawParams {
            content,
            style,
            wrap_to_width: style.max_width.is_some(),
            scale,
            shadow: TextShadow::NONE,
        };
        let key = Self::make_key(params);
        let shaped = self.ensure_shaped(key, params, frame_seq);
        let line_starts = compute_line_byte_starts(text);

        if let Some(cursor) = shaped.buffer.hit(px_x, px_y)
            && let Some(&line_start) = line_starts.get(cursor.line)
        {
            return snap_char_boundary(text, line_start.saturating_add(cursor.index));
        }

        // Fallback when pointer is outside exact glyph boxes (before start, past line end, or below).
        let mut best_line: Option<(usize, usize, f32, f32)> = None;
        for run in shaped.buffer.layout_runs() {
            let dist_y = if px_y < run.line_top {
                run.line_top - px_y
            } else if px_y > run.line_top + run.line_height {
                px_y - (run.line_top + run.line_height)
            } else {
                0.0
            };
            if best_line.is_none_or(|(_, _, best_d, _)| dist_y < best_d) {
                best_line = Some((run.line_i, run.text.len(), dist_y, run.line_w));
            }
        }
        let Some((line_i, line_len, _, _)) = best_line else {
            return 0;
        };
        let line_start = line_starts.get(line_i).copied().unwrap_or(0);
        if px_x <= 0.0 {
            line_start
        } else {
            snap_char_boundary(text, line_start.saturating_add(line_len))
        }
    }

    pub(super) fn make_key(params: TextDrawParams<'_>) -> TextShapeKey {
        let s = params.style;
        // Unwrapped left-aligned non-ellipsized text has identical layout regardless of container
        // width, so normalizing `max_width_milli` shares shaped buffers between layout and draw.
        let max_width_milli = if params.wrap_to_width
            || s.align != TextAlign::Left
            || s.overflow != TextOverflow::Clip
        {
            s.max_width.map(|w| (w.0.max(0.0) * 1000.0).round() as u32)
        } else {
            None
        };
        TextShapeKey {
            text: params.content.clone(),
            spans: s.spans.map(|sp| sp.to_vec().into_boxed_slice()),
            font_size_milli: (s.font_size.0.max(1.0) * 1000.0).round() as u32,
            line_height_milli: (s.line_height_multiplier.max(0.5) * 1000.0).round() as u32,
            max_width_milli,
            wrap_to_width: params.wrap_to_width,
            scale_120: params.scale.as_120ths(),
            font: s.font.clone(),
            align: s.align,
            bounds_mode: s.bounds_mode,
            overflow: s.overflow,
            max_lines: s.max_lines,
            underline: s.underline,
            strikethrough: s.strikethrough,
            letter_spacing_milli: (s.letter_spacing.0 * 1000.0).round() as i32,
        }
    }

    pub(super) fn prune_buffer_cache(&mut self, frame_seq: u64) {
        let stale_age = self.stale_frame_age;
        let max_cached = self.max_cached_buffers;
        self.buffer_cache
            .retain(|_, v| frame_seq.saturating_sub(v.last_used_frame) < stale_age);
        while self.buffer_cache.len() >= max_cached {
            let Some(oldest) = self
                .buffer_cache
                .iter()
                .min_by_key(|(_, v)| v.last_used_frame)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            self.buffer_cache.remove(&oldest);
        }
        if self.buffer_cache.capacity()
            > (self.buffer_cache.len().saturating_mul(4)).max(max_cached)
        {
            self.buffer_cache
                .shrink_to((self.buffer_cache.len().saturating_mul(2)).max(32));
        }
    }

    pub(super) fn ensure_shaped(
        &mut self,
        key: TextShapeKey,
        params: TextDrawParams<'_>,
        frame_seq: u64,
    ) -> &mut CachedTextBuffer {
        if self.font_system_bloated && frame_seq > self.bloated_at_frame {
            self.rebuild_font_system();
        }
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

        match buffer_cache.entry(key) {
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
        }
    }
}

pub(super) fn shape_text_buffer(
    font_system: &mut cosmic_text::FontSystem,
    swash_cache: &mut cosmic_text::SwashCache,
    seen_font_ids: &mut HashSet<fontdb::ID>,
    params: TextDrawParams<'_>,
    frame_seq: u64,
) -> (CachedTextBuffer, bool) {
    let s = params.style;
    let scale = params.scale.as_f32();
    let fs_px = (s.font_size.0.max(1.0) * scale).max(1.0);
    let lh_px = compute_line_height_px(s.font_size, s.line_height_multiplier, scale);
    let metrics = cosmic_text::Metrics::new(fs_px, lh_px);
    let mut buffer = cosmic_text::Buffer::new(font_system, metrics);

    let effective_wrap = if params.wrap_to_width
        || (s.overflow != TextOverflow::Clip && s.max_lines.is_some_and(|n| n > 1))
    {
        cosmic_text::Wrap::WordOrGlyph
    } else {
        cosmic_text::Wrap::None
    };
    buffer.set_wrap(effective_wrap);
    let ellipsize = match s.overflow {
        TextOverflow::Clip => cosmic_text::Ellipsize::None,
        TextOverflow::EllipsisStart => cosmic_text::Ellipsize::Start(
            cosmic_text::EllipsizeHeightLimit::Lines(s.max_lines.unwrap_or(1).max(1)),
        ),
        TextOverflow::EllipsisMiddle => cosmic_text::Ellipsize::Middle(
            cosmic_text::EllipsizeHeightLimit::Lines(s.max_lines.unwrap_or(1).max(1)),
        ),
        TextOverflow::EllipsisEnd => cosmic_text::Ellipsize::End(
            cosmic_text::EllipsizeHeightLimit::Lines(s.max_lines.unwrap_or(1).max(1)),
        ),
    };
    buffer.set_ellipsize(ellipsize);

    let width_px = s.max_width.map(|w| (w.0 * scale).max(1.0));
    let height_px = s.max_lines.map(|n| (n.max(1) as f32) * lh_px);
    buffer.set_size(width_px, height_px);

    let mut attrs = font_to_cosmic_attrs(s.font);
    if s.underline {
        attrs = attrs.underline(cosmic_text::UnderlineStyle::Single);
    }
    if s.strikethrough {
        attrs = attrs.strikethrough();
    }
    let tracking_em = if s.letter_spacing.0.is_finite() && s.letter_spacing.0.abs() > 1e-4 {
        Some(s.letter_spacing.0 / s.font_size.0.max(1.0))
    } else {
        None
    };
    if let Some(em) = tracking_em {
        attrs = attrs.letter_spacing(em);
    }
    let c_align = match s.align {
        TextAlign::Left => Some(cosmic_text::Align::Left),
        TextAlign::Center => Some(cosmic_text::Align::Center),
        TextAlign::Right => Some(cosmic_text::Align::Right),
    };
    if let Some(spans) = s.spans
        && !spans.is_empty()
    {
        let span_attrs: Vec<(&str, cosmic_text::Attrs<'_>)> = spans
            .iter()
            .map(|sp| {
                let mut a = match sp.font.as_ref() {
                    Some(f) => {
                        let mut fa = font_to_cosmic_attrs(f);
                        if let Some(em) = tracking_em {
                            fa = fa.letter_spacing(em);
                        }
                        if s.underline {
                            fa = fa.underline(cosmic_text::UnderlineStyle::Single);
                        }
                        if s.strikethrough {
                            fa = fa.strikethrough();
                        }
                        fa
                    }
                    None => attrs.clone(),
                };
                if let Some(c) = sp.color {
                    a = a.color(cosmic_text::Color::rgba(c.r, c.g, c.b, c.a));
                }
                if sp.underline {
                    a = a.underline(cosmic_text::UnderlineStyle::Single);
                }
                if sp.strikethrough {
                    a = a.strikethrough();
                }
                (sp.text.as_str(), a)
            })
            .collect();
        buffer.set_rich_text(span_attrs, &attrs, cosmic_text::Shaping::Advanced, c_align);
    } else {
        buffer.set_text(
            params.content.as_str(),
            &attrs,
            cosmic_text::Shaping::Advanced,
            c_align,
        );
    }
    buffer.shape_until_scroll(font_system, false);

    let mut max_w = 0.0_f32;
    let mut line_count = 0_usize;
    let mut may_have_mapped_fonts = false;
    for run in buffer.layout_runs() {
        for glyph in run.glyphs {
            if glyph.glyph_id == 0 || seen_font_ids.insert(glyph.font_id) {
                may_have_mapped_fonts = true;
            }
        }
        if let Some(limit) = s.max_lines
            && line_count >= limit.max(1)
        {
            continue;
        }
        max_w = max_w.max(run.line_w);
        line_count += 1;
    }
    let total_h = (line_count.max(1) as f32) * lh_px;
    let mut logical_size = LogicalSize::new(
        LogicalPx((max_w / scale).ceil()),
        LogicalPx((total_h / scale).ceil()),
    );
    let mut draw_offset_px = (0_i32, 0_i32);

    if s.bounds_mode == TextBoundsMode::Optical
        && !params.content.is_empty()
        && let Some((min_x, min_y, max_x, max_y)) =
            measure_optical_ink_bounds(&buffer, font_system, swash_cache)
    {
        let ink_w_px = (max_x - min_x) as f32;
        let ink_h_px = (max_y - min_y) as f32;
        logical_size = LogicalSize::new(
            LogicalPx((ink_w_px / scale).ceil()),
            LogicalPx((ink_h_px / scale).ceil()),
        );
        let offset_x = if let Some(box_w) = width_px
            && params.wrap_to_width
        {
            match s.align {
                TextAlign::Left => -min_x,
                TextAlign::Center => ((box_w - ink_w_px) * 0.5).round() as i32 - min_x,
                TextAlign::Right => (box_w - ink_w_px).round() as i32 - min_x,
            }
        } else {
            -min_x
        };
        draw_offset_px = (offset_x, -min_y);
    }

    (
        CachedTextBuffer {
            buffer,
            logical_size,
            draw_offset_px,
            last_used_frame: frame_seq,
        },
        may_have_mapped_fonts,
    )
}

fn measure_optical_ink_bounds(
    buffer: &cosmic_text::Buffer,
    font_system: &mut cosmic_text::FontSystem,
    swash_cache: &mut cosmic_text::SwashCache,
) -> Option<(i32, i32, i32, i32)> {
    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;

    for run in buffer.layout_runs() {
        for glyph in run.glyphs {
            let physical = glyph.physical((0.0, run.line_y), 1.0);
            let Some(img) = swash_cache.get_image(font_system, physical.cache_key) else {
                continue;
            };
            let w = img.placement.width as usize;
            let h = img.placement.height as usize;
            if w == 0 || h == 0 {
                continue;
            }
            let base_x = physical.x + img.placement.left;
            let base_y = physical.y - img.placement.top;
            match img.content {
                cosmic_text::SwashContent::Mask => {
                    for row in 0..h {
                        let slice = &img.data[row * w..(row + 1) * w];
                        if let Some(first) = slice.iter().position(|&a| a > 0) {
                            let last = slice.iter().rposition(|&a| a > 0).unwrap_or(first);
                            min_x = min_x.min(base_x + first as i32);
                            max_x = max_x.max(base_x + last as i32 + 1);
                            min_y = min_y.min(base_y + row as i32);
                            max_y = max_y.max(base_y + row as i32 + 1);
                        }
                    }
                }
                cosmic_text::SwashContent::Color => {
                    let row_stride = w * 4;
                    for row in 0..h {
                        let chunks = img.data[row * row_stride..(row + 1) * row_stride]
                            .as_chunks::<4>()
                            .0;
                        if let Some(first) = chunks.iter().position(|p| p[3] > 0) {
                            let last = chunks.iter().rposition(|p| p[3] > 0).unwrap_or(first);
                            min_x = min_x.min(base_x + first as i32);
                            max_x = max_x.max(base_x + last as i32 + 1);
                            min_y = min_y.min(base_y + row as i32);
                            max_y = max_y.max(base_y + row as i32 + 1);
                        }
                    }
                }
                cosmic_text::SwashContent::SubpixelMask => {
                    let row_stride = w * 3;
                    for row in 0..h {
                        let chunks = img.data[row * row_stride..(row + 1) * row_stride]
                            .as_chunks::<3>()
                            .0;
                        if let Some(first) = chunks.iter().position(|p| (p[0] | p[1] | p[2]) > 0) {
                            let last = chunks
                                .iter()
                                .rposition(|p| (p[0] | p[1] | p[2]) > 0)
                                .unwrap_or(first);
                            min_x = min_x.min(base_x + first as i32);
                            max_x = max_x.max(base_x + last as i32 + 1);
                            min_y = min_y.min(base_y + row as i32);
                            max_y = max_y.max(base_y + row as i32 + 1);
                        }
                    }
                }
            }
        }
    }

    (min_x < max_x && min_y < max_y).then_some((min_x, min_y, max_x, max_y))
}

#[inline]
fn compute_line_height_px(font_size: LogicalPx, multiplier: f32, scale: f32) -> f32 {
    let fs_px = (font_size.0.max(1.0) * scale).max(1.0);
    (fs_px * multiplier.max(0.5)).max(1.0)
}

fn font_to_cosmic_attrs(font: &Font) -> cosmic_text::Attrs<'_> {
    let family = match (&font.family, font.monospace) {
        (Some(name), _) => match name.as_str() {
            "sans-serif" | "sans serif" => cosmic_text::Family::SansSerif,
            "monospace" => cosmic_text::Family::Monospace,
            "serif" => cosmic_text::Family::Serif,
            "cursive" => cosmic_text::Family::Cursive,
            "fantasy" => cosmic_text::Family::Fantasy,
            other => cosmic_text::Family::Name(other),
        },
        (None, true) => cosmic_text::Family::Monospace,
        (None, false) => cosmic_text::Family::SansSerif,
    };
    let mut attrs = cosmic_text::Attrs::new()
        .family(family)
        .weight(cosmic_text::Weight(font.weight.to_numeric()))
        .style(match font.style {
            FontStyle::Normal => cosmic_text::Style::Normal,
            FontStyle::Italic => cosmic_text::Style::Italic,
        });
    if font.tabular_nums {
        let mut features = cosmic_text::FontFeatures::new();
        features.enable(cosmic_text::FeatureTag::new(b"tnum"));
        features.disable(cosmic_text::FeatureTag::new(b"pnum"));
        attrs = attrs.font_features(features);
    }
    attrs
}

fn compute_line_byte_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    for (idx, b) in text.bytes().enumerate() {
        if b == b'\n' {
            starts.push(idx + 1);
        }
    }
    starts
}

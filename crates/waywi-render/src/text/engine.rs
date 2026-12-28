//! Core [`TextEngine`] state, cache lifecycle, and frame reclamation.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use waywi_core::geometry::{BufferRect, LogicalSize, ScaleFactor};
use waywi_core::shared_str::SharedStr;
use waywi_ui::text::{Font, TextAlign, TextBoundsMode, TextOverflow, TextShadow, TextSpan};
use waywi_ui::traits::TextMeasureStyle;

/// Shaping and layout parameters for a single text measurement or draw call.
#[derive(Clone, Copy)]
pub struct TextDrawParams<'a> {
    pub content: &'a SharedStr,
    pub style: TextMeasureStyle<'a>,
    pub wrap_to_width: bool,
    pub scale: ScaleFactor,
    pub shadow: TextShadow,
}

impl fmt::Debug for TextDrawParams<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TextDrawParams")
            .field("content_len", &self.content.len())
            .field("wrap_to_width", &self.wrap_to_width)
            .field("scale", &self.scale)
            .finish()
    }
}

/// Premultiplied RGBA8888 destination buffer and clip rectangle for text rasterization.
pub struct TextRasterTarget<'a> {
    pub dst: &'a mut [u8],
    pub width: u32,
    pub height: u32,
    pub clip: BufferRect,
}

impl fmt::Debug for TextRasterTarget<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TextRasterTarget")
            .field("dst_len", &self.dst.len())
            .field("width", &self.width)
            .field("height", &self.height)
            .field("clip", &self.clip)
            .finish()
    }
}

/// Shared `cosmic-text` font system and glyph cache backed by a process-cached Fontconfig
/// `fontdb::Database` plus any application-registered custom font binaries.
pub struct TextEngine {
    pub(super) font_system: cosmic_text::FontSystem,
    pub(super) swash_cache: cosmic_text::SwashCache,
    pub(super) buffer_cache: HashMap<TextShapeKey, CachedTextBuffer>,
    pub(super) seen_font_ids: HashSet<fontdb::ID>,
    pub(super) locale: String,
    pub(super) load_system_fonts: bool,
    pub(super) custom_fonts: Vec<Arc<dyn AsRef<[u8]> + Send + Sync>>,
    pub(super) custom_font_revision: u64,
    pub(super) max_cached_buffers: usize,
    pub(super) stale_frame_age: u64,
    pub(super) max_mapped_font_files: usize,
    pub(super) font_system_bloated: bool,
    pub(super) bloated_at_frame: u64,
    pub(super) shadow_alpha_a: Vec<u8>,
    pub(super) shadow_alpha_b: Vec<u8>,
}

impl fmt::Debug for TextEngine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TextEngine")
            .field("locale", &self.locale)
            .field("load_system_fonts", &self.load_system_fonts)
            .field("custom_font_count", &self.custom_fonts.len())
            .field("custom_font_revision", &self.custom_font_revision)
            .field("cached_buffers", &self.buffer_cache.len())
            .field("font_system_bloated", &self.font_system_bloated)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct TextShapeKey {
    pub(super) text: SharedStr,
    pub(super) spans: Option<Box<[TextSpan]>>,
    pub(super) font_size_milli: u32,
    pub(super) line_height_milli: u32,
    pub(super) max_width_milli: Option<u32>,
    pub(super) wrap_to_width: bool,
    pub(super) scale_120: u32,
    pub(super) font: Font,
    pub(super) align: TextAlign,
    pub(super) bounds_mode: TextBoundsMode,
    pub(super) overflow: TextOverflow,
    pub(super) max_lines: Option<usize>,
    pub(super) underline: bool,
    pub(super) strikethrough: bool,
    pub(super) letter_spacing_milli: i32,
}

pub(super) struct CachedTextBuffer {
    pub(super) buffer: cosmic_text::Buffer,
    pub(super) logical_size: LogicalSize,
    pub(super) draw_offset_px: (i32, i32),
    pub(super) last_used_frame: u64,
}

impl TextEngine {
    /// Initializes a `FontSystem` from the process-cached system Fontconfig database with default limits.
    #[must_use]
    pub fn new() -> Self {
        Self::with_config(256, 60, true, 32)
    }

    /// Initializes a `FontSystem` with explicit shaping-cache limits, Fontconfig loading policy,
    /// and automatic mapped-font reclamation threshold.
    #[must_use]
    pub fn with_config(
        max_cached_buffers: usize,
        stale_frame_age: u64,
        load_system_fonts: bool,
        max_mapped_font_files: usize,
    ) -> Self {
        let locale = std::env::var("LANG")
            .unwrap_or_else(|_| "en-US".to_owned())
            .split('.')
            .next()
            .unwrap_or("en-US")
            .replace('_', "-");
        let font_system = Self::build_font_system(locale.clone(), load_system_fonts, &[]);

        Self {
            font_system,
            swash_cache: cosmic_text::SwashCache::new(),
            buffer_cache: HashMap::new(),
            seen_font_ids: HashSet::new(),
            locale,
            load_system_fonts,
            custom_fonts: Vec::new(),
            custom_font_revision: 0,
            max_cached_buffers: max_cached_buffers.max(8),
            stale_frame_age: stale_frame_age.max(1),
            max_mapped_font_files,
            font_system_bloated: false,
            bloated_at_frame: 0,
            shadow_alpha_a: Vec::new(),
            shadow_alpha_b: Vec::new(),
        }
    }

    /// Monotonically increasing revision bumped whenever custom fonts are registered.
    #[must_use]
    pub const fn custom_font_revision(&self) -> u64 {
        self.custom_font_revision
    }

    /// Reclaims mmapped fallback fonts at the end of a rendered frame if shaping triggered a
    /// fallback storm, while keeping `buffer_cache` and `swash_cache` warm so active strings do
    /// not reshape or re-scan on subsequent frames.
    pub fn finish_frame(&mut self) {
        if self.font_system_bloated {
            self.rebuild_font_system();
        }
    }

    /// Releases cached shaped buffers, glyph raster caches, and mmapped fallback fonts.
    pub fn trim(&mut self) {
        self.buffer_cache.clear();
        self.buffer_cache.shrink_to_fit();
        self.shadow_alpha_a = Vec::new();
        self.shadow_alpha_b = Vec::new();
        self.swash_cache = cosmic_text::SwashCache::new();
        if self.font_system_bloated || self.has_mapped_fonts() {
            self.rebuild_font_system();
        }
    }
}

impl Default for TextEngine {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use waywi_core::color::Color;
    use waywi_core::geometry::{LogicalPx, Point, ScaleFactor};

    #[test]
    fn unconstrained_auto_text_does_not_wrap_across_scales_or_font_loads() {
        let mut engine = TextEngine::new();
        let font = Font::monospace();
        for sample in ["[1]:", "terminal", "workspace — editor"] {
            let content = SharedStr::from(sample);
            let measured = engine.measure_text(
                &content,
                TextMeasureStyle {
                    font_size: LogicalPx(12.0),
                    line_height_multiplier: 1.15,
                    max_width: None,
                    font: &font,
                    align: TextAlign::Left,
                    bounds_mode: TextBoundsMode::Typographic,
                    overflow: TextOverflow::Clip,
                    max_lines: None,
                    spans: None,
                    underline: false,
                    strikethrough: false,
                    letter_spacing: LogicalPx::ZERO,
                },
                ScaleFactor::ONE,
                1,
            );
            for scale_120 in [120, 150] {
                let scale = match scale_120 {
                    150 => ScaleFactor::from_120ths(150),
                    _ => ScaleFactor::ONE,
                };
                let params = TextDrawParams {
                    content: &content,
                    style: TextMeasureStyle {
                        font_size: LogicalPx(12.0),
                        line_height_multiplier: 1.15,
                        max_width: Some(measured.width),
                        font: &font,
                        align: TextAlign::Left,
                        bounds_mode: TextBoundsMode::Typographic,
                        overflow: TextOverflow::Clip,
                        max_lines: None,
                        spans: None,
                        underline: false,
                        strikethrough: false,
                        letter_spacing: LogicalPx::ZERO,
                    },
                    wrap_to_width: false,
                    scale,
                    shadow: TextShadow::NONE,
                };
                let key = TextEngine::make_key(params);
                let shaped = engine.ensure_shaped(key, params, 2);
                assert_eq!(
                    shaped.buffer.layout_runs().count(),
                    1,
                    "`{sample}` wrapped unexpectedly at scale {:?}",
                    scale
                );
            }
        }
    }

    #[test]
    fn proportional_cursor_x_tracks_glyph_widths_middle_and_utf8() {
        let mut engine = TextEngine::new();
        let font = Font::sans();
        let style = TextMeasureStyle {
            font_size: LogicalPx(16.0),
            line_height_multiplier: 1.25,
            max_width: None,
            font: &font,
            align: TextAlign::Left,
            bounds_mode: TextBoundsMode::Typographic,
            overflow: TextOverflow::Clip,
            max_lines: None,
            spans: None,
            underline: false,
            strikethrough: false,
            letter_spacing: LogicalPx::ZERO,
        };

        let m_empty = engine.measure_text_cursor(&SharedStr::EMPTY, style, 0, ScaleFactor::ONE, 1);
        assert_eq!(m_empty.cursor_x, LogicalPx::ZERO);
        assert_eq!(m_empty.cursor_y, LogicalPx::ZERO);
        assert!(m_empty.line_height.0 > 16.0);

        let narrow =
            engine.measure_text_cursor(&SharedStr::from("iii"), style, 3, ScaleFactor::ONE, 2);
        let wide =
            engine.measure_text_cursor(&SharedStr::from("WWW"), style, 3, ScaleFactor::ONE, 3);
        assert!(
            narrow.cursor_x.0 > 0.0 && narrow.cursor_x.0 < wide.cursor_x.0,
            "proportional sans font must measure `iii` ({:?}) narrower than `WWW` ({:?})",
            narrow.cursor_x,
            wide.cursor_x
        );

        let mixed = SharedStr::from("iiWW");
        let start = engine.measure_text_cursor(&mixed, style, 0, ScaleFactor::ONE, 4);
        let mid = engine.measure_text_cursor(&mixed, style, 2, ScaleFactor::ONE, 4);
        let end = engine.measure_text_cursor(&mixed, style, 4, ScaleFactor::ONE, 4);
        assert_eq!(start.cursor_x, LogicalPx::ZERO);
        assert!(mid.cursor_x.0 > 0.0 && mid.cursor_x.0 < end.cursor_x.0);
        assert!(mid.cursor_x.0 < end.cursor_x.0 * 0.5);

        let multi = SharedStr::from("a\n日本");
        let line1 = engine.measure_text_cursor(&multi, style, 3, ScaleFactor::ONE, 5);
        let line1_end = engine.measure_text_cursor(&multi, style, multi.len(), ScaleFactor::ONE, 5);
        assert!(line1.cursor_y.0 >= line1.line_height.0 - 0.01);
        assert_eq!(line1.cursor_x, LogicalPx::ZERO);
        assert!(line1_end.cursor_x.0 > 0.0);
    }

    #[test]
    fn optical_bounds_tightly_frames_rendered_ink_at_origin_zero() {
        let mut engine = TextEngine::new();
        let font = Font::sans();
        let content = SharedStr::from("O");
        let typo_style = TextMeasureStyle {
            font_size: LogicalPx(24.0),
            line_height_multiplier: 1.4,
            max_width: None,
            font: &font,
            align: TextAlign::Left,
            bounds_mode: TextBoundsMode::Typographic,
            overflow: TextOverflow::Clip,
            max_lines: None,
            spans: None,
            underline: false,
            strikethrough: false,
            letter_spacing: LogicalPx::ZERO,
        };
        let optical_style = TextMeasureStyle {
            bounds_mode: TextBoundsMode::Optical,
            ..typo_style
        };

        let typo_size = engine.measure_text(&content, typo_style, ScaleFactor::ONE, 1);
        let opt_size = engine.measure_text(&content, optical_style, ScaleFactor::ONE, 1);
        assert!(opt_size.width.0 > 0.0 && opt_size.height.0 > 0.0);
        assert!(opt_size.height.0 < typo_size.height.0);

        let w = (opt_size.width.0.ceil() as u32) + 8;
        let h = (opt_size.height.0.ceil() as u32) + 8;
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let mut target = TextRasterTarget {
            dst: &mut buf,
            width: w,
            height: h,
            clip: BufferRect {
                x: 0,
                y: 0,
                width: w as i32,
                height: h as i32,
            },
        };
        engine.draw_text_premultiplied_rgba(
            &mut target,
            (4.0, 4.0),
            TextDrawParams {
                content: &content,
                style: optical_style,
                wrap_to_width: false,
                scale: ScaleFactor::ONE,
                shadow: TextShadow::NONE,
            },
            Color::WHITE,
            1.0,
            2,
        );

        let mut min_x = u32::MAX;
        let mut min_y = u32::MAX;
        let mut max_x = 0u32;
        let mut max_y = 0u32;
        for y in 0..h {
            for x in 0..w {
                if buf[((y * w + x) * 4 + 3) as usize] > 0 {
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                }
            }
        }
        assert_eq!(min_x, 4);
        assert_eq!(min_y, 4);
        assert_eq!(max_x - min_x + 1, opt_size.width.0.ceil() as u32);
        assert_eq!(max_y - min_y + 1, opt_size.height.0.ceil() as u32);
    }

    #[test]
    fn trim_rebuilds_font_system_and_unmaps_loaded_fonts() {
        let mut engine = TextEngine::new();
        assert_eq!(engine.mapped_font_file_count(), 0);
        if engine.font_system.db().is_empty() {
            return;
        }

        let font = Font::sans();
        let style = TextMeasureStyle {
            font_size: LogicalPx(14.0),
            line_height_multiplier: 1.2,
            max_width: None,
            font: &font,
            align: TextAlign::Left,
            bounds_mode: TextBoundsMode::Typographic,
            overflow: TextOverflow::Clip,
            max_lines: None,
            spans: None,
            underline: false,
            strikethrough: false,
            letter_spacing: LogicalPx::ZERO,
        };
        let first =
            engine.measure_text(&SharedStr::from("Hello WayWi"), style, ScaleFactor::ONE, 1);
        assert!(first.width.0 > 0.0);
        assert!(engine.mapped_font_file_count() > 0);
        assert!(!engine.buffer_cache.is_empty());

        engine.trim();
        assert_eq!(engine.mapped_font_file_count(), 0);
        assert!(engine.buffer_cache.is_empty());
        assert!(!engine.font_system_bloated);

        let second =
            engine.measure_text(&SharedStr::from("Hello WayWi"), style, ScaleFactor::ONE, 2);
        assert_eq!(first, second);
        assert!(engine.mapped_font_file_count() > 0);
    }

    #[test]
    fn fallback_storm_auto_reclaims_at_frame_end_while_preserving_warm_caches() {
        let mut engine = TextEngine::with_config(64, 16, true, 2);
        let unique_system_files = {
            let mut paths = HashSet::new();
            for face in engine.font_system.db().faces() {
                if let fontdb::Source::File(p) | fontdb::Source::SharedFile(p, _) = &face.source {
                    paths.insert(p.clone());
                }
            }
            paths.len()
        };
        if unique_system_files <= 2 {
            return;
        }

        let font = Font::sans();
        let style = TextMeasureStyle {
            font_size: LogicalPx(14.0),
            line_height_multiplier: 1.2,
            max_width: None,
            font: &font,
            align: TextAlign::Left,
            bounds_mode: TextBoundsMode::Typographic,
            overflow: TextOverflow::Clip,
            max_lines: None,
            spans: None,
            underline: false,
            strikethrough: false,
            letter_spacing: LogicalPx::ZERO,
        };
        let content = SharedStr::from("Alert \u{10FFFD}");
        let measured = engine.measure_text(&content, style, ScaleFactor::ONE, 1);
        assert!(measured.width.0 > 0.0);
        assert!(
            engine.mapped_font_file_count() > 2,
            "expected fallback scan to mmap > 2 system font files"
        );
        assert!(engine.font_system_bloated);

        let w = (measured.width.0.ceil() as u32).max(16);
        let h = (measured.height.0.ceil() as u32).max(16);
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        let mut target = TextRasterTarget {
            dst: &mut pixels,
            width: w,
            height: h,
            clip: BufferRect {
                x: 0,
                y: 0,
                width: w as i32,
                height: h as i32,
            },
        };
        let params = TextDrawParams {
            content: &content,
            style,
            wrap_to_width: false,
            scale: ScaleFactor::ONE,
            shadow: TextShadow::NONE,
        };
        engine.draw_text_premultiplied_rgba(&mut target, (0.0, 0.0), params, Color::WHITE, 1.0, 1);

        engine.finish_frame();
        assert_eq!(engine.mapped_font_file_count(), 0);
        assert!(!engine.font_system_bloated);
        assert_eq!(engine.buffer_cache.len(), 1);

        engine.draw_text_premultiplied_rgba(&mut target, (0.0, 0.0), params, Color::WHITE, 1.0, 2);
        assert!(!engine.font_system_bloated);
        assert!(engine.mapped_font_file_count() <= 2);

        let mut disabled = TextEngine::with_config(64, 16, true, 0);
        let _measured_disabled = disabled.measure_text(&content, style, ScaleFactor::ONE, 1);
        assert!(!disabled.font_system_bloated);
        disabled.finish_frame();
        assert!(disabled.mapped_font_file_count() > 2);
        disabled.trim();
        assert_eq!(disabled.mapped_font_file_count(), 0);
    }

    #[test]
    fn ellipsis_max_lines_rich_spans_selection_and_hit_test_work() {
        let mut engine = TextEngine::new();
        let font = Font::sans();
        let long =
            SharedStr::from("This is a very long window title that should ellipsize cleanly");
        let full_style = TextMeasureStyle {
            font_size: LogicalPx(14.0),
            line_height_multiplier: 1.25,
            max_width: Some(LogicalPx(90.0)),
            font: &font,
            align: TextAlign::Left,
            bounds_mode: TextBoundsMode::Typographic,
            overflow: TextOverflow::Clip,
            max_lines: None,
            spans: None,
            underline: false,
            strikethrough: false,
            letter_spacing: LogicalPx::ZERO,
        };
        let wrapped = engine.measure_text(&long, full_style, ScaleFactor::ONE, 1);
        let single_line = engine.measure_text(
            &long,
            TextMeasureStyle {
                overflow: TextOverflow::EllipsisEnd,
                max_lines: Some(1),
                ..full_style
            },
            ScaleFactor::ONE,
            2,
        );
        assert!(
            single_line.height.0 < wrapped.height.0,
            "1-line ellipsized text ({:?}) must be shorter than unwrapped multiline ({:?})",
            single_line,
            wrapped
        );
        assert!(single_line.width.0 <= 92.0);

        let spans = [
            TextSpan::new("R").color(Color::RED),
            TextSpan::new("B").color(Color::BLUE),
        ];
        let rich_style = TextMeasureStyle {
            max_width: None,
            spans: Some(&spans),
            ..full_style
        };
        let content = SharedStr::from("RB");
        let sz = engine.measure_text(&content, rich_style, ScaleFactor::ONE, 3);
        let w = (sz.width.0.ceil() as u32).max(16) + 8;
        let h = (sz.height.0.ceil() as u32).max(16) + 8;
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        let mut target = TextRasterTarget {
            dst: &mut pixels,
            width: w,
            height: h,
            clip: BufferRect {
                x: 0,
                y: 0,
                width: w as i32,
                height: h as i32,
            },
        };
        engine.draw_text_premultiplied_rgba(
            &mut target,
            (2.0, 2.0),
            TextDrawParams {
                content: &content,
                style: rich_style,
                wrap_to_width: false,
                scale: ScaleFactor::ONE,
                shadow: TextShadow::NONE,
            },
            Color::WHITE,
            1.0,
            3,
        );
        let (rgba, _) = pixels.as_chunks::<4>();
        let has_red = rgba.iter().any(|p| p[0] > 180 && p[2] < 40 && p[3] > 0);
        let has_blue = rgba.iter().any(|p| p[2] > 180 && p[0] < 40 && p[3] > 0);
        assert!(
            has_red && has_blue,
            "expected both red and blue span pixels"
        );

        let sample = SharedStr::from("Hello World");
        let sel_style = TextMeasureStyle {
            max_width: None,
            ..full_style
        };
        let sel = engine.measure_text_selection(&sample, sel_style, 0, 5, ScaleFactor::ONE, 4);
        assert_eq!(sel.rects.len(), 1);
        assert!(sel.rects[0].width.0 > 0.0);
        let hit_end = engine.hit_test_text_byte(
            &sample,
            sel_style,
            Point::new(LogicalPx(500.0), LogicalPx(8.0)),
            ScaleFactor::ONE,
            4,
        );
        assert_eq!(hit_end, sample.len());
        let hit_start = engine.hit_test_text_byte(
            &sample,
            sel_style,
            Point::new(LogicalPx(0.0), LogicalPx(8.0)),
            ScaleFactor::ONE,
            4,
        );
        assert_eq!(hit_start, 0);

        assert!(
            engine
                .load_font_source(Arc::new(&b"not-a-font"[..]))
                .is_err()
        );
    }

    #[test]
    fn tabular_nums_distinguishes_font_and_shapes_cleanly() {
        let mut engine = TextEngine::new();
        let prop_font = Font::sans();
        let tab_font = Font::sans().tabular_nums(true);
        assert_ne!(prop_font, tab_font);
        assert!(tab_font.tabular_nums);
        assert!(!prop_font.tabular_nums);

        let digits = SharedStr::from("12:34:56");
        fn make_style(font: &Font) -> TextMeasureStyle<'_> {
            TextMeasureStyle {
                font_size: LogicalPx(16.0),
                line_height_multiplier: 1.25,
                max_width: None,
                font,
                align: TextAlign::Left,
                bounds_mode: TextBoundsMode::Typographic,
                overflow: TextOverflow::Clip,
                max_lines: None,
                spans: None,
                underline: false,
                strikethrough: false,
                letter_spacing: LogicalPx::ZERO,
            }
        }
        let prop_size = engine.measure_text(&digits, make_style(&prop_font), ScaleFactor::ONE, 1);
        let tab_size = engine.measure_text(&digits, make_style(&tab_font), ScaleFactor::ONE, 2);
        assert!(prop_size.width.0 > 0.0 && prop_size.height.0 > 0.0);
        assert!(tab_size.width.0 > 0.0 && tab_size.height.0 > 0.0);
        // Distinct cache entries must be stored for proportional vs tabular shaping keys.
        assert!(engine.buffer_cache.len() >= 2);
    }

    #[test]
    fn blurred_text_shadow_tile_clip_decorations_and_extreme_coords() {
        let mut engine = TextEngine::new();
        let font = Font::sans();
        let content = SharedStr::from("H");
        let style = TextMeasureStyle {
            font_size: LogicalPx(24.0),
            line_height_multiplier: 1.25,
            max_width: None,
            font: &font,
            align: TextAlign::Left,
            bounds_mode: TextBoundsMode::Typographic,
            overflow: TextOverflow::Clip,
            max_lines: None,
            spans: None,
            underline: false,
            strikethrough: false,
            letter_spacing: LogicalPx::ZERO,
        };
        let blur_shadow =
            TextShadow::new(LogicalPx(4.0), LogicalPx(4.0), LogicalPx(8.0), Color::BLUE);

        // 1. Shadow placed strictly inside the margin right outside clip_x1 / clip_y1 and clip_x0 / clip_y0:
        //    previously triggered `draw_x1 <= draw_x0` underflow and `span * 4` overflow.
        let mut buf = vec![0u8; 64 * 64 * 4];
        for clip in [
            BufferRect {
                x: 0,
                y: 0,
                width: 10,
                height: 64,
            },
            BufferRect {
                x: 54,
                y: 0,
                width: 10,
                height: 64,
            },
            BufferRect {
                x: 0,
                y: 0,
                width: 64,
                height: 6,
            },
            BufferRect {
                x: 0,
                y: 58,
                width: 64,
                height: 6,
            },
        ] {
            buf.fill(0);
            let mut target = TextRasterTarget {
                dst: &mut buf,
                width: 64,
                height: 64,
                clip,
            };
            engine.draw_text_premultiplied_rgba(
                &mut target,
                (24.0, 20.0),
                TextDrawParams {
                    content: &content,
                    style,
                    wrap_to_width: false,
                    scale: ScaleFactor::ONE,
                    shadow: blur_shadow,
                },
                Color::TRANSPARENT,
                1.0,
                1,
            );
        }

        // 2. Tile-boundary split equivalence: rendering blurred shadow across two adjacent clips
        //    must match a single full-buffer pass pixel-for-pixel (no seam at x = 24).
        let mut full_buf = vec![0u8; 64 * 64 * 4];
        {
            let mut target = TextRasterTarget {
                dst: &mut full_buf,
                width: 64,
                height: 64,
                clip: BufferRect {
                    x: 0,
                    y: 0,
                    width: 64,
                    height: 64,
                },
            };
            engine.draw_text_premultiplied_rgba(
                &mut target,
                (16.0, 16.0),
                TextDrawParams {
                    content: &content,
                    style,
                    wrap_to_width: false,
                    scale: ScaleFactor::ONE,
                    shadow: blur_shadow,
                },
                Color::TRANSPARENT,
                1.0,
                2,
            );
        }
        let mut split_buf = vec![0u8; 64 * 64 * 4];
        for clip in [
            BufferRect {
                x: 0,
                y: 0,
                width: 24,
                height: 64,
            },
            BufferRect {
                x: 24,
                y: 0,
                width: 40,
                height: 64,
            },
        ] {
            let mut target = TextRasterTarget {
                dst: &mut split_buf,
                width: 64,
                height: 64,
                clip,
            };
            engine.draw_text_premultiplied_rgba(
                &mut target,
                (16.0, 16.0),
                TextDrawParams {
                    content: &content,
                    style,
                    wrap_to_width: false,
                    scale: ScaleFactor::ONE,
                    shadow: blur_shadow,
                },
                Color::TRANSPARENT,
                1.0,
                3,
            );
        }
        assert_eq!(
            full_buf, split_buf,
            "blurred text shadow split across tile boundary must match single-pass render"
        );

        // 3. Underlined whitespace with blurred shadow must include decoration bounds and render ink.
        let spaces = SharedStr::from("   ");
        let underlined_style = TextMeasureStyle {
            underline: true,
            ..style
        };
        let mut deco_buf = vec![0u8; 64 * 64 * 4];
        {
            let mut target = TextRasterTarget {
                dst: &mut deco_buf,
                width: 64,
                height: 64,
                clip: BufferRect {
                    x: 0,
                    y: 0,
                    width: 64,
                    height: 64,
                },
            };
            engine.draw_text_premultiplied_rgba(
                &mut target,
                (8.0, 12.0),
                TextDrawParams {
                    content: &spaces,
                    style: underlined_style,
                    wrap_to_width: false,
                    scale: ScaleFactor::ONE,
                    shadow: blur_shadow,
                },
                Color::TRANSPARENT,
                1.0,
                4,
            );
        }
        assert!(
            deco_buf.as_chunks::<4>().0.iter().any(|p| p[3] > 0),
            "underlined whitespace with blurred shadow must render blurred decoration shadow"
        );

        // 4. Far off-screen coordinates must never overflow or panic.
        for origin in [
            (-1e7_f32, 1e7_f32),
            (1e7_f32, -1e7_f32),
            (1e12_f32, 1e12_f32),
        ] {
            buf.fill(0);
            let mut target = TextRasterTarget {
                dst: &mut buf,
                width: 64,
                height: 64,
                clip: BufferRect {
                    x: 0,
                    y: 0,
                    width: 64,
                    height: 64,
                },
            };
            engine.draw_text_premultiplied_rgba(
                &mut target,
                origin,
                TextDrawParams {
                    content: &content,
                    style,
                    wrap_to_width: false,
                    scale: ScaleFactor::ONE,
                    shadow: blur_shadow,
                },
                Color::WHITE,
                1.0,
                5,
            );
            assert!(buf.iter().all(|&b| b == 0));
        }
    }
}

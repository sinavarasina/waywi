//! Consolidated headless integration tests for `waywi-render`.

#[cfg(feature = "renderer-software")]
use std::collections::HashMap;
#[cfg(feature = "renderer-software")]
use std::time::Instant;

#[cfg(feature = "renderer-software")]
use waywi_core::arena::FrameArenaPool;
#[cfg(feature = "renderer-software")]
use waywi_core::color::Color;
#[cfg(feature = "renderer-software")]
use waywi_core::display::{Output, OutputId, OutputInfo};
#[cfg(feature = "renderer-software")]
use waywi_core::geometry::{BufferPx, BufferRect, LogicalPx, LogicalSize, ScaleFactor};
#[cfg(feature = "renderer-software")]
use waywi_core::memory::{BufferRetention, MemoryConfig};
#[cfg(feature = "renderer-software")]
use waywi_core::shared_str::SharedStr;
#[cfg(feature = "renderer-software")]
use waywi_render::ActiveRenderer;
use waywi_render::asset::{AssetCache, AssetRetention, ImageFormat, decode};
#[cfg(feature = "renderer-software")]
use waywi_render::backend::{FrameScene, RenderBackend, RendererPreference};
#[cfg(feature = "renderer-software")]
use waywi_ui::elements::container;
#[cfg(feature = "renderer-software")]
use waywi_ui::input::ElementProps;
#[cfg(feature = "renderer-software")]
use waywi_ui::reconcile::{ReconcileTargets, Reconciler};
#[cfg(feature = "renderer-software")]
use waywi_ui::style::{
    Border, BorderSides, BoxShadow, BoxStyle, CornerRadius, Dash, Fill, Outline,
};
#[cfg(feature = "renderer-software")]
use waywi_ui::surface::{Surface, SurfaceProps, Surfaces};
#[cfg(feature = "renderer-software")]
use waywi_ui::traits::NullTextMeasurer;

#[test]
fn corrupt_and_oversized_asset_inputs_fail_honestly() {
    assert!(decode::detect_format(b"", None).is_err());
    assert!(decode::detect_format(b"not-an-image", None).is_err());
    assert!(decode::validate_dimensions(0, 10).is_err());
    assert!(decode::validate_dimensions(10, 0).is_err());
    assert!(decode::validate_dimensions(32_768, 16).is_err());

    for fmt in [
        ImageFormat::Png,
        ImageFormat::Jpeg,
        ImageFormat::Svg,
        ImageFormat::Gif,
        ImageFormat::Webp,
    ] {
        assert!(decode::decode_image_bytes(b"corrupt-payload", fmt, 1).is_err());
    }
}

#[test]
fn raw_rgba_asset_roundtrip_and_retention() {
    let mut cache = AssetCache::new();
    let asset = cache
        .insert_raw_pixels(
            2,
            1,
            8,
            waywi_render::RawPixelFormat::Rgba8Straight,
            &[200, 0, 0, 128, 0, 255, 0, 255],
        )
        .expect("load raw RGBA");
    assert_eq!(asset.width, 2);
    assert_eq!(asset.height, 1);
    let decoded = cache.get(asset.id).expect("cached asset");
    assert_eq!(decoded.pixels.len(), 8);
    // Semi-transparent red is premultiplied.
    assert!((i32::from(decoded.pixels[0]) - 100).abs() <= 1);
    assert_eq!(decoded.pixels[3], 128);
    assert_eq!(&decoded.pixels[4..8], &[0, 255, 0, 255]);

    // Raw pixel assets cannot be reclaimed because they have no backing source to re-decode.
    assert!(!cache.set_retention(asset.id, AssetRetention::ReclaimAfterPresent));
    assert_eq!(cache.retention(asset.id), Some(AssetRetention::KeepDecoded));
    assert!(cache.unload(asset.id));
    assert!(cache.get(asset.id).is_none());
}

#[cfg(feature = "renderer-software")]
#[test]
fn software_renderer_renders_box_deterministically() {
    let mut renderer = ActiveRenderer::from_preference(
        RendererPreference::Software,
        None,
        &MemoryConfig::default(),
    )
    .expect("initialize software renderer");
    assert!(!renderer.is_gpu_active());

    let mut pool = FrameArenaPool::new();
    let _arena_guard = pool.enter_scope();
    let mut reconciler: Reconciler<()> = Reconciler::new();
    let assets = AssetCache::new();
    let outputs = [OutputInfo {
        id: OutputId(1),
        logical_size: LogicalSize::new(LogicalPx(1280.0), LogicalPx(720.0)),
        scale_factor: ScaleFactor::ONE,
        ..OutputInfo::default()
    }];
    let configured = HashMap::new();
    let scales = HashMap::new();
    let app_name = SharedStr::from_static("waywi-render-test");
    let targets = ReconcileTargets {
        outputs: &outputs,
        configured_sizes: &configured,
        surface_scales: &scales,
        default_buffer_retention: BufferRetention::Retain,
        app_name: &app_name,
    };
    let surfaces: Surfaces<()> = Surfaces::one(
        Surface::panel("bar", Output::Id(OutputId(1)))
            .size((LogicalPx(16.0), LogicalPx(16.0)))
            .background(Color::TRANSPARENT)
            .child(
                container()
                    .width(LogicalPx(16.0))
                    .height(LogicalPx(16.0))
                    .style(BoxStyle {
                        fill: Fill::Solid(Color::rgba(10, 20, 240, 255)),
                        ..BoxStyle::default()
                    }),
            ),
    );

    let mut measurer = NullTextMeasurer;
    let report = reconciler.reconcile(surfaces, &targets, &mut measurer, &assets, Instant::now());
    assert_eq!(report.created_surfaces.len(), 1);
    let key = report.created_surfaces[0];
    let surface = reconciler.surfaces.get(&key).expect("created surface");
    assert!(!surface.commands.is_empty());

    let mut argb = vec![0u8; 16 * 16 * 4];
    renderer
        .render_argb8888(
            &mut argb,
            BufferPx(16),
            BufferPx(16),
            &[BufferRect {
                x: 0,
                y: 0,
                width: 16,
                height: 16,
            }],
            FrameScene {
                scale: ScaleFactor::ONE,
                background: Color::TRANSPARENT,
                commands: &surface.commands,
                assets: &assets,
                frame_seq: 1,
            },
        )
        .expect("render offscreen");

    // wl_shm Argb8888 little-endian is [B, G, R, A].
    assert_eq!(&argb[0..4], &[240, 20, 10, 255]);
    renderer.trim_memory();
}

#[cfg(feature = "renderer-software")]
fn render_single_element(
    width: u32,
    height: u32,
    scale: ScaleFactor,
    child: waywi_ui::elements::Element<()>,
) -> Vec<u8> {
    let assets = AssetCache::new();
    render_single_element_with_assets(width, height, scale, child, &assets)
}

#[cfg(feature = "renderer-software")]
fn render_single_element_with_assets(
    width: u32,
    height: u32,
    scale: ScaleFactor,
    child: waywi_ui::elements::Element<()>,
    assets: &AssetCache,
) -> Vec<u8> {
    let mut renderer = ActiveRenderer::from_preference(
        RendererPreference::Software,
        None,
        &MemoryConfig::default(),
    )
    .expect("initialize software renderer");
    let mut pool = FrameArenaPool::new();
    let _arena_guard = pool.enter_scope();
    let mut reconciler: Reconciler<()> = Reconciler::new();
    let buf_w = (width as f32 * scale.as_f32()).round() as u32;
    let buf_h = (height as f32 * scale.as_f32()).round() as u32;
    let outputs = [OutputInfo {
        id: OutputId(1),
        logical_size: LogicalSize::new(LogicalPx(1280.0), LogicalPx(720.0)),
        scale_factor: scale,
        ..OutputInfo::default()
    }];
    let configured = HashMap::new();
    let scales = HashMap::new();
    let app_name = SharedStr::from_static("waywi-render-test");
    let targets = ReconcileTargets {
        outputs: &outputs,
        configured_sizes: &configured,
        surface_scales: &scales,
        default_buffer_retention: BufferRetention::Retain,
        app_name: &app_name,
    };
    let surfaces: Surfaces<()> = Surfaces::one(
        Surface::panel("test", Output::Id(OutputId(1)))
            .size((LogicalPx(width as f32), LogicalPx(height as f32)))
            .background(Color::TRANSPARENT)
            .child(child),
    );
    let mut measurer = NullTextMeasurer;
    let report = reconciler.reconcile(surfaces, &targets, &mut measurer, assets, Instant::now());
    let key = report.created_surfaces[0];
    let surface = reconciler.surfaces.get(&key).expect("created surface");
    let mut argb = vec![0u8; (buf_w as usize) * (buf_h as usize) * 4];
    renderer
        .render_argb8888(
            &mut argb,
            BufferPx(buf_w as i32),
            BufferPx(buf_h as i32),
            &[BufferRect {
                x: 0,
                y: 0,
                width: buf_w as i32,
                height: buf_h as i32,
            }],
            FrameScene {
                scale,
                background: Color::TRANSPARENT,
                commands: &surface.commands,
                assets,
                frame_seq: 1,
            },
        )
        .expect("render offscreen");
    argb
}

#[cfg(feature = "renderer-software")]
fn pixel_bgra(buf: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let idx = ((y * width + x) as usize) * 4;
    [buf[idx], buf[idx + 1], buf[idx + 2], buf[idx + 3]]
}

#[cfg(feature = "renderer-software")]
#[test]
fn rounded_per_side_border_does_not_protrude_and_avoids_corner_double_blend() {
    // 1. Single top border on a rounded 40x40 box (radius 16px, top border 4px red).
    // Corner pixel (0, 0) lies strictly outside the rounded arc and MUST stay transparent.
    let single_top = render_single_element(
        40,
        40,
        ScaleFactor::ONE,
        container()
            .width(LogicalPx(40.0))
            .height(LogicalPx(40.0))
            .corner_radius(CornerRadius::all(LogicalPx(16.0)))
            .border_sides(BorderSides::per_side(
                Border::new(LogicalPx(4.0), Color::RED),
                Border::NONE,
                Border::NONE,
                Border::NONE,
            ))
            .into(),
    );
    assert_eq!(
        pixel_bgra(&single_top, 40, 0, 0)[3],
        0,
        "rounded per-side top border must not protrude into outer corner (0, 0)"
    );
    assert_eq!(
        pixel_bgra(&single_top, 40, 39, 0)[3],
        0,
        "rounded per-side top border must not protrude into outer corner (39, 0)"
    );
    // Top center (20, 2) must be opaque red (BGRA = [0, 0, 255, 255]).
    assert_eq!(pixel_bgra(&single_top, 40, 20, 2), [0, 0, 255, 255]);
    // Interior center (20, 20) and bottom edge (20, 38) must remain transparent.
    assert_eq!(pixel_bgra(&single_top, 40, 20, 20)[3], 0);
    assert_eq!(pixel_bgra(&single_top, 40, 20, 38)[3], 0);

    // 2. Two adjacent semi-transparent borders (alpha 128) on sharp corners must not double-blend.
    let semi = render_single_element(
        32,
        32,
        ScaleFactor::ONE,
        container()
            .width(LogicalPx(32.0))
            .height(LogicalPx(32.0))
            .border_sides(BorderSides::per_side(
                Border::new(LogicalPx(8.0), Color::rgba(255, 0, 0, 128)),
                Border::NONE,
                Border::NONE,
                Border::new(LogicalPx(8.0), Color::rgba(255, 0, 0, 128)),
            ))
            .into(),
    );
    let corner_alpha = pixel_bgra(&semi, 32, 2, 2)[3];
    assert!(
        (i16::from(corner_alpha) - 128).abs() <= 2,
        "adjacent semi-transparent borders double-blended at corner: alpha={corner_alpha}"
    );

    // 3. Four distinct colors with rounded corners at 2x HiDPI scale.
    let four_colors = render_single_element(
        40,
        40,
        ScaleFactor::from_integer(2),
        container()
            .width(LogicalPx(40.0))
            .height(LogicalPx(40.0))
            .corner_radius(CornerRadius::all(LogicalPx(12.0)))
            .border_sides(BorderSides::per_side(
                Border::new(LogicalPx(4.0), Color::RED),
                Border::new(LogicalPx(4.0), Color::GREEN),
                Border::new(LogicalPx(4.0), Color::BLUE),
                Border::new(LogicalPx(4.0), Color::WHITE),
            ))
            .into(),
    );
    assert_eq!(pixel_bgra(&four_colors, 80, 0, 0)[3], 0);
    assert_eq!(pixel_bgra(&four_colors, 80, 40, 4), [0, 0, 255, 255]); // Top = RED
    assert_eq!(pixel_bgra(&four_colors, 80, 76, 40), [0, 255, 0, 255]); // Right = GREEN
    assert_eq!(pixel_bgra(&four_colors, 80, 40, 76), [255, 0, 0, 255]); // Bottom = BLUE
    assert_eq!(pixel_bgra(&four_colors, 80, 4, 40), [255, 255, 255, 255]); // Left = WHITE
    assert_eq!(pixel_bgra(&four_colors, 80, 40, 40)[3], 0); // Interior transparent
}

#[cfg(feature = "renderer-software")]
#[test]
fn inset_shadow_outline_and_dashed_border_render_accurately() {
    use waywi_core::geometry::Position;

    // 1. Inset shadow must stay strictly inside the box bounds and paint over the fill.
    let inset = render_single_element(
        60,
        60,
        ScaleFactor::ONE,
        container()
            .position(Position::absolute(LogicalPx(10.0), LogicalPx(10.0)))
            .width(LogicalPx(40.0))
            .height(LogicalPx(40.0))
            .fill(Color::WHITE)
            .shadow(BoxShadow::inset(
                LogicalPx(6.0),
                LogicalPx(6.0),
                LogicalPx(0.0),
                Color::RED,
            ))
            .into(),
    );
    // Outside the box at (5, 5) must stay transparent (no shadow leakage!).
    assert_eq!(pixel_bgra(&inset, 60, 5, 5)[3], 0);
    // Inside top-left inset strip (12, 12) must be red (BGRA = [0, 0, 255, 255]).
    assert_eq!(pixel_bgra(&inset, 60, 12, 12), [0, 0, 255, 255]);
    // Inside unshadowed bottom-right region (40, 40) must remain white.
    assert_eq!(pixel_bgra(&inset, 60, 40, 40), [255, 255, 255, 255]);

    // 2. Non-layout Outline draws outside the box at `offset` without shifting interior fill.
    let outlined = render_single_element(
        60,
        60,
        ScaleFactor::ONE,
        container()
            .position(Position::absolute(LogicalPx(16.0), LogicalPx(16.0)))
            .width(LogicalPx(28.0))
            .height(LogicalPx(28.0))
            .fill(Color::BLUE)
            .outline(Outline::new(LogicalPx(3.0), Color::GREEN).offset(LogicalPx(4.0)))
            .into(),
    );
    // Gap pixel between box (y=16) and outline inner edge (y=12) at (30, 14) is transparent.
    assert_eq!(pixel_bgra(&outlined, 60, 30, 14)[3], 0);
    // Outline ring at y in [9..12) -> (30, 10) is green (BGRA = [0, 255, 0, 255]).
    assert_eq!(pixel_bgra(&outlined, 60, 30, 10), [0, 255, 0, 255]);
    // Interior at (30, 30) is blue (BGRA = [255, 0, 0, 255]).
    assert_eq!(pixel_bgra(&outlined, 60, 30, 30), [255, 0, 0, 255]);

    // 3. Dashed border alternates painted dashes and transparent gaps along the top edge.
    let dashed = render_single_element(
        60,
        40,
        ScaleFactor::ONE,
        container()
            .width(LogicalPx(60.0))
            .height(LogicalPx(40.0))
            .border(LogicalPx(4.0), Color::WHITE)
            .border_dash(Dash::new([LogicalPx(8.0), LogicalPx(8.0)]))
            .into(),
    );
    let mut painted = 0usize;
    let mut gaps = 0usize;
    for x in 4..56 {
        let a = pixel_bgra(&dashed, 60, x, 2)[3];
        if a > 200 {
            painted += 1;
        } else if a < 20 {
            gaps += 1;
        }
    }
    assert!(
        painted > 10 && gaps > 10,
        "dashed border expected alternating dashes and gaps, got painted={painted}, gaps={gaps}"
    );
}

#[cfg(feature = "renderer-software")]
#[test]
fn image_tint_and_corner_radius_render_accurately() {
    use waywi_ui::image::Image;

    let mut assets = AssetCache::new();
    let white_16x16 = vec![255u8; 16 * 16 * 4];
    let asset = assets
        .insert_raw_pixels(
            16,
            16,
            16 * 4,
            waywi_render::RawPixelFormat::Rgba8Straight,
            &white_16x16,
        )
        .expect("insert white test image");

    // 1. Multiplicative semi-transparent red tint + rounded corners.
    let tinted = render_single_element_with_assets(
        32,
        32,
        ScaleFactor::ONE,
        Image::new(asset)
            .width(LogicalPx(32.0))
            .height(LogicalPx(32.0))
            .tint(Color::rgba(255, 0, 0, 128))
            .corner_radius(CornerRadius::all(LogicalPx(10.0)))
            .into(),
        &assets,
    );
    // Outer rounded corner (0, 0) must be clipped away (transparent).
    assert_eq!(pixel_bgra(&tinted, 32, 0, 0)[3], 0);
    // Center pixel (16, 16) must be premultiplied red at ~50% alpha: BGRA ≈ [0, 0, 128, 128].
    let center = pixel_bgra(&tinted, 32, 16, 16);
    assert_eq!(center[0], 0);
    assert_eq!(center[1], 0);
    assert!((i16::from(center[2]) - 128).abs() <= 2, "center={center:?}");
    assert!((i16::from(center[3]) - 128).abs() <= 2, "center={center:?}");

    // 2. Zero-alpha tint skips drawing cleanly.
    let invisible = render_single_element_with_assets(
        16,
        16,
        ScaleFactor::ONE,
        Image::new(asset)
            .width(LogicalPx(16.0))
            .height(LogicalPx(16.0))
            .tint(Color::rgba(0, 255, 0, 0))
            .into(),
        &assets,
    );
    assert!(invisible.iter().all(|&b| b == 0));

    // 3. Rounded image with zero-width box or off-tile position never leaks unclipped pixels.
    let zero_box = render_single_element_with_assets(
        16,
        16,
        ScaleFactor::ONE,
        Image::new(asset)
            .width(LogicalPx(0.0))
            .height(LogicalPx(16.0))
            .corner_radius(CornerRadius::all(LogicalPx(4.0)))
            .into(),
        &assets,
    );
    assert!(zero_box.iter().all(|&b| b == 0));
}

#[cfg(all(feature = "renderer-software", feature = "text"))]
#[test]
fn text_shadow_renders_sharp_and_blurred_offset_pixels() {
    use waywi_ui::text::{Text, TextShadow};

    // 1. Sharp red shadow offset down-right from white foreground text.
    let sharp = render_single_element(
        64,
        48,
        ScaleFactor::ONE,
        Text::new("H")
            .font_size(LogicalPx(24.0))
            .color(Color::WHITE)
            .shadow(TextShadow::new(
                LogicalPx(10.0),
                LogicalPx(8.0),
                LogicalPx(0.0),
                Color::RED,
            ))
            .into(),
    );
    let (pixels, _) = sharp.as_chunks::<4>();
    let has_white_fg = pixels
        .iter()
        .any(|p| p[0] > 200 && p[1] > 200 && p[2] > 200 && p[3] > 200);
    let has_red_shadow = pixels
        .iter()
        .any(|p| p[0] < 30 && p[1] < 30 && p[2] > 180 && p[3] > 180);
    assert!(
        has_white_fg && has_red_shadow,
        "expected both white foreground glyph and sharp red shadow pixels"
    );

    // 2. Blurred blue shadow produces soft semi-transparent blue halo pixels.
    let blurred = render_single_element(
        64,
        48,
        ScaleFactor::ONE,
        Text::new("H")
            .font_size(LogicalPx(24.0))
            .color(Color::WHITE)
            .shadow(TextShadow::new(
                LogicalPx(10.0),
                LogicalPx(8.0),
                LogicalPx(4.0),
                Color::BLUE,
            ))
            .into(),
    );
    let (bpixels, _) = blurred.as_chunks::<4>();
    let has_soft_blue_shadow = bpixels
        .iter()
        .any(|p| p[0] > 20 && p[1] < 15 && p[2] < 15 && p[3] > 10 && p[3] < 240);
    assert!(
        has_soft_blue_shadow,
        "expected blurred semi-transparent blue shadow pixels"
    );
}

#[cfg(feature = "renderer-software")]
#[test]
fn painter_transforms_rounded_clip_gradient_stroke_and_blend_modes_render_accurately() {
    use std::f32::consts::FRAC_PI_2;
    use waywi_core::geometry::Bounds;
    use waywi_ui::canvas::Canvas;
    use waywi_ui::style::{BlendMode, LinearGradient};

    // 1. Transform stack (translate -> rotate(+90 deg CW) -> scale(2, 1)) + save/restore.
    let transformed = render_single_element(
        64,
        64,
        ScaleFactor::ONE,
        Canvas::new((LogicalPx(64.0), LogicalPx(64.0)), move |p| {
            p.save();
            p.translate(LogicalPx(32.0), LogicalPx(32.0));
            p.rotate(FRAC_PI_2);
            p.scale(2.0, 1.0);
            // Local (x in [0..10], y in [0..6]) maps under T * R(+90) * S(2,1) to:
            //   x' = 32 - y in [26..32], y' = 32 + 2*x in [32..52].
            p.fill_rect(
                Bounds::new(
                    LogicalPx(0.0),
                    LogicalPx(0.0),
                    LogicalPx(10.0),
                    LogicalPx(6.0),
                ),
                Color::RED,
            );
            p.restore();
            // After restore, transform is identity again.
            p.fill_rect(
                Bounds::new(
                    LogicalPx(2.0),
                    LogicalPx(2.0),
                    LogicalPx(6.0),
                    LogicalPx(6.0),
                ),
                Color::BLUE,
            );
        })
        .into(),
    );
    assert_eq!(pixel_bgra(&transformed, 64, 29, 42), [0, 0, 255, 255]); // Transformed RED
    assert_eq!(pixel_bgra(&transformed, 64, 42, 35)[3], 0); // Unrotated spot stays empty
    assert_eq!(pixel_bgra(&transformed, 64, 4, 4), [255, 0, 0, 255]); // Restored BLUE

    // 2. Rounded clip masks off corners.
    let clipped = render_single_element(
        40,
        40,
        ScaleFactor::ONE,
        Canvas::new((LogicalPx(40.0), LogicalPx(40.0)), |p| {
            p.clip_rounded_rect(
                Bounds::new(
                    LogicalPx(0.0),
                    LogicalPx(0.0),
                    LogicalPx(40.0),
                    LogicalPx(40.0),
                ),
                CornerRadius::all(LogicalPx(14.0)),
            );
            p.fill_rect(
                Bounds::new(
                    LogicalPx(0.0),
                    LogicalPx(0.0),
                    LogicalPx(40.0),
                    LogicalPx(40.0),
                ),
                Color::GREEN,
            );
        })
        .into(),
    );
    assert_eq!(pixel_bgra(&clipped, 40, 0, 0)[3], 0);
    assert_eq!(pixel_bgra(&clipped, 40, 20, 20), [0, 255, 0, 255]);

    // 3. Gradient stroke along a horizontal line shifts smoothly from red to blue.
    let grad_stroke = render_single_element(
        60,
        20,
        ScaleFactor::ONE,
        Canvas::new((LogicalPx(60.0), LogicalPx(20.0)), |p| {
            p.stroke_line(
                LogicalPx(4.0),
                LogicalPx(10.0),
                LogicalPx(56.0),
                LogicalPx(10.0),
                LogicalPx(6.0),
                LinearGradient::horizontal(Color::RED, Color::BLUE),
            );
        })
        .into(),
    );
    let left_px = pixel_bgra(&grad_stroke, 60, 8, 10);
    let right_px = pixel_bgra(&grad_stroke, 60, 52, 10);
    assert!(left_px[2] > 200 && left_px[0] < 60, "left={left_px:?}");
    assert!(right_px[0] > 200 && right_px[2] < 60, "right={right_px:?}");

    // 4. BlendMode::DestinationOut cuts a hole only in the canvas layer, revealing parent BLUE.
    let cutout = render_single_element(
        40,
        40,
        ScaleFactor::ONE,
        container()
            .width(LogicalPx(40.0))
            .height(LogicalPx(40.0))
            .fill(Color::BLUE)
            .child(Canvas::new((LogicalPx(40.0), LogicalPx(40.0)), |p| {
                p.fill_rect(
                    Bounds::new(
                        LogicalPx(0.0),
                        LogicalPx(0.0),
                        LogicalPx(40.0),
                        LogicalPx(40.0),
                    ),
                    Color::RED,
                );
                p.set_blend_mode(BlendMode::DestinationOut);
                p.fill_rect(
                    Bounds::new(
                        LogicalPx(12.0),
                        LogicalPx(12.0),
                        LogicalPx(16.0),
                        LogicalPx(16.0),
                    ),
                    Color::WHITE,
                );
            }))
            .into(),
    );
    // Outer ring is canvas RED.
    assert_eq!(pixel_bgra(&cutout, 40, 4, 4), [0, 0, 255, 255]);
    // Inner cutout reveals parent container BLUE (not transparent!).
    assert_eq!(pixel_bgra(&cutout, 40, 20, 20), [255, 0, 0, 255]);
}

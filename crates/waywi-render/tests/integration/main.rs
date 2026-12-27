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
use waywi_ui::style::{BoxStyle, Fill};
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

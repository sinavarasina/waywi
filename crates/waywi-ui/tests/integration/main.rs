//! Consolidated integration & property tests for `waywi-ui` (Layer 1).
//!
//! Tests run completely headlessly without `tiny-skia`, `cosmic-text`, `wgpu`, or `wayland-client`.

use std::collections::HashMap;
use std::time::Instant;

use proptest::prelude::*;
use waywi_core::arena::FrameArenaPool;
use waywi_core::color::Color;
use waywi_core::display::{Output, OutputId, OutputInfo};
use waywi_core::geometry::{
    Align, Axis, Edges, Justify, Length, LogicalSize, ScaleFactor, Size, Track, pct, px,
};
use waywi_core::memory::BufferRetention;
use waywi_core::shared_str::SharedStr;
use waywi_ui::canvas::Painter;
use waywi_ui::elements::{
    Container, Element, IntoElement, canvas, column, container, grid, memo, row, stack, text, wrap,
};
use waywi_ui::input::{ElementProps, IntoElementKey, Key, KeyEvent, Modifiers, MouseButton};
use waywi_ui::memo::{MemoStore, enter_memo_scope};
use waywi_ui::reconcile::{ReconcileTargets, Reconciler};
use waywi_ui::surface::{
    LayerSurface, LockSurface, PopupPositioner, PopupSurface, Surface, SurfaceProps, Surfaces,
    WindowDecoration, WindowSurface,
};
use waywi_ui::traits::{CanvasOp, NullAssetMetadata, NullTextMeasurer, RecordingCanvasSink};

fn default_outputs() -> Vec<OutputInfo> {
    vec![OutputInfo {
        id: OutputId(1),
        logical_size: LogicalSize::new(px(1280.0), px(720.0)),
        scale_factor: ScaleFactor::ONE,
        ..OutputInfo::default()
    }]
}

fn reconcile_once<M: Clone + 'static>(
    reconciler: &mut Reconciler<M>,
    memo_store: &mut MemoStore,
    outputs: &[OutputInfo],
    build: impl FnOnce() -> Surfaces<M>,
) -> waywi_ui::reconcile::ReconcileReport<M> {
    let mut pool = FrameArenaPool::new();
    let _arena_guard = pool.enter_scope();
    let _memo_guard = enter_memo_scope(memo_store);
    let surfaces = build();
    let configured = HashMap::new();
    let scales = HashMap::new();
    let app_name = SharedStr::from_static("waywi-ui-test");
    let targets = ReconcileTargets {
        outputs,
        configured_sizes: &configured,
        surface_scales: &scales,
        default_buffer_retention: BufferRetention::Retain,
        app_name: &app_name,
    };
    let mut measurer = NullTextMeasurer;
    let assets = NullAssetMetadata;
    reconciler.reconcile(surfaces, &targets, &mut measurer, &assets, Instant::now())
}

// ---- 1. Declarative Neutral UI & Custom `IntoElement` Components ----

struct NeutralChip {
    label: &'static str,
    highlighted: bool,
}

impl IntoElement<&'static str> for NeutralChip {
    fn into_element(self) -> Element<&'static str> {
        row()
            .key(self.label)
            .padding(Edges::xy(px(8.0), px(4.0)))
            .height(px(28.0))
            .when(self.highlighted, |c| c.fill(Color::BLUE))
            .on_click(self.label)
            .child(text(self.label).color(Color::WHITE))
            .into_element()
    }
}

#[test]
fn declarative_into_element_combinators_and_role_surfaces_reconcile_cleanly() {
    let outputs = default_outputs();
    let mut reconciler = Reconciler::<&'static str>::new();
    let mut memo_store = MemoStore::default();

    let opt_extra: Option<&'static str> = Some("extra");
    let report = reconcile_once(&mut reconciler, &mut memo_store, &outputs, || {
        Surfaces::one(
            LayerSurface::panel("bar", Output::Primary)
                .height(px(36.0))
                .child(
                    row()
                        .gap(px(6.0))
                        .child(NeutralChip {
                            label: "alpha",
                            highlighted: true,
                        })
                        .maybe_child(opt_extra.map(|lbl| NeutralChip {
                            label: lbl,
                            highlighted: false,
                        }))
                        .child_if(false, || text("never"))
                        .child(memo("cached", &1u32, |_| text("memoized").width(px(60.0)))),
                ),
        )
        .surface(
            WindowSurface::new("win")
                .title("Inspector")
                .decoration(WindowDecoration::Client)
                .size((px(320.0), px(200.0)))
                .child(container().width(pct(50.0)).height(px(40.0))),
        )
        .surface(
            PopupSurface::new("menu", "bar")
                .positioner(PopupPositioner::default())
                .popup_grab(true)
                .size((px(120.0), px(80.0)))
                .child(stack().child(text("item"))),
        )
        .surface(LockSurface::new("lock", Output::Primary).background(Color::BLACK))
    });

    assert_eq!(report.created_surfaces.len(), 4);
    assert_eq!(reconciler.surfaces.len(), 4);
    assert!(reconciler.arena.live_count() >= 6);

    // Clicking the custom `IntoElement` chip at (10, 10) dispatches its message cleanly.
    let bar_rk = report.created_surfaces[0];
    let disp = reconciler.surfaces[&bar_rk]
        .dispatch_click_at(waywi_core::geometry::Point::new(px(10.0), px(10.0)));
    assert_eq!(disp.on_click, Some("alpha"));

    // Window child has width = 50% of 320 = 160px, height = 40px.
    let win_rk = report.created_surfaces[1];
    let win_root = reconciler.surfaces[&win_rk]
        .roots
        .first
        .expect("window root");
    let b = reconciler.arena.geom(win_root).bounds;
    assert!((b.width.0 - 160.0).abs() < 1e-3);
    assert!((b.height.0 - 40.0).abs() < 1e-3);
}

// ---- 2. Canvas Backend-Agnostic Recording (Zero `tiny-skia`, Zero `unsafe`) ----

#[test]
fn canvas_painter_records_ops_without_unsafe_or_renderer_deps() {
    let mut pool = FrameArenaPool::new();
    let _guard = pool.enter_scope();

    let el: Element<()> = canvas((px(100.0), px(50.0)), |p: &mut Painter<'_>| {
        p.clear(Color::BLACK);
        p.save();
        p.fill_rect(
            waywi_core::geometry::Bounds::from_xywh(0.0, 0.0, 40.0, 20.0),
            Color::RED,
        );
        p.restore();
    })
    .cache_key(42u32)
    .into_element();

    let mut reconciler = Reconciler::<()>::new();
    let mut memo_store = MemoStore::default();
    let outputs = default_outputs();
    let report = reconcile_once(&mut reconciler, &mut memo_store, &outputs, || {
        Surface::floating("canvas-surf", Output::Primary)
            .size((px(100.0), px(50.0)))
            .child(el)
            .into()
    });
    let rk = report.created_surfaces[0];
    let cmd = &reconciler.surfaces[&rk].commands[0];
    let waywi_ui::reconcile::PaintPayload::Canvas { cache_key, draw } = &cmd.payload else {
        panic!("expected Canvas paint payload");
    };
    assert!(cache_key.is_some());

    let mut sink = RecordingCanvasSink::new();
    let mut painter = Painter::new(LogicalSize::new(px(100.0), px(50.0)), &mut sink);
    draw.draw(&mut painter);
    assert_eq!(sink.ops().len(), 4);
    assert!(matches!(sink.ops()[0], CanvasOp::Clear(Color::BLACK)));
    assert!(matches!(sink.ops()[1], CanvasOp::Save));
    assert!(matches!(sink.ops()[2], CanvasOp::FillRect(_, _)));
    assert!(matches!(sink.ops()[3], CanvasOp::Restore));

    // Verify transform stack, rounded clip, blend mode, and gradient stroke ops record cleanly.
    use waywi_core::geometry::{Affine2D, Bounds};
    use waywi_ui::style::{BlendMode, CornerRadius, Fill, LinearGradient};
    let mut ext_sink = RecordingCanvasSink::new();
    let mut ext_painter = Painter::new(LogicalSize::new(px(100.0), px(50.0)), &mut ext_sink);
    ext_painter.save();
    ext_painter.translate(px(10.0), px(5.0));
    ext_painter.rotate(0.5);
    ext_painter.scale(2.0, 1.5);
    ext_painter.concat_transform(Affine2D::IDENTITY);
    ext_painter.clip_rounded_rect(
        Bounds::new(px(0.0), px(0.0), px(50.0), px(25.0)),
        CornerRadius::all(px(6.0)),
    );
    ext_painter.set_blend_mode(BlendMode::DestinationOut);
    ext_painter.stroke_rect(
        Bounds::new(px(2.0), px(2.0), px(20.0), px(10.0)),
        px(2.0),
        LinearGradient::horizontal(Color::RED, Color::BLUE),
    );
    ext_painter.restore();
    assert_eq!(ext_sink.ops().len(), 9);
    assert!(matches!(ext_sink.ops()[1], CanvasOp::Translate(_, _)));
    assert!(matches!(ext_sink.ops()[2], CanvasOp::Rotate(_)));
    assert!(matches!(ext_sink.ops()[3], CanvasOp::Scale(_, _)));
    assert!(matches!(ext_sink.ops()[4], CanvasOp::ConcatTransform(_)));
    assert!(matches!(ext_sink.ops()[5], CanvasOp::ClipRoundedRect(_, _)));
    assert!(matches!(
        ext_sink.ops()[6],
        CanvasOp::SetBlendMode(BlendMode::DestinationOut)
    ));
    assert!(matches!(
        ext_sink.ops()[7],
        CanvasOp::StrokeRect(_, _, Fill::Linear(_))
    ));
}

// ---- 3. SoA `NodeArena` O(1) Focus Lookup, Ancestor Walk, & Slot Reclamation ----

#[test]
fn focus_ancestor_walk_and_slot_reclamation_across_surface_lifecycle() {
    let outputs = default_outputs();
    let mut reconciler = Reconciler::<&'static str>::new();
    let mut memo_store = MemoStore::default();

    let report = reconcile_once(&mut reconciler, &mut memo_store, &outputs, || {
        Surface::floating("focus-test", Output::Primary)
            .size((px(200.0), px(100.0)))
            .child(
                column()
                    .child(
                        container()
                            .key("btn-1")
                            .size((px(100.0), px(30.0)))
                            .focusable(true)
                            .on_focus("f1")
                            .on_blur("b1")
                            .child(text("Inner label")),
                    )
                    .child(
                        container()
                            .key("btn-2")
                            .size((px(100.0), px(30.0)))
                            .focusable(true)
                            .on_focus("f2")
                            .on_blur("b2"),
                    ),
            )
            .into()
    });
    let rk = report.created_surfaces[0];

    // Clicking inside the non-focusable inner text walks up via parent links to focus `btn-1`!
    let ptr = {
        let Reconciler {
            surfaces, arena, ..
        } = &mut reconciler;
        surfaces
            .get_mut(&rk)
            .expect("surface")
            .dispatch_pointer_down_at(
                arena,
                waywi_core::geometry::Point::new(px(10.0), px(10.0)),
                MouseButton::Left,
                Modifiers::empty(),
            )
    };
    assert!(ptr.focus_changed);
    assert_eq!(ptr.on_focus, Some("f1"));
    assert_eq!(
        reconciler.surfaces[&rk].focused_key,
        Some("btn-1".into_element_key())
    );

    // Pressing Tab advances focus to `btn-2`.
    let mut msgs = Vec::new();
    let (handled, focus_changed, _) = {
        let Reconciler {
            surfaces, arena, ..
        } = &mut reconciler;
        surfaces.get_mut(&rk).expect("surface").dispatch_key(
            arena,
            KeyEvent {
                key: Key::Tab,
                modifiers: Modifiers::empty(),
                repeat: false,
                utf8: None,
            },
            &mut msgs,
        )
    };
    assert!(handled && focus_changed);
    assert_eq!(msgs, vec!["b1", "f2"]);

    // Removing the surface reclaims every single node slot in `NodeArena`.
    let _ = reconcile_once(&mut reconciler, &mut memo_store, &outputs, Surfaces::none);
    assert_eq!(reconciler.arena.live_count(), 0);
}

// ---- 4. Proptest: Flex, Wrap, and Grid Never Panic or Produce NaN/Negative Sizes ----

proptest! {
    #[test]
    fn flex_wrap_and_grid_layout_invariants(
        surf_w in 0.0_f32..2000.0,
        surf_h in 0.0_f32..2000.0,
        gap in -10.0_f32..40.0,
        child_count in 0_usize..24,
        widths in prop::collection::vec(0.0_f32..400.0, 0..24),
        heights in prop::collection::vec(0.0_f32..200.0, 0..24),
        flexes in prop::collection::vec(0.0_f32..5.0, 0..24),
        is_row in any::<bool>(),
        is_wrap in any::<bool>(),
        is_grid in any::<bool>(),
    ) {
        let outputs = default_outputs();
        let mut reconciler = Reconciler::<()>::new();
        let mut memo_store = MemoStore::default();
        let n = child_count.min(widths.len()).min(heights.len()).min(flexes.len());

        let report = reconcile_once(&mut reconciler, &mut memo_store, &outputs, || {
            let mut root = if is_grid {
                grid([Track::Fraction(1.0), Track::Auto, Track::Px(px(64.0))])
                    .gap(px(gap.max(0.0)))
            } else if is_wrap {
                wrap(if is_row { Axis::Horizontal } else { Axis::Vertical })
                    .gap(px(gap.max(0.0)))
                    .run_gap(px(gap.max(0.0)))
                    .align(Align::Center)
                    .justify(Justify::SpaceBetween)
            } else if is_row {
                row().gap(px(gap.max(0.0))).justify(Justify::SpaceEvenly)
            } else {
                column().gap(px(gap.max(0.0))).align(Align::End)
            };

            root = root.size(Size::fill());
            for i in 0..n {
                let child = Container::new()
                    .width(if flexes[i] > 2.5 { Length::Auto } else { Length::Px(px(widths[i])) })
                    .height(Length::Px(px(heights[i])))
                    .flex(flexes[i]);
                root = root.child(child);
            }

            Surface::floating("prop-surf", Output::Primary)
                .size((px(surf_w), px(surf_h)))
                .child(root)
                .into()
        });

        let rk = report.created_surfaces[0];
        let surf = &reconciler.surfaces[&rk];
        let mut stack_links = Vec::new();
        if let Some(first) = surf.roots.first {
            stack_links.push(first);
        }
        while let Some(link) = stack_links.pop() {
            let g = reconciler.arena.geom(link);
            prop_assert!(g.bounds.x.0.is_finite());
            prop_assert!(g.bounds.y.0.is_finite());
            prop_assert!(g.bounds.width.0.is_finite() && g.bounds.width.0 >= 0.0);
            prop_assert!(g.bounds.height.0.is_finite() && g.bounds.height.0 >= 0.0);
            prop_assert!(g.world_bounds.width.0.is_finite() && g.world_bounds.width.0 >= 0.0);
            prop_assert!(g.world_bounds.height.0.is_finite() && g.world_bounds.height.0 >= 0.0);

            let slot = reconciler.arena.tree_slot(link);
            if let Some(next) = slot.next_sibling {
                stack_links.push(next);
            }
            if let Some(ch) = slot.first_child {
                stack_links.push(ch);
            }
        }
    }
}

#[test]
fn invalidate_asset_in_place_dirties_only_image_bounds_without_full_redraw_or_hit_rebuild() {
    use waywi_core::asset::{AssetId, ImageAsset};
    use waywi_ui::elements::image;

    let outputs = default_outputs();
    let mut reconciler = Reconciler::<&'static str>::new();
    let mut memo_store = MemoStore::default();
    let live = ImageAsset {
        id: AssetId(77),
        width: 32,
        height: 24,
    };

    let report = reconcile_once(&mut reconciler, &mut memo_store, &outputs, || {
        Surfaces::one(
            WindowSurface::new("preview-win")
                .size((px(200.0), px(120.0)))
                .child(
                    row()
                        .size(Size::fill())
                        .child(container().width(px(40.0)).height(px(24.0)))
                        .child(image(live).width(px(32.0)).height(px(24.0))),
                ),
        )
    });

    let rk = report.created_surfaces[0];
    let hit_seq_before = {
        let surf = reconciler.surfaces.get_mut(&rk).expect("surface present");
        surf.dirty_logical_rects.clear();
        surf.full_redraw = false;
        surf.needs_redraw = false;
        surf.hit_layout_seq
    };

    let mut dirty_surfaces = Vec::new();
    reconciler.invalidate_asset_in_place(live.id, 9, None, &mut dirty_surfaces);
    assert_eq!(dirty_surfaces, vec![rk]);

    let surf = &reconciler.surfaces[&rk];
    assert!(surf.needs_redraw);
    assert!(
        !surf.full_redraw,
        "in-place same-size asset update must not trigger full_redraw"
    );
    assert_eq!(
        surf.hit_layout_seq, hit_seq_before,
        "in-place same-size asset update must not rebuild hit_nodes"
    );
    assert_eq!(surf.dirty_logical_rects.len(), 1);
    let dirty = surf.dirty_logical_rects[0];
    assert!((dirty.x.0 - 40.0).abs() < 0.01);
    assert!((dirty.y.0 - 0.0).abs() < 0.01);
    assert!((dirty.width.0 - 32.0).abs() < 0.01);
    assert!((dirty.height.0 - 24.0).abs() < 0.01);
}

#[test]
fn align_self_overrides_flex_wrap_and_grid_alignment() {
    use waywi_core::geometry::{Align, Axis, Justify};
    use waywi_ui::elements::{grid, wrap};

    let outputs = default_outputs();
    let mut reconciler = Reconciler::<()>::new();
    let mut memo_store = MemoStore::default();

    // 1. Row fast-path (Justify::Start, no flex) with parent Align::Start:
    //    child 0 inherits Start (y=0), child 1 overrides Center (y=40), child 2 overrides End (y=80).
    let report = reconcile_once(&mut reconciler, &mut memo_store, &outputs, || {
        Surface::floating("align-self-flex", Output::Primary)
            .size((px(200.0), px(100.0)))
            .child(
                row()
                    .size(Size::fill())
                    .align(Align::Start)
                    .child(container().width(px(40.0)).height(px(20.0)))
                    .child(
                        container()
                            .width(px(40.0))
                            .height(px(20.0))
                            .align_self(Align::Center),
                    )
                    .child(
                        container()
                            .width(px(40.0))
                            .height(px(20.0))
                            .align_self(Align::End),
                    ),
            )
            .into()
    });
    let rk = report.created_surfaces[0];
    let root = reconciler.surfaces[&rk].roots.first.expect("root");
    let c0 = reconciler.arena.tree_slot(root).first_child.expect("c0");
    let c1 = reconciler.arena.next_sibling(c0).expect("c1");
    let c2 = reconciler.arena.next_sibling(c1).expect("c2");
    assert!((reconciler.arena.geom(c0).bounds.y.0 - 0.0).abs() < 0.01);
    assert!((reconciler.arena.geom(c1).bounds.y.0 - 40.0).abs() < 0.01);
    assert!((reconciler.arena.geom(c2).bounds.y.0 - 80.0).abs() < 0.01);

    // 2. Two-pass flex (Justify::Center) + Column + Wrap + Grid.
    let mut r2 = Reconciler::<()>::new();
    let mut m2 = MemoStore::default();
    let rep2 = reconcile_once(&mut r2, &mut m2, &outputs, || {
        Surface::floating("align-self-grid-wrap", Output::Primary)
            .size((px(200.0), px(200.0)))
            .child(
                column()
                    .size(Size::fill())
                    .child(
                        // Two-pass row (Justify::SpaceBetween)
                        row()
                            .width(px(200.0))
                            .height(px(60.0))
                            .justify(Justify::SpaceBetween)
                            .align(Align::Start)
                            .child(
                                container()
                                    .width(px(30.0))
                                    .height(px(20.0))
                                    .align_self(Align::End),
                            )
                            .child(container().width(px(30.0)).height(px(20.0))),
                    )
                    .child(
                        // Wrap row
                        wrap(Axis::Horizontal)
                            .width(px(200.0))
                            .height(px(60.0))
                            .align(Align::Start)
                            .child(container().width(px(50.0)).height(px(40.0)))
                            .child(
                                container()
                                    .width(px(50.0))
                                    .height(px(10.0))
                                    .align_self(Align::End),
                            ),
                    )
                    .child(
                        // Grid (2 cols, 1 row of 80px)
                        grid([Track::Fraction(1.0), Track::Fraction(1.0)])
                            .width(px(200.0))
                            .height(px(80.0))
                            .rows([Track::Px(px(80.0))])
                            .align(Align::Start)
                            .child(container().width(px(40.0)).height(px(20.0)))
                            .child(
                                container()
                                    .width(px(40.0))
                                    .height(px(20.0))
                                    .align_self(Align::Center),
                            ),
                    ),
            )
            .into()
    });
    let rk2 = rep2.created_surfaces[0];
    let col_root = r2.surfaces[&rk2].roots.first.expect("col");
    let two_pass_row = r2.arena.tree_slot(col_root).first_child.expect("row1");
    let wrap_row = r2.arena.next_sibling(two_pass_row).expect("wrap");
    let grid_node = r2.arena.next_sibling(wrap_row).expect("grid");

    let tp_y = r2.arena.geom(two_pass_row).bounds.y.0;
    let tp_c0 = r2.arena.tree_slot(two_pass_row).first_child.expect("tp_c0");
    assert!((r2.arena.geom(tp_c0).bounds.y.0 - (tp_y + 40.0)).abs() < 0.01);

    let wr_y = r2.arena.geom(wrap_row).bounds.y.0;
    let wr_c0 = r2.arena.tree_slot(wrap_row).first_child.expect("wr_c0");
    let wr_c1 = r2.arena.next_sibling(wr_c0).expect("wr_c1");
    // Run height is 40px; wr_c1 has height 10px with Align::End -> parent y + 30px.
    assert!((r2.arena.geom(wr_c1).bounds.y.0 - (wr_y + 30.0)).abs() < 0.01);

    let gr_y = r2.arena.geom(grid_node).bounds.y.0;
    let gr_c0 = r2.arena.tree_slot(grid_node).first_child.expect("gr_c0");
    let gr_c1 = r2.arena.next_sibling(gr_c0).expect("gr_c1");
    assert!((r2.arena.geom(gr_c0).bounds.y.0 - gr_y).abs() < 0.01);
    assert!((r2.arena.geom(gr_c1).bounds.y.0 - (gr_y + 30.0)).abs() < 0.01);
}

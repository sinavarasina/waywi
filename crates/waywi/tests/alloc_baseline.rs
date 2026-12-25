//! Fase 0 safety-net: layout characterization goldens, per-frame heap allocation harness,
//! deterministic clock verification, and `MotionPreference` behavior.
//!
//! Every golden bound/affine expectation recorded here locks in the exact layout semantics of
//! the current engine before Fase 2 (`Container`) and Fase 3 (diff/layout/compose split).

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::time::Duration;

use waywi::app::headless::HeadlessNodeLayout;
use waywi::geometry::Affine2D;
use waywi::prelude::*;

// ---- Thread-local counting allocator (zero cross-thread interference) ----

struct CountingAllocator;

thread_local! {
    static TRACK_ALLOCS: Cell<bool> = const { Cell::new(false) };
    static THREAD_ALLOC_COUNT: Cell<usize> = const { Cell::new(0) };
    static THREAD_ALLOC_BYTES: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: Delegates directly to `std::alloc::System` while updating thread-local counters without
// re-entrant allocation.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: Forwards caller's validated layout directly to `System::alloc`.
        let ptr = unsafe { System.alloc(layout) };
        let _ = TRACK_ALLOCS.try_with(|flag| {
            if flag.get() {
                let _ = THREAD_ALLOC_COUNT.try_with(|c| c.set(c.get() + 1));
                let _ = THREAD_ALLOC_BYTES.try_with(|b| b.set(b.get() + layout.size()));
            }
        });
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: Forwards caller's validated layout directly to `System::alloc_zeroed`.
        let ptr = unsafe { System.alloc_zeroed(layout) };
        let _ = TRACK_ALLOCS.try_with(|flag| {
            if flag.get() {
                let _ = THREAD_ALLOC_COUNT.try_with(|c| c.set(c.get() + 1));
                let _ = THREAD_ALLOC_BYTES.try_with(|b| b.set(b.get() + layout.size()));
            }
        });
        ptr
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: Forwards caller's validated pointer, layout, and size to `System::realloc`.
        let out = unsafe { System.realloc(ptr, layout, new_size) };
        let _ = TRACK_ALLOCS.try_with(|flag| {
            if flag.get() {
                let _ = THREAD_ALLOC_COUNT.try_with(|c| c.set(c.get() + 1));
                let _ = THREAD_ALLOC_BYTES.try_with(|b| b.set(b.get() + new_size));
            }
        });
        out
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: Forwards caller's validated pointer and layout to `System::dealloc`.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL_ALLOC: CountingAllocator = CountingAllocator;

fn measure_allocs<R>(f: impl FnOnce() -> R) -> (R, usize, usize) {
    THREAD_ALLOC_COUNT.with(|c| c.set(0));
    THREAD_ALLOC_BYTES.with(|b| b.set(0));
    TRACK_ALLOCS.with(|flag| flag.set(true));
    let res = f();
    TRACK_ALLOCS.with(|flag| flag.set(false));
    let count = THREAD_ALLOC_COUNT.with(Cell::get);
    let bytes = THREAD_ALLOC_BYTES.with(Cell::get);
    (res, count, bytes)
}

fn assert_approx(actual: f32, expected: f32, label: &str) {
    assert!(
        (actual - expected).abs() <= 1e-3,
        "{label}: expected {expected}, got {actual}"
    );
}

fn assert_bounds(node: &HeadlessNodeLayout, x: f32, y: f32, w: f32, h: f32, label: &str) {
    assert_approx(node.bounds.x.0, x, &format!("{label}.x"));
    assert_approx(node.bounds.y.0, y, &format!("{label}.y"));
    assert_approx(node.bounds.width.0, w, &format!("{label}.w"));
    assert_approx(node.bounds.height.0, h, &format!("{label}.h"));
}

fn find_by_key<'a>(nodes: &'a [HeadlessNodeLayout], key: &'static str) -> &'a HeadlessNodeLayout {
    let target = key.into_element_key();
    nodes
        .iter()
        .find(|n| n.key == Some(target))
        .unwrap_or_else(|| panic!("missing node with key `{key}`"))
}

fn software_rt<A: Application>() -> HeadlessRuntime<A> {
    HeadlessRuntime::<A>::new_with_renderer(
        Capabilities::from_compile_features(),
        vec![OutputInfo::default()],
        RendererPreference::Software,
    )
    .expect("software headless runtime")
}

// ---- 1. Stack / Row / Column + Padding + Gap + Cross-Axis Align ----

#[test]
fn golden_stack_row_column_padding_gap_and_cross_align() {
    struct App0;
    impl Application for App0 {
        type State = ();
        type Message = ();
        fn init(_: &mut EffectCtx<'_, ()>) -> Result<()> {
            Ok(())
        }
        fn update(_: &mut (), _: (), _: &mut EffectCtx<'_, ()>) -> Result<()> {
            Ok(())
        }
        fn view(_: &()) -> Surfaces<()> {
            let mut s = Surfaces::new();
            s.push(
                Surface::floating("align", Output::Primary)
                    .size((300.logical_px(), 200.logical_px()))
                    .child(
                        column()
                            .key("root-col")
                            .size(Size::fill())
                            .padding(Edges::new(
                                10.logical_px(),
                                12.logical_px(),
                                14.logical_px(),
                                8.logical_px(),
                            ))
                            .gap(6.logical_px())
                            .align(Align::Center)
                            .child(
                                row()
                                    .key("row-mid")
                                    .size((200.logical_px(), 50.logical_px()))
                                    .padding(Edges::all(5.logical_px()))
                                    .gap(10.logical_px())
                                    .align(Align::End)
                                    .child(
                                        Container::new()
                                            .key("r0")
                                            .size((30.logical_px(), 20.logical_px())),
                                    )
                                    .child(
                                        Container::new()
                                            .key("r1")
                                            .size((40.logical_px(), 30.logical_px())),
                                    ),
                            )
                            .child(
                                stack()
                                    .key("stack-grp")
                                    .size((100.logical_px(), 40.logical_px()))
                                    .child(
                                        Container::new()
                                            .key("s0")
                                            .size((100.logical_px(), 40.logical_px())),
                                    )
                                    .child(
                                        Container::new()
                                            .key("s1")
                                            .size((20.logical_px(), 10.logical_px())),
                                    ),
                            ),
                    ),
            );
            s
        }
    }

    let rt = software_rt::<App0>();
    let nodes = rt.surface_node_layout("align").unwrap();

    // root-col: (0,0,300,200), inner_rect = (8, 10, 280, 176)
    assert_bounds(
        find_by_key(&nodes, "root-col"),
        0.0,
        0.0,
        300.0,
        200.0,
        "root-col",
    );
    // row-mid centered horizontally in inner width 280 -> x = 8 + (280 - 200)/2 = 48, y = 10
    assert_bounds(
        find_by_key(&nodes, "row-mid"),
        48.0,
        10.0,
        200.0,
        50.0,
        "row-mid",
    );
    // row-mid inner_rect = (53, 15, 190, 40), Align::End -> y = 15 + (40 - h)
    assert_bounds(find_by_key(&nodes, "r0"), 53.0, 35.0, 30.0, 20.0, "r0");
    assert_bounds(find_by_key(&nodes, "r1"), 93.0, 25.0, 40.0, 30.0, "r1");
    // stack-grp centered in inner width 280 -> x = 8 + (280 - 100)/2 = 98, y = 10 + 50 + 6 = 66
    assert_bounds(
        find_by_key(&nodes, "stack-grp"),
        98.0,
        66.0,
        100.0,
        40.0,
        "stack-grp",
    );
    // Stack children both originate at stack-grp's top-left (98, 66)
    assert_bounds(find_by_key(&nodes, "s0"), 98.0, 66.0, 100.0, 40.0, "s0");
    assert_bounds(find_by_key(&nodes, "s1"), 98.0, 66.0, 20.0, 10.0, "s1");
}

// ---- 2. All 6 Justify variants ----

#[test]
fn golden_all_six_justify_variants() {
    struct JustifyApp;
    impl Application for JustifyApp {
        type State = ();
        type Message = ();
        fn init(_: &mut EffectCtx<'_, ()>) -> Result<()> {
            Ok(())
        }
        fn update(_: &mut (), _: (), _: &mut EffectCtx<'_, ()>) -> Result<()> {
            Ok(())
        }
        fn view(_: &()) -> Surfaces<()> {
            let mut s = Surfaces::new();
            let variants = [
                ("start", Justify::Start),
                ("center", Justify::Center),
                ("end", Justify::End),
                ("between", Justify::SpaceBetween),
                ("around", Justify::SpaceAround),
                ("evenly", Justify::SpaceEvenly),
            ];
            for (name, justify) in variants {
                s.push(
                    Surface::floating(name, Output::Primary)
                        .size((120.logical_px(), 20.logical_px()))
                        .child(
                            row()
                                .size((120.logical_px(), 20.logical_px()))
                                .justify(justify)
                                .child(
                                    Container::new()
                                        .key("a")
                                        .size((20.logical_px(), 20.logical_px())),
                                )
                                .child(
                                    Container::new()
                                        .key("b")
                                        .size((20.logical_px(), 20.logical_px())),
                                )
                                .child(
                                    Container::new()
                                        .key("c")
                                        .size((20.logical_px(), 20.logical_px())),
                                ),
                        ),
                );
            }
            s
        }
    }

    let rt = software_rt::<JustifyApp>();
    // 3 items of 20px inside 120px -> free_space = 60px
    let expected: &[(&str, [f32; 3])] = &[
        ("start", [0.0, 20.0, 40.0]),
        ("center", [30.0, 50.0, 70.0]),
        ("end", [60.0, 80.0, 100.0]),
        ("between", [0.0, 50.0, 100.0]),
        ("around", [10.0, 50.0, 90.0]),
        ("evenly", [15.0, 50.0, 85.0]),
    ];
    for &(surf, xs) in expected {
        let nodes = rt.surface_node_layout(surf).unwrap();
        assert_bounds(
            find_by_key(&nodes, "a"),
            xs[0],
            0.0,
            20.0,
            20.0,
            &format!("{surf}.a"),
        );
        assert_bounds(
            find_by_key(&nodes, "b"),
            xs[1],
            0.0,
            20.0,
            20.0,
            &format!("{surf}.b"),
        );
        assert_bounds(
            find_by_key(&nodes, "c"),
            xs[2],
            0.0,
            20.0,
            20.0,
            &format!("{surf}.c"),
        );
    }
}

// ---- 3. Flex weights + min/max + Px/Percent/Fill/Auto ----

#[test]
fn golden_flex_percent_fill_auto_and_clamps() {
    struct FlexApp;
    impl Application for FlexApp {
        type State = ();
        type Message = ();
        fn init(_: &mut EffectCtx<'_, ()>) -> Result<()> {
            Ok(())
        }
        fn update(_: &mut (), _: (), _: &mut EffectCtx<'_, ()>) -> Result<()> {
            Ok(())
        }
        fn view(_: &()) -> Surfaces<()> {
            let mut s = Surfaces::new();
            s.push(
                Surface::floating("flex", Output::Primary)
                    .size((400.logical_px(), 100.logical_px()))
                    .child(
                        row()
                            .size(Size::fill())
                            .gap(10.logical_px())
                            .child(
                                Container::new()
                                    .key("pct")
                                    .size((25.0.percent(), 50.0.percent())),
                            )
                            .child(
                                Container::new()
                                    .key("f1")
                                    .flex(1.0)
                                    .max_width(80.logical_px())
                                    .size((Length::Auto, Length::Fill)),
                            )
                            .child(
                                Container::new()
                                    .key("f2")
                                    .flex(2.0)
                                    .min_width(120.logical_px())
                                    .size((Length::Auto, 40.logical_px())),
                            ),
                    ),
            );
            s
        }
    }

    let rt = software_rt::<FlexApp>();
    let nodes = rt.surface_node_layout("flex").unwrap();
    // total_gaps = 20, pct = 100 -> flex_pool = 400 - 100 - 20 = 280
    // f1 raw = 280 * 1/3 = 93.333 -> clamped to max_width 80.0
    // f2 raw = 280 * 2/3 = 186.6667 (above min_width 120.0)
    assert_bounds(find_by_key(&nodes, "pct"), 0.0, 0.0, 100.0, 50.0, "pct");
    assert_bounds(find_by_key(&nodes, "f1"), 110.0, 0.0, 80.0, 100.0, "f1");
    assert_bounds(
        find_by_key(&nodes, "f2"),
        200.0,
        0.0,
        280.0 * (2.0 / 3.0),
        40.0,
        "f2",
    );
}

// ---- 4. Positioning, Anchor, and Transform / Affine ----

#[test]
fn golden_positioning_anchors_and_transforms() {
    struct PosApp;
    impl Application for PosApp {
        type State = ();
        type Message = ();
        fn init(_: &mut EffectCtx<'_, ()>) -> Result<()> {
            Ok(())
        }
        fn update(_: &mut (), _: (), _: &mut EffectCtx<'_, ()>) -> Result<()> {
            Ok(())
        }
        fn view(_: &()) -> Surfaces<()> {
            let mut s = Surfaces::new();
            s.push(
                Surface::floating("pos", Output::Primary)
                    .size((200.logical_px(), 100.logical_px()))
                    .child(
                        stack()
                            .key("parent")
                            .position(Position::absolute(20.logical_px(), 10.logical_px()))
                            .size((100.logical_px(), 80.logical_px()))
                            .child(
                                Container::new()
                                    .key("rel-parent")
                                    .position(
                                        Position::relative_to_parent(
                                            50.0.percent(),
                                            50.0.percent(),
                                        )
                                        .with_offset(5.logical_px(), -5.logical_px()),
                                    )
                                    .anchor(ElementAnchor::Center)
                                    .size((20.logical_px(), 10.logical_px())),
                            )
                            .child(
                                Container::new()
                                    .key("rel-surf")
                                    .position(Position::relative_to_surface(
                                        100.0.percent(),
                                        100.0.percent(),
                                    ))
                                    .anchor(ElementAnchor::BottomRight)
                                    .size((30.logical_px(), 20.logical_px())),
                            )
                            .child(
                                Container::new()
                                    .key("scaled")
                                    .position(Position::absolute(10.logical_px(), 10.logical_px()))
                                    .size((20.logical_px(), 20.logical_px()))
                                    .transform(
                                        Transform::identity()
                                            .pivot(0.5, 0.5)
                                            .scale(2.0)
                                            .translate(4.logical_px(), -2.logical_px()),
                                    ),
                            ),
                    ),
            );
            s
        }
    }

    let rt = software_rt::<PosApp>();
    let nodes = rt.surface_node_layout("pos").unwrap();

    // parent: (20, 10, 100, 80)
    // rel-parent: raw = (20+50+5, 10+40-5) = (75, 45); Center anchor offsets (-10, -5) -> (65, 40)
    assert_bounds(
        find_by_key(&nodes, "rel-parent"),
        65.0,
        40.0,
        20.0,
        10.0,
        "rel-parent",
    );
    // rel-surf: raw = (200, 100); BottomRight anchor offsets (-30, -20) -> (170, 80)
    assert_bounds(
        find_by_key(&nodes, "rel-surf"),
        170.0,
        80.0,
        30.0,
        20.0,
        "rel-surf",
    );

    let scaled = find_by_key(&nodes, "scaled");
    // local bounds = (30, 20, 20, 20); scale 2x around center (40, 30) -> (20, 10, 40, 40),
    // then post-translate (+4, -2) -> world_bounds = (24, 8, 40, 40)
    assert_bounds(scaled, 30.0, 20.0, 20.0, 20.0, "scaled.local");
    assert_approx(scaled.world_bounds.x.0, 24.0, "scaled.world.x");
    assert_approx(scaled.world_bounds.y.0, 8.0, "scaled.world.y");
    assert_approx(scaled.world_bounds.width.0, 40.0, "scaled.world.w");
    assert_approx(scaled.world_bounds.height.0, 40.0, "scaled.world.h");
    assert_ne!(scaled.affine, Affine2D::IDENTITY);
}

// ---- 5. Surface auto-size + nested Auto containers ----

#[test]
fn golden_surface_auto_size_and_nested_auto_containers() {
    struct AutoApp;
    impl Application for AutoApp {
        type State = ();
        type Message = ();
        fn init(_: &mut EffectCtx<'_, ()>) -> Result<()> {
            Ok(())
        }
        fn update(_: &mut (), _: (), _: &mut EffectCtx<'_, ()>) -> Result<()> {
            Ok(())
        }
        fn view(_: &()) -> Surfaces<()> {
            let mut s = Surfaces::new();
            s.push(
                Surface::floating("auto-card", Output::Primary)
                    .size(Size::auto())
                    .child(
                        stack()
                            .key("card")
                            .size(Size::auto())
                            .child(Container::new().key("bg").size(Size::fill()))
                            .child(
                                column()
                                    .key("col")
                                    .size(Size::auto())
                                    .padding(Edges::all(8.logical_px()))
                                    .gap(4.logical_px())
                                    .child(
                                        row()
                                            .key("row")
                                            .size(Size::auto())
                                            .gap(6.logical_px())
                                            .child(
                                                Container::new()
                                                    .key("c0")
                                                    .size((30.logical_px(), 20.logical_px())),
                                            )
                                            .child(
                                                Container::new()
                                                    .key("c1")
                                                    .size((50.logical_px(), 15.logical_px())),
                                            ),
                                    )
                                    .child(
                                        Container::new()
                                            .key("footer")
                                            .size((40.logical_px(), 12.logical_px())),
                                    ),
                            ),
                    ),
            );
            s
        }
    }

    let rt = software_rt::<AutoApp>();
    // row intrinsic = (30 + 6 + 50, max(20, 15)) = (86, 20)
    // col intrinsic = (max(86, 40) + 16, 20 + 4 + 12 + 16) = (102, 52)
    // bg is Size::fill(), must NOT expand card beyond 102x52!
    let surf_size = rt.surface_logical_size("auto-card").unwrap();
    assert_approx(surf_size.width.0, 102.0, "surface.w");
    assert_approx(surf_size.height.0, 52.0, "surface.h");

    let nodes = rt.surface_node_layout("auto-card").unwrap();
    assert_bounds(find_by_key(&nodes, "card"), 0.0, 0.0, 102.0, 52.0, "card");
    assert_bounds(find_by_key(&nodes, "bg"), 0.0, 0.0, 102.0, 52.0, "bg");
    assert_bounds(find_by_key(&nodes, "col"), 0.0, 0.0, 102.0, 52.0, "col");
    assert_bounds(find_by_key(&nodes, "row"), 8.0, 8.0, 86.0, 20.0, "row");
    assert_bounds(find_by_key(&nodes, "c0"), 8.0, 8.0, 30.0, 20.0, "c0");
    assert_bounds(find_by_key(&nodes, "c1"), 44.0, 8.0, 50.0, 15.0, "c1");
    assert_bounds(
        find_by_key(&nodes, "footer"),
        8.0,
        32.0,
        40.0,
        12.0,
        "footer",
    );
}

// ---- 6. Memo relocation, keyed reorder vs unkeyed matching, & dirty rects ----

#[test]
fn golden_memo_relocation_keyed_reorder_and_dirty_rects() {
    struct State {
        header_h: f32,
        swapped: bool,
    }
    #[derive(Clone)]
    enum Msg {
        GrowHeader,
        Swap,
    }
    struct DiffApp;
    impl Application for DiffApp {
        type State = State;
        type Message = Msg;
        fn init(_: &mut EffectCtx<'_, Msg>) -> Result<State> {
            Ok(State {
                header_h: 20.0,
                swapped: false,
            })
        }
        fn update(state: &mut State, msg: Msg, _: &mut EffectCtx<'_, Msg>) -> Result<()> {
            match msg {
                Msg::GrowHeader => state.header_h = 50.0,
                Msg::Swap => state.swapped = !state.swapped,
            }
            Ok(())
        }
        fn view(state: &State) -> Surfaces<Msg> {
            let mut s = Surfaces::new();
            let (first_key, first_w, second_key, second_w) = if state.swapped {
                ("k-b", 40.0, "k-a", 30.0)
            } else {
                ("k-a", 30.0, "k-b", 40.0)
            };
            s.push(
                Surface::floating("diff", Output::Primary)
                    .size((200.logical_px(), 160.logical_px()))
                    .child(
                        column()
                            .size(Size::fill())
                            .gap(5.logical_px())
                            .child(
                                Container::new()
                                    .key("hdr")
                                    .size((100.logical_px(), state.header_h.logical_px()))
                                    .fill(Color::RED),
                            )
                            .child(Element::memo("memo-box", &1u32, |_| {
                                Container::new()
                                    .size((80.logical_px(), 20.logical_px()))
                                    .fill(Color::BLUE)
                            }))
                            .child(
                                row()
                                    .size((120.logical_px(), 20.logical_px()))
                                    .gap(4.logical_px())
                                    .child(
                                        Container::new()
                                            .key(first_key)
                                            .size((first_w.logical_px(), 20.logical_px()))
                                            .fill(Color::GREEN),
                                    )
                                    .child(
                                        Container::new()
                                            .key(second_key)
                                            .size((second_w.logical_px(), 20.logical_px()))
                                            .fill(Color::WHITE),
                                    ),
                            )
                            // Unkeyed positional siblings stay matched in place across updates.
                            .child(
                                row()
                                    .key("unkeyed-row")
                                    .size((100.logical_px(), 16.logical_px()))
                                    .gap(4.logical_px())
                                    .child(
                                        Container::new()
                                            .size((20.logical_px(), 16.logical_px()))
                                            .fill(Color::GRAY),
                                    )
                                    .child(
                                        Container::new()
                                            .size((25.logical_px(), 16.logical_px()))
                                            .fill(Color::GRAY),
                                    ),
                            ),
                    ),
            );
            s
        }
    }

    let mut rt = software_rt::<DiffApp>();
    let nodes0 = rt.surface_node_layout("diff").unwrap();
    assert_bounds(
        find_by_key(&nodes0, "memo-box"),
        0.0,
        25.0,
        80.0,
        20.0,
        "memo0",
    );
    assert_bounds(find_by_key(&nodes0, "k-a"), 0.0, 50.0, 30.0, 20.0, "ka0");
    assert_bounds(find_by_key(&nodes0, "k-b"), 34.0, 50.0, 40.0, 20.0, "kb0");

    // Idle step -> 0 dirty rects.
    rt.advance(Duration::from_millis(16)).unwrap();
    assert!(rt.surface_last_dirty_rects("diff").is_empty());

    // Grow header -> memo-box relocates from y=25 to y=55, dirty rects non-empty.
    rt.enqueue(Msg::GrowHeader);
    rt.advance(Duration::from_millis(16)).unwrap();
    let nodes1 = rt.surface_node_layout("diff").unwrap();
    assert_bounds(
        find_by_key(&nodes1, "memo-box"),
        0.0,
        55.0,
        80.0,
        20.0,
        "memo1",
    );
    assert!(
        !rt.surface_last_dirty_rects("diff").is_empty(),
        "relocating memo subtree must emit dirty rects"
    );

    // Swap keyed siblings -> k-b moves to x=0 (w=40), k-a moves to x=44 (w=30).
    rt.enqueue(Msg::Swap);
    rt.advance(Duration::from_millis(16)).unwrap();
    let nodes2 = rt.surface_node_layout("diff").unwrap();
    assert_bounds(find_by_key(&nodes2, "k-b"), 0.0, 80.0, 40.0, 20.0, "kb2");
    assert_bounds(find_by_key(&nodes2, "k-a"), 44.0, 80.0, 30.0, 20.0, "ka2");
    assert_eq!(find_by_key(&nodes2, "unkeyed-row").child_count, 2);
}

// ---- 7. Deterministic clock (`advance` / `advance_animations`) + MotionPreference ----

#[test]
fn deterministic_clock_and_motion_preference_behavior() {
    struct State {
        shown: bool,
    }
    #[derive(Clone)]
    enum Msg {
        Toggle,
    }
    struct AnimApp;
    impl Application for AnimApp {
        type State = State;
        type Message = Msg;
        fn init(_: &mut EffectCtx<'_, Msg>) -> Result<State> {
            Ok(State { shown: false })
        }
        fn update(state: &mut State, msg: Msg, _: &mut EffectCtx<'_, Msg>) -> Result<()> {
            match msg {
                Msg::Toggle => state.shown = !state.shown,
            }
            Ok(())
        }
        fn view(state: &State) -> Surfaces<Msg> {
            let mut s = Surfaces::new();
            s.push(
                Surface::floating("anim", Output::Primary)
                    .size((40.logical_px(), 40.logical_px()))
                    .child(
                        Container::new()
                            .key("box")
                            .size(Size::fill())
                            .fill(Color::RED)
                            .opacity(if state.shown { 1.0 } else { 0.0 })
                            .transition_opacity(TransitionSpec::tween(
                                Duration::from_millis(200),
                                Easing::Linear,
                            )),
                    ),
            );
            s
        }
    }

    // Full motion: interpolates smoothly via advance_animations and settles cleanly to 0 wakeups.
    let mut rt = software_rt::<AnimApp>();
    assert_eq!(rt.motion_preference(), MotionPreference::Full);
    rt.enqueue(Msg::Toggle);
    rt.advance(Duration::from_millis(10)).unwrap();

    let active_mid = rt.advance_animations(Duration::from_millis(100)).unwrap();
    assert!(active_mid);
    let mid_opacity = find_by_key(&rt.surface_node_layout("anim").unwrap(), "box").opacity;
    assert!(
        (0.45..=0.55).contains(&mid_opacity),
        "expected ~0.5 opacity at 100/200ms, got {mid_opacity}"
    );

    let _ = rt.advance_animations(Duration::from_millis(150)).unwrap();
    let settled = rt.advance_animations(Duration::from_millis(16)).unwrap();
    assert!(!settled, "settled transition must report idle (0 wakeups)");
    assert!(rt.surface_last_dirty_rects("anim").is_empty());
    let final_opacity = find_by_key(&rt.surface_node_layout("anim").unwrap(), "box").opacity;
    assert_approx(final_opacity, 1.0, "final opacity");

    // Reduced motion: snaps immediately without producing active animation ticks.
    rt.set_motion_preference(MotionPreference::Reduced);
    assert_eq!(rt.motion_preference(), MotionPreference::Reduced);
    rt.enqueue(Msg::Toggle);
    rt.advance(Duration::from_millis(16)).unwrap();
    let snapped = find_by_key(&rt.surface_node_layout("anim").unwrap(), "box").opacity;
    assert_approx(snapped, 0.0, "reduced motion must snap immediately");
    assert!(
        !rt.advance_animations(Duration::from_millis(16)).unwrap(),
        "reduced motion must schedule zero animation ticks"
    );
}

// ---- 8. Per-frame heap allocation counting harness ----

#[test]
fn steady_state_memo_and_single_node_allocation_baseline() {
    struct State {
        tick: u32,
        memo_dep: u32,
    }
    #[derive(Clone)]
    enum Msg {
        NoOp,
        MutateOneLeaf,
    }
    struct AllocApp;
    impl Application for AllocApp {
        type State = State;
        type Message = Msg;
        fn init(_: &mut EffectCtx<'_, Msg>) -> Result<State> {
            Ok(State {
                tick: 0,
                memo_dep: 1,
            })
        }
        fn update(state: &mut State, msg: Msg, _: &mut EffectCtx<'_, Msg>) -> Result<()> {
            match msg {
                Msg::NoOp => {}
                Msg::MutateOneLeaf => state.tick = state.tick.wrapping_add(1),
            }
            Ok(())
        }
        fn view(state: &State) -> Surfaces<Msg> {
            let mut s = Surfaces::new();
            let leaf_color = if state.tick.is_multiple_of(2) {
                Color::RED
            } else {
                Color::BLUE
            };
            s.push(Surface::memo("memo-surf", &state.memo_dep, |_| {
                Surface::floating("memo-surf", Output::Primary)
                    .size((200.logical_px(), 40.logical_px()))
                    .child(
                        row()
                            .size(Size::fill())
                            .gap(4.logical_px())
                            .children((0..8u32).map(|i| {
                                Container::new()
                                    .key(i)
                                    .size((20.logical_px(), 20.logical_px()))
                                    .fill(Color::GREEN)
                            })),
                    )
            }));
            s.push(
                Surface::floating("live-surf", Output::Primary)
                    .size((240.logical_px(), 40.logical_px()))
                    .child(
                        row()
                            .size(Size::fill())
                            .gap(2.logical_px())
                            .children((0..9u32).map(|i| {
                                Container::new()
                                    .key(i)
                                    .size((20.logical_px(), 20.logical_px()))
                                    .fill(Color::GRAY)
                            }))
                            .child(
                                Container::new()
                                    .key("leaf")
                                    .size((20.logical_px(), 20.logical_px()))
                                    .fill(leaf_color),
                            ),
                    ),
            );
            s
        }
    }

    let mut rt = software_rt::<AllocApp>();
    // Warm up double-buffered frame arena and internal Vec capacities.
    for _ in 0..4 {
        rt.advance(Duration::from_millis(16)).unwrap();
    }
    assert_eq!(
        rt.arena_heap_fallbacks(),
        0,
        "steady-state frames must incur zero frame-arena heap fallbacks"
    );

    let (res_idle, idle_allocs, idle_bytes) =
        measure_allocs(|| rt.advance(Duration::from_millis(16)));
    res_idle.unwrap();

    rt.enqueue(Msg::NoOp);
    let (res_noop, noop_allocs, noop_bytes) =
        measure_allocs(|| rt.advance(Duration::from_millis(16)));
    res_noop.unwrap();

    rt.enqueue(Msg::MutateOneLeaf);
    let (res_mut, mut_allocs, mut_bytes) = measure_allocs(|| rt.advance(Duration::from_millis(16)));
    res_mut.unwrap();

    eprintln!(
        "Fase 0 alloc baseline: idle={idle_allocs} ({idle_bytes}B), noop={noop_allocs} ({noop_bytes}B), single_leaf_mut={mut_allocs} ({mut_bytes}B)"
    );

    assert_eq!(rt.arena_heap_fallbacks(), 0);
    // Tightened Fase 3+ guardrails (down from Fase 0 baseline: idle=9/13496B, mut=11/13656B).
    assert_eq!(
        idle_allocs, 0,
        "steady-state idle frame must perform 0 heap allocations, got {idle_allocs}"
    );
    assert_eq!(
        noop_allocs, 0,
        "steady-state noop frame must perform 0 heap allocations, got {noop_allocs}"
    );
    assert!(
        mut_allocs <= 4,
        "single-leaf mutation frame regressed allocations: {mut_allocs}"
    );
}

fn assert_rect(b: Bounds, x: f32, y: f32, w: f32, h: f32, label: &str) {
    assert_approx(b.x.0, x, &format!("{label}.x"));
    assert_approx(b.y.0, y, &format!("{label}.y"));
    assert_approx(b.width.0, w, &format!("{label}.w"));
    assert_approx(b.height.0, h, &format!("{label}.h"));
}

// ---- 9. Fase 4: Wrap layout (Horizontal & Vertical, run_gap, align, justify, Auto cross) ----

#[test]
fn golden_wrap_layout_horizontal_vertical_and_auto_cross() {
    struct WrapApp;
    impl Application for WrapApp {
        type State = ();
        type Message = ();
        fn init(_: &mut EffectCtx<'_, ()>) -> Result<()> {
            Ok(())
        }
        fn update(_: &mut (), _: (), _: &mut EffectCtx<'_, ()>) -> Result<()> {
            Ok(())
        }
        fn view(_: &()) -> Surfaces<()> {
            let mut s = Surfaces::new();
            // Horizontal wrap inside width 200, padding 10 (inner width 180):
            // Chips: w=70, h=20; w=70, h=30; w=70, h=20; w=50, h=20
            // Row 0: chip0 (70) + gap(10) + chip1 (70) = 150 <= 180, run_cross = 30
            //        chip2 would need 150 + 10 + 70 = 230 > 180 -> wraps!
            // Row 1: chip2 (70) + gap(10) + chip3 (50) = 130 <= 180, run_cross = 20
            // Total auto height = 10 + 30 + run_gap(8) + 20 + 10 = 78
            s.push(
                Surface::floating("wrap", Output::Primary)
                    .size((400.logical_px(), 300.logical_px()))
                    .child(
                        Container::wrap(Axis::Horizontal)
                            .key("hwrap")
                            .size((200.logical_px(), Length::Auto))
                            .padding(Edges::all(10.logical_px()))
                            .gap(10.logical_px())
                            .run_gap(8.logical_px())
                            .align(Align::Center)
                            .justify(Justify::SpaceBetween)
                            .child(
                                Container::new()
                                    .key("c0")
                                    .size((70.logical_px(), 20.logical_px())),
                            )
                            .child(
                                Container::new()
                                    .key("c1")
                                    .size((70.logical_px(), 30.logical_px())),
                            )
                            .child(
                                Container::new()
                                    .key("c2")
                                    .size((70.logical_px(), 20.logical_px())),
                            )
                            .child(
                                Container::new()
                                    .key("c3")
                                    .size((50.logical_px(), 20.logical_px())),
                            ),
                    )
                    // Vertical wrap inside height 100: items h=45, 45, 45 with gap=5
                    // Col 0: v0 (45) + 5 + v1 (45) = 95 <= 100
                    // Col 1: v2 (45) at x = 220 + 30 + run_gap(6) = 256
                    .child(
                        Container::wrap(Axis::Vertical)
                            .key("vwrap")
                            .position(Position::absolute(220.logical_px(), 0.logical_px()))
                            .size((150.logical_px(), 100.logical_px()))
                            .gap(5.logical_px())
                            .run_gap(6.logical_px())
                            .child(
                                Container::new()
                                    .key("v0")
                                    .size((30.logical_px(), 45.logical_px())),
                            )
                            .child(
                                Container::new()
                                    .key("v1")
                                    .size((30.logical_px(), 45.logical_px())),
                            )
                            .child(
                                Container::new()
                                    .key("v2")
                                    .size((25.logical_px(), 45.logical_px())),
                            ),
                    ),
            );
            s
        }
    }

    let mut rt = software_rt::<WrapApp>();
    rt.step().unwrap();
    let tree = rt.surface_node_layout("wrap").unwrap();

    assert_bounds(
        find_by_key(&tree, "hwrap"),
        0.0,
        0.0,
        200.0,
        78.0,
        "hwrap auto height",
    );
    // Row 0: SpaceBetween over 180 with 70 & 70 -> x = 10 and x = 10 + 180 - 70 = 120.
    // Center in run_cross=30 -> c0 (h=20) at y = 10 + 5 = 15, c1 (h=30) at y = 10.
    assert_bounds(find_by_key(&tree, "c0"), 10.0, 15.0, 70.0, 20.0, "wrap c0");
    assert_bounds(find_by_key(&tree, "c1"), 120.0, 10.0, 70.0, 30.0, "wrap c1");
    // Row 1: y = 10 + 30 + 8 = 48. SpaceBetween over 180 with 70 & 50 -> x = 10 and x = 10 + 180 - 50 = 140.
    assert_bounds(find_by_key(&tree, "c2"), 10.0, 48.0, 70.0, 20.0, "wrap c2");
    assert_bounds(find_by_key(&tree, "c3"), 140.0, 48.0, 50.0, 20.0, "wrap c3");

    // Vertical wrap assertions.
    assert_bounds(find_by_key(&tree, "v0"), 220.0, 0.0, 30.0, 45.0, "vwrap v0");
    assert_bounds(
        find_by_key(&tree, "v1"),
        220.0,
        50.0,
        30.0,
        45.0,
        "vwrap v1",
    );
    assert_bounds(find_by_key(&tree, "v2"), 256.0, 0.0, 25.0, 45.0, "vwrap v2");
}

#[test]
fn golden_wrap_align_content_variants() {
    struct AlignContentApp;
    impl Application for AlignContentApp {
        type State = Justify;
        type Message = Justify;
        fn init(_: &mut EffectCtx<'_, Justify>) -> Result<Justify> {
            Ok(Justify::Start)
        }
        fn update(state: &mut Justify, msg: Justify, _: &mut EffectCtx<'_, Justify>) -> Result<()> {
            *state = msg;
            Ok(())
        }
        fn view(state: &Justify) -> Surfaces<Justify> {
            // Container 100x120, run_gap=10, 2 wrapped rows of 80x20 (each wraps to its own line):
            // total_runs_cross = 40, total_run_gaps = 10 -> free_cross = 120 - 50 = 70.
            let mut s = Surfaces::new();
            s.push(
                Surface::floating("ac", Output::Primary)
                    .size((200.logical_px(), 200.logical_px()))
                    .child(
                        Container::wrap(Axis::Horizontal)
                            .key("wrap")
                            .size((100.logical_px(), 120.logical_px()))
                            .run_gap(10.logical_px())
                            .align_content(*state)
                            .child(
                                Container::new()
                                    .key("r0")
                                    .size((80.logical_px(), 20.logical_px())),
                            )
                            .child(
                                Container::new()
                                    .key("r1")
                                    .size((80.logical_px(), 20.logical_px())),
                            ),
                    ),
            );
            s
        }
    }

    let mut rt = software_rt::<AlignContentApp>();
    // Start: y0 = 0, y1 = 20 + 10 = 30.
    rt.step().unwrap();
    let tree = rt.surface_node_layout("ac").unwrap();
    assert_bounds(find_by_key(&tree, "r0"), 0.0, 0.0, 80.0, 20.0, "Start r0");
    assert_bounds(find_by_key(&tree, "r1"), 0.0, 30.0, 80.0, 20.0, "Start r1");

    // Center: cross_start = 70/2 = 35 -> y0 = 35, y1 = 65.
    rt.enqueue(Justify::Center);
    rt.step().unwrap();
    let tree = rt.surface_node_layout("ac").unwrap();
    assert_bounds(find_by_key(&tree, "r0"), 0.0, 35.0, 80.0, 20.0, "Center r0");
    assert_bounds(find_by_key(&tree, "r1"), 0.0, 65.0, 80.0, 20.0, "Center r1");

    // End: cross_start = 70 -> y0 = 70, y1 = 100.
    rt.enqueue(Justify::End);
    rt.step().unwrap();
    let tree = rt.surface_node_layout("ac").unwrap();
    assert_bounds(find_by_key(&tree, "r0"), 0.0, 70.0, 80.0, 20.0, "End r0");
    assert_bounds(find_by_key(&tree, "r1"), 0.0, 100.0, 80.0, 20.0, "End r1");

    // SpaceBetween: cross_start = 0, extra_run_gap = 70 -> y0 = 0, y1 = 20 + 10 + 70 = 100.
    rt.enqueue(Justify::SpaceBetween);
    rt.step().unwrap();
    let tree = rt.surface_node_layout("ac").unwrap();
    assert_bounds(
        find_by_key(&tree, "r0"),
        0.0,
        0.0,
        80.0,
        20.0,
        "SpaceBetween r0",
    );
    assert_bounds(
        find_by_key(&tree, "r1"),
        0.0,
        100.0,
        80.0,
        20.0,
        "SpaceBetween r1",
    );

    // SpaceAround: extra = 70/2 = 35, start = 17.5 -> y0 = 17.5, y1 = 17.5 + 20 + 10 + 35 = 82.5.
    rt.enqueue(Justify::SpaceAround);
    rt.step().unwrap();
    let tree = rt.surface_node_layout("ac").unwrap();
    assert_bounds(
        find_by_key(&tree, "r0"),
        0.0,
        17.5,
        80.0,
        20.0,
        "SpaceAround r0",
    );
    assert_bounds(
        find_by_key(&tree, "r1"),
        0.0,
        82.5,
        80.0,
        20.0,
        "SpaceAround r1",
    );

    // SpaceEvenly: step = 70/3 -> y0 = 23.3333, y1 = 23.3333 + 20 + 10 + 23.3333 = 76.6667.
    rt.enqueue(Justify::SpaceEvenly);
    rt.step().unwrap();
    let tree = rt.surface_node_layout("ac").unwrap();
    let step = 70.0 / 3.0;
    assert_bounds(
        find_by_key(&tree, "r0"),
        0.0,
        step,
        80.0,
        20.0,
        "SpaceEvenly r0",
    );
    assert_bounds(
        find_by_key(&tree, "r1"),
        0.0,
        step + 30.0 + step,
        80.0,
        20.0,
        "SpaceEvenly r1",
    );
}

// ---- 10. Fase 4: Grid layout (Px/Fraction/Auto/Percent tracks, col_span, row_span, implicit rows) ----

#[test]
fn golden_grid_layout_tracks_spans_and_implicit_rows() {
    struct GridApp;
    impl Application for GridApp {
        type State = ();
        type Message = ();
        fn init(_: &mut EffectCtx<'_, ()>) -> Result<()> {
            Ok(())
        }
        fn update(_: &mut (), _: (), _: &mut EffectCtx<'_, ()>) -> Result<()> {
            Ok(())
        }
        fn view(_: &()) -> Surfaces<()> {
            let mut s = Surfaces::new();
            s.push(
                Surface::floating("grid-surf", Output::Primary)
                    .size((330.logical_px(), 200.logical_px()))
                    .child(
                        Container::grid([
                            Track::Px(60.logical_px()),
                            Track::Fraction(1.0),
                            Track::Fraction(2.0),
                            Track::Auto,
                        ])
                        .key("grid")
                        .rows([Track::Px(40.logical_px())])
                        .column_gap(10.logical_px())
                        .row_gap(8.logical_px())
                        .size((330.logical_px(), Length::Auto))
                        .child(Container::new().key("g0").row_span(2).size(Size::fill()))
                        .child(Container::new().key("g1").col_span(2).size(Size::fill()))
                        .child(
                            Container::new()
                                .key("g_auto")
                                .size((30.logical_px(), 20.logical_px())),
                        )
                        .child(
                            Container::new()
                                .key("g3")
                                .size((Length::Fill, 25.logical_px())),
                        )
                        .child(
                            Container::new()
                                .key("g4")
                                .size((40.logical_px(), 20.logical_px())),
                        ),
                    ),
            );
            s
        }
    }

    let mut rt = software_rt::<GridApp>();
    rt.step().unwrap();
    let tree = rt.surface_node_layout("grid-surf").unwrap();

    // Auto height of grid = row0(40) + row_gap(8) + row1(25) = 73.
    assert_bounds(
        find_by_key(&tree, "grid"),
        0.0,
        0.0,
        330.0,
        73.0,
        "grid container",
    );
    assert_bounds(
        find_by_key(&tree, "g0"),
        0.0,
        0.0,
        60.0,
        73.0,
        "grid g0 row_span=2",
    );
    assert_bounds(
        find_by_key(&tree, "g1"),
        70.0,
        0.0,
        220.0,
        40.0,
        "grid g1 col_span=2",
    );
    assert_bounds(
        find_by_key(&tree, "g_auto"),
        300.0,
        0.0,
        30.0,
        20.0,
        "grid g_auto",
    );
    assert_bounds(
        find_by_key(&tree, "g3"),
        70.0,
        48.0,
        70.0,
        25.0,
        "grid g3 implicit row",
    );
    assert_bounds(
        find_by_key(&tree, "g4"),
        150.0,
        48.0,
        40.0,
        20.0,
        "grid g4 implicit row",
    );
}

// ---- 11. Fase 4: Margin & aspect_ratio ----

#[test]
fn golden_margin_and_aspect_ratio_layout() {
    struct MarginAspectApp;
    impl Application for MarginAspectApp {
        type State = ();
        type Message = ();
        fn init(_: &mut EffectCtx<'_, ()>) -> Result<()> {
            Ok(())
        }
        fn update(_: &mut (), _: (), _: &mut EffectCtx<'_, ()>) -> Result<()> {
            Ok(())
        }
        fn view(_: &()) -> Surfaces<()> {
            let mut s = Surfaces::new();
            s.push(
                Surface::floating("ma", Output::Primary)
                    .size((400.logical_px(), 300.logical_px()))
                    .child(
                        row()
                            .key("r")
                            .size((300.logical_px(), 100.logical_px()))
                            .gap(10.logical_px())
                            .child(
                                Container::new()
                                    .key("m0")
                                    .size((50.logical_px(), 40.logical_px()))
                                    .margin(Edges {
                                        top: 6.logical_px(),
                                        right: 12.logical_px(),
                                        bottom: 4.logical_px(),
                                        left: 8.logical_px(),
                                    }),
                            )
                            .child(
                                Container::new()
                                    .key("m1")
                                    .size((80.logical_px(), Length::Auto))
                                    .aspect_ratio(2.0)
                                    .margin(Edges::symmetric(0.logical_px(), 5.logical_px())),
                            )
                            .child(
                                Container::new()
                                    .key("m2")
                                    .size((Length::Auto, 60.logical_px()))
                                    .aspect_ratio(1.5),
                            ),
                    )
                    .child(
                        Container::stack()
                            .position(Position::absolute(0.logical_px(), 110.logical_px()))
                            .size((200.logical_px(), 100.logical_px()))
                            .child(
                                Container::new()
                                    .key("fill_m")
                                    .size(Size::fill())
                                    .margin(Edges::all(10.logical_px())),
                            ),
                    )
                    .child(
                        Container::new()
                            .key("both_def")
                            .position(Position::absolute(220.logical_px(), 110.logical_px()))
                            .size((50.logical_px(), 30.logical_px()))
                            .aspect_ratio(10.0),
                    ),
            );
            s
        }
    }

    let mut rt = software_rt::<MarginAspectApp>();
    rt.step().unwrap();
    let tree = rt.surface_node_layout("ma").unwrap();

    assert_bounds(
        find_by_key(&tree, "m0"),
        8.0,
        6.0,
        50.0,
        40.0,
        "margin m0 border box",
    );
    assert_bounds(
        find_by_key(&tree, "m1"),
        85.0,
        0.0,
        80.0,
        40.0,
        "aspect m1 width->height",
    );
    assert_bounds(
        find_by_key(&tree, "m2"),
        180.0,
        0.0,
        90.0,
        60.0,
        "aspect m2 height->width",
    );
    assert_bounds(
        find_by_key(&tree, "fill_m"),
        10.0,
        120.0,
        180.0,
        80.0,
        "fill with margin inset",
    );
    assert_bounds(
        find_by_key(&tree, "both_def"),
        220.0,
        110.0,
        50.0,
        30.0,
        "both definite ignores aspect_ratio",
    );
}

// ---- 12. Fase 4: on_layout callback (fires once on change, 0 on idle, bounded feedback guard) ----

#[test]
fn on_layout_emits_on_change_stays_idle_and_caps_feedback_loops() {
    struct State {
        width: f32,
        oscillate: bool,
        events: Vec<Bounds>,
    }
    #[derive(Clone)]
    enum Msg {
        SetWidth(f32),
        StartOscillate,
        LayoutObserved(Bounds),
    }
    struct OnLayoutApp;
    impl Application for OnLayoutApp {
        type State = State;
        type Message = Msg;
        fn init(_: &mut EffectCtx<'_, Msg>) -> Result<State> {
            Ok(State {
                width: 120.0,
                oscillate: false,
                events: Vec::new(),
            })
        }
        fn update(state: &mut State, msg: Msg, _: &mut EffectCtx<'_, Msg>) -> Result<()> {
            match msg {
                Msg::SetWidth(w) => state.width = w,
                Msg::StartOscillate => {
                    state.oscillate = true;
                    state.width += 1.0;
                }
                Msg::LayoutObserved(b) => {
                    state.events.push(b);
                    if state.oscillate {
                        state.width += 10.0;
                    }
                }
            }
            Ok(())
        }
        fn view(state: &State) -> Surfaces<Msg> {
            let mut s = Surfaces::new();
            s.push(
                Surface::floating("ol", Output::Primary)
                    .size((400.logical_px(), 100.logical_px()))
                    .child(
                        Container::new()
                            .key("box")
                            .size((state.width.logical_px(), 40.logical_px()))
                            .on_layout(|b| Some(Msg::LayoutObserved(b))),
                    ),
            );
            s
        }
    }

    let mut rt = software_rt::<OnLayoutApp>();
    // Initial step: fires once with (0, 0, 120, 40).
    rt.step().unwrap();
    assert_eq!(rt.state().events.len(), 1);
    assert_rect(
        rt.state().events[0],
        0.0,
        0.0,
        120.0,
        40.0,
        "initial on_layout",
    );

    // Idle steps: MUST NOT fire again!
    rt.step().unwrap();
    rt.step().unwrap();
    assert_eq!(
        rt.state().events.len(),
        1,
        "idle frames must not re-fire on_layout"
    );

    // Resize: fires exactly once with new bounds.
    rt.enqueue(Msg::SetWidth(200.0));
    rt.step().unwrap();
    assert_eq!(rt.state().events.len(), 2);
    assert_rect(
        rt.state().events[1],
        0.0,
        0.0,
        200.0,
        40.0,
        "resized on_layout",
    );

    // Oscillating feedback loop: must terminate cleanly after max 4 iterations in a single step.
    let before = rt.state().events.len();
    rt.enqueue(Msg::StartOscillate);
    rt.step().unwrap();
    let fired = rt.state().events.len() - before;
    assert_eq!(
        fired, 4,
        "feedback loop must be hard-capped at 4 relayout passes per frame, got {fired}"
    );
}

// ---- 13. Fase 5: Paint-only box style transitions (fill Oklab, corner_radius, border, shadow) ----

#[test]
fn phase5_paint_only_fill_radius_border_shadow_transitions() {
    struct State {
        active: bool,
    }
    #[derive(Clone)]
    enum Msg {
        Toggle,
    }
    struct StyleAnimApp;
    impl Application for StyleAnimApp {
        type State = State;
        type Message = Msg;
        fn init(_: &mut EffectCtx<'_, Msg>) -> Result<State> {
            Ok(State { active: false })
        }
        fn update(state: &mut State, msg: Msg, _: &mut EffectCtx<'_, Msg>) -> Result<()> {
            match msg {
                Msg::Toggle => state.active = !state.active,
            }
            Ok(())
        }
        fn view(state: &State) -> Surfaces<Msg> {
            let spec = TransitionSpec::tween(Duration::from_millis(200), Easing::Linear);
            let mut card = Container::new()
                .key("card")
                .position(Position::absolute(20.logical_px(), 20.logical_px()))
                .size((60.logical_px(), 40.logical_px()))
                .fill(if state.active {
                    Color::BLUE
                } else {
                    Color::RED
                })
                .corner_radius(if state.active {
                    CornerRadius::all(12.logical_px())
                } else {
                    CornerRadius::ZERO
                })
                .border(
                    if state.active {
                        4.logical_px()
                    } else {
                        0.logical_px()
                    },
                    Color::WHITE,
                )
                .transition_fill(spec)
                .transition_corner_radius(spec)
                .transition_border(spec)
                .transition_shadow(spec);
            if state.active {
                card = card.shadow(BoxShadow::new(
                    0.logical_px(),
                    4.logical_px(),
                    8.logical_px(),
                    Color::rgba(0, 0, 0, 200),
                ));
            }
            let mut s = Surfaces::new();
            s.push(
                Surface::floating("style-anim", Output::Primary)
                    .size((120.logical_px(), 100.logical_px()))
                    .background(Color::BLACK)
                    .child(card),
            );
            s
        }
    }

    let mut rt = software_rt::<StyleAnimApp>();
    rt.step().unwrap();
    // No active transitions on initial mount.
    assert!(!rt.advance_animations(Duration::from_millis(16)).unwrap());

    // Toggle to trigger fill/radius/border/shadow transitions.
    rt.enqueue(Msg::Toggle);
    rt.advance(Duration::from_millis(16)).unwrap();

    // Advance 100ms (50% midpoint) without rebuilding view.
    assert!(rt.advance_animations(Duration::from_millis(100)).unwrap());
    let fb = rt.rendered_buffer("style-anim").expect("rendered frame");
    // Sample interior pixel (50, 40) on 120x100 surface -> should equal Oklab midpoint of RED..BLUE.
    let idx = (40 * 120 + 50) * 4;
    let b = fb[idx];
    let g = fb[idx + 1];
    let r = fb[idx + 2];
    let expected = Color::RED.lerp_oklab(Color::BLUE, 0.5);
    assert!(
        (i16::from(r) - i16::from(expected.r)).abs() <= 2
            && (i16::from(g) - i16::from(expected.g)).abs() <= 2
            && (i16::from(b) - i16::from(expected.b)).abs() <= 2,
        "expected Oklab midpoint {:?}, got rgb({r},{g},{b})",
        expected
    );

    // Advance to settle (another 120ms -> past 200ms), then confirm 0 wakeups.
    rt.advance_animations(Duration::from_millis(120)).unwrap();
    assert!(
        !rt.advance_animations(Duration::from_millis(16)).unwrap(),
        "settled paint transitions must schedule 0 wakeups"
    );
}

// ---- 14. Fase 5: FLIP layout transition on keyed sibling reorder ----

#[test]
fn phase5_flip_layout_transition_on_keyed_reorder() {
    struct State {
        swapped: bool,
    }
    #[derive(Clone)]
    enum Msg {
        Swap,
    }
    struct FlipApp;
    impl Application for FlipApp {
        type State = State;
        type Message = Msg;
        fn init(_: &mut EffectCtx<'_, Msg>) -> Result<State> {
            Ok(State { swapped: false })
        }
        fn update(state: &mut State, msg: Msg, _: &mut EffectCtx<'_, Msg>) -> Result<()> {
            match msg {
                Msg::Swap => state.swapped = !state.swapped,
            }
            Ok(())
        }
        fn view(state: &State) -> Surfaces<Msg> {
            let spec = TransitionSpec::tween(Duration::from_millis(200), Easing::Linear);
            let order = if state.swapped {
                ["b", "a"]
            } else {
                ["a", "b"]
            };
            let mut s = Surfaces::new();
            s.push(
                Surface::floating("flip", Output::Primary)
                    .size((240.logical_px(), 60.logical_px()))
                    .child(row().size(Size::fill()).gap(10.logical_px()).children(
                        order.into_iter().map(|k| {
                            Container::new()
                                .key(k)
                                .size((100.logical_px(), 40.logical_px()))
                                .fill(Color::WHITE)
                                .transition_layout(spec)
                        }),
                    )),
            );
            s
        }
    }

    let mut rt = software_rt::<FlipApp>();
    rt.step().unwrap();
    let t0 = rt.surface_node_layout("flip").unwrap();
    assert_approx(
        find_by_key(&t0, "a").world_bounds.x.0,
        0.0,
        "init a.world.x",
    );
    assert_approx(
        find_by_key(&t0, "b").world_bounds.x.0,
        110.0,
        "init b.world.x",
    );

    // Swap order: layout bounds swap immediately, but visual world_bounds start at old positions!
    rt.enqueue(Msg::Swap);
    rt.advance(Duration::from_millis(16)).unwrap();
    let t_start = rt.surface_node_layout("flip").unwrap();
    assert_approx(
        find_by_key(&t_start, "a").bounds.x.0,
        110.0,
        "swapped a.bounds.x",
    );
    assert_approx(
        find_by_key(&t_start, "a").world_bounds.x.0,
        0.0,
        "FLIP a starts at old x",
    );
    assert_approx(
        find_by_key(&t_start, "b").world_bounds.x.0,
        110.0,
        "FLIP b starts at old x",
    );

    // Midpoint (100ms): both meet at x = 55 without calling view!
    assert!(rt.advance_animations(Duration::from_millis(100)).unwrap());
    let t_mid = rt.surface_node_layout("flip").unwrap();
    assert_approx(
        find_by_key(&t_mid, "a").world_bounds.x.0,
        55.0,
        "FLIP mid a.world.x",
    );
    assert_approx(
        find_by_key(&t_mid, "b").world_bounds.x.0,
        55.0,
        "FLIP mid b.world.x",
    );

    // Settled (120ms later): arrived at final positions with 0 further wakeups.
    rt.advance_animations(Duration::from_millis(120)).unwrap();
    let t_end = rt.surface_node_layout("flip").unwrap();
    assert_approx(
        find_by_key(&t_end, "a").world_bounds.x.0,
        110.0,
        "FLIP end a.world.x",
    );
    assert_approx(
        find_by_key(&t_end, "b").world_bounds.x.0,
        0.0,
        "FLIP end b.world.x",
    );
    assert!(
        !rt.advance_animations(Duration::from_millis(16)).unwrap(),
        "settled FLIP transition must schedule 0 wakeups"
    );
}

// ---- 15. Fase 5: Layout-driven transition_size (including Auto) with sibling flow & hit-test ----

#[test]
fn phase5_size_transition_auto_with_sibling_flow_and_hit_test() {
    struct State {
        expanded: bool,
        clicks: usize,
    }
    #[derive(Clone)]
    enum Msg {
        Toggle,
        Clicked,
    }
    struct AccordionApp;
    impl Application for AccordionApp {
        type State = State;
        type Message = Msg;
        fn init(_: &mut EffectCtx<'_, Msg>) -> Result<State> {
            Ok(State {
                expanded: false,
                clicks: 0,
            })
        }
        fn update(state: &mut State, msg: Msg, _: &mut EffectCtx<'_, Msg>) -> Result<()> {
            match msg {
                Msg::Toggle => state.expanded = !state.expanded,
                Msg::Clicked => state.clicks += 1,
            }
            Ok(())
        }
        fn view(state: &State) -> Surfaces<Msg> {
            let spec = TransitionSpec::tween(Duration::from_millis(200), Easing::Linear);
            let item_count = if state.expanded { 3 } else { 1 };
            let mut s = Surfaces::new();
            s.push(
                Surface::floating("acc", Output::Primary)
                    .size((200.logical_px(), 240.logical_px()))
                    .child(
                        column()
                            .size((200.logical_px(), Length::Auto))
                            .key("outer")
                            .child(
                                column()
                                    .key("panel")
                                    .size((200.logical_px(), Length::Auto))
                                    .clip(true)
                                    .fill(Color::GRAY)
                                    .transition_size(spec)
                                    .children((0..item_count).map(|i| {
                                        Container::new()
                                            .key(i)
                                            .size((200.logical_px(), 40.logical_px()))
                                    })),
                            )
                            .child(
                                Container::new()
                                    .key("btn")
                                    .size((200.logical_px(), 30.logical_px()))
                                    .fill(Color::BLUE)
                                    .on_click(Msg::Clicked),
                            ),
                    ),
            );
            s
        }
    }

    let mut rt = software_rt::<AccordionApp>();
    rt.step().unwrap();
    let t0 = rt.surface_node_layout("acc").unwrap();
    assert_approx(
        find_by_key(&t0, "panel").bounds.height.0,
        40.0,
        "init panel.h",
    );
    assert_approx(find_by_key(&t0, "btn").bounds.y.0, 40.0, "init btn.y");

    // Expand accordion from Auto(40) -> Auto(120): at t=0 starts smoothly at 40.
    rt.enqueue(Msg::Toggle);
    rt.advance(Duration::from_millis(16)).unwrap();
    let t_start = rt.surface_node_layout("acc").unwrap();
    assert_approx(
        find_by_key(&t_start, "panel").bounds.height.0,
        40.0,
        "start panel.h",
    );
    assert_approx(find_by_key(&t_start, "btn").bounds.y.0, 40.0, "start btn.y");

    // At 50% (100ms, animation-only tick without calling view!): panel.h=80, btn.y=80, outer.h=110.
    assert!(rt.advance_animations(Duration::from_millis(100)).unwrap());
    let t_mid = rt.surface_node_layout("acc").unwrap();
    assert_approx(
        find_by_key(&t_mid, "panel").bounds.height.0,
        80.0,
        "mid panel.h",
    );
    assert_approx(find_by_key(&t_mid, "btn").bounds.y.0, 80.0, "mid btn.y");
    assert_approx(
        find_by_key(&t_mid, "outer").bounds.height.0,
        110.0,
        "mid outer.h",
    );

    // Hit-test clicks the sibling button at its live mid-animation y (80..110)!
    assert!(rt.click_surface_point("acc", 50.0, 95.0));
    rt.step().unwrap();
    assert_eq!(
        rt.state().clicks,
        1,
        "click at mid-animation sibling position must hit button"
    );

    // Finish transition and verify settled geometry + 0 wakeups.
    rt.advance_animations(Duration::from_millis(250)).unwrap();
    let t_end = rt.surface_node_layout("acc").unwrap();
    assert_approx(
        find_by_key(&t_end, "panel").bounds.height.0,
        120.0,
        "end panel.h",
    );
    assert_approx(find_by_key(&t_end, "btn").bounds.y.0, 120.0, "end btn.y");
    assert!(
        !rt.advance_animations(Duration::from_millis(16)).unwrap(),
        "settled size transition must schedule 0 wakeups"
    );

    // Reduced motion snaps immediately with 0 ticks.
    rt.set_motion_preference(MotionPreference::Reduced);
    rt.enqueue(Msg::Toggle);
    rt.advance(Duration::from_millis(16)).unwrap();
    let t_red = rt.surface_node_layout("acc").unwrap();
    assert_approx(
        find_by_key(&t_red, "panel").bounds.height.0,
        40.0,
        "reduced panel.h",
    );
    assert_approx(find_by_key(&t_red, "btn").bounds.y.0, 40.0, "reduced btn.y");
    assert!(!rt.advance_animations(Duration::from_millis(16)).unwrap());
}

// ---- 16. Fase 8: Enter/Exit Presence Lifecycle (InFlow, OutOfFlow, Ghost Click Ignore, Rapid Toggle) ----

#[test]
fn phase8_enter_exit_ghost_lifecycle_inflow_outofflow_and_rapid_toggle() {
    struct State {
        show_toast: bool,
        out_of_flow: bool,
        toast_clicks: usize,
    }
    #[derive(Clone)]
    enum Msg {
        SetToast(bool),
        SetOutOfFlow(bool),
        ToastClicked,
    }
    struct PresenceApp;
    impl Application for PresenceApp {
        type State = State;
        type Message = Msg;
        fn init(_: &mut EffectCtx<'_, Msg>) -> Result<State> {
            Ok(State {
                show_toast: false,
                out_of_flow: false,
                toast_clicks: 0,
            })
        }
        fn update(state: &mut State, msg: Msg, _: &mut EffectCtx<'_, Msg>) -> Result<()> {
            match msg {
                Msg::SetToast(v) => state.show_toast = v,
                Msg::SetOutOfFlow(v) => state.out_of_flow = v,
                Msg::ToastClicked => state.toast_clicks += 1,
            }
            Ok(())
        }
        fn view(state: &State) -> Surfaces<Msg> {
            let spec = TransitionSpec::tween(Duration::from_millis(200), Easing::Linear);
            let exit_layout = if state.out_of_flow {
                ExitLayout::OutOfFlow
            } else {
                ExitLayout::InFlow
            };
            let mut col = column().size(Size::fill());
            if state.show_toast {
                col = col.child(
                    Container::new()
                        .key("toast")
                        .size((120.logical_px(), 40.logical_px()))
                        .fill(Color::RED)
                        .focusable(true)
                        .on_click(Msg::ToastClicked)
                        .enter(PresenceTransition::fade_slide(
                            spec,
                            0.logical_px(),
                            (-20.0).logical_px(),
                        ))
                        .exit_with_layout(PresenceTransition::fade(spec), exit_layout),
                );
            }
            col = col.child(
                Container::new()
                    .key("below")
                    .size((120.logical_px(), 30.logical_px()))
                    .fill(Color::BLUE),
            );
            let mut s = Surfaces::new();
            s.push(
                Surface::floating("pres", Output::Primary)
                    .size((200.logical_px(), 120.logical_px()))
                    .child(col),
            );
            s
        }
    }

    let mut rt = software_rt::<PresenceApp>();
    rt.step().unwrap();
    let t0 = rt.surface_node_layout("pres").unwrap();
    assert_approx(find_by_key(&t0, "below").bounds.y.0, 0.0, "init below.y");

    // 1. Mount toast -> enters from opacity 0.0 + slide y=-20 to opacity 1.0 + y=0.
    rt.enqueue(Msg::SetToast(true));
    rt.advance(Duration::from_millis(16)).unwrap();
    let t_enter0 = rt.surface_node_layout("pres").unwrap();
    let toast0 = find_by_key(&t_enter0, "toast");
    assert_approx(toast0.opacity, 0.0, "enter start opacity");
    assert_approx(toast0.world_bounds.y.0, -20.0, "enter start slide y");
    assert_approx(
        find_by_key(&t_enter0, "below").bounds.y.0,
        40.0,
        "below pushed to 40",
    );

    assert!(rt.advance_animations(Duration::from_millis(100)).unwrap());
    let t_enter50 = rt.surface_node_layout("pres").unwrap();
    assert_approx(
        find_by_key(&t_enter50, "toast").opacity,
        0.5,
        "enter 50% opacity",
    );

    rt.advance_animations(Duration::from_millis(120)).unwrap();
    assert!(
        !rt.advance_animations(Duration::from_millis(16)).unwrap(),
        "settled enter must schedule 0 wakeups"
    );
    // Live toast is clickable.
    assert!(rt.click_surface_point("pres", 20.0, 20.0));
    rt.step().unwrap();
    assert_eq!(rt.state().toast_clicks, 1);

    // 2. Unmount toast (InFlow default): becomes non-interactive ghost in flow!
    rt.enqueue(Msg::SetToast(false));
    rt.advance(Duration::from_millis(16)).unwrap();
    // Click on exiting ghost must be ignored (handlers stripped!).
    assert!(
        !rt.click_surface_point("pres", 20.0, 20.0),
        "exiting ghost must ignore pointer clicks"
    );
    // At 50% (100ms): ghost is still visible at opacity 0.5 and keeps `below` at y=40 (InFlow).
    assert!(rt.advance_animations(Duration::from_millis(100)).unwrap());
    let t_exit50 = rt.surface_node_layout("pres").unwrap();
    assert_approx(
        find_by_key(&t_exit50, "toast").opacity,
        0.5,
        "exit 50% opacity",
    );
    assert_approx(
        find_by_key(&t_exit50, "below").bounds.y.0,
        40.0,
        "InFlow keeps below at 40",
    );

    // 3. Rapid toggle mid-exit (at 100ms + 16ms = 116ms -> 1 - 116/200 = 0.42 -> ZERO jump!).
    rt.enqueue(Msg::SetToast(true));
    rt.advance(Duration::from_millis(16)).unwrap();
    let t_resurrect = rt.surface_node_layout("pres").unwrap();
    assert_approx(
        find_by_key(&t_resurrect, "toast").opacity,
        0.42,
        "resurrected ghost resumes smoothly from exact mid-exit opacity",
    );
    rt.advance_animations(Duration::from_millis(250)).unwrap();
    assert!(rt.click_surface_point("pres", 20.0, 20.0));
    rt.step().unwrap();
    assert_eq!(
        rt.state().toast_clicks,
        2,
        "resurrected node must restore clicks"
    );

    // 4. Full InFlow exit to completion -> ghost pruned & `below` reflows to y=0 & 0 wakeups.
    rt.enqueue(Msg::SetToast(false));
    rt.advance(Duration::from_millis(16)).unwrap();
    rt.advance_animations(Duration::from_millis(250)).unwrap();
    let t_pruned = rt.surface_node_layout("pres").unwrap();
    let toast_key = ElementKey::from_hashable(&"toast");
    assert!(
        !t_pruned.iter().any(|n| n.key == Some(toast_key)),
        "settled ghost must be pruned from retained tree"
    );
    assert_approx(
        find_by_key(&t_pruned, "below").bounds.y.0,
        0.0,
        "below reflows to 0 after InFlow prune",
    );
    assert!(!rt.advance_animations(Duration::from_millis(16)).unwrap());

    // 5. OutOfFlow exit: `below` reflows IMMEDIATELY to y=0 while ghost fades out at old position!
    rt.enqueue(Msg::SetOutOfFlow(true));
    rt.enqueue(Msg::SetToast(true));
    rt.advance(Duration::from_millis(16)).unwrap();
    rt.advance_animations(Duration::from_millis(250)).unwrap();

    rt.enqueue(Msg::SetToast(false));
    rt.advance(Duration::from_millis(16)).unwrap();
    let t_oof = rt.surface_node_layout("pres").unwrap();
    assert_approx(
        find_by_key(&t_oof, "below").bounds.y.0,
        0.0,
        "OutOfFlow lets below reflow immediately",
    );
    assert_approx(
        find_by_key(&t_oof, "toast").bounds.y.0,
        0.0,
        "OutOfFlow ghost stays pinned at old y",
    );
    rt.advance_animations(Duration::from_millis(250)).unwrap();
    assert!(!rt.advance_animations(Duration::from_millis(16)).unwrap());

    // 6. Reduced motion: enter snaps immediately, exit creates 0 ghosts.
    rt.set_motion_preference(MotionPreference::Reduced);
    rt.enqueue(Msg::SetToast(true));
    rt.advance(Duration::from_millis(16)).unwrap();
    let t_red_in = rt.surface_node_layout("pres").unwrap();
    assert_approx(
        find_by_key(&t_red_in, "toast").opacity,
        1.0,
        "reduced enter snaps to 1.0",
    );
    assert!(!rt.advance_animations(Duration::from_millis(16)).unwrap());

    rt.enqueue(Msg::SetToast(false));
    rt.advance(Duration::from_millis(16)).unwrap();
    assert!(!rt.advance_animations(Duration::from_millis(16)).unwrap());
}

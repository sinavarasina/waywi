use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use waywi::prelude::*;

thread_local! {
    static MEMO_BUILDS: Cell<usize> = const { Cell::new(0) };
}

#[derive(Default)]
struct ReconcileState {
    count: u32,
    visible: bool,
    osd_seq: u64,
    hide_fired: usize,
    memo_version: u32,
    keyed_tick: usize,
}

#[derive(Clone)]
enum ReconcileMsg {
    ShowOsd,
    HideOsd,
    Sub(ChildMsg),
    BumpMemo,
    ToggleVisible(bool),
    Quit,
}

#[derive(Clone)]
enum ChildMsg {
    Pressed,
}

fn child_component(count: u32) -> Element<ChildMsg> {
    row()
        .gap(6.logical_px())
        .child(
            Container::new()
                .key("btn")
                .size((80.logical_px(), 32.logical_px()))
                .fill(Color::rgb(40, 120, 220))
                .on_click(ChildMsg::Pressed),
        )
        .child(
            Container::new()
                .key("indicator")
                .size((20.logical_px(), 32.logical_px()))
                .fill(if count > 0 { Color::GREEN } else { Color::GRAY }),
        )
        .into()
}

struct ReconcileTestApp;

impl Application for ReconcileTestApp {
    type State = ReconcileState;
    type Message = ReconcileMsg;

    fn init(_ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
        Ok(ReconcileState {
            visible: true,
            ..Default::default()
        })
    }

    fn update(
        state: &mut Self::State,
        msg: Self::Message,
        ctx: &mut EffectCtx<'_, Self::Message>,
    ) -> Result<()> {
        match msg {
            ReconcileMsg::ShowOsd => {
                state.visible = true;
                state.osd_seq += 1;
            }
            ReconcileMsg::HideOsd => {
                state.hide_fired += 1;
                state.visible = false;
            }
            ReconcileMsg::Sub(ChildMsg::Pressed) => state.count += 10,
            ReconcileMsg::BumpMemo => state.memo_version += 1,
            ReconcileMsg::ToggleVisible(v) => state.visible = v,
            ReconcileMsg::Quit => ctx.quit(),
        }
        Ok(())
    }

    fn view(state: &Self::State) -> Surfaces<Self::Message> {
        let mut surfaces = Surfaces::new();
        if !state.visible {
            return surfaces;
        }

        let mapped_child = child_component(state.count).map(ReconcileMsg::Sub);
        let memo_el = Element::memo("memo-box", &state.memo_version, |_v| {
            MEMO_BUILDS.with(|c| c.set(c.get() + 1));
            Container::new()
                .key("inner-memo")
                .size((40.logical_px(), 20.logical_px()))
                .fill(Color::RED)
        });

        surfaces.push(
            Surface::floating("main-card", Output::Primary)
                .size((240.logical_px(), 80.logical_px()))
                .background(Color::rgba(20, 20, 30, 220))
                .child(
                    column()
                        .padding(Edges::all(8.logical_px()))
                        .gap(4.logical_px())
                        .child(mapped_child)
                        .child(memo_el),
                ),
        );

        surfaces.push(Surface::memo("static-badge", &state.memo_version, |_v| {
            Surface::floating("static-badge-surf", Output::Primary)
                .size((40.logical_px(), 40.logical_px()))
                .child(Container::new().size(Size::fill()).fill(Color::BLUE))
        }));

        let _ = state.keyed_tick;
        surfaces
    }

    fn subscriptions(state: &Self::State) -> Subscriptions<Self::Message> {
        let mut subs = Subscriptions::new();
        if state.osd_seq > 0 && state.visible {
            subs.push(Timer::once(
                ("osd-hide", state.osd_seq),
                Duration::from_millis(500),
                ReconcileMsg::HideOsd,
            ));
        }
        subs
    }
}

#[test]
fn zero_alloc_steady_state_memoization_and_mapped_click_routing() {
    MEMO_BUILDS.with(|c| c.set(0));
    let mut rt = HeadlessRuntime::<ReconcileTestApp>::new(
        Capabilities::from_compile_features(),
        vec![OutputInfo {
            id: OutputId(1),
            logical_size: LogicalSize::new(1920.logical_px(), 1080.logical_px()),
            ..OutputInfo::default()
        }],
    )
    .unwrap();
    assert_eq!(rt.surface_count(), 2);
    assert_eq!(MEMO_BUILDS.with(|c| c.get()), 1);

    // Steady-state re-evaluation should hit memo and use 0 arena heap fallbacks.
    for _ in 0..5 {
        rt.step().unwrap();
    }
    assert_eq!(rt.arena_heap_fallbacks(), 0);
    assert_eq!(MEMO_BUILDS.with(|c| c.get()), 1);

    // Bumping memo key triggers rebuild once.
    rt.enqueue(ReconcileMsg::BumpMemo);
    rt.step().unwrap();
    assert_eq!(MEMO_BUILDS.with(|c| c.get()), 2);

    // Click mapped child inside `Column` (8px top/left padding -> button is at ~16,16).
    assert!(rt.click_surface_point("main-card", 16.0, 16.0));
    rt.step().unwrap();
    assert_eq!(rt.state().count, 10);

    // Hiding surface reconciles live surfaces cleanly down to 0.
    rt.enqueue(ReconcileMsg::ToggleVisible(false));
    rt.step().unwrap();
    assert_eq!(rt.surface_count(), 0);

    rt.enqueue(ReconcileMsg::Quit);
    rt.step().unwrap();
    assert!(rt.quit_requested());
}

#[test]
fn keyed_timer_resets_when_sequence_key_changes() {
    let t0 = Instant::now();
    let mut rt = HeadlessRuntime::<ReconcileTestApp>::new(
        Capabilities::from_compile_features(),
        vec![OutputInfo {
            id: OutputId(1),
            logical_size: LogicalSize::new(1920.logical_px(), 1080.logical_px()),
            ..OutputInfo::default()
        }],
    )
    .unwrap();

    rt.enqueue(ReconcileMsg::ShowOsd);
    rt.step_at(t0).unwrap();
    assert!(rt.state().visible);

    // At +300ms, sequence changes -> old 500ms timer cancelled, new one expires at +800ms.
    rt.enqueue(ReconcileMsg::ShowOsd);
    rt.step_at(t0 + Duration::from_millis(300)).unwrap();

    // At +550ms, old timer would have fired; new key keeps OSD visible!
    rt.step_at(t0 + Duration::from_millis(550)).unwrap();
    assert!(rt.state().visible);
    assert_eq!(rt.state().hide_fired, 0);

    // At +820ms, new keyed timer fires cleanly.
    rt.step_at(t0 + Duration::from_millis(820)).unwrap();
    assert!(!rt.state().visible);
    assert_eq!(rt.state().hide_fired, 1);

    let _ = Rc::new(0);
}

#[test]
fn pointer_buttons_and_surface_drag_routing() {
    struct DragState {
        x: f32,
        y: f32,
        dragging: bool,
        offset_x: f32,
        offset_y: f32,
        opened: bool,
        deleted: bool,
    }
    #[derive(Clone)]
    enum DragMsg {
        Down(PointerEvent),
        Move(PointerEvent),
        Up(PointerEvent),
    }
    struct DragApp;
    impl Application for DragApp {
        type State = DragState;
        type Message = DragMsg;
        fn init(_ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            Ok(DragState {
                x: 40.0,
                y: 50.0,
                dragging: false,
                offset_x: 0.0,
                offset_y: 0.0,
                opened: false,
                deleted: false,
            })
        }
        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            _ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                DragMsg::Down(ev) => match ev.button {
                    Some(MouseButton::Left) => {
                        state.dragging = true;
                        state.offset_x = ev.position.x.0 - state.x;
                        state.offset_y = ev.position.y.0 - state.y;
                    }
                    Some(MouseButton::Middle) => state.opened = true,
                    Some(MouseButton::Right) => state.deleted = true,
                    _ => {}
                },
                DragMsg::Move(ev) if state.dragging => {
                    state.x = ev.position.x.0 - state.offset_x;
                    state.y = ev.position.y.0 - state.offset_y;
                }
                DragMsg::Move(_) => {}
                DragMsg::Up(ev) if ev.button == Some(MouseButton::Left) => {
                    state.dragging = false;
                }
                DragMsg::Up(_) => {}
            }
            Ok(())
        }
        fn view(state: &Self::State) -> Surfaces<Self::Message> {
            let mut s = Surfaces::new();
            let mut overlay = Surface::overlay("drag-overlay", Output::Primary)
                .input_mode(if state.dragging {
                    InputMode::Full
                } else {
                    InputMode::Selective
                })
                .on_pointer_move(|ev| Some(DragMsg::Move(ev)))
                .on_pointer_up(|ev| Some(DragMsg::Up(ev)));
            if !state.deleted {
                overlay = overlay.child(
                    Container::new()
                        .key("pill")
                        .position(Position::Absolute {
                            x: LogicalPx(state.x),
                            y: LogicalPx(state.y),
                        })
                        .size((120.logical_px(), 40.logical_px()))
                        .fill(Color::rgb(60, 120, 200))
                        .on_pointer_down(|ev| Some(DragMsg::Down(ev))),
                );
            }
            s.push(overlay);
            s
        }
    }

    let mut rt = HeadlessRuntime::<DragApp>::new(
        Capabilities::from_compile_features(),
        vec![OutputInfo {
            id: OutputId(1),
            logical_size: LogicalSize::new(800.logical_px(), 600.logical_px()),
            ..OutputInfo::default()
        }],
    )
    .unwrap();
    rt.step().unwrap();

    // Left press on pill at (60, 65) starts drag with grab offset (20, 15).
    assert!(rt.pointer_down_surface_point("drag-overlay", 60.0, 65.0, MouseButton::Left));
    rt.step().unwrap();
    assert!(rt.state().dragging);

    // Drag across overlay surface to (300, 220) -> pill lands at (280, 205).
    assert!(rt.pointer_move_surface_point("drag-overlay", 300.0, 220.0));
    rt.step().unwrap();
    assert!((rt.state().x - 280.0).abs() < 0.1);
    assert!((rt.state().y - 205.0).abs() < 0.1);

    // Release Left button ends drag.
    assert!(rt.pointer_up_surface_point("drag-overlay", 300.0, 220.0, MouseButton::Left));
    rt.step().unwrap();
    assert!(!rt.state().dragging);

    // Middle click at new pill coordinates (310, 215) opens notification.
    assert!(rt.pointer_down_surface_point("drag-overlay", 310.0, 215.0, MouseButton::Middle));
    rt.step().unwrap();
    assert!(rt.state().opened);

    // Right click at new pill coordinates deletes notification.
    assert!(rt.pointer_down_surface_point("drag-overlay", 310.0, 215.0, MouseButton::Right));
    rt.step().unwrap();
    assert!(rt.state().deleted);
}

#[test]
fn headless_dispatches_hover_leave_and_click_sound() {
    #[derive(Default)]
    struct HoverState {
        hovered: u32,
        left: u32,
        clicked: u32,
        #[cfg(any(
            feature = "pipewire",
            feature = "pulseaudio",
            feature = "alsa",
            feature = "audio-playback"
        ))]
        sound: Option<SoundAsset>,
    }

    #[derive(Clone)]
    enum HoverMsg {
        Hovered,
        Left,
        Clicked,
    }

    struct HoverApp;

    impl Application for HoverApp {
        type State = HoverState;
        type Message = HoverMsg;

        fn init(ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            #[cfg(any(
                feature = "pipewire",
                feature = "pulseaudio",
                feature = "alsa",
                feature = "audio-playback"
            ))]
            let sound = Some(ctx.player()?.load_preset(SoundPreset::Click));
            #[cfg(not(any(
                feature = "pipewire",
                feature = "pulseaudio",
                feature = "alsa",
                feature = "audio-playback"
            )))]
            let _ = ctx;
            Ok(HoverState {
                #[cfg(any(
                    feature = "pipewire",
                    feature = "pulseaudio",
                    feature = "alsa",
                    feature = "audio-playback"
                ))]
                sound,
                ..Default::default()
            })
        }

        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            _ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                HoverMsg::Hovered => state.hovered += 1,
                HoverMsg::Left => state.left += 1,
                HoverMsg::Clicked => state.clicked += 1,
            }
            Ok(())
        }

        fn view(state: &Self::State) -> Surfaces<Self::Message> {
            let btn = Container::new()
                .key("btn")
                .size((100.logical_px(), 40.logical_px()))
                .fill(Color::BLUE)
                .on_hover(HoverMsg::Hovered)
                .on_leave(HoverMsg::Left)
                .on_click(HoverMsg::Clicked);
            #[cfg(any(
                feature = "pipewire",
                feature = "pulseaudio",
                feature = "alsa",
                feature = "audio-playback"
            ))]
            let btn = if let Some(snd) = state.sound {
                btn.on_click_sound(snd).on_hover_sound((snd, 0.5))
            } else {
                btn
            };
            #[cfg(not(any(
                feature = "pipewire",
                feature = "pulseaudio",
                feature = "alsa",
                feature = "audio-playback"
            )))]
            let _ = state;

            let mut surfaces = Surfaces::new();
            surfaces.push(Surface::overlay("hover-bar", Output::Primary).child(btn));
            surfaces
        }
    }

    let mut rt = HeadlessRuntime::<HoverApp>::new(
        Capabilities::from_compile_features(),
        vec![OutputInfo {
            id: OutputId(1),
            logical_size: LogicalSize::new(400.logical_px(), 100.logical_px()),
            ..OutputInfo::default()
        }],
    )
    .unwrap();
    rt.step().unwrap();

    // Moving onto the button fires `on_hover` once.
    assert!(rt.pointer_move_surface_point("hover-bar", 20.0, 20.0));
    rt.step().unwrap();
    assert_eq!(rt.state().hovered, 1);
    assert_eq!(rt.state().left, 0);

    // Moving within the same node does not re-fire `on_hover`.
    assert!(!rt.pointer_move_surface_point("hover-bar", 30.0, 20.0));
    rt.step().unwrap();
    assert_eq!(rt.state().hovered, 1);

    // Clicking fires `on_click` (and `on_click_sound` when audio features are enabled).
    assert!(rt.click_surface_point("hover-bar", 30.0, 20.0));
    rt.step().unwrap();
    assert_eq!(rt.state().clicked, 1);

    // Moving off the button fires `on_leave`.
    assert!(rt.pointer_move_surface_point("hover-bar", 250.0, 20.0));
    rt.step().unwrap();
    assert_eq!(rt.state().left, 1);

    // Re-entering and leaving the surface also fires `on_leave`.
    assert!(rt.pointer_move_surface_point("hover-bar", 20.0, 20.0));
    rt.step().unwrap();
    assert!(rt.pointer_leave_surface("hover-bar"));
    rt.step().unwrap();
    assert_eq!(rt.state().hovered, 2);
    assert_eq!(rt.state().left, 2);
}

#[test]
fn auto_group_with_fill_background_hugs_intrinsic_siblings() {
    #[derive(Default)]
    struct HugState;

    #[derive(Clone)]
    enum HugMsg {
        LeftHit,
        RightHit,
    }

    struct HugApp;

    impl Application for HugApp {
        type State = HugState;
        type Message = HugMsg;

        fn init(_ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            Ok(HugState)
        }

        fn update(
            _state: &mut Self::State,
            _msg: Self::Message,
            _ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            Ok(())
        }

        fn view(_state: &Self::State) -> Surfaces<Self::Message> {
            let pill = |label: &str, msg: HugMsg| {
                stack()
                    .size(Size::new(Length::Auto, 24.logical_px()))
                    .on_click(msg)
                    .child(
                        Container::new()
                            .size(Size::fill())
                            .fill(Color::rgb(24, 24, 37)),
                    )
                    .child(
                        row()
                            .size(Size::new(Length::Auto, 24.logical_px()))
                            .padding(Edges::symmetric(0.logical_px(), 6.logical_px()))
                            .align(Align::Center)
                            .child(
                                Container::new()
                                    .size((40.logical_px(), 12.logical_px()))
                                    .fill(Color::WHITE),
                            ),
                    )
                    .accessible_label(label.to_owned())
            };
            let right_group = row()
                .position(Position::relative_to_parent(
                    Percent::new(100.0),
                    Percent::new(50.0),
                ))
                .anchor(ElementAnchor::CenterRight)
                .child(pill("right", HugMsg::RightHit));

            let mut surfaces = Surfaces::new();
            surfaces.push(
                Surface::panel("bar", Output::Primary)
                    .size(Size::new(Length::Fill, 24.logical_px()))
                    .child(
                        stack()
                            .size(Size::fill())
                            .child(row().child(pill("left", HugMsg::LeftHit)))
                            .child(right_group),
                    ),
            );
            surfaces
        }
    }

    let mut rt = HeadlessRuntime::<HugApp>::new(
        Capabilities::from_compile_features(),
        vec![OutputInfo {
            id: OutputId(1),
            logical_size: LogicalSize::new(1000.logical_px(), 24.logical_px()),
            ..OutputInfo::default()
        }],
    )
    .unwrap();
    rt.step().unwrap();

    // Left pill hugs 40 + 12 = 52px width cleanly (x: 0..52), leaving middle empty.
    assert!(rt.click_surface_point("bar", 26.0, 12.0));
    assert!(!rt.click_surface_point("bar", 500.0, 12.0));
    // Right pill is anchored cleanly to the right edge (x: 948..1000).
    assert!(rt.click_surface_point("bar", 974.0, 12.0));
}

#[test]
fn floating_surface_resizes_dynamically_with_px_and_auto_sizes() {
    #[derive(Clone, Default)]
    struct ResizeState {
        year_mode: bool,
        auto_lines: usize,
    }
    #[derive(Clone, Debug)]
    enum ResizeMsg {
        ToggleYear,
        SetLines(usize),
    }

    struct ResizeApp;
    impl Application for ResizeApp {
        type State = ResizeState;
        type Message = ResizeMsg;

        fn init(_ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            Ok(ResizeState {
                year_mode: false,
                auto_lines: 1,
            })
        }

        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            _ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                ResizeMsg::ToggleYear => state.year_mode = !state.year_mode,
                ResizeMsg::SetLines(n) => state.auto_lines = n,
            }
            Ok(())
        }

        fn view(state: &Self::State) -> Surfaces<Self::Message> {
            let mut surfaces = Surfaces::new();
            let (w, h) = if state.year_mode {
                (690.0, 654.0)
            } else {
                (252.0, 198.0)
            };
            surfaces.push(
                Surface::floating("calendar", Output::Primary)
                    .anchor(Anchor::TOP | Anchor::RIGHT)
                    .size((w.logical_px(), h.logical_px()))
                    .child(Container::new().size(Size::fill()).fill(Color::BLACK)),
            );

            let mut col = column().padding(Edges::all(8.logical_px()));
            for i in 0..state.auto_lines {
                col = col.child(
                    Container::new()
                        .size((((80 + i * 30) as f32).logical_px(), 20.logical_px()))
                        .fill(Color::WHITE),
                );
            }
            surfaces.push(
                Surface::floating("auto-tip", Output::Primary)
                    .size(Size::auto())
                    .child(col),
            );
            surfaces
        }
    }

    let mut rt = HeadlessRuntime::<ResizeApp>::new(
        Capabilities::from_compile_features(),
        vec![OutputInfo {
            id: OutputId(1),
            logical_size: LogicalSize::new(1920.logical_px(), 1080.logical_px()),
            ..OutputInfo::default()
        }],
    )
    .unwrap();
    rt.step().unwrap();
    assert_eq!(
        rt.surface_logical_size("calendar"),
        Some(LogicalSize::new(252.logical_px(), 198.logical_px()))
    );
    assert_eq!(
        rt.surface_logical_size("auto-tip"),
        Some(LogicalSize::new(96.logical_px(), 36.logical_px()))
    );

    // Simulate compositor configure locking previous size, then toggle larger -> must expand!
    assert!(rt.simulate_surface_configure(
        "calendar",
        LogicalSize::new(252.logical_px(), 198.logical_px())
    ));
    rt.enqueue(ResizeMsg::ToggleYear);
    rt.step().unwrap();
    assert_eq!(
        rt.surface_logical_size("calendar"),
        Some(LogicalSize::new(690.logical_px(), 654.logical_px()))
    );
    assert_eq!(rt.rendered_buffer("calendar").unwrap().len(), 690 * 654 * 4);

    // Simulate configure at 690x654, then toggle back -> must shrink cleanly without stale buffer!
    assert!(rt.simulate_surface_configure(
        "calendar",
        LogicalSize::new(690.logical_px(), 654.logical_px())
    ));
    rt.enqueue(ResizeMsg::ToggleYear);
    rt.step().unwrap();
    assert_eq!(
        rt.surface_logical_size("calendar"),
        Some(LogicalSize::new(252.logical_px(), 198.logical_px()))
    );
    assert_eq!(rt.rendered_buffer("calendar").unwrap().len(), 252 * 198 * 4);

    // Auto-sized tooltip surface grows cleanly when rows are added.
    rt.enqueue(ResizeMsg::SetLines(3));
    rt.step().unwrap();
    assert_eq!(
        rt.surface_logical_size("auto-tip"),
        Some(LogicalSize::new(156.logical_px(), 76.logical_px()))
    );
}

#[test]
fn headless_runtime_routes_ime_events_and_reconciles_ime_config() {
    #[derive(Default)]
    struct ImeState {
        input: TextInputState,
        focused: bool,
    }

    #[derive(Clone)]
    enum ImeMsg {
        Ime(ImeEvent),
        Key(KeyEvent),
    }

    struct ImeApp;

    impl Application for ImeApp {
        type State = ImeState;
        type Message = ImeMsg;

        fn init(_ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            Ok(ImeState::default())
        }

        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            _ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                ImeMsg::Ime(ev) => {
                    match &ev {
                        ImeEvent::Enter => state.focused = true,
                        ImeEvent::Leave => state.focused = false,
                        ImeEvent::Update { .. } => {}
                    }
                    state.input.handle_ime(&ev);
                }
                ImeMsg::Key(ev) => {
                    state.input.handle_key(&ev);
                }
            }
            Ok(())
        }

        fn view(state: &Self::State) -> Surfaces<Self::Message> {
            let mut s = Surfaces::new();
            let cursor_x = (state.input.before_cursor().chars().count() as f32 * 8.0).logical_px();
            s.push(
                Surface::floating("ime-input", Output::Primary)
                    .size((240.logical_px(), 44.logical_px()))
                    .ime(
                        ImeConfig::enabled()
                            .from_text_input(&state.input)
                            .cursor_rect(Bounds::new(
                                cursor_x,
                                8.logical_px(),
                                2.logical_px(),
                                20.logical_px(),
                            ))
                            .content_purpose(ImeContentPurpose::Normal),
                    )
                    .on_ime(|ev| Some(ImeMsg::Ime(ev)))
                    .on_key(|ev| Some(ImeMsg::Key(ev))),
            );
            s
        }
    }

    let mut rt = HeadlessRuntime::<ImeApp>::new(
        Capabilities::from_compile_features(),
        vec![OutputInfo {
            id: OutputId(1),
            logical_size: LogicalSize::new(1920.logical_px(), 1080.logical_px()),
            ..OutputInfo::default()
        }],
    )
    .unwrap();
    rt.step().unwrap();

    assert!(
        rt.surface_ime_config("ime-input")
            .is_some_and(|c| c.enabled)
    );

    // IME Enter -> Preedit -> Commit -> Surrounding text synced cleanly to SurfaceSpec.
    assert!(rt.simulate_ime("ime-input", ImeEvent::Enter));
    rt.step().unwrap();
    assert!(rt.state().focused);

    assert!(rt.simulate_ime(
        "ime-input",
        ImeEvent::Update {
            delete_before: 0,
            delete_after: 0,
            commit: None,
            preedit: Some(ImePreedit {
                text: "nihon".into(),
                cursor_begin: Some(0),
                cursor_end: Some(5),
            }),
        }
    ));
    rt.step().unwrap();
    assert_eq!(rt.state().input.display_segments(), ("", "nihon", ""));
    // Preedit must NOT leak into surrounding plain text sent back to compositor!
    assert_eq!(
        rt.surface_ime_config("ime-input")
            .and_then(|c| c.surrounding_text.as_ref())
            .map(|s| s.text.as_str()),
        Some("")
    );

    assert!(rt.simulate_ime(
        "ime-input",
        ImeEvent::Update {
            delete_before: 0,
            delete_after: 0,
            commit: Some("日本".into()),
            preedit: None,
        }
    ));
    rt.step().unwrap();
    assert_eq!(rt.state().input.text(), "日本");
    let cfg = rt.surface_ime_config("ime-input").unwrap();
    assert_eq!(
        cfg.surrounding_text
            .as_ref()
            .map(|s| (s.text.as_str(), s.cursor)),
        Some(("日本", "日本".len()))
    );
    assert_eq!(
        cfg.cursor_rect,
        Some(Bounds::new(
            16.logical_px(),
            8.logical_px(),
            2.logical_px(),
            20.logical_px()
        ))
    );
    let seq_after_ime = cfg.external_change_seq;

    // External backspace bumps external_change_seq so compositor receives ChangeCause::Other.
    assert!(rt.key_surface(
        "ime-input",
        KeyEvent {
            key: Key::Backspace,
            modifiers: Modifiers::empty(),
            repeat: false,
            utf8: None,
        }
    ));
    rt.step().unwrap();
    assert_eq!(rt.state().input.text(), "日");
    assert!(
        rt.surface_ime_config("ime-input")
            .unwrap()
            .external_change_seq
            > seq_after_ime
    );
}

#[test]
fn headless_popup_dismiss_and_xdg_activation_capabilities() {
    #[derive(Clone)]
    enum Msg {
        Dismissed,
        RequestToken,
        GotToken(std::result::Result<String, String>),
    }

    #[derive(Default)]
    struct State {
        popup_open: bool,
        dismissed_count: usize,
        last_token: Option<std::result::Result<String, String>>,
    }

    struct PopupAndActApp;

    impl Application for PopupAndActApp {
        type State = State;
        type Message = Msg;

        fn init(_ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            Ok(State {
                popup_open: true,
                ..State::default()
            })
        }

        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                Msg::Dismissed => {
                    state.dismissed_count += 1;
                    state.popup_open = false;
                }
                Msg::RequestToken => {
                    ctx.request_activation_token(Some("org.waywi.Test"), |res| {
                        Msg::GotToken(res.map_err(|e| format!("{e}")))
                    });
                }
                Msg::GotToken(res) => {
                    if let Ok(ref tok) = res {
                        ctx.activate_surface("bar", tok.clone())?;
                    }
                    state.last_token = Some(res);
                }
            }
            Ok(())
        }

        fn view(state: &Self::State) -> Surfaces<Self::Message> {
            let mut s = Surfaces::new();
            s.push(
                Surface::panel("bar", Output::Primary).size((800.logical_px(), 32.logical_px())),
            );
            if state.popup_open {
                s.push(
                    Surface::popup("menu", "bar")
                        .size((160.logical_px(), 96.logical_px()))
                        .positioner(
                            PopupPositioner::new(Bounds::from_xywh(10.0, 0.0, 60.0, 32.0))
                                .anchor(PopupAnchor::BottomLeft)
                                .gravity(PopupGravity::BottomRight),
                        )
                        .on_close(Msg::Dismissed),
                );
            }
            s
        }
    }

    // 1. With Capability::XdgActivation enabled: token succeeds and activation is recorded.
    let mut caps_enabled = Capabilities::from_compile_features();
    caps_enabled.set(Capability::XdgActivation, true);
    let outputs = vec![OutputInfo {
        id: OutputId(1),
        logical_size: LogicalSize::new(800.logical_px(), 600.logical_px()),
        ..OutputInfo::default()
    }];
    let mut rt = HeadlessRuntime::<PopupAndActApp>::new(caps_enabled, outputs.clone()).unwrap();
    assert_eq!(rt.surface_count(), 2);
    assert_eq!(
        rt.surface_logical_size("menu"),
        Some(LogicalSize::new(160.logical_px(), 96.logical_px()))
    );

    // Dismissing popup fires on_close without setting quit_requested.
    assert!(rt.simulate_popup_dismiss("menu"));
    rt.step().unwrap();
    assert_eq!(rt.state().dismissed_count, 1);
    assert!(!rt.quit_requested());
    assert_eq!(rt.surface_count(), 1);

    // Request activation token + activate_surface.
    rt.enqueue(Msg::RequestToken);
    rt.step().unwrap();
    rt.step().unwrap();
    assert_eq!(
        rt.state()
            .last_token
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .map(String::as_str),
        Some("headless-activation-token-1")
    );
    assert_eq!(
        rt.activated_surfaces(),
        &[(
            "bar".into_surface_key(),
            "headless-activation-token-1".to_owned()
        )]
    );

    // 2. With Capability::XdgActivation disabled: honest UnsupportedCapability error.
    let mut caps_disabled = Capabilities::from_compile_features();
    caps_disabled.set(Capability::XdgActivation, false);
    let mut rt2 = HeadlessRuntime::<PopupAndActApp>::new(caps_disabled, outputs).unwrap();
    rt2.enqueue(Msg::RequestToken);
    rt2.step().unwrap();
    rt2.step().unwrap();
    assert!(
        rt2.state()
            .last_token
            .as_ref()
            .is_some_and(std::result::Result::is_err)
    );
    assert!(rt2.activated_surfaces().is_empty());
}

#[test]
fn typed_keys_avoid_double_hashing_on_passthrough() {
    let ek = ElementKey::from_hashable(&"btn-primary");
    assert_eq!(ek.into_element_key(), ek);
    assert_eq!("btn-primary".into_element_key(), ek);

    let sk = SurfaceKey::from_hashable(&("panel", 1u32));
    assert_eq!(sk.into_surface_key(), sk);
    assert_eq!(("panel", 1u32).into_surface_key(), sk);

    let subk = SubscriptionKey::from_hashable(&"cpu-tick");
    assert_eq!(subk.into_subscription_key(), subk);
    assert_eq!("cpu-tick".into_subscription_key(), subk);
}

#[test]
fn nested_memo_with_capturing_closures_preserves_entries_and_zero_arena_fallbacks() {
    thread_local! {
        static OUTER_BUILDS: Cell<usize> = const { Cell::new(0) };
        static INNER_BUILDS: Cell<usize> = const { Cell::new(0) };
    }

    #[derive(Default)]
    struct NestedState {
        outer_ver: u32,
        inner_ver: u32,
        unrelated: u32,
        clicks: u32,
    }

    #[derive(Clone)]
    enum NestedMsg {
        BumpUnrelated,
        BumpOuter,
        Clicked(u32),
    }

    struct NestedApp;
    impl Application for NestedApp {
        type State = NestedState;
        type Message = NestedMsg;

        fn init(_ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            Ok(NestedState::default())
        }

        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            _ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                NestedMsg::BumpUnrelated => state.unrelated += 1,
                NestedMsg::BumpOuter => state.outer_ver += 1,
                NestedMsg::Clicked(v) => state.clicks += v,
            }
            Ok(())
        }

        fn view(state: &Self::State) -> Surfaces<Self::Message> {
            let inner_ver = state.inner_ver;
            let outer_ver = state.outer_ver;
            let outer = Element::memo("outer-memo", &outer_ver, move |&ov| {
                OUTER_BUILDS.with(|c| c.set(c.get() + 1));
                let captured = ov + 7;
                let inner = Element::memo("inner-memo", &inner_ver, move |&_iv| {
                    INNER_BUILDS.with(|c| c.set(c.get() + 1));
                    Container::new()
                        .key("inner-btn")
                        .size((48.logical_px(), 24.logical_px()))
                        .fill(Color::BLUE)
                        .on_pointer_down(move |_| Some(NestedMsg::Clicked(captured)))
                });
                column().child(inner)
            });

            let mut surfaces = Surfaces::new();
            surfaces.push(
                Surface::floating("nested-host", Output::Primary)
                    .size((120.logical_px(), 64.logical_px()))
                    .child(outer),
            );
            surfaces
        }
    }

    OUTER_BUILDS.with(|c| c.set(0));
    INNER_BUILDS.with(|c| c.set(0));

    let mut rt = HeadlessRuntime::<NestedApp>::new(
        Capabilities::from_compile_features(),
        vec![OutputInfo::default()],
    )
    .unwrap();
    assert_eq!(OUTER_BUILDS.with(Cell::get), 1);
    assert_eq!(INNER_BUILDS.with(Cell::get), 1);

    // 8 consecutive unrelated updates hitting outer memo must preserve inner memo across
    // `prune_stale()` AND produce 0 FrameArenaPool heap fallbacks (no slab pinning!).
    for _ in 0..8 {
        rt.enqueue(NestedMsg::BumpUnrelated);
        rt.step().unwrap();
        assert_eq!(rt.arena_heap_fallbacks(), 0);
    }
    assert_eq!(OUTER_BUILDS.with(Cell::get), 1);
    assert_eq!(INNER_BUILDS.with(Cell::get), 1);

    // Invalidating outer memo while inner_ver stays constant must hit inner memo!
    rt.enqueue(NestedMsg::BumpOuter);
    rt.step().unwrap();
    assert_eq!(OUTER_BUILDS.with(Cell::get), 2);
    assert_eq!(INNER_BUILDS.with(Cell::get), 1);
}

#[test]
fn memory_config_presets_trim_memory_and_headless_async_image_delivery() {
    assert_eq!(
        MemoryConfig::low_memory().default_buffer_retention,
        BufferRetention::ReleaseAfterCommit
    );
    assert_eq!(
        MemoryConfig::low_memory().default_asset_retention,
        AssetRetention::ReclaimAfterPresent
    );
    assert_eq!(
        MemoryConfig::balanced().gpu_memory_policy,
        GpuMemoryPolicy::MemoryUsage
    );
    assert_eq!(
        MemoryConfig::low_memory().gpu_memory_policy,
        GpuMemoryPolicy::Minimal
    );
    assert_eq!(
        MemoryConfig::high_throughput().gpu_memory_policy,
        GpuMemoryPolicy::Performance
    );
    assert!(
        MemoryConfig::high_throughput().text_max_cached_buffers
            > MemoryConfig::balanced().text_max_cached_buffers
    );
    assert!(
        MemoryConfig::low_memory().text_max_mapped_font_files
            < MemoryConfig::balanced().text_max_mapped_font_files
            && MemoryConfig::balanced().text_max_mapped_font_files
                < MemoryConfig::high_throughput().text_max_mapped_font_files
    );

    #[derive(Default)]
    struct MemState {
        async_done: bool,
        async_err: bool,
        trimmed: bool,
    }

    #[derive(Clone)]
    enum MemMsg {
        RequestMissingAsync,
        AsyncLoaded(bool),
        Trim,
    }

    struct MemApp;
    impl Application for MemApp {
        type State = MemState;
        type Message = MemMsg;

        fn init(ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            assert_eq!(
                ctx.memory_config().default_asset_retention,
                AssetRetention::ReclaimAfterPresent
            );
            Ok(MemState::default())
        }

        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                MemMsg::RequestMissingAsync => {
                    ctx.load_image_async("/nonexistent/waywi-v021-test.png", |res| {
                        MemMsg::AsyncLoaded(res.is_err())
                    });
                }
                MemMsg::AsyncLoaded(is_err) => {
                    state.async_done = true;
                    state.async_err = is_err;
                }
                MemMsg::Trim => {
                    ctx.trim_memory();
                    state.trimmed = true;
                }
            }
            Ok(())
        }

        fn view(_state: &Self::State) -> Surfaces<Self::Message> {
            Surfaces::none()
        }
    }

    let mut rt = HeadlessRuntime::<MemApp>::with_memory(
        Capabilities::from_compile_features(),
        vec![OutputInfo::default()],
        RendererPreference::Auto,
        MemoryConfig::low_memory(),
    )
    .unwrap();

    rt.enqueue(MemMsg::RequestMissingAsync);
    rt.step().unwrap();
    // Poll briefly until background worker returns the error result to HeadlessRuntime.
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while std::time::Instant::now() < deadline && !rt.state().async_done {
        std::thread::yield_now();
        rt.step().unwrap();
    }
    assert!(rt.state().async_done);
    assert!(rt.state().async_err);

    rt.enqueue(MemMsg::Trim);
    rt.step().unwrap();
    assert!(rt.state().trimmed);
    rt.trim_memory();
}

#[test]
fn surface_memo_and_nested_element_memo_invalidate_on_configure_resize() {
    thread_local! {
        static SHELL_BUILDS: Cell<usize> = const { Cell::new(0) };
        static CHILD_BUILDS: Cell<usize> = const { Cell::new(0) };
    }

    struct ResizeMemoApp;

    impl Application for ResizeMemoApp {
        type State = ();
        type Message = ();

        fn init(_ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            Ok(())
        }

        fn update(
            _state: &mut Self::State,
            _msg: Self::Message,
            _ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            Ok(())
        }

        fn view(_state: &Self::State) -> Surfaces<Self::Message> {
            let mut s = Surfaces::new();
            s.push(Surface::memo("memo-win", &1u32, |_| {
                SHELL_BUILDS.with(|c| c.set(c.get() + 1));
                Surface::window("memo-win")
                    .size((200.logical_px(), 100.logical_px()))
                    .child(Element::memo("inner-rect", &1u32, |_| {
                        CHILD_BUILDS.with(|c| c.set(c.get() + 1));
                        Container::new().size(Size::fill()).fill(Color::BLUE)
                    }))
            }));
            s
        }
    }

    SHELL_BUILDS.with(|c| c.set(0));
    CHILD_BUILDS.with(|c| c.set(0));

    let mut rt = HeadlessRuntime::<ResizeMemoApp>::new(
        Capabilities::from_compile_features(),
        vec![OutputInfo::default()],
    )
    .unwrap();
    assert_eq!(SHELL_BUILDS.with(|c| c.get()), 1);
    assert_eq!(CHILD_BUILDS.with(|c| c.get()), 1);
    assert_eq!(
        rt.surface_logical_size("memo-win"),
        Some(LogicalSize::new(200.logical_px(), 100.logical_px()))
    );

    // Steady-state frame hits both memos cleanly.
    rt.step().unwrap();
    assert_eq!(SHELL_BUILDS.with(|c| c.get()), 1);
    assert_eq!(CHILD_BUILDS.with(|c| c.get()), 1);

    // Compositor resize invalidates the surface memo + nested Element::memo so layout updates.
    assert!(rt.simulate_surface_configure(
        "memo-win",
        LogicalSize::new(640.logical_px(), 480.logical_px()),
    ));
    rt.step().unwrap();
    assert_eq!(SHELL_BUILDS.with(|c| c.get()), 2);
    assert_eq!(CHILD_BUILDS.with(|c| c.get()), 2);
    assert_eq!(
        rt.surface_logical_size("memo-win"),
        Some(LogicalSize::new(640.logical_px(), 480.logical_px()))
    );
}

#[test]
fn touch_capture_multitouch_and_primary_pointer_drag_fallback() {
    type TouchLogEntry = (i32, TouchPhase, f32, Option<(f32, f32)>, Option<f32>);

    #[derive(Default)]
    struct TouchState {
        touch_log: Vec<TouchLogEntry>,
        clicks: usize,
        ptr_downs: usize,
        ptr_moves: Vec<f32>,
        ptr_ups: usize,
    }

    #[derive(Clone)]
    enum TouchMsg {
        CanvasTouch(TouchEvent),
        ButtonClick,
        ButtonDown,
        SurfaceMove(f32),
        SurfaceUp,
    }

    struct TouchApp;
    impl Application for TouchApp {
        type State = TouchState;
        type Message = TouchMsg;

        fn init(_ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            Ok(TouchState::default())
        }

        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            _ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                TouchMsg::CanvasTouch(ev) => state.touch_log.push((
                    ev.id,
                    ev.phase,
                    ev.local_position.x.0,
                    ev.shape,
                    ev.orientation,
                )),
                TouchMsg::ButtonClick => state.clicks += 1,
                TouchMsg::ButtonDown => state.ptr_downs += 1,
                TouchMsg::SurfaceMove(x) => state.ptr_moves.push(x),
                TouchMsg::SurfaceUp => state.ptr_ups += 1,
            }
            Ok(())
        }

        fn view(_state: &Self::State) -> Surfaces<Self::Message> {
            let mut s = Surfaces::new();
            s.push(
                Surface::window("touch-win")
                    .size((240.logical_px(), 100.logical_px()))
                    .on_pointer_move(|e| Some(TouchMsg::SurfaceMove(e.position.x.0)))
                    .on_pointer_up(|_| Some(TouchMsg::SurfaceUp))
                    .child(
                        row()
                            .gap(10.logical_px())
                            .child(
                                Container::new()
                                    .key("canvas")
                                    .size((100.logical_px(), 100.logical_px()))
                                    .fill(Color::BLUE)
                                    .on_touch(|ev| Some(TouchMsg::CanvasTouch(ev))),
                            )
                            .child(
                                Container::new()
                                    .key("slider-btn")
                                    .size((100.logical_px(), 100.logical_px()))
                                    .fill(Color::GREEN)
                                    .on_click(TouchMsg::ButtonClick)
                                    .on_pointer_down(|_| Some(TouchMsg::ButtonDown)),
                            ),
                    ),
            );
            s
        }
    }

    let mut rt = HeadlessRuntime::<TouchApp>::new(
        Capabilities::from_compile_features(),
        vec![OutputInfo::default()],
    )
    .unwrap();

    // Multi-touch contacts on canvas: id=1 stays captured even when dragging over the button.
    let make_touch = |id, phase, x, shape, orientation| TouchEvent {
        id,
        phase,
        position: Point::new(LogicalPx(x), LogicalPx(40.0)),
        local_position: Point::ZERO,
        shape,
        orientation,
        modifiers: Modifiers::empty(),
    };
    assert!(rt.touch_surface(
        "touch-win",
        make_touch(1, TouchPhase::Down, 20.0, Some((10.0, 6.0)), Some(30.0)),
    ));
    assert!(rt.touch_surface(
        "touch-win",
        make_touch(2, TouchPhase::Down, 50.0, Some((8.0, 8.0)), Some(0.0)),
    ));
    assert!(rt.touch_surface(
        "touch-win",
        make_touch(1, TouchPhase::Move, 160.0, Some((10.0, 6.0)), Some(30.0)),
    ));
    assert!(rt.touch_surface(
        "touch-win",
        make_touch(1, TouchPhase::Up, 160.0, Some((10.0, 6.0)), Some(30.0)),
    ));
    assert!(rt.touch_surface(
        "touch-win",
        make_touch(2, TouchPhase::Cancel, 50.0, Some((8.0, 8.0)), Some(0.0)),
    ));
    rt.step().unwrap();

    assert_eq!(rt.state().touch_log.len(), 5);
    assert_eq!(
        rt.state().touch_log[0],
        (1, TouchPhase::Down, 20.0, Some((10.0, 6.0)), Some(30.0))
    );
    assert_eq!(
        rt.state().touch_log[2],
        (1, TouchPhase::Move, 160.0, Some((10.0, 6.0)), Some(30.0))
    );
    assert_eq!(rt.state().touch_log[4].1, TouchPhase::Cancel);
    // Claimed contacts must never double-fire pointer fallback.
    assert_eq!(rt.state().clicks, 0);
    assert_eq!(rt.state().ptr_downs, 0);
    assert!(rt.state().ptr_moves.is_empty());
    assert_eq!(rt.state().ptr_ups, 0);

    // Unclaimed primary touch on slider/button falls back cleanly to click + drag + release.
    assert!(rt.touch_surface(
        "touch-win",
        make_touch(3, TouchPhase::Down, 140.0, None, None)
    ));
    assert!(rt.touch_surface(
        "touch-win",
        make_touch(3, TouchPhase::Move, 180.0, None, None)
    ));
    assert!(rt.touch_surface(
        "touch-win",
        make_touch(3, TouchPhase::Up, 180.0, None, None)
    ));
    rt.step().unwrap();

    assert_eq!(rt.state().clicks, 1);
    assert_eq!(rt.state().ptr_downs, 1);
    assert_eq!(rt.state().ptr_moves, vec![180.0]);
    assert_eq!(rt.state().ptr_ups, 1);
}

#[test]
fn scroll_metadata_and_gesture_dispatch() {
    #[derive(Default)]
    struct PadState {
        scrolls: Vec<(ScrollSource, f32, bool, bool, bool)>,
        node_gestures: Vec<(GesturePhase, GestureKind, u32, f32)>,
        surf_gestures: Vec<(GesturePhase, f32)>,
    }

    #[derive(Clone)]
    enum PadMsg {
        Scroll(ScrollEvent),
        NodeGesture(GestureEvent),
        SurfaceGesture(GestureEvent),
    }

    struct PadApp;
    impl Application for PadApp {
        type State = PadState;
        type Message = PadMsg;

        fn init(_ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            Ok(PadState::default())
        }

        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            _ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                PadMsg::Scroll(e) => state.scrolls.push((
                    e.source,
                    e.delta_y.0,
                    e.stop_x,
                    e.stop_y,
                    e.modifiers.contains(Modifiers::CTRL),
                )),
                PadMsg::NodeGesture(g) => {
                    state
                        .node_gestures
                        .push((g.phase, g.kind, g.fingers, g.local_position.x.0))
                }
                PadMsg::SurfaceGesture(g) => state.surf_gestures.push((g.phase, g.position.x.0)),
            }
            Ok(())
        }

        fn view(_state: &Self::State) -> Surfaces<Self::Message> {
            let mut s = Surfaces::new();
            s.push(
                Surface::window("pad-win")
                    .size((200.logical_px(), 120.logical_px()))
                    .on_gesture(|g| Some(PadMsg::SurfaceGesture(g)))
                    .child(
                        Container::new()
                            .key("viewport")
                            .position(Position::absolute(20.logical_px(), 10.logical_px()))
                            .size((150.logical_px(), 100.logical_px()))
                            .fill(Color::GRAY)
                            .on_scroll(|ev| Some(PadMsg::Scroll(ev)))
                            .on_gesture(|ev| Some(PadMsg::NodeGesture(ev))),
                    ),
            );
            s
        }
    }

    let mut rt = HeadlessRuntime::<PadApp>::new(
        Capabilities::from_compile_features(),
        vec![OutputInfo::default()],
    )
    .unwrap();

    assert!(rt.scroll_surface_event(
        "pad-win",
        ScrollEvent {
            position: Point::new(LogicalPx(50.0), LogicalPx(40.0)),
            local_position: Point::ZERO,
            delta_x: LogicalPx(0.0),
            delta_y: LogicalPx(3.5),
            discrete_x: 0,
            discrete_y: 0,
            source: ScrollSource::Finger,
            stop_x: false,
            stop_y: false,
            modifiers: Modifiers::CTRL,
        },
    ));
    assert!(rt.scroll_surface_event(
        "pad-win",
        ScrollEvent {
            position: Point::new(LogicalPx(50.0), LogicalPx(40.0)),
            local_position: Point::ZERO,
            delta_x: LogicalPx(0.0),
            delta_y: LogicalPx(0.0),
            discrete_x: 0,
            discrete_y: 0,
            source: ScrollSource::Finger,
            stop_x: false,
            stop_y: true,
            modifiers: Modifiers::empty(),
        },
    ));
    assert!(rt.gesture_surface(
        "pad-win",
        GestureEvent {
            kind: GestureKind::Pinch {
                dx: LogicalPx(1.0),
                dy: LogicalPx(-2.0),
                scale: 1.25,
                rotation: 12.0,
            },
            phase: GesturePhase::Update,
            fingers: 2,
            position: Point::new(LogicalPx(70.0), LogicalPx(50.0)),
            local_position: Point::ZERO,
            modifiers: Modifiers::empty(),
        },
    ));
    rt.step().unwrap();

    assert_eq!(
        rt.state().scrolls,
        vec![
            (ScrollSource::Finger, 3.5, false, false, true),
            (ScrollSource::Finger, 0.0, false, true, false),
        ]
    );
    assert_eq!(rt.state().node_gestures.len(), 1);
    assert_eq!(rt.state().node_gestures[0].0, GesturePhase::Update);
    assert_eq!(rt.state().node_gestures[0].2, 2);
    assert_eq!(rt.state().node_gestures[0].3, 50.0); // 70 - 20 offset
    assert_eq!(rt.state().surf_gestures, vec![(GesturePhase::Update, 70.0)]);
}

#[test]
fn tablet_stroke_capture_mixed_toolbar_fallback_and_pad() {
    #[derive(Default)]
    struct TabState {
        canvas_strokes: Vec<(TabletToolEventKind, f32, f32)>,
        pad_events: Vec<TabletPadEventKind>,
        toolbar_clicks: usize,
        toolbar_hovered: usize,
        toolbar_left: usize,
        toolbar_down_buttons: Vec<MouseButton>,
        surf_moves: Vec<f32>,
        surf_ups: usize,
    }

    #[derive(Clone)]
    enum TabMsg {
        Canvas(TabletEvent),
        PadSurf(TabletEvent),
        ToolbarClick,
        ToolbarHover,
        ToolbarLeave,
        ToolbarDown(MouseButton),
        SurfaceMove(f32),
        SurfaceUp,
    }

    struct TabApp;
    impl Application for TabApp {
        type State = TabState;
        type Message = TabMsg;

        fn init(_ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            Ok(TabState::default())
        }

        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            _ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                TabMsg::Canvas(TabletEvent::Tool(ev)) => {
                    state
                        .canvas_strokes
                        .push((ev.kind, ev.local_position.x.0, ev.axes.pressure));
                }
                TabMsg::Canvas(TabletEvent::Pad(_)) => {}
                TabMsg::PadSurf(TabletEvent::Pad(p)) => state.pad_events.push(p.kind),
                TabMsg::PadSurf(TabletEvent::Tool(_)) => {}
                TabMsg::ToolbarClick => state.toolbar_clicks += 1,
                TabMsg::ToolbarHover => state.toolbar_hovered += 1,
                TabMsg::ToolbarLeave => state.toolbar_left += 1,
                TabMsg::ToolbarDown(btn) => state.toolbar_down_buttons.push(btn),
                TabMsg::SurfaceMove(x) => state.surf_moves.push(x),
                TabMsg::SurfaceUp => state.surf_ups += 1,
            }
            Ok(())
        }

        fn view(_state: &Self::State) -> Surfaces<Self::Message> {
            let mut s = Surfaces::new();
            s.push(
                Surface::window("studio")
                    .size((240.logical_px(), 100.logical_px()))
                    .on_pointer_move(|e| Some(TabMsg::SurfaceMove(e.position.x.0)))
                    .on_pointer_up(|_| Some(TabMsg::SurfaceUp))
                    .child(
                        row()
                            .gap(10.logical_px())
                            .child(
                                Container::new()
                                    .key("draw-canvas")
                                    .size((100.logical_px(), 100.logical_px()))
                                    .fill(Color::WHITE)
                                    .on_tablet(|ev| Some(TabMsg::Canvas(ev))),
                            )
                            .child(
                                Container::new()
                                    .key("toolbar-btn")
                                    .size((100.logical_px(), 100.logical_px()))
                                    .fill(Color::BLUE)
                                    .on_click(TabMsg::ToolbarClick)
                                    .on_hover(TabMsg::ToolbarHover)
                                    .on_leave(TabMsg::ToolbarLeave)
                                    .on_pointer_down(|e| {
                                        Some(TabMsg::ToolbarDown(
                                            e.button.unwrap_or(MouseButton::Left),
                                        ))
                                    }),
                            ),
                    ),
            );
            s.push(
                Surface::window("pad-only")
                    .size((100.logical_px(), 40.logical_px()))
                    .on_tablet(|ev| Some(TabMsg::PadSurf(ev))),
            );
            s
        }
    }

    let mut rt = HeadlessRuntime::<TabApp>::new(
        Capabilities::from_compile_features(),
        vec![OutputInfo::default()],
    )
    .unwrap();

    let tool_ev = |kind, x, pressure, tip_down| {
        TabletEvent::Tool(TabletToolEvent {
            tool_id: TabletToolId(1),
            tablet_id: Some(TabletId(1)),
            tool_type: TabletToolType::Pen,
            hardware_serial: 0x1234,
            hardware_id_wacom: 0x5678,
            kind,
            position: Point::new(LogicalPx(x), LogicalPx(50.0)),
            local_position: Point::ZERO,
            axes: TabletToolAxes {
                pressure,
                ..Default::default()
            },
            tip_down,
            modifiers: Modifiers::empty(),
        })
    };

    // Stroke starting on canvas stays captured even when moving over toolbar.
    assert!(rt.tablet_surface(
        "studio",
        tool_ev(TabletToolEventKind::Down, 25.0, 0.5, true)
    ));
    assert!(rt.tablet_surface(
        "studio",
        tool_ev(TabletToolEventKind::Motion, 150.0, 0.9, true)
    ));
    assert!(rt.tablet_surface(
        "studio",
        tool_ev(TabletToolEventKind::Up, 150.0, 0.0, false)
    ));
    rt.step().unwrap();

    assert_eq!(
        rt.state().canvas_strokes,
        vec![
            (TabletToolEventKind::Down, 25.0, 0.5),
            (TabletToolEventKind::Motion, 150.0, 0.9),
            (TabletToolEventKind::Up, 150.0, 0.0),
        ]
    );
    assert_eq!(rt.state().toolbar_clicks, 0);
    assert!(rt.state().surf_moves.is_empty());

    // Stylus interacting with toolbar falls back cleanly to hover, click, drag (even across
    // canvas), right-click barrel button, release, and proximity-out leave.
    assert!(rt.tablet_surface(
        "studio",
        tool_ev(TabletToolEventKind::ProximityIn, 150.0, 0.0, false)
    ));
    assert!(rt.tablet_surface(
        "studio",
        tool_ev(TabletToolEventKind::Down, 150.0, 0.6, true)
    ));
    assert!(rt.tablet_surface(
        "studio",
        tool_ev(TabletToolEventKind::Motion, 40.0, 0.6, true)
    ));
    assert!(rt.tablet_surface("studio", tool_ev(TabletToolEventKind::Up, 40.0, 0.0, false)));
    assert!(rt.tablet_surface(
        "studio",
        tool_ev(TabletToolEventKind::Motion, 150.0, 0.0, false)
    ));
    assert!(rt.tablet_surface(
        "studio",
        tool_ev(
            TabletToolEventKind::Button {
                button: 0x14b,
                pressed: true,
            },
            150.0,
            0.0,
            false,
        )
    ));
    assert!(rt.tablet_surface(
        "studio",
        tool_ev(TabletToolEventKind::ProximityOut, 150.0, 0.0, false)
    ));
    rt.step().unwrap();

    assert_eq!(rt.state().toolbar_hovered, 2);
    assert_eq!(rt.state().toolbar_clicks, 2); // tip down + barrel button down
    assert_eq!(
        rt.state().toolbar_down_buttons,
        vec![MouseButton::Left, MouseButton::Right]
    );
    assert_eq!(rt.state().surf_moves, vec![40.0, 150.0]);
    assert_eq!(rt.state().surf_ups, 1);
    assert_eq!(rt.state().toolbar_left, 2);

    // Express-key pad events route directly to Surface::on_tablet.
    assert!(rt.tablet_surface(
        "pad-only",
        TabletEvent::Pad(TabletPadEvent {
            pad_id: TabletPadId(1),
            tablet_id: Some(TabletId(1)),
            kind: TabletPadEventKind::Dial {
                dial: 0,
                delta: 1.0,
                value120: 120,
            },
            modifiers: Modifiers::empty(),
        })
    ));
    rt.step().unwrap();
    assert_eq!(
        rt.state().pad_events,
        vec![TabletPadEventKind::Dial {
            dial: 0,
            delta: 1.0,
            value120: 120,
        }]
    );
}

#[cfg(feature = "animation")]
#[test]
fn retained_transitions_advance_without_rebuilding_view_and_auto_stop() {
    thread_local! {
        static VIEW_CALLS: Cell<usize> = const { Cell::new(0) };
    }
    VIEW_CALLS.with(|c| c.set(0));

    struct AnimState {
        expanded: bool,
    }
    #[derive(Clone)]
    enum AnimMsg {
        Toggle,
    }
    struct AnimApp;
    impl Application for AnimApp {
        type State = AnimState;
        type Message = AnimMsg;
        fn init(_ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            Ok(AnimState { expanded: false })
        }
        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            _ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                AnimMsg::Toggle => state.expanded = !state.expanded,
            }
            Ok(())
        }
        fn view(state: &Self::State) -> Surfaces<Self::Message> {
            VIEW_CALLS.with(|c| c.set(c.get() + 1));
            let target_opacity = if state.expanded { 1.0 } else { 0.2 };
            let target_tf = if state.expanded {
                Transform::identity().translate(20.logical_px(), 0.logical_px())
            } else {
                Transform::identity()
            };
            let mut s = Surfaces::new();
            s.push(
                Surface::floating("anim-surf", Output::Primary)
                    .size((100.logical_px(), 40.logical_px()))
                    .background(Color::BLACK)
                    .child(
                        Container::new()
                            .key("box")
                            .size((20.logical_px(), 20.logical_px()))
                            .fill(Color::RED)
                            .opacity(target_opacity)
                            .transform(target_tf)
                            .transition_opacity(TransitionSpec::tween(
                                Duration::from_millis(200),
                                Easing::Linear,
                            ))
                            .transition_transform(TransitionSpec::tween(
                                Duration::from_millis(200),
                                Easing::Linear,
                            )),
                    ),
            );
            s
        }
    }

    let t0 = Instant::now();
    let mut rt = HeadlessRuntime::<AnimApp>::new(
        Capabilities::from_compile_features(),
        vec![OutputInfo::default()],
    )
    .unwrap();
    rt.step_at(t0).unwrap();
    let views_before = VIEW_CALLS.with(|c| c.get());

    // Trigger target change via update + view once.
    rt.enqueue(AnimMsg::Toggle);
    rt.step_at(t0).unwrap();
    let views_after_toggle = VIEW_CALLS.with(|c| c.get());
    assert_eq!(views_after_toggle, views_before + 1);

    // Tick halfway through the transition WITHOUT calling `view()`.
    let still_active = rt
        .tick_animations_at(t0 + Duration::from_millis(100))
        .unwrap();
    assert!(still_active);
    assert_eq!(
        VIEW_CALLS.with(|c| c.get()),
        views_after_toggle,
        "retained transitions must advance without rebuilding view()"
    );
    // At t=100ms, rect has translated ~10px to the right (covering x=10..30) and opacity ~0.6.
    let buf_mid = rt.rendered_buffer("anim-surf").unwrap().to_vec();
    // Pixel at (25, 10) is inside the translated rect (10..30), non-black red channel > 100.
    let p_mid = (10 * 100 + 25) * 4;
    assert!(
        buf_mid[p_mid + 2] > 100,
        "expected animated red pixel at x=25"
    );

    // Tick past completion: settles cleanly and subsequent tick reports false (idle).
    let _ = rt
        .tick_animations_at(t0 + Duration::from_millis(250))
        .unwrap();
    let idle_tick = rt
        .tick_animations_at(t0 + Duration::from_millis(300))
        .unwrap();
    assert!(!idle_tick, "settled transitions must stop completely");
    assert_eq!(VIEW_CALLS.with(|c| c.get()), views_after_toggle);
}

#[test]
fn animation_frames_subscription_and_new_surface_props_headless() {
    struct State {
        animating: bool,
        zoom: Animated<f32>,
        ticks: usize,
        rel_deltas: Vec<(f64, f64)>,
        dnd_drops: Vec<String>,
        #[cfg(feature = "screencopy")]
        screencopy_res: Option<std::result::Result<[u8; 4], String>>,
    }
    #[derive(Clone)]
    enum Msg {
        Frame(Instant),
        Rel(RelativePointerEvent),
        Dnd(DndEvent),
        #[cfg(feature = "screencopy")]
        Capture,
        #[cfg(feature = "screencopy")]
        Captured(std::result::Result<[u8; 4], String>),
    }
    struct ExtApp;
    impl Application for ExtApp {
        type State = State;
        type Message = Msg;
        fn init(_ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            let mut zoom = Animated::new(1.0_f32);
            zoom.transition_to(
                2.0,
                Duration::from_millis(100),
                Easing::Linear,
                Instant::now(),
            );
            Ok(State {
                animating: true,
                zoom,
                ticks: 0,
                rel_deltas: Vec::new(),
                dnd_drops: Vec::new(),
                #[cfg(feature = "screencopy")]
                screencopy_res: None,
            })
        }
        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            let _ = ctx;
            match msg {
                Msg::Frame(now) => {
                    state.ticks += 1;
                    let _ = state.zoom.sample(now);
                    if !state.zoom.is_animating(now) {
                        state.animating = false;
                    }
                }
                Msg::Rel(ev) => state.rel_deltas.push((ev.dx_unaccel, ev.dy_unaccel)),
                Msg::Dnd(DndEvent::Drop { data, .. }) => {
                    state
                        .dnd_drops
                        .push(String::from_utf8_lossy(&data).into_owned());
                }
                Msg::Dnd(_) => {}
                #[cfg(feature = "screencopy")]
                Msg::Capture => {
                    ctx.capture_screen(
                        ScreencopyTarget::Output(Output::Primary),
                        ScreencopyOptions::new(),
                        |res| {
                            Msg::Captured(
                                res.map(|f| f.pixel_rgba(1, 0).unwrap_or([0; 4]))
                                    .map_err(|e| e.to_string()),
                            )
                        },
                    );
                }
                #[cfg(feature = "screencopy")]
                Msg::Captured(r) => state.screencopy_res = Some(r),
            }
            Ok(())
        }
        fn view(_state: &Self::State) -> Surfaces<Self::Message> {
            let mut s = Surfaces::new();
            s.push(
                Surface::window("studio")
                    .size((200.logical_px(), 100.logical_px()))
                    .cursor(CursorShape::Crosshair)
                    .decoration(WindowDecoration::Client)
                    .inhibit_idle(true)
                    .pointer_constraint(PointerConstraintMode::Locked)
                    .on_relative_pointer(|ev| Some(Msg::Rel(ev)))
                    .on_dnd(|ev| Some(Msg::Dnd(ev)))
                    .child(
                        Container::new()
                            .position(Position::Absolute {
                                x: 10.logical_px(),
                                y: 10.logical_px(),
                            })
                            .size((40.logical_px(), 40.logical_px()))
                            .cursor(CursorShape::Pointer),
                    ),
            );
            s
        }
        fn subscriptions(state: &Self::State) -> Subscriptions<Self::Message> {
            let mut subs = Subscriptions::new();
            if state.animating {
                subs.push(Animation::frames("zoom", Msg::Frame));
            }
            subs
        }
    }

    let mut caps = Capabilities::from_compile_features();
    caps.set(Capability::Screencopy, true);
    caps.set(Capability::ForeignToplevelControl, true);
    caps.set(Capability::ExtWorkspace, true);
    caps.set(Capability::VirtualKeyboard, true);
    caps.set(Capability::DragAndDrop, true);
    let mut rt = HeadlessRuntime::<ExtApp>::new(caps, vec![OutputInfo::default()]).unwrap();
    assert_eq!(
        rt.surface_cursor_at("studio", 20.0, 20.0),
        Some(CursorShape::Pointer)
    );
    assert_eq!(
        rt.surface_cursor_at("studio", 150.0, 50.0),
        Some(CursorShape::Crosshair)
    );
    assert_eq!(
        rt.surface_decoration("studio"),
        Some(WindowDecoration::Client)
    );
    assert_eq!(rt.surface_inhibits_idle("studio"), Some(true));
    assert_eq!(
        rt.surface_pointer_constraint("studio"),
        Some(PointerConstraintMode::Locked)
    );

    assert!(rt.simulate_relative_pointer(
        "studio",
        RelativePointerEvent {
            time_us: 1000,
            dx: 1.5,
            dy: -2.0,
            dx_unaccel: 3.0,
            dy_unaccel: -4.0,
        }
    ));
    assert!(rt.simulate_dnd(
        "studio",
        DndEvent::Drop {
            position: Point::new(10.logical_px(), 10.logical_px()),
            mime_type: "text/plain".into(),
            data: b"dropped-ok".to_vec(),
            action: DndAction::COPY,
        }
    ));

    // Honest headless screencopy: without a synthetic frame injected, must fail honestly.
    let t_done = Instant::now() + Duration::from_millis(200);
    #[cfg(feature = "screencopy")]
    rt.enqueue(Msg::Capture);
    rt.step_at(t_done).unwrap();
    rt.step_at(t_done + Duration::from_millis(10)).unwrap();
    #[cfg(feature = "screencopy")]
    {
        assert!(
            rt.state()
                .screencopy_res
                .as_ref()
                .is_some_and(|r| r.is_err()),
            "headless screencopy without injected synthetic frame must fail honestly"
        );

        // Inject synthetic screencopy frame and verify exact pixel delivery.
        rt.set_synthetic_screencopy(Some(ScreencopyFrame::from_rgba(
            2,
            1,
            CaptureAlpha::Opaque,
            vec![0, 0, 0, 255, 42, 128, 200, 255],
        )));
        rt.enqueue(Msg::Capture);
        rt.step_at(t_done + Duration::from_millis(20)).unwrap();
        rt.step_at(t_done + Duration::from_millis(30)).unwrap();
        assert_eq!(rt.state().screencopy_res, Some(Ok([42, 128, 200, 255])));
    }

    assert_eq!(rt.state().rel_deltas, vec![(3.0, -4.0)]);
    assert_eq!(rt.state().dnd_drops, vec!["dropped-ok".to_string()]);
    assert!(!rt.state().animating);
    let ticks_settled = rt.state().ticks;
    rt.step_at(t_done + Duration::from_millis(100)).unwrap();
    assert_eq!(
        rt.state().ticks,
        ticks_settled,
        "unsubscribed Animation::frames must stop delivering"
    );
}

#[test]
fn container_transform_transition_from_zero_scale_and_backout_opacity_clamp() {
    struct State {
        expanded: bool,
    }
    #[derive(Clone)]
    enum Msg {
        Expand,
    }
    struct ScaleApp;
    impl Application for ScaleApp {
        type State = State;
        type Message = Msg;
        fn init(_ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            Ok(State { expanded: false })
        }
        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            _ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                Msg::Expand => state.expanded = true,
            }
            Ok(())
        }
        fn view(state: &Self::State) -> Surfaces<Self::Message> {
            let mut s = Surfaces::new();
            let scale = if state.expanded { 1.0 } else { 0.0 };
            let opacity = if state.expanded { 1.0 } else { 0.0 };
            s.push(
                Surface::floating("scale-zero", Output::Primary)
                    .size((100.logical_px(), 100.logical_px()))
                    .background(Color::BLACK)
                    .child(
                        stack()
                            .key("container")
                            .size((40.logical_px(), 40.logical_px()))
                            .transform(Transform::identity().scale(scale))
                            .transition_transform(TransitionSpec::tween(
                                Duration::from_millis(200),
                                Easing::Linear,
                            ))
                            .child(
                                Container::new()
                                    .key("inner")
                                    .size((40.logical_px(), 40.logical_px()))
                                    .fill(Color::rgb(255, 0, 0))
                                    .opacity(opacity)
                                    .transition_opacity(TransitionSpec::tween(
                                        Duration::from_millis(200),
                                        Easing::BackOut,
                                    )),
                            ),
                    ),
            );
            s
        }
    }

    let t0 = Instant::now();
    let mut rt = HeadlessRuntime::<ScaleApp>::new(
        Capabilities::from_compile_features(),
        vec![OutputInfo::default()],
    )
    .unwrap();
    rt.step_at(t0).unwrap();

    // Initially at scale 0.0 -> center pixel (20, 20) is pure black.
    let buf0 = rt.rendered_buffer("scale-zero").unwrap();
    assert_eq!(buf0[(20 * 100 + 20) * 4 + 2], 0);

    // Transition from singular scale(0.0) -> scale(1.0) + BackOut opacity (overshoots > 1.0).
    rt.enqueue(Msg::Expand);
    rt.step_at(t0).unwrap();
    let active = rt
        .tick_animations_at(t0 + Duration::from_millis(140))
        .unwrap();
    assert!(active);
    let buf_mid = rt.rendered_buffer("scale-zero").unwrap();
    // Child rect inside the formerly-scale-0 container MUST now be visible at (20, 20)!
    assert!(
        buf_mid[(20 * 100 + 20) * 4 + 2] > 200,
        "child inside scale(0.0)->scale(1.0) container must animate cleanly without inverse() singularity"
    );

    // Settles cleanly past 200ms.
    let _ = rt
        .tick_animations_at(t0 + Duration::from_millis(250))
        .unwrap();
    assert!(
        !rt.tick_animations_at(t0 + Duration::from_millis(300))
            .unwrap()
    );
}

#[test]
fn headless_records_protocol_actions_and_defaults_window_decoration_to_server() {
    use waywi::app::headless::HeadlessDragStart;
    #[cfg(feature = "ext-workspace")]
    use waywi::app::headless::HeadlessExtWorkspaceAction;
    #[cfg(feature = "foreign-toplevel")]
    use waywi::app::headless::HeadlessToplevelAction;
    #[cfg(feature = "virtual-keyboard")]
    use waywi::app::headless::HeadlessVirtualKeyboardAction;

    struct State;
    #[derive(Clone)]
    enum Msg {
        FireActions,
    }
    struct ActionApp;
    impl Application for ActionApp {
        type State = State;
        type Message = Msg;
        fn init(_ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            Ok(State)
        }
        fn update(
            _state: &mut Self::State,
            msg: Self::Message,
            ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                Msg::FireActions => {
                    #[cfg(feature = "foreign-toplevel")]
                    ctx.activate_toplevel(ForeignToplevelId(7))?;
                    #[cfg(feature = "ext-workspace")]
                    {
                        ctx.activate_ext_workspace(ExtWorkspaceId(3))?;
                        ctx.create_ext_workspace(ExtWorkspaceGroupId(1), "code")?;
                    }
                    #[cfg(feature = "virtual-keyboard")]
                    ctx.virtual_key(30, VirtualKeyState::Pressed)?;
                    ctx.start_drag(
                        "default-win",
                        vec![("text/plain".into(), b"hello".to_vec())],
                        DndAction::COPY,
                    )?;
                }
            }
            Ok(())
        }
        fn view(_state: &Self::State) -> Surfaces<Self::Message> {
            let mut s = Surfaces::new();
            // Default window without explicit `.decoration(...)` must default to `Server`.
            s.push(Surface::window("default-win"));
            s
        }
    }

    let mut caps = Capabilities::from_compile_features();
    caps.set(Capability::ForeignToplevelControl, true);
    caps.set(Capability::ExtWorkspace, true);
    caps.set(Capability::VirtualKeyboard, true);
    caps.set(Capability::DragAndDrop, true);
    let mut rt = HeadlessRuntime::<ActionApp>::new(caps, vec![OutputInfo::default()]).unwrap();
    assert_eq!(
        rt.surface_decoration("default-win"),
        Some(WindowDecoration::Server),
        "Surface::window default decoration must stay WindowDecoration::Server (RequestServer)"
    );

    rt.enqueue(Msg::FireActions);
    rt.step().unwrap();

    #[cfg(feature = "foreign-toplevel")]
    assert_eq!(
        rt.recorded_toplevel_actions(),
        &[HeadlessToplevelAction::Activate(ForeignToplevelId(7))]
    );
    #[cfg(feature = "ext-workspace")]
    assert_eq!(
        rt.recorded_ext_workspace_actions(),
        &[
            HeadlessExtWorkspaceAction::Activate(ExtWorkspaceId(3)),
            HeadlessExtWorkspaceAction::Create {
                group: ExtWorkspaceGroupId(1),
                name: "code".to_owned(),
            },
        ]
    );
    #[cfg(feature = "virtual-keyboard")]
    assert_eq!(
        rt.recorded_virtual_keyboard_actions(),
        &[HeadlessVirtualKeyboardAction::Key {
            keycode: 30,
            state: VirtualKeyState::Pressed,
        }]
    );
    assert_eq!(
        rt.recorded_drag_starts(),
        &[HeadlessDragStart {
            surface_key: "default-win".into_surface_key(),
            entries: vec![("text/plain".to_owned(), b"hello".to_vec())],
            actions: DndAction::COPY,
        }]
    );
}

#[test]
fn flex_justify_and_min_max_layout_positions_children_accurately() {
    #[derive(Default)]
    struct LayoutState {
        clicked: Vec<&'static str>,
    }
    #[derive(Clone)]
    enum LayoutMsg {
        Hit(&'static str),
    }
    struct LayoutApp;
    impl Application for LayoutApp {
        type State = LayoutState;
        type Message = LayoutMsg;

        fn init(_ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            Ok(LayoutState::default())
        }

        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            _ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                LayoutMsg::Hit(tag) => state.clicked.push(tag),
            }
            Ok(())
        }

        fn view(_state: &Self::State) -> Surfaces<Self::Message> {
            let mut s = Surfaces::new();
            // Surface 1: Row with Justify::SpaceBetween (300px wide, 3x 30px items -> x=0, x=135, x=270).
            s.push(
                Surface::floating("bar", Output::Primary)
                    .size((300.logical_px(), 40.logical_px()))
                    .child(
                        row()
                            .size((300.logical_px(), 40.logical_px()))
                            .justify(Justify::SpaceBetween)
                            .child(
                                Container::new()
                                    .size((30.logical_px(), 40.logical_px()))
                                    .fill(Color::RED)
                                    .on_click(LayoutMsg::Hit("left")),
                            )
                            .child(
                                Container::new()
                                    .size((30.logical_px(), 40.logical_px()))
                                    .fill(Color::GREEN)
                                    .on_click(LayoutMsg::Hit("center")),
                            )
                            .child(
                                Container::new()
                                    .size((30.logical_px(), 40.logical_px()))
                                    .fill(Color::BLUE)
                                    .on_click(LayoutMsg::Hit("right")),
                            ),
                    ),
            );
            // Surface 2: Row with flex weights + min/max clamps (300px wide):
            // Fixed 40px + flex(1.0) max_width(60px) + flex(2.0) -> shares remaining 260px:
            // flex(1) gets 86.67 clamped to 60px -> [40..100], flex(2) gets 173.33 -> [100..273.33].
            s.push(
                Surface::floating("flex", Output::Primary)
                    .size((300.logical_px(), 40.logical_px()))
                    .child(
                        row()
                            .size((300.logical_px(), 40.logical_px()))
                            .child(
                                Container::new()
                                    .size((40.logical_px(), 40.logical_px()))
                                    .fill(Color::RED)
                                    .on_click(LayoutMsg::Hit("fixed")),
                            )
                            .child(
                                Container::new()
                                    .flex(1.0)
                                    .max_width(60.logical_px())
                                    .size((Length::Auto, 40.logical_px()))
                                    .fill(Color::GREEN)
                                    .on_click(LayoutMsg::Hit("f1")),
                            )
                            .child(
                                Container::new()
                                    .flex(2.0)
                                    .min_width(120.logical_px())
                                    .size((Length::Auto, 40.logical_px()))
                                    .fill(Color::BLUE)
                                    .on_click(LayoutMsg::Hit("f2")),
                            ),
                    ),
            );
            s
        }
    }

    let mut rt = HeadlessRuntime::<LayoutApp>::new(
        Capabilities::from_compile_features(),
        vec![OutputInfo::default()],
    )
    .unwrap();
    rt.step().unwrap();

    // SpaceBetween positions: left=[0..30], center=[135..165], right=[270..300].
    assert!(rt.click_surface_point("bar", 10.0, 20.0));
    assert!(!rt.click_surface_point("bar", 80.0, 20.0));
    assert!(rt.click_surface_point("bar", 150.0, 20.0));
    assert!(!rt.click_surface_point("bar", 220.0, 20.0));
    assert!(rt.click_surface_point("bar", 285.0, 20.0));

    // Flex positions: fixed=[0..40], f1=[40..100] (clamped by max_width=60), f2=[100..273].
    assert!(rt.click_surface_point("flex", 20.0, 20.0));
    assert!(rt.click_surface_point("flex", 70.0, 20.0));
    assert!(rt.click_surface_point("flex", 150.0, 20.0));
    rt.step().unwrap();

    assert_eq!(
        rt.state().clicked,
        vec!["left", "center", "right", "fixed", "f1", "f2"]
    );
}

#[test]
fn spawn_blocking_new_surface_protocols_and_gamma_actions_headless() {
    #[cfg(feature = "gamma-control")]
    use waywi::app::headless::HeadlessGammaAction;

    struct ProtoState {
        computed: Option<u64>,
        #[cfg(feature = "text")]
        sel_rects: usize,
        #[cfg(feature = "text")]
        hit_byte: usize,
    }
    #[derive(Clone)]
    enum ProtoMsg {
        RunTask,
        TaskDone(u64),
        #[cfg(feature = "gamma-control")]
        SetGamma,
    }
    struct ProtoApp;
    impl Application for ProtoApp {
        type State = ProtoState;
        type Message = ProtoMsg;

        fn init(ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            #[cfg(feature = "text")]
            let (sel_rects, hit_byte) = {
                let mut input = TextInputState::with_text("Hello WayWi");
                input.select_all();
                input.delete_selection();
                assert_eq!(input.text(), "");
                input.set_text("Hello WayWi");
                let opts = TextLayoutOptions::default();
                let sel = ctx.measure_text_selection("Hello WayWi", &opts, 0, 5);
                let byte = ctx.hit_test_text_byte(
                    "Hello WayWi",
                    &opts,
                    Point::new(LogicalPx(1000.0), LogicalPx(4.0)),
                );
                (sel.rects.len(), byte)
            };
            #[cfg(not(feature = "text"))]
            let _ = ctx;
            Ok(ProtoState {
                computed: None,
                #[cfg(feature = "text")]
                sel_rects,
                #[cfg(feature = "text")]
                hit_byte,
            })
        }

        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                ProtoMsg::RunTask => {
                    ctx.spawn_blocking(|| 21u64 * 2, ProtoMsg::TaskDone);
                }
                ProtoMsg::TaskDone(v) => {
                    state.computed = Some(v);
                }
                #[cfg(feature = "gamma-control")]
                ProtoMsg::SetGamma => {
                    ctx.set_output_color_temperature(Output::Primary, 3500, 0.9)?;
                    ctx.set_output_gamma(Output::Primary, GammaRamp::identity(128))?;
                    ctx.reset_output_gamma(Output::Primary)?;
                }
            }
            Ok(())
        }

        fn view(_state: &Self::State) -> Surfaces<Self::Message> {
            let mut s = Surfaces::new();
            s.push(
                Surface::window("modern")
                    .size((240.logical_px(), 120.logical_px()))
                    .background_blur(true)
                    .window_icon_name("org.waywi.modern")
                    .color_space(ColorSpace::DisplayP3),
            );
            s
        }
    }

    let mut caps = Capabilities::from_compile_features();
    caps.set(Capability::GammaControl, true);
    let mut rt = HeadlessRuntime::<ProtoApp>::new(caps, vec![OutputInfo::default()]).unwrap();

    assert_eq!(
        rt.surface_background_blur("modern"),
        Some(BackgroundBlur::Full)
    );
    assert_eq!(
        rt.surface_window_icon("modern"),
        Some(&WindowIcon::Name(SharedStr::from("org.waywi.modern")))
    );
    assert_eq!(
        rt.surface_color_space("modern"),
        Some(ColorSpace::DisplayP3)
    );

    #[cfg(feature = "text")]
    {
        assert!(rt.state().sel_rects >= 1);
        assert_eq!(rt.state().hit_byte, "Hello WayWi".len());
    }

    rt.enqueue(ProtoMsg::RunTask);
    #[cfg(feature = "gamma-control")]
    rt.enqueue(ProtoMsg::SetGamma);
    rt.step().unwrap();
    // Inline blocking task delivers deterministically without sleeping.
    rt.step().unwrap();
    assert_eq!(rt.state().computed, Some(42));
    #[cfg(feature = "gamma-control")]
    assert_eq!(
        rt.recorded_gamma_actions(),
        &[
            HeadlessGammaAction::SetTemperature {
                output: Output::Primary,
                kelvin: 3500,
                brightness: 0.9,
            },
            HeadlessGammaAction::SetRamp {
                output: Output::Primary,
                ramp: GammaRamp::identity(128),
            },
            HeadlessGammaAction::Reset {
                output: Output::Primary,
            },
        ]
    );
}

#[test]
fn memo_inside_auto_container_relocates_and_updates_hit_test() {
    #[derive(Default)]
    struct MemoRelocState {
        header_h: f32,
        clicked: u32,
    }

    #[derive(Clone)]
    enum MemoRelocMsg {
        GrowHeader,
        ClickedMemo,
    }

    struct MemoRelocApp;

    impl Application for MemoRelocApp {
        type State = MemoRelocState;
        type Message = MemoRelocMsg;

        fn init(_ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            Ok(MemoRelocState {
                header_h: 20.0,
                clicked: 0,
            })
        }

        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            _ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                MemoRelocMsg::GrowHeader => state.header_h = 60.0,
                MemoRelocMsg::ClickedMemo => state.clicked += 1,
            }
            Ok(())
        }

        fn view(state: &Self::State) -> Surfaces<Self::Message> {
            let mut s = Surfaces::new();
            s.push(
                Surface::floating("memo-reloc", Output::Primary)
                    .size((120.logical_px(), 140.logical_px()))
                    .child(
                        column()
                            .size((120.logical_px(), Length::Auto))
                            .child(
                                Container::new()
                                    .key("hdr")
                                    .size((120.logical_px(), LogicalPx(state.header_h)))
                                    .fill(Color::GRAY),
                            )
                            // Dependency is constant `1u32`, yet preceding sibling grows by +40px.
                            .child(Element::memo("memo-btn", &1u32, |_| {
                                Container::new()
                                    .key("inner-btn")
                                    .size((120.logical_px(), 30.logical_px()))
                                    .fill(Color::BLUE)
                                    .on_click(MemoRelocMsg::ClickedMemo)
                            })),
                    ),
            );
            s
        }
    }

    let mut rt = HeadlessRuntime::<MemoRelocApp>::new(
        Capabilities::from_compile_features(),
        vec![OutputInfo::default()],
    )
    .unwrap();
    rt.step().unwrap();

    // Initially header is 0..20, memo-btn is 20..50.
    assert!(rt.click_surface_point("memo-reloc", 60.0, 35.0));
    rt.step().unwrap();
    assert_eq!(rt.state().clicked, 1);

    // Grow header to 0..60 -> memo-btn relocates to 60..90 with unchanged memo dep!
    rt.enqueue(MemoRelocMsg::GrowHeader);
    rt.step().unwrap();
    assert!(!rt.click_surface_point("memo-reloc", 60.0, 35.0));
    assert!(rt.click_surface_point("memo-reloc", 60.0, 75.0));
    rt.step().unwrap();
    assert_eq!(rt.state().clicked, 2);
}

#[test]
fn deep_nested_auto_layout_finishes_in_linear_time() {
    struct DeepAutoApp;

    fn build_nested(depth: usize) -> Element<()> {
        if depth == 0 {
            return Container::new()
                .size((16.logical_px(), 16.logical_px()))
                .fill(Color::WHITE)
                .into();
        }
        if depth.is_multiple_of(2) {
            column()
                .size((Length::Auto, Length::Auto))
                .child(build_nested(depth - 1))
                .into()
        } else {
            row()
                .size((Length::Auto, Length::Auto))
                .child(build_nested(depth - 1))
                .into()
        }
    }

    impl Application for DeepAutoApp {
        type State = ();
        type Message = ();

        fn init(_ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            Ok(())
        }

        fn update(
            _state: &mut Self::State,
            _msg: Self::Message,
            _ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            Ok(())
        }

        fn view(_state: &Self::State) -> Surfaces<Self::Message> {
            let mut s = Surfaces::new();
            // Depth 28 would take 2^28 (~268M) recursive calls without IntrinsicCache.
            s.push(
                Surface::floating("deep-auto", Output::Primary)
                    .size((200.logical_px(), 200.logical_px()))
                    .child(build_nested(28)),
            );
            s
        }
    }

    let start = Instant::now();
    let mut rt = HeadlessRuntime::<DeepAutoApp>::new(
        Capabilities::from_compile_features(),
        vec![OutputInfo::default()],
    )
    .unwrap();
    rt.step().unwrap();
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "deep nested Auto layout regressed to exponential time: {:?}",
        start.elapsed()
    );
}

#[cfg(feature = "renderer-software")]
#[test]
fn headless_multi_output_rendered_buffer_is_deterministic() {
    struct MultiOutApp;

    impl Application for MultiOutApp {
        type State = ();
        type Message = ();

        fn init(_ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            Ok(())
        }

        fn update(
            _state: &mut Self::State,
            _msg: Self::Message,
            _ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            Ok(())
        }

        fn view(_state: &Self::State) -> Surfaces<Self::Message> {
            let mut s = Surfaces::new();
            s.push(
                Surface::floating("bar", Output::All)
                    .size((20.logical_px(), 10.logical_px()))
                    .background(Color::rgb(10, 20, 30)),
            );
            s
        }
    }

    let outputs = vec![
        OutputInfo {
            id: OutputId(7),
            name: Some("DP-1".into()),
            logical_size: LogicalSize::new(1920.logical_px(), 1080.logical_px()),
            scale_factor: ScaleFactor::from_f32(2.0),
            ..OutputInfo::default()
        },
        OutputInfo {
            id: OutputId(3),
            name: Some("eDP-1".into()),
            logical_size: LogicalSize::new(1280.logical_px(), 720.logical_px()),
            scale_factor: ScaleFactor::ONE,
            ..OutputInfo::default()
        },
    ];
    let mut rt = HeadlessRuntime::<MultiOutApp>::new_with_renderer(
        Capabilities::from_compile_features(),
        outputs,
        RendererPreference::Software,
    )
    .unwrap();
    rt.step().unwrap();

    // Lowest OutputId is OutputId(3) (1x -> 20*10*4 bytes); OutputId(7) is 2x -> 40*20*4 bytes.
    assert_eq!(
        rt.rendered_buffer("bar").map(<[u8]>::len),
        Some(20 * 10 * 4)
    );
    assert_eq!(
        rt.rendered_buffer_on("bar", Some(OutputId(3)))
            .map(<[u8]>::len),
        Some(20 * 10 * 4)
    );
    assert_eq!(
        rt.rendered_buffer_on("bar", Some(OutputId(7)))
            .map(<[u8]>::len),
        Some(40 * 20 * 4)
    );
}

#[test]
fn phase7_focus_ring_trap_pointer_bubble_programmatic_and_removal() {
    struct FocusAppState {
        focus: FocusState,
        log: Vec<&'static str>,
        show_modal: bool,
        show_c: bool,
    }
    #[derive(Clone)]
    enum FocusMsg {
        FocusEvent(FocusEvent),
        KeyFromNode(&'static str),
        KeyFromSurface,
        OpenModal,
        CloseModal,
        HideC,
        FocusB,
        BlurAll,
    }
    struct FocusApp;
    impl Application for FocusApp {
        type State = FocusAppState;
        type Message = FocusMsg;
        fn init(ctx: &mut EffectCtx<'_, FocusMsg>) -> Result<FocusAppState> {
            // Programmatic focus in init() should apply right after the initial view reconciles!
            ctx.focus("win", "a");
            Ok(FocusAppState {
                focus: FocusState::new(),
                log: Vec::new(),
                show_modal: false,
                show_c: true,
            })
        }
        fn update(
            state: &mut FocusAppState,
            msg: FocusMsg,
            ctx: &mut EffectCtx<'_, FocusMsg>,
        ) -> Result<()> {
            match msg {
                FocusMsg::FocusEvent(ev) => {
                    state.focus.apply(ev);
                }
                FocusMsg::KeyFromNode(tag) => state.log.push(tag),
                FocusMsg::KeyFromSurface => state.log.push("surface"),
                FocusMsg::OpenModal => state.show_modal = true,
                FocusMsg::CloseModal => state.show_modal = false,
                FocusMsg::HideC => state.show_c = false,
                FocusMsg::FocusB => ctx.focus("win", "b"),
                FocusMsg::BlurAll => ctx.blur("win"),
            }
            Ok(())
        }
        fn view(state: &FocusAppState) -> Surfaces<FocusMsg> {
            let ka = "a".into_element_key();
            let kb = "b".into_element_key();
            let kc = "c".into_element_key();
            let km1 = "m1".into_element_key();
            let km2 = "m2".into_element_key();

            let mut root = column()
                .size(Size::fill())
                // "b" appears first in tree but has focus_order(2) -> comes after "a" (order 1)!
                .child(
                    Container::new()
                        .key("b")
                        .size((100.logical_px(), 30.logical_px()))
                        .focusable(true)
                        .focus_order(2)
                        .on_focus(FocusMsg::FocusEvent(FocusEvent::Focused(kb)))
                        .on_blur(FocusMsg::FocusEvent(FocusEvent::Blurred(kb)))
                        .on_key(|ev| {
                            if ev.key == Key::Enter {
                                Some(FocusMsg::KeyFromNode("b-enter"))
                            } else {
                                None
                            }
                        })
                        // Non-focusable inner child: clicking it must still focus parent "b"!
                        .child(Container::new().size(Size::fill())),
                )
                .child(
                    Container::new()
                        .key("a")
                        .size((100.logical_px(), 30.logical_px()))
                        .focusable(true)
                        .focus_order(1)
                        .on_focus(FocusMsg::FocusEvent(FocusEvent::Focused(ka)))
                        .on_blur(FocusMsg::FocusEvent(FocusEvent::Blurred(ka))),
                )
                // Hidden & input-disabled nodes must be skipped by Tab traversal.
                .child(
                    Container::new()
                        .key("hidden")
                        .size((100.logical_px(), 10.logical_px()))
                        .visible(false)
                        .focusable(true),
                )
                .child(
                    Container::new()
                        .key("disabled")
                        .size((100.logical_px(), 10.logical_px()))
                        .input_enabled(false)
                        .focusable(true),
                );
            if state.show_c {
                root = root.child(
                    Container::new()
                        .key("c")
                        .size((100.logical_px(), 30.logical_px()))
                        .focusable(true)
                        .focus_order(3)
                        .on_focus(FocusMsg::FocusEvent(FocusEvent::Focused(kc)))
                        .on_blur(FocusMsg::FocusEvent(FocusEvent::Blurred(kc))),
                );
            }
            if state.show_modal {
                root = root.child(
                    Container::column()
                        .key("modal")
                        .focus_scope(true)
                        .size((100.logical_px(), 60.logical_px()))
                        .child(
                            Container::new()
                                .key("m1")
                                .size((100.logical_px(), 30.logical_px()))
                                .focusable(true)
                                .on_focus(FocusMsg::FocusEvent(FocusEvent::Focused(km1)))
                                .on_blur(FocusMsg::FocusEvent(FocusEvent::Blurred(km1))),
                        )
                        .child(
                            Container::new()
                                .key("m2")
                                .size((100.logical_px(), 30.logical_px()))
                                .focusable(true)
                                .on_focus(FocusMsg::FocusEvent(FocusEvent::Focused(km2)))
                                .on_blur(FocusMsg::FocusEvent(FocusEvent::Blurred(km2))),
                        ),
                );
            }

            let mut s = Surfaces::new();
            s.push(
                Surface::floating("win", Output::Primary)
                    .size((200.logical_px(), 200.logical_px()))
                    .on_key(|_| Some(FocusMsg::KeyFromSurface))
                    .child(root),
            );
            s
        }
    }

    let key = |k: Key, mods: Modifiers| KeyEvent {
        key: k,
        modifiers: mods,
        repeat: false,
        utf8: None,
    };

    let mut rt = HeadlessRuntime::<FocusApp>::new_with_renderer(
        Capabilities::from_compile_features(),
        vec![OutputInfo::default()],
        RendererPreference::Software,
    )
    .unwrap();
    rt.step().unwrap();

    // 1. Programmatic init() focus landed on "a" and mirrored into FocusState.
    assert_eq!(rt.focused_element("win"), Some("a".into_element_key()));
    assert!(rt.state().focus.is_focused("a"));

    // 2. Tab advances a (order 1) -> b (order 2) -> c (order 3), skipping hidden/disabled.
    assert!(rt.key_surface("win", key(Key::Tab, Modifiers::empty())));
    rt.step().unwrap();
    assert_eq!(rt.focused_element("win"), Some("b".into_element_key()));
    assert!(rt.state().focus.is_focused("b"));

    // 3. Focused node "b" consumes Enter; Escape returns None and bubbles to Surface::on_key!
    assert!(rt.key_surface("win", key(Key::Enter, Modifiers::empty())));
    assert!(rt.key_surface("win", key(Key::Escape, Modifiers::empty())));
    rt.step().unwrap();
    assert_eq!(rt.state().log, vec!["b-enter", "surface"]);

    // 4. Tab -> "c", then removing "c" cleanly blurs & clears focus.
    assert!(rt.key_surface("win", key(Key::Tab, Modifiers::empty())));
    rt.step().unwrap();
    assert_eq!(rt.focused_element("win"), Some("c".into_element_key()));
    rt.enqueue(FocusMsg::HideC);
    rt.step().unwrap();
    assert_eq!(rt.focused_element("win"), None);
    assert_eq!(rt.state().focus.focused(), None);

    // 5. Pointer-down on child inside "b" (y=10) focuses "b".
    assert!(rt.pointer_down_surface_point("win", 20.0, 10.0, MouseButton::Left));
    rt.step().unwrap();
    assert_eq!(rt.focused_element("win"), Some("b".into_element_key()));

    // 6. Focus trap modal: Tab cycles strictly m1 <-> m2 and never escapes to a/b.
    rt.enqueue(FocusMsg::OpenModal);
    rt.step().unwrap();
    assert!(rt.key_surface("win", key(Key::Tab, Modifiers::empty())));
    rt.step().unwrap();
    assert_eq!(rt.focused_element("win"), Some("m1".into_element_key()));
    assert!(rt.key_surface("win", key(Key::Tab, Modifiers::empty())));
    rt.step().unwrap();
    assert_eq!(rt.focused_element("win"), Some("m2".into_element_key()));
    assert!(rt.key_surface("win", key(Key::Tab, Modifiers::empty())));
    rt.step().unwrap();
    assert_eq!(rt.focused_element("win"), Some("m1".into_element_key()));
    // Shift+Tab wraps backwards inside trap: m1 -> m2.
    assert!(rt.key_surface("win", key(Key::Tab, Modifiers::SHIFT)));
    rt.step().unwrap();
    assert_eq!(rt.focused_element("win"), Some("m2".into_element_key()));

    // 7. Close modal + programmatic ctx.focus("b") & ctx.blur().
    rt.enqueue(FocusMsg::CloseModal);
    rt.enqueue(FocusMsg::FocusB);
    rt.step().unwrap();
    assert_eq!(rt.focused_element("win"), Some("b".into_element_key()));
    rt.enqueue(FocusMsg::BlurAll);
    rt.step().unwrap();
    assert_eq!(rt.focused_element("win"), None);
    assert_eq!(rt.state().focus.focused(), None);
}

#[test]
fn focus_driven_ime_sync_dedup_fallback_and_removal() {
    struct FocusImeState {
        show_pw: bool,
        surface_fallback_enabled: bool,
    }

    #[derive(Clone)]
    enum FocusImeMsg {
        Focus(&'static str),
        Blur,
        HidePw,
        EnableSurfaceFallback,
    }

    struct FocusImeApp;

    impl Application for FocusImeApp {
        type State = FocusImeState;
        type Message = FocusImeMsg;

        fn init(_ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            Ok(FocusImeState {
                show_pw: true,
                surface_fallback_enabled: false,
            })
        }

        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                FocusImeMsg::Focus(k) => ctx.focus("ime-win", k),
                FocusImeMsg::Blur => ctx.blur("ime-win"),
                FocusImeMsg::HidePw => state.show_pw = false,
                FocusImeMsg::EnableSurfaceFallback => state.surface_fallback_enabled = true,
            }
            Ok(())
        }

        fn view(state: &Self::State) -> Surfaces<Self::Message> {
            let shared_cfg = ImeConfig::enabled()
                .content_purpose(ImeContentPurpose::Normal)
                .cursor_rect(Bounds::from_xywh(12.0, 34.0, 2.0, 18.0));

            let mut root = column()
                // Input A: enabled IME without explicit cursor_rect -> inherits world_bounds!
                .child(
                    Container::new()
                        .key("input-auto")
                        .size((120.logical_px(), 28.logical_px()))
                        .focusable(true)
                        .ime(ImeConfig::enabled().content_purpose(ImeContentPurpose::Email)),
                )
                // Input B & C: explicit identical ImeConfig -> switching B <-> C must NOT resync!
                .child(
                    Container::new()
                        .key("input-same-1")
                        .size((120.logical_px(), 28.logical_px()))
                        .focusable(true)
                        .ime(shared_cfg.clone()),
                )
                .child(
                    Container::new()
                        .key("input-same-2")
                        .size((120.logical_px(), 28.logical_px()))
                        .focusable(true)
                        .ime(shared_cfg),
                )
                // Non-IME focusable button -> falls back to Surface::ime.
                .child(
                    Container::new()
                        .key("btn")
                        .size((80.logical_px(), 24.logical_px()))
                        .focusable(true),
                );

            if state.show_pw {
                root = root.child(
                    Container::new()
                        .key("input-pw")
                        .size((120.logical_px(), 28.logical_px()))
                        .focusable(true)
                        .ime(
                            ImeConfig::enabled()
                                .content_purpose(ImeContentPurpose::Password)
                                .content_hint(ImeContentHint::SENSITIVE_DATA),
                        ),
                );
            }

            let mut surf = Surface::window("ime-win")
                .size((240.logical_px(), 200.logical_px()))
                .child(root);
            if state.surface_fallback_enabled {
                surf = surf.ime(ImeConfig::enabled().content_purpose(ImeContentPurpose::Digits));
            }
            let mut s = Surfaces::new();
            s.push(surf);
            s
        }
    }

    let tab = KeyEvent {
        key: Key::Tab,
        modifiers: Modifiers::empty(),
        repeat: false,
        utf8: None,
    };

    let mut rt = HeadlessRuntime::<FocusImeApp>::new(Capabilities::default(), vec![]).unwrap();
    rt.step().unwrap();

    // Initially unfocused -> IME disabled, 0 syncs.
    assert!(!rt.surface_ime_config("ime-win").unwrap().enabled);
    assert_eq!(rt.surface_ime_sync_count("ime-win"), 0);

    // 1. Tab focuses "input-auto" -> IME activates with Email purpose and auto world_bounds rect!
    assert!(rt.key_surface("ime-win", tab.clone()));
    assert_eq!(
        rt.focused_element("ime-win"),
        Some("input-auto".into_element_key())
    );
    let cfg = rt.surface_ime_config("ime-win").unwrap();
    assert!(cfg.enabled);
    assert_eq!(cfg.content_purpose, ImeContentPurpose::Email);
    assert_eq!(
        cfg.cursor_rect,
        Some(Bounds::from_xywh(0.0, 0.0, 120.0, 28.0))
    );
    assert_eq!(rt.surface_ime_sync_count("ime-win"), 1);

    // 2. Tab to "input-same-1" -> config changes -> sync count increments to 2.
    assert!(rt.key_surface("ime-win", tab.clone()));
    assert_eq!(
        rt.focused_element("ime-win"),
        Some("input-same-1".into_element_key())
    );
    assert_eq!(
        rt.surface_ime_config("ime-win").unwrap().content_purpose,
        ImeContentPurpose::Normal
    );
    assert_eq!(rt.surface_ime_sync_count("ime-win"), 2);

    // 3. Tab to "input-same-2" -> IDENTICAL effective ImeConfig -> MUST NOT re-sync!
    assert!(rt.key_surface("ime-win", tab.clone()));
    assert_eq!(
        rt.focused_element("ime-win"),
        Some("input-same-2".into_element_key())
    );
    assert_eq!(rt.surface_ime_sync_count("ime-win"), 2);

    // 4. Tab to non-IME "btn" -> reverts to surface fallback (disabled) -> sync count 3.
    assert!(rt.key_surface("ime-win", tab));
    assert_eq!(
        rt.focused_element("ime-win"),
        Some("btn".into_element_key())
    );
    assert!(!rt.surface_ime_config("ime-win").unwrap().enabled);
    assert_eq!(rt.surface_ime_sync_count("ime-win"), 3);

    // 5. Programmatic ctx.focus("input-pw") -> Password + SENSITIVE_DATA -> sync count 4.
    rt.enqueue(FocusImeMsg::Focus("input-pw"));
    rt.step().unwrap();
    let pw = rt.surface_ime_config("ime-win").unwrap();
    assert!(pw.enabled);
    assert_eq!(pw.content_purpose, ImeContentPurpose::Password);
    assert_eq!(pw.content_hint, ImeContentHint::SENSITIVE_DATA);
    assert_eq!(rt.surface_ime_sync_count("ime-win"), 4);

    // 6. Removing focused "input-pw" from view reverts to surface fallback (disabled) -> count 5.
    rt.enqueue(FocusImeMsg::HidePw);
    rt.step().unwrap();
    assert_eq!(rt.focused_element("ime-win"), None);
    assert!(!rt.surface_ime_config("ime-win").unwrap().enabled);
    assert_eq!(rt.surface_ime_sync_count("ime-win"), 5);

    // 7. Surface fallback Digits + focus/blur cycle: focused element wins, blur restores fallback.
    rt.enqueue(FocusImeMsg::EnableSurfaceFallback);
    rt.step().unwrap();
    assert_eq!(
        rt.surface_ime_config("ime-win").unwrap().content_purpose,
        ImeContentPurpose::Digits
    );
    assert_eq!(rt.surface_ime_sync_count("ime-win"), 6);

    rt.enqueue(FocusImeMsg::Focus("input-auto"));
    rt.step().unwrap();
    assert_eq!(
        rt.surface_ime_config("ime-win").unwrap().content_purpose,
        ImeContentPurpose::Email
    );
    assert_eq!(rt.surface_ime_sync_count("ime-win"), 7);

    rt.enqueue(FocusImeMsg::Blur);
    rt.step().unwrap();
    assert_eq!(
        rt.surface_ime_config("ime-win").unwrap().content_purpose,
        ImeContentPurpose::Digits
    );
    assert_eq!(rt.surface_ime_sync_count("ime-win"), 8);
}

#[test]
fn capabilities_subscribe_and_input_method_headless_flow() {
    #[derive(Default)]
    struct CapImState {
        cap_updates: Vec<(bool, bool)>,
        #[cfg(feature = "input-method")]
        im_active: bool,
        #[cfg(feature = "input-method")]
        im_purpose: ImeContentPurpose,
        #[cfg(feature = "input-method")]
        im_unavailable: bool,
    }

    #[derive(Clone)]
    enum CapImMsg {
        Caps(Capabilities),
        #[cfg(feature = "input-method")]
        Im(InputMethodEvent),
        #[cfg(feature = "input-method")]
        CommitHello,
    }

    struct CapImApp;
    impl Application for CapImApp {
        type State = CapImState;
        type Message = CapImMsg;

        fn init(_ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            Ok(CapImState::default())
        }

        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            let _ = ctx;
            match msg {
                CapImMsg::Caps(caps) => {
                    state.cap_updates.push((
                        caps.has(Capability::KeyboardInput),
                        caps.has(Capability::TouchInput),
                    ));
                }
                #[cfg(feature = "input-method")]
                CapImMsg::Im(ev) => match ev {
                    InputMethodEvent::Activated(st) => {
                        state.im_active = st.active;
                        state.im_purpose = st.content_purpose;
                    }
                    InputMethodEvent::Deactivated => {
                        state.im_active = false;
                    }
                    InputMethodEvent::Unavailable => {
                        state.im_active = false;
                        state.im_unavailable = true;
                    }
                    _ => {}
                },
                #[cfg(feature = "input-method")]
                CapImMsg::CommitHello => {
                    ctx.input_method_apply(
                        InputMethodUpdate::new()
                            .delete_surrounding(2, 0)
                            .commit_string("hello")
                            .preedit("w", 0, 1),
                    )?;
                    ctx.input_method_commit_text("!")?;
                }
            }
            Ok(())
        }

        fn subscriptions(_state: &Self::State) -> Subscriptions<Self::Message> {
            let mut subs = Subscriptions::new();
            subs.push(Capabilities::subscribe(CapImMsg::Caps));
            #[cfg(feature = "input-method")]
            subs.push(InputMethod::subscribe(CapImMsg::Im));
            subs
        }

        fn view(_state: &Self::State) -> Surfaces<Self::Message> {
            Surfaces::new()
        }
    }

    let mut caps = Capabilities::from_compile_features();
    caps.set(Capability::KeyboardInput, true);
    caps.set(Capability::TouchInput, true);
    #[cfg(feature = "input-method")]
    caps.set(Capability::InputMethod, true);

    let mut rt = HeadlessRuntime::<CapImApp>::new(caps, vec![OutputInfo::default()]).unwrap();
    // Initial capabilities snapshot delivered on subscribe; step processes it.
    rt.step().unwrap();
    assert_eq!(rt.state().cap_updates, vec![(true, true)]);

    // Setting identical capabilities (cloned from the live runtime, where `GpuRenderer` has
    // been reconciled to the active renderer backend) is a no-op (no duplicate message).
    let mut live_caps = rt.capabilities().clone();
    rt.set_capabilities(live_caps.clone());
    rt.step().unwrap();
    assert_eq!(rt.state().cap_updates, vec![(true, true)]);

    // Detaching keyboard emits an updated capability snapshot.
    live_caps.set(Capability::KeyboardInput, false);
    rt.set_capabilities(live_caps);
    rt.step().unwrap();
    assert_eq!(rt.state().cap_updates, vec![(true, true), (false, true)]);

    #[cfg(feature = "input-method")]
    {
        let mut im_state = InputMethodState::default();
        im_state.active = true;
        im_state.content_purpose = ImeContentPurpose::Number;
        im_state.serial = 1;
        rt.push_input_method_event(InputMethodEvent::Activated(im_state));
        rt.enqueue(CapImMsg::CommitHello);
        rt.step().unwrap();
        assert!(rt.state().im_active);
        assert_eq!(rt.state().im_purpose, ImeContentPurpose::Number);
        assert_eq!(rt.recorded_input_method_updates().len(), 2);
        assert_eq!(
            rt.recorded_input_method_updates()[0]
                .commit_string
                .as_deref(),
            Some("hello")
        );
        assert_eq!(rt.recorded_input_method_updates()[0].delete_before_bytes, 2);
        assert_eq!(
            rt.recorded_input_method_updates()[1]
                .commit_string
                .as_deref(),
            Some("!")
        );

        rt.push_input_method_event(InputMethodEvent::Deactivated);
        rt.step().unwrap();
        assert!(!rt.state().im_active);

        rt.push_input_method_event(InputMethodEvent::Unavailable);
        rt.step().unwrap();
        assert!(rt.state().im_unavailable);
    }
}

#[cfg(all(feature = "screencopy", feature = "foreign-toplevel"))]
#[test]
fn headless_toplevel_screencopy_honors_toplevel_screencopy_capability() {
    #[derive(Default)]
    struct TlScState {
        last: Option<std::result::Result<[u8; 4], String>>,
    }

    #[derive(Clone)]
    enum TlScMsg {
        CaptureById,
        CaptureByIdent,
        Done(std::result::Result<[u8; 4], String>),
    }

    struct TlScApp;
    impl Application for TlScApp {
        type State = TlScState;
        type Message = TlScMsg;

        fn init(_ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            Ok(TlScState::default())
        }

        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                TlScMsg::CaptureById => {
                    ctx.capture_screen(
                        ScreencopyTarget::Toplevel(ForeignToplevelId(9)),
                        ScreencopyOptions::new(),
                        |res| {
                            TlScMsg::Done(
                                res.map(|f| f.pixel_rgba(0, 0).unwrap_or([0; 4]))
                                    .map_err(|e| format!("{e}")),
                            )
                        },
                    );
                }
                TlScMsg::CaptureByIdent => {
                    ctx.capture_screen(
                        ScreencopyTarget::ToplevelIdentifier("win-abc".into()),
                        ScreencopyOptions::new().overlay_cursor(true),
                        |res| {
                            TlScMsg::Done(
                                res.map(|f| f.pixel_rgba(0, 0).unwrap_or([0; 4]))
                                    .map_err(|e| format!("{e}")),
                            )
                        },
                    );
                }
                TlScMsg::Done(r) => state.last = Some(r),
            }
            Ok(())
        }

        fn view(_state: &Self::State) -> Surfaces<Self::Message> {
            Surfaces::new()
        }
    }

    // With Screencopy enabled but ToplevelScreencopy disabled -> honest UnsupportedCapability.
    let mut caps = Capabilities::from_compile_features();
    caps.set(Capability::Screencopy, true);
    caps.set(Capability::ToplevelScreencopy, false);
    let mut rt = HeadlessRuntime::<TlScApp>::new(caps, vec![OutputInfo::default()]).unwrap();
    rt.set_synthetic_screencopy(Some(ScreencopyFrame::from_rgba(
        1,
        1,
        CaptureAlpha::Opaque,
        vec![11, 22, 33, 255],
    )));
    rt.enqueue(TlScMsg::CaptureById);
    rt.step().unwrap();
    rt.step().unwrap();
    assert!(
        rt.state()
            .last
            .as_ref()
            .is_some_and(|r| r.as_ref().is_err_and(|e| e.contains("ToplevelScreencopy")))
    );

    // Enable ToplevelScreencopy -> both Toplevel(id) and ToplevelIdentifier(ident) succeed.
    let mut live_caps = rt.capabilities().clone();
    live_caps.set(Capability::ToplevelScreencopy, true);
    rt.set_capabilities(live_caps);
    rt.enqueue(TlScMsg::CaptureById);
    rt.step().unwrap();
    rt.step().unwrap();
    assert_eq!(rt.state().last, Some(Ok([11, 22, 33, 255])));

    rt.enqueue(TlScMsg::CaptureByIdent);
    rt.step().unwrap();
    rt.step().unwrap();
    assert_eq!(rt.state().last, Some(Ok([11, 22, 33, 255])));
}

#[test]
fn hovered_node_unmount_emits_on_leave_once_without_double_leave() {
    #[derive(Default)]
    struct State {
        mounted: bool,
        events: Vec<&'static str>,
    }

    #[derive(Clone)]
    enum Msg {
        Unmount,
        Hover,
        Leave,
    }

    struct App;

    impl Application for App {
        type State = State;
        type Message = Msg;

        fn init(_ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            Ok(State {
                mounted: true,
                events: Vec::new(),
            })
        }

        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            _ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                Msg::Unmount => state.mounted = false,
                Msg::Hover => state.events.push("hover"),
                Msg::Leave => state.events.push("leave"),
            }
            Ok(())
        }

        fn view(state: &Self::State) -> Surfaces<Self::Message> {
            let mut surf =
                Surface::overlay("bar", Output::Primary).size((200.logical_px(), 60.logical_px()));
            if state.mounted {
                surf = surf.child(
                    Container::new()
                        .key("item")
                        .size((100.logical_px(), 40.logical_px()))
                        .fill(Color::BLUE)
                        .on_hover(Msg::Hover)
                        .on_leave(Msg::Leave),
                );
            }
            let mut surfaces = Surfaces::new();
            surfaces.push(surf);
            surfaces
        }
    }

    let mut rt = HeadlessRuntime::<App>::new(
        Capabilities::from_compile_features(),
        vec![OutputInfo::default()],
    )
    .unwrap();
    rt.step().unwrap();

    assert!(rt.pointer_move_surface_point("bar", 20.0, 20.0));
    rt.step().unwrap();
    assert_eq!(rt.state().events, vec!["hover"]);

    // Unmounting the hovered node emits `on_leave` once in the exact same `step()`.
    rt.enqueue(Msg::Unmount);
    rt.step().unwrap();
    assert_eq!(rt.state().events, vec!["hover", "leave"]);

    // Subsequent pointer leave must NOT emit a duplicate `on_leave`.
    assert!(!rt.pointer_leave_surface("bar"));
    rt.step().unwrap();
    assert_eq!(rt.state().events, vec!["hover", "leave"]);
}

#[test]
fn hovered_node_hidden_disabled_ghost_or_handler_stripped_emits_on_leave() {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Mode {
        Live,
        Hidden,
        InputDisabled,
        ExitGhost,
        StrippedHandlersFocusableOnly,
    }

    struct State {
        mode: Mode,
        hovers: usize,
        leaves: usize,
    }

    #[derive(Clone)]
    enum Msg {
        SetMode(Mode),
        Hover,
        Leave,
    }

    struct App;

    impl Application for App {
        type State = State;
        type Message = Msg;

        fn init(_ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            Ok(State {
                mode: Mode::Live,
                hovers: 0,
                leaves: 0,
            })
        }

        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            _ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                Msg::SetMode(m) => state.mode = m,
                Msg::Hover => state.hovers += 1,
                Msg::Leave => state.leaves += 1,
            }
            Ok(())
        }

        fn view(state: &Self::State) -> Surfaces<Self::Message> {
            let mut surf =
                Surface::overlay("bar", Output::Primary).size((200.logical_px(), 60.logical_px()));
            if state.mode != Mode::ExitGhost {
                let mut el = Container::new()
                    .key("target")
                    .size((100.logical_px(), 40.logical_px()))
                    .fill(Color::BLUE)
                    .focusable(true)
                    .cursor(CursorShape::Pointer)
                    .exit(PresenceTransition::fade(TransitionSpec::tween(
                        Duration::from_millis(200),
                        Easing::Linear,
                    )));
                match state.mode {
                    Mode::Live => {
                        el = el.on_hover(Msg::Hover).on_leave(Msg::Leave);
                    }
                    Mode::Hidden => {
                        el = el.visible(false).on_hover(Msg::Hover).on_leave(Msg::Leave);
                    }
                    Mode::InputDisabled => {
                        el = el
                            .input_enabled(false)
                            .on_hover(Msg::Hover)
                            .on_leave(Msg::Leave);
                    }
                    Mode::StrippedHandlersFocusableOnly => {
                        // Still present in `hit_nodes` due to `.focusable(true)` + `.cursor(...)`,
                        // but has no pointer handlers anymore.
                    }
                    Mode::ExitGhost => unreachable!(),
                }
                surf = surf.child(el);
            }
            let mut surfaces = Surfaces::new();
            surfaces.push(surf);
            surfaces
        }
    }

    for (idx, retire_mode) in [
        Mode::Hidden,
        Mode::InputDisabled,
        Mode::ExitGhost,
        Mode::StrippedHandlersFocusableOnly,
    ]
    .into_iter()
    .enumerate()
    {
        let mut rt = HeadlessRuntime::<App>::new(
            Capabilities::from_compile_features(),
            vec![OutputInfo::default()],
        )
        .unwrap();
        rt.step().unwrap();
        assert!(rt.pointer_move_surface_point("bar", 20.0, 20.0));
        rt.step().unwrap();
        assert_eq!(rt.state().hovers, 1, "case {idx}");
        assert_eq!(rt.state().leaves, 0, "case {idx}");

        rt.enqueue(Msg::SetMode(retire_mode));
        rt.step().unwrap();
        assert_eq!(rt.state().leaves, 1, "case {idx} must emit on_leave once");
    }
}

#[test]
fn surface_removed_or_hidden_emits_active_on_leave_and_on_blur() {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Visibility {
        Shown,
        HiddenFlag,
        Omitted,
    }

    struct State {
        vis: Visibility,
        events: Vec<&'static str>,
    }

    #[derive(Clone)]
    enum Msg {
        SetVis(Visibility),
        Hover,
        Leave,
        Focus,
        Blur,
    }

    struct App;

    impl Application for App {
        type State = State;
        type Message = Msg;

        fn init(_ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            Ok(State {
                vis: Visibility::Shown,
                events: Vec::new(),
            })
        }

        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            _ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                Msg::SetVis(v) => state.vis = v,
                Msg::Hover => state.events.push("hover"),
                Msg::Leave => state.events.push("leave"),
                Msg::Focus => state.events.push("focus"),
                Msg::Blur => state.events.push("blur"),
            }
            Ok(())
        }

        fn view(state: &Self::State) -> Surfaces<Self::Message> {
            let mut surfaces = Surfaces::new();
            if state.vis != Visibility::Omitted {
                surfaces.push(
                    Surface::overlay("drawer", Output::Primary)
                        .size((200.logical_px(), 60.logical_px()))
                        .visible(state.vis == Visibility::Shown)
                        .child(
                            Container::new()
                                .key("btn")
                                .size((100.logical_px(), 40.logical_px()))
                                .fill(Color::BLUE)
                                .focusable(true)
                                .on_hover(Msg::Hover)
                                .on_leave(Msg::Leave)
                                .on_focus(Msg::Focus)
                                .on_blur(Msg::Blur),
                        ),
                );
            }
            surfaces
        }
    }

    for mode in [Visibility::HiddenFlag, Visibility::Omitted] {
        let mut rt = HeadlessRuntime::<App>::new(
            Capabilities::from_compile_features(),
            vec![OutputInfo::default()],
        )
        .unwrap();
        rt.step().unwrap();
        assert!(rt.pointer_move_surface_point("drawer", 20.0, 20.0));
        assert!(rt.pointer_down_surface_point("drawer", 20.0, 20.0, MouseButton::Left));
        rt.step().unwrap();
        assert_eq!(rt.state().events, vec!["hover", "focus"]);

        rt.enqueue(Msg::SetVis(mode));
        rt.step().unwrap();
        assert!(
            rt.state().events.contains(&"leave"),
            "surface removal must emit on_leave"
        );
        assert!(
            rt.state().events.contains(&"blur"),
            "surface removal must emit on_blur"
        );
        assert_eq!(rt.state().events.len(), 4);
    }
}

#[test]
fn unmount_exposing_sibling_under_stationary_pointer_emits_leave_and_hover_same_step() {
    struct State {
        show_first: bool,
        events: Vec<&'static str>,
    }

    #[derive(Clone)]
    enum Msg {
        RemoveFirst,
        HoverA,
        LeaveA,
        HoverB,
        LeaveB,
    }

    struct App;

    impl Application for App {
        type State = State;
        type Message = Msg;

        fn init(_ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            Ok(State {
                show_first: true,
                events: Vec::new(),
            })
        }

        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            _ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                Msg::RemoveFirst => state.show_first = false,
                Msg::HoverA => state.events.push("hover_a"),
                Msg::LeaveA => state.events.push("leave_a"),
                Msg::HoverB => state.events.push("hover_b"),
                Msg::LeaveB => state.events.push("leave_b"),
            }
            Ok(())
        }

        fn view(state: &Self::State) -> Surfaces<Self::Message> {
            let mut list = column();
            if state.show_first {
                list = list.child(
                    Container::new()
                        .key("a")
                        .size((100.logical_px(), 40.logical_px()))
                        .fill(Color::BLUE)
                        .on_hover(Msg::HoverA)
                        .on_leave(Msg::LeaveA),
                );
            }
            list = list.child(
                Container::new()
                    .key("b")
                    .size((100.logical_px(), 40.logical_px()))
                    .fill(Color::GREEN)
                    .on_hover(Msg::HoverB)
                    .on_leave(Msg::LeaveB),
            );
            let mut surfaces = Surfaces::new();
            surfaces.push(
                Surface::overlay("list", Output::Primary)
                    .size((200.logical_px(), 120.logical_px()))
                    .child(list),
            );
            surfaces
        }
    }

    let mut rt = HeadlessRuntime::<App>::new(
        Capabilities::from_compile_features(),
        vec![OutputInfo::default()],
    )
    .unwrap();
    rt.step().unwrap();

    // Hover item A at (20, 20).
    assert!(rt.pointer_move_surface_point("list", 20.0, 20.0));
    rt.step().unwrap();
    assert_eq!(rt.state().events, vec!["hover_a"]);

    // Unmount item A; item B slides up into (20, 20) under the stationary pointer.
    rt.enqueue(Msg::RemoveFirst);
    rt.step().unwrap();
    assert_eq!(rt.state().events, vec!["hover_a", "leave_a", "hover_b"]);
}

#[test]
fn layout_shift_under_stationary_pointer_updates_hover_and_cursor_without_motion() {
    struct State {
        swapped: bool,
        events: Vec<&'static str>,
    }

    #[derive(Clone)]
    enum Msg {
        Swap,
        HoverA,
        LeaveA,
        HoverB,
        LeaveB,
    }

    struct App;

    impl Application for App {
        type State = State;
        type Message = Msg;

        fn init(_ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            Ok(State {
                swapped: false,
                events: Vec::new(),
            })
        }

        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            _ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                Msg::Swap => state.swapped = !state.swapped,
                Msg::HoverA => state.events.push("hover_a"),
                Msg::LeaveA => state.events.push("leave_a"),
                Msg::HoverB => state.events.push("hover_b"),
                Msg::LeaveB => state.events.push("leave_b"),
            }
            Ok(())
        }

        fn view(state: &Self::State) -> Surfaces<Self::Message> {
            let item_a = Container::new()
                .key("a")
                .size((100.logical_px(), 40.logical_px()))
                .fill(Color::BLUE)
                .cursor(CursorShape::Pointer)
                .on_hover(Msg::HoverA)
                .on_leave(Msg::LeaveA);
            let item_b = Container::new()
                .key("b")
                .size((100.logical_px(), 40.logical_px()))
                .fill(Color::GREEN)
                .cursor(CursorShape::Text)
                .on_hover(Msg::HoverB)
                .on_leave(Msg::LeaveB);
            let list = if state.swapped {
                column().child(item_b).child(item_a)
            } else {
                column().child(item_a).child(item_b)
            };
            let mut surfaces = Surfaces::new();
            surfaces.push(
                Surface::overlay("bar", Output::Primary)
                    .size((200.logical_px(), 120.logical_px()))
                    .child(list),
            );
            surfaces
        }
    }

    let mut rt = HeadlessRuntime::<App>::new(
        Capabilities::from_compile_features(),
        vec![OutputInfo::default()],
    )
    .unwrap();
    rt.step().unwrap();

    assert!(rt.pointer_move_surface_point("bar", 20.0, 20.0));
    rt.step().unwrap();
    assert_eq!(rt.state().events, vec!["hover_a"]);
    assert_eq!(
        rt.surface_cursor_at("bar", 20.0, 20.0),
        Some(CursorShape::Pointer)
    );

    // Swap order under a stationary pointer (both nodes stay mounted).
    rt.enqueue(Msg::Swap);
    rt.step().unwrap();
    assert_eq!(rt.state().events, vec!["hover_a", "leave_a", "hover_b"]);
    assert_eq!(
        rt.surface_cursor_at("bar", 20.0, 20.0),
        Some(CursorShape::Text)
    );
}

#[test]
fn hover_toggle_overlay_under_stationary_pointer_does_not_oscillate() {
    #[derive(Default)]
    struct State {
        show_overlay: bool,
        hover_a: usize,
        leave_a: usize,
        hover_overlay: usize,
        leave_overlay: usize,
    }

    #[derive(Clone)]
    enum Msg {
        HoverA,
        LeaveA,
        HoverOverlay,
        LeaveOverlay,
    }

    struct App;

    impl Application for App {
        type State = State;
        type Message = Msg;

        fn init(_ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            Ok(State::default())
        }

        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            _ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                Msg::HoverA => {
                    state.hover_a += 1;
                    state.show_overlay = true;
                }
                Msg::LeaveA => {
                    state.leave_a += 1;
                    state.show_overlay = false;
                }
                Msg::HoverOverlay => state.hover_overlay += 1,
                Msg::LeaveOverlay => state.leave_overlay += 1,
            }
            Ok(())
        }

        fn view(state: &Self::State) -> Surfaces<Self::Message> {
            let mut root = stack().child(
                Container::new()
                    .key("btn-a")
                    .size((100.logical_px(), 40.logical_px()))
                    .fill(Color::BLUE)
                    .on_hover(Msg::HoverA)
                    .on_leave(Msg::LeaveA),
            );
            if state.show_overlay {
                root = root.child(
                    Container::new()
                        .key("blocking-overlay")
                        .size((100.logical_px(), 40.logical_px()))
                        .fill(Color::RED)
                        .on_hover(Msg::HoverOverlay)
                        .on_leave(Msg::LeaveOverlay),
                );
            }
            let mut surfaces = Surfaces::new();
            surfaces.push(
                Surface::overlay("bar", Output::Primary)
                    .size((200.logical_px(), 60.logical_px()))
                    .child(root),
            );
            surfaces
        }
    }

    let mut rt = HeadlessRuntime::<App>::new(
        Capabilities::from_compile_features(),
        vec![OutputInfo::default()],
    )
    .unwrap();
    rt.step().unwrap();

    // Pointer hovers A -> mounts interactive overlay over A -> stationary check runs at most once
    // in this turn, so `hover_a` must NOT oscillate back and forth within the same `step()`.
    assert!(rt.pointer_move_surface_point("bar", 20.0, 20.0));
    rt.step().unwrap();
    assert_eq!(rt.state().hover_a, 1);
    assert_eq!(rt.state().leave_a, 1);
    assert_eq!(rt.state().hover_overlay, 1);
    assert_eq!(rt.state().leave_overlay, 1);
}

#[test]
fn retained_transition_shifting_node_under_stationary_pointer_updates_hover() {
    #[derive(Default)]
    struct State {
        shifted: bool,
        events: Vec<&'static str>,
    }

    #[derive(Clone)]
    enum Msg {
        ShiftAway,
        Hover,
        Leave,
    }

    struct App;

    impl Application for App {
        type State = State;
        type Message = Msg;

        fn init(_ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            Ok(State::default())
        }

        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            _ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                Msg::ShiftAway => state.shifted = true,
                Msg::Hover => state.events.push("hover"),
                Msg::Leave => state.events.push("leave"),
            }
            Ok(())
        }

        fn view(state: &Self::State) -> Surfaces<Self::Message> {
            let tx = if state.shifted { 200.0 } else { 0.0 };
            let mut surfaces = Surfaces::new();
            surfaces.push(
                Surface::overlay("bar", Output::Primary)
                    .size((400.logical_px(), 60.logical_px()))
                    .child(
                        Container::new()
                            .key("slider")
                            .size((80.logical_px(), 40.logical_px()))
                            .fill(Color::BLUE)
                            .transform(
                                Transform::default().translate(tx.logical_px(), 0.logical_px()),
                            )
                            .transition_transform(TransitionSpec::tween(
                                Duration::from_millis(200),
                                Easing::Linear,
                            ))
                            .on_hover(Msg::Hover)
                            .on_leave(Msg::Leave),
                    ),
            );
            surfaces
        }
    }

    let mut rt = HeadlessRuntime::<App>::new(
        Capabilities::from_compile_features(),
        vec![OutputInfo::default()],
    )
    .unwrap();
    rt.step().unwrap();

    assert!(rt.pointer_move_surface_point("bar", 20.0, 20.0));
    rt.step().unwrap();
    assert_eq!(rt.state().events, vec!["hover"]);

    // Trigger transform transition; at t = 0 the node is still at x = 0 so still hovered.
    rt.enqueue(Msg::ShiftAway);
    rt.step().unwrap();
    assert_eq!(rt.state().events, vec!["hover"]);

    // Advance the retained transition past halfway (x = 120 > 20) without moving the pointer.
    assert!(rt.advance_animations(Duration::from_millis(120)).unwrap());
    rt.advance(Duration::ZERO).unwrap();
    assert_eq!(rt.state().events, vec!["hover", "leave"]);
}

#[test]
fn memo_skipped_surface_preserves_hover_without_spurious_events() {
    #[derive(Default)]
    struct State {
        unrelated_tick: usize,
        memo_ver: u32,
        hovers: usize,
        leaves: usize,
    }

    #[derive(Clone)]
    enum Msg {
        Tick,
        Hover,
        Leave,
    }

    struct App;

    impl Application for App {
        type State = State;
        type Message = Msg;

        fn init(_ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            Ok(State::default())
        }

        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            _ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                Msg::Tick => state.unrelated_tick += 1,
                Msg::Hover => state.hovers += 1,
                Msg::Leave => state.leaves += 1,
            }
            Ok(())
        }

        fn view(state: &Self::State) -> Surfaces<Self::Message> {
            let mut surfaces = Surfaces::new();
            surfaces.push(Surface::memo("memo-bar", &state.memo_ver, |_| {
                Surface::overlay("memo-bar", Output::Primary)
                    .size((200.logical_px(), 60.logical_px()))
                    .child(
                        Container::new()
                            .key("btn")
                            .size((100.logical_px(), 40.logical_px()))
                            .fill(Color::BLUE)
                            .on_hover(Msg::Hover)
                            .on_leave(Msg::Leave),
                    )
            }));
            surfaces
        }
    }

    let mut rt = HeadlessRuntime::<App>::new(
        Capabilities::from_compile_features(),
        vec![OutputInfo::default()],
    )
    .unwrap();
    rt.step().unwrap();

    assert!(rt.pointer_move_surface_point("memo-bar", 20.0, 20.0));
    rt.step().unwrap();
    assert_eq!(rt.state().hovers, 1);
    assert_eq!(rt.state().leaves, 0);

    // Unrelated ticks skip the memo surface cleanly with zero spurious hover/leave transitions.
    for _ in 0..3 {
        rt.enqueue(Msg::Tick);
        rt.step().unwrap();
    }
    assert_eq!(rt.state().unrelated_tick, 3);
    assert_eq!(rt.state().hovers, 1);
    assert_eq!(rt.state().leaves, 0);

    // Leaving afterward still fires `on_leave` cleanly once.
    assert!(rt.pointer_leave_surface("memo-bar"));
    rt.step().unwrap();
    assert_eq!(rt.state().leaves, 1);
}

# Architecture

`waywi` is structured as a single crate running a Model-View-Update (MVU) event loop over `calloop` and `smithay-client-toolkit`, sharing Wayland-independent runtime state between `LoopRuntime` and `HeadlessRuntime` through `CoreEngine<M>`.

## Runtime Loop

```text
Wayland / Calloop / Timers / System Samplers / IPC / D-Bus
                            |
                            v
     Application::update(&mut state, msg, &mut EffectCtx<M>)
                            |
            +---------------+---------------+
            |                               |
            v                               v
  FrameArenaPool Scope            MemoScope + Reconciler
  Application::subscriptions      Application::view
            |                               |
            v                               v
  BroadcastSlot / Workers         Keyed Diff & Scale-Aware Layout
                                            |
                                            v
                                  ActiveRenderer (Shared TextEngine)
                                  Software / GPU Render + Commit
```

## Module Layout

Submodules follow the `<name>.rs` + `<name>/` convention (no `mod.rs`) organized as a strictly-acyclic layered DAG (Layer 0 primitives -> Layer 1 value/spec/input types -> Layer 2 render/reconcile/text/asset -> Layer 3 system/wayland/audio/dbus/accessibility -> Layer 4 `app` runtime):

- `src/sync.rs`, `src/memory.rs`, `src/display.rs`, `src/error.rs`, `src/capabilities.rs`: Layer 0 shared OS primitives (`EventFd`, lazy self-terminating `ThreadReaper` for non-blocking worker unsubscribe), `MemoryConfig`/`GpuMemoryPolicy`, `OutputInfo`/`RetainedSurfaceKey`, typed errors, and capability bitset.
- `src/app.rs`, `src/app/`: `Application`, `App`, `CoreEngine<M>`, deterministic `HeadlessRuntime`, `subscription_mgr` (lazy `BroadcastSlot`), and phased `event_loop` (`sources`, `wayland_dispatch`, `present`).
- `src/arena.rs`, `src/arena/`: `FrameArenaPool` double-buffered `bumpalo` slabs with configurable retain caps, `FrameVec`, 16-byte `FrameSharedFn` (ZST fast path + `Rc<F>` for capturing closures), and `hash_typed_key`.
- `src/animation.rs`, `src/animation/`: pure-mechanism VSync animation engine split into focused submodules (`easing`, `lerp`, `spring`, `transition`, `tween`, `motion`, `animated`, `frames`), providing `Motion<T>`, `Animated<T>`, `Keyframes<T>`, `TransitionSpec`, `PresenceTransition`, `ExitLayout`, `MotionPreference`, and `Animation::frames`.
- `src/surface.rs`, `src/surface/`: `SurfaceSpec` (`spec`), `Surface` builders (`panel`, `floating`, `overlay`, `window`, `popup`, `session_lock`, `memo`), `WindowDecoration`, `BufferRetention`, and `Surfaces`.
- `src/reconcile.rs`, `src/reconcile/`: explicit 3-pass retained reconciler sharing a pooled `PassOutput` (`pass`) across `tree` (Pass 1 pure zero-geometry diff with zero-alloc in-place fast path & ghost enter/exit lifecycle) -> `layout/{stack,flex,grid}` (Pass 2 pure layout with node-resident `NodeLayoutCache` & pooled `LayoutScratch`, including wrapping `align_content`) -> `compose` (Pass 3 world affines, dirty-rect comparison, FLIP offsets, & epsilon-guarded `on_layout`), per-surface runtime `focus` ring (with AccessKit and focus-driven IME synchronization), generational `NodeIdAllocator`, and `AnimationTickScope` in-place sprite & transition ticking.
- `src/render.rs`, `src/render/`: `ActiveRenderer` (owning the single shared `TextEngine`), `RenderBackend` trait, `Element<M>`, unified `Container<M>` (`BoxStyle` with multi-shadow & per-side `BorderSides`, `Oklab`), `Canvas` (`Painter` with `StrokeStyle`, `PathBuilder::arc`, `clip_rect`/`clip_path`/`save`/`restore`), `MemoStore`, `software` (`tiny-skia`), and optional `gpu` (`femtovg` + `wgpu`) with full rendering parity.
- `src/geometry.rs`, `src/geometry/`: `LogicalPx`, `BufferPx`, `Percent`, `ScaleFactor`, `Size`, `Edges`, `Position`, `ElementAnchor`, `Transform`, `Affine2D`, `Bounds`, `BufferRect`, and Layer 0 `layout` (`Axis`, `Align`, `Justify`, `Track`, `GridLayout`, `Layout`).
- `src/input.rs`, `src/input/`: `ElementKey`, `NodeId`, `Key`, `Modifiers`, pointer/scroll/touch/gesture/tablet/relative-pointer events, `ElementProps` + lazily-boxed `ColdProps`, `CursorShape`, `DndEvent`/`DndAction`, `PointerConstraintMode`, `VirtualKeyState`, `KeyboardLayout`, Wayland IME (`ime`), accessible metadata (`a11y`), headless controllers (`TextInputState`, `ScrollState`, `SliderState`, `ListSelectionState`, `FocusState`), and descending-order early-exit inverse-affine `hit_test`.
- `src/text.rs`, `src/text/`: `SharedStr`, `Font`, `Text`, and shared `TextEngine` (`cosmic-text` + `fontdb`) with direct `SwashCache::get_image` blitting, configurable cache limits, Fontconfig toggle, and O(1)-checked automatic fallback-font reclamation.
- `src/asset.rs`, `src/asset/`, `src/image.rs`, `src/sprite.rs`: content-addressed `AssetCache` (`Disk`, `CompressedBytes`, `StaticBytes`, `RawPixels`), PNG/SVG/GIF/WebP/JPEG decoders with in-place premultiplication, `Image`, and `Sprite` / `SpriteSheet`.
- `src/effect.rs`, `src/effect/`: typed `EffectCtx<'a, M>` imperative effect boundary, `AsyncAssetWorker` (handling both `load_image_async` and non-blocking `ReclaimAfterPresent` re-decode on live Wayland), and bounded panic-safe lazy `AsyncTaskWorker` (`spawn_blocking` & off-thread screencopy pixel conversion).
- `src/timer.rs`, `src/subscription.rs`: O(1) suspend-safe keyed `Timer` specs and boxed `Subscription` / `Subscriptions`.
- `src/wayland_ext.rs`: feature-gated public cross-compositor Wayland desktop extension types (`SessionLock`, `ScreencopyFrame`/`ScreencopyTarget`, `ForeignToplevel`, `ExtWorkspace`, `GammaRamp`, `OutputColorInfo`).
- `src/wayland.rs`, `src/wayland/`: SCTK delegates with per-seat multi-seat tracking, `SurfaceShmPool` (bounded pending damage & growth headroom), unified non-blocking `calloop` `PipeIoTracker` (`pipe_io`) shared by `clipboard` and `dnd`, layer-shell, xdg-shell, xdg-activation, xdg-decoration, output, seat, idle-notify, idle-inhibit, IME (`zwp_text_input_v3`), pointer-gestures, tablet-v2, cursor-shape, session-lock, screencopy (off-thread RGBA/transform decode via `RawScreencopyBuffer`), foreign-toplevel, ext-workspace, virtual-keyboard, pointer-constraints/relative-pointer, background-effect, toplevel-icon, gamma-control, and color-management protocols.
- `src/system.rs`, `src/system/`: Linux `/proc` and `/sys` telemetry (`sysfs`, `cpu`, `memory`, `time`, `gpu`, `disk`, `network`, `hardware`, `os`, `privacy`, `units`), generic zero-thread `inotify` `FileWatch` (`watch`), separated into pure `SystemProviders`, typed `SystemSamplers<M>`, and lazy single-thread `SystemSamplerWorker` (`sampler_worker`).
- `src/desktop.rs`, `src/desktop/`: XDG `.desktop` parser (including `MimeType=` & `DBusActivatable`), `uri` (RFC 8089 `file://` URI & RFC 2483 `text/uri-list`), `mime` (`MimeApps` `mimeapps.list` + Shared MIME-info `MimeGlobs` `globs2`), `trash` (Freedesktop Trash v1.0), `thumbnails` (Thumbnail Managing Standard v0.9+ MD5 cache lookup & PNG `Thumb::MTime` validation), launcher filtering/search, shared `eventfd` + `pidfd_open` child reaper, `LaunchOptions`/`SpawnOptions`, `XdgBaseDirs`, `XdgUserDirs`, and bounded LRU `XdgIconLookup`.
- `src/accessibility.rs`, `src/accessibility/`: `accesskit_unix` bridge (synced only while a screen reader is active, with `AccessibleRole` re-exported from `input::a11y`).
- `src/audio.rs`, `src/audio/`: mixer `AudioClient` (including `move_stream`, automatic reconnect across PipeWire/PulseAudio/ALSA, and non-blocking unsubscribe), on-demand single-thread `Audio::capture` stream (`capture` with non-blocking PipeWire->PulseAudio->ALSA probing, VU/PCM), path-cached sound decoding/themes/presets (`sound`), polyphonic `AudioPlayer` with non-blocking off-thread playback/driver init & evicted-sound re-decode and LRU cache limits, and `Audio` subscriptions (`types`).
- `src/compositor.rs`, `src/dbus.rs` (including modular `src/dbus/polkit/{types,authority,helper,agent}.rs`, `src/dbus/portal/{types,request,settings,dialogs,screencast,memory_monitor}.rs`, `src/dbus/network/{nm,iwd,networkd}`, `src/dbus/file_manager.rs`, 8 isolated lazy `DbusActionLane` workers separating fast `Desktop` UI/cancellations from `Portal` dialogs, privileged `System` transactions, and `Iwd` radio ops, plus shared RAII `DbusDropCallGuard` cleanup and timeout-bounded `*_blocking` queries), `src/control.rs`, `src/clipboard.rs` (privacy-aware Wayland clipboard subscriptions and outbound secret hints), `src/idle.rs`: feature-gated desktop and system integrations (with `compositor::hyprland`, persistent auto-reconnecting `compositor::sway`, and shared non-blocking `stream_worker`).

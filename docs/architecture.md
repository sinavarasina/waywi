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

- `src/sync.rs`, `src/memory.rs`, `src/display.rs`, `src/error.rs`, `src/capabilities.rs`: Layer 0 shared OS primitives (`EventFd`), `MemoryConfig`/`GpuMemoryPolicy`, `OutputInfo`/`RetainedSurfaceKey`, typed errors, and capability bitset.
- `src/app.rs`, `src/app/`: `Application`, `App`, `CoreEngine<M>`, deterministic `HeadlessRuntime`, `subscription_mgr` (lazy `BroadcastSlot`), and phased `event_loop` (`sources`, `wayland_dispatch`, `present`).
- `src/arena.rs`, `src/arena/`: `FrameArenaPool` double-buffered `bumpalo` slabs with configurable retain caps, `FrameVec`, 16-byte `FrameSharedFn` (ZST fast path + `Rc<F>` for capturing closures), and `hash_typed_key`.
- `src/animation.rs`: pure-mechanism VSync animation primitives (`Easing`, `Lerp`, `SpringConfig`, `Spring`, `Tween`, `Animated`, `TransitionSpec`, `Animation::frames`).
- `src/surface.rs`, `src/surface/`: `SurfaceSpec` (`spec`), `Surface` builders (`panel`, `floating`, `overlay`, `window`, `popup`, `session_lock`, `memo`), `WindowDecoration`, `BufferRetention`, and `Surfaces`.
- `src/reconcile.rs`, `src/reconcile/`: `Reconciler`, output expansion, generational `NodeIdAllocator`, linear-time `IntrinsicCache` scale-aware layout pass, `AnimationTickScope` in-place sprite and retained-transition ticking, and dirty-rect tracking.
- `src/render.rs`, `src/render/`: `ActiveRenderer` (owning the single shared `TextEngine`), `RenderBackend` trait, `Element<M>`, primitives (`Rect`, `Row`, `Column`, `Group`, `Clip`), `Canvas`, `MemoStore` (supporting nested memo scopes), `software` (`tiny-skia` with cached rounded/rotated clip masks), and optional `gpu` (`femtovg` + `wgpu` with `GpuMemoryPolicy` -> `wgpu::MemoryHints`, LRU canvas cache, and zero-copy texture upload).
- `src/geometry.rs`, `src/geometry/`: `LogicalPx`, `BufferPx`, `Percent`, `ScaleFactor`, `Size`, `Position`, `ElementAnchor`, `Transform`, `Affine2D`, `Bounds`, and `BufferRect`.
- `src/input.rs`, `src/input/`: `ElementKey`, `NodeId`, `Key`, `Modifiers`, pointer/scroll/touch/gesture/tablet/relative-pointer events, `CursorShape`, `DndEvent`/`DndAction`, `PointerConstraintMode`, `VirtualKeyState`, `KeyboardLayout`, Wayland IME config/events (`ime`), accessible metadata (`a11y`), headless `TextInputState` / `ScrollState`, and descending-order early-exit inverse-affine `hit_test`.
- `src/text.rs`, `src/text/`: `SharedStr`, `Font`, `Text`, and shared `TextEngine` (`cosmic-text` + `fontdb`) with direct `SwashCache::get_image` blitting, configurable cache limits, Fontconfig toggle, and O(1)-checked automatic fallback-font reclamation.
- `src/asset.rs`, `src/asset/`, `src/image.rs`, `src/sprite.rs`: content-addressed `AssetCache` (`Disk`, `CompressedBytes`, `StaticBytes`, `RawPixels`), PNG/SVG/GIF/WebP/JPEG decoders with in-place premultiplication, `Image`, and `Sprite` / `SpriteSheet`.
- `src/effect.rs`, `src/effect/`: typed `EffectCtx<'a, M>` imperative effect boundary, `AsyncAssetWorker`, and bounded panic-safe lazy `AsyncTaskWorker` (`spawn_blocking`).
- `src/timer.rs`, `src/subscription.rs`: O(1) suspend-safe keyed `Timer` specs and boxed `Subscription` / `Subscriptions`.
- `src/wayland_ext.rs`: feature-gated public cross-compositor Wayland desktop extension types (`SessionLock`, `ScreencopyFrame`/`ScreencopyTarget`, `ForeignToplevel`, `ExtWorkspace`, `GammaRamp`, `OutputColorInfo`).
- `src/wayland.rs`, `src/wayland/`: SCTK delegates with per-seat multi-seat tracking, `SurfaceShmPool` (bounded pending damage & growth headroom), unified non-blocking `calloop` `PipeIoTracker` (`pipe_io`) shared by `clipboard` and `dnd`, layer-shell, xdg-shell, xdg-activation, xdg-decoration, output, seat, idle-notify, idle-inhibit, IME (`zwp_text_input_v3`), pointer-gestures, tablet-v2, cursor-shape, session-lock, screencopy, foreign-toplevel, ext-workspace, virtual-keyboard, pointer-constraints/relative-pointer, background-effect, toplevel-icon, gamma-control, and color-management protocols.
- `src/system.rs`, `src/system/`: Linux `/proc` and `/sys` telemetry (`sysfs`, `cpu`, `memory`, `time`, `gpu`, `disk`, `network`, `hardware`, `os`, `privacy`, `units`), generic zero-thread `inotify` `FileWatch` (`watch`), separated into pure `SystemProviders` and typed `SystemSamplers<M>`.
- `src/desktop.rs`, `src/desktop/`: XDG `.desktop` parser, launcher filtering/search, shared `eventfd` + `pidfd_open` child reaper, `LaunchOptions`/`SpawnOptions`, `XdgBaseDirs`, `XdgUserDirs`, and bounded LRU `XdgIconLookup`.
- `src/accessibility.rs`, `src/accessibility/`: `accesskit_unix` bridge (synced only while a screen reader is active, with `AccessibleRole` re-exported from `input::a11y`).
- `src/audio.rs`, `src/audio/`: mixer `AudioClient` (including `move_stream` and automatic reconnect across PipeWire/PulseAudio/ALSA), on-demand `Audio::capture` stream (`capture` with VU/PCM), path-cached sound decoding/themes/presets (`sound`), polyphonic `AudioPlayer` with LRU cache limits, and `Audio` subscriptions (`types`).
- `src/compositor.rs`, `src/dbus.rs` (including modular `src/dbus/polkit/{types,authority,helper,agent}.rs`), `src/control.rs`, `src/clipboard.rs` (privacy-aware Wayland clipboard subscriptions and outbound secret hints), `src/idle.rs`: feature-gated desktop and system integrations (with `compositor::hyprland`, persistent auto-reconnecting `compositor::sway`, and shared non-blocking `stream_worker`).

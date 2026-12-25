# Performance & Benchmarks

WayWi minimizes idle wakeups, steady-state allocations, and pixel writes across frames, and lets each application configure buffer retention and cache limits via `MemoryConfig` and `EffectCtx::trim_memory()`.

## Memory Configuration

| Preset | Best For | Buffer / Asset Retention | Cache Budgets |
|---|---|---|---|
| `MemoryConfig::balanced()` *(default)* | Panels, bars, OSDs, interactive popups | `Retain` / `KeepDecoded` | 256 text buffers (32 mapped font files), 512 KiB scratch, 8 MiB canvas/sound, 32 MiB GPU (`MemoryUsage`), D-Bus cache on + idle disconnect on |
| `MemoryConfig::low_memory()` | Static wallpapers, minimal bars, low-RAM systems | `ReleaseAfterCommit` / `ReclaimAfterPresent` | 64 text buffers (16 mapped font files), 64 KiB scratch, 2 MiB canvas/sound, 8 MiB GPU (`Minimal`), D-Bus snapshot cache off |
| `MemoryConfig::high_throughput()` | Rapidly animated dashboards, high-churn launchers | `Retain` / `KeepDecoded` | 1024 text buffers (64 mapped font files), 2 MiB scratch, 32 MiB canvas/sound, 64 MiB GPU (`Performance`), persistent D-Bus connections |

### Preset Drawbacks

- **`MemoryConfig::balanced()`**: keeps SHM buffers and decoded images resident with moderate cache limits, uses `GpuMemoryPolicy::MemoryUsage` (8–64 MiB Vulkan sub-allocator blocks instead of `wgpu`'s 128–256 MiB default), and automatically reclaims mmapped fallback fonts if a missing Unicode codepoint exceeds 32 mapped font files. For static full-screen surfaces (such as wallpapers), this retains more RAM than needed unless you opt into `BufferRetention::ReleaseAfterCommit` and `AssetRetention::ReclaimAfterPresent` per surface/asset.
- **`MemoryConfig::low_memory()`**: minimizes resident memory by releasing idle SHM buffers after commit, reclaiming decoded image pixels after presentation, shrinking caches sooner, capping mapped fallback font files at 16, using `GpuMemoryPolicy::Minimal` (4–16 MiB Vulkan blocks), and disabling D-Bus snapshot caching. The drawback is higher CPU and I/O overhead when surfaces redraw or resize frequently (images must re-decode, SHM pools re-allocate, text and canvas entries evict earlier, and D-Bus `cached_snapshot()` helpers return `None`).
- **`MemoryConfig::high_throughput()`**: keeps larger arenas, caches, `GpuMemoryPolicy::Performance` (128–256 MiB Vulkan blocks), and persistent D-Bus connections to avoid repeated allocations, re-shaping, and re-decoding during heavy updates. The drawback is a noticeably larger baseline RAM and VRAM footprint even while idle, until `ctx.trim_memory()` is called.

Individual limits can be overridden via builder methods on `MemoryConfig` (for example, `.load_system_fonts(false)` for icon-only tools that do not need Fontconfig, `.text_max_mapped_font_files(n)` to tune or disable automatic fallback-font reclamation, or `.gpu_memory_policy(...)` for Vulkan sub-allocator block sizes). Calling `ctx.trim_memory()` immediately trims reclaimable image pixels, rebuilds `TextEngine`'s `FontSystem` from the unmapped metadata database (releasing mmapped font files), clears renderer text/canvas/GPU/scratch caches (polling the GPU device), trims excess `FrameArenaPool` slab capacity, `MemoStore` slack, system/D-Bus caches, sound cache, and releases idle/oversized `wl_shm` pools.

## Cost Model

- **Scoped view arenas (`FrameArenaPool`)**: `view` and `subscriptions` run inside alternating `bumpalo::Bump` slabs reset once per dirty sync and auto-shrunk if a spike exceeds `arena_max_retain_bytes`. `FrameSharedFn` is compact (16 bytes), using a zero-storage fast path for ZST closures (`fn(A) -> M` enum tuple constructors) and `Rc<F>` for capturing closures so memoized trees never pin bump slabs across frames.
- **Compact elements, 5-column SoA `NodeArena<M>`, & zero-alloc steady-state diff/layout**: `CommonProps<M>` stores hot layout/paint fields inline and lazily boxes cold handlers/a11y/focus/transitions in `Option<Box<ColdProps<M>>>`. `SharedStr` stores `&'static str`, up to 22 UTF-8 bytes inline, or `Arc<str>`. Retained UI nodes live in a flat 5-column Structure-of-Arrays generational `NodeArena<M>` (`tree`, `geometry`, `layout`, `visuals`, `cold`) with `u32` generational `NodeId` handles (zero `Rc`/`RefCell` cycles, cache-local layout and hit-test passes). The 3-pass `Diff -> Layout -> Compose` reconciler updates matching sibling lists in-place with zero `Vec`/`HashMap` allocations, caches intrinsic measurements directly inside each retained node (`NodeLayoutCache`, invalidated only when layout-affecting props change), and reuses pooled `LayoutScratch` & `seen_keys_scratch` buffers—achieving **0 heap allocations (0 B)** on steady-state idle/no-op frames.

### Transition Cost Model

| Transition Category | Properties | Per-Frame Cost | Idle Wakeups After Settle |
|---|---|---|---|
| **Paint / Compose-only** | `opacity`, `transform`, `fill`, `corner_radius`, `border`, `shadow`, FLIP `layout`, `.enter`/`.exit` (`OutOfFlow`) | **0 layout passes**; updates retained visual/affine & dirty rects only | **0** |
| **Layout-affecting** | `size` (`Px`, `Percent`, `Fill`, `Auto`), `.exit` (`InFlow` final prune) | **At most 1 layout + compose pass** per VSync frame while active; `NodeLayoutCache` automatically resumes on settle | **0** |

> Note: `Color` interpolation defaults to perceptually uniform Oklab (premultiplied alpha with a 256-entry sRGB->linear LUT) to prevent muddy sRGB midpoints; use `Color::lerp_srgb` when raw sRGB channel mixing is explicitly desired.
- **Nested subtree memoization**: `Surface::memo` and `Element::memo` skip subtree construction and tree diffing when dependency keys match the prior frame, relocating cached subtrees automatically when ancestor/sibling sizes shift and preserving nested child memo entries across `MemoStore::prune_stale()`.
- **Dirty damage, fast software/GPU rasterization, and shared `TextEngine`**: Only changed retained nodes mark dirty `BufferRect` regions (`wl_surface.damage_buffer`). `SoftwareRenderer` caches rounded/rotated `tiny_skia::Mask` clips per tile (skipping per-image box masks when `ImageFit::Cover`/`Original` stays within `local_rect`), pre-rasterizes uncached `Canvas` elements once per frame, uses `div255` and opaque fast-path blitting, and applies 60-frame scratch-buffer shrink hysteresis. `GpuRenderer` uploads textures zero-copy via `femtovg::rgb::FromSlice::as_rgba`, reuses a single text scratch buffer, caps cached canvases with LRU eviction (`256`), uses `Bgra8Unorm` zero-swizzle offscreen readback, clips clipping `Container` nodes and overflowing `Canvas` ops via `femtovg::Canvas::clip_path` (with analytical shader fast-paths and O(N) bounds-check skip when `Canvas` ops do not overflow), crops `ImageFit::Cover`/`Original` directly in local quad geometry (avoiding scissor/clip state churn), and samples `ImageFilter::Nearest` sprite sheets directly from the single atlas via UV sub-rects. `TextEngine` blits glyphs directly from `SwashCache::get_image` (row-wise) with fast optical ink bounds, single-lookup shaping, and O(1) steady-state fallback-font checks. Sprite animation ticks update `PaintPayload::Image` `SourceRect` in-place without rebuilding command or hit-test lists.
- **Non-blocking event-driven background workers & low-allocation platform I/O**: All subscribed I/O system samplers (`System::{cpu, memory, gpu, disk, network, battery, sensors, uptime, brightness}`) execute on a single lazy off-thread `SystemSamplerWorker` with completion-relative anti-overlap scheduling and latest-only coalescing (0 threads when unsubscribed; `Time` and `Privacy` remain O(1) inline); mid-run worker unsubscribes across D-Bus, compositor streams, privacy, DDC, audio mixer, and audio capture retire handles via a shared lazy self-terminating `ThreadReaper` so unsubscribing never blocks the UI thread (while app shutdown still drains all threads cleanly). `AudioPlayer` initializes output drivers and re-decodes evicted sounds off-thread via a lazy playback dispatcher; `Audio::capture` probes `PipeWire -> PulseAudio -> ALSA` inside one background thread; `screencopy` offloads SHM pixel format/transform conversion onto `AsyncTaskWorker`; and live Wayland `AssetRetention::ReclaimAfterPresent` re-decodes evicted assets asynchronously on `AsyncAssetWorker` (deferring surface present until ready to avoid blank flicker). D-Bus `TrayWorker` uses targeted match rules; `ServiceWatchWorker` coalesces signal bursts; multi-object D-Bus snapshots use bounded concurrency; `AudioClient` uses lock-free `AtomicBool` pending checks and stops cleanly via `stop_if_idle()` when unsubscribed; `AudioPlayer` releases idle ALSA `PCM` handles and corks idle PipeWire/PulseAudio streams; `AccessibilityBridge` skips tree updates while no screen reader is active; `BroadcastSlot` initializes lazily and moves events without cloning for single subscribers; sysfs/procfs samplers reuse buffers and stack-read small numeric files (`[u8; 64]`); and `spawn_detached` uses a single shared `eventfd` + `pidfd_open` reaper thread with zero idle polling.
- **Lazy fonts, SHM, and reclaimable assets**: `cosmic-text` loads fallback fonts lazily; if an unknown Unicode codepoint triggers an exhaustive fallback scan past `text_max_mapped_font_files`, `TextEngine` automatically rebuilds `FontSystem` from the unmapped metadata database at the end of the frame (dropping all rejected `mmap`s while keeping `buffer_cache` and `swash_cache` warm). `wl_shm` pools double-buffer only under compositor backpressure, cap `pending_damage` at 16 rects (collapsing cleanly to a full redraw), add 25% growth headroom during active resizes, close `memfd`s without truncating, automatically replace oversized idle `memfd`s when a surface shrinks by >2× (>64 KiB), and release double-buffered/oversized idle `memfd`s on `ctx.trim_memory()`. Static assets loaded via `load_image_static` reuse `'static` bytes with zero heap copy when reclaimed.

## Benchmarks

Benchmark harnesses live in `crates/waywi/benches/` and run offline over `HeadlessRuntime`:

- [`crates/waywi/benches/render-primitives.rs`](../crates/waywi/benches/render-primitives.rs):
  - `render_50_rounded_rects_dirty_one`, `render_50_rounded_rects_memo_hit`
  - `render_1000_rounded_rects_dirty_one`, `render_1000_rounded_rects_memo_hit`
- [`crates/waywi/benches/event-dispatch.rs`](../crates/waywi/benches/event-dispatch.rs):
  - `mvu_dispatch_100_messages_zero_alloc_arena`
  - `hit_test_click_dispatch_32_targets`
  - `hit_test_click_dispatch_1000_targets`

### `v0.4.1` -> `v0.4.2` Measured Comparison (Same Host, Release Profile)

| Benchmark | `v0.4.1` | `v0.4.2` | Delta |
|---|---:|---:|---:|
| `mvu_dispatch_100_messages_zero_alloc_arena` | `428.78 µs` | `21.62 µs` | `-94.97%` |
| `hit_test_click_dispatch_32_targets` | `424.49 µs` | `18.51 µs` | `-95.70%` |
| `hit_test_click_dispatch_1000_targets` | `6.276 ms` | `509.34 µs` | `-92.03%` |
| `render_50_rounded_rects_dirty_one` | `1.263 ms` | `34.63 µs` | `-97.30%` |
| `render_50_rounded_rects_memo_hit` | `3.003 µs` | `2.961 µs` | `-3.11%` |
| `render_1000_rounded_rects_dirty_one` | `19.535 ms` | `319.12 µs` | `-98.32%` |
| `render_1000_rounded_rects_memo_hit` | `33.005 µs` | `32.078 µs` | `-3.27%` |

Run benchmarks or smoke-check benchmark compilation:

```bash
cargo bench -p waywi --all-features
cargo bench -p waywi --all-features -- --test
```

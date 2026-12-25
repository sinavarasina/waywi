# `waywi` Target Architecture

This document defines the target crate boundaries, strictly acyclic dependency graph, execution pipelines, and cross-boundary invariants for the refactored `waywi` workspace. All engineering rules referenced by ID (e.g., `MECH-01`, `ARCH-02`, `WAY-09`, `PROV-07`, `SEC-04`) are defined authoritatively in [`CODERULE.md`](../CODERULE.md).

> **Refactor Status**: `waywi` `0.4.x` is currently a single-crate repository transitioning to the flat Cargo workspace architecture specified below. Major crate-boundary, error, and runtime transitions are recorded under `docs/adr/` (`ARCH-06`, `LIFE-04`).

---

## 1. Architectural Philosophy & Execution Model

`waywi` provides strictly neutral **mechanisms, never policy** (`MECH-01`..`MECH-04`) driven by a **unidirectional Model-View-Update (MVU) pipeline** (`ARCH-04`):

```mermaid
flowchart TD
    Events["External Events (Wayland, Calloop FDs, Timers, Samplers, IPC, D-Bus, Audio)"] --> Update["Application::update(&mut state, msg, &mut EffectCtx)"]
    Update --> Subs["FrameArena Scope: Application::subscriptions(&state)"]
    Update --> View["FrameArena Scope: Application::view(&state)"]
    Subs --> Workers["SubscriptionManager / BroadcastSlot / Lazy Workers"]
    View --> Diff["Pass 1: Pure Tree Diff (generational NodeId, zero geometry)"]
    Diff --> Layout["Pass 2: Scale-Aware Layout (Stack, Flex/Wrap, Grid + NodeLayoutCache)"]
    Layout --> Compose["Pass 3: Compose (World Affines, Dirty Rects, FLIP, Deferred on_layout)"]
    Compose --> Render["RenderBackend (Shared TextEngine + Software or GPU)"]
    Render --> Commit["Atomic wl_surface.commit (VSync wl_surface.frame paced)"]
    Workers -. "calloop::ping / bounded slot" .-> Events
```

### Shared Core Over Dual Runtimes

All Wayland-independent runtime state (assets, reconciler, frame arena, memo store, timers, renderer, input hit-testing, and focus ring) lives in a shared runtime core driven identically by two outer hosts:

* **`WaylandRuntime`** — Live `calloop` + `smithay-client-toolkit` event loop orchestrating non-blocking FD sources, Wayland protocol reconciliation, background worker wakeups, AT-SPI2 syncing, and VSync presentation.
* **`HeadlessRuntime`** — Deterministic in-process driver with zero compositor dependency (`LIFE-02`), virtual clocks, and synthetic event/capability injection for unit tests, integration tests, property tests, and benchmarks.

---

## 2. Target Flat Workspace & Layered Dependency Graph (`ARCH-01`, `ARCH-02`)

Member crates live flat under `crates/<crate-name>/` behind a thin public facade, following flat module files (`foo.rs` + `foo/bar.rs`, zero `mod.rs` under library/binary sources per `ARCH-07`).

```mermaid
flowchart TB
    Facade["Public Facade: waywi (thin re-exports & curated prelude)"]
    Runtime["Layer 4 — Runtime & Effects: waywi-runtime"]

    subgraph Layer3["Layer 3 — Parallel Platform & Provider Domains (Zero Peer Coupling)"]
        direction LR
        Wayland["waywi-wayland"]
        System["waywi-system"]
        Desktop["waywi-desktop"]
        Dbus["waywi-dbus"]
        Compositor["waywi-compositor"]
        Audio["waywi-audio"]
        Control["waywi-control"]
        A11y["waywi-accessibility"]
    end

    Render["Layer 2 — Text, Assets & Rendering: waywi-render"]
    Ui["Layer 1 — Headless Mechanisms, Specs & 3-Pass Reconciler: waywi-ui"]
    Core["Layer 0 — Core Primitives, Units, Errors, Arena & Sync: waywi-core"]

    Facade --> Runtime
    Facade --> Layer3
    Facade --> Render
    Facade --> Ui
    Facade --> Core

    Runtime --> Wayland
    Runtime --> System
    Runtime --> Desktop
    Runtime --> Dbus
    Runtime --> Compositor
    Runtime --> Audio
    Runtime --> Control
    Runtime --> A11y
    Runtime --> Render
    Runtime --> Ui
    Runtime --> Core

    Wayland --> Ui
    Wayland --> Core
    A11y --> Ui
    A11y --> Core

    System --> Core
    Desktop --> Core
    Dbus --> Core
    Compositor --> Core
    Audio --> Core
    Control --> Core

    Render --> Ui
    Render --> Core
    Ui --> Core
```

### Strict Dependency Invariants

1. **Strictly Acyclic & Downward (`ARCH-02`)**: Every crate depends only on strictly lower layers. No crate may import from a higher layer.
2. **Zero Peer Coupling in Layer 3**: Parallel platform/provider crates (`waywi-wayland`, `waywi-system`, `waywi-desktop`, `waywi-dbus`, `waywi-compositor`, `waywi-audio`, `waywi-control`, `waywi-accessibility`) never depend on one another.
   * Shared low-level concurrency/lifecycle primitives live in `waywi-core`.
   * Cross-domain workflows (e.g., sysfs-first backlight with `logind` D-Bus fallback, `XDG_ACTIVATION_TOKEN` launch handoff, or multi-source privacy aggregation across `/proc` + PipeWire + GeoClue2) are composed exclusively in `waywi-runtime` (Layer 4).
3. **Proc-Macro Containment (`SEC-03`)**: Heavy proc-macro dependencies (`serde`, `zbus` derives) stay isolated to crates that genuinely require them (`waywi-dbus`, `waywi-compositor`), keeping `waywi-core`, `waywi-ui`, `waywi-render`, and `waywi-wayland` fast to compile.
4. **No Catch-All Utility Crate (`ARCH-02`)**: `waywi-core` holds only cohesive foundational contracts and primitives; small 5–10 line domain helpers stay local to their owning crate.

---

## 3. Workspace Crate Responsibilities

| Layer | Crate | Ownership & Scope | Key Dependencies & Constraints |
|---|---|---|---|
| **0** | `crates/waywi-core` | Unit newtypes & geometry (`LogicalPx`, `BufferPx`, `Percent`, `ScaleFactor`, `Size`, `Edges`, `Bounds`, `BufferRect`, `Transform`, `Affine2D`, layout specs); compact structured `Error` + `ErrorKind`; `Capabilities`; `MemoryConfig` & retention policies; display/surface/output IDs; generational ID allocator; double-buffered frame arena & arena-safe shared closures; sync primitives (`ThreadReaper`, `AsyncStopSignal`, `AsyncReplySlot`, uniform `Mutex` poison helper, suspend-safe O(1) timer math); secret redaction/zeroization wrapper. | Pure Rust + minimal OS primitives (`bumpalo`, `bitflags`). **Zero FFI C libs**; core `unsafe` verified directly under Miri (`SAFE-07`). |
| **1** | `crates/waywi-ui` | Pure-mechanism headless controllers (`Animation`/`Motion`/`Spring`/`Tween`, `TextInputState`, `ScrollState`, `SliderState`, `ListSelectionState`, `FocusState`); input/event/IME/DnD/a11y descriptors; declarative `Element`/`Container`/`Canvas`/`Surface`/`Subscription`/`Timer` specs; `TextMeasurer` abstraction; **3-pass retained reconciler** (`Diff -> Layout -> Compose`), focus ring, presence/transition lifecycle, and `MemoStore`. | Depends only on `waywi-core`. Compiles and runs layout/reconcile/proptest suites headlessly in milliseconds without GPU, font, or Wayland deps. |
| **2** | `crates/waywi-render` | Pluggable `RenderBackend` trait; shared `TextEngine` (`cosmic-text` + `fontdb` with fallback-font mmap reclamation); content-addressed bounded `AssetCache` & feature-gated decoders (`png`, `jpeg`, `svg`, `gif`, `webp`) + `Sprite`/`SpriteSheet`; CPU software backend (`tiny-skia`) and optional GPU backend (`wgpu` + `femtovg`). | Feature-gated codecs & backends (`API-04`). No Wayland state machine ownership; GPU surface interop stays behind narrow raw-handle contracts (`API-02`). |
| **3** | `crates/waywi-wayland` | Wayland connection & SCTK delegates; multi-seat input tracking; anti-`SIGBUS` SHM pool (`SurfaceShmPool`); unified non-blocking `calloop` pipe I/O for clipboard & DnD; shell surfaces (`layer-shell`, `xdg-shell`, `xdg-popup`, `session-lock`); individually feature-gated Wayland extensions (`fractional-scale`, `clipboard`, `idle-notify`, `ime`, `input-method`, `pointer-gestures`, `tablet`, `cursor-shape`, `screencopy`, `foreign-toplevel`, `ext-workspace`, `idle-inhibit`, `virtual-keyboard`, `pointer-constraints`, `background-effect`, `toplevel-icon`, `gamma-control`, `color-management`). | `wayland-client`, `smithay-client-toolkit`, `calloop`, `xkbcommon`, optional `wayland-protocols*`. Never exposes raw Wayland proxies in `pub` APIs (`API-02`). |
| **3** | `crates/waywi-system` | Sans-IO Linux `/proc`, `/sys`, `efivars` telemetry parsers & readers (`cpu`, `memory`, `time`, `gpu`, `disk`, `network`, `hardware`/power/thermal/brightness/DDC-CI, `os`/boot/cgroup, `privacy` `/proc` scanner, unit formatters); zero-thread `inotify` `FileWatch`; lazy single-thread sampler worker. | Zero external telemetry subprocesses (`PROV-05`); virtual/network mount filtering (`PROV-06`); authoritative `sysfs` metadata (`MECH-03`). |
| **3** | `crates/waywi-desktop` | Pure XDG Base/User Dirs, `.desktop` entry parser & launcher search, RFC 8089/2483 URI & MIME databases, Freedesktop Trash v1.0, MD5 thumbnails, bounded LRU icon-theme resolver, and `CLOEXEC`-safe detached child spawner with shared `pidfd_open` + `eventfd` reaper. | Pure-parser / I/O split (`ARCH-05`); zero leaked FDs across `exec` (`SEC-05`). |
| **3** | `crates/waywi-dbus` | Shared async `zbus` connection/worker primitives, isolated action lanes (`SkipIfActive` vs. `ReplaceQueued`), deadline-bounded `*_blocking` queries, RAII `NoReplyExpected` teardown, interactive agents (`Polkit`, `BlueZ`, `NetworkManager`, `iwd`), XDG Portals, and domain D-Bus clients (`mpris`, `notifications`, `tray`, `upower`, `logind`, `systemd`, `udisks`, `fprint`, `secrets`, `sensors`, `global-shortcuts`, etc.). | `zbus`, `futures-lite`, `serde` confined here (`SEC-03`). Never exposes `zbus`/`zvariant` types publicly (`API-02`). |
| **3** | `crates/waywi-compositor` | Unified compositor adapter + Hyprland & persistent auto-reconnecting Sway IPC clients and shared `eventfd` + `poll(2)` stream worker. | `serde`, `serde_json` confined here (`SEC-03`). Pure protocol framing/parsing separated from Unix socket I/O (`ARCH-05`). |
| **3** | `crates/waywi-audio` | Backend-agnostic mixer (`PipeWire -> PulseAudio -> ALSA`), on-demand passive capture stream (VU/PCM), path/content-cached sound decoder (`WAV` + optional `rodio`), and non-blocking lazy polyphonic playback dispatcher. | RT-safe callbacks, passive monitor streams, native sample rates & dynamic quantums, idle cork/close (`PROV-07`). |
| **3** | `crates/waywi-control` | Non-blocking `calloop` Unix control socket and POSIX signal subscriptions (`SIGUSR1`/`SIGUSR2`). | `SO_PEERCRED` same-user verification, absolute runtime dir validation, `CLOEXEC`, hard input/reply/pending caps (`SEC-01`, `SEC-05`). |
| **3** | `crates/waywi-accessibility` | On-demand `accesskit_unix` AT-SPI2 tree publishing and action dispatch. | Zero tree-sync work while no screen reader is active (`MECH-04`). |
| **4** | `crates/waywi-runtime` | `Application` trait, imperative `EffectCtx` boundary, bounded async asset/task workers, `SubscriptionManager` (`BroadcastSlot`), `HeadlessRuntime`, and live `WaylandRuntime` coordinating all Layer 1–3 domains. | Wires cross-domain flows cleanly without Layer-3 peer coupling (`ARCH-02`). |
| **Facade** | `crates/waywi` *(or root crate)* | Thin SemVer-stable facade re-exporting public domain modules, feature flags (`API-04`), and a strictly curated `prelude` limited to core primitives and traits (`API-06`). | No implementation logic; enforces public API contract (`API-01`..`API-10`). |
| **Tooling** | `xtask` (`publish = false`) | Rust-based workspace verification, feature-matrix sweeps, Miri runner, and maintenance automation (`ARCH-06`). | Replaces brittle shell scripts. |

---

## 4. Cross-Boundary Invariants (`ARCH-06`)

### 4.1 Scene, Arena, & Memoization (`ARCH-03`, `ARCH-04`, `PERF-01`, `PERF-04`)
* `view(&state)` and `subscriptions(&state)` are pure functions executed inside double-buffered frame-arena slabs paired with explicit shrink thresholds.
* Retained scene trees use flat generational `NodeId` storage—never `Rc<RefCell<_>>` or `Arc<Mutex<_>>` (`ARCH-03`, enforced partially by `clippy::rc_mutex`).
* **Zero slab pinning**: Retained nodes and memoized subtrees must never hold pointers or capturing closures rooted inside a transient bump slab across frames.
* **Memo invalidation**: `MemoStore` invalidates cleanly on output hotplug, surface resize, scale factor transitions, and surface teardown, while preserving nested child memo dependencies across stale pruning.
* **Bounded feedback**: Layout-discovered callbacks (`on_layout`) and stationary-pointer hover re-evaluations emit deferred messages guarded by explicit per-frame iteration caps so layout/hover cycles can never oscillate infinitely (`ARCH-04`, `WAY-05`).

### 4.2 Public API & Error Architecture (`API-01`..`API-10`, `ERR-01`..`ERR-06`)
* Every library crate returns a compact structured error (`size_of::<Error>() <= 64`, boxed inner payload) with a `#[non_exhaustive]` `ErrorKind` and preserved `std::error::Error::source()` chain—never flattened opaque `String`s and never leaking third-party error types (`API-02`, `ERR-02`, `ERR-03`).
* All Cargo features are strictly additive and verified across `--no-default-features`, default, `--all-features`, and individual/partial feature combinations (`API-04`).
* Synchronous I/O functions carry `/// # Blocking`, synchronous D-Bus/IPC queries use `_blocking`, and every public thread-safe type carries compile-time `Send`/`Sync` assertions (`API-07`, `API-09`).
* Library crates depend only on the lightweight `tracing` facade (never `tracing-subscriber`), keep per-node render loops free of heavy formatting, and log once at the handling boundary (`ERR-06`).

### 4.3 Concurrency, Timers, & Zero-Idle Lifecycle (`MECH-04`, `WAY-01`, `CONC-01`..`CONC-04`)
* The Wayland/UI dispatch thread never performs blocking disk, network, D-Bus, audio-probe, or subprocess I/O; background workers wake the loop via `calloop::ping` or non-blocking FD sources.
* Every worker spawns lazily on subscription, uses bounded queues with explicit **skip-if-active** (idempotent scans/queries) vs. **replace-queued latest-wins** (continuous setters/sliders) semantics (`CONC-01`, `PROV-02`), and retires off-thread via `ThreadReaper` on mid-run unsubscribe (drained cleanly at process shutdown).
* Repeating timers advance across system suspend/resume jumps in $O(1)$ (`CONC-02`).
* Lock critical sections are short explicit scopes (never held across callbacks, tail expressions, or `.await`) and follow one uniform `PoisonError` policy via `waywi-core` (`CONC-03`).

### 4.4 Wayland Protocol, SHM, & GPU Teardown (`WAY-02`..`WAY-09`, `SAFE-04`, `SAFE-05`)
* Compositor-acknowledged protocol state is reconciled explicitly against desired surface state and committed atomically right before `wl_surface.commit`.
* Animations run strictly on `wl_surface.frame` callbacks and settle to zero wakeups; `configure`, scale changes, and output hotplug clear stalled `frame_pending` states so DPMS/occlusion transitions never stall presentation (`WAY-03`).
* Compositor `layer-surface::closed` tears down only that surface (and child popups) without requesting application exit; child popups are always destroyed before parent surfaces (`WAY-03`).
* Input focus/hover teardown emits pending `on_leave` / `on_blur` and resets pressed keys, repeat timers, and pointer/touch/tablet capture on `leave`, `cancel`, unmount, hide, disable, or surface disposal (`WAY-05`).
* Seat-exclusive protocols (`zwp_input_method_v2`) acquire per-seat objects strictly while subscribed and destroy them immediately on unsubscribe or seat removal (`WAY-06`).
* **Anti-`SIGBUS` & GPU/SHM isolation (`WAY-09`)**: Backing `memfd`s are never `ftruncate`-shrunk while the compositor may hold a mapping; buffer slots carry generation tags to reject stale `wl_buffer.release` events; surfaces bound to a GPU swapchain never fall back to `wl_shm`; GPU surface targets are always destroyed before their `wl_surface` (`// DROP ORDER MATTERS`, `SAFE-05`).

### 4.5 Providers, Audio, & Security (`PROV-01`..`PROV-07`, `SEC-01`..`SEC-05`)
* **Sans-IO split (`ARCH-05`)**: Pure `parse_*` functions are decoupled from `/proc`, `/sys`, `efivars`, XDG, IPC socket, and D-Bus I/O readers for fast deterministic tests and fuzzing (`LIFE-03`).
* **D-Bus hygiene (`PROV-01`..`PROV-04`)**: Active daemons are probed via `ListNames` without auto-activation; all blocking calls and cold bus connects have hard deadlines; worker teardown sends remote cleanup (`UnregisterAgent`, `Session.Close`, `Release`) with `NoReplyExpected`; interactive agents isolate connections or intercept raw `Cancel`/`Release` streams, watch `NameOwnerChanged`, resolve pending reply slots on every exit path, and emit official typed D-Bus wire error names.
* **RT-safe & passive audio (`PROV-07`)**: Zero heap allocations, blocking locks, or blocking I/O on RT audio callbacks; monitor/capture streams are passive (`node.passive = true` / `DONT_INHIBIT_AUTO_SUSPEND`), follow native sample rates and dynamic quantums, and playback sinks cork/close automatically when idle.
* **Secrets & local IPC (`SEC-04`, `SEC-05`)**: Secrets (PAM responses, Wi-Fi/Bluetooth credentials, restore tokens) use redacted `Debug` (no `Display`), volatile zeroization on `Drop`, and never enter `tracing`; clipboard monitors default to metadata-only/no-`receive()` on password-manager/concealed MIME hints; Unix control sockets enforce `SO_PEERCRED` same-user checks and absolute `XDG_RUNTIME_DIR`; all internal FDs are created `CLOEXEC`.

### 4.6 Bounded Caches & Memory Pressure (`WAY-07`, `PERF-01`)
* Every runtime cache (decoded assets, shaped text buffers, mmapped fallback fonts, software/GPU canvas & texture caches, sound assets, icon lookups, SHM pools, D-Bus snapshots) enforces bounded capacity configured by `MemoryConfig` and responds to explicit memory trimming and low-memory portal notifications.

### 4.7 `unsafe` Isolation & Verification Boundaries (`SAFE-01`..`SAFE-07`)

| Category | Permitted Location | Required Verification |
|---|---|---|
| **Pure-Rust memory & arena primitives** | Narrow audited modules in `waywi-core` (and pure-Rust memo/inline-string internals) | Two-sided `/// # Safety` + `// SAFETY:`, `&raw const`/`&raw mut` (`SAFE-02`), and mandatory **Miri** CI runs (`SAFE-07`). |
| **OS syscalls, SHM/mmap, & FFI handles** | Thin boundary wrappers in `waywi-wayland`, `waywi-render` (GPU), `waywi-system`, `waywi-desktop`, `waywi-audio`, `waywi-control` | `OwnedFd`/`BorrowedFd` (`SAFE-04`), `CLOEXEC` (`SEC-05`), `// DROP ORDER MATTERS` (`SAFE-05`), panic-free FFI boundaries (`ERR-01`), and `// SAFETY:` proofs. |

---

## 5. Design Lessons Incorporated from `0.4.x`

The refactor does **not** preserve the legacy `0.4.x` module layout, but every recurring failure mode discovered across `0.1.x`–`0.4.x` is prevented structurally in the target design:

| Legacy `0.4.x` Issue / Post-Mortem | Architectural Prevention in Refactored Workspace |
|---|---|
| Monolithic single crate with 38 features & 1,400–2,400 LOC god-files (`pipewire/worker.rs`, `dbus/client.rs`, `subscription_mgr.rs`, `text/engine.rs`) | Flat layered Cargo workspace (`crates/waywi-*`) with strict downward DAG, parallel Layer-3 compilation, and single-responsibility modules (`ARCH-01`, `ARCH-02`). |
| `WaywiError` flattening causes into `String` (losing `Error::source()`) | Compact boxed `Error` + `ErrorKind` preserving `source()` across all crates without exposing third-party error types (`ERR-02`, `ERR-03`, `API-02`). |
| Over-broad `prelude.rs` re-exporting hundreds of leaf domain types | Tightly curated `waywi::prelude` exporting core primitives and traits only; domain types accessed under explicit paths (`API-06`). |
| `317` bare `let _ =`, `59` `#[allow]`, ad-hoc `Mutex` poison handling, `thread::sleep` in tests | Workspace `[workspace.lints]` Tier 1 + root `clippy.toml` (`disallowed-methods`, `unwrap_used`, `rc_mutex`, `unimplemented`), uniform `PoisonError` helper, and virtual-clock headless tests (`CONC-03`, `LIFE-02`). |
| Capturing closures in memoized subtrees pinning frame-arena slabs; stale memos after output/scale changes | Explicit separation between frame-arena storage and retained/memoized closures + mandatory memo invalidation on output/scale/resize (`ARCH-03`, `PERF-01`). |
| Ghost-hover leaks on unmount/hide/surface-close & hover oscillation on layout shift | Unified teardown emitting `on_leave`/`on_blur` + bounded anti-oscillation stationary-pointer re-evaluation (`WAY-05`). |
| `memfd` `SIGBUS` risk, stale `wl_buffer.release`, GPU-to-SHM fallback errors, stuck `frame_pending` after DPMS, `layer_surface::closed` triggering app quit | Dedicated `WAY-03` & `WAY-09` state-machine contracts: close-without-truncate `memfd`, generation-tagged slots, GPU-before-Wayland drop order, strict GPU/SHM isolation, `frame_pending` resets. |
| D-Bus 25s shutdown hangs, `ObjectServer` agent deadlocks, and slider drags dropping final values | `NoReplyExpected` teardown (`PROV-01`), dedicated agent connections + raw cancel stream (`PROV-03`), explicit `SkipIfActive` vs. `ReplaceQueued` lane policies (`PROV-02`, `CONC-01`), deadline-bounded connects/queries. |
| RT audio callbacks doing allocs/locks, fixed 1024-frame buffers, active monitors preventing DAC suspend | Non-RT async stream dispatch / zero-alloc RT discipline, passive monitors, dynamic quantums, native sample rate default, and idle cork/close (`PROV-07`). |
| Repeating timer CPU stall after system suspend & 300+ MiB fallback-font mmap growth | O(1) suspend-safe timer advancement (`CONC-02`) and automatic fallback-font mmap reclamation (`WAY-07`). |
| Fragile name-prefix hardware classification (e.g., webcam named `"screen"`) | Authoritative `sysfs` / kernel / PipeWire link-graph metadata first (`MECH-03`, `PROV-05`). |
| Partial Cargo feature combinations failing to compile & 11 separate integration test binaries | Full feature-matrix & `cargo hack --each-feature` verification (`API-04`) and single `tests/integration/main.rs` binary per crate (`LIFE-01`). |

---

## 6. Governance & Related Documentation

Major irreversible refactor decisions (initial workspace crate split, `Error` hierarchy, renderer trait boundary, IPC versioning) must be recorded as concise 1-page ADRs under `docs/adr/` (`LIFE-04`).

* [`CODERULE.md`](../CODERULE.md) — Single source of truth for engineering rules and lint baselines
* [`AGENTS.md`](../AGENTS.md) — Operational contract and escalation gates for AI coding agents
* [`CONTRIBUTING.md`](../CONTRIBUTING.md) — Verification workflow, commits, and PR checklist
* [`clippy.toml`](../clippy.toml) — Workspace Clippy policy and `disallowed-methods` enforcement
* [`docs/wayland.md`](wayland.md) — Required vs. optional Wayland protocols, scaling, and SHM lifecycle
* [`docs/performance.md`](performance.md) — Memory presets, cost model, and benchmarks

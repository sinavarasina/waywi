# WayWi Architecture

This document describes the workspace structure, dependency layering, execution pipeline, and runtime design invariants of `waywi`.

---

## 1. Execution Model

`waywi` provides unopinionated UI primitives, headless controllers, and Linux desktop integrations driven by a unidirectional **Model-View-Update (MVU)** pipeline:

```mermaid
flowchart TD
    Events["External Events (Wayland, Calloop FDs, Timers, Samplers, IPC, D-Bus, Audio)"] --> Update["Application::update(&mut state, msg, &mut EffectCtx)"]
    Update --> Subs["FrameArena Scope: Application::subscriptions(&state)"]
    Update --> View["FrameArena Scope: Application::view(&state)"]
    Subs --> Workers["SubscriptionCoordinator / BroadcastSlot / Lazy Workers"]
    View --> Diff["Pass 1: Pure Tree Diff (generational NodeId, zero geometry)"]
    Diff --> Layout["Pass 2: Scale-Aware Layout (Stack, Flex/Wrap, Grid + NodeLayoutCache)"]
    Layout --> Compose["Pass 3: Compose (World Affines, Dirty Rects, FLIP, Deferred on_layout)"]
    Compose --> Render["RenderBackend (Shared TextEngine + Software or GPU)"]
    Render --> Commit["Atomic wl_surface.commit (VSync wl_surface.frame paced)"]
    Workers -. "calloop::ping / bounded slot" .-> Events
```

### Dual Runtimes Over a Shared Core

All Wayland-independent runtime state (assets, reconciler, frame arena, memo store, timers, renderer, input hit-testing, and focus ring) lives in a shared core driven identically by two hosts:

* **`WaylandRuntime`** — Live `calloop` + `smithay-client-toolkit` event loop orchestrating non-blocking FD sources, Wayland protocol reconciliation, background worker wakeups, AT-SPI2 syncing, and VSync presentation.
* **`HeadlessRuntime`** — Deterministic in-process driver with no compositor dependency, virtual clocks, and synthetic event/capability injection for unit tests, integration tests, property tests, and benchmarks.

---

## 2. Workspace Layout & Layered Dependency Graph

Workspace crates live flat under `crates/<crate-name>/` behind the thin `waywi` public facade crate, using flat module files (`foo.rs` + `foo/bar.rs`).

```mermaid
flowchart TB
    Facade["Public Facade: waywi (re-exports & curated prelude)"]
    Runtime["Runtime & Effects: waywi-runtime"]

    subgraph Platform["Platform & Integration Crates (Independent, No Peer Coupling)"]
        direction LR
        Wayland["waywi-wayland"]
        System["waywi-system"]
        Desktop["waywi-desktop"]
        Dbus["waywi-dbus"]
        Pam["waywi-pam"]
        Compositor["waywi-compositor"]
        Audio["waywi-audio"]
        Control["waywi-control"]
        A11y["waywi-accessibility"]
    end

    Render["Text, Assets & Rendering: waywi-render"]
    Ui["Headless UI & 3-Pass Reconciler: waywi-ui"]
    Core["Core Primitives, Units, Errors, Arena & Sync: waywi-core"]

    Facade --> Runtime
    Facade --> Platform
    Facade --> Render
    Facade --> Ui
    Facade --> Core

    Runtime --> Wayland
    Runtime --> System
    Runtime --> Desktop
    Runtime --> Dbus
    Runtime --> Pam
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
    Pam --> Core
    Compositor --> Core
    Audio --> Core
    Control --> Core

    Render --> Ui
    Render --> Core
    Ui --> Core
```

### Dependency Design Principles

1. **Strictly Acyclic & Downward**: Every crate depends only on lower layers; no crate imports from a higher layer.
2. **No Peer Coupling Across Platform Crates**: `waywi-wayland`, `waywi-system`, `waywi-desktop`, `waywi-dbus`, `waywi-pam`, `waywi-compositor`, `waywi-audio`, `waywi-control`, and `waywi-accessibility` never depend on one another.
   * Shared low-level primitives (units, errors, URIs, secret wrappers, thread reaping, and synchronization helpers) live in `waywi-core`.
   * Cross-domain workflows (such as sysfs-first backlight with `logind` D-Bus fallback, `XDG_ACTIVATION_TOKEN` launch handoff, or multi-source privacy aggregation across `/proc`, PipeWire, and GeoClue2) are composed exclusively in `waywi-runtime`.
3. **Proc-Macro Isolation**: Procedural-macro dependencies (`serde`, `zbus` derives) are confined to `waywi-dbus` and `waywi-compositor`, keeping `waywi-core`, `waywi-ui`, `waywi-render`, and `waywi-wayland` fast to compile.

---

## 3. Workspace Crate Responsibilities

| Crate | Scope & Ownership | Key Dependencies & Properties |
|---|---|---|
| `crates/waywi-core` | Unit newtypes and geometry (`LogicalPx`, `BufferPx`, `Percent`, `ScaleFactor`, `Size`, `Edges`, `Bounds`, `BufferRect`, `Transform`, `Affine2D`, layout specs); compact boxed `Error`, `ErrorKind`, and `ErrorDomain`; `Capabilities`; `MemoryConfig` and retention policies; display/surface/output/subscription IDs; double-buffered frame arena and arena-safe shared closures; worker synchronization helpers (`retire_thread`, `AsyncStopSignal`, `AsyncReplySlot`, uniform `Mutex` poison recovery, suspend-safe O(1) timer math); redacted, volatile-zeroized secret wrappers. | Pure Rust (`bumpalo`, `bitflags`, `tracing`). Zero C FFI and zero `proc_macro` dependencies; pure-Rust `unsafe` primitives are verified under Miri. |
| `crates/waywi-ui` | Neutral declarative elements (`Container`, `Text`, `Image`, `Sprite`, `Canvas`, `IntoElement`), role-typed surface builders (`LayerSurface`, `WindowSurface`, `PopupSurface`, `LockSurface`), pure-mechanism animations (`Easing`, `Lerp`, `Spring`, `Tween`, `Keyframes`, `Motion`, `Animated`, `TransitionSpec`), headless input controllers (`TextInputState`, `ScrollState`, `SliderState`, `ListSelectionState`, `FocusState`), 5-column Struct-of-Arrays flat generational `NodeArena`, 3-pass retained reconciler (`Diff -> Layout -> Compose`), focus ring, presence transitions, `MemoStore`, and renderer-decoupling traits (`CanvasSink`, `TextMeasurer`, `AssetMetadata`). | Depends only on `waywi-core`. Compiles and runs layout, reconciliation, and property tests headlessly without GPU, font, or Wayland dependencies. |
| `crates/waywi-render` | Pluggable `RenderBackend` trait; shared `TextEngine` (`cosmic-text` + `fontdb` with fallback-font mmap reclamation); content-addressed bounded `AssetCache` and feature-gated decoders (`png`, `jpeg`, `svg`, `gif`, `webp`); CPU software backend (`tiny-skia`) and optional GPU backend (`wgpu` + `femtovg`). | Feature-gated codecs and backends. Decoupled from `wayland-client` via `waywi_core::raw_wayland`. |
| `crates/waywi-wayland` | Wayland connection and SCTK delegates; multi-seat input tracking; anti-`SIGBUS` SHM pool (`SurfaceShmPool`); unified non-blocking `calloop` pipe I/O for clipboard and Drag & Drop; shell surfaces (`layer-shell`, `xdg-shell`, `xdg-popup`, `session-lock`); individually feature-gated Wayland protocol extensions. | `wayland-client`, `smithay-client-toolkit`, `calloop`, `xkbcommon`, optional `wayland-protocols*`. Raw Wayland proxies are kept private. |
| `crates/waywi-system` | Sans-IO Linux `/proc`, `/sys`, and `efivars` telemetry parsers and readers (`cpu`, `memory`, `time`, `gpu`, `disk`, `network`, `hardware` power/thermal/brightness/DDC-CI, `os` boot/cgroup, `/proc/<pid>/fd` privacy scanner, unit formatters); zero-thread `inotify` `FileWatch`; lazy single-thread `SystemSamplerWorker`. | Direct kernel/sysfs reads with no external telemetry subprocesses and virtual/network mount filtering. |
| `crates/waywi-desktop` | XDG Base/User Dirs, `.desktop` entry parser and launcher search, RFC 8089/2483 URI and MIME databases, Freedesktop Trash v1.0, MD5 thumbnails, bounded LRU icon-theme resolver, and `CLOEXEC`-safe detached child spawner with shared `pidfd_open` + `eventfd` reaper. | Pure parsers separated from filesystem/process I/O. |
| `crates/waywi-dbus` | Shared async `zbus` connection/worker primitives, isolated action lanes (`SkipIfActive` vs. `ReplaceQueued`), deadline-bounded `*_blocking` queries, RAII `NoReplyExpected` teardown, interactive agents (`Polkit` with socket-first + setuid fallback, `BlueZ`, `NetworkManager`, `iwd`), `org.freedesktop.ScreenSaver` client and server provider, XDG Portals, GeoClue2 privacy monitor, and domain D-Bus clients. | `zbus`, `futures-lite`, and `serde` confined to this crate; third-party `zbus`/`zvariant` types are never exposed publicly. |
| `crates/waywi-pam` | Neutral Linux-PAM multi-step interactive conversation worker (`PamClient`, `PamAuthWorker`) and one-shot `authenticate_blocking` helper via runtime `dlopen("libpam.so.0")`. | Zero compile-time `-lpam` headers, zero `proc_macro`, explicit caller-selected `/etc/pam.d/<service>`, volatile secret zeroization, and non-blocking worker retirement. |
| `crates/waywi-compositor` | Unified compositor adapter, Hyprland IPC client, persistent auto-reconnecting Sway IPC client, and shared `eventfd` + `poll(2)` stream worker. | `serde` and `serde_json` confined here; protocol parsing separated from Unix socket I/O. |
| `crates/waywi-audio` | Backend-agnostic mixer (`PipeWire -> PulseAudio -> ALSA`), on-demand passive capture stream (VU/PCM), path/content-cached sound decoder (`WAV` + optional `rodio`), non-blocking lazy polyphonic playback dispatcher, and PipeWire privacy graph observer. | Non-RT async stream dispatch, passive monitor streams, native sample rates, dynamic quantums, and automatic idle cork/close. |
| `crates/waywi-control` | Non-blocking `calloop` Unix control socket server/client and POSIX signal subscriptions (`SIGUSR1`/`SIGUSR2`). | `SO_PEERCRED` same-user peer authentication, absolute `XDG_RUNTIME_DIR` validation, `CLOEXEC`, and hard input/reply/client caps. |
| `crates/waywi-accessibility` | On-demand `accesskit_unix` AT-SPI2 tree publishing and action dispatch behind neutral WayWi accessibility types (with opt-in `accessibility-raw` re-exports). | Zero tree-sync overhead when no screen reader is active. |
| `crates/waywi-runtime` | `Application` trait, imperative `EffectCtx`, bounded async asset/task workers, `SubscriptionCoordinator` (`BroadcastSlot`), `HeadlessRuntime`, and live `WaylandRuntime` coordinating all platform domains. | Composes cross-domain flows cleanly without peer coupling. |
| `crates/waywi` | Thin SemVer-stable public facade re-exporting domain modules, Cargo feature flags, and a curated `prelude` focused on core primitives and traits. | Re-exports only; no implementation logic. |
| `xtask` | Workspace verification and maintenance runner (`cargo xtask <fmt|clippy|features|doc|test|miri|deny|machete|bench-check|ci>`). | Internal tooling (`publish = false`). |

---

## 4. Key Runtime Invariants

### 4.1 Scene, Arena, & Memoization
* `view(&state)` and `subscriptions(&state)` execute inside double-buffered `bumpalo` frame-arena slabs with explicit shrink thresholds so transient spike frames do not permanently raise RSS.
* Retained scene trees live in a 5-column Struct-of-Arrays flat generational `NodeArena` (`NodeId { index: u32, generation: NonZeroU32 }`), avoiding per-node child `Vec` allocations and cyclic `Rc<RefCell<_>>` graphs.
* Retained nodes and memoized subtrees never pin transient frame-arena slabs across frames. `MemoStore` invalidates cleanly on output hotplug, surface resize, scale changes, and surface teardown.
* Deferred `on_layout` callbacks and stationary-pointer hover re-evaluations are bounded per frame to prevent layout/hover oscillation loops.

### 4.2 Public API & Error Handling
* All library crates return a compact boxed `Error` (`<= 16` bytes) with a `#[non_exhaustive]` `ErrorKind`, `ErrorDomain`, and preserved `std::error::Error::source()` chain without leaking third-party error types.
* Cargo features are strictly additive across `--no-default-features`, default features, and `--all-features`.
* Synchronous I/O functions document `# Blocking`, synchronous D-Bus/IPC queries use the `_blocking` suffix, and public core value types carry compile-time `Send + Sync` assertions.

### 4.3 Concurrency, Timers, & Zero-Idle Lifecycle
* The Wayland/UI dispatch thread never performs blocking disk, network, D-Bus, audio-probe, or subprocess I/O; background workers wake the event loop via `calloop::ping` or non-blocking FD sources.
* Background workers spawn lazily on subscription, use bounded queues with explicit **skip-if-active** (idempotent scans/queries) vs. **replace-queued latest-wins** (continuous setters/sliders) semantics, and retire off-thread via a lazy self-terminating reaper on mid-run unsubscribe.
* Repeating timers advance across system suspend/resume jumps in O(1) time without catch-up storms.

### 4.4 Wayland Protocol, SHM, & GPU Lifecycle
* Compositor-acknowledged protocol state is reconciled against desired surface state and committed atomically right before `wl_surface.commit`.
* Animations run strictly on `wl_surface.frame` callbacks and settle to zero wakeups; `configure`, scale changes, and output hotplug clear stalled `frame_pending` states so DPMS/occlusion transitions recover cleanly.
* Compositor `layer-surface::closed` tears down only that surface (and child popups) without exiting the application; child popups are always destroyed before parent surfaces.
* Input focus and hover teardown emit pending `on_leave` / `on_blur` and reset pressed keys, repeat timers, and pointer/touch/tablet capture on `leave`, `cancel`, unmount, hide, disable, or surface disposal.
* Seat-exclusive protocols (`zwp_input_method_v2`) bind per-seat objects strictly while subscribed and destroy them immediately on unsubscribe or seat removal.
* Backing `memfd`s are closed rather than `ftruncate`-shrunk while the compositor may hold a mapping; SHM buffer slots carry generation tags to ignore stale `wl_buffer.release` events; surfaces bound to a GPU swapchain never mix `wl_shm` attaches; and GPU surface targets drop strictly before their owning `wl_surface` and display connection.

### 4.5 Providers, Audio, & Security
* **D-Bus**: Active daemons are probed via `ListNames` without auto-activation; blocking calls and cold bus connects have hard deadlines; worker teardown sends remote cleanup (`UnregisterAgent`, `Session.Close`, `Release`) with `NoReplyExpected`; interactive agents isolate connections or intercept raw `Cancel`/`Release` streams, watch `NameOwnerChanged`, resolve pending reply slots on every exit path, and emit official typed D-Bus wire error names.
* **Audio**: Monitor/capture streams run passively (`node.passive = true` / `DONT_INHIBIT_AUTO_SUSPEND`), follow native sample rates and dynamic quantums on non-RT threads, and playback sinks cork/close automatically when idle.
* **Secrets & local IPC**: Secrets (PAM responses, Wi-Fi/Bluetooth credentials, restore tokens) use `SecretString` / `SecretBytes` with redacted `Debug`, no `Display`, and volatile zeroization on `Drop`; clipboard monitors default to metadata-only handling on password-manager/concealed MIME hints; Unix control sockets enforce `SO_PEERCRED` same-user checks and absolute `XDG_RUNTIME_DIR`; internal file descriptors are created `CLOEXEC`.

### 4.6 Bounded Caches & `unsafe` Verification
* Every runtime cache (decoded assets, shaped text buffers, mmapped fallback fonts, software/GPU canvas and texture caches, sound assets, icon lookups, SHM pools, D-Bus snapshots) enforces bounded capacity configured by `MemoryConfig` and responds to `ctx.trim_memory()` and low-memory portal notifications.
* Pure-Rust `unsafe` memory primitives (`waywi-core` and `waywi-ui`) are isolated into narrow audited modules verified under Miri; OS/FFI boundaries use `OwnedFd`/`BorrowedFd`, `CLOEXEC`, and explicit drop-order invariants.

---

## 5. Related Documentation

* [API Overview](api.md) — Application lifecycle, geometry, elements, surfaces, and effects
* [Library Reference](reference.md) — Detailed type and method reference
* [Wayland Backend](wayland.md) — Required vs. optional Wayland protocols, scaling, and SHM lifecycle
* [Integrations & Features](integrations.md) — Complete Cargo feature matrix and Linux permission notes
* [Performance & Benchmarks](performance.md) — Memory presets, cost model, and benchmark baselines
* [Contributing](../CONTRIBUTING.md) — Verification workflow, conventions, and pull request checklist

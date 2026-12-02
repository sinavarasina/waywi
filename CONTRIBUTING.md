# Contributing

Changes to `waywi` should follow its crate structure, runtime boundaries, and isolation rules.

## Crate Architecture

- **Single crate, domain modules**: Code lives inside one `waywi` crate split into focused domain modules (`app`, `arena`, `asset`, `audio`, `clipboard`, `compositor`, `control`, `dbus`, `desktop`, `display`, `effect`, `geometry`, `idle`, `image`, `input`, `memory`, `reconcile`, `render`, `sprite`, `subscription`, `surface`, `sync`, `system`, `text`, `timer`, `wayland`, `wayland_ext`, `accessibility`, `animation`).
- **No `mod.rs` layout**: Define module entry points as `src/<domain>.rs` paired with `src/<domain>/<submodule>.rs`.
- **Acyclic layered DAG**: Keep dependencies strictly acyclic across layers (core geometry/sync/memory at the bottom, runtime/app at the top) and split large subsystems into cohesive submodules rather than god objects.

## Runtime & Effect Patterns

- **Model-View-Update separation**: Keep `Application::view` and `Application::subscriptions` pure functions of state. All state mutation, timers, asset loading, IPC calls, and system commands execute inside `Application::init` and `Application::update` through `&mut EffectCtx`.
- **Non-blocking event loop & workers**: Keep the `calloop` UI thread non-blocking. Use non-blocking `calloop` FD sources where possible (Wayland clipboard/DnD `PipeIoTracker`, `inotify` `FileWatch`, Unix control sockets), and run blocking or protocol-specific loops (D-Bus workers, PipeWire/PulseAudio/ALSA backends, async image decoding, DDC/CI, Polkit PAM helpers) on dedicated background threads that deliver events via channels/ping wakers and shut down cleanly without stalling the UI thread.
- **Arena & retained reconciliation**: `view` and `subscriptions` run within double-buffered `FrameArenaPool` scopes (`FrameVec`, `FrameSharedFn`, inline `SharedStr`). Prefer key-based subtree diffing (`key(...)`, `Surface::memo`, `Element::memo`) and generational `NodeId` handles over ad-hoc retained state outside `Reconciler`.
- **Composable mapping**: Generic components are plain functions returning `Element<SubMsg>` or `Surface<SubMsg>` lifted into parent messages via `.map(...)`.

## Feature Gates & Capabilities

- **Strict feature isolation**: Optional integrations (`renderer-gpu`, `text`, `image-*`, Wayland extension protocols, compositor IPC, `dbus`, `global-shortcuts`, audio backends, `accessibility`, `clipboard`, `idle-notify`, `control-ipc`) must stay gated behind Cargo features so minimal builds compile cleanly without pulling optional dependencies.
- **Explicit capability reporting**: Probe protocol/backend availability into `Capabilities` and return `WaywiError::UnsupportedCapability(...)` when a required protocol or integration is missing.

## Verification & Test Isolation

- **No live compositor dependency**: Tests must run in-process without connecting to the user's graphical session. Use `HeadlessRuntime` for MVU/layout/render tests and `wayland-server` over `UnixStream::pair()` or local `UnixListener` sockets for protocol tests.
- **Zero-warning baseline**: Keep `cargo clippy --all-targets --all-features -- -D warnings`, `RUSTDOCFLAGS="-D warnings" cargo doc --all-features --no-deps`, and feature-matrix `cargo check` clean alongside updated docs and `CHANGELOG.md`.

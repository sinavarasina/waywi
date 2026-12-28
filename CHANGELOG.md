# Changelog

All notable changes to this project will be documented in this file.

## [0.4.4] - 2026-12-28

### Fixed
- **Software text shadow tile clipping, blur reach, & bitmap clip bounds (`render`, `ui`)**:
  - Fixed a slice/arithmetic overflow (`span * 4`) in `draw_blurred_text_shadow` when a blurred text shadow fell strictly inside the outer tile padding margin (`draw_x1 <= draw_x0 || draw_y1 <= draw_y0`), moving the clip overlap check ahead of scratch allocation, glyph stamping, and blur passes.
  - Matched software blur padding (`3 * box_r`), GPU text quad padding (`text_quad_padding_px`), and `TextShadow::expand_bounds` to the full 3-pass separable box blur reach, eliminating tile-boundary blur seams.
  - Included text decoration (`underline`/`strikethrough`) bounds in blurred text shadow rasterization, hardened text rasterization against `i32` coordinate overflows on far off-screen origins, rejected non-finite `TextShadow` values in `TextShadow::is_visible()`, and added early-return clip checks for empty or off-tile clipped bitmaps in `SoftwareRenderer`.

## [0.4.3] - 2026-12-28

### Breaking Changes
- **Raw image pixel format & `ScreencopyOptions` (`core`, `render`, `wayland`, `runtime`)**:
  - Replaced `EffectCtx::load_rgba_image` with `EffectCtx::load_raw_image(width, height, rowstride, format, data)` accepting `RawPixelFormat` (`Rgba8Straight`, `Rgba8Premultiplied`, `Bgra8Straight`, `Bgra8Premultiplied`, `Argb8888BigEndian`), and updated `EffectCtx::capture_screen` to take `ScreencopyOptions` (`max_size`) alongside `CaptureAlpha` on `ScreencopyFrame`.
- **Extended `CanvasSink`, `CanvasOp`, `RetainedVisual`, & `PaintPayload` (`ui`, `render`)**:
  - Generalized `CanvasSink::stroke_*` and `CanvasOp::Stroke*` from `Color` to `&Fill` / `Fill` (allowing solid colors and linear/radial gradients on all `Painter` stroke methods without duplicate APIs) and added `ClipRoundedRect`, `Translate`, `Rotate`, `Scale`, `ConcatTransform`, and `SetBlendMode`.
  - Updated `RetainedVisual::{Box, Text, Image}` and `PaintPayload::{Text, Image}` with cold-boxed `BoxDecorations`, inline `TextShadow`, `Option<NonZeroUsize>` `max_lines`, and `Image` `tint`/`corner_radius`.

### Added
- **Persistent damage-tracked `Screencopy::stream`, zero-copy DMA-BUF, & dynamic live images (`core`, `ui`, `render`, `wayland`, `runtime`)**:
  - Added `Screencopy::stream(key, target, CaptureStreamConfig, map)` over `ext_image_copy_capture_v1` with runtime-loaded `libgbm` single-plane explicit-modifier DMA-BUF rings (`Capability::ScreencopyDmabuf`), Vulkan DMA-BUF import with a WGSL normalization blit pass (`LiveTextureStore`), and automatic fallback to a reusable 2-slot damage-tracked SHM ring (`zwlr_screencopy` v2/v3 `copy_with_damage` + lazy coalescing decode worker).
  - Added `EffectCtx::{create_dynamic_image, update_dynamic_image, update_dynamic_image_region}` and localized in-place asset invalidation (`Reconciler::invalidate_asset_in_place`) that dirties only referencing `Image` bounds without forcing a full surface redraw or hit-node rebuild.
- **Neutral Linux-PAM crate, `output-power` DPMS, & `ScreenSaver` D-Bus server (`pam`, `wayland`, `compositor`, `dbus`, `runtime`)**:
  - Added `waywi-pam` (`pam` Cargo feature) loading `libpam.so.0` dynamically at runtime with zero build-time C headers, exposing `Pam::{authenticate, authenticate_with_response}`, `PamClient`, `PamAuthOptions`, `PamEvent`, `PamAuthOutcome`, `PamStatus`, `authenticate_blocking`, `is_pam_available`, and `pam_service_exists*`.
  - Added `output-power` (`zwlr_output_power_management_v1`, `Capability::OutputPower`, `OutputPower::subscribe`, `EffectCtx::set_output_power`) and DPMS controls (`dpms_off`, `dpms_on`) on `SwayClient` and `CompositorClient`.
  - Added `LogindClient::{set_locked_hint, set_idle_hint}` and an opt-in `org.freedesktop.ScreenSaver` D-Bus server (`Dbus::screensaver_server`, `ScreenSaverServerEvent`, `ScreenSaverInhibitor`, `ScreenSaverClient::{set_server_active, server_inhibitors}`) with automatic bus-disconnect inhibitor cleanup.
- **Process & cgroup lineage helpers (`system`)**:
  - Added pure-`std` sans-IO `/proc/<pid>/stat` parsing (`ProcessStatInfo`, `parse_process_stat`, `parse_parent_pid`), cycle-safe bounded ancestry resolution (`resolve_ancestry_with`, `DEFAULT_MAX_ANCESTRY_DEPTH`, `MAX_ANCESTRY_DEPTH`), `/proc` lineage readers (`read_process_stat*`, `read_parent_pid*`, `read_process_ancestry*`, `read_process_lineage*`, `compare_pids*`), and cgroup comparison helpers (`CgroupRelation`, `cgroup_path_is_ancestor`, `common_cgroup_path`, `read_process_cgroup_from`).
- **Box, image, text, procedural `Painter`, layout, & headless list primitives (`ui`, `render`)**:
  - Added inset `BoxShadow` (`BoxShadow::inset`), GPU per-corner shadow parity, non-layout `Outline` (`.outline`, `.transition_outline`) stored via cold-boxed `BoxDecorations`, and dashed box borders (`.border_dash`).
  - Added `Image::tint` (premultiplied multiplicative tinting) and `Image::corner_radius`, `Font::tabular_nums` (OpenType `tnum`), and zero-allocation inline `TextShadow` (sharp and 3-pass blurred shadows across CPU and GPU text caches).
  - Upgraded `Painter` with a 2D transform stack (`translate`, `rotate`, `scale`, `concat_transform` scoped by `save`/`restore`), `clip_rounded_rect`, gradient strokes across all `stroke_*` and `arc` methods, and 11-mode Porter-Duff `BlendMode` (`set_blend_mode`) with automatic GPU layer isolation (`begin_layer`/`end_layer`) for non-default blend modes.
  - Added per-child `ElementProps::align_self(Align)` across Flex (single-pass and two-pass), Wrap, and Grid layouts, and added `VirtualListState` backed by an `f64` Fenwick tree (`O(log N)` prefix queries, scroll-offset lookups, and `set_extent` updates with `&self` query methods pairing with `ScrollState`).

### Fixed
- **Unified rounded uniform & per-side borders (`render`)**:
  - Replaced separate `Uniform` and straight-rectangle `PerSide` border rasterizers in `SoftwareRenderer` and `GpuRenderer` with a shared zero-allocation geometry builder (`border.rs`) using exact outer circular and inner elliptical arcs, contiguous same-color side merging (eliminating corner double-blending and AA seams), and proportional angle miter splits for multi-color borders.
- **Multi-seat `ext-idle-notify-v1` aggregation (`wayland`)**:
  - Replaced single-seat `bound_seat_id` tracking in `WaylandIdleState` with a sans-IO `IdleWatchTracker` and per-seat `ExtIdleNotificationV1` proxies using `all_idle` aggregation (`Idled` fires only when all active seats are idle; `Resumed` fires immediately on input from any seat), wired `new_seat`/`remove_seat` hotplug/unplug hooks, and rejected stale proxy callbacks.
- **Polkit 127+ helper socket transport (`dbus`)**:
  - Added support for Polkit 127+ Unix socket helper authentication with automatic fallback to the legacy setuid helper.

## [0.4.2] - 2026-12-26

### Breaking Changes
- **Layered 12-crate Cargo workspace with a thin `waywi` public facade**:
  - Split the single crate into 12 focused workspace crates (`waywi-core`, `waywi-ui`, `waywi-render`, `waywi-wayland`, `waywi-accessibility`, `waywi-control`, `waywi-desktop`, `waywi-compositor`, `waywi-system`, `waywi-audio`, `waywi-dbus`, `waywi-runtime`) behind the thin `waywi` facade crate plus `xtask/`, enforcing strictly downward dependencies with no peer coupling across platform/integration crates and workspace-wide Clippy/Rustc lints (`[workspace.lints]`).
- **Compact boxed `Error` (`<= 16` bytes) with `ErrorDomain` and preserved `source()` chain**:
  - Replaced the flat `WaywiError` enum with a compact boxed `Error` (`WaywiError` retained as a type alias) exposing `ErrorKind`, `ErrorDomain`, `capability()`, `io_source()`, and full `std::error::Error::source()` preservation without leaking third-party error types.
- **Opt-in `wayland-interop` and `accessibility-raw` Cargo features**:
  - Gated `App::run_on_connection` behind the opt-in `wayland-interop` feature so `wayland_client::Connection` is not exposed in the default public API.
  - Replaced raw `accesskit` types under `waywi::accessibility` with neutral WayWi-owned types (`AccessibleNodeId`, `AccessibleAction`, `AccessibleActionRequest`, `AccessibleNode`, `AccessibleTreeSnapshot`, `ROOT_NODE_ID`), moving raw `accesskit` re-exports behind opt-in `accessibility-raw` (`waywi::accessibility::raw`).
- **Native graph sample-rate default for `AudioCaptureConfig` (`audio`)**:
  - Marked `AudioCaptureConfig` `#[non_exhaustive]`, changed `AudioCaptureConfig::sample_rate` from `u32` to `Option<u32>` defaulting to `None` (follow native audio graph / device sample rate with zero unnecessary resampling on PipeWire and PulseAudio), added `AudioCaptureConfig::new()` and `AudioCaptureConfig::native_sample_rate()`, and extended explicit `.sample_rate(hz)` clamping to `8_000..=384_000` Hz.
- **Decoupled `ApplicationClient` desktop activation (`dbus`, `desktop`)**:
  - Generalized `ApplicationClient::{activate_entry, open_entry, activate_entry_action}` over `waywi_core::desktop_app::DbusActivatableApp` (implemented by `waywi_desktop::DesktopEntry`), decoupling `waywi-dbus` from `waywi-desktop`.

### Added
- **Declarative neutral UI & `Subscriptions` combinators (`waywi-ui`, `waywi-runtime`)**:
  - Added role-typed surface builders (`LayerSurface::{panel, floating, overlay}`, `WindowSurface::new`, `PopupSurface::new`, `LockSurface::new`) implementing shared `SurfaceProps<M>` and `Into<Surface<M>>` so protocol-invalid cross-role surface properties are rejected at compile time.
  - Added expression-oriented declarative combinators on `Container<M>` (`.maybe_child`, `.child_if`, `.children_iter`, `.when`, `.when_some`, `.apply`), `Surfaces<M>` (`.surface`, `.maybe_surface`, `.surface_if`, `.when`, `.when_some`, `.apply`), and `Subscriptions<M>` (`.with`, `.maybe`, `.when`, `.when_some`, `.apply`), plus concise prelude helpers (`px`, `pct`, `container`, `row`, `column`, `stack`, `wrap`, `grid`, `text`, `image`, `sprite`, `canvas`, `memo`) while preserving strict toolkit neutrality.
- **Uniform secret handling (`waywi-core`, `waywi-dbus`)**:
  - Added `SecretString` and `SecretBytes` wrappers in `waywi-core` (redacted `Debug`, no `Display`, volatile zeroization on drop), adopted by `PortalRestoreToken` and `polkit` helper credential cleanup.
- **Workspace developer tooling & property test coverage**:
  - Added `deny.toml`, `.cargo/config.toml`, and `xtask/` workspace verification automation.
  - Added `proptest` property test suites across all 12 workspace crates.

### Changed & Performance
- **5-column SoA flat generational `NodeArena<M>`**:
  - Replaced recursive `RetainedNode<M>` tree storage in `waywi-ui` with a 5-column Structure-of-Arrays generational `NodeArena<M>` (`tree`, `geometry`, `layout`, `visuals`, `cold`), delivering **12×–61× speedups** across dirty-node layout/render and MVU dispatch benchmarks (`render_1000_rounded_rects_dirty_one`: `19.54 ms -> 319.1 µs`; `mvu_dispatch_100_messages_zero_alloc_arena`: `428.8 µs -> 21.6 µs`).
- **Modular crate splits & safe platform upgrades**:
  - Split oversized files across `waywi-render` (`text/{engine,fonts,shaping,raster}.rs`), `waywi-wayland` (`connection/*`, `tablet/*`, `screencopy/*`, `clipboard_proto/*`), `waywi-desktop` (`entry/*`, `rustix` `OwnedFd` reaper), `waywi-compositor` (`hyprland/*`), `waywi-system` (`hardware/brightness/{backlight,ddc,worker}.rs`), `waywi-audio` (`pipewire/{pod,state,worker}.rs`, `capture/{fft,backends}.rs`, `player/drivers.rs`, `sound/theme.rs`, `types/volume.rs`; safe `rustix` `eventfd` in ALSA), and `waywi-dbus` (`geoclue.rs`, safe `polkit/helper.rs`).
  - Eliminated all `mod.rs` files, `#[allow(...)]` attributes in library sources, production `.unwrap()` calls, and `std::thread::sleep` calls across unit and integration tests; consolidated `crates/waywi/tests/` into `tests/integration/main.rs` + process-isolated `tests/alloc_baseline.rs`.
  - Verified all pure-Rust `unsafe` modules under `cargo +nightly miri test` (`waywi-core` 12/12, `waywi-ui` 30/30, zero UB).

### Fixed
- **PipeWire, PulseAudio, ALSA, & `rodio` audio graph safety, passive monitors, & dynamic quantums (`audio`)**:
  - Marked PipeWire sink-monitor capture streams (`DefaultOutputMonitor` / `SinkMonitor`) with `node.passive = true` (and PulseAudio monitor streams with `DONT_INHIBIT_AUTO_SUSPEND` + `media.role = "monitor"`) so hardware sinks can suspend cleanly when idle and switch sample rates dynamically (44.1 / 48 / 88.2 / 96 / 192 / 384 kHz) without being pinned by desktop meters, while resetting `CaptureAnalyzer` to a single `silent: true` frame on `Streaming -> Paused` / suspend so VU meters never freeze.
  - Removed `StreamFlags::RT_PROCESS` from both `waywi-capture` and `waywi-audio` so PipeWire automatically enables `PW_STREAM_FLAG_ASYNC` and dispatches `.process()` on each stream's dedicated non-RT mainloop thread, eliminating RT heap allocations, `eventfd` channel sends, and mutex priority inversion risks on the real-time audio graph without adding extra threads.
  - Replaced the fixed 1024-frame `[0.0f32; 2048]` PipeWire playback buffer in `waywi-audio` with a dynamically sized `Vec<f32>` (16 KiB initial, growing lazily once for large quantums) honoring `pw_buffer::requested` across 256–8192+ frame quantums, and updated `CaptureAnalyzer` via PipeWire `.param_changed(ParamType::Format)`, PulseAudio `FIX_RATE` + `get_sample_spec()`, and ALSA `hwp.get_rate()` readback.
  - Aligned `RodioDriver` (`audio-playback`) with the native playback backends by calling `sink.log_on_drop(false)` and releasing the output `DeviceSink` after 2 seconds of idle silence (`RODIO_IDLE_CLOSE_TIMEOUT`) so `rodio`-only builds never hold hardware sinks awake or pin DAC sample rates.
- **GPU & Wayland resource drop ordering**:
  - Enforced explicit field drop ordering in `GpuContext`, `WaylandState`, `LiveWaylandSurface`, `SurfaceShmPool`, `TempShmBuffer`, and `WaylandScreencopyState` so swapchain targets, SHM buffers, and child protocol objects always drop before their owning Wayland surface or display connection.

## [0.4.1] - 2026-12-14

### Breaking Changes
- **Per-window `ScreencopyTarget` variants (`screencopy`, `foreign-toplevel`)**:
  - Marked `ScreencopyTarget` `#[non_exhaustive]` and added `#[cfg(feature = "foreign-toplevel")] ScreencopyTarget::Toplevel(ForeignToplevelId)` and `ScreencopyTarget::ToplevelIdentifier(String)`.

### Added
- **Standard per-window Wayland screencopy (`screencopy`, `foreign-toplevel`)**:
  - Added `ext_foreign_toplevel_image_capture_source_manager_v1` support inside `WaylandScreencopyState` (0 new dependencies; reuses `wayland-protocols 0.32` and the existing off-thread `RawScreencopyBuffer` decode pipeline) with `Capability::ToplevelScreencopy` advertisement and `HeadlessRuntime` capability enforcement.
  - Updated `WaylandForeignToplevelState` to bind `ext_foreign_toplevel_list_v1` alongside `zwlr_foreign_toplevel_management_v1` whenever both are advertised, populating `ForeignToplevelInfo::identifier` via sticky pairing and providing exact `O(1)` identifier lookup for `ScreencopyTarget::ToplevelIdentifier`.
  - Added bounded 1-shot retry on `ext_image_copy_capture_frame_v1::Failed { reason: BufferConstraints }` so captures recover cleanly when a window or output resizes mid-capture.

### Fixed
- **Reconciler hover lifecycle & stationary pointer re-evaluation (`reconcile`, `app`)**:
  - Preserved `on_leave` across hit-node rebuilds in `Reconciler::reconcile` and required `has_pointer_handlers()` so unmounted, hidden (`visible(false)`), input-disabled (`input_enabled(false)`), exit-ghost, and handler-stripped hovered nodes reliably emit `on_leave` once via `ReconcileReport::hover_events`.
  - Unified surface removal and compositor teardown paths (`visible(false)`, view omission, and `Reconciler::remove_surface`) to emit active `on_leave` and `on_blur` messages before surface disposal, removing the silent `hovered_node` reset in `present.rs`.
  - Added per-surface `hit_layout_seq` and single-pass `RetainedSurface::reconcile_hover_and_cursor_at` wired through `CoreEngine::reconcile_stationary_hover` (suppressing `on_hover_sound` on passive layout shifts), bounded once-per-turn in `sync_view_until_settled` (anti-oscillation, zero-cost skip on memo-unchanged surfaces), rechecked on `SurfaceFrame` retained-transition ticks, and mirrored in `HeadlessRuntime` via `pointer_focus` tracking.
- **Uniform D-Bus agent hardening & interactive timeouts (`dbus`)**:
  - Fixed official D-Bus wire error names via `#[derive(zbus::DBusError)]` across `IwdAgentWorker` (`net.connman.iwd.Agent.Error.Canceled`), `BluetoothAgentWorker` (`org.bluez.Error.Rejected` / `org.bluez.Error.Canceled`, extracted to `src/dbus/bluetooth/agent.rs`), and `NmSecretAgentWorker` (`org.freedesktop.NetworkManager.SecretAgent.UserCanceled` / `AgentCanceled`).
  - Migrated `IwdAgentWorker` to a dedicated system D-Bus connection with raw `MessageStream` `Cancel`/`Release` interception (fixing `ObjectServer` serialization deadlocks while awaiting user input).
  - Added shared `NameOwnerChanged` auto re-registration (`DaemonOwnerTracker`) across `IwdAgentWorker`, `BluetoothAgentWorker`, `NmSecretAgentWorker`, and `PolkitAgentWorker` so agents survive daemon restarts and boot-order races while clearing stale pending prompts when a daemon leaves the bus.
  - Switched worker shutdown cleanup (`UnregisterAgent`, `Unregister`, `Session.Close`, `VerifyStop`, `EnrollStop`, `Release`) in `Iwd`, `BlueZ`, `NetworkManager`, `Polkit`, `GlobalShortcuts`, and `Fprint` workers to fire-and-forget `Flags::NoReplyExpected` (`send_no_reply`) so stopping workers never holds background threads/sockets for D-Bus's 25-second reply timeout.
  - Unified interactive user/Polkit action timeouts to 120 seconds (`DBUS_INTERACTIVE_TIMEOUT` / `dbus_interactive_timeout`) across `IwdClient::{connect_network, connect_hidden_network}`, `BluetoothClient::pair`, `UDisksClient`, `TimedateClient`/`HostnameClient`/`LocaleClient`, and `FprintClient::{delete_enrolled_finger, delete_all_enrolled_fingers}`.

## [0.4.0] - 2026-12-13

### Breaking Changes
- **Dedicated `DbusActionLane::Portal` & `DbusActionLane::System` + unified non-blocking D-Bus API (`dbus`)**:
  - Replaced blocking interactive XDG Portal `Request` methods (`screenshot_blocking`, `pick_color_blocking`, `open_file_blocking`, `save_file_blocking`, `request_background_blocking`, `screencast_start_blocking`) with non-blocking lane-dispatched methods (`screenshot`, `pick_color`, `open_file`, `save_file`, `request_background`, `screencast_start`) that deliver typed outcomes (`PortalReply`) through `Dbus::action_results` (`DbusActionReply::Portal(Box<PortalReply>)`).
  - Replaced `PolkitClient::{check_authorization_blocking, check_authorization_with_blocking}`, `PackageKitClient::check_updates_blocking`, `AvahiClient::browse_services_blocking`, and `TrayClient::{about_to_show_blocking, menu_layout_blocking, submenu_layout_blocking}` with non-blocking lane methods (`check_authorization`, `check_authorization_with`, `check_updates`, `browse_services`, `about_to_show`, `menu_layout`, `submenu_layout`) delivering typed replies (`DbusActionReply::{Bool, PolkitAuth, TrayMenu, PackageUpdates, AvahiServices}`) via `Dbus::action_results`.
  - Removed duplicate `NotificationsClient::send_blocking` (use `NotificationsClient::send`, which already delivers `DbusActionReply::Count(id)` on `DbusActionLane::Desktop`).
  - Added `DbusActionLane::Portal` and `DbusActionLane::System`, marked `DbusActionLane` and `DbusActionReply` `#[non_exhaustive]` (preserving compact 32-byte `DbusActionReply` size), routed `open_uri`/`open_file_uri`/`open_directory` to `Portal`, and routed privileged/long-running system-bus mutations (`UDisks2`, `systemd`, `timedate1`, `hostname1`, `locale1`, `Accounts`, `Colord`, `fwupd`, `logind::power`, `Polkit`, `PackageKit`, `Avahi`) to `System` while keeping fast desktop UI actions and priority cancellations (`Portal::close_*`, `Polkit::cancel_check_authorization`) on `Desktop`.
  - Marked `PortalScreenCastOptions`, `PortalScreenCastStream`, `PortalScreenCastResult`, `PortalScreenCastCapabilities`, and `TrayMenuLayout` `#[non_exhaustive]` (use `PortalScreenCastOptions::new()` builders).
  - Renamed module `waywi::dbus::portal_settings` to `waywi::dbus::portal` (split into `portal/{types,request,settings,dialogs,screencast}.rs`; top-level `waywi::dbus::*` and `waywi::prelude::*` re-exports are unchanged).
- **Logind boot control, hardware state, & `UPower`/`BatteryInfo` extensions (`dbus`, `system`)**:
  - Marked `PowerActionSupport`, `LogindPowerCapabilities`, and `LogindSnapshot` `#[non_exhaustive]`, boxed `LogindEvent::Snapshot(Box<LogindSnapshot>)` to keep `LogindEvent` compact (16 bytes), added `PowerActionSupport::{Inhibited, InhibitorBlocked, ChallengeInhibitorBlocked}` (matching all 7 `org.freedesktop.login1(5)` `Can*` replies) with `is_inhibited()`, and extended `LogindPowerCapabilities` and `LogindSnapshot` with boot-loader target, hardware state (`docked`, `lid_closed`, `on_external_power`), and scheduled-shutdown fields.
  - Marked `UPowerDevice`, `UPowerSnapshot`, and `BatteryInfo` `#[non_exhaustive]` and added UPower 1.91+ charge-threshold/health/peripheral-level/`kbd_backlight` fields and Linux kernel `sysfs-class-power` fuel-gauge fields.
- **Unified `dbus::network` hierarchy & struct extensions (`dbus`, `desktop`)**:
  - Moved `waywi::dbus::network_manager` to `waywi::dbus::network::nm` alongside `network::{iwd, networkd}` (top-level `waywi::dbus::*` re-exports are unchanged).
  - Added public fields `PortalSettingsSnapshot::reduced_motion`, `DesktopEntry::mime_types`, and `NetworkManagerSnapshot::{metered, wwan_enabled, wwan_hardware_enabled}`.
- **Complete `PortalFileChooser` & `FprintDeviceInfo` (`dbus`)**:
  - Upgraded `PortalReply::Files(Vec<String>)` to `PortalReply::Files(PortalFileChooserResult)` (`#[non_exhaustive]`, exposing `uris`, `file_paths()`, `choices`, `current_filter`, `writable`, and `is_cancelled()`), and marked `PortalFileChooserOptions` `#[non_exhaustive]` with `current_file`, `current_filter`, and `choices`.
  - Marked `FprintDeviceInfo` `#[non_exhaustive]` and added `fprintd` 1.90+ sensor properties `finger_present` and `finger_needed`.

### Added
- **XDG URI/Trash/Thumbnails, complete `FileChooser`, & full `fprintd` management (`desktop`, `dbus`)**:
  - Added pure-`std` `waywi::desktop::uri` (`path_to_file_uri`, `file_uri_to_path`, `parse_uri_list`, `parse_file_uri_list`), `waywi::desktop::trash` (Freedesktop Trash v1.0 `.trashinfo` parser/formatter and explicit `# Blocking` `list_trash`, `move_to_trash`, `restore_trash_item`, `delete_trash_item`, `empty_trash`), and `waywi::desktop::thumbnails` (Thumbnail Managing Standard v0.9+ RFC 1321 MD5 path computation and PNG `Thumb::MTime` staleness validation, 0 new crates).
  - Completed `org.freedesktop.portal.FileChooser` with `PortalClient::save_files` (`PortalSaveFilesOptions`), `PortalFileChoice` (checkbox & dropdown `a(ssa(ss)s)`), `current_file`, `current_filter`, and `PortalFileChooserResult`.
  - Completed `net.reactivated.Fprint` (`src/dbus/fprint.rs` + `src/dbus/fprint/types.rs`) with typed `FprintFinger` (all 10 standard fingers), `FprintVerifyFinger`, `FprintVerifyOptions` / `Dbus::fprint_verify_with`, multi-stage enrollment (`Dbus::{fprint_enroll, fprint_enroll_with}`, `FprintEnrollResult`, `FprintEnrollEvent`), Polkit `AllowInteractiveAuth` on privileged calls, live `SensorState { finger_present, finger_needed }` property events, and `FprintClient::{delete_enrolled_finger, delete_all_enrolled_fingers}` on `DbusActionLane::System` with RAII `Release` cleanup.
- **Modern D-Bus gaps, XDG MIME/FileManager/Application, & unified `dbus::network` (`desktop`, `dbus`)**:
  - **Generic D-Bus escape hatches**: added server-side `DbusSignalFilter` + `Dbus::subscribe_signal_filtered`, `Dbus::watch_name` (`DbusNameOwnerEvent`), and `Dbus::watch_properties` (`DbusPropertiesEvent` with burst delta merging).
  - **Modern XDG Portals**: added `PortalReducedMotion` (`org.freedesktop.appearance` / `reduced-motion` -> `MotionPreference`, 0 extra round-trips), `Dbus::memory_monitor` (`LowMemoryEvent` probing `org.freedesktop.portal.MemoryMonitor` with automatic fallback to `org.freedesktop.LowMemoryMonitor`), `org.freedesktop.portal.Wallpaper` (`set_wallpaper_uri`, `set_wallpaper_file`, `PortalReply::Wallpaper`), and `org.freedesktop.portal.Account` (`get_user_information`, `PortalReply::UserInfo`).
  - **Wayland Notifications**: added opt-in `NotificationCapabilities::INLINE_REPLY`, `NotificationsClient::emit_activation_token`, `NotificationsClient::invoke_action_with_token` (atomic wire order), and `NotificationsClient::reply` (`NotificationReplied`).
  - **XDG MIME & Desktop Activation**: added pure file-based `waywi::desktop::mime` (`MimeApps` for `mimeapps.list` + `MimeGlobs` for Shared MIME-info `globs2`, works without `dbus`), `DesktopEntry::mime_types`, `FileManagerClient` (`org.freedesktop.FileManager1` via `dbus.file_manager()`), and `ApplicationClient` (`org.freedesktop.Application` via `dbus.application()` with Wayland `activation-token` handoff).
  - **Unified `dbus::network` & `Hostname`/`Locale` subscriptions**: modularized NetworkManager into `dbus::network::nm` with `NmMetered` + `WwanEnabled`/`set_wwan`, added single-roundtrip `DbusClient::detect_network_stack_blocking` (`DetectedNetworkStack` safe against `wifi.backend=iwd`), added standalone `net.connman.iwd` (`Dbus::{iwd, iwd_agent}`, `IwdClient` on lazy `DbusActionLane::Iwd`), added `systemd-networkd` (`Dbus::networkd`, `NetworkdClient` on `DbusActionLane::System`), and added `Dbus::{hostname, locale}` + `cached_snapshot()`.
- **Laptop/convertible hardware state, UPower 1.91+ dual-battery/thresholds/kbd-backlight, live `Capabilities::subscribe`, & Wayland OSK `zwp_input_method_v2` (`dbus`, `system`, `wayland`, `input-method`)**:
  - Extended `LogindSnapshot` with `docked`, `lid_closed`, and `on_external_power` (`org.freedesktop.login1.Manager`, 0 extra D-Bus round-trips).
  - Split `waywi::dbus::upower` types into `src/dbus/upower/types.rs` and added `UPowerWarningLevel`, `UPowerBatteryLevel`, `UPowerChargeThresholdSettings`, `UPowerKbdBacklight`, `UPowerSnapshot::system_batteries()`, `UPowerClient::enable_charge_threshold` (`DbusActionLane::System`), and `UPowerClient::{kbd_backlight_blocking, set_kbd_backlight}` (`DbusActionLane::Desktop`, caching `KbdBacklight` absence on desktops).
  - Extended `BatteryInfo` (`src/system/hardware/power.rs`) with raw kernel `sysfs-class-power` fuel-gauge fields (`energy_full_design_uwh`, `charge_*_uah`, `current_now_ua`, `voltage_now_uv`, `cycle_count`, `charge_{start,end}_threshold`), explicit `effective_*` / `health_percent()` helpers, and multi-battery `BatterySummary` / `summarize_batteries`.
  - Added zero-thread, zero-polling `Capabilities::subscribe(map)` and `HeadlessRuntime::set_capabilities` for live Wayland `wl_seat` hotplug and protocol capability updates.
  - Added feature-gated `input-method` (`zwp_input_method_v2` via existing `wayland-protocols-misc`, 0 new crates): `Capability::InputMethod`, `InputMethod::subscribe`, `InputMethodEvent`, `InputMethodState`, `InputMethodTextChangeCause`, `InputMethodUpdate`, `EffectCtx::{input_method_commit_text, input_method_apply}`, and `HeadlessRuntime::{push_input_method_event, recorded_input_method_updates}`, acquiring `get_input_method(seat)` strictly lazily only while subscribed so normal apps never hijack the seat's single IME slot.
- **Standard `org.freedesktop.login1` boot-loader control, scheduled shutdown, & read-only EFI/BLI boot info (`dbus`, `system`)**:
  - Split `waywi::dbus::logind` types into `src/dbus/logind/types.rs` and added `ScheduledShutdownAction`, `ScheduledShutdownInfo`, and `LogindClient::{set_reboot_to_boot_loader_entry, reboot_to_boot_loader_entry, set_reboot_to_boot_loader_menu, reboot_to_boot_loader_menu, set_reboot_to_firmware_setup, set_reboot_parameter, schedule_shutdown, cancel_scheduled_shutdown}` on `DbusActionLane::System` with `MethodFlags::AllowInteractiveAuth` header support for Polkit prompts (also fixing `PowerAction::RebootToFirmwareSetup` when Polkit returns `"challenge"`).
  - Added pure-`std`, on-demand, read-only UEFI/BLI metadata reader `waywi::system::os::boot` (`BootInfo`, `EfiBootEntry`, `read_boot_info`, `read_boot_info_from`, `SystemProviders::boot_info`, and zero-`unsafe` `efivarfs` binary parsers for `LoaderInfo`, `LoaderEntrySelected`, `BootCurrent`, `BootNext`, `BootOrder`, and `BootXXXX`).
- **Complete neutral client-side XDG Portal `ScreenCast` support & shared RAII D-Bus cleanup (`dbus`)**:
  - Added `PortalClient::screencast_capabilities_blocking()` (`version`, `AvailableSourceTypes`, `AvailableCursorModes`) with automatic capability negotiation inside `screencast_start()` so unsupported flags or v4+ persistence options never fail on older portals.
  - Added `PortalPersistMode` (`DoNot`, `WhileRunning`, `UntilRevoked`) and redacted single-use `PortalRestoreToken` (`Debug` prints `<redacted>`, no `Display`; applications own token storage).
  - Added `PortalScreenCastStream::{id, mapping_id}` (portal v3/v5 stream metadata) and `PortalClient::screencast_open_pipewire_remote_blocking(session_handle) -> Result<std::os::fd::OwnedFd>` (zero `zbus` types leaked).
  - Added `PortalReply`, `TrayMenuLayout`, and shared RAII `DbusDropCallGuard` using `zbus`'s internal executor to cancel/close remote `Portal` requests/sessions, `Polkit` authorizations (with auto-generated `cancellation_id`), `PackageKit` transactions, and `Avahi` browsers off-thread on timeout or drop (0 extra threads).

### Changed
- **DDC/CI brightness, `PrivacyMonitor`, D-Bus lane, and audio slider responsiveness & coalescing (`system`, `dbus`, `audio`, `app`)**:
  - Refactored `DdcWorker` (`src/system/hardware/brightness.rs`) to replace unbounded FIFO `mpsc::channel` commands with `Mutex`/`Condvar` latest-wins `pending_writes` per `i2c_bus`, instant `calloop::ping` push wakeups on scan/refresh/readback changes (eliminating the 1-poll-interval lag and empty `t = 0` startup snapshot), DRM + DisplayPort AUX `i2c-*` bus discovery with strict `SMBus`/`SMU`/non-display PCI blacklisting (NVIDIA fallback safe), 3× transient I2C retries with per-bus failure hysteresis, debounced 250ms post-write hardware verification readback (keeping `I2C_SLAVE` + `read`/`write` for full AMD/Intel/NVIDIA compatibility), and preserved known-monitor topology cache across unsubscribe restarts.
  - Wired `PrivacyMonitor` (`waywi-privacy-pw`, `waywi-privacy-geo`, `waywi-privacy-proc`) to the shared `calloop::ping` wakeup hook so camera/microphone/screenshare/location state transitions push immediately without waiting for the next `System::privacy()` timer interval.
  - Split D-Bus lane deduplication (`src/dbus/client.rs`) into `SkipIfActive` (`with_dedup` for idempotent scans/queries) and latest-wins `ReplaceQueued` (`with_coalesce` for state setters/sliders: `LogindClient::set_brightness`, `UPowerClient::{set_kbd_backlight, enable_charge_threshold}`, `PowerProfilesClient::set_profile`, `MprisClient::set_position`, `DbusClient::set_property`, and `LogindClient::set_reboot_to_*`), ensuring rapid drags never drop the final value or overflow `LANE_CAPACITY`.
  - Added in-place `coalesce_audio_command_batch` (`src/audio/backend.rs`) used by `PulseBackend` and `AlsaBackend` to collapse rapid `SetVolume` / `AdjustVolume` / `SetBalance` / `SetChannelVolumes` / `SetMute` bursts per target without reordering across structural commands.
- **Comprehensive timeout hardening across all remaining `*_blocking` D-Bus queries (`dbus`)**:
  - Bounded all 50 remaining `*_blocking` queries and FD acquisitions with `block_on_with_timeout` via the shared `SharedDbusTimer` (`DBUS_FAST_TIMEOUT` 4s for fast reads/FDs, `DBUS_SLOW_TIMEOUT` 25s for generic `call_method_blocking`, and a 1s best-effort sub-timeout on `dbusmenu.AboutToShow` inside `TrayClient::submenu_layout`).
  - Added a fast-path cached connection check before cold-connect timeout in `DbusClient::async_connection` and moved lane connection acquisition inside `run_with_timeout_or_stop` so cold D-Bus connects also respect timeouts and shutdown signals.

## [0.3.4] - 2026-12-10

### Changed
- **End-to-end UI-thread non-blocking runtime hardening (`sync`, `system`, `audio`, `wayland`, `asset`, `effect`, `app`, `compositor`)**:
  - **Shared lazy `ThreadReaper` (`sync`)**: Mid-run unsubscribe/drop across D-Bus workers (`DbusWorkerHandle`), compositor streams (`StreamWorkerHandle`), `PrivacyMonitor`, `DdcWorker`, `AudioClient` (with per-worker stop flags), and `AudioCaptureWorker` retires handles off-thread via a lazy self-terminating reaper thread (0 idle threads when empty; cleanly drained on app shutdown).
  - **Off-thread `SystemSamplerWorker` (`system`)**: Moved subscribed I/O system samplers (`Cpu`, `Memory`, `Gpu`, `Disk`, `Network`, `Battery`, `Sensors`, `Uptime`, `Brightness`) onto a single lazy background thread with completion-relative anti-overlap scheduling and latest-only coalescing (0 idle threads when unsubscribed; `Time` and `Privacy` remain O(1) inline; `HeadlessRuntime` keeps deterministic inline sampling).
  - **Non-blocking `AudioPlayer` & `AudioCaptureWorker` (`audio`)**: Dispatched SFX playback, lazy output driver initialization, and evicted-sound re-decode onto a single lazy background thread (`PlaybackDispatcher`) so `play*()` / `on_click_sound` / `on_hover_sound` return in O(1), and consolidated `Audio::capture` backend probing (`PipeWire -> PulseAudio -> ALSA`) onto one background thread with zero `init_rx.recv()` waits on the UI thread.
  - **Off-thread screencopy decode (`wayland`, `app`)**: Detached `RawScreencopyBuffer` in `zwlr_screencopy` and `ext_image_copy_capture` `Ready` handlers and offloaded full-frame pixel/transform conversion onto the existing `AsyncTaskWorker`.
  - **Non-blocking `ReclaimAfterPresent` re-decode (`asset`, `effect`, `reconcile`, `app`)**: Replaced synchronous UI-thread re-decode on live Wayland with deduplicated async re-decode on `AsyncAssetWorker`, deferring surface present while its evicted assets re-decode (preventing blank flicker without stalling other surfaces or input; `HeadlessRuntime` keeps deterministic inline re-decode).
  - **Explicit `# Blocking` documentation on synchronous compositor IPC (`compositor`, `effect`)**: Added standardized `# Blocking` rustdoc notes and `client.clone()` + `ctx.spawn_blocking(...)` guidance across `HyprlandClient`, `SwayClient`, `CompositorClient`, and `EffectCtx::{hyprland, sway, compositor}` without breaking method names.

## [0.3.3] - 2026-12-03

### Breaking Changes
- **Unified `Container<M>` replacing `Row`, `Column`, `Group`, `Rect`, and `Clip` (`render`, `geometry`, `input`)**:
  - Replaced the 5 separate container/box types (`Row`, `Column`, `Group`, `Rect`, `Clip`) with a single composable `Container<M>` combining `Layout` (`Stack`, `Flex`/`Wrap`, `Grid`) and `BoxStyle` (`fill`, `corner_radius`, per-side `BorderSides`, multi-layer `BoxShadows`, `clip`), plus prelude shorthand functions `row()`, `column()`, and `stack()`.
  - Replaced element builder macros with the sealed `ElementProps<M>` trait and regrouped `CommonProps<M>` into inline `LayoutProps`/`PaintProps` + lazily-boxed `Option<Box<ColdProps<M>>>`.
- **Oklab default color interpolation & `Lerp: Clone` (`animation`, `render::style`)**:
  - Changed `Lerp for Color` to interpolate in perceptually uniform `Oklab` space with premultiplied alpha (256-entry sRGB-to-linear LUT); legacy sRGB mixing remains available via `Color::lerp_srgb`.
  - Relaxed `Lerp` supertrait from `Copy` to `Clone` so `Fill` (gradients), `BorderSides`, and `BoxShadows` implement `Lerp` directly, and refactored `TransitionSpec` into a struct (`.tween()`, `.spring()`, `.delay()`, `.repeat()`).
- **Extended `TextSpan` and `TextLayoutOptions` fields (`text`)**:
  - Added `underline: bool` and `strikethrough: bool` to `TextSpan`, and `letter_spacing: LogicalPx` to `TextLayoutOptions`.

### Added
- **Unified motion engine (`animation`)**:
  - Split `src/animation/` into focused submodules (`easing`, `lerp`, `spring`, `transition`, `tween`, `motion`, `animated`, `frames`) adding `Motion<T>`, `MotionTick<T>`, `Keyframe<T>`/`Keyframes<T>`, `RepeatMode::{Once, Loop, PingPong}`, `TransitionKind`, `MotionPreference::{Full, Reduced}` (`App::motion(...)`, `HeadlessRuntime::{motion_preference, set_motion_preference}`), `PresenceTransition`, and `ExitLayout::{InFlow, OutOfFlow}`.
  - Added `Oklab` and `Color::{to_oklab, from_oklab, lerp_oklab, lerp_srgb}`.
- **Modern layout primitives & `on_layout` (`geometry`, `reconcile`, `input`)**:
  - Added `Container::wrap(Axis)` (multi-line horizontal/vertical flex wrapping with `gap`, `run_gap`, `align`, `justify`, `align_content`, and `Auto` cross-axis sizing), `Container::grid(columns)` (`Track::{Px, Percent, Fraction, Auto}`, `column_gap`, `row_gap`, `col_span`, `row_span`, implicit rows), `.margin(Edges)`, `.aspect_ratio(f32)`, and epsilon-guarded `.on_layout(|bounds| ...)` with a bounded max-4 relayout feedback guard per frame.
- **Extended retained transitions & enter/exit presence lifecycle (`reconcile`, `render`, `input`)**:
  - Added paint/compose-only retained transitions `.transition_fill`, `.transition_corner_radius`, `.transition_border`, `.transition_shadow`, and FLIP `.transition_layout` (0 layout passes per frame), plus layout-driven `.transition_size` supporting `Px`, `Percent`, `Fill`, and `Auto` with live sibling reflow and hit-testing (max 1 layout pass per frame, 0 wakeups on settle).
  - Added `.enter(PresenceTransition)`, `.exit(PresenceTransition)` (`ExitLayout::InFlow` default), and `.exit_with_layout(..., ExitLayout)` ghost-node lifecycle with handler stripping, rapid-toggle resurrection from mid-exit state, 64-ghost cap, and 5s safety deadline.
- **`Painter` stroke styles, arcs, clip stack & text decorations (`render`, `text`)**:
  - Added `LineCap`, `LineJoin`, `Dash`, `StrokeStyle`, `PathBuilder::arc`, and `Painter::{save, restore, clip_rect, clip_path, stroke_path_with, stroke_line_with, stroke_rect_with, stroke_rounded_rect, stroke_rounded_rect_with, stroke_circle, stroke_circle_with, arc}` with CPU (`tiny-skia`) and GPU (`femtovg`) parity, plus multi-shadow and per-side `BorderSides` rendering in both backends.
  - Added `Text::{underline, strikethrough, letter_spacing}` and `TextSpan::{underline, strikethrough}` backed by `cosmic-text` across both software and GPU renderers.
- **Headless controllers & runtime keyboard focus ring (`input`, `reconcile`, `effect`, `app`, `accessibility`)**:
  - Added `SliderState`, `ListSelectionState`, `FocusEvent`, and `FocusState`.
  - Added per-surface runtime focus ring (`Tab`/`Shift+Tab`, `focus_order`, `Container::focus_scope(true)` focus trapping, pointer-down focusing, focused `Element::on_key` with bubbling to `Surface::on_key`, element-level `.ime(ImeConfig)` focus-driven IME synchronization with automatic `world_bounds` cursor-rect fallback and deduplicated Wayland commits, `EffectCtx::{focus, blur}`, `HeadlessRuntime::{focused_element, surface_ime_sync_count}`, and AccessKit focus synchronization).
- **Deterministic headless baselines (`app::headless`, `tests/layout-baseline.rs`)**:
  - Added `HeadlessRuntime::{clock, advance, advance_animations, surface_node_layout, surface_last_dirty_rects}`, `HeadlessNodeLayout`, `size_of` guardrails, and per-frame allocation baselines.

### Changed
- **3-Pass `Diff -> Layout -> Compose` reconciler & zero-alloc idle frames (`reconcile`, `render`)**:
  - Separated reconciliation into pure zero-geometry `Diff` (with zero-allocation in-place fast path), pure `Layout` (`layout/{stack,flex,grid}.rs` with node-resident `NodeLayoutCache` and pooled `LayoutScratch`), and pure `Compose` (world affines, dirty-rect comparison without duplicate snapshot fields, FLIP offsets, and `on_layout`) sharing a pooled `PassOutput` accumulator (`reconcile/pass.rs`), reducing `CommonProps<()>` from 408–472B to 176B, `Element<()>` from 520–584B to 368B, `RetainedNode<()>` from 584–648B to 560B, and steady-state idle/no-op heap allocations from 9 (`13496B`) to **0 (`0B`)**.

## [0.3.2] - 2026-12-02

### Breaking Changes
- **Uniform `Option<M>` event callbacks (`input`, `surface`, `render`)**:
  - Standardized all element and surface event handlers (`on_pointer_down`, `on_pointer_up`, `on_pointer_move`, `on_scroll`, `on_touch`, `on_gesture`, `on_tablet`, `on_key`, `on_ime`, `on_dnd`, `on_relative_pointer`) to take `impl Fn(Event) -> Option<M> + 'static` so handlers can selectively claim or ignore events consistently.
- **Typed `LogicalPx` scroll & gesture deltas (`input`)**:
  - Changed `ScrollEvent::{delta_x, delta_y}` and `GestureKind::{Swipe, Pinch}` `dx`/`dy` fields from raw `f32` to `LogicalPx` for unit consistency across the input API.
- **Typed `NormalizedPoint` gradients (`render::style`)**:
  - Added `NormalizedPoint` (`From<(f32, f32)>`) for `LinearGradient::{start, end}` and `RadialGradient::center`, and pre-sorted/clamped gradient stops on construction.
- **Consistent `Result<T>` telemetry & `sample_sensors` naming (`system`)**:
  - Renamed `SystemProviders::sample_temperatures` -> `sample_sensors`, and unified `/proc` and `/sys` samplers (`sample_cpu`, `sample_memory`, `sample_sensors`, `sample_battery`, `sample_disk`, `sample_network`, `sample_brightness`, `sample_gpu`, `sample_usb`, `os_info`, `hostname`, `uptime`, `load_average`) to return `Result<T>` instead of silently swallowing I/O errors.
- **Consistent D-Bus blocking suffix (`dbus`)**:
  - Renamed `DbusClient::get_property` -> `get_property_blocking` (matching `call_method_blocking` and `*_blocking` conventions across all domain clients) and guarded blocking waits with timeouts.
- **Consistent feature-gating on `wayland_ext`, `EffectCtx`, and `HeadlessRuntime` (`wayland_ext`, `effect`, `app`)**:
  - Gated `waywi::wayland_ext` types/subscriptions and their corresponding `EffectCtx` / `HeadlessRuntime` hooks behind their respective Cargo features (`session-lock`, `screencopy`, `foreign-toplevel`, `ext-workspace`, `gamma-control`, `color-management`), and deduplicated the 5 `Headless*Action`/`HeadlessDragStart` types into `pub use` aliases of canonical `effect::*` types.
- **Scale-aware `TextLayoutOptions` (`text`)**:
  - Added `pub scale: ScaleFactor` (default `ScaleFactor::ONE`) and `.scale(...)` builder to `TextLayoutOptions`; struct literals constructing `TextLayoutOptions` directly should use `..TextLayoutOptions::new(...)` or populate `scale`.
- **Acyclic module boundaries (`input`, `accessibility`, `surface`, `display`, `memory`, `sync`)**:
  - Moved `AccessibleRole` to `input::a11y` (still re-exported at `waywi::accessibility`, `waywi::input`, and `waywi::prelude`), removing the internal `accessibility::props` submodule.
- **Privacy metadata on `ClipboardSnapshot` and identity kinds on `PolkitIdentity` (`clipboard`, `dbus`)**:
  - Added `pub sensitive: bool` and `pub privacy_hint: Option<ClipboardPrivacyHint>` to `ClipboardSnapshot`.
  - Extended `PolkitIdentity` with `pub gid: Option<u32>` and `pub group_name: Option<String>` plus `PolkitIdentityKind` / `identity_kind()` / `display_name()` / `is_unix_user()` (supporting `unix-user`, `unix-group`, and `unix-netgroup`); struct literals constructing `ClipboardSnapshot` or `PolkitIdentity` directly should populate the new fields or use constructors (`PolkitIdentity::{unix_user, unix_group, unix_netgroup}`).

### Added
- **Clipboard privacy hints & secret publishing (`clipboard`, `wayland`, `effect`)**:
  - Added zero-allocation MIME privacy classification (`classify_clipboard_privacy`, `is_sensitive_clipboard_offer`, `is_metadata_mime`, `with_secret_privacy_hints`, `ClipboardPrivacyHint::{PasswordManager, Concealed, ExcludeFromHistory}`) recognizing `x-kde-passwordManagerHint`, `application/x-keepass*`, `application/x-password`, `x-special/gnome-copied-password`, `org.nspasteboard.ConcealedType`, `x-kde-clipboard-concealed`, `ExcludeClipboardContentFromMonitorProcessing`, `CanIncludeInClipboardHistory`, `org.nspasteboard.TransientType`, `org.nspasteboard.AutoGeneratedType`, and Qt Windows-MIME wrappers.
  - Added `ClipboardSensitivePolicy::{MetadataOnly (default), Ignore, ReadPayload}`, `ClipboardWatchOptions`, and `Clipboard::subscribe_with`; under the default `MetadataOnly` policy, sensitive Wayland offers never call `offer.receive()` or open a pipe and emit a redacted metadata-only `ClipboardSnapshot` (`sensitive = true`, empty `text`/`bytes`), with per-subscriber policy isolation when multiple subscriptions coexist.
  - Added `EffectCtx::{set_clipboard_secret_text, set_clipboard_primary_secret_text, set_clipboard_secret}` to advertise outbound secret entries with `x-kde-passwordManagerHint=secret`, `org.nspasteboard.ConcealedType`, and `ExcludeClipboardContentFromMonitorProcessing=1`.
- **Complete Polkit & `org.freedesktop.PolicyKit1` support (`dbus`)**:
  - Split Polkit support into focused acyclic modules (`src/dbus/polkit/{types,authority,helper,agent}.rs`) with full `org.freedesktop.PolicyKit1.Authority` coverage: `PolkitAuthorityFeatures`, `PolkitCheckFlags`, `PolkitImplicitAuthorization`, `PolkitSubject` (`UnixProcess`, `UnixSession`, `SystemBusName`, `Other`, `current_process`), `PolkitActionDescription`, `PolkitTemporaryAuthorization`, `PolkitAuthoritySnapshot`, `Dbus::polkit_authority` (watching `Changed` + `NameOwnerChanged`), and `PolkitClient::{cached_authority, authority_snapshot_blocking, enumerate_actions_blocking, check_authorization_with_blocking, cancel_check_authorization, enumerate_temporary_authorizations_blocking, revoke_temporary_authorizations, revoke_temporary_authorization_by_id}` plus `PolkitAuthResult::{is_dismissed, temporary_authorization_id, is_temporary}`.
  - Upgraded `org.freedesktop.PolicyKit1.AuthenticationAgent` with `PolkitAgentOptions` (`subject`, `locale`, `object_path`, `fallback` via `RegisterAuthenticationAgentWithOptions`), `Dbus::polkit_agent_with`, automatic re-registration when `polkitd` restarts, interactive multi-step PAM conversations (`PolkitAgentReply::StartSession`, `PolkitClient::{start_session, authenticate, submit_response, cancel}`), retry-on-failure keeping the cookie alive (`PolkitAgentEvent::AttemptFailed`), official `org.freedesktop.PolicyKit1.Error.Cancelled` D-Bus error replies, instant `CancelAuthentication` stream interception, and volatile zeroization of secrets before drop.
- **Deterministic multi-output headless inspection (`app::headless`)**:
  - Added `HeadlessRuntime::rendered_buffer_on(surface_key, output_id)` and made `HeadlessRuntime::rendered_buffer(surface_key)` / surface lookup deterministically select the lowest `OutputId`.
- **Sway keyboard layout events (`compositor`)**:
  - Parsed Sway `EVT_INPUT` (`0x8000_0015`) `xkb_layout` events (`SwayEvent::Input`) and mapped them to `CompositorEvent::KeyboardLayoutChanged`.
- **Dynamic Wayland capability refresh (`wayland`, `app`)**:
  - Added `WaylandEvent::CapabilitiesChanged` emitted on seat capability additions/removals, keymap layout availability transitions, and clipboard device termination so `ctx.capabilities()` stays up to date at runtime.

### Changed
- **Strictly-acyclic layered dependency DAG (`sync`, `memory`, `display`, `surface`, `input`, `system`)**:
  - Extracted Layer 0 `sync::EventFd`, `memory::MemoryConfig`/`GpuMemoryPolicy`, `display::RetainedSurfaceKey`, `surface::spec::SurfaceSpec`, and `input::a11y::AccessibleRole`, and made `InotifyRegistration` generic over `LoopHandle<'static, D>` to eliminate all upward/cyclic imports across Layers 0–4.
- **Unified Wayland pipe I/O (`wayland::pipe_io`)**:
  - Consolidated clipboard and Drag & Drop non-blocking `calloop` pipe readers/writers and MIME sanitization into `PipeIoTracker<M>` (~400 lines of duplicated state-machine code removed) and wired cleanup on early-exit event-loop paths.
- **Runtime, layout, renderer & text hot-path optimizations (`arena`, `subscription`, `reconcile`, `render`, `text`, `asset`, `wayland`)**:
  - Compacted `FrameSharedFn` from 32 bytes to 16 bytes, boxed large `SubscriptionSpec` variants, added `IntrinsicCache` turning nested `Length::Auto` layout from $O(2^D)$ to $O(N)$, scoped animation ticks with `AnimationTickScope`, made `BroadcastSlot` lazy, eliminated temporary `Vec` drains in `LoopInbox` and `tablet.rs`, capped `SurfaceShmPool` `pending_damage` at 16 rects with 25% resize growth headroom, cached `applied_scale_state` and `output_by_obj`, and diffed `update_surface_spec`.
  - Upgraded `SoftwareRenderer` with cached `tiny_skia::Mask` rounded/rotated clip parity, `Clip` stacking-context internal z-sorting, container `inherited_opacity` propagation, descending hit-node sort with early-exit, inset `Rect` borders, overflow-only `ImageFit::Cover`/`Original` clipping (skipping mask allocation when image bounds fit inside `local_rect`), 60-frame scratch shrink hysteresis, single-pass uncached `Canvas` pre-rasterization, and `div255`/opaque fast-path blitting.
  - Upgraded `GpuRenderer` with zero-copy `femtovg::rgb::FromSlice::as_rgba` uploads, reused `text_scratch_rgba`, LRU-capped canvas cache (`256`), single-pass global eviction, `Bgra8Unorm` zero-swizzle offscreen readback, exact `femtovg::Canvas::clip_path` clipping (with analytical shader fast-paths for rounded/rectangular clips and O(N) bounds-check skip for non-overflowing `Canvas` ops), geometric `ImageFit::Cover`/`Original` rect cropping (preserving parent rounded/rotated clips across all angles), and single-atlas UV sub-rect sampling for `ImageFilter::Nearest` sprites.
  - Replaced `cosmic-text` per-pixel closure blitting with direct row-wise `SwashCache::get_image` blitting, fast optical ink bounds, single-lookup split-borrow shaping, $O(1)$ steady-state fallback-font checks, `Option<Vec<TextSpan>>` on `Text`, zero-alloc SVG sniffing, and in-place RGBA premultiplication in PNG/WebP decoders.
- **Platform I/O, D-Bus & audio efficiency (`system`, `desktop`, `audio`, `compositor`, `control`, `dbus`)**:
  - Added stack-buffered `[u8; 64]` `sysfs` numeric readers and topology/buffer caching across `CpuSampler`, `DiskSampler`, `NetworkSampler`, and `GpuSampler`; switched `spawn_detached` to a single shared `eventfd` + `pidfd_open` reaper thread; added LRU icon cache eviction and zero-alloc ASCII entry search; added interruptible DDC settle waits and cached I2C bus discovery; moved subscribed `PrivacyMonitor` `/proc` scanning onto a background thread while keeping unsubscribed/oneshot queries synchronous; added persistent auto-reconnecting Unix sockets to `SwayClient`; added bounded concurrency (`8` in-flight) for multi-object D-Bus snapshots; reused the shared session bus in `GlobalShortcutsWorker` and host-only `TrayWorker`; and added path/theme caching plus reconnect loops across PipeWire, PulseAudio, and ALSA.
- **Documentation**: Updated `docs/{api,architecture,integrations,performance,reference,wayland}.md` and `CONTRIBUTING.md` for all `0.3.2` API, architecture, and lifecycle updates.

### Fixed
- **Critical runtime & concurrency bugs (`audio`, `dbus`, `timer`, `effect`, `control`, `desktop`)**:
  - Fixed PulseAudio mainloop callback deadlock, D-Bus 100% CPU spin on stopped/notified signals, $O(\text{elapsed}/\text{interval})$ repeating timer stall after system suspend, uncaught panics and unbounded queuing in `AsyncTaskWorker`, `LaneWorker`/`SharedDbusTimer` thread lifecycle and join on `DbusActionPool::drop`, orphan `polkit-agent-helper-1` cleanup on cancel/shutdown, dead `wd` leaks on `inotify` `ReadFlags::IGNORED`, and unbounded `reply_writers` / relative `XDG_RUNTIME_DIR` handling in `control::socket`.
- **Rendering, layout, memo, text, asset & a11y correctness (`render`, `reconcile`, `text`, `asset`, `input`, `accessibility`, `display`)**:
  - Fixed HiDPI software rounded-rect corner radius scaling, GPU `Canvas` local transform & clipping bounds, GPU rotated `Image` (`ImageFit::Cover`/`Original`) and `Canvas` losing parent rounded/circular `Clip` masks, `Element::memo` inside `Length::Auto` containers and sibling relocation/hit-test updates, `Surface::memo` reopening after popup dismissal, rich-text zero-alpha rendering, `TextInputState` UTF-8/single-line sanitization (`Cow`), asset reload/unload counter consistency, `select_primary_output` preference with negative-coordinate monitors, and accessibility `NodeId` wrap-around infinite loop / `input_enabled` / `local_position` parity (also removing dead `latest_tree` cloning in `AccessibilityBridge`).
- **Multi-seat & Wayland proxy lifecycle (`wayland`)**:
  - Fixed `SeatHandler::remove_capability` draining input devices from all seats instead of only the affected seat, wired per-pointer cleanup across `pointer_gestures`/`cursor_shape`/`pointer_constraints`, added complete per-seat teardown for `tablet-v2` pads/tools/tablets, pruned stale `gamma_control` outputs on hotplug, and ensured explicit proxy destruction on `Drop` for `WaylandIdleState` and `WaylandState` (`keyboards`/`pointers`/`touches`/`viewporter`/`fractional_scale_mgr`).

## [0.3.1] - 2026-11-28

### Breaking Changes
- **Unified `Fill` type on `Rect` and `Painter` (`render`)**:
  - `Rect::fill` and `Painter::{fill_rect, fill_rounded_rect, fill_circle, fill_path}` now accept `impl Into<Fill>` (`Fill::Solid(Color)`, `Fill::Linear(LinearGradient)`, `Fill::Radial(RadialGradient)`). Existing call sites passing `Color` continue to compile transparently via `From<Color> for Fill`, while code matching or reading internal `Fill` values must handle gradient variants.
- **New `Capability` variants (`capabilities`)**:
  - Added `Capability::ImageJpeg`, `Capability::AudioCapture`, `Capability::BackgroundEffect`, `Capability::ToplevelIcon`, `Capability::GammaControl`, and `Capability::ColorManagement`; exhaustive matches on `Capability` must cover these variants.
- **Structured `PipeWireNodeProps` parameter for `classify_pipewire_node` (`system::privacy`)**:
  - `classify_pipewire_node` now takes `PipeWireNodeProps<'_>` instead of 7 positional arguments so PipeWire link-graph topology (`linked_from_output_monitor`, `linked_from_screencast`) and authoritative protocol properties (`stream.capture.sink`, `stream.monitor`, `device.api`, `target.object`) govern Microphone vs. AudioCapture and Camera vs. ScreenShare classification.

### Added
- **Audio capture/monitor streaming & per-stream routing (`audio`)**:
  - Added `Audio::capture(key, target, config, map)` (`AudioCaptureTarget::{DefaultOutputMonitor, DefaultInput, SinkMonitor, Source, DeviceName}`, `AudioCaptureConfig`, `AudioCaptureFrame`) with real-time VU peak/RMS metering, dBFS peak level, and optional interleaved `f32` PCM output across PipeWire (`STREAM_CAPTURE_SINK`), PulseAudio (`@DEFAULT_MONITOR@`/`@DEFAULT_SOURCE@`), and ALSA (`Direction::Capture`). Capture workers spawn lazily on demand, suppress event-loop wakeups completely during sustained silence, coalesce buffered frames, and tear down immediately on unsubscribe.
  - Added `AudioClient::move_stream(direction, stream_id, device_id)` across PipeWire (`target.node`/`target.object` metadata) and PulseAudio (`move_sink_input_by_index` / `move_source_output_by_index`).
- **JPEG decoding (`image-jpeg`, `Capability::ImageJpeg`)**:
  - Added opt-in `image-jpeg` Cargo feature backed by `zune-jpeg` (`ImageFormat::Jpeg`) supporting baseline/progressive JPEG decoding (RGB, RGBA, and grayscale) into premultiplied RGBA8 across `AssetCache` and `EffectCtx::load_image*`.
- **Text overflow, custom/embedded fonts, rich spans & selection metrics (`text`, `effect`, `input`)**:
  - Added `TextOverflow::{Clip, EllipsisStart, EllipsisMiddle, EllipsisEnd}` and `Text::{overflow, ellipsis, max_lines}` (backed natively by `cosmic-text` `Ellipsize`), plus matching `TextLayoutOptions::{overflow, ellipsis, max_lines}`.
  - Added `EffectCtx::{load_font_bytes, load_font_static, load_font_file}` so applications can bundle custom UI/icon fonts via `include_bytes!` or load local font files; loaded custom fonts persist cleanly across `TextEngine::trim()` and fallback-storm rebuilds and sync automatically to the GPU renderer.
  - Added multi-style rich text spans (`TextSpan`, `Text::rich`, `Text::span`) supporting per-span color, font family/weight/style, and font size on both CPU and GPU renderers.
  - Added `TextSelectionMetrics`, `EffectCtx::{measure_text_selection, hit_test_text_byte}`, and `TextInputState::{clear_selection, delete_selection}` for full text selection, mouse drag highlighting, and copy/cut workflows.
- **Main-axis layout justification, flex weights & min/max size constraints (`render`, `input`, `reconcile`)**:
  - Added `Justify::{Start, Center, End, SpaceBetween, SpaceAround, SpaceEvenly}` with `Row::justify` and `Column::justify`.
  - Added `.flex(f32)` and `.min_width`, `.max_width`, `.min_height`, `.max_height`, `.min_size`, `.max_size` on `CommonProps` (all elements and containers), with an O(N) fast-path when `Justify::Start` and no flex children are present.
- **Linear/radial gradients & box shadows across CPU and GPU (`render`)**:
  - Added `GradientStop`, `LinearGradient`, `RadialGradient`, `Fill`, and `BoxShadow` (`Rect::shadow`), implemented with CPU (`tiny-skia`) and GPU (`femtovg`) parity across both `Rect` and `Canvas` (`Painter`), including automatic dirty/world bounds expansion for shadows without inflating hit-test bounds.
- **Zero-thread `inotify` filesystem watcher & generic background tasks (`system`, `effect`, `app`)**:
  - Added `FileWatch::{path, paths}` (`FileWatchEvent`, `FileWatchKind`) registered directly into `calloop::generic::Generic` via `rustix::fs::inotify` with zero background threads and parent-directory watching for files so atomic-rename editor saves never lose watches.
  - Added `EffectCtx::spawn_blocking(task, map)` backed by a lazy single worker thread waking `calloop` automatically via `ping` (and executing deterministically inline in `HeadlessRuntime`).
- **4 Additional Wayland Protocols (`wayland`, `wayland_ext`, `surface`, `effect`, `app`)**:
  - **Background blur (`background-effect`, `Capability::BackgroundEffect`)**: `ext_background_effect_v1` with declarative `BackgroundBlur::{None, Full, Region(Bounds)}` via `Surface::background_blur(bool)` / `Surface::background_blur_region(Option<Bounds>)`.
  - **Toplevel window icons (`toplevel-icon`, `Capability::ToplevelIcon`)**: `xdg_toplevel_icon_v1` with declarative `WindowIcon::{Name, Asset}` via `Surface::window_icon`, `Surface::window_icon_name`, and `Surface::clear_window_icon` (automatically center-padding non-square assets into square SHM icon buffers per spec).
  - **Display gamma & color temperature (`gamma-control`, `Capability::GammaControl`)**: `zwlr_gamma_control_manager_v1` with `GammaRamp` (`identity`, `from_temperature`, `from_rgb_scales`, `resample`), `kelvin_to_rgb_multipliers`, and `EffectCtx::{set_output_gamma, set_output_color_temperature, reset_output_gamma}` with automatic gamma restoration on reset/drop.
  - **Color management & HDR (`color-management`, `Capability::ColorManagement`)**: `wp_color_management_v1` with `ColorSpace::{Default, Srgb, DisplayP3, Rec2020Pq, LinearSrgb}`, `OutputColorInfo`, and declarative `Surface::color_space(ColorSpace)`.
  - Added `HeadlessRuntime` inspection hooks `surface_background_blur`, `surface_window_icon`, `surface_color_space`, `recorded_gamma_actions`, and `HeadlessGammaAction`.

### Fixed
- **Authoritative Linux telemetry & privacy classification (`system`, `audio`)**:
  - Upgraded `PrivacyMonitor` (`system::privacy`) to track PipeWire `ObjectType::Link` topology and upstream node classes (`Audio/Sink`, `Stream/Output/Audio`, `Audio/Source`, `Video/Source` hardware vs. screencast) plus `stream.capture.sink`, `stream.monitor`, `media.role`, `device.api`, and `target.object` updates in `Node::info`, preventing output-monitor streams (such as `waywi-capture`, OBS desktop audio, or CAVA) from being misclassified as `Microphone` and preventing hardware webcams whose names contain `"screen"` from being misclassified as `ScreenShare`.
  - Tightened `/proc/<pid>/fd` device matching in `system::privacy` to strict `/dev/snd/pcmC<card>D<dev>c` and `/dev/video<digits>` formats (ignoring `" (deleted)"` suffixes).
  - Filtered WayWi's internal `waywi-capture` stream from mixer `AudioSnapshot::streams` in both PipeWire and PulseAudio backends, and added `target.object` parsing alongside `node.target`/`target.node` in PipeWire stream metadata.
  - Upgraded `classify_interface` (`system::network`) to consult authoritative kernel `sysfs` facts (`type`, `wireless/`, `uevent` `DEVTYPE`, `bridge/`, `tun_flags`, and backing hardware `device/`) before falling back to interface name prefixes.
  - Tightened `is_whole_block_device` (`system::disk`) to exclude stacked device-mapper (`dm-*`), `zram*`, `mmcblk*boot*`/`rpmb`, and `md*p*`/`nbd*p*`/`xvd*<digit>` partitions from whole-disk I/O totals.

## [0.3.0] - 2026-11-27

### Breaking Changes
- **Extended `TouchEvent` and `ScrollEvent` fields (`input`)**:
  - `TouchEvent` now includes `phase: TouchPhase` (`Down`, `Move`, `Up`, `Cancel`), `shape: Option<(f32, f32)>`, `orientation: Option<f32>`, and `modifiers: Modifiers` (matching `wl_touch` full contact lifecycle).
  - `ScrollEvent` now includes `source: ScrollSource` (`Wheel`, `Finger`, `Continuous`, `WheelTilt`, `Unknown`), `stop_x: bool`, and `stop_y: bool` (matching `wl_pointer.axis_source` and `wl_pointer.axis_stop`), and now implements `Default`. Code constructing `TouchEvent` or `ScrollEvent` struct literals directly must populate these fields (or use `..Default::default()` for `ScrollEvent`).
- **Extended D-Bus snapshot and option structs (`dbus`)**:
  - `MprisSnapshot` now includes `rate: f64`, `minimum_rate: f64`, and `maximum_rate: f64` (dropping `Eq` on `MprisSnapshot`/`MprisEvent` due to `f64`, while preserving `PartialEq` and `Default`).
  - `UDisksDrive` now includes `smart: Option<Box<UDisksSmartHealth>>` (dropping `Eq` on `UDisksDrive`/`UDisksSnapshot` due to `f64` temperature, while preserving `PartialEq` and `Default`).
  - `NmActiveConnection` now includes `vpn: bool` and `vpn_state: Option<NmVpnState>`, and `WifiConnectOptions` now includes `enterprise: Option<WifiEnterpriseOptions>` (both implement `Default`).
- **New `SurfaceKind::SessionLock` variant (`surface`)**:
  - Added `SurfaceKind::SessionLock` for native `ext_session_lock_v1` lockscreen surfaces; exhaustive `match` expressions on `SurfaceKind` must now cover `SessionLock`.
- **Extended `MemoryConfig` fields (`app::memory`)**:
  - `MemoryConfig` now includes `text_max_mapped_font_files: usize` and `gpu_memory_policy: GpuMemoryPolicy`. Struct literals constructing `MemoryConfig` directly must populate these fields (or use presets/builders or `..MemoryConfig::default()`).

### Added
- **GPU memory allocation policy & bounded mapped font reclamation (`app`, `render`, `text`)**:
  - Added backend-agnostic `GpuMemoryPolicy` (`MemoryUsage`, `Minimal`, `Performance`, re-exported at the crate root and `waywi::prelude`) and `MemoryConfig::{gpu_memory_policy, text_max_mapped_font_files}` builders.
- **VSync-paced Animation Mechanism & Retained Transitions (`animation`, `reconcile`, `app`)**:
  - Added zero-dependency, stack-allocated animation primitives in `waywi::animation` (re-exported in `waywi::prelude`): `Easing` (`Linear`, `Quad*`, `Cubic*`, `QuartOut`, `ExpoOut`, `BackOut`, `CubicBezier`), `Lerp` (`f32`, `f64`, `LogicalPx`, `Percent`, `Point`, `LogicalSize`, `Bounds`, `Color`, `Transform`), `SpringConfig`, `Spring` (sub-stepped `<= 4ms` integration with automatic settled detection), `Tween<T>`, `Animated<T>`, and `TransitionSpec`.
  - Added `Animation::frames(key, |now| ...)` synchronized directly to Wayland `wl_surface.frame` VSync callbacks (tracking monitor refresh rates natively and dropping to 0% idle CPU/GPU wakeups when DPMS off, occluded, or unsubscribed), plus deterministic delivery in `HeadlessRuntime::step_at`.
  - Added opt-in retained transitions `.transition_opacity(TransitionSpec)` and `.transition_transform(TransitionSpec)` evaluated directly on `RetainedNode`s on per-surface `wl_surface.frame` VSync (using single-pass `local_affine` propagation safe across `Transform::scale(0.0)`, overshoot-clamped opacity, and NaN-guarded springs) without rebuilding `Application::view(state)`, stopping automatically when settled, plus `HeadlessRuntime::tick_animations_at`.
- **10 Cross-Compositor Wayland Desktop Protocols (`wayland`, `wayland_ext`, `input`, `surface`, `effect`, `capabilities`, `app`)**:
  - **Server-side cursor shapes (`cursor-shape`, `Capability::CursorShape`)**: `wp_cursor_shape_v1` (v1..=2) with `CursorShape` (all standard CSS/Wayland shapes plus `CursorShape::Hidden` via `wl_pointer.set_cursor(None)`), declarative `Element::cursor` & `Surface::cursor` with `InputMode::Selective` region inclusion, single-pass hit-testing, O(1) fast-path when unused, and unified deduplication.
  - **Native session lockscreen (`session-lock`, `Capability::SessionLock`)**: `ext_session_lock_v1` with `SurfaceKind::SessionLock`, `Surface::session_lock(key, output)`, `SessionLock::subscribe` (`SessionLockEvent::{Locked, Finished}`), automatic `lock()` acquisition, atomic `ack_configure` on buffer attach/commit, and guaranteed lock-surface teardown before `unlock_and_destroy()`.
  - **Screen & region pixel capture (`screencopy`, `Capability::Screencopy`)**: Non-blocking `EffectCtx::capture_screen(ScreencopyTarget, overlay_cursor, map)` preferring `ext_image_copy_capture_v1` + `ext_output_image_capture_source_manager_v1` and falling back to `zwlr_screencopy_manager_v1`, preserving lossless `WaywiError` variants and normalizing SHM pixel formats (`Argb8888`/`Xrgb8888`/`Abgr8888`/`Xbgr8888`), `y_invert`, and all 8 `wl_output::Transform` orientations into top-to-bottom RGBA8 `ScreencopyFrame` (`pixel_rgba`, `pixel_color`) with immediate SHM cleanup.
  - **Foreign toplevel window management (`foreign-toplevel`, `Capability::ForeignToplevel`, `Capability::ForeignToplevelControl`)**: Prefers `zwlr_foreign_toplevel_management_v1` (listing + state + `EffectCtx::{activate_toplevel, close_toplevel, set_toplevel_minimized, set_toplevel_maximized, set_toplevel_fullscreen}`) with automatic fallback to `ext_foreign_toplevel_list_v1` via `ForeignToplevel::subscribe` (coalesced per wakeup, zero allocations when unsubscribed).
  - **Standard workspaces (`ext-workspace`, `Capability::ExtWorkspace`)**: `ext_workspace_v1` with coalesced atomic `done`-synchronized `ExtWorkspace::subscribe` (`ExtWorkspaceSnapshot`, `ExtWorkspaceGroupInfo`, `ExtWorkspaceInfo`, `ExtWorkspaceState`, `ExtWorkspaceCapabilities`) and single-`commit()` batched mutations `EffectCtx::{activate_ext_workspace, deactivate_ext_workspace, create_ext_workspace, remove_ext_workspace}`.
  - **Core Drag & Drop (`Capability::DragAndDrop`)**: Built-in `wl_data_device_manager` / `wl_data_device` incoming and outgoing DnD (`DndAction`, `DndEvent::{Enter, Motion, Leave, Drop, DropError}`, `Surface::dnd_mime_types`, `Surface::on_dnd`, `EffectCtx::start_drag`) driven by zero-thread `calloop::generic::Generic` non-blocking FD sources with strict MIME filtering and `wl_data_offer.finish()` sent strictly after clean bounded EOF.
  - **XDG window decorations (`Capability::XdgDecoration`)**: Built-in `zxdg_decoration_manager_v1` negotiation (`WindowDecoration::{Server, Auto, Client, None}`, defaulting to `Server`, configured via `Surface::decoration`).
  - **Per-surface idle inhibition (`idle-inhibit`, `Capability::IdleInhibit`)**: Declarative `Surface::inhibit_idle(bool)` managing `zwp_idle_inhibit_manager_v1` / `zwp_idle_inhibitor_v1` automatically with surface lifecycle.
  - **Virtual keyboard (`virtual-keyboard`, `Capability::VirtualKeyboard`)**: `zwp_virtual_keyboard_v1` (`VirtualKeyState`, `EffectCtx::{virtual_key, virtual_modifiers, virtual_keymap}`) with lazy device creation, automatic rewound `memfd` XKB keymap upload, and seat-removal cleanup.
  - **Pointer constraints & relative pointer (`pointer-constraints`, `Capability::PointerConstraints`, `Capability::RelativePointer`)**: `zwp_pointer_constraints_v1` (`PointerConstraintMode::{None, Locked, Confined}`, `Surface::pointer_constraint`) and `zwp_relative_pointer_v1` (`RelativePointerEvent`, `Surface::on_relative_pointer`).
  - **Honest `HeadlessRuntime` testing hooks (`app::headless`)**: Added `set_synthetic_screencopy`, `recorded_toplevel_actions`, `recorded_ext_workspace_actions`, `recorded_virtual_keyboard_actions`, `recorded_drag_starts`, and corresponding `HeadlessToplevelAction` / `HeadlessExtWorkspaceAction` / `HeadlessVirtualKeyboardAction` / `HeadlessDragStart` record types.
- **Comprehensive D-Bus desktop services & enhancements (`dbus`, `subscription`, `app`)**:
  - **Polkit Authentication Agent & Authority (`dbus.polkit()`, `Dbus::polkit_agent`)**: Native `org.freedesktop.PolicyKit1.AuthenticationAgent` server driving `polkit-agent-helper-1` on background threads (`PolkitAuthRequest`, `PolkitAgentReply`, `PolkitAgentEvent`, `PolkitIdentity`) plus `PolkitClient::check_authorization_blocking`.
  - **Hardware sensors (`dbus.sensors()`, `Dbus::sensors`)**: Zero-polling `net.hadess.SensorProxy` (`iio-sensor-proxy`) accelerometer orientation, ambient light, and proximity subscription with automatic claim/release lifecycle (`SensorOrientation`, `LightLevelUnit`, `SensorProxySnapshot`).
  - **Expanded XDG Desktop Portals (`dbus.portal()`)**: Added race-free `Request.Response` support for `OpenURI` (`open_uri`, `open_file_uri`, `open_directory`), `Screenshot` (`screenshot_blocking`, `pick_color_blocking`), `FileChooser` (`open_file_blocking`, `save_file_blocking`), `Inhibit` (`inhibit_blocking`, `close_request`), `Trash` (`trash_file_blocking`), `Background` (`request_background_blocking`), and `ScreenCast` (`screencast_start_blocking`, `close_session`).
  - **systemd, timedate1, hostname1 & locale1 (`dbus.systemd()`, `dbus.timedate()`, `dbus.hostname()`, `dbus.locale()`, `Dbus::systemd_units`, `Dbus::timedate`)**: User & system unit monitoring + `start_unit`/`stop_unit`/`restart_unit`/`reload_unit`/`enable_units`/`disable_units`/`daemon_reload`, timezone/NTP/RTC control, host/hardware metadata, and locale/X11 keymap configuration.
  - **AccountsService, Fprintd, GameMode, Secret Service, fwupd & PackageKit**: Added `dbus.accounts()` / `Dbus::accounts`, `dbus.fprint()` / `Dbus::fprint_verify` (auto claim/verify/release), `dbus.gamemode()` / `Dbus::gamemode`, `dbus.secrets()` (`org.freedesktop.secrets` plain-session keyring search/read/store/delete), `dbus.fwupd()` / `Dbus::fwupd`, and `dbus.packagekit()` (`check_updates_blocking`).
  - **CUPS, KDE Connect, Colord & Avahi**: Added `Dbus::cups` (`org.cups.cupsd.Notifier`), `dbus.kdeconnect()` / `Dbus::kdeconnect` (`ping`, `ring`, `share_url`, `share_text`), `dbus.colord()` / `Dbus::colord` (`make_profile_default`), and `dbus.avahi()` (`snapshot_blocking`, zero-polling `browse_services_blocking`).
  - **Existing D-Bus module enhancements**:
    - `NotificationsClient`: added client-side `OutgoingNotification`, `send`, `send_blocking`, and `close_notification`.
    - `TrayClient`: added `about_to_show_blocking` and `submenu_layout_blocking`, invoking `com.canonical.dbusmenu.AboutToShow` before `GetLayout`.
    - `MprisClient`: added `raise`, `quit`, `set_rate`, and `open_uri` plus playback rate metadata on `MprisSnapshot`.
    - `NetworkManagerClient`: added VPN state/helpers (`NmVpnState`, `active_vpns`, `saved_vpns`, `activate_vpn`, `deactivate_vpn`), Wi-Fi Hotspot (`HotspotOptions`, `start_hotspot`), WPA-Enterprise (`WifiEnterpriseOptions`), and `Dbus::nm_secret_agent` / `reply_secret_agent`.
    - `BluetoothClient`: added `connect_profile`, `disconnect_profile`, and `obex_send_file` (`org.bluez.obex`).
    - `UDisksClient`: added ATA S.M.A.R.T. health (`UDisksSmartHealth`) and `UDisksFormatOptions` / `format_block`.
- **Full Touchscreen (`wl_touch`) support (`input`, `wayland`, `reconcile`, `app`)**:
  - Added `TouchPhase`, `Element::on_touch`, `Surface::on_touch`, and `HeadlessRuntime::touch_surface`.
  - Implemented complete `TouchHandler` wiring (`down`, `motion`, `up`, same-frame atomic `shape` and `orientation` enrichment, and `cancel` draining all active contacts) with per-contact capture across `RetainedSurface` reconciliations.
  - Added primary-touch pointer fallback: unclaimed primary contacts automatically drive `on_click`, `on_click_sound`, `on_pointer_down`, `on_pointer_move`, and `on_pointer_up` (so standard buttons and sliders drag smoothly on touchscreens without double-firing when claimed by `on_touch`).
- **Touchpad scroll metadata & `zwp_pointer_gestures_v1` (`input`, `wayland`, `capabilities`, `reconcile`, `app`)**:
  - Added `ScrollSource`, `stop_x`/`stop_y` kinetic-scroll stop flags on `ScrollEvent`, and `HeadlessRuntime::scroll_surface_event`.
  - Added opt-in Cargo feature `pointer-gestures`, `Capability::PointerGestures`, `GesturePhase`, `GestureKind` (`Swipe`, `Pinch`, `Hold`), `GestureEvent`, `Element::on_gesture`, `Surface::on_gesture`, `HeadlessRuntime::gesture_surface`, and full `zwp_pointer_gestures_v1` (v1..=3) protocol support.
- **Native Pen Tablet / Stylus & Pad (`zwp_tablet_manager_v2`) support (`input`, `wayland`, `capabilities`, `reconcile`, `app`)**:
  - Added opt-in Cargo feature `tablet`, `Capability::TabletInput`, `TabletId`, `TabletToolId`, `TabletPadId`, `TabletToolType`, `TabletToolAxes` (`pressure`, `distance`, `tilt`, `rotation`, `slider`, `wheel_degrees`, `wheel_clicks`), `TabletToolEventKind`, `TabletToolEvent`, `TabletPadAxisSource`, `TabletPadEventKind` (`Enter`, `Leave`, `Button`, `ModeSwitch`, `Ring`, `Strip`, `Dial`), `TabletPadEvent`, `TabletEvent`, `Element::on_tablet`, `Surface::on_tablet`, and `HeadlessRuntime::tablet_surface`.
  - Implemented full `zwp_tablet_manager_v2` (v1..=2) protocol binding with frame-atomic stylus tool batching, per-tool stroke capture, proper `destroy()` lifecycle on `removed` and drop, and automatic pointer fallback (hover, left-click/drag, barrel buttons -> right/middle/side) for unclaimed stylus actions on standard widgets.

### Changed
- **Fallback-font reclamation, GPU `MemoryHints`, and SHM pool shrinking (`text`, `render`, `wayland`)**:
  - `TextEngine::trim()` now rebuilds `cosmic_text::FontSystem` from the unmapped static `fontdb::Database` (releasing all mmapped system font files without re-scanning Fontconfig), and `TextEngine::finish_frame()` automatically reclaims mmapped fallback fonts at end-of-frame when an unknown Unicode codepoint triggers an exhaustive fallback scan past `text_max_mapped_font_files` (`32` balanced, `16` low_memory, `64` high_throughput; `0` disables auto-reclaim) while preserving warm `buffer_cache` and `swash_cache`.
  - `GpuContext::new()` now forwards `MemoryConfig::gpu_memory_policy` to `wgpu::DeviceDescriptor.memory_hints` (`MemoryUsage` 8–64 MiB blocks for `balanced()`, `Minimal` 4–16 MiB for `low_memory()`, `Performance` 128–256 MiB for `high_throughput()`), and `GpuContext::trim_offscreen()` polls `wgpu::Device` non-blockingly.
  - `SurfaceShmPool::trim_idle_slots()` now closes oversized or double-buffered `memfd` mappings (without truncating) while keeping right-sized single-slot pools warm, and `acquire_for_draw()` automatically replaces oversized idle `memfd` pools when a surface shrinks by >2× (above 64 KiB).
- **Zero-thread clipboard pipe I/O (`wayland`)**: Migrated `clipboard` pipe reads and writes onto non-blocking `calloop::generic::Generic` FD sources and bounded timers matching Drag & Drop.
- **Documentation**: Updated `README.md` and `docs/{architecture,api,integrations,performance,reference,wayland}.md` for `v0.3.0`.

## [0.2.2] - 2026-11-25

### Fixed
- **Wayland layer-shell close, output hotplug & safe teardown (`wayland`, `app`, `reconcile`)**:
  - Split `WaylandEvent::SurfaceClosed` into `WindowCloseRequested`, `PopupDismissed`, and `LayerClosed` so `zwlr_layer_surface_v1.closed` (e.g. monitor OSD HDR/VRR mode switch, DisplayPort re-train, or DPMS deep sleep) tears down the layer surface and its child popups without setting `quit_requested = true`.
  - Moved `WaylandState::refresh_outputs()` into `WaylandEvent::OutputsChanged` dispatch so destroyed `wl_output`s are refreshed after `smithay-client-toolkit` removes them from `output_state` instead of leaving released proxies behind.
  - Enforced GPU-before-Wayland teardown ordering (`drop_surface_target` before `destroy_surface`) across surface removal, dismissal, and shutdown; dismissed orphan `xdg_popup`s cleanly when their parent layer surface is unmapped; and tracked `wl_seat` identity in `WaylandIdleState` so idle notifications rebind on seat replacement.
- **Memoization invalidation on output, resize, and scale changes (`render`, `app`)**: Added `MemoStore::{invalidate_all, invalidate_surface}` and invoked them on `OutputsChanged`, `SurfaceConfigured` size changes, `SurfaceScaleChanged`, and `LayerClosed` (plus `HeadlessRuntime::simulate_surface_configure`), preventing `Surface::memo(Output::All)` and nested `Element::memo` entries from disappearing or keeping stale layouts on newly created or resized outputs.
- **GPU Wayland presentation, `wl_shm` isolation & frame pacing (`render`, `wayland`, `app`)**:
  - Replaced ambiguous `bool` GPU present results with `WaylandPresentOutcome { Committed, Deferred, FallbackToShm }` and `WaylandPresentTarget`.
  - Switched `GpuRenderer::present_wayland_surface` to acquire swapchain textures *before* encoding `femtovg::Canvas` commands, recreate `WaylandGpuTarget` on `CurrentSurfaceTexture::Lost`, and never fall back to `wl_shm` on a `wl_surface` already bound to a GPU swapchain.
  - Gated redraws and reclaimable image re-decodes on `wl_surface.frame` pacing (arming the frame callback only right before commit) while clearing `frame_pending` on every compositor `configure`, integer/fractional scale change, and `OutputsChanged` so surfaces stay at zero idle redraws during DPMS off/fullscreen occlusion without stalling across mode transitions.
- **Reclaimable `SoundAsset` cache & self-healing audio playback (`audio`, `app`)**:
  - Added `SoundSource` (`File`, `EncodedBytes`, `Preset`) and `SoundAssetStore::trim_reclaimable()` so `CoreEngine::trim_memory()` and LRU cache eviction release decoded PCM buffers while keeping live `SoundAsset` handles valid for transparent on-demand re-decoding (matching `AssetCache`).
  - Added `PlaybackDriver::is_alive()` with automatic lazy driver respawn on `AudioPlayer::enqueue_play`, a `.state_changed(...)` listener on PipeWire SFX streams, clean exit on PulseAudio `Failed`/`Terminated` states, and immediate dead-handle reset on unrecoverable ALSA `writei` failures.

## [0.2.1] - 2026-11-24

### Breaking Changes
- **Runtime & `EffectCtx` (`app`, `effect`, `render`)**:
  - `Application::init` and `Application::update` now take `&mut EffectCtx<'_, Self::Message>` instead of an untyped `&mut EffectCtx<'_>`.
  - `EffectCtx::after(delay, msg)` now takes `msg: M` directly instead of a closure; `load_image_async` and `request_activation_token` no longer require `Send` on callbacks/messages.
  - Removed duplicate `App::start` (use `App::run`).
  - Standardized `EffectCtx` image lifecycle methods to `reload_image`, `set_image_retention`, `image_retention`, `evict_image_pixels`, and `unload_image` (replacing the `*_asset_*` names).
  - Removed 9 redundant `EffectCtx::*_sound*` wrappers (use `ctx.player()?`) and `EffectCtx::{set_ddc_brightness, privacy_snapshot}` (use `ctx.system()`).
  - Gated all clipboard setters on `EffectCtx` consistently under the `clipboard` feature.
  - `ActiveRenderer::from_preference` now returns `Result` and fails with `WaywiError::UnsupportedCapability` when an explicitly requested `RendererPreference::Gpu` or `RendererPreference::Software` backend is unavailable.
- **Geometry, Display, Surface & Elements (`geometry`, `display`, `surface`, `render`, `image`, `sprite`)**:
  - Replaced `geometry::Rect` and `GeoRect` with `Bounds`; removed `Size::px` (use `Size::new` or `(w, h)` tuples); renamed `display::Transform` -> `OutputTransform`.
  - Removed PascalCase `Anchor::{Top, Bottom, Left, Right}` duplicates (use bitflags such as `Anchor::TOP | Anchor::LEFT`).
  - Removed the 6 `Surface` popup passthrough setters in favor of `Surface::positioner(PopupPositioner::new(...))`; changed default `PopupPositioner` anchor/gravity to `PopupAnchor::BottomLeft` / `PopupGravity::BottomRight`.
  - Removed `CommonProps::element_key` (use `.key`), dead element-level `.on_key` (use `Surface::on_key`), `Image::source_rect` (use `.region`), `Text::optical_bounds` (use `.bounds_mode(TextBoundsMode::Optical)`), and `DecodedGifFrame`.
  - Changed `SpriteSheet::frame_size` to take pixel integers `(u32, u32)`, made `Canvas::new(size, draw)` draw directly without caching by default (pass `.cache_key(...)` to opt in), and unified `.on_click_sound` / `.on_hover_sound` onto `impl Into<SoundPlay>` (removing `.on_click_sound_volume` / `.on_hover_sound_volume`).
- **Audio (`audio`)**:
  - Replaced the 27 per-target methods on `AudioClient` with 10 target-based methods (`set_volume`, `set_volume_percent`, `adjust_volume`, `set_channel_volumes`, `set_balance`, `set_mute`, `toggle_mute`, `set_default_device`, `set_port`, `set_card_profile`) taking `AudioTarget` / `AudioPortTarget` / `AudioDirection`.
  - Merged `AudioCapture` into `AudioStream`, moved volume/mute/channel fields on `AudioDevice` and `AudioStream` into `AudioVolume`, switched `Audio::subscribe` to emit `Arc<AudioSnapshot>`, and renamed `Audio::subscribe_events` -> `Audio::events`.
- **D-Bus (`dbus`)**:
  - Removed `zbus::blocking::Connection` and all blocking D-Bus helpers.
  - Replaced the 81 flat methods on `DbusClient` with 13 domain clients (`mpris`, `nm`, `bluetooth`, `udisks`, `logind`, `tray`, `notifications`, `power_profiles`, `upower`, `modem`, `portal`, `screensaver`, `geoclue`).
  - Removed `set_property_value`, `call_method_unit`, `drain_action_results`, `last_action_*`, and the duplicate `GlobalShortcuts` struct (use `Dbus::global_shortcuts`).
- **System & Desktop (`system`, `desktop`)**:
  - Replaced raw `f64` disk byte-rate fields with `DataRate`.
  - Split `SystemProviders` (`sample_*`) from internal typed `SystemSamplers<M>` (removing `Box<dyn Any>`).
  - Made `system::hardware::set_backlight_percent` pure sysfs (use `EffectCtx::set_backlight_percent` for sysfs-first with shared logind D-Bus fallback).
  - Collapsed `DesktopEntry::launch*` and `spawn_detached*` variants onto `LaunchOptions` and `SpawnOptions` (`spawn_with`, `spawn_shell`), and removed the 7 redundant `xdg_*` free functions in favor of `XdgBaseDirs`.
- **Compositor, Control & Prelude (`compositor`, `control`, `lib`, `prelude`)**:
  - Removed crate-root `waywi::{hyprland, sway}` aliases (use `waywi::compositor::{hyprland, sway}`).
  - Unified `switch_workspace` onto `WorkspaceTarget<'_>`, removed `sway::WorkspaceRef` and redundant Hyprland workspace/keyboard helpers, and renamed `WorkspaceRefJson` -> `HyprlandWorkspaceRef`.
  - Unified `Control::socket` onto `ControlRequest -> M` and removed `Control::socket_requests`.
  - Pruned internal/leaf types from `waywi::prelude`.

### Added
- **Memory configuration presets & manual trimming (`app`, `effect`, `render`, `asset`, `text`, `audio`, `dbus`, `wayland`)**: Added `MemoryConfig` (`MemoryConfig::balanced()`, `MemoryConfig::low_memory()`, `MemoryConfig::high_throughput()`, plus builders for `default_buffer_retention`, `default_asset_retention`, `arena_limits`, `text_cache`, `load_system_fonts`, `software_scratch_bytes`, `canvas_cache_bytes`, `gpu_cache`, `sound_cache_bytes`, `icon_lookup_max_entries`, `dbus_cache_snapshots`, and `dbus_idle_disconnect`), `App::memory(config)`, `HeadlessRuntime::{with_memory, memory_config, trim_memory}`, and `EffectCtx::{memory_config, trim_memory}`. Calling `ctx.trim_memory()` immediately trims reclaimable decoded image pixels, renderer text/canvas/scratch/GPU caches, `FrameArenaPool`, `MemoStore`, system/D-Bus caches, sound cache, and idle `wl_shm` pools.
- **Static image loading & builder ergonomics (`effect`, `geometry`, `image`, `sprite`, `surface`)**: Added `EffectCtx::{load_image_static, load_image_static_sized}` backed by `AssetSource::StaticBytes`, `SpriteSheet::grid(asset, cols, rows)`, `Surfaces::none()`, `From<(W, H)> for Size`, `From<LogicalSize> for Size`, `From<LogicalPx> for Edges`, `From<(LogicalPx, LogicalPx)> for Edges`, `From<(u32, u32, u32, u32)> for SourceRect`, and crate-root re-exports for `ErrorKind`, `MemoryConfig`, and `OutputTransform`.
- **Unified compositor events & workspace targeting (`compositor`)**: Added `Compositor::subscribe`, `CompositorEvent`, `CompositorClient` enum (`Hyprland`, `Sway`), `WorkspaceTarget<'a>` (`Id`, `Name`, `Relative { delta, existing_only }`, `Previous`), and `KeyboardLayoutSwitch` (`Next`, `Prev`, `Index(u32)`).
- **Target-based audio & sound API (`audio`)**: Added `SoundId`, `SoundPlay` (with `From` conversions for `SoundAsset`, `(SoundAsset, f32)`, `SoundPreset`, `(SoundPreset, f32)`), `AudioDirection`, `AudioTarget`, `AudioPortTarget`, `AudioVolume`, and `AudioPlayer::{unload, clear_cache, play_at, play_trigger}` with LRU cache limits.
- **Domain-grouped `DbusClient` API & typed action replies (`dbus`)**: Added 13 lightweight `Copy` domain clients (`mpris`, `nm`, `bluetooth`, `udisks`, `logind`, `tray`, `notifications`, `power_profiles`, `upower`, `modem`, `portal`, `screensaver`, `geoclue`), `DbusActionReply`, `WifiConnectOptions`, `UDisksMountOptions`, `PowerAction`, `BluetoothAgentReply`, and `DbusClient::trim_cache()`.
- **Unified desktop launch/spawn options & bounded icon lookup (`desktop`, `system`)**: Added `LaunchOptions`, `SpawnOptions`, `spawn_with`, `spawn_shell`, `XdgBaseDirs::{application_dirs, icon_dirs, sound_dirs}`, `XdgIconLookup::{with_max_entries, set_max_entries, clear, clear_results}`, `sample_privacy_oneshot()`, `BatterySnapshot`, and `ThermalSnapshot`.
- **Default control socket subscription (`control`)**: Added `Control::default_socket` and made `ControlRequest: Clone + Send + Sync + Deref<Target = str>`.

### Changed
- **Shared runtime engine & default surface resolution (`app`, `surface`, `render`, `error`)**: Extracted shared `CoreEngine<M>` across `LoopRuntime` and `HeadlessRuntime`, boxed `ElementKind::Sprite`, resolved empty surface `title`/`namespace` from `App::name` and omitted `buffer_retention` from `MemoryConfig::default_buffer_retention`, and updated `From<std::io::Error>` to wrap `WaywiError::Io` losslessly.
- **Documentation**: Updated `README.md` and all `docs/*.md` guides for `v0.2.1`.

### Fixed
- **Memoization & arena stability (`arena`, `render`)**: Fixed `FrameArenaPool` slab pinning under `Element::memo` / `Surface::memo` capturing closures by storing capturing `FrameSharedFn` closures in `Rc<F>` (keeping the zero-alloc ZST fast path), added parent-child `MemoId` dependency tracking so nested `Element::memo` entries survive `MemoStore::prune_stale()`, and eliminated double-hashing when pre-hashed `ElementKey`/`SurfaceKey`/`SubscriptionKey` values pass through `Into*Key`.
- **CPU wakeups, idle teardown & blocking calls (`dbus`, `audio`, `compositor`, `accessibility`, `app`, `wayland`, `system`, `control`)**:
  - Replaced `TrayWorker`'s unfiltered session-bus signal subscription with 3 targeted match rules and coalesced bursts in `ServiceWatchWorker`, `PowerProfilesWorker`, and `LogindWorker`.
  - Added lock-free `AtomicBool` pending checks and `stop_if_idle()` teardown on `AudioClient`; fixed `AudioPlayer` `RodioDriver` to play `Arc<[f32]>` without cloning, ALSA playback to release idle `PCM` handles after 2s, and PulseAudio playback to drain latency before corking.
  - Unified Hyprland and Sway event streams onto a shared non-blocking `StreamWorkerHandle`, fixing Sway's 2-second `Drop` stall and bounded `read_frame` allocation against oversized headers.
  - Gated `AccessibilityBridge::sync` behind screen-reader activation state so idle apps pay zero tree-build cost; stopped `OutputsChanged` from overwriting runtime-probed IPC/GPU/audio flags or invoking blocking D-Bus portal queries; eliminated per-message `wl.outputs.clone()` in `LoopRuntime::run_effect`; added zero-clone single-subscriber delivery in `BroadcastSlot`; wired `AsyncAssetWorker` draining in `HeadlessRuntime`; fixed `WaylandState::present_surface_with` to propagate render errors; fixed `DbusActionOutbox` duplicate replay on attach; fixed `kdeglobals` icon theme parsing to respect the `[Icons]` section; fixed `DesktopEntry::launch_action` to honor `Terminal=true`; and tracked/cleaned up slow-client control reply writer tokens on socket removal.

## [0.1.11] - 2026-11-23

### Added
- **Per-channel volumes, spatial channel maps & surround-aware L/R balance (`audio`)**: `AudioClient::set_volume_linear`, `set_source_volume_linear`, `set_stream_volume_linear`, and `set_capture_volume_linear` now scale existing per-channel linear volumes proportionally (`pa_cvolume_scale` semantics, preserving stereo and multi-channel balance even across `0.0` via a cached non-zero channel template) across PipeWire, PulseAudio, and ALSA. Added `AudioChannelPosition` (`is_left`, `is_right`, `is_center_or_lfe`, `is_front`, `is_rear`, `short_name`, `default_map_for_count`), `channels: Vec<f32>` and `channel_map: Vec<AudioChannelPosition>` on `AudioSnapshot` (`channels`, `channel_map`, `source_channels`, `source_channel_map`), `AudioDevice` (`channel_map`), `AudioStream`, and `AudioCapture` (populated from PipeWire `SPA_PROP_channelMap`, PulseAudio `pa_channel_map`, and ALSA `SelemChannelId`), balance getters (`AudioSnapshot::{balance, source_balance}`, `AudioStream::balance`, `AudioCapture::balance`, `compute_stereo_balance`, `compute_balance_with_map`), and surround-aware balance and per-channel setters on `AudioClient` (`set_balance`, `set_channel_volumes`, `set_source_balance`, `set_source_channel_volumes`, `set_stream_balance`, `set_stream_channel_volumes`, `set_capture_balance`, `set_capture_channel_volumes` — preserving Center/LFE levels and front-to-rear fade ratios on 4.0/5.1/7.1 surround setups).
- **Manual audio port (route) & sound card profile selection (`audio`)**: Added `AudioPortAvailability` (`Unknown`, `Available`, `Unavailable`; `is_available`), `AudioPort`, `AudioProfile`, and `AudioCard` (re-exported in `waywi::audio` and `waywi::prelude`). Extended `AudioDevice` with `card_id`, `active_port`, and `ports`, extended `AudioSnapshot` with `cards` and helpers (`ports`, `active_port`, `source_ports`, `active_source_port`, `card`, `default_sink_card`, `default_source_card`), and added `AudioClient::{select_port, select_device_port, select_source_port, select_source_device_port, select_card_profile}` backed by PipeWire `ParamType::{EnumRoute, Route, EnumProfile, Profile}` and PulseAudio port/card introspection.

### Changed
- **Decoupled `audio-playback` decoding from `AudioPlayer` output driver selection (`audio`)**: Enabling `audio-playback` (for `.oga`/`.ogg`/`MP3`/`FLAC` decoding via `rodio::Decoder`) no longer disables `NativeDriver` (`PipeWire`, `PulseAudio`, `ALSA`). `AudioPlayer` now prioritizes native `PipeWire -> PulseAudio -> ALSA` PCM drivers at runtime with connection verification and falls back to `RodioDriver` only when no native backend is available. Similarly, `AudioClient` now keeps all compiled-in backends as ordered runtime fallbacks instead of hiding fallback features at compile time.
- **Zero-polling on-demand PipeWire & PulseAudio SFX stream corking (`audio`)**: `run_pipewire_playback` now sets `MEDIA_ROLE => "Event"` and `APP_NAME => "waywi"`, replaces the `50ms` `loop_ref.iterate` polling loop with a zero-polling `pipewire::channel` wakeup, starts with `StreamFlags::INACTIVE`, activates the stream on-demand when voices are queued (`stream.set_active(true)`), and corks it (`stream.set_active(false)`) after draining `250ms` of post-playback silence (`run_pulse_playback` likewise sets `media.role = "event"` and corks when idle). Internal `waywi-audio` event streams are excluded from `AudioSnapshot::streams`, and hardware sinks can suspend normally when idle.
- **`AudioDevice`, `AudioStream`, `AudioCapture`, and `AudioSnapshot` fields (`audio`)**: All four types now implement `Default` and include the new port, card, channel map, and per-channel volume fields; struct literals constructing them directly should include `..Default::default()`.
- **Documentation**: Updated `docs/integrations.md` and `docs/reference.md` for all v0.1.11 audio APIs and playback behavior.

### Fixed
- **PipeWire hardware route sync on port/profile switches (`pipewire`)**: Added a `Device::info` listener watching `DeviceChangeMask::PARAMS` to invalidate stale routes immediately when `ParamType::Route` flags change (including `SPA_PARAM_INFO_SERIAL` toggles or unreadable profiles) and re-enumerate `ParamType::{Route, EnumRoute, Profile, EnumProfile}` whenever readable (pruning superseded batches by async `seq`). Prevents stale `route.index` writes from switching shared-sink multi-port cards (such as front-panel headphones vs. rear line-out) back to an inactive port on volume or mute updates.
- **PipeWire `SPA_PARAM_ROUTE_props` inner object ID (`pipewire`)**: Encoded the inner `Props` object inside `device.set_param(ParamType::Route, ...)` with `id = ParamType::Route` (`13`) instead of `ParamType::Props` (`2`) to match PipeWire and WirePlumber wire conventions.
- **PipeWire route matching, mono channel count, route-vs-props precedence & default metadata (`pipewire`)**: Stopped `resolve_route_for_node` from falling back across different `card.profile.device` sub-devices on the same card; used the active route's channel count instead of `max(route.channels, node.channels)` so mono routes (e.g., USB microphones) are not written as stereo; seeded nodes from already-enumerated `Device` routes and prevented `Node::Props` from overwriting active hardware `Route` volume/mute/channels; and tracked `default.audio.{sink,source}` separately from `default.configured.audio.{sink,source}` so an offline configured sink/source cannot clobber the active default.
- **Feature-gate hygiene (`system::privacy`)**: Scoped `AtomicBool`/`Ordering` imports in `src/system/privacy.rs` to `#[cfg(feature = "dbus")]` so `--no-default-features --features pipewire` compiles with zero warnings.

## [0.1.10] - 2026-11-23

### Added
- **`org.freedesktop.portal.Settings` support (`dbus`)**: Added pure-mechanism appearance queries and zero-polling `SettingChanged` subscriptions via `PortalColorScheme`, `PortalContrast`, `PortalAccentColor` (with finite `0.0..=1.0` validation and `.to_color()`), `PortalSettingsSnapshot`, `Dbus::portal_settings`, `DbusClient::portal_settings_snapshot`, and raw `DbusClient::portal_setting(namespace, key)`.
- **Wayland `xdg-activation-v1` focus handoff (`wayland`, `effect`, `capabilities`)**: Added `Capability::XdgActivation`, non-blocking `EffectCtx::request_activation_token` (attaching recent input seat/serial/surface when available), `EffectCtx::activate_surface`, honest `WaywiError::UnsupportedCapability(Capability::XdgActivation)` delivery when unavailable, and `HeadlessRuntime::activated_surfaces`.
- **Wayland `xdg-popup` & `zwlr_layer_surface_v1.get_popup` (`surface`, `wayland`, `reconcile`)**: Added `SurfaceKind::Popup`, `Surface::popup(key, parent_surface)`, `PopupAnchor`, `PopupGravity`, `PopupConstraintAdjustment`, `PopupPositioner`, layer-shell `get_popup` attachment before initial `wl_surface.commit`, `xdg_popup.reposition` (`xdg_wm_base >= 3`) on positioner or size updates, parent-first creation / child-first destruction ordering (including nested popups), `xdg_popup.popup_done` routing to `Surface::on_close` without requesting application exit, and `HeadlessRuntime::simulate_popup_dismiss`.
- **Public XDG Base/User Directories & Desktop Entry completeness (`desktop`)**: Exposed `pub mod desktop::xdg` with XDG Base Directory Spec v0.8 helpers (`XdgBaseDirs`, `xdg_config_home`, `xdg_config_dirs`, `xdg_data_home`, `xdg_data_dirs`, `xdg_cache_home`, `xdg_state_home`, `xdg_runtime_dir` rejecting relative paths) and `~/.config/user-dirs.dirs` parsing (`XdgUserDirs`), added `spawn_detached_with_env`, and extended `DesktopEntry` with `[Desktop Action <id>]` (`DesktopAction`), `dbus_activatable`, `dbus_service_name`, `dbus_object_path`, `action`, and `XDG_ACTIVATION_TOKEN` launch helpers (`launch_with_token`, `launch_with_terminal_and_token`, `launch_action`).
- **Hyprland v0.57+ workspace metadata, rules & tiling layouts (`hyprland-ipc`, `compositor`)**: Added `WorkspaceType`, `HyprlandLayout` (`Dwindle`, `Master`, `Monocle`, `Scrolling`, `Custom`, `Unknown`), `WorkspaceRuleInfo`, extended `WorkspaceInfo`, `WorkspaceRefJson`, `CompositorWorkspace`, and `SwayWorkspace`, and added `HyprlandClient::{workspace_rules, default_layout, set_default_layout, layout_message, switch_workspace_relative, switch_workspace_previous, move_workspace_to_monitor, rename_workspace}` with HyprLua fallback support.

### Changed
- **Batched Hyprland workspace queries (`hyprland-ipc`)**: `HyprlandClient::workspaces` now batches `j/activeworkspace` and `j/workspaces` into a single `[[BATCH]]` IPC roundtrip with automatic non-batch fallback.
- **`DesktopEntry` fields (`desktop`)**: `DesktopEntry` now implements `Default` and includes `dbus_activatable` and `actions`; struct literals constructing `DesktopEntry` directly should include `..Default::default()`.
- **Documentation**: Updated `docs/api.md`, `docs/integrations.md`, `docs/reference.md`, and `docs/wayland.md` for all v0.1.10 APIs.

### Fixed
- Fixed Hyprland v0.57+ workspace JSON and `socket2` `*v2` event parsing when special or named workspaces omit numeric `id` fields, preserving string addresses such as `special:magic` and preventing `WorkspaceId(0)` focus/tracking collisions.
- Fixed `WorkspaceInfo::target_spec` for renamed numbered workspaces on older Hyprland releases and `name:`-prefixed named workspaces, aligned `HyprlandClient::rename_workspace` with `hl.dsp.workspace.rename({ workspace, name? })` (supporting empty-name reset), and allowed relative monitor selectors (e.g., `+1`) in `move_workspace_to_monitor`.
- Stopped attaching a null buffer before destroying `xdg_popup` surfaces to stay compliant with `xdg-shell` protocol rules, and ensured popup positioner/size changes mark `config_dirty` during reconciliation.

## [0.1.9] - 2026-11-22

### Added
- **Reclaimable asset cache & on-demand re-decoding (`asset`, `effect`, `image`)**: Added `AssetRetention` (`KeepDecoded` default, `ReclaimAfterPresent`), `EffectCtx::{set_asset_retention, asset_retention, evict_asset_pixels}`, and `HeadlessRuntime::{asset_pixels_resident, decoded_asset_bytes}`. Path-backed assets drop decoded RGBA8 pixels to 0 bytes (and byte-backed assets keep only compressed encoded bytes) after presentation or explicit eviction, while preserving handles, dimensions, and revisions and transparently re-decoding `Image` and `Sprite` assets before any future redraw (including resize, hotplug, or hidden sprites reappearing). Multi-output commits decode shared reclaimable assets once per pass, and raw pixel assets (`load_rgba_image`) honestly reject eviction/reclaim.
- **SHM release-after-commit & software scratch auto-shrink (`surface`, `wayland`, `renderer-software`)**: Added `BufferRetention` (`Retain` default, `ReleaseAfterCommit`) and `Surface::buffer_retention(...)` so static surfaces (such as `Layer::Background` wallpapers) call `SurfaceShmPool::shrink_and_unmap()` once `wl_buffer.release` marks all slots idle with no redraw pending, releasing client-side SHM pools to 0 bytes without truncating backing `memfd`s. `SoftwareRenderer` also caps retained scratch buffers (`scratch_rgba`, `scratch_sprite_cell`) at `2 MiB` after large tile draws.
- **Optical / ink text bounds (`text`, `renderer-software`, `renderer-gpu`)**: Added `TextBoundsMode` (`Typographic` default, `Optical`), `Text::{bounds_mode, optical_bounds}`, and `TextLayoutOptions::bounds_mode` to measure actual rasterized glyph ink extents once per cache miss and center PUA / Nerd Font icons accurately across both Software and GPU renderers with zero overhead for standard typographic text.
- **Expanded `systemd-logind` power actions & `Can*` capability queries (`dbus`)**: Added `PowerActionSupport` (`Yes`, `Challenge`, `No`, `NotAvailable`; `from_logind_str`, `is_supported`, `needs_auth`), `LogindPowerCapabilities` (populated concurrently on `LogindSnapshot::power_capabilities` and `DbusClient::logind_power_capabilities`), and non-blocking `DbusClient::{hybrid_sleep, suspend_then_hibernate, reboot_to_firmware_setup, soft_reboot, halt, terminate_session}` with action deduplication and a 25s interactive Polkit timeout.
- **Full XDG Desktop Notifications v1.2 hints & configurable capabilities (`dbus`)**: Added `NotificationCapabilities` bitflags (`ACTION_ICONS`, `ACTIONS`, `BODY`, `BODY_HYPERLINKS`, `BODY_IMAGES`, `BODY_MARKUP`, `ICON_MULTI`, `ICON_STATIC`, `PERSISTENCE`, `SOUND`), `Dbus::notifications_with_capabilities`, and `DbusClient::{set_notification_capabilities, notification_capabilities}` backed by lock-free `AtomicU16`. Parsed all official XDG v1.2 hints into `DesktopNotification` (`category`, `action_icons`, `resident`, `transient`, `suppress_sound`, `sound_name`, `sound_file`, `position`) and implemented `Default` on `DesktopNotification`.
- **Upgraded sprites, texture atlases, resampling filters & transform pivots (`sprite`, `image`, `geometry`, `render`)**: Added `SourceRect`, `ImageFilter::{Bilinear, Bicubic, Nearest}`, `Image::{source_rect, region, flip_x, flip_y, filter}`, `Sprite::{flip_x, flip_y, filter, on_animation_end}`, `SpriteFrame`, `Frames::{Range, Sequence, Timed}`, `SpriteSheet::{from_regions, regions, region_of, timed_animation}` with unbounded `Arc<Vec<AnimationDef>>` and `SharedStr` names, `Transform::{pivot, pivot_point}`, reusable `SoftwareRenderer::scratch_sprite_cell`, and mipmapped GPU textures (`GENERATE_MIPMAPS`) with normalized cache keys.

### Changed
- **In-place sprite animation updates (`reconcile`)**: `Reconciler::tick_animations` now patches `PaintPayload::Sprite::frame_index` in-place on retained `DrawCommand`s by `NodeId` instead of rebuilding `commands` and `hit_nodes` on every animation frame.
- **`DesktopNotification` fields (`dbus`)**: Struct literals constructing `DesktopNotification` directly should include `..Default::default()` to cover the new XDG v1.2 hint fields.
- **Documentation**: Updated `docs/api.md`, `docs/integrations.md`, `docs/performance.md`, `docs/reference.md`, and `docs/wayland.md` for all new v0.1.9 APIs and retention policies.

### Fixed
- Fixed memoized sprite animation deadline calculation (`collect_subtree_deadlines` now preserves `SpriteTimeline::next_deadline` instead of resetting to the first frame duration) and improved `Fps::frame_duration` precision to `f64`.
- Fixed software bitmap renderer flip/rotate affine translation offsets, `prev.affine != affine` dirty detection in retained node reconciliation, and preservation of unpresented animation dirty rects across `Reconciler::reconcile_surface_instance`.

## [0.1.8] - 2026-11-21

### Added
- **Hyprland v0.57 hydration (`hyprland-ipc`)**: Expanded the Hyprland IPC layer for v0.57 — bounded request/response command client, full `socket2` event stream coverage (workspace/window/monitor/keyboard-layout/urgent/submap variants including the `v2` payloads), and HyprLua support: Lua-syntax dispatch fallbacks (`hl.dsp.*`) for window/workspace/DPMS dispatchers, `keyword` → `eval hl.config(...)` mapping, `eval`, `batch`, and `raw_command`. `Sway`'s event stream received the same zero-polling treatment.
- **Zero-polling IPC workers (`hyprland-ipc`, `sway-ipc`)**: Replaced timed socket polling with zero-polling `poll(2)` + `eventfd(2)` listeners, bounded steady-state buffers, exponential reconnect backoff, and instant shutdown on drop.
- **Generic D-Bus calls (`dbus`)**: `DbusClient::call_method`/`call_method_blocking` building request bodies from `DbusValue` (`Struct`, `Dict`, `Variant`, …), `Dbus::subscribe_signal` for arbitrary interfaces, and `Dbus::action_results` for lane-routed reply/error results; `DbusSignalEvent`/`DbusActionLane`/`DbusActionResult` types.
- **Process cgroup lookup (`system`)**: `ProcessCgroupInfo` + `system::os::cgroup::{read_process_cgroup, parse_process_cgroup}` reading `/proc/<pid>/cgroup` with cgroup v1/v2 parsing, re-exported under `system::os` (`system.rs` also re-exports it at the domain root).
- **UDisks2 storage (`dbus`)**: `UDisksDrive`, `UDisksBlockDevice`, `UDisksSnapshot`, and `Dbus::udisks` hotplug subscription tracking `org.freedesktop.UDisks2` ObjectManager events on the system bus; NUL-terminated UDisks2 byte-array decoding; non-blocking `DbusClient` actions for `Filesystem.{Mount,Unmount}`, `Drive.{Eject,PowerOff}`, and `Encrypted.{Unlock,Lock}` with explicit `auth.no_user_interaction` Polkit option support.
- **USB device enumeration (`system`)**: `UsbDevice`, `read_usb_devices`, `read_usb_devices_from`, and `SystemProviders::usb_devices` reading `/sys/bus/usb/devices`.

### Fixed
- `--no-default-features --features dbus` failed to compile: `tray.rs` uses `serde::Serialize` bounds but `dep:serde` was only pulled in via `hyprland-ipc`/`sway-ipc`; the `dbus` feature now declares `dep:serde`.
- `HyprlandClient` now probes `j/systeminfo` once per client and seeds the HyprLua dispatch mode directly when the compositor reports `configProvider: lua` (Hyprland v0.55+ Lua configs, mandatory on v0.57+), so the first dispatch/keyword no longer wastes a guaranteed-failing legacy roundtrip. The error-based fallback stays in charge whenever the field is missing or the probe fails, so behavior on older Hyprland is unchanged.

## [0.1.7] - 2026-11-19

### Added
- **Desktop launcher & entry helpers (`desktop`)**: `TryExec` executability checks in `should_show_in_launcher()` / `filter_launcher_entries()`, `Path=` working directory support (`working_dir`, `spawn_detached_in`), `Terminal=true` resolution and execution (`terminal_argv`, `launch_with_terminal`), and scored entry search helpers (`DesktopSearchMatch`, `search_desktop_entries`, `search_desktop_entries_with_weights`).
- **Headless input & scroll controllers (`input`)**: UI-agnostic `TextInputState` / `TextInputOutcome` (UTF-8 char-boundary editing, selection, word operations, masking, and IME composition handling) and `ScrollState` (offset clamping, wheel vs smooth delta handling, `ensure_visible`, `visible_range`, and `thumb_metrics`), plus `HeadlessRuntime::{scroll_surface_point, key_surface, simulate_ime, surface_ime_config}`.
- **Wayland IME (`ime` feature, `zwp_text_input_v3`)**: Per-seat `zwp_text_input_manager_v3` / `zwp_text_input_v3` double-buffered composition (`preedit_string`, `commit_string`, `delete_surrounding_text`, `done`), `4000`-byte UTF-8 surrounding-text windowing (`ImeSurroundingText`), `ImeConfig`, `ImeEvent`, `Surface::{ime, on_ime}`, `Capability::TextInput`, and `wayland-server` `socketpair` roundtrip tests.
- **Proportional text cursor measurement (`text`)**: `TextCursorMetrics`, `TextLayoutOptions`, and `EffectCtx::{measure_text_cursor, measure_text_cursor_with}` backed by `TextEngine`'s shared shaped buffer cache, along with `TextInputState::display_cursor_bytes` and software pixel cursor-line rendering tests.
- **Audio stream app metadata (`audio`)**: `icon_name` (`application.icon_name` / `application.icon-name`) and `app_id` (`application.id` / `pipewire.access.portal.app_id`) fields on `AudioStream` and `AudioCapture`, shared lazy `StreamMetadata::extract` / `first_non_empty_prop_by` helpers, and PipeWire `Node::info` stream metadata/target updates.
- **Two-way control socket requests (`control-ipc`)**: `Control::socket_requests`, `ControlRequest` (`command`, `into_command`, `can_reply`, `reply`), and `send_command_with_reply` for one-shot replies with non-blocking `Interest::WRITE` fallback and automatic write-half EOF on drop.

### Changed
- **Non-blocking control socket (`control-ipc`)**: Replaced the blocking `100ms` per-client read loop with non-blocking per-client `calloop` `Generic` sources and an on-demand `2s` deadline timer (dispatched immediately on `\n` while keeping connections open until `EOF` or `4096` bytes, and evicting the oldest pending connection FIFO above `16` concurrent peers).
- Updated `docs/api.md`, `docs/architecture.md`, `docs/integrations.md`, `docs/reference.md`, and `docs/wayland.md` to match all new APIs and feature flags.

### Fixed
- Scroll hit-testing (`hit_test_scroll` / `RetainedSurface::dispatch_scroll_at`) now targets the topmost node binding `on_scroll` instead of stopping on clickable child items without scroll handlers; verified end-to-end with `Clip`, `Transform::translate`, `HeadlessRuntime`, and `SoftwareRenderer`.

## [0.1.6] - 2026-11-17

### Added
- Default source (microphone) control in every backend: `set_source_volume_linear`, `set_source_muted`, `toggle_source_mute`, and `select_source` are no longer silently ignored. PulseAudio applies them via `set_source_volume`/`set_source_mute`/`set_default_source`; PipeWire drives the default source node and honors `select_source`; ALSA maps them to the hardware capture element (preferred `Capture`/`Mic`/`Internal Mic`/`Front Mic`/`Headset Mic`/`Input` selem, users can list and select capture elements) with `AudioSnapshot` filled from it. Sink monitors are excluded from PulseAudio source listings.
- Per-application audio streams: `AudioSnapshot` now carries `streams` (playback, PulseAudio sink inputs / PipeWire `Stream/Output/Audio`) and `captures` (recording, source outputs / `Stream/Input/Audio`) with app name, binary, output binding, volume (linear + dB), and mute; `AudioStream`/`AudioCapture` types and `stream_percent`/`capture_percent` helpers were added. `AudioClient` gained matching controls (`set_stream_volume_linear`, `set_stream_muted`, `toggle_stream_mute`, and the `capture_*` set); unknown stream IDs are ignored so stale commands from ended streams stay harmless. Pipewire and PulseAudio backends implement streams; the ALSA fallback keeps an empty stream list (hardware mixer only).

### Fixed
- The ALSA and PulseAudio backends no longer drop `SetSourceVolumeLinear`/`SetSourceMuted`/`ToggleSourceMute`/`SelectSource` commands, which also removes dead-code warnings in non-default feature combinations.

## [0.1.5] - 2026-11-17

### Removed
- `allocator-mimalloc` and `allocator-jemalloc` (and the `ci-all` meta-feature that existed to work around their mutual exclusion). Measured impact on widget workloads was neutral-to-negative (memo-hit paths regressed up to 16%), while the frame arena already removes most per-frame allocations; the allocator choice returns to being fully owned by the final binary via `#[global_allocator]`, unaffected by waywi.

## [0.1.4] - 2026-11-17

### Added
- Optional allocator features: `allocator-mimalloc` (`mimalloc` 0.1.x) and `allocator-jemalloc` (`tikv-jemallocator` 0.7). Both are opt-in, non-default, and mutually exclusive (guarded with `compile_error!`); they select the process-wide global allocator for the final binary while the per-frame bump arena stays unchanged on top of either choice.

### Fixed
- Fixed compositor crashes (`SIGBUS` / `BUS_ADRERR` during buffer commits, observed on Hyprland) by keeping SHM backing `memfd`s valid while the compositor may still map previously committed buffers: hiding or removing a surface now destroys pool/buffer proxies and closes the `memfd` without truncating it.
- Stale `wl_buffer.release` events can no longer free a recycled buffer slot after a resize (buffer incarnations now carry generational tags); `BufferReleased` is only emitted when a slot was actually freed.
- Wayland startup roundtrips now propagate disconnect errors instead of silently continuing with an empty state.

### Changed
- `#![deny(clippy::undocumented_unsafe_blocks)]` now enforces a `SAFETY:` comment on every `unsafe` block (two missing comments in `arena::shared_fn` and `system::network::proc_net` were added).
- `MemoStore` memo scopes are no longer re-entrant in a way that resurrected a stale TLS raw pointer after a nested scope (invalid pointer use under Stacked Borrows, caught by Miri); a nested `enter_memo_scope` now simply overwrites the active context and scope exit clears it. Production call sites never nested scopes, so behavior is unchanged. Unit tests were added for `MemoStore` hits/misses, pruning, and scope handling.
- CI gained a Miri job that runs the arena, memo, and `SharedStr` unit tests under the nightly interpreter to mechanically check the crate's hand-written `unsafe` code.
- Control socket (`control-ipc`): socket names no longer resolve into a world-writable directory when `$XDG_RUNTIME_DIR` is unset (fallback is `/run/user/<euid>`); the listener only replaces stale socket files owned by the current user (probed with `ECONNREFUSED`), rejects peers with a different UID via `SO_PEERCRED`, and drains newline-terminated commands across chunked writes.
- DDC/CI: monitor luminance writes are skipped until the bus's monitor has reported its own maximum luminance (previous silent fallback maximum removed).
- Two internal unit tests added for control-socket chunked-command accumulation and stale-socket replacement.

## [0.1.3] - 2026-11-16

### Added
- Asynchronous D-Bus action result and error reporting via `Dbus::action_results`, `DbusActionResult`, `DbusActionLane`, and `DbusClient::{drain_action_results, last_action_result, last_action_error, take_last_action_error}` (including NetworkManager `reply_object_path` and `nm_forget_wifi_ssid` deletion `count`).

### Changed
- Routed all `DbusClient` action methods through bounded, per-domain FIFO execution lanes (`BluetoothAdapter`, `BluetoothDevice`, `NetworkManager`, `Mpris`, `Desktop`) with action deduplication, a single shared timeout coordinator (`SharedDbusTimer`), and non-blocking `Drop`.
- Added in-memory `DbusSnapshotCache` populated by active D-Bus subscriptions (0 ms reads) with automatic cache invalidation when subscriptions stop.
- Updated `docs/reference.md` with the new D-Bus action result and NetworkManager helper APIs.

## [0.1.2] - 2026-11-16

### Added
- Reactive MPRIS media player subscription (`Dbus::mpris`, `MprisEvent`, `MprisLoopStatus`), extended metadata fields on `MprisSnapshot`, and playback/seek/volume/shuffle/loop/raise/quit controls on `DbusClient`.
- BlueZ `Agent1` pairing/authorization subscription (`Dbus::bluetooth_agent`, `BluetoothAgentEvent`, `BluetoothAgentRequest`), `BluetoothTransportFilter`, and extended adapter/device/profile controls on `DbusClient`.
- NetworkManager Wi-Fi connection management (`nm_connect_wifi`, `nm_connect_hidden_wifi`, `nm_activate_connection`, `nm_deactivate_connection`, `nm_disconnect_device`, `nm_forget_connection`, `nm_forget_wifi_ssid`), `NmWifiSecurity` (`Wpa3Sae`, `Owe`, etc.), `NmSavedConnection`, and cached worker updates.

### Changed
- Updated `docs/integrations.md` and `docs/reference.md` to document the new MPRIS, Bluetooth, and NetworkManager APIs.

## [0.1.1] - 2026-11-15

### Fixed
- Configured `[package.metadata.docs.rs]` with pure-Rust features so `docs.rs` builds succeed without system C audio development headers (`libpipewire-0.3`, `libpulse`, `alsa`).
- Removed redundant `package.homepage` field in `Cargo.toml`.

## [0.1.0] - 2026-11-15

### Added
- Wayland layer-shell, XDG popup/window, and headless runtime (`App`, `Application`, `HeadlessRuntime`, `EffectCtx`).
- Software 2D renderer (`tiny-skia`) and optional GPU renderer (`femtovg` / `wgpu`) with shared text shaping (`cosmic-text`).
- Element tree, layout, hit-testing, input events, animations, timers, and `AccessKit` accessibility tree support.
- System telemetry providers (`cpu`, `memory`, `time`, `gpu`, `disk`, `network`, `battery`, `sensors`, `uptime`, `brightness`, `privacy`) and unit helpers.
- Desktop entry discovery/launching, XDG icon lookup, clipboard, idle notifications, compositor IPC (`hyprland-ipc`, `sway-ipc`), control IPC, audio backends (`pipewire`, `pulseaudio`, `alsa`, `audio-playback`), and D-Bus integrations (`dbus`, `global-shortcuts`).

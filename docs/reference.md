# Library Reference

Public API reference for `waywi`. Core types, builders, and helpers are re-exported by `waywi::prelude::*`. Feature-gated items list their Cargo feature flag.

## Prelude & Top-Level Modules

- `waywi::prelude::*`: re-exports core app, surface, geometry, primitive, text, input, timer, system, desktop, and enabled integration symbols.
- Top-level public modules: `accessibility`, `animation`, `app`, `audio`, `capabilities`, `clipboard` (`clipboard`), `compositor` (`hyprland-ipc` / `sway-ipc`), `control` (`control-ipc`), `dbus` (`dbus`), `desktop`, `display`, `effect`, `error`, `geometry`, `idle` (`idle-notify`), `image`, `input`, `render`, `sprite`, `subscription`, `surface`, `system`, `text`, `timer`, `wayland_ext` (`session-lock` / `screencopy` / `foreign-toplevel` / `ext-workspace` / `gamma-control` / `color-management`).
- Top-level re-exports: `App`, `Application`, `GpuMemoryPolicy`, `HeadlessRuntime`, `MemoryConfig`, `Capabilities`, `Capability`, `Output`, `OutputId`, `OutputInfo`, `OutputTransform`, `EffectCtx`, `ErrorKind`, `Result`, `WaywiError`, `Surface`, `Surfaces`.

## Application Runtime (`app`)

- `Application` trait (`app::runner`):
  - `type State;`
  - `type Message: Clone + 'static;`
  - `fn init(ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State>;`
  - `fn update(state: &mut Self::State, msg: Self::Message, ctx: &mut EffectCtx<'_, Self::Message>) -> Result<()>;`
  - `fn view(state: &Self::State) -> Surfaces<Self::Message>;`
  - `fn subscriptions(state: &Self::State) -> Subscriptions<Self::Message>;`
- `App` (`app::runner`):
  - `App::new() -> Self`
  - `.renderer(RendererPreference) -> Self`
  - `.memory(MemoryConfig) -> Self`
  - `.motion(MotionPreference) -> Self`
  - `.name(impl Into<String>) -> Self`
  - `.control_socket(impl Into<PathBuf>) -> Self`
  - `.run<A: Application>(self) -> Result<()>`
  - `.run_on_connection<A: Application>(self, conn: wayland_client::Connection) -> Result<()>`
- `MemoryConfig` / `GpuMemoryPolicy` (`app::memory`):
  - Presets: `balanced()` (default), `low_memory()`, `high_throughput()`.
  - `GpuMemoryPolicy`: `MemoryUsage` (default), `Minimal`, `Performance`.
  - Builders: `default_buffer_retention`, `default_asset_retention`, `arena_limits`, `text_cache`, `text_max_mapped_font_files`, `load_system_fonts`, `software_scratch_bytes`, `canvas_cache_bytes`, `gpu_cache`, `gpu_memory_policy`, `sound_cache_bytes`, `icon_lookup_max_entries`, `dbus_cache_snapshots`, `dbus_idle_disconnect`.
- `RendererPreference` (`render::backend`): `Auto`, `Software`, `Gpu`.
- `HeadlessRuntime<A: Application>` (`app::headless`):
  - Constructors: `new(capabilities, outputs)`, `new_with_renderer(...)`, `with_memory(capabilities, outputs, renderer_pref, memory)`.
  - Execution & events: `enqueue(msg)`, `clock()`, `advance(delta)`, `advance_animations(delta)`, `motion_preference()`, `set_motion_preference(pref)`, `step()`, `step_at(now)`, `tick_animations_at(now)`, `trim_memory()`, `click_surface_point(...)`, `pointer_down_surface_point(...)`, `pointer_move_surface_point(...)`, `pointer_leave_surface(...)`, `pointer_up_surface_point(...)`, `scroll_surface_point(...)`, `scroll_surface_event(...)`, `touch_surface(...)`, `gesture_surface(...)`, `tablet_surface(...)`, `key_surface(...)`, `simulate_ime(...)`, `simulate_relative_pointer(...)`, `simulate_dnd(...)`, `simulate_popup_dismiss(...)`, `simulate_surface_configure(...)`.
  - Inspection & accessibility: `capabilities()`, `memory_config()`, `state()`, `quit_requested()`, `surface_count()`, `surface_logical_size(...)`, `surface_node_layout(...)` (`HeadlessNodeLayout`), `surface_last_dirty_rects(...)`, `focused_element(...)`, `surface_ime_config(...)`, `surface_cursor_at(...)`, `surface_decoration(...)`, `surface_background_blur(...)`, `surface_window_icon(...)`, `surface_color_space(...)`, `surface_inhibits_idle(...)`, `surface_pointer_constraint(...)`, `activated_surfaces()`, `set_synthetic_screencopy(...)` (`screencopy`), `recorded_toplevel_actions()` (`foreign-toplevel`), `recorded_ext_workspace_actions()` (`ext-workspace`), `recorded_virtual_keyboard_actions()` (`virtual-keyboard`), `recorded_drag_starts()`, `recorded_gamma_actions()` (`gamma-control`), `arena_heap_fallbacks()`, `asset_pixels_resident(asset)`, `decoded_asset_bytes()`, `rendered_buffer(...)` (deterministic lowest `OutputId`), `rendered_buffer_on(surface_key, output_id)`, `accessibility_tree()` (`accessibility`), `dispatch_accessibility_action(...)` (`accessibility`).

## Effects (`effect`)

`EffectCtx<'a, M>` (`effect::context`) is passed into `Application::init` and `Application::update`:

- **Lifecycle, focus & memory**: `quit()`, `focus(surface, element)`, `blur(surface)`, `capabilities() -> &Capabilities`, `outputs() -> &[OutputInfo]`, `memory_config() -> &MemoryConfig`, `trim_memory()`, `after(delay, msg)`, `spawn_blocking(task, map)`, `request_activation_token(app_id, map)`, `activate_surface(surface_key, token)`, `system() -> &mut SystemProviders`, `set_backlight_percent(device_name, percent)`.
- **Wayland desktop extensions (`wayland_ext`, `input`)**: `capture_screen(target, overlay_cursor, map)` (`screencopy`), `activate_toplevel`, `close_toplevel`, `set_toplevel_minimized`, `set_toplevel_maximized`, `set_toplevel_fullscreen` (`foreign-toplevel`), `activate_ext_workspace`, `deactivate_ext_workspace`, `create_ext_workspace`, `remove_ext_workspace` (`ext-workspace`), `start_drag(surface_key, entries, actions)`, `virtual_key`, `virtual_modifiers`, `virtual_keymap` (`virtual-keyboard`), `set_output_gamma`, `set_output_color_temperature`, `reset_output_gamma` (`gamma-control`).
- **Image assets**: `load_image(path)`, `load_image_sized(path, min_svg_px)`, `load_image_bytes(bytes)`, `load_image_bytes_sized(bytes, min_svg_px)`, `load_image_static(bytes)`, `load_image_static_sized(bytes, min_svg_px)`, `load_rgba_image(width, height, rowstride, has_alpha, data)`, `load_image_async(path, map)`, `set_image_retention(asset, retention) -> bool`, `image_retention(asset) -> Option<AssetRetention>`, `evict_image_pixels(asset) -> bool`, `reload_image(asset, path)`, `unload_image(asset) -> bool`.
- **Audio (`audio` / `audio-playback`)**: `audio() -> Result<&AudioClient>`, `player() -> Result<&AudioPlayer>`.
- **Compositors**: `hyprland()` (`hyprland-ipc`), `sway()` (`sway-ipc`), `compositor() -> Result<CompositorClient<'_>>`.
- **D-Bus (`dbus`)**: `dbus() -> Result<&DbusClient>`.
- **Clipboard (`clipboard`)**: `set_clipboard_text(text)`, `set_clipboard_primary_text(text)`, `set_clipboard(selection, entries)`, `set_clipboard_secret_text(text)`, `set_clipboard_primary_secret_text(text)`, `set_clipboard_secret(selection, entries)`.
- **Text fonts, cursor & selection layout (`text`)**: `load_font_bytes(bytes)`, `load_font_static(bytes)`, `load_font_file(path)`, `measure_text_cursor(text, font, font_size, cursor_byte)`, `measure_text_cursor_with(text, options, cursor_byte)`, `measure_text_selection(text, options, start_byte, end_byte)`, `hit_test_text_byte(text, options, point)`.

## Errors & Capabilities (`error`, `capabilities`)

- `Result<T>`: `std::result::Result<T, WaywiError>`.
- `ErrorKind`: `NotAvailable`, `NotSupported`, `TemporarilyUnavailable`, `PermissionDenied`, `OperationFailed`, `InvalidState`, `Timeout`, `Shutdown`.
- `WaywiError` (`.kind(&self) -> ErrorKind`): `WaylandConnection`, `UnsupportedCapability(Capability)`, `OutputUnavailable`, `SurfaceError`, `RenderError`, `AssetDecode`, `UnsupportedAssetFormat`, `ProviderUnavailable`, `PermissionDenied`, `IpcError`, `DbusError`, `AudioError`, `InvalidGeometry`, `InvalidState`, `Timeout`, `Io(std::io::Error)`, `Shutdown`, `Custom`.
- `Capability`: `Wayland`, `LayerShell`, `XdgShell`, `XdgActivation`, `XdgDecoration`, `FractionalScale`, `Viewporter`, `PointerInput`, `KeyboardInput`, `TouchInput`, `PointerGestures`, `TabletInput`, `CursorShape`, `SessionLock`, `Screencopy`, `ForeignToplevel`, `ForeignToplevelControl`, `ExtWorkspace`, `DragAndDrop`, `IdleInhibit`, `VirtualKeyboard`, `PointerConstraints`, `RelativePointer`, `BackgroundEffect`, `ToplevelIcon`, `GammaControl`, `ColorManagement`, `SoftwareRenderer`, `GpuRenderer`, `Text`, `ImagePng`, `ImageSvg`, `ImageGif`, `ImageWebp`, `ImageJpeg`, `Animation`, `ControlIpc`, `HyprlandIpc`, `SwayIpc`, `PipeWire`, `PulseAudio`, `Alsa`, `Dbus`, `GlobalShortcuts`, `Accessibility`, `AudioPlayback`, `AudioCapture`, `Clipboard`, `IdleNotify`, `TextInput`, `KeyboardLayout`.
- `Capabilities`: `new()`, `from_compile_features()`, `has(cap)`, `set(cap, enabled)`, `require(cap) -> Result<()>`, `iter()`.

## Geometry & Units (`geometry`)

- **Scalar units (`geometry::units`)**:
  - `LogicalPx(pub f32)`: `ZERO`, `new`, `get`, `round_i32`, `ceil_u32`, `floor_i32`, `min`, `max`, `clamp`, `to_buffer(scale)`, `to_buffer_ceil(scale)`.
  - `BufferPx(pub i32)`: `ZERO`, `new`, `get`, `as_u32`, `to_logical(scale)`.
  - `Percent(pub f32)`: `new`, `get`, `fraction`, `of(extent)`.
  - `ScaleFactor`: `ONE`, `from_integer`, `from_120ths`, `from_f32`, `as_120ths`, `as_f32`, `integer_ceil`, `is_integer`.
  - Extension traits: `LogicalPxExt::logical_px(self)`, `PercentExt::percent(self)`.
- **Shapes & lengths (`geometry::primitives`, `geometry::rect`)**:
  - `Point`: `ZERO`, `new(x, y)`.
  - `LogicalSize`: `ZERO`, `new(width, height)`, `to_buffer_ceil(scale)`.
  - `Length`: `Px(LogicalPx)`, `Percent(Percent)`, `Fill`, `Auto`.
  - `Size`: `new(width, height)`, `fill()`, `auto()`, `From<(W, H)>`, `From<LogicalSize>`.
  - `Edges`: `ZERO`, `new(top, right, bottom, left)`, `all`, `symmetric`, `top`, `right`, `bottom`, `left`, `top_left`, `top_right`, `bottom_left`, `bottom_right`, `From<LogicalPx>`, `From<(LogicalPx, LogicalPx)>`.
  - `Bounds`: `ZERO`, `new`, `from_xywh`, `right`, `bottom`, `center`, `is_empty`, `contains`, `intersect`, `union`, `outset`, `to_buffer_rect`.
  - `BufferRect`: `is_empty`, `right`, `bottom`, `intersect`, `union`.
- **Placement & transforms (`geometry::placement`, `geometry::transform`)**:
  - `Position`: `Auto`, `Absolute { x, y }`, `RelativeToSurface { x, y, offset_x, offset_y }`, `RelativeToParent { x, y, offset_x, offset_y }`; constructors `absolute`, `relative_to_surface`, `relative_to_parent`, `.with_offset(dx, dy)`.
  - `ElementAnchor`: `TopLeft`, `TopCenter`, `TopRight`, `CenterLeft`, `Center`, `CenterRight`, `BottomLeft`, `BottomCenter`, `BottomRight`; method `top_left_offset(width, height)`.
  - `Transform`: `identity`, `is_identity`, `is_pure_translation`, `translate`, `scale`, `scale_xy`, `rotate_deg`, `rotate_rad`, `pivot`, `pivot_point`, `to_affine_around(pivot)`.
  - `Affine2D`: `IDENTITY`, `is_identity`, `is_axis_aligned_unscaled`, `then`, `transform_point`, `inverse`, `transform_rect`.

## Surfaces & Displays (`surface`, `display`)

- `SurfaceKey(pub u64)` (`from_hashable`) and `IntoSurfaceKey::into_surface_key`.
- `Layer`: `Background`, `Bottom`, `Top`, `Overlay`.
- `Anchor` bitflags: `TOP`, `BOTTOM`, `LEFT`, `RIGHT`.
- `KeyboardInteractivity`: `None`, `OnDemand`, `Exclusive`.
- `InputMode`: `Full`, `Selective`, `PassThrough`.
- `BufferRetention`: `Retain`, `ReleaseAfterCommit`.
- `SurfaceKind`: `Panel`, `Floating`, `Overlay`, `Window`, `Popup`, `SessionLock`.
- `WindowDecoration`: `Server` (default), `Auto`, `Client`, `None`.
- `BackgroundBlur`: `None` (default), `Full`, `Region(Bounds)`.
- `WindowIcon`: `Name(SharedStr)`, `Asset(ImageAsset)`.
- `ColorSpace`: `Default`, `Srgb`, `DisplayP3`, `Rec2020Pq`, `LinearSrgb`.
- Popup positioning (`surface::types`): `PopupAnchor` (default `BottomLeft`), `PopupGravity` (default `BottomRight`), `PopupConstraintAdjustment` (`SLIDE_X`, `SLIDE_Y`, `FLIP_X`, `FLIP_Y`, `RESIZE_X`, `RESIZE_Y`), `PopupPositioner` (`new(anchor_rect)`, `anchor`, `gravity`, `offset`, `constraint_adjustment`, `reactive`).
- `Surface<M>` (`surface::builder`):
  - Constructors: `Surface::panel(key, output)`, `Surface::floating(key, output)`, `Surface::overlay(key, output)`, `Surface::window(key)`, `Surface::popup(key, parent_surface)`, `Surface::session_lock(key, output)`, `Surface::memo(key, dep, build)`.
  - Builders: `.layer`, `.anchor`, `.margin`, `.size`, `.exclusive_zone`, `.ignore_exclusive_zone`, `.keyboard_interactivity`, `.input_mode`, `.buffer_retention`, `.output`, `.positioner`, `.popup_grab`, `.visible`, `.background`, `.title`, `.namespace`, `.cursor`, `.decoration`, `.background_blur`, `.background_blur_region`, `.window_icon`, `.window_icon_name`, `.clear_window_icon`, `.color_space`, `.inhibit_idle`, `.pointer_constraint`, `.dnd_mime_types`, `.accessible_role`, `.accessible_label`, `.accessible_description`, `.accessible_hidden`, `.ime`, `.on_ime`, `.child`, `.children`, `.on_close`, `.on_key`, `.on_pointer_move`, `.on_pointer_up`, `.on_relative_pointer`, `.on_dnd`, `.on_touch`, `.on_gesture`, `.on_tablet`, `.map`.
- `Surfaces<M>` (`surface::collection`): `new()`, `none()`, `push(surface)`, `extend(surfaces)`, `len()`, `is_empty()`, `map(f)`.
- `OutputId(pub u64)` (`new`, `get`), `Output` (`primary()`, `named(name)`, `id(OutputId)`, `all()`), `OutputInfo`, `OutputTransform`, `resolve_outputs`, `select_primary_output`.

## Elements, Styling, Canvas, Text, Images & Sprites

- **`Element<M>` & `ElementProps<M>` (`render::elements`, `input::props`)**: `Element::memo(key, dep, build)`, `.map(f)`. Shared trait builders:
  - Identity & layout: `.key`, `.position`, `.size`, `.margin`, `.min_width`, `.max_width`, `.min_height`, `.max_height`, `.min_size`, `.max_size`, `.flex`, `.aspect_ratio`, `.col_span`, `.row_span`, `.anchor`, `.on_layout(Bounds)`, `.visible`, `.opacity`, `.transform`, `.z_index`, `.input_enabled`, `.cursor`.
  - Transitions & presence: `.transition_opacity`, `.transition_transform`, `.transition_layout` (FLIP), `.transition_size` (`Px`/`Percent`/`Fill`/`Auto`), `.enter(PresenceTransition)`, `.exit(PresenceTransition)`, `.exit_with_layout(PresenceTransition, ExitLayout)`.
  - Focus & interaction: `.focusable`, `.focus_order`, `.on_focus`, `.on_blur`, `.on_key`, `.ime(ImeConfig)`, `.on_click`, `.on_hover`, `.on_leave`, `.on_scroll`, `.on_pointer_down`, `.on_pointer_up`, `.on_pointer_move`, `.on_touch`, `.on_gesture`, `.on_tablet`.
  - Audio feedback: `.on_click_sound(impl Into<SoundPlay>)`, `.on_hover_sound(impl Into<SoundPlay>)`.
  - Accessibility: `.accessible_role`, `.accessible_label`, `.accessible_description`, `.accessible_value`, `.accessible_hidden`.
- **Unified `Container<M>` (`render::elements::container`)**: `Container::new()`, `Container::stack()` (`stack()`), `Container::row()` (`row()`), `Container::column()` (`column()`), `Container::wrap(Axis)`, `Container::grid(columns)` with `.layout(Layout)`, `.padding`, `.gap`, `.run_gap`, `.column_gap`, `.row_gap`, `.rows`, `.align`, `.justify`, `.align_content`, `.fill`, `.corner_radius`, `.border`, `.border_sides`, `.shadow`, `.clip`, `.focus_scope`, `.transition_fill`, `.transition_corner_radius`, `.transition_border`, `.transition_shadow`, `.child`, `.children`, `.map`.
- **Layout & style (`geometry::layout`, `render::style`)**: `Axis`, `Align`, `Justify`, `Track` (`Px`, `Percent`, `Fraction`, `Auto`), `GridLayout`, `Layout` (`Stack`, `Flex`, `Grid`), `Color`, `Oklab`, `NormalizedPoint`, `GradientStop`, `LinearGradient`, `RadialGradient`, `Fill`, `BoxShadow`, `BoxShadows`, `CornerRadius`, `Border`, `BorderSides`, `BoxStyle`, `LineCap`, `LineJoin`, `Dash`, `StrokeStyle`.
- **Canvas (`render::canvas`)**: `PathOp`, `PathBuilder` (`move_to`, `line_to`, `quad_to`, `cubic_to`, `arc`, `close`), `Painter<'a>` (`save`, `restore`, `clip_rect`, `clip_path`, `clear`, `fill_rect`, `fill_rounded_rect`, `stroke_rect`, `stroke_rect_with`, `stroke_rounded_rect`, `stroke_rounded_rect_with`, `fill_circle`, `stroke_circle`, `stroke_circle_with`, `arc`, `stroke_line`, `stroke_line_with`, `fill_path`, `stroke_path`, `stroke_path_with`), `Canvas<M>`.
- **Text (`text`)**: `FontWeight`, `FontStyle`, `Font`, `TextAlign`, `TextBoundsMode`, `TextOverflow`, `TextSpan` (`.color`, `.font`, `.underline`, `.strikethrough`), `Text<M>` (`new`, `rich`, `span`, `font_size`, `line_height`, `color`, `font`, `align`, `bounds_mode`, `overflow`, `ellipsis`, `max_lines`, `underline`, `strikethrough`, `letter_spacing`, `map`), `TextCursorMetrics`, `TextSelectionMetrics`, `TextLayoutOptions` (`.letter_spacing`, `.scale`), `SharedStr`.
- **Headless controllers (`input`)**: `TextInputState`, `ScrollState`, `SliderState`, `ListSelectionState`, `FocusEvent`, `FocusState`.
- **Animation (`animation`)**: `Easing`, `Lerp`, `SpringConfig`, `Spring`, `Tween`, `Keyframe`, `Keyframes`, `Motion`, `MotionTick`, `Animated`, `RepeatMode`, `TransitionKind`, `TransitionSpec`, `PresenceTransition`, `ExitLayout`, `MotionPreference`, `Animation`.
- **Images & Assets (`image`)**: `AssetId`, `AssetRetention` (`KeepDecoded`, `ReclaimAfterPresent`), `ImageAsset`, `SourceRect` (`new`, `as_tuple`, `From<(u32, u32, u32, u32)>`), `ImageFit`, `ImageFilter`, `Image<M>` (`new`, `fit`, `filter`, `region`, `flip_x`, `flip_y`, `map`).
- **Sprites (`sprite`)**: `PlaybackMode`, `Fps`, `FpsExt`, `SpriteFrame`, `Frames`, `AnimationDef`, `SpriteSheet` (`new`, `grid`, `from_regions`, `regions`, `region_of`, `frame_size(u32, u32)`, `animation`, `animation_with_mode`, `timed_animation`, `animation_count`, `animations`, `get_animation`, `columns`, `rows`, `total_frames`, `frame_source_rect`), `Sprite<M>`.

## Input, Accessibility, Clipboard & Idle (`input`, `accessibility`, `clipboard`, `idle`)

- `ElementKey`, `IntoElementKey`, `NodeId`, `MouseButton`, `PointerEvent`, `ScrollSource`, `ScrollEvent`, `TouchPhase`, `TouchEvent`, `GesturePhase`, `GestureKind`, `GestureEvent`, `Modifiers`, `Key`, `KeyChord`, `KeyEvent`.
- Pen tablet & stylus (`input::tablet`, protocol enabled by `tablet` feature): `TabletId`, `TabletToolId`, `TabletPadId`, `TabletToolType`, `TabletToolAxes`, `TabletToolEventKind`, `TabletToolEvent`, `TabletPadAxisSource`, `TabletPadEventKind`, `TabletPadEvent`, `TabletEvent`.
- Wayland IME (`input::ime`): `MAX_SURROUNDING_BYTES`, `ImeContentHint`, `ImeContentPurpose`, `ImeSurroundingText`, `ImeConfig`, `ImePreedit`, `ImeEvent`.
- Headless input & scroll controllers (`input::text_input`, `input::scroll`): `TextInputOutcome`, `TextInputState`, `ScrollState`.
- `KeyboardLayout::subscribe(map)` and `KeyboardLayoutInfo`.
- `AccessibleRole` (`input::a11y`, re-exported in `accessibility`, `input`, and `prelude`), plus AccessKit types when `accessibility` is enabled.
- `Clipboard` (`clipboard`): `Clipboard::subscribe`, `Clipboard::subscribe_selection`, `Clipboard::subscribe_with`, `ClipboardWatchOptions`, `ClipboardSensitivePolicy` (`MetadataOnly`, `Ignore`, `ReadPayload`), `ClipboardPrivacyHint` (`PasswordManager`, `Concealed`, `ExcludeFromHistory`), `ClipboardSelection`, `ClipboardSnapshot` (`sensitive`, `privacy_hint`, `is_sensitive`), `ClipboardEvent`, `MIME_KDE_PASSWORD_MANAGER_HINT`, `MIME_CONCEALED_TYPE`, `MIME_TRANSIENT_TYPE`, `MIME_AUTO_GENERATED_TYPE`, `MIME_EXCLUDE_FROM_MONITOR`, `MIME_CAN_INCLUDE_IN_HISTORY`, `classify_clipboard_privacy`, `is_sensitive_clipboard_offer`, `is_metadata_mime`, `with_secret_privacy_hints`, `select_preferred_mime`.
- `Idle` (`idle-notify`): `Idle::notify`, `Idle::input_notify`, `IdleEvent`.

## Subscriptions, Animation & Timers (`subscription`, `animation`, `timer`, `wayland_ext`)

- `SubscriptionKey`, `IntoSubscriptionKey`, `Subscription<M>` (`none`, `batch`, `map`), `Subscriptions<M>` (`new`, `none`, `push`, `extend`, `len`, `is_empty`, `map`), `Timer` (`once`, `every`).
- Animation (`animation`): `Easing`, `Lerp`, `MotionPreference`, `SpringConfig`, `Spring`, `Tween<T>`, `Animated<T>`, `TransitionSpec`, `Animation::frames(key, map)`.
- Wayland extensions (`wayland_ext`, each gated by its feature): `SessionLock::subscribe` / `SessionLockEvent` (`session-lock`), `ScreencopyTarget` / `ScreencopyFrame` (`screencopy`), `ForeignToplevel::subscribe` / `ForeignToplevelId` / `ForeignToplevelState` / `ForeignToplevelInfo` / `ForeignToplevelSnapshot` (`foreign-toplevel`), `ExtWorkspace::subscribe` / `ExtWorkspaceId` / `ExtWorkspaceGroupId` / `ExtWorkspaceState` / `ExtWorkspaceCapabilities` / `ExtWorkspaceInfo` / `ExtWorkspaceGroupInfo` / `ExtWorkspaceSnapshot` (`ext-workspace`), `GammaRamp` (`identity`, `from_temperature`, `from_rgb_scales`, `resample`) / `kelvin_to_rgb_multipliers` (`gamma-control`), `OutputColorInfo` (`color-management`), `InputMethod::subscribe` / `InputMethodTextChangeCause` / `InputMethodState` / `InputMethodEvent` / `InputMethodUpdate` (`input-method`).
- Live capability notifications: `Capabilities::subscribe(map)` (emits initial snapshot and live updates on `wl_seat` keyboard/pointer/touch hotplug or Wayland protocol changes; zero threads/polling).
- Cursor, DnD & constraints (`input`): `CursorShape`, `PointerConstraintMode`, `RelativePointerEvent`, `VirtualKeyState`, `DndAction`, `DndEvent`.

## System Telemetry, FileWatch & Units (`system`)

- **Filesystem watcher (`system::watch`)**: `FileWatchKind`, `FileWatchEvent`, `FileWatch::{path, paths}` (zero-thread `calloop` `inotify` watcher surviving atomic-rename saves).
- **Builders (`system::builders`)**: `SnapshotState<T>`, `System` factory: `cpu()`, `memory()`, `time()`, `gpu()`, `disk()`, `network()`, `battery()`, `sensors()`, `uptime()`, `brightness()`, `privacy()` -> `.every(interval, map)` or `.every_keyed(key, interval, map)`.
- **Providers (`system::providers::SystemProviders`)**: `new`, `sample_cpu() -> Result<CpuSnapshot>`, `sample_memory() -> Result<MemorySnapshot>`, `sample_time() -> TimeSnapshot`, `sample_gpu() -> Result<GpuSnapshot>`, `sample_disk() -> Result<DiskSnapshot>`, `sample_network() -> Result<NetworkSnapshot>`, `sample_battery() -> Result<BatterySnapshot>`, `sample_sensors() -> Result<ThermalSnapshot>`, `sample_brightness() -> Result<BrightnessSnapshot>`, `sample_privacy() -> PrivacySnapshot`, `sample_usb() -> Result<Vec<UsbDevice>>`, `os_info() -> Result<OsInfo>`, `boot_info() -> BootInfo`, `hostname() -> Result<String>`, `uptime() -> Result<UptimeSnapshot>`, `load_average() -> Result<LoadAverage>`, `set_backlight_percent`, `set_ddc_brightness`, `cpu_sample_count`.
- **Snapshots & parsers**: `CpuCounters`, `CpuSnapshot`, `CpuSampler`, `MemoryPsi`, `MemorySnapshot`, `TimeSnapshot`, `TimeFormat`, `LocalDateTime`, `CalendarMonth`, `GpuVendor`, `GpuDeviceSnapshot`, `GpuSnapshot`, `DiskMount`, `DiskDeviceIo` (`read_rate: DataRate`, `write_rate: DataRate`), `DiskSnapshot` (`total_read_rate: DataRate`, `total_write_rate: DataRate`), `DiskSampler`, `NetInterfaceKind`, `NetLinkState`, `NetInterfaceSnapshot`, `NetworkSnapshot`, `NetworkSampler`, `PowerStatus`, `BatteryInfo`, `BatterySnapshot`, `BatterySummary`, `summarize_batteries`, `ThermalSensor`, `ThermalSnapshot`, `BacklightDevice`, `DdcMonitorInfo`, `BrightnessSnapshot`, `UsbDevice`, `OsInfo`, `BootInfo`, `EfiBootEntry`, `read_boot_info`, `read_boot_info_from`, `parse_efi_utf16_var`, `parse_efi_u16_var`, `parse_efi_u16_list_var`, `parse_efi_load_option`, `LoadAverage`, `UptimeSnapshot`, `ProcessCgroupInfo`, `PipeWireNodeProps`, `classify_pipewire_node`, `PrivacyAccessKind`, `PrivacyAccessSource`, `PrivacyAccessEntry`, `PrivacySnapshot`, `PrivacyMonitor`, `sample_privacy_oneshot`, `ByteSize`, `FreqUnit`, `RateUnit`, `DataRate`.

## Desktop Utilities (`desktop`)

- `LaunchOptions` (`new`, `working_dir`, `activation_token`, `env`), `SpawnOptions` (`new`, `working_dir`, `env`).
- `DesktopEntry`: `exec_argv`, `try_exec_available`, `should_show_in_launcher`, `dbus_service_name`, `dbus_object_path`, `action`, `terminal_argv`, `launch() -> Result<u32>`, `launch_with(&LaunchOptions) -> Result<u32>`, `launch_action(action_id, &LaunchOptions) -> Result<u32>`.
- `DesktopAction`: `exec_argv`, `launch(entry) -> Result<u32>`, `launch_with(entry, &LaunchOptions) -> Result<u32>`.
- Entry discovery & search: `default_application_dirs`, `scan_desktop_entries`, `scan_desktop_entries_in`, `filter_launcher_entries`, `DesktopSearchMatch`, `search_desktop_entries`, `search_desktop_entries_with_weights`, `find_desktop_entry`, `parse_desktop_entry`.
- XDG Base & User Directories (`desktop::xdg`): `XdgBaseDirs` (`from_env`, `from_lookup`, `all_config_dirs`, `all_data_dirs`, `application_dirs`, `icon_dirs`, `sound_dirs`, `find_config_file`, `find_data_file`), `XdgUserDirs` (`load`, `parse`).
- Icons (`desktop::icons`): `IconDirSpec`, `IconThemeInfo`, `XdgIconLookup` (`new`, `with_max_entries`, `with_dirs`, `set_max_entries`, `clear`, `clear_results`, `resolve`), `resolve_icon_path`, `default_icon_dirs`, `detect_active_icon_theme`, `parse_icon_theme_index`.
- Process execution: `spawn_detached(program, args) -> Result<u32>`, `spawn_with(program, args, &SpawnOptions) -> Result<u32>`, `spawn_shell(command, &SpawnOptions) -> Result<u32>`.

## Audio (`audio`)

- **Audio mixer (`pipewire`, `pulseaudio`, or `alsa`)**:
  - Types: `AudioDirection` (`Output`, `Input`), `AudioTarget` (`DefaultSink`, `DefaultSource`, `Sink(u32)`, `Source(u32)`, `PlaybackStream(u32)`, `CaptureStream(u32)`), `AudioPortTarget` (`DefaultSink`, `DefaultSource`, `Sink(u32)`, `Source(u32)`), `AudioChannelPosition`, `AudioVolume` (`linear`, `channels`, `channel_map`, `db`, `muted`; `percent`, `balance`, `channel_count`), `AudioPortAvailability`, `AudioPort`, `AudioProfile`, `AudioCard`, `AudioDevice`, `AudioStream` (unified playback & capture), `AudioSnapshot` (`sinks`, `sources`, `default_sink_id`, `default_source_id`, `streams`, `cards`; `default_sink`, `default_source`, `playback_streams`, `capture_streams`), `AudioEvent`, `compute_balance_with_map`, `compute_stereo_balance`.
  - Subscriptions: `Audio::subscribe(impl Fn(Arc<AudioSnapshot>) -> M)`, `Audio::events(impl Fn(AudioEvent) -> M)`, `Audio::capture(key, AudioCaptureTarget, AudioCaptureConfig, impl Fn(AudioCaptureFrame) -> M)`.
  - `AudioClient`: `new`, `snapshot() -> Option<Arc<AudioSnapshot>>`, `set_volume(target, linear)`, `set_volume_percent(target, percent)`, `adjust_volume(target, delta_linear)`, `set_channel_volumes(target, channels)`, `set_balance(target, balance)`, `set_mute(target, muted)`, `toggle_mute(target)`, `set_default_device(direction, device_id)`, `move_stream(direction, stream_id, device_id)`, `set_port(target, port_name)`, `set_card_profile(card_id, profile_name)`.
- **Audio playback (`audio-playback` or native backend)**:
  - `SoundId`, `SoundAsset`, `SoundPreset`, `SoundPlay`, `SoundData`.
  - `AudioPlayer`: `new`, `load_file`, `load_bytes`, `load_system_sound`, `load_preset`, `unload`, `clear_cache`, `play`, `play_at`, `play_trigger`, `play_data`, `play_preset`, `play_system_sound`, `stop_all`.
  - Theme lookup: `resolve_sound_theme_path`, `default_sound_dirs`, `sound::resolve_sound_theme_path_in`.

## Compositor & Control IPC (`compositor`, `control`)

- **Unified adapter (`compositor::adapter`)**: `CompositorWorkspace`, `WorkspaceTarget<'a>` (`Id(i32)`, `Name(&'a str)`, `Relative { delta, existing_only }`, `Previous`), `CompositorEvent`, `Compositor::subscribe(map)`, `CompositorClient<'a>` enum (`Hyprland(&'a HyprlandClient)`, `Sway(&'a SwayClient)`: `workspaces`, `switch_workspace`, `next_keyboard_layout`, `switch_keyboard_layout` — synchronous socket IPC; clone backend handle into `ctx.spawn_blocking(...)` in UI callbacks).
- **Hyprland (`compositor::hyprland`, `hyprland-ipc`)**:
  - Types: `WorkspaceId`, `WorkspaceType`, `HyprlandLayout`, `WorkspaceInfo`, `WorkspaceRuleInfo`, `ClientInfo`, `HyprlandWorkspaceRef`, `KeyboardLayoutSwitch` (`Next`, `Prev`, `Index(u32)`), `MonitorInfo`, `CursorPos`, `HyprlandVersion`, `HyprlandDevices`, `HyprlandKeyboard`, `HyprlandMouse`, `HyprlandOption`, `HyprlandOptionValue`, `HyprlandEvent` (`parse_line`), `HyprlandSockets`.
  - `Hyprland::subscribe(map)`, `HyprlandClient` (`from_env`, `with_sockets`, `with_timeout`, `sockets`; synchronous/blocking socket IPC: `workspaces`, `active_workspace`, `workspace_rules`, `default_layout`, `set_default_layout`, `layout_message`, `active_client`, `clients`, `monitors`, `devices`, `version`, `cursor_pos`, `get_option`, `switch_workspace(impl Into<WorkspaceTarget<'_>>)`, `move_workspace_to_monitor`, `rename_workspace`, `focus_window`, `close_window`, `move_window_to_workspace`, `toggle_special_workspace`, `dpms_off`, `dpms_on`, `next_keyboard_layout`, `switch_keyboard_layout`, `switch_keyboard_layout_for`, `keyword`, `eval`, `batch`, `dispatch`, `raw_command`; pure helper: `apply_workspace_event`).
- **Sway (`compositor::sway`, `sway-ipc`)**:
  - Types: `SwayWorkspace`, `SwayOutput`, `SwayVersion`, `SwayEvent` (`parse_frame`).
  - `Sway::subscribe(map)`, `SwayClient` (`from_env`, `with_socket`, `with_timeout`, `socket_path`; synchronous/blocking socket IPC: `workspaces`, `outputs`, `tree`, `version`, `switch_workspace(impl Into<WorkspaceTarget<'_>>)`, `next_keyboard_layout`, `switch_keyboard_layout`, `raw_command`).
- **Control IPC (`control-ipc`)**:
  - `Signal` (`Usr1`, `Usr2`), `Control::signal(key, signal, msg)`, `Control::socket(name_or_path, map)`, `Control::default_socket(map)`.
  - `ControlRequest: Clone + Send + Sync + Deref<Target = str>` (`command`, `into_command`, `can_reply`, `reply`), `control::{resolve_socket_path, send_command, send_command_with_reply}`.

## D-Bus Subsystems (`dbus`)

Available when the `dbus` Cargo feature is enabled (`Dbus::global_shortcuts` also requires `global-shortcuts`):

- **Core (`types`, `client`)**: `DbusBus`, `DbusValue`, `DbusSignalEvent`, `DbusActionLane` (`BluetoothAdapter`, `BluetoothDevice`, `NetworkManager`, `Mpris`, `Desktop`, `Portal`, `System`), `DbusActionReply` (`Unit`, `Bool`, `ObjectPath`, `MountPath`, `Count`, `Values`, `Portal(Box<PortalReply>)`, `PolkitAuth(Box<PolkitAuthResult>)`, `TrayMenu(Box<TrayMenuLayout>)`, `PackageUpdates(Vec<PackageKitUpdate>)`, `AvahiServices(Vec<AvahiServiceEntry>)`), `DbusActionResult`, `Dbus::{subscribe_signal, action_results}`, `DbusClient` (`new`, `trim_cache`, `get_property_blocking`, `set_property`, `call_method`, `call_method_blocking`, plus all 28 domain sub-handles below).
- **Notifications (`dbus.notifications()`)**: `NotificationCapabilities`, `NotificationUrgency`, `NotificationCloseReason`, `NotificationImageData`, `DesktopNotification`, `OutgoingNotification`, `NotificationEvent`, `Dbus::{notifications, notifications_with_capabilities}`, `NotificationsClient` (`capabilities`, `set_capabilities`, `close`, `invoke_action`, `send`, `close_notification`).
- **System Tray (`dbus.tray()`)**: `TrayCategory`, `TrayStatus`, `TrayIconPixmap`, `TrayToolTip`, `TrayMenuItem`, `TrayMenuLayout`, `TrayItemSnapshot`, `TrayEvent`, `Dbus::tray`, `TrayClient` (`cached_items`, `items_blocking`, `activate`, `secondary_activate`, `context_menu`, `scroll`, `about_to_show`, `menu_layout`, `submenu_layout`, `trigger_menu_item`).
- **MPRIS (`dbus.mpris()`)**: `MprisPlaybackStatus`, `MprisLoopStatus`, `MprisSnapshot`, `MprisEvent`, `Dbus::mpris`, `MprisClient` (`cached_snapshots`, `snapshots_blocking`, `list_players_blocking`, `play`, `pause`, `play_pause`, `stop`, `next`, `previous`, `seek`, `set_position`, `set_volume`, `set_loop_status`, `set_shuffle`, `set_rate`, `raise`, `quit`, `open_uri`).
- **NetworkManager (`dbus.nm()`)**: `NmState`, `NmVpnState`, `NmConnectivity`, `NmDeviceType`, `NmWifiSecurity`, `NmAccessPoint`, `NmSavedConnection`, `NmDeviceInfo`, `NmActiveConnection`, `NetworkManagerSnapshot`, `WifiConnectOptions`, `WifiEnterpriseOptions`, `HotspotOptions`, `NmSecretAgentRequest`, `NmSecretAgentReply`, `NmSecretAgentEvent`, `Dbus::{network_manager, nm_secret_agent}`, `NetworkManagerClient` (`cached_snapshot`, `snapshot_blocking`, `set_networking`, `set_wireless`, `scan_wifi`, `connect_wifi`, `activate_connection`, `deactivate_connection`, `disconnect_device`, `forget_connection`, `forget_wifi_ssid`, `start_hotspot`, `activate_vpn`, `deactivate_vpn`, `reply_secret_agent`).
- **Power Profiles (`dbus.power_profiles()`)**: `PowerProfileKind`, `PowerProfileHold`, `PowerProfileSnapshot`, `Dbus::power_profiles`, `PowerProfilesClient` (`cached_snapshot`, `snapshot_blocking`, `set_profile`, `hold_blocking`, `release_hold`).
- **UPower (`dbus.upower()`)**: `UPowerDeviceKind`, `UPowerDeviceState`, `UPowerWarningLevel`, `UPowerBatteryLevel`, `UPowerChargeThresholdSettings`, `UPowerKbdBacklight`, `UPowerDevice`, `UPowerSnapshot` (`display_device`, `system_batteries`, `peripherals`), `Dbus::upower`, `UPowerClient` (`cached_snapshot`, `snapshot_blocking`, `kbd_backlight_blocking`, `enable_charge_threshold`, `set_kbd_backlight`).
- **UDisks2 (`dbus.udisks()`)**: `UDisksDrive`, `UDisksSmartHealth`, `UDisksBlockDevice`, `UDisksSnapshot`, `UDisksMountOptions`, `UDisksFormatOptions`, `Dbus::udisks`, `UDisksClient` (`cached_snapshot`, `snapshot_blocking`, `mount`, `unmount`, `eject`, `power_off`, `unlock`, `lock`, `format_block`).
- **Logind (`dbus.logind()`)**: `PowerAction`, `PowerActionSupport`, `ScheduledShutdownAction`, `ScheduledShutdownInfo`, `LogindPowerCapabilities`, `LogindInhibitor`, `LogindSnapshot`, `LogindEvent`, `Dbus::logind`, `LogindClient` (`cached_snapshot`, `snapshot_blocking`, `power_capabilities_blocking`, `power`, `set_reboot_to_boot_loader_entry`, `reboot_to_boot_loader_entry`, `set_reboot_to_boot_loader_menu`, `reboot_to_boot_loader_menu`, `set_reboot_to_firmware_setup`, `set_reboot_parameter`, `schedule_shutdown`, `cancel_scheduled_shutdown`, `lock_session`, `unlock_session`, `terminate_session`, `set_brightness`, `inhibit_blocking`).
- **Bluetooth (`dbus.bluetooth()`)**: `BluetoothAdapter`, `BluetoothDevice`, `BluetoothSnapshot`, `BluetoothTransportFilter`, `BluetoothAgentRequest`, `BluetoothAgentReply`, `BluetoothAgentEvent`, `Dbus::{bluetooth, bluetooth_agent}`, `BluetoothClient` (`cached_snapshot`, `snapshot_blocking`, `set_powered`, `set_discoverable`, `set_pairable`, `start_discovery`, `stop_discovery`, `connect`, `disconnect`, `pair`, `cancel_pairing`, `trust`, `remove`, `reply_agent`, `connect_profile`, `disconnect_profile`, `obex_send_file`).
- **ModemManager (`dbus.modem()`)**: `ModemState`, `ModemAccessTech`, `ModemRegistrationState`, `ModemInfo`, `ModemSnapshot`, `Dbus::modem`, `ModemClient` (`cached_snapshot`, `snapshot_blocking`, `set_enabled`).
- **ScreenSaver & GeoClue2 (`dbus.screensaver()`, `dbus.geoclue()`)**: `ScreenSaverSnapshot`, `GeoClueSnapshot`, `Dbus::{screensaver, geoclue}`, `ScreenSaverClient` (`active_blocking`, `lock`, `inhibit_blocking`, `uninhibit`), `GeoClueClient` (`in_use_blocking`).
- **XDG Desktop Portals (`dbus::portal`, `dbus.portal()`)**: `PortalColorScheme`, `PortalContrast`, `PortalAccentColor`, `PortalSettingsSnapshot`, `PortalOpenUriOptions`, `PortalScreenshotOptions`, `PortalFileFilter`, `PortalFileChooserOptions`, `PortalInhibitFlags`, `PortalBackgroundOptions`, `PortalBackgroundResult`, `PortalScreenCastSourceType`, `PortalScreenCastCursorMode`, `PortalPersistMode`, `PortalRestoreToken`, `PortalScreenCastCapabilities`, `PortalScreenCastOptions`, `PortalScreenCastStream`, `PortalScreenCastResult`, `PortalReply` (`Screenshot`, `Color`, `Files`, `Background`, `ScreenCast`), `Dbus::portal_settings`, `GlobalShortcutDescriptor`, `BoundGlobalShortcut`, `GlobalShortcutEvent`, `Dbus::global_shortcuts` (`global-shortcuts`), `PortalClient` (`cached_snapshot`, `settings_blocking`, `read_setting_blocking`, `has_global_shortcuts_blocking`, `open_uri`, `open_file_uri`, `open_directory`, `screenshot`, `pick_color`, `open_file`, `save_file`, `inhibit_blocking`, `close_request`, `close_session`, `trash_file_blocking`, `request_background`, `screencast_capabilities_blocking`, `screencast_start`, `screencast_open_pipewire_remote_blocking`).
- **Polkit (`org.freedesktop.PolicyKit1`) & Hardware Sensors (`dbus.polkit()`, `dbus.sensors()`)**: `PolkitAuthorityFeatures`, `PolkitCheckFlags`, `PolkitImplicitAuthorization`, `PolkitSubject` (`UnixProcess`, `UnixSession`, `SystemBusName`, `Other`, `current_process`), `PolkitIdentityKind`, `PolkitIdentity` (`unix_user`, `unix_group`, `unix_netgroup`, `identity_kind`, `is_unix_user`, `display_name`), `PolkitActionDescription`, `PolkitTemporaryAuthorization`, `PolkitAuthoritySnapshot`, `PolkitAuthRequest`, `PolkitAgentOptions` (`subject`, `locale`, `object_path`, `fallback`), `PolkitAgentReply` (`StartSession`, `Authenticate`, `Cancel`), `PolkitAgentEvent` (`BeginAuthentication`, `Prompt`, `Info`, `Error`, `AttemptFailed`, `Completed`, `Cancelled`), `PolkitAuthResult` (`is_dismissed`, `temporary_authorization_id`, `is_temporary`), `Dbus::{polkit_agent, polkit_agent_with, polkit_authority}`, `PolkitClient` (`reply`, `start_session`, `authenticate`, `submit_response`, `cancel`, `cached_authority`, `authority_snapshot_blocking`, `enumerate_actions_blocking`, `check_authorization`, `check_authorization_with`, `cancel_check_authorization`, `enumerate_temporary_authorizations_blocking`, `revoke_temporary_authorizations`, `revoke_temporary_authorization_by_id`); `SensorOrientation`, `LightLevelUnit`, `SensorProxySnapshot`, `Dbus::sensors`, `SensorsClient` (`cached_snapshot`, `snapshot_blocking`).
- **systemd, timedate1, hostname1 & locale1 (`dbus.systemd()`, `dbus.timedate()`, `dbus.hostname()`, `dbus.locale()`)**: `SystemdUnitInfo`, `SystemdUnitsSnapshot`, `TimedateSnapshot`, `HostnameSnapshot`, `LocaleSnapshot`, `Dbus::{systemd_units, timedate}`, `SystemdClient` (`cached_snapshot`, `list_units_blocking`, `unit_state_blocking`, `start_unit`, `stop_unit`, `restart_unit`, `reload_unit`, `enable_units`, `disable_units`, `daemon_reload`), `TimedateClient` (`cached_snapshot`, `snapshot_blocking`, `list_timezones_blocking`, `set_timezone`, `set_ntp`, `set_local_rtc`, `set_time`), `HostnameClient` (`snapshot_blocking`, `set_pretty_hostname`, `set_static_hostname`), `LocaleClient` (`snapshot_blocking`, `set_x11_keyboard`, `set_locale`).
- **AccountsService, Fprintd, GameMode & Secrets (`dbus.accounts()`, `dbus.fprint()`, `dbus.gamemode()`, `dbus.secrets()`)**: `AccountType`, `UserAccount`, `AccountsSnapshot`, `Dbus::accounts`, `AccountsClient` (`cached_snapshot`, `snapshot_blocking`, `current_user_blocking`, `set_icon_file`, `set_real_name`); `FprintDeviceInfo`, `FprintVerifyResult`, `FprintEvent`, `Dbus::fprint_verify`, `FprintClient` (`devices_blocking`, `list_enrolled_fingers_blocking`); `GameModeSnapshot`, `Dbus::gamemode`, `GameModeClient` (`cached_snapshot`, `snapshot_blocking`, `query_status_blocking`, `register_game`, `unregister_game`); `SecretItemInfo`, `SecretsClient` (`list_collections_blocking`, `search_items_blocking`, `get_secret_blocking`, `store_secret_blocking`, `delete_item`).
- **Updates & Optional Desktop Services (`dbus.fwupd()`, `dbus.packagekit()`, `dbus.kdeconnect()`, `dbus.colord()`, `dbus.avahi()`, `Dbus::cups`)**: `FwupdDevice`, `FwupdUpdate`, `FwupdSnapshot`, `Dbus::fwupd`, `FwupdClient` (`cached_snapshot`, `snapshot_blocking`, `verify_device`); `PackageKitSnapshot`, `PackageKitUpdate`, `PackageKitClient` (`snapshot_blocking`, `check_updates`); `CupsEvent`, `Dbus::cups`; `KdeConnectDevice`, `KdeConnectSnapshot`, `Dbus::kdeconnect`, `KdeConnectClient` (`cached_snapshot`, `snapshot_blocking`, `ping`, `ring`, `share_url`, `share_text`); `ColordDevice`, `ColordProfile`, `ColordSnapshot`, `Dbus::colord`, `ColordClient` (`cached_snapshot`, `snapshot_blocking`, `make_profile_default`); `AvahiSnapshot`, `AvahiServiceEntry`, `AvahiClient` (`snapshot_blocking`, `browse_services`).

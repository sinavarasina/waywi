# API Overview

Core types are re-exported from `waywi::prelude::*`.

## Application & Effects

Implement `Application`:

- `init(ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State>`: runs after Wayland connection and `Capabilities` probing.
- `update(state: &mut Self::State, msg: Self::Message, ctx: &mut EffectCtx<'_, Self::Message>) -> Result<()>`: mutates state and triggers imperative actions (`ctx.quit()`, `ctx.trim_memory()`, `ctx.focus(surface, element)`, `ctx.blur(surface)`, `ctx.after(delay, msg)`, `ctx.spawn_blocking(task, map)`, `ctx.request_activation_token(...)`, `ctx.activate_surface(...)`, `ctx.capture_screen(...)`, `ctx.start_drag(...)`, `ctx.set_output_gamma(...)` / `set_output_color_temperature(...)` / `reset_output_gamma(...)`, `ctx.set_output_power(...)`, foreign-toplevel/ext-workspace/virtual-keyboard actions, image & custom font loading, `ctx.system()`, `ctx.audio()`, `ctx.player()`, `ctx.hyprland()`, `ctx.sway()`, `ctx.compositor()`, `ctx.dbus()`, `ctx.pam()`). Live D-Bus state is delivered via `Dbus::*` subscriptions (`cached_snapshot()`), mutations/dialogs/long-running transactions run non-blockingly on isolated `DbusActionLane` workers (delivering typed `DbusActionReply` via `Dbus::action_results`), and remaining fast `*_blocking` oneshot/FD queries are deadline-bounded via the shared D-Bus timer. Synchronous compositor IPC methods (`HyprlandClient`, `SwayClient`, `CompositorClient`) can be offloaded by cloning the client handle into `ctx.spawn_blocking(...)`.
- `view(state: &Self::State) -> Surfaces<Self::Message>`: returns surface definitions for the current state (or `Surfaces::none()`) using expression-oriented chaining (`Surfaces::new().surface(...).maybe_surface(...).surface_if(...).when(...).when_some(...).apply(...)`).
- `subscriptions(state: &Self::State) -> Subscriptions<Self::Message>`: lists active timers, system samplers, and protocol/IPC streams (`Subscriptions::new().with(...).maybe(...).when(...).when_some(...).apply(...)`). Unlisted keys stop automatically and release idle workers.

Configure buffer retention and cache limits with `App::new().memory(MemoryConfig::balanced() | MemoryConfig::low_memory() | MemoryConfig::high_throughput())` (see [Memory Configuration](performance.md#memory-configuration) for preset behavior and drawbacks), and call `ctx.trim_memory()` to reclaim idle caches immediately.

## Geometry & Units

- `LogicalPx(f32)` (`px(240.0)` or `.logical_px()`): surface-local logical coordinates.
- `BufferPx(i32)`: physical buffer coordinates derived via `ScaleFactor` (`1/120` fixed-point units matching `wp_fractional_scale_v1`).
- `Percent(f32)` (`pct(50.0)` or `.percent()`, `.of(...)`): percentage lengths and offsets.
- `Bounds`: logical axis-aligned rectangle (`Bounds::new`, `Bounds::from_xywh`).
- `Size`: `Size::new(width, height)`, `Size::fill()`, `Size::auto()`, plus `From<(W, H)>` and `From<LogicalSize>` (so `.size((240.logical_px(), 64.logical_px()))` works directly).
- `Edges`: `Edges::all`, `Edges::symmetric`, `From<LogicalPx>`, `From<(LogicalPx, LogicalPx)>`.
- `Position`: `Auto`, `absolute(x, y)`, `relative_to_surface(px, py)`, `relative_to_parent(px, py)` with `.with_offset(dx, dy)` and `ElementAnchor`.
- `Transform`: `identity()`, `translate(dx, dy)`, `scale(s)`, `scale_xy(sx, sy)`, `rotate_deg(deg)`, `rotate_rad(rad)`, `pivot(px, py)`, `pivot_point(Point)`.

## Surfaces & Elements

- Role-typed & unified surfaces: `LayerSurface::{panel, floating, overlay}`, `WindowSurface::new`, `PopupSurface::new`, `LockSurface::new` (all convert via `Into<Surface<M>>` and share `SurfaceProps<M>`), alongside `Surface::{floating, panel, overlay, window, popup, session_lock, memo}`. Supports `.buffer_retention(...)`, `.cursor(CursorShape)`, `.background_blur(...)` / `.background_blur_region(...)`, `.color_space(ColorSpace)`, `.inhibit_idle(bool)`, `.pointer_constraint(PointerConstraintMode)`, `.dnd_mime_types(...)` / `.on_dnd(...)`, and `.on_relative_pointer(...)`.
- Declarative neutral containers and primitives: unified `Container<M>` (prelude constructors `container()`, `row()`, `column()`, `stack()`, `wrap(Axis)`, `grid(columns)`, `text(...)`, `image(...)`, `sprite(...)`, `canvas(...)`, `memo(...)`) with expression-oriented combinators (`.maybe_child(opt)`, `.child_if(cond, f)`, `.children_iter(iter)`, `.when(cond, f)`, `.when_some(opt, f)`, `.apply(f)`), layout (`Layout::Stack | Flex | Grid`, `.padding`, `.gap`, `.run_gap`, `.column_gap`, `.row_gap`, `.align`, `.justify`, `.align_content`, `.focus_scope`), and box styling (`BoxStyle`: `.fill(impl Into<Fill>)`, `.corner_radius`, rounded uniform/per-side `.border`/`.border_sides(BorderSides)`, `.border_dash(Dash)`, non-layout `.outline(Outline)`, multi-layer outer/inset `.shadow(BoxShadow)`, `.clip(bool)`). All elements implement `ElementProps<M>` (`.margin`, `.aspect_ratio`, `.col_span`, `.row_span`, `.flex`, `.align_self(Align)`, `.min_size`/`.max_size`, `.on_layout(Bounds)`, `.focusable`/`.focus_order`/`.on_focus`/`.on_blur`/`.on_key`/`.ime(ImeConfig)`, `.enter`/`.exit`/`.exit_with_layout`). Leaf primitives: `Text` (with `.underline`, `.strikethrough`, `.letter_spacing`, `.shadow(TextShadow)`, `Font::tabular_nums`, `.ellipsis`/`.overflow`, `.max_lines`, `Text::rich`/`TextSpan`, and `.bounds_mode`), `Image` (with `.tint(Color)` and `.corner_radius(CornerRadius)`), `Sprite`, `Canvas::new(size, draw)` (with `Painter` 2D transforms `translate`/`rotate`/`scale`/`concat_transform`, `StrokeStyle`/`LineCap`/`LineJoin`/`Dash`, gradient-capable `stroke_*`/`arc`, 11-mode Porter-Duff `BlendMode`, `PathBuilder::arc`, `save`/`restore`, `clip_rect`/`clip_rounded_rect`/`clip_path` across both CPU and GPU), and `Element::memo`.
- Animation & retained transitions (`animation`): pure-mechanism `Easing`, `Lerp` (defaulting `Color` to perceptually uniform `Oklab` premultiplied-alpha mixing; use `Color::lerp_srgb` for legacy sRGB), `SpringConfig`, `Spring`, `Tween<T>`, `Keyframe`/`Keyframes`, unified `Motion<T>` & `Animated<T>`, `MotionPreference::{Full, Reduced}` (`App::motion(...)`), VSync-paced `Animation::frames(key, |now| ...)`, opt-in retained transitions (`.transition_opacity`, `.transition_transform`, `.transition_fill`, `.transition_corner_radius`, `.transition_border`, `.transition_shadow`, `.transition_outline`, FLIP `.transition_layout`, and layout-driven `.transition_size` supporting `Px`, `Percent`, `Fill`, and `Auto`), plus mount/unmount `.enter(PresenceTransition)` / `.exit(PresenceTransition)` / `.exit_with_layout(..., ExitLayout::{InFlow, OutOfFlow})`.
- Event hooks & headless controllers: `.on_click(msg)`, `.on_hover(msg)`, `.on_leave(msg)`, uniform `Option<M>` event callbacks (`.on_scroll`, `.on_pointer_down`, `.on_pointer_up`, `.on_pointer_move`, `.on_touch`, `.on_gesture`, `.on_tablet`, element/surface `.on_key`, `.on_layout`, `.ime`/`.on_ime`, `.on_dnd`, `.on_relative_pointer`), built-in `Tab`/`Shift+Tab` runtime focus ring (`Container::focus_scope(true)` trapping, `EffectCtx::{focus, blur}`, AccessKit focus sync), and headless `TextInputState`, `ScrollState`, `VirtualListState`, `SliderState`, `ListSelectionState`, and `FocusState` controllers.

### Migration from `0.3.2` (`Row`/`Column`/`Group`/`Rect`/`Clip` -> `Container`)

| Removed (`0.3.2`) | Replacement |
|---|---|
| `Row::new()` | `row()` or `Container::row()` |
| `Column::new()` | `column()` or `Container::column()` |
| `Group::new()` | `stack()` or `Container::stack()` |
| `Rect::new()` | `Container::new()` |
| `Clip::new()` | `Container::new().clip(true)` |
| `Color::lerp` (sRGB) | Default is now Oklab (`Color::lerp_oklab`); call `Color::lerp_srgb` for legacy sRGB |
- Accessibility hooks: `.accessible_role(...)`, `.accessible_label(...)`, `.accessible_description(...)`, `.accessible_value(...)`, `.accessible_hidden(...)`.
- Composition: components use `.map(...)` on elements, surfaces, and subscriptions to lift child messages.

## Assets, Fonts, Timers, FileWatch & System Telemetry

- Image assets & custom fonts: `ctx.load_image(path)`, `ctx.load_image_sized(path, min_svg_px)`, `ctx.load_image_bytes(bytes)`, `ctx.load_image_bytes_sized(bytes, min_svg_px)`, `ctx.load_image_static(bytes)`, `ctx.load_image_static_sized(bytes, min_svg_px)`, `ctx.load_raw_image(width, height, rowstride, format, data)`, `ctx.create_dynamic_image(...)`, `ctx.update_dynamic_image(...)`, `ctx.update_dynamic_image_region(...)`, `ctx.load_image_async(path, map)`, `ctx.set_image_retention(asset, retention)`, `ctx.image_retention(asset)`, `ctx.evict_image_pixels(asset)`, `ctx.reload_image(asset, path)`, `ctx.unload_image(asset)`, plus `ctx.load_font_bytes(bytes)`, `ctx.load_font_static(bytes)`, and `ctx.load_font_file(path)`.
- Timers & filesystem watch: `Timer::once(key, duration, msg)` (resets on key change), `Timer::every(key, interval, msg)`, and zero-thread Linux `inotify` `FileWatch::path(key, path, map)` / `FileWatch::paths(key, paths, map)`.
- System telemetry: `System::{cpu, memory, time, gpu, disk, network, battery, sensors, uptime, brightness, privacy}().every(...)` subscriptions (run on a single lazy off-thread `SystemSamplerWorker` on live Wayland so `/proc`, `/sys`, hwmon, GPU sysfs, and `statvfs` never stall the UI thread; deterministic inline in `HeadlessRuntime`) and direct `ctx.system().sample_*()` queries (returning `Result<T>` for `/proc` and `/sys` samplers, including `sample_sensors()` and `sample_gpu()`), plus formatted units (`ByteSize`, `DataRate`, `RateUnit`, `FreqUnit`, `LocalDateTime`, `CalendarMonth`).

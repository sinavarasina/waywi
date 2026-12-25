//! Role-safe declarative Wayland surface builders (`LayerSurface`, `WindowSurface`,
//! `PopupSurface`, `LockSurface`) sharing [`SurfaceProps<M>`] and lazily boxed [`SurfaceCold<M>`].

use waywi_core::arena::{FrameSharedFn, FrameVec};
use waywi_core::color::Color;
use waywi_core::display::Output;
use waywi_core::geometry::{Bounds, Edges, Length, LogicalPx, Size};
use waywi_core::shared_str::SharedStr;

use crate::elements::{Element, IntoElement};
use crate::input::{
    AccessibleProps, AccessibleRole, CursorShape, DndEvent, GestureEvent, ImeConfig, ImeEvent,
    KeyEvent, PointerConstraintMode, PointerEvent, RelativePointerEvent, TabletEvent, TouchEvent,
};
use crate::memo::{begin_surface_memo_check, set_memo_surface_hash};

use super::types::{
    Anchor, BackgroundBlur, BufferRetention, ColorSpace, InputMode, IntoSurfaceKey,
    KeyboardInteractivity, Layer, PopupPositioner, PopupSpec, SurfaceKey, SurfaceKind,
    WindowDecoration, WindowIcon,
};

/// Lazily allocated cold surface properties (handlers, accessibility, IME, popup spec, DnD,
/// window icon) so simple surfaces and memo hits stay compact.
#[doc(hidden)]
#[derive(Clone)]
pub struct SurfaceCold<M> {
    pub popup: Option<PopupSpec>,
    pub window_icon: Option<WindowIcon>,
    pub dnd_mime_types: Vec<String>,
    pub a11y: AccessibleProps,
    pub ime: ImeConfig,
    pub on_close: Option<M>,
    pub on_key: Option<FrameSharedFn<KeyEvent, Option<M>>>,
    pub on_ime: Option<FrameSharedFn<ImeEvent, Option<M>>>,
    pub on_pointer_move: Option<FrameSharedFn<PointerEvent, Option<M>>>,
    pub on_pointer_up: Option<FrameSharedFn<PointerEvent, Option<M>>>,
    pub on_relative_pointer: Option<FrameSharedFn<RelativePointerEvent, Option<M>>>,
    pub on_dnd: Option<FrameSharedFn<DndEvent, Option<M>>>,
    pub on_touch: Option<FrameSharedFn<TouchEvent, Option<M>>>,
    pub on_gesture: Option<FrameSharedFn<GestureEvent, Option<M>>>,
    pub on_tablet: Option<FrameSharedFn<TabletEvent, Option<M>>>,
}

impl<M> std::fmt::Debug for SurfaceCold<M> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SurfaceCold")
            .field("popup", &self.popup)
            .field("window_icon", &self.window_icon)
            .field("a11y", &self.a11y)
            .finish_non_exhaustive()
    }
}

impl<M> Default for SurfaceCold<M> {
    fn default() -> Self {
        Self {
            popup: None,
            window_icon: None,
            dnd_mime_types: Vec::new(),
            a11y: AccessibleProps::default(),
            ime: ImeConfig::disabled(),
            on_close: None,
            on_key: None,
            on_ime: None,
            on_pointer_move: None,
            on_pointer_up: None,
            on_relative_pointer: None,
            on_dnd: None,
            on_touch: None,
            on_gesture: None,
            on_tablet: None,
        }
    }
}

impl<M: 'static> SurfaceCold<M> {
    fn map_with<N: 'static>(self, mapper: &FrameSharedFn<M, N>) -> SurfaceCold<N> {
        fn map_opt<E: 'static, M: 'static, N: 'static>(
            opt: Option<FrameSharedFn<E, Option<M>>>,
            mapper: &FrameSharedFn<M, N>,
        ) -> Option<FrameSharedFn<E, Option<N>>> {
            opt.map(|prev| {
                let m = mapper.clone();
                FrameSharedFn::new(move |ev| prev.call(ev).map(|msg| m.call(msg)))
            })
        }

        let on_key = map_opt(self.on_key, mapper);
        let on_ime = map_opt(self.on_ime, mapper);
        let on_pointer_move = map_opt(self.on_pointer_move, mapper);
        let on_pointer_up = map_opt(self.on_pointer_up, mapper);
        let on_relative_pointer = map_opt(self.on_relative_pointer, mapper);
        let on_dnd = map_opt(self.on_dnd, mapper);
        let on_touch = map_opt(self.on_touch, mapper);
        let on_gesture = map_opt(self.on_gesture, mapper);
        let on_tablet = map_opt(self.on_tablet, mapper);

        SurfaceCold {
            popup: self.popup,
            window_icon: self.window_icon,
            dnd_mime_types: self.dnd_mime_types,
            a11y: self.a11y,
            ime: self.ime,
            on_close: self.on_close.map(|m| mapper.call(m)),
            on_key,
            on_ime,
            on_pointer_move,
            on_pointer_up,
            on_relative_pointer,
            on_dnd,
            on_touch,
            on_gesture,
            on_tablet,
        }
    }
}

/// Unified declarative Wayland surface returned inside [`Surfaces<M>`](super::Surfaces).
///
/// Role-specific constructors ([`Surface::panel`], [`Surface::floating`], [`Surface::overlay`],
/// [`Surface::window`], [`Surface::popup`], [`Surface::session_lock`]) return role-typed builders
/// ([`LayerSurface`], [`WindowSurface`], [`PopupSurface`], [`LockSurface`]) so protocol-invalid
/// methods are rejected at compile time.
#[must_use]
#[derive(Clone)]
pub struct Surface<M = ()> {
    pub(crate) key: SurfaceKey,
    pub(crate) kind: SurfaceKind,
    pub(crate) output: Output,
    pub(crate) layer: Layer,
    pub(crate) anchor: Anchor,
    pub(crate) margin: Edges,
    pub(crate) size: Size,
    pub(crate) exclusive_zone: i32,
    pub(crate) keyboard_interactivity: KeyboardInteractivity,
    pub(crate) input_mode: InputMode,
    pub(crate) buffer_retention: Option<BufferRetention>,
    pub(crate) visible: bool,
    pub(crate) background: Color,
    pub(crate) title: SharedStr,
    pub(crate) namespace: SharedStr,
    pub(crate) cursor: CursorShape,
    pub(crate) decoration: WindowDecoration,
    pub(crate) background_blur: BackgroundBlur,
    pub(crate) color_space: ColorSpace,
    pub(crate) inhibit_idle: bool,
    pub(crate) pointer_constraint: PointerConstraintMode,
    pub(crate) children: FrameVec<Element<M>>,
    pub(crate) cold: Option<Box<SurfaceCold<M>>>,
    pub(crate) memo_hit: bool,
}

impl<M> std::fmt::Debug for Surface<M> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Surface")
            .field("key", &self.key)
            .field("kind", &self.kind)
            .field("visible", &self.visible)
            .field("memo_hit", &self.memo_hit)
            .finish_non_exhaustive()
    }
}

impl<M: 'static> Surface<M> {
    fn new_base(key: SurfaceKey, kind: SurfaceKind, output: Output) -> Self {
        set_memo_surface_hash(key.0);
        let (anchor, size, input_mode, layer, kb) = match kind {
            SurfaceKind::Panel => (
                Anchor::TOP | Anchor::LEFT | Anchor::RIGHT,
                Size::new(Length::Fill, LogicalPx(36.0)),
                InputMode::Full,
                Layer::Top,
                KeyboardInteractivity::None,
            ),
            SurfaceKind::Floating => (
                Anchor::empty(),
                Size::new(LogicalPx(200.0), LogicalPx(64.0)),
                InputMode::Full,
                Layer::Overlay,
                KeyboardInteractivity::None,
            ),
            SurfaceKind::Overlay => (
                Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
                Size::fill(),
                InputMode::Selective,
                Layer::Overlay,
                KeyboardInteractivity::None,
            ),
            SurfaceKind::Window => (
                Anchor::empty(),
                Size::new(LogicalPx(480.0), LogicalPx(320.0)),
                InputMode::Full,
                Layer::Top,
                KeyboardInteractivity::None,
            ),
            SurfaceKind::Popup => (
                Anchor::empty(),
                Size::new(LogicalPx(200.0), LogicalPx(120.0)),
                InputMode::Full,
                Layer::Overlay,
                KeyboardInteractivity::None,
            ),
            SurfaceKind::SessionLock => (
                Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
                Size::fill(),
                InputMode::Full,
                Layer::Overlay,
                KeyboardInteractivity::Exclusive,
            ),
        };
        Self {
            key,
            kind,
            output,
            layer,
            anchor,
            margin: Edges::ZERO,
            size,
            exclusive_zone: 0,
            keyboard_interactivity: kb,
            input_mode,
            buffer_retention: None,
            visible: true,
            background: Color::TRANSPARENT,
            title: SharedStr::EMPTY,
            namespace: SharedStr::EMPTY,
            cursor: CursorShape::Default,
            decoration: WindowDecoration::default(),
            background_blur: BackgroundBlur::None,
            color_space: ColorSpace::Default,
            inhibit_idle: false,
            pointer_constraint: PointerConstraintMode::None,
            children: FrameVec::new(),
            cold: None,
            memo_hit: false,
        }
    }

    #[inline]
    pub(crate) fn cold_mut(&mut self) -> &mut SurfaceCold<M> {
        self.cold
            .get_or_insert_with(|| Box::new(SurfaceCold::default()))
    }

    /// Declares an edge-anchored layer-shell panel surface (`zwlr_layer_shell_v1`).
    pub fn panel(key: impl IntoSurfaceKey, output: Output) -> LayerSurface<M> {
        LayerSurface::panel(key, output)
    }

    /// Declares a compact bounded floating layer surface (`zwlr_layer_shell_v1`).
    pub fn floating(key: impl IntoSurfaceKey, output: Output) -> LayerSurface<M> {
        LayerSurface::floating(key, output)
    }

    /// Declares a full-output transparent overlay surface (`zwlr_layer_shell_v1`).
    pub fn overlay(key: impl IntoSurfaceKey, output: Output) -> LayerSurface<M> {
        LayerSurface::overlay(key, output)
    }

    /// Declares an explicit XDG toplevel window (`xdg_wm_base`).
    pub fn window(key: impl IntoSurfaceKey) -> WindowSurface<M> {
        WindowSurface::new(key)
    }

    /// Declares a native Wayland session lockscreen surface (`ext_session_lock_v1`).
    pub fn session_lock(key: impl IntoSurfaceKey, output: Output) -> LockSurface<M> {
        LockSurface::new(key, output)
    }

    /// Declares a compositor-positioned XDG popup (`xdg_popup` + `xdg_positioner`).
    pub fn popup(key: impl IntoSurfaceKey, parent_surface: impl IntoSurfaceKey) -> PopupSurface<M> {
        PopupSurface::new(key, parent_surface)
    }

    /// Keyed surface memoization boundary.
    ///
    /// When `dep` equals the previous frame's value for `key`, `build` is skipped and the
    /// reconciler retains the surface unchanged in $O(1)$.
    pub fn memo<K, D, S, F>(key: K, dep: &D, build: F) -> Self
    where
        K: IntoSurfaceKey,
        D: PartialEq + Clone + 'static,
        S: Into<Self>,
        F: FnOnce(&D) -> S,
    {
        let surf_key = key.into_surface_key();
        set_memo_surface_hash(surf_key.0);
        if let Some(_build_guard) = begin_surface_memo_check(surf_key.0, dep) {
            let mut built = build(dep).into();
            built.key = surf_key;
            built
        } else {
            let mut hit = Self::new_base(surf_key, SurfaceKind::Floating, Output::Primary);
            hit.memo_hit = true;
            hit
        }
    }

    /// Maps emitted surface and child messages into a parent message type `N`.
    pub fn map<N: 'static, F>(self, f: F) -> Surface<N>
    where
        F: Fn(M) -> N + 'static,
    {
        let mapper = FrameSharedFn::new(f);
        self.map_with(&mapper)
    }

    pub(crate) fn map_with<N: 'static>(self, mapper: &FrameSharedFn<M, N>) -> Surface<N> {
        let mut mapped_children = FrameVec::with_capacity(self.children.len());
        for child in self.children {
            mapped_children.push(child.map_with(mapper));
        }
        Surface {
            key: self.key,
            kind: self.kind,
            output: self.output,
            layer: self.layer,
            anchor: self.anchor,
            margin: self.margin,
            size: self.size,
            exclusive_zone: self.exclusive_zone,
            keyboard_interactivity: self.keyboard_interactivity,
            input_mode: self.input_mode,
            buffer_retention: self.buffer_retention,
            visible: self.visible,
            background: self.background,
            title: self.title,
            namespace: self.namespace,
            cursor: self.cursor,
            decoration: self.decoration,
            background_blur: self.background_blur,
            color_space: self.color_space,
            inhibit_idle: self.inhibit_idle,
            pointer_constraint: self.pointer_constraint,
            children: mapped_children,
            cold: self.cold.map(|c| Box::new(c.map_with(mapper))),
            memo_hit: self.memo_hit,
        }
    }
}

/// Internal sealed accessor implemented by WayWi's role-typed surface builders.
#[doc(hidden)]
pub trait SealedSurface<M> {
    #[doc(hidden)]
    fn surface_mut(&mut self) -> &mut Surface<M>;
    #[doc(hidden)]
    fn into_inner_surface(self) -> Surface<M>;
}

/// Shared surface properties, input/IME/DnD/accessibility bindings, child builders, and
/// declarative combinators implemented uniformly across [`Surface`], [`LayerSurface`],
/// [`WindowSurface`], [`PopupSurface`], and [`LockSurface`].
pub trait SurfaceProps<M: 'static>: SealedSurface<M> + Sized {
    fn size(mut self, size: impl Into<Size>) -> Self {
        self.surface_mut().size = size.into();
        self
    }

    /// Sets the surface width independently.
    fn width(mut self, width: impl Into<Length>) -> Self {
        self.surface_mut().size.width = width.into();
        self
    }

    /// Sets the surface height independently.
    fn height(mut self, height: impl Into<Length>) -> Self {
        self.surface_mut().size.height = height.into();
        self
    }

    fn input_mode(mut self, mode: InputMode) -> Self {
        self.surface_mut().input_mode = mode;
        self
    }

    fn buffer_retention(mut self, retention: BufferRetention) -> Self {
        self.surface_mut().buffer_retention = Some(retention);
        self
    }

    fn visible(mut self, visible: bool) -> Self {
        self.surface_mut().visible = visible;
        self
    }

    fn background(mut self, color: Color) -> Self {
        self.surface_mut().background = color;
        self
    }

    fn cursor(mut self, shape: CursorShape) -> Self {
        self.surface_mut().cursor = shape;
        self
    }

    fn background_blur(mut self, enabled: bool) -> Self {
        self.surface_mut().background_blur = if enabled {
            BackgroundBlur::Full
        } else {
            BackgroundBlur::None
        };
        self
    }

    fn background_blur_region(mut self, region: Option<Bounds>) -> Self {
        self.surface_mut().background_blur = match region {
            Some(r) => BackgroundBlur::Region(r),
            None => BackgroundBlur::None,
        };
        self
    }

    fn color_space(mut self, space: ColorSpace) -> Self {
        self.surface_mut().color_space = space;
        self
    }

    fn inhibit_idle(mut self, inhibit: bool) -> Self {
        self.surface_mut().inhibit_idle = inhibit;
        self
    }

    fn pointer_constraint(mut self, mode: PointerConstraintMode) -> Self {
        self.surface_mut().pointer_constraint = mode;
        self
    }

    fn dnd_mime_types<I, S>(mut self, mimes: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.surface_mut().cold_mut().dnd_mime_types = mimes.into_iter().map(Into::into).collect();
        self
    }

    fn accessible_role(mut self, role: AccessibleRole) -> Self {
        self.surface_mut().cold_mut().a11y.role = Some(role);
        self
    }

    fn accessible_label(mut self, label: impl Into<SharedStr>) -> Self {
        self.surface_mut().cold_mut().a11y.label = Some(label.into());
        self
    }

    fn accessible_description(mut self, description: impl Into<SharedStr>) -> Self {
        self.surface_mut().cold_mut().a11y.description = Some(description.into());
        self
    }

    fn accessible_value(mut self, value: impl Into<SharedStr>) -> Self {
        self.surface_mut().cold_mut().a11y.value = Some(value.into());
        self
    }

    fn accessible_hidden(mut self, hidden: bool) -> Self {
        self.surface_mut().cold_mut().a11y.hidden = hidden;
        self
    }

    fn child(mut self, child: impl IntoElement<M>) -> Self {
        self.surface_mut().children.push(child.into_element());
        self
    }

    fn maybe_child(mut self, child: Option<impl IntoElement<M>>) -> Self {
        if let Some(c) = child {
            self.surface_mut().children.push(c.into_element());
        }
        self
    }

    fn child_if<E>(mut self, condition: bool, build: impl FnOnce() -> E) -> Self
    where
        E: IntoElement<M>,
    {
        if condition {
            self.surface_mut().children.push(build().into_element());
        }
        self
    }

    fn children<I, E>(mut self, children: I) -> Self
    where
        I: IntoIterator<Item = E>,
        E: IntoElement<M>,
    {
        let out = &mut self.surface_mut().children;
        for child in children {
            out.push(child.into_element());
        }
        self
    }

    /// Conditionally transforms `self` inline without `let mut`.
    #[inline]
    fn when(self, condition: bool, f: impl FnOnce(Self) -> Self) -> Self {
        if condition { f(self) } else { self }
    }

    /// Transforms `self` with the unwrapped `Option<T>` value when `Some`.
    #[inline]
    fn when_some<T>(self, option: Option<T>, f: impl FnOnce(Self, T) -> Self) -> Self {
        if let Some(value) = option {
            f(self, value)
        } else {
            self
        }
    }

    /// Applies an arbitrary modifier closure inline.
    #[inline]
    fn apply(self, f: impl FnOnce(Self) -> Self) -> Self {
        f(self)
    }

    fn on_close(mut self, msg: M) -> Self {
        self.surface_mut().cold_mut().on_close = Some(msg);
        self
    }

    fn on_key<F>(mut self, handler: F) -> Self
    where
        F: Fn(KeyEvent) -> Option<M> + 'static,
    {
        self.surface_mut().cold_mut().on_key = Some(FrameSharedFn::new(handler));
        self
    }

    fn ime(mut self, config: ImeConfig) -> Self {
        self.surface_mut().cold_mut().ime = config;
        self
    }

    fn on_ime<F>(mut self, handler: F) -> Self
    where
        F: Fn(ImeEvent) -> Option<M> + 'static,
    {
        self.surface_mut().cold_mut().on_ime = Some(FrameSharedFn::new(handler));
        self
    }

    fn on_pointer_move<F>(mut self, handler: F) -> Self
    where
        F: Fn(PointerEvent) -> Option<M> + 'static,
    {
        self.surface_mut().cold_mut().on_pointer_move = Some(FrameSharedFn::new(handler));
        self
    }

    fn on_pointer_up<F>(mut self, handler: F) -> Self
    where
        F: Fn(PointerEvent) -> Option<M> + 'static,
    {
        self.surface_mut().cold_mut().on_pointer_up = Some(FrameSharedFn::new(handler));
        self
    }

    fn on_relative_pointer<F>(mut self, handler: F) -> Self
    where
        F: Fn(RelativePointerEvent) -> Option<M> + 'static,
    {
        self.surface_mut().cold_mut().on_relative_pointer = Some(FrameSharedFn::new(handler));
        self
    }

    fn on_dnd<F>(mut self, handler: F) -> Self
    where
        F: Fn(DndEvent) -> Option<M> + 'static,
    {
        self.surface_mut().cold_mut().on_dnd = Some(FrameSharedFn::new(handler));
        self
    }

    fn on_touch<F>(mut self, handler: F) -> Self
    where
        F: Fn(TouchEvent) -> Option<M> + 'static,
    {
        self.surface_mut().cold_mut().on_touch = Some(FrameSharedFn::new(handler));
        self
    }

    fn on_gesture<F>(mut self, handler: F) -> Self
    where
        F: Fn(GestureEvent) -> Option<M> + 'static,
    {
        self.surface_mut().cold_mut().on_gesture = Some(FrameSharedFn::new(handler));
        self
    }

    fn on_tablet<F>(mut self, handler: F) -> Self
    where
        F: Fn(TabletEvent) -> Option<M> + 'static,
    {
        self.surface_mut().cold_mut().on_tablet = Some(FrameSharedFn::new(handler));
        self
    }

    /// Converts this role-typed builder into a unified [`Surface<M>`].
    #[inline]
    fn into_surface(self) -> Surface<M> {
        self.into_inner_surface()
    }
}

impl<M> SealedSurface<M> for Surface<M> {
    #[inline]
    fn surface_mut(&mut self) -> &mut Surface<M> {
        self
    }

    #[inline]
    fn into_inner_surface(self) -> Surface<M> {
        self
    }
}

impl<M: 'static> SurfaceProps<M> for Surface<M> {}

/// Role-typed Wayland layer-shell surface builder (`zwlr_layer_shell_v1`: panel, floating, or
/// overlay).
#[must_use]
#[derive(Debug, Clone)]
pub struct LayerSurface<M = ()> {
    inner: Surface<M>,
}

impl<M: 'static> LayerSurface<M> {
    /// Declares an edge-anchored panel surface (`zwlr_layer_shell_v1`).
    pub fn panel(key: impl IntoSurfaceKey, output: Output) -> Self {
        Self {
            inner: Surface::new_base(key.into_surface_key(), SurfaceKind::Panel, output),
        }
    }

    /// Declares a compact bounded floating layer surface (`zwlr_layer_shell_v1`).
    pub fn floating(key: impl IntoSurfaceKey, output: Output) -> Self {
        Self {
            inner: Surface::new_base(key.into_surface_key(), SurfaceKind::Floating, output),
        }
    }

    /// Declares a full-output transparent overlay surface (`zwlr_layer_shell_v1`).
    pub fn overlay(key: impl IntoSurfaceKey, output: Output) -> Self {
        Self {
            inner: Surface::new_base(key.into_surface_key(), SurfaceKind::Overlay, output),
        }
    }

    pub fn layer(mut self, layer: Layer) -> Self {
        self.inner.layer = layer;
        self
    }

    pub fn anchor(mut self, anchor: Anchor) -> Self {
        self.inner.anchor = anchor;
        self
    }

    pub fn margin(mut self, margin: impl Into<Edges>) -> Self {
        self.inner.margin = margin.into();
        self
    }

    pub fn exclusive_zone(mut self, zone: LogicalPx) -> Self {
        self.inner.exclusive_zone = zone.round_i32();
        self
    }

    /// Requests `-1` exclusive zone (overlay ignores other surfaces' exclusive zones).
    pub fn ignore_exclusive_zone(mut self) -> Self {
        self.inner.exclusive_zone = -1;
        self
    }

    pub fn keyboard_interactivity(mut self, policy: KeyboardInteractivity) -> Self {
        self.inner.keyboard_interactivity = policy;
        self
    }

    pub fn namespace(mut self, namespace: impl Into<SharedStr>) -> Self {
        self.inner.namespace = namespace.into();
        self
    }

    pub fn map<N: 'static, F>(self, f: F) -> LayerSurface<N>
    where
        F: Fn(M) -> N + 'static,
    {
        LayerSurface {
            inner: self.inner.map(f),
        }
    }
}

impl<M> SealedSurface<M> for LayerSurface<M> {
    #[inline]
    fn surface_mut(&mut self) -> &mut Surface<M> {
        &mut self.inner
    }

    #[inline]
    fn into_inner_surface(self) -> Surface<M> {
        self.inner
    }
}

impl<M: 'static> SurfaceProps<M> for LayerSurface<M> {}

impl<M: 'static> From<LayerSurface<M>> for Surface<M> {
    #[inline]
    fn from(value: LayerSurface<M>) -> Self {
        value.inner
    }
}

/// Role-typed XDG toplevel window builder (`xdg_wm_base`).
#[must_use]
#[derive(Debug, Clone)]
pub struct WindowSurface<M = ()> {
    inner: Surface<M>,
}

impl<M: 'static> WindowSurface<M> {
    /// Declares an explicit XDG toplevel window (`xdg_wm_base`).
    pub fn new(key: impl IntoSurfaceKey) -> Self {
        Self {
            inner: Surface::new_base(key.into_surface_key(), SurfaceKind::Window, Output::Primary),
        }
    }

    pub fn title(mut self, title: impl Into<SharedStr>) -> Self {
        self.inner.title = title.into();
        self
    }

    /// Configures `zxdg_decoration_manager_v1` decoration mode for this window.
    pub fn decoration(mut self, decoration: WindowDecoration) -> Self {
        self.inner.decoration = decoration;
        self
    }

    /// Sets a native toplevel window icon (`xdg_toplevel_icon_v1`).
    pub fn window_icon(mut self, icon: WindowIcon) -> Self {
        self.inner.cold_mut().window_icon = Some(icon);
        self
    }

    /// Convenience helper setting a toplevel window icon by XDG icon theme name.
    pub fn window_icon_name(mut self, name: impl Into<SharedStr>) -> Self {
        self.inner.cold_mut().window_icon = Some(WindowIcon::Name(name.into()));
        self
    }

    /// Clears any explicit toplevel window icon.
    pub fn clear_window_icon(mut self) -> Self {
        if let Some(cold) = self.inner.cold.as_deref_mut() {
            cold.window_icon = None;
        }
        self
    }

    pub fn map<N: 'static, F>(self, f: F) -> WindowSurface<N>
    where
        F: Fn(M) -> N + 'static,
    {
        WindowSurface {
            inner: self.inner.map(f),
        }
    }
}

impl<M> SealedSurface<M> for WindowSurface<M> {
    #[inline]
    fn surface_mut(&mut self) -> &mut Surface<M> {
        &mut self.inner
    }

    #[inline]
    fn into_inner_surface(self) -> Surface<M> {
        self.inner
    }
}

impl<M: 'static> SurfaceProps<M> for WindowSurface<M> {}

impl<M: 'static> From<WindowSurface<M>> for Surface<M> {
    #[inline]
    fn from(value: WindowSurface<M>) -> Self {
        value.inner
    }
}

/// Role-typed XDG popup builder (`xdg_popup` + `xdg_positioner`).
#[must_use]
#[derive(Debug, Clone)]
pub struct PopupSurface<M = ()> {
    inner: Surface<M>,
}

impl<M: 'static> PopupSurface<M> {
    /// Declares a compositor-positioned XDG popup attached to `parent_surface`.
    pub fn new(key: impl IntoSurfaceKey, parent_surface: impl IntoSurfaceKey) -> Self {
        let mut inner =
            Surface::new_base(key.into_surface_key(), SurfaceKind::Popup, Output::Primary);
        inner.cold_mut().popup = Some(PopupSpec {
            parent: parent_surface.into_surface_key(),
            positioner: PopupPositioner::default(),
            grab: true,
            desired_size: None,
        });
        Self { inner }
    }

    /// Targets a specific output when matching a multi-output parent surface.
    pub fn output(mut self, output: Output) -> Self {
        self.inner.output = output;
        self
    }

    /// Replaces the [`PopupPositioner`] for this popup surface.
    pub fn positioner(mut self, positioner: PopupPositioner) -> Self {
        if let Some(ref mut spec) = self.inner.cold_mut().popup {
            spec.positioner = positioner;
        }
        self
    }

    /// Controls whether this popup requests an implicit compositor grab (`xdg_popup.grab`, default
    /// `true`).
    pub fn popup_grab(mut self, grab: bool) -> Self {
        if let Some(ref mut spec) = self.inner.cold_mut().popup {
            spec.grab = grab;
        }
        self
    }

    pub fn map<N: 'static, F>(self, f: F) -> PopupSurface<N>
    where
        F: Fn(M) -> N + 'static,
    {
        PopupSurface {
            inner: self.inner.map(f),
        }
    }
}

impl<M> SealedSurface<M> for PopupSurface<M> {
    #[inline]
    fn surface_mut(&mut self) -> &mut Surface<M> {
        &mut self.inner
    }

    #[inline]
    fn into_inner_surface(self) -> Surface<M> {
        self.inner
    }
}

impl<M: 'static> SurfaceProps<M> for PopupSurface<M> {}

impl<M: 'static> From<PopupSurface<M>> for Surface<M> {
    #[inline]
    fn from(value: PopupSurface<M>) -> Self {
        value.inner
    }
}

/// Role-typed native Wayland session lockscreen surface builder (`ext_session_lock_v1`).
#[must_use]
#[derive(Debug, Clone)]
pub struct LockSurface<M = ()> {
    inner: Surface<M>,
}

impl<M: 'static> LockSurface<M> {
    /// Declares a native Wayland session lockscreen surface covering `output`.
    pub fn new(key: impl IntoSurfaceKey, output: Output) -> Self {
        Self {
            inner: Surface::new_base(key.into_surface_key(), SurfaceKind::SessionLock, output),
        }
    }

    pub fn map<N: 'static, F>(self, f: F) -> LockSurface<N>
    where
        F: Fn(M) -> N + 'static,
    {
        LockSurface {
            inner: self.inner.map(f),
        }
    }
}

impl<M> SealedSurface<M> for LockSurface<M> {
    #[inline]
    fn surface_mut(&mut self) -> &mut Surface<M> {
        &mut self.inner
    }

    #[inline]
    fn into_inner_surface(self) -> Surface<M> {
        self.inner
    }
}

impl<M: 'static> SurfaceProps<M> for LockSurface<M> {}

impl<M: 'static> From<LockSurface<M>> for Surface<M> {
    #[inline]
    fn from(value: LockSurface<M>) -> Self {
        value.inner
    }
}

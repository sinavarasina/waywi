//! Regrouped element properties (`LayoutProps`, `PaintProps`, boxed `ColdProps`) and the
//! [`ElementProps`] builder trait shared by all visual elements.

use waywi_core::arena::FrameSharedFn;
use waywi_core::geometry::{
    Align, Bounds, Edges, ElementAnchor, Length, LogicalPx, LogicalSize, Position, Size, Transform,
};
use waywi_core::shared_str::SharedStr;
use waywi_core::sound::SoundPlay;

use crate::animation::{ExitLayout, PresenceTransition, TransitionSpec};

use super::a11y::{AccessibleProps, AccessibleRole};
use super::cursor::CursorShape;
use super::events::{EventHandlers, GestureEvent, PointerEvent, ScrollEvent, TouchEvent};
use super::ime::ImeConfig;
use super::keys::{ElementKey, IntoElementKey, KeyEvent};
use super::tablet::TabletEvent;

/// Layout-affecting properties stored inline on every element (`Copy`).
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayoutProps {
    pub position: Position,
    pub size: Size,
    pub margin: Edges,
    pub min_width: Option<LogicalPx>,
    pub max_width: Option<LogicalPx>,
    pub min_height: Option<LogicalPx>,
    pub max_height: Option<LogicalPx>,
    pub flex: f32,
    pub aspect_ratio: Option<f32>,
    pub anchor: ElementAnchor,
    pub align_self: Option<Align>,
    pub col_span: u16,
    pub row_span: u16,
}

impl Default for LayoutProps {
    fn default() -> Self {
        Self {
            position: Position::Auto,
            size: Size::auto(),
            margin: Edges::ZERO,
            min_width: None,
            max_width: None,
            min_height: None,
            max_height: None,
            flex: 0.0,
            aspect_ratio: None,
            anchor: ElementAnchor::TopLeft,
            align_self: None,
            col_span: 1,
            row_span: 1,
        }
    }
}

/// Hot paint/visibility properties stored inline on every element (`Copy`).
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PaintProps {
    pub visible: bool,
    pub opacity: f32,
    pub transform: Transform,
    pub z_index: i32,
}

impl Default for PaintProps {
    fn default() -> Self {
        Self {
            visible: true,
            opacity: 1.0,
            transform: Transform::identity(),
            z_index: 0,
        }
    }
}

/// Opt-in declarative transition specs stored inside boxed [`ColdProps`].
#[doc(hidden)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ElementTransitions {
    pub opacity: Option<TransitionSpec>,
    pub transform: Option<TransitionSpec>,
    pub fill: Option<TransitionSpec>,
    pub corner_radius: Option<TransitionSpec>,
    pub border: Option<TransitionSpec>,
    pub shadow: Option<TransitionSpec>,
    pub outline: Option<TransitionSpec>,
    pub layout: Option<TransitionSpec>,
    pub size: Option<TransitionSpec>,
    pub enter: Option<PresenceTransition>,
    pub exit: Option<(PresenceTransition, ExitLayout)>,
}

impl ElementTransitions {
    #[inline]
    #[must_use]
    pub fn any(&self) -> bool {
        self.opacity.is_some()
            || self.transform.is_some()
            || self.fill.is_some()
            || self.corner_radius.is_some()
            || self.border.is_some()
            || self.shadow.is_some()
            || self.outline.is_some()
            || self.layout.is_some()
            || self.size.is_some()
            || self.enter.is_some()
            || self.exit.is_some()
    }
}

/// Cold interaction, accessibility, focus, layout-callback, and transition metadata allocated
/// lazily only on elements that actually use them.
#[doc(hidden)]
#[derive(Clone)]
pub struct ColdProps<M> {
    pub handlers: EventHandlers<M>,
    pub a11y: AccessibleProps,
    pub transitions: ElementTransitions,
    pub on_layout: Option<FrameSharedFn<Bounds, Option<M>>>,
    pub last_emitted_layout: Option<Bounds>,
    pub focusable: bool,
    pub focus_order: Option<i32>,
    pub on_focus: Option<M>,
    pub on_blur: Option<M>,
    pub on_key: Option<FrameSharedFn<KeyEvent, Option<M>>>,
    pub ime: Option<ImeConfig>,
}

impl<M> std::fmt::Debug for ColdProps<M> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ColdProps")
            .field("handlers", &self.handlers)
            .field("a11y", &self.a11y)
            .field("focusable", &self.focusable)
            .field("focus_order", &self.focus_order)
            .finish_non_exhaustive()
    }
}

impl<M> Default for ColdProps<M> {
    fn default() -> Self {
        Self {
            handlers: EventHandlers::default(),
            a11y: AccessibleProps::default(),
            transitions: ElementTransitions::default(),
            on_layout: None,
            last_emitted_layout: None,
            focusable: false,
            focus_order: None,
            on_focus: None,
            on_blur: None,
            on_key: None,
            ime: None,
        }
    }
}

impl<M: 'static> ColdProps<M> {
    pub(crate) fn map_with<N: 'static>(self, mapper: &FrameSharedFn<M, N>) -> ColdProps<N> {
        let on_layout = self.on_layout.map(|cb| {
            let m = mapper.clone();
            FrameSharedFn::new(move |b: Bounds| cb.call(b).map(|msg| m.call(msg)))
        });
        let on_key = self.on_key.map(|cb| {
            let m = mapper.clone();
            FrameSharedFn::new(move |ev: KeyEvent| cb.call(ev).map(|msg| m.call(msg)))
        });
        ColdProps {
            handlers: self.handlers.map(mapper),
            a11y: self.a11y,
            transitions: self.transitions,
            on_layout,
            last_emitted_layout: self.last_emitted_layout,
            focusable: self.focusable,
            focus_order: self.focus_order,
            on_focus: self.on_focus.map(|msg| mapper.call(msg)),
            on_blur: self.on_blur.map(|msg| mapper.call(msg)),
            on_key,
            ime: self.ime,
        }
    }
}

/// Shared layout, paint, and lazily-boxed cold properties on every visual element.
#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct CommonProps<M> {
    pub key: Option<ElementKey>,
    pub layout: LayoutProps,
    pub paint: PaintProps,
    pub input_enabled: bool,
    pub cursor: Option<CursorShape>,
    pub cold: Option<Box<ColdProps<M>>>,
}

impl<M> Default for CommonProps<M> {
    fn default() -> Self {
        Self {
            key: None,
            layout: LayoutProps::default(),
            paint: PaintProps::default(),
            input_enabled: true,
            cursor: None,
            cold: None,
        }
    }
}

impl<M> CommonProps<M> {
    #[inline]
    pub fn cold_mut(&mut self) -> &mut ColdProps<M> {
        self.cold
            .get_or_insert_with(|| Box::new(ColdProps::default()))
    }

    #[inline]
    #[must_use]
    pub fn transitions(&self) -> ElementTransitions {
        self.cold
            .as_ref()
            .map_or_else(ElementTransitions::default, |c| c.transitions)
    }
}

impl<M: 'static> CommonProps<M> {
    pub(crate) fn map_with<N: 'static>(self, mapper: &FrameSharedFn<M, N>) -> CommonProps<N> {
        CommonProps {
            key: self.key,
            layout: self.layout,
            paint: self.paint,
            input_enabled: self.input_enabled,
            cursor: self.cursor,
            cold: self.cold.map(|c| Box::new(c.map_with(mapper))),
        }
    }
}

/// Internal sealed accessor implemented by WayWi's built-in element types.
#[doc(hidden)]
pub trait SealedElement<M> {
    #[doc(hidden)]
    fn common_props_mut(&mut self) -> &mut CommonProps<M>;
}

/// Shared layout, paint, declarative combinators, transition, input, focus, and accessibility
/// builder methods implemented uniformly for every WayWi element (`Container`, `Text`, `Image`,
/// `Sprite`, `Canvas`).
pub trait ElementProps<M: 'static>: SealedElement<M> + Sized {
    fn key<K: IntoElementKey>(mut self, key: K) -> Self {
        self.common_props_mut().key = Some(key.into_element_key());
        self
    }

    fn position(mut self, position: Position) -> Self {
        self.common_props_mut().layout.position = position;
        self
    }

    fn size(mut self, size: impl Into<Size>) -> Self {
        self.common_props_mut().layout.size = size.into();
        self
    }

    /// Sets this element's width independently without disturbing its height.
    fn width(mut self, width: impl Into<Length>) -> Self {
        self.common_props_mut().layout.size.width = width.into();
        self
    }

    /// Sets this element's height independently without disturbing its width.
    fn height(mut self, height: impl Into<Length>) -> Self {
        self.common_props_mut().layout.size.height = height.into();
        self
    }

    /// Conditionally transforms `self` inside a declarative builder chain without `let mut`.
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

    /// Applies an arbitrary user-defined styling or modifier closure inline.
    #[inline]
    fn apply(self, f: impl FnOnce(Self) -> Self) -> Self {
        f(self)
    }

    /// Sets outer margin spacing around this element inside its parent layout.
    fn margin(mut self, margin: impl Into<Edges>) -> Self {
        self.common_props_mut().layout.margin = margin.into();
        self
    }

    /// Sets the proportional flex weight along a flex parent's main axis (`0.0` = non-flexible).
    fn flex(mut self, weight: f32) -> Self {
        self.common_props_mut().layout.flex = if weight.is_finite() {
            weight.max(0.0)
        } else {
            0.0
        };
        self
    }

    /// Overrides the parent container's cross-axis (flex/wrap) or vertical cell (grid) alignment
    /// for this element alone.
    fn align_self(mut self, align: Align) -> Self {
        self.common_props_mut().layout.align_self = Some(align);
        self
    }

    /// Sets a preferred `width / height` aspect ratio applied when one dimension is `Length::Auto`.
    fn aspect_ratio(mut self, ratio: f32) -> Self {
        self.common_props_mut().layout.aspect_ratio =
            (ratio.is_finite() && ratio > 0.0).then_some(ratio);
        self
    }

    /// Sets grid column span (`>= 1`) when placed inside a grid container.
    fn col_span(mut self, span: u16) -> Self {
        self.common_props_mut().layout.col_span = span.max(1);
        self
    }

    /// Sets grid row span (`>= 1`) when placed inside a grid container.
    fn row_span(mut self, span: u16) -> Self {
        self.common_props_mut().layout.row_span = span.max(1);
        self
    }

    /// Sets a minimum width constraint in logical pixels.
    fn min_width(mut self, width: LogicalPx) -> Self {
        self.common_props_mut().layout.min_width = Some(width.max(LogicalPx::ZERO));
        self
    }

    /// Sets a maximum width constraint in logical pixels.
    fn max_width(mut self, width: LogicalPx) -> Self {
        self.common_props_mut().layout.max_width = Some(width.max(LogicalPx::ZERO));
        self
    }

    /// Sets a minimum height constraint in logical pixels.
    fn min_height(mut self, height: LogicalPx) -> Self {
        self.common_props_mut().layout.min_height = Some(height.max(LogicalPx::ZERO));
        self
    }

    /// Sets a maximum height constraint in logical pixels.
    fn max_height(mut self, height: LogicalPx) -> Self {
        self.common_props_mut().layout.max_height = Some(height.max(LogicalPx::ZERO));
        self
    }

    /// Sets minimum `(width, height)` constraints in logical pixels.
    fn min_size(mut self, size: impl Into<LogicalSize>) -> Self {
        let size = size.into();
        let layout = &mut self.common_props_mut().layout;
        layout.min_width = Some(size.width.max(LogicalPx::ZERO));
        layout.min_height = Some(size.height.max(LogicalPx::ZERO));
        self
    }

    /// Sets maximum `(width, height)` constraints in logical pixels.
    fn max_size(mut self, size: impl Into<LogicalSize>) -> Self {
        let size = size.into();
        let layout = &mut self.common_props_mut().layout;
        layout.max_width = Some(size.width.max(LogicalPx::ZERO));
        layout.max_height = Some(size.height.max(LogicalPx::ZERO));
        self
    }

    fn anchor(mut self, anchor: ElementAnchor) -> Self {
        self.common_props_mut().layout.anchor = anchor;
        self
    }

    fn visible(mut self, visible: bool) -> Self {
        self.common_props_mut().paint.visible = visible;
        self
    }

    fn opacity(mut self, opacity: f32) -> Self {
        self.common_props_mut().paint.opacity = opacity.clamp(0.0, 1.0);
        self
    }

    fn transform(mut self, transform: Transform) -> Self {
        self.common_props_mut().paint.transform = transform;
        self
    }

    /// Opt-in retained opacity transition evaluated on `wl_surface.frame` VSync without rebuilding
    /// `view(state)`. Requires a stable `.key(...)`.
    fn transition_opacity(mut self, spec: TransitionSpec) -> Self {
        self.common_props_mut().cold_mut().transitions.opacity = Some(spec);
        self
    }

    /// Opt-in retained transform transition evaluated on `wl_surface.frame` VSync without
    /// rebuilding `view(state)`. Requires a stable `.key(...)`.
    fn transition_transform(mut self, spec: TransitionSpec) -> Self {
        self.common_props_mut().cold_mut().transitions.transform = Some(spec);
        self
    }

    /// Opt-in retained position transition (FLIP visual offset, zero child relayout).
    fn transition_layout(mut self, spec: TransitionSpec) -> Self {
        self.common_props_mut().cold_mut().transitions.layout = Some(spec);
        self
    }

    /// Opt-in retained layout-driven size transition (supports `Px`, `Percent`, `Fill`, and `Auto`).
    fn transition_size(mut self, spec: TransitionSpec) -> Self {
        self.common_props_mut().cold_mut().transitions.size = Some(spec);
        self
    }

    fn z_index(mut self, z_index: i32) -> Self {
        self.common_props_mut().paint.z_index = z_index;
        self
    }

    fn input_enabled(mut self, enabled: bool) -> Self {
        self.common_props_mut().input_enabled = enabled;
        self
    }

    /// Requests a compositor cursor shape (`wp_cursor_shape_v1` or `CursorShape::Hidden`)
    /// while the pointer hovers over this element.
    fn cursor(mut self, shape: CursorShape) -> Self {
        self.common_props_mut().cursor = Some(shape);
        self
    }

    /// Registers a callback invoked only when this element's laid-out [`Bounds`] change.
    fn on_layout<F>(mut self, handler: F) -> Self
    where
        F: Fn(Bounds) -> Option<M> + 'static,
    {
        self.common_props_mut().cold_mut().on_layout = Some(FrameSharedFn::new(handler));
        self
    }

    /// Marks whether this element participates in surface keyboard focus traversal (`Tab`).
    fn focusable(mut self, focusable: bool) -> Self {
        self.common_props_mut().cold_mut().focusable = focusable;
        self
    }

    /// Sets an explicit focus traversal sort order (lower values visited first).
    fn focus_order(mut self, order: i32) -> Self {
        self.common_props_mut().cold_mut().focus_order = Some(order);
        self
    }

    /// Emits `msg` when this element gains keyboard focus.
    fn on_focus(mut self, msg: M) -> Self {
        self.common_props_mut().cold_mut().on_focus = Some(msg);
        self
    }

    /// Emits `msg` when this element loses keyboard focus.
    fn on_blur(mut self, msg: M) -> Self {
        self.common_props_mut().cold_mut().on_blur = Some(msg);
        self
    }

    /// Handles keyboard events while this element has focus; returning `None` bubbles to surface.
    fn on_key<F>(mut self, handler: F) -> Self
    where
        F: Fn(KeyEvent) -> Option<M> + 'static,
    {
        self.common_props_mut().cold_mut().on_key = Some(FrameSharedFn::new(handler));
        self
    }

    fn on_click(mut self, msg: M) -> Self {
        self.common_props_mut().cold_mut().handlers.on_click = Some(msg);
        self
    }

    fn on_pointer_down<F>(mut self, handler: F) -> Self
    where
        F: Fn(PointerEvent) -> Option<M> + 'static,
    {
        self.common_props_mut()
            .cold_mut()
            .handlers
            .set_on_pointer_down(handler);
        self
    }

    fn on_pointer_up<F>(mut self, handler: F) -> Self
    where
        F: Fn(PointerEvent) -> Option<M> + 'static,
    {
        self.common_props_mut()
            .cold_mut()
            .handlers
            .set_on_pointer_up(handler);
        self
    }

    fn on_pointer_move<F>(mut self, handler: F) -> Self
    where
        F: Fn(PointerEvent) -> Option<M> + 'static,
    {
        self.common_props_mut()
            .cold_mut()
            .handlers
            .set_on_pointer_move(handler);
        self
    }

    fn on_hover(mut self, msg: M) -> Self {
        self.common_props_mut().cold_mut().handlers.on_hover = Some(msg);
        self
    }

    fn on_leave(mut self, msg: M) -> Self {
        self.common_props_mut().cold_mut().handlers.on_leave = Some(msg);
        self
    }

    /// Triggers an audio feedback sound on click when an audio playback backend is active.
    fn on_click_sound(mut self, sound: impl Into<SoundPlay>) -> Self {
        self.common_props_mut().cold_mut().handlers.on_click_sound = Some(sound.into());
        self
    }

    /// Triggers an audio feedback sound on pointer hover when an audio playback backend is active.
    fn on_hover_sound(mut self, sound: impl Into<SoundPlay>) -> Self {
        self.common_props_mut().cold_mut().handlers.on_hover_sound = Some(sound.into());
        self
    }

    fn on_scroll<F>(mut self, handler: F) -> Self
    where
        F: Fn(ScrollEvent) -> Option<M> + 'static,
    {
        self.common_props_mut()
            .cold_mut()
            .handlers
            .set_on_scroll(handler);
        self
    }

    fn on_touch<F>(mut self, handler: F) -> Self
    where
        F: Fn(TouchEvent) -> Option<M> + 'static,
    {
        self.common_props_mut()
            .cold_mut()
            .handlers
            .set_on_touch(handler);
        self
    }

    fn on_gesture<F>(mut self, handler: F) -> Self
    where
        F: Fn(GestureEvent) -> Option<M> + 'static,
    {
        self.common_props_mut()
            .cold_mut()
            .handlers
            .set_on_gesture(handler);
        self
    }

    fn on_tablet<F>(mut self, handler: F) -> Self
    where
        F: Fn(TabletEvent) -> Option<M> + 'static,
    {
        self.common_props_mut()
            .cold_mut()
            .handlers
            .set_on_tablet(handler);
        self
    }

    fn accessible_role(mut self, role: AccessibleRole) -> Self {
        self.common_props_mut().cold_mut().a11y.role = Some(role);
        self
    }

    fn accessible_label(mut self, label: impl Into<SharedStr>) -> Self {
        self.common_props_mut().cold_mut().a11y.label = Some(label.into());
        self
    }

    fn accessible_description(mut self, description: impl Into<SharedStr>) -> Self {
        self.common_props_mut().cold_mut().a11y.description = Some(description.into());
        self
    }

    fn accessible_value(mut self, value: impl Into<SharedStr>) -> Self {
        self.common_props_mut().cold_mut().a11y.value = Some(value.into());
        self
    }

    fn accessible_hidden(mut self, hidden: bool) -> Self {
        self.common_props_mut().cold_mut().a11y.hidden = hidden;
        self
    }

    /// Animates this keyed element into view on initial mount from `transition`'s starting
    /// opacity/transform toward its declared target properties.
    fn enter(mut self, transition: PresenceTransition) -> Self {
        self.common_props_mut().cold_mut().transitions.enter = Some(transition);
        self
    }

    /// Animates this keyed element out of view as a non-interactive ghost node upon removal
    /// (keeping its slot in sibling flow until settled via [`ExitLayout::InFlow`]).
    fn exit(mut self, transition: PresenceTransition) -> Self {
        self.common_props_mut().cold_mut().transitions.exit =
            Some((transition, ExitLayout::InFlow));
        self
    }

    /// Animates this keyed element out of view with an explicit [`ExitLayout`] policy
    /// (`InFlow` or `OutOfFlow`).
    fn exit_with_layout(mut self, transition: PresenceTransition, layout: ExitLayout) -> Self {
        self.common_props_mut().cold_mut().transitions.exit = Some((transition, layout));
        self
    }

    /// Associates a Wayland IME (`zwp_text_input_v3`) configuration with this element.
    fn ime(mut self, config: ImeConfig) -> Self {
        self.common_props_mut().cold_mut().ime = Some(config);
        self
    }
}

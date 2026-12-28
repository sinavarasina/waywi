//! Wayland seat, pointer, keyboard, and touch input delegates.

use smithay_client_toolkit::seat::keyboard::{
    KeyEvent as SctkKeyEvent, KeyboardHandler, Keymap, Keysym, Modifiers as SctkModifiers,
    RawModifiers,
};
use smithay_client_toolkit::seat::pointer::{
    PointerEvent as SctkPointerEvent, PointerEventKind, PointerHandler,
};
use smithay_client_toolkit::seat::touch::TouchHandler;
use smithay_client_toolkit::seat::{Capability as SeatCapability, SeatHandler, SeatState};
use wayland_client::backend::ObjectId;
use wayland_client::protocol::{wl_keyboard, wl_pointer, wl_seat, wl_surface, wl_touch};
use wayland_client::{Connection, Proxy, QueueHandle};

use crate::connection::WaylandState;
use crate::seat::{MappedPointerAction, map_key_event, map_modifiers, map_pointer_event};
use crate::surface_state::{ActiveTouch, WaylandEvent};
use waywi_core::geometry::{LogicalPx, Point};
use waywi_ui::input::{Modifiers, TouchEvent, TouchPhase};

fn seat_for_pointer(
    state: &WaylandState,
    pointer: &wl_pointer::WlPointer,
) -> Option<wl_seat::WlSeat> {
    let pid = pointer.id();
    state
        .pointers
        .iter()
        .find(|(_, p)| p.id() == pid)
        .map(|(s, _)| s.clone())
        .or_else(|| state.seat_state.seats().next())
}

fn seat_for_keyboard(
    state: &WaylandState,
    keyboard: &wl_keyboard::WlKeyboard,
) -> Option<wl_seat::WlSeat> {
    let kid = keyboard.id();
    state
        .keyboards
        .iter()
        .find(|(_, kb)| kb.id() == kid)
        .map(|(s, _)| s.clone())
        .or_else(|| state.seat_state.seats().next())
}

fn seat_for_touch(state: &WaylandState, touch: &wl_touch::WlTouch) -> Option<wl_seat::WlSeat> {
    let tid = touch.id();
    state
        .touches
        .iter()
        .find(|(_, t)| t.id() == tid)
        .map(|(s, _)| s.clone())
        .or_else(|| state.seat_state.seats().next())
}

fn remove_seat_keyboards(state: &mut WaylandState, seat_id: &ObjectId) -> bool {
    let had = state.has_keyboard;
    let mut i = 0;
    while i < state.keyboards.len() {
        if &state.keyboards[i].0.id() == seat_id {
            let (_, kb) = state.keyboards.swap_remove(i);
            kb.release();
        } else {
            i += 1;
        }
    }
    state.has_keyboard = !state.keyboards.is_empty();
    if state.focused_keyboard_seat.as_ref() == Some(seat_id) || !state.has_keyboard {
        state.focused_keyboard_surface = None;
        state.focused_keyboard_seat = None;
    }
    if !state.has_keyboard {
        state.modifiers = Modifiers::empty();
        state.keyboard_layouts.clear();
        state.keyboard_layout_index = 0;
    }
    had != state.has_keyboard
}

fn remove_seat_pointers(
    state: &mut WaylandState,
    seat_id: &ObjectId,
    qh: &QueueHandle<WaylandState>,
) -> bool {
    let had = state.has_pointer;
    let mut removed_ids = Vec::new();
    let mut i = 0;
    while i < state.pointers.len() {
        if &state.pointers[i].0.id() == seat_id {
            let (_, ptr) = state.pointers.swap_remove(i);
            removed_ids.push(ptr.id());
            ptr.release();
        } else {
            i += 1;
        }
    }
    let fallback = state.pointers.first().map(|(_, p)| p);
    for pid in &removed_ids {
        #[cfg(feature = "pointer-gestures")]
        state.pointer_gestures.remove_pointer(pid);
        #[cfg(feature = "cursor-shape")]
        state.cursor_shape.remove_pointer(pid);
        #[cfg(feature = "pointer-constraints")]
        state.pointer_constraints.remove_pointer(pid, fallback, qh);
        if state
            .last_pointer_enter
            .as_ref()
            .is_some_and(|(p, _)| &p.id() == pid)
        {
            state.last_pointer_enter = None;
            state.last_applied_cursor = None;
        }
    }
    #[cfg(not(feature = "pointer-constraints"))]
    // Pointer constraint cleanup is only compiled with `pointer-constraints`.
    let _unused = (fallback, qh);
    state.has_pointer = !state.pointers.is_empty();
    if state.pointer_focus_seat.as_ref() == Some(seat_id) || !state.has_pointer {
        state.pointer_focus_surface = None;
        state.pointer_focus_seat = None;
        if !state.has_pointer {
            state.last_pointer_enter = None;
            state.last_applied_cursor = None;
        }
    }
    had != state.has_pointer
}

fn remove_seat_touches(state: &mut WaylandState, seat_id: &ObjectId) -> bool {
    let had = state.has_touch;
    let mut i = 0;
    while i < state.touches.len() {
        if &state.touches[i].0.id() == seat_id {
            let (_, t) = state.touches.swap_remove(i);
            t.release();
        } else {
            i += 1;
        }
    }
    state
        .active_touches
        .retain(|_, active| active.seat_id.as_ref() != Some(seat_id));
    state.has_touch = !state.touches.is_empty();
    had != state.has_touch
}

impl SeatHandler for WaylandState {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _conn: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        self.dnd.add_seat(&seat, qh);
        #[cfg(feature = "ime")]
        self.ime.add_seat(&seat, qh);
        #[cfg(feature = "tablet")]
        self.tablet.add_seat(&seat, qh);
        #[cfg(feature = "idle-notify")]
        self.idle.on_seat_added(&seat, qh, &mut self.events);
        #[cfg(feature = "input-method")]
        self.input_method.on_seat_added(&seat, qh);
    }

    fn new_capability(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: SeatCapability,
    ) {
        let mut caps_changed = false;
        match capability {
            SeatCapability::Keyboard => {
                if let Ok(kb) = self.seat_state.get_keyboard::<Self, Self>(qh, &seat, None) {
                    let had = self.has_keyboard;
                    self.keyboards.push((seat, kb));
                    self.has_keyboard = true;
                    caps_changed = !had;
                }
            }
            SeatCapability::Pointer => {
                if let Ok(ptr) = self.seat_state.get_pointer(qh, &seat) {
                    let had = self.has_pointer;
                    #[cfg(feature = "pointer-gestures")]
                    self.pointer_gestures.add_pointer(&ptr, qh);
                    #[cfg(feature = "cursor-shape")]
                    self.cursor_shape.add_pointer(&ptr, qh);
                    #[cfg(feature = "pointer-constraints")]
                    self.pointer_constraints.add_pointer(&ptr, qh);
                    self.pointers.push((seat, ptr));
                    self.has_pointer = true;
                    caps_changed = !had;
                }
            }
            SeatCapability::Touch => {
                if let Ok(t) = self.seat_state.get_touch(qh, &seat) {
                    let had = self.has_touch;
                    self.touches.push((seat, t));
                    self.has_touch = true;
                    caps_changed = !had;
                }
            }
            _ => {}
        }
        if caps_changed {
            self.events.push_back(WaylandEvent::CapabilitiesChanged);
        }
    }

    fn remove_capability(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: SeatCapability,
    ) {
        let sid = seat.id();
        let caps_changed = match capability {
            SeatCapability::Keyboard => remove_seat_keyboards(self, &sid),
            SeatCapability::Pointer => remove_seat_pointers(self, &sid, qh),
            SeatCapability::Touch => remove_seat_touches(self, &sid),
            _ => false,
        };
        if caps_changed {
            self.events.push_back(WaylandEvent::CapabilitiesChanged);
        }
    }

    fn remove_seat(&mut self, _conn: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        let sid = seat.id();
        let mut caps_changed = false;
        caps_changed |= remove_seat_keyboards(self, &sid);
        caps_changed |= remove_seat_pointers(self, &sid, qh);
        caps_changed |= remove_seat_touches(self, &sid);
        if self
            .last_input_serial
            .as_ref()
            .is_some_and(|(s, _, _)| s.id() == sid)
        {
            self.last_input_serial = None;
        }
        self.dnd.remove_seat(&seat);
        #[cfg(feature = "ime")]
        self.ime.remove_seat(&seat);
        #[cfg(feature = "tablet")]
        self.tablet.remove_seat(&seat);
        #[cfg(feature = "idle-notify")]
        self.idle.remove_seat(&seat, &mut self.events);
        #[cfg(feature = "virtual-keyboard")]
        self.virtual_keyboard.remove_seat(&seat);
        #[cfg(feature = "input-method")]
        self.input_method.remove_seat(&seat);
        if caps_changed {
            self.events.push_back(WaylandEvent::CapabilitiesChanged);
        }
    }
}

impl PointerHandler for WaylandState {
    fn pointer_frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        pointer: &wl_pointer::WlPointer,
        events: &[SctkPointerEvent],
    ) {
        let seat = seat_for_pointer(self, pointer);
        let seat_id = seat.as_ref().map(Proxy::id);
        for ev in events {
            let Some(&key) = self.surface_by_obj.get(&ev.surface.id()) else {
                continue;
            };
            match ev.kind {
                PointerEventKind::Enter { serial } => {
                    self.pointer_focus_surface = Some(key);
                    self.pointer_focus_seat = seat_id.clone();
                    self.last_pointer_enter = Some((pointer.clone(), serial));
                    self.last_applied_cursor = None;
                }
                PointerEventKind::Leave { .. } => {
                    if self.pointer_focus_surface == Some(key) {
                        self.pointer_focus_surface = None;
                        self.pointer_focus_seat = None;
                        self.last_pointer_enter = None;
                        self.last_applied_cursor = None;
                    }
                }
                PointerEventKind::Press { serial, .. } => {
                    if let Some(ref s) = seat {
                        self.last_input_serial = Some((s.clone(), serial, ev.surface.clone()));
                    }
                }
                _ => {}
            }
            match map_pointer_event(ev) {
                MappedPointerAction::Enter { x, y } => {
                    self.last_pointer_pos
                        .insert(key, Point::new(LogicalPx(x), LogicalPx(y)));
                    self.events.push_back(WaylandEvent::PointerEnter {
                        key,
                        x,
                        y,
                        modifiers: self.modifiers,
                    });
                }
                MappedPointerAction::Leave => {
                    self.last_pointer_pos.remove(&key);
                    self.events.push_back(WaylandEvent::PointerLeave { key });
                }
                MappedPointerAction::Motion { x, y } => {
                    self.last_pointer_pos
                        .insert(key, Point::new(LogicalPx(x), LogicalPx(y)));
                    self.events.push_back(WaylandEvent::PointerMotion {
                        key,
                        x,
                        y,
                        modifiers: self.modifiers,
                    });
                }
                MappedPointerAction::Button {
                    x,
                    y,
                    button,
                    pressed,
                } => {
                    self.last_pointer_pos
                        .insert(key, Point::new(LogicalPx(x), LogicalPx(y)));
                    self.events.push_back(WaylandEvent::PointerButton {
                        key,
                        x,
                        y,
                        button,
                        pressed,
                        modifiers: self.modifiers,
                    });
                }
                MappedPointerAction::Scroll {
                    x,
                    y,
                    dx,
                    dy,
                    discrete_x,
                    discrete_y,
                    source,
                    stop_x,
                    stop_y,
                } => {
                    self.last_pointer_pos
                        .insert(key, Point::new(LogicalPx(x), LogicalPx(y)));
                    self.events.push_back(WaylandEvent::PointerScroll {
                        key,
                        x,
                        y,
                        dx,
                        dy,
                        discrete_x,
                        discrete_y,
                        source,
                        stop_x,
                        stop_y,
                        modifiers: self.modifiers,
                    });
                }
            }
        }
    }
}

impl KeyboardHandler for WaylandState {
    fn enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        keyboard: &wl_keyboard::WlKeyboard,
        surface: &wl_surface::WlSurface,
        _serial: u32,
        _raw: &[u32],
        _keysyms: &[Keysym],
    ) {
        self.focused_keyboard_surface = self.surface_by_obj.get(&surface.id()).copied();
        self.focused_keyboard_seat = seat_for_keyboard(self, keyboard).map(|s| s.id());
    }

    fn leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        surface: &wl_surface::WlSurface,
        _serial: u32,
    ) {
        if self.focused_keyboard_surface == self.surface_by_obj.get(&surface.id()).copied() {
            self.focused_keyboard_surface = None;
            self.focused_keyboard_seat = None;
        }
    }

    fn press_key(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        keyboard: &wl_keyboard::WlKeyboard,
        serial: u32,
        event: SctkKeyEvent,
    ) {
        if let Some(key) = self.focused_keyboard_surface {
            if let Some(seat) = seat_for_keyboard(self, keyboard)
                && let Some(surf) = self.surfaces.get(&key)
            {
                self.last_input_serial = Some((seat, serial, surf.role.wl_surface().clone()));
            }
            self.events.push_back(WaylandEvent::KeyboardKey {
                key,
                pressed: true,
                repeat: false,
                logical_key: map_key_event(&event),
                modifiers: self.modifiers,
                text: event.utf8,
            });
        }
    }

    fn repeat_key(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        event: SctkKeyEvent,
    ) {
        if let Some(key) = self.focused_keyboard_surface {
            self.events.push_back(WaylandEvent::KeyboardKey {
                key,
                pressed: true,
                repeat: true,
                logical_key: map_key_event(&event),
                modifiers: self.modifiers,
                text: event.utf8,
            });
        }
    }

    fn release_key(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        event: SctkKeyEvent,
    ) {
        if let Some(key) = self.focused_keyboard_surface {
            self.events.push_back(WaylandEvent::KeyboardKey {
                key,
                pressed: false,
                repeat: false,
                logical_key: map_key_event(&event),
                modifiers: self.modifiers,
                text: None,
            });
        }
    }

    fn update_modifiers(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        modifiers: SctkModifiers,
        _raw_modifiers: RawModifiers,
        layout: u32,
    ) {
        self.modifiers = map_modifiers(modifiers);
        if self.keyboard_layout_index != layout {
            self.keyboard_layout_index = layout;
            self.events.push_back(WaylandEvent::KeyboardLayoutChanged(
                self.keyboard_layout_info(),
            ));
        }
    }

    fn update_keymap(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        keymap: Keymap<'_>,
    ) {
        let layouts = crate::keyboard_layout::parse_xkb_layouts(&keymap.as_string());
        let had_layouts = !self.keyboard_layouts.is_empty();
        if !layouts.is_empty() || had_layouts {
            let has_layouts = !layouts.is_empty();
            self.keyboard_layouts = layouts;
            if had_layouts != has_layouts {
                self.events.push_back(WaylandEvent::CapabilitiesChanged);
            }
            self.events.push_back(WaylandEvent::KeyboardLayoutChanged(
                self.keyboard_layout_info(),
            ));
        }
    }
}

impl TouchHandler for WaylandState {
    fn down(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        touch: &wl_touch::WlTouch,
        serial: u32,
        _time: u32,
        surface: wl_surface::WlSurface,
        id: i32,
        position: (f64, f64),
    ) {
        if let Some(&key) = self.surface_by_obj.get(&surface.id()) {
            let seat = seat_for_touch(self, touch);
            let seat_id = seat.as_ref().map(Proxy::id);
            if let Some(s) = seat {
                self.last_input_serial = Some((s, serial, surface));
            }
            let x = position.0 as f32;
            let y = position.1 as f32;
            let pos = Point::new(LogicalPx(x), LogicalPx(y));
            self.active_touches.insert(
                id,
                ActiveTouch {
                    seat_id,
                    key,
                    x,
                    y,
                    shape: None,
                    orientation: None,
                },
            );
            self.events.push_back(WaylandEvent::Touch {
                key,
                event: TouchEvent {
                    id,
                    phase: TouchPhase::Down,
                    position: pos,
                    local_position: pos,
                    shape: None,
                    orientation: None,
                    modifiers: self.modifiers,
                },
            });
        }
    }

    fn up(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _touch: &wl_touch::WlTouch,
        _serial: u32,
        _time: u32,
        id: i32,
    ) {
        if let Some(active) = self.active_touches.remove(&id) {
            let pos = Point::new(LogicalPx(active.x), LogicalPx(active.y));
            self.events.push_back(WaylandEvent::Touch {
                key: active.key,
                event: TouchEvent {
                    id,
                    phase: TouchPhase::Up,
                    position: pos,
                    local_position: pos,
                    shape: active.shape,
                    orientation: active.orientation,
                    modifiers: self.modifiers,
                },
            });
        }
    }

    fn motion(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _touch: &wl_touch::WlTouch,
        _time: u32,
        id: i32,
        position: (f64, f64),
    ) {
        if let Some(active) = self.active_touches.get_mut(&id) {
            active.x = position.0 as f32;
            active.y = position.1 as f32;
            let pos = Point::new(LogicalPx(active.x), LogicalPx(active.y));
            let key = active.key;
            let shape = active.shape;
            let orientation = active.orientation;
            self.events.push_back(WaylandEvent::Touch {
                key,
                event: TouchEvent {
                    id,
                    phase: TouchPhase::Move,
                    position: pos,
                    local_position: pos,
                    shape,
                    orientation,
                    modifiers: self.modifiers,
                },
            });
        }
    }

    fn shape(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _touch: &wl_touch::WlTouch,
        id: i32,
        major: f64,
        minor: f64,
    ) {
        let shape = Some((major as f32, minor as f32));
        if let Some(active) = self.active_touches.get_mut(&id) {
            active.shape = shape;
        }
        // Enrich any same-frame queued Touch event for this contact atomically.
        for ev in self.events.iter_mut().rev() {
            if let WaylandEvent::Touch { event, .. } = ev
                && event.id == id
            {
                event.shape = shape;
                break;
            }
        }
    }

    fn orientation(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _touch: &wl_touch::WlTouch,
        id: i32,
        orientation: f64,
    ) {
        let orient = Some(orientation as f32);
        if let Some(active) = self.active_touches.get_mut(&id) {
            active.orientation = orient;
        }
        // Enrich any same-frame queued Touch event for this contact atomically.
        for ev in self.events.iter_mut().rev() {
            if let WaylandEvent::Touch { event, .. } = ev
                && event.id == id
            {
                event.orientation = orient;
                break;
            }
        }
    }

    fn cancel(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, touch: &wl_touch::WlTouch) {
        let modifiers = self.modifiers;
        let seat_id = seat_for_touch(self, touch).map(|s| s.id());
        let cancelled_ids: Vec<i32> = self
            .active_touches
            .iter()
            .filter(|(_, a)| seat_id.is_none() || a.seat_id == seat_id)
            .map(|(&id, _)| id)
            .collect();
        for id in cancelled_ids {
            if let Some(active) = self.active_touches.remove(&id) {
                let pos = Point::new(LogicalPx(active.x), LogicalPx(active.y));
                self.events.push_back(WaylandEvent::Touch {
                    key: active.key,
                    event: TouchEvent {
                        id,
                        phase: TouchPhase::Cancel,
                        position: pos,
                        local_position: pos,
                        shape: active.shape,
                        orientation: active.orientation,
                        modifiers,
                    },
                });
            }
        }
    }
}

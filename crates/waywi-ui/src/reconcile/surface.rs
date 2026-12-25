//! Retained per-surface state, pointer/keyboard/touch/gesture/tablet input dispatch, and frame
//! reconciliation reports over [`NodeArena`].

use std::time::Instant;

use waywi_core::arena::FrameSharedFn;
pub use waywi_core::display::RetainedSurfaceKey;
use waywi_core::geometry::{Bounds, BufferRect, LogicalPx, LogicalSize, Point, ScaleFactor};
use waywi_core::sound::SoundPlay;

use crate::input::{
    CursorShape, DndEvent, ElementKey, GestureEvent, HitTestNode, ImeConfig, ImeEvent, Key,
    KeyEvent, Modifiers, MouseButton, NodeId, PointerEvent, RelativePointerEvent, ScrollEvent,
    TabletEvent, TabletToolEventKind, TabletToolId, TouchEvent, TouchPhase, hit_test,
    hit_test_cursor, hit_test_focusable, hit_test_gesture, hit_test_pointer_and_cursor,
    hit_test_scroll, hit_test_tablet, hit_test_touch,
};
pub use crate::surface::SurfaceSpec;

use super::arena::{ChildList, NodeArena};
use super::focus;
use super::pass::PassOutput;
use super::retained::DrawCommand;

/// Retained state for one live visible surface.
pub struct RetainedSurface<M> {
    pub spec: SurfaceSpec,
    pub scale: ScaleFactor,
    /// Intrusive root list referencing nodes stored in [`Reconciler::arena`](super::Reconciler::arena).
    pub roots: ChildList,
    pub commands: Vec<DrawCommand>,
    pub hit_nodes: Vec<HitTestNode<M>>,
    /// Monotonic per-surface revision bumped whenever `hit_nodes` or layout geometry is rebuilt.
    pub hit_layout_seq: u64,
    pub has_custom_cursors: bool,
    pub hovered_node: Option<NodeId>,
    pub focused_node: Option<NodeId>,
    pub focused_key: Option<ElementKey>,
    /// Declared surface-level `Surface::ime` fallback when no focused element overrides IME.
    pub surface_ime: ImeConfig,
    /// Monotonic count of effective `ImeConfig` transitions on this surface.
    pub ime_sync_count: usize,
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
    pub touch_captures: Vec<(i32, NodeId)>,
    pub tablet_captures: Vec<(TabletToolId, NodeId)>,
    pub dirty_logical_rects: Vec<Bounds>,
    pub needs_redraw: bool,
    pub full_redraw: bool,
    pub input_region_dirty: bool,
    pub selective_input_rects: Vec<Bounds>,
    pub next_animation_deadline: Option<Instant>,
    pub has_active_transitions: bool,
}

impl<M> std::fmt::Debug for RetainedSurface<M> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RetainedSurface")
            .field("spec", &self.spec)
            .field("scale", &self.scale)
            .field("roots", &self.roots)
            .field("commands", &self.commands.len())
            .field("hit_nodes", &self.hit_nodes.len())
            .finish_non_exhaustive()
    }
}

impl<M: 'static> RetainedSurface<M> {
    #[inline]
    #[must_use]
    pub fn effective_logical_size(&self) -> LogicalSize {
        self.spec.logical_size
    }

    /// Recomputes `self.spec.ime` from the currently focused element (falling back to
    /// `self.surface_ime`). Returns `true` only when the effective [`ImeConfig`] actually changed.
    pub fn refresh_effective_ime(&mut self, arena: &NodeArena<M>) -> bool {
        let next = focus::resolve_effective_ime(arena, self.focused_node, &self.surface_ime);
        if next != self.spec.ime {
            self.spec.ime = next;
            self.ime_sync_count += 1;
            true
        } else {
            false
        }
    }

    /// Resolves the effective [`CursorShape`] at surface-local `pos`.
    #[must_use]
    pub fn cursor_at(&self, pos: Point) -> CursorShape {
        if !self.has_custom_cursors {
            return self.spec.cursor;
        }
        hit_test_cursor(&self.hit_nodes, pos).unwrap_or(self.spec.cursor)
    }

    /// Dispatches a logical click/tap at `pos` against hit-tested nodes.
    pub fn dispatch_click_at(&self, pos: Point) -> PointerDispatch<M>
    where
        M: Clone,
    {
        let Some((node, _)) = hit_test(&self.hit_nodes, pos) else {
            return PointerDispatch::default();
        };
        PointerDispatch {
            on_click: node.handlers.on_click.clone(),
            on_pointer: None,
            on_surface: None,
            on_blur: None,
            on_focus: None,
            focus_changed: false,
            ime_changed: false,
            click_sound: node.handlers.on_click_sound,
        }
    }

    /// Dispatches a pointer button press at `pos` against hit-tested nodes and updates focus.
    pub fn dispatch_pointer_down_at(
        &mut self,
        arena: &NodeArena<M>,
        pos: Point,
        button: MouseButton,
        modifiers: Modifiers,
    ) -> PointerDispatch<M>
    where
        M: Clone,
    {
        let focus_hit = hit_test_focusable(&self.hit_nodes, pos);
        let Some((node, local)) = hit_test(&self.hit_nodes, pos) else {
            let (focus_changed, on_blur, on_focus) = focus::apply_focus_change(
                arena,
                &mut self.focused_node,
                &mut self.focused_key,
                focus_hit,
            );
            let ime_changed = focus_changed && self.refresh_effective_ime(arena);
            return PointerDispatch {
                on_blur,
                on_focus,
                focus_changed,
                ime_changed,
                ..PointerDispatch::default()
            };
        };
        let hit_id = node.node_id;
        let on_pointer = node.handlers.on_pointer_down.as_ref().and_then(|h| {
            h.call(PointerEvent {
                position: pos,
                local_position: local,
                button: Some(button),
                modifiers,
            })
        });
        let on_click = node.handlers.on_click.clone();
        let click_sound = node.handlers.on_click_sound;

        let target_focus = focus::find_focusable_ancestor_for_id(arena, hit_id).or(focus_hit);
        let (focus_changed, on_blur, on_focus) = focus::apply_focus_change(
            arena,
            &mut self.focused_node,
            &mut self.focused_key,
            target_focus,
        );
        let ime_changed = focus_changed && self.refresh_effective_ime(arena);

        PointerDispatch {
            on_click,
            on_pointer,
            on_surface: None,
            on_blur,
            on_focus,
            focus_changed,
            ime_changed,
            click_sound,
        }
    }

    /// Programmatically focuses the retained focusable element matching `element_key`.
    pub fn focus_element_key(
        &mut self,
        arena: &NodeArena<M>,
        element_key: ElementKey,
    ) -> (bool, bool, Option<M>, Option<M>)
    where
        M: Clone,
    {
        let Some(target_link) = focus::find_focusable_by_key(arena, self.roots, element_key) else {
            return (false, false, None, None);
        };
        let target_id = arena.node_id(target_link);
        let (changed, on_blur, on_focus) = focus::apply_focus_change(
            arena,
            &mut self.focused_node,
            &mut self.focused_key,
            Some(target_id),
        );
        let ime_changed = changed && self.refresh_effective_ime(arena);
        (changed, ime_changed, on_blur, on_focus)
    }

    /// Clears keyboard focus on this surface.
    pub fn blur_focus(&mut self, arena: &NodeArena<M>) -> (bool, bool, Option<M>)
    where
        M: Clone,
    {
        let (changed, on_blur, _) =
            focus::apply_focus_change(arena, &mut self.focused_node, &mut self.focused_key, None);
        let ime_changed = changed && self.refresh_effective_ime(arena);
        (changed, ime_changed, on_blur)
    }

    /// Dispatches a keyboard event: focused element -> `Tab` focus ring -> surface fallback.
    pub fn dispatch_key(
        &mut self,
        arena: &NodeArena<M>,
        event: KeyEvent,
        out_msgs: &mut Vec<M>,
    ) -> (bool, bool, bool)
    where
        M: Clone,
    {
        if let Some(fid) = self.focused_node
            && let Some(link) = arena.resolve(fid)
            && let Some(on_key) = arena.cold_props(link).and_then(|c| c.on_key.as_ref())
            && let Some(msg) = on_key.call(event.clone())
        {
            out_msgs.push(msg);
            return (true, false, false);
        }

        if event.key == Key::Tab
            && !event
                .modifiers
                .intersects(Modifiers::CTRL | Modifiers::ALT | Modifiers::SUPER)
        {
            let reverse = event.modifiers.contains(Modifiers::SHIFT);
            let next = focus::advance_focus(arena, self.roots, self.focused_node, reverse);
            if next.is_some() {
                let (changed, on_blur, on_focus) = focus::apply_focus_change(
                    arena,
                    &mut self.focused_node,
                    &mut self.focused_key,
                    next,
                );
                let ime_changed = changed && self.refresh_effective_ime(arena);
                if let Some(m) = on_blur {
                    out_msgs.push(m);
                }
                if let Some(m) = on_focus {
                    out_msgs.push(m);
                }
                return (true, changed, ime_changed);
            }
        }

        if let Some(ref on_key) = self.on_key
            && let Some(msg) = on_key.call(event)
        {
            out_msgs.push(msg);
            return (true, false, false);
        }

        (false, false, false)
    }

    /// Dispatches a pointer button release at `pos`.
    pub fn dispatch_pointer_up_at(
        &self,
        pos: Point,
        button: MouseButton,
        modifiers: Modifiers,
    ) -> PointerDispatch<M> {
        let on_pointer = hit_test(&self.hit_nodes, pos).and_then(|(node, local)| {
            node.handlers.on_pointer_up.as_ref().and_then(|h| {
                h.call(PointerEvent {
                    position: pos,
                    local_position: local,
                    button: Some(button),
                    modifiers,
                })
            })
        });
        let on_surface = self.on_pointer_up.as_ref().and_then(|h| {
            h.call(PointerEvent {
                position: pos,
                local_position: pos,
                button: Some(button),
                modifiers,
            })
        });
        PointerDispatch {
            on_click: None,
            on_pointer,
            on_surface,
            on_blur: None,
            on_focus: None,
            focus_changed: false,
            ime_changed: false,
            click_sound: None,
        }
    }

    /// Dispatches a pointer scroll event against the topmost matching `on_scroll` handler.
    pub fn dispatch_scroll_at(&self, mut event: ScrollEvent) -> Option<M> {
        let (node, local) = hit_test_scroll(&self.hit_nodes, event.position)?;
        let on_scroll = node.handlers.on_scroll.as_ref()?;
        event.local_position = local;
        on_scroll.call(event)
    }

    /// Dispatches a multi-touch contact event with per-contact capture.
    pub fn dispatch_touch(&mut self, mut event: TouchEvent) -> TouchDispatch<M> {
        let target_node_id = match event.phase {
            TouchPhase::Down => {
                self.touch_captures.retain(|(id, _)| *id != event.id);
                if let Some((node, local)) = hit_test_touch(&self.hit_nodes, event.position) {
                    let nid = node.node_id;
                    self.touch_captures.push((event.id, nid));
                    event.local_position = local;
                    Some(nid)
                } else {
                    None
                }
            }
            TouchPhase::Move => self
                .touch_captures
                .iter()
                .find(|(id, _)| *id == event.id)
                .map(|(_, nid)| *nid),
            TouchPhase::Up | TouchPhase::Cancel => self
                .touch_captures
                .iter()
                .position(|(id, _)| *id == event.id)
                .map(|idx| self.touch_captures.swap_remove(idx).1),
        };

        let on_node = target_node_id.and_then(|nid| {
            let node = self.hit_nodes.iter().find(|n| n.node_id == nid)?;
            let handler = node.handlers.on_touch.as_ref()?;
            let mut node_ev = event;
            if event.phase != TouchPhase::Down {
                node_ev.local_position = node.surface_point_to_local(event.position);
            }
            handler.call(node_ev)
        });

        let on_surface = self.on_touch.as_ref().and_then(|h| {
            let mut surf_ev = event;
            surf_ev.local_position = event.position;
            h.call(surf_ev)
        });

        TouchDispatch {
            handled_by_touch: target_node_id.is_some() || on_surface.is_some(),
            on_node,
            on_surface,
        }
    }

    /// Dispatches a multi-finger touchpad gesture.
    pub fn dispatch_gesture(&self, event: GestureEvent) -> GestureDispatch<M> {
        let on_node =
            hit_test_gesture(&self.hit_nodes, event.position).and_then(|(node, local)| {
                let handler = node.handlers.on_gesture.as_ref()?;
                let mut node_ev = event;
                node_ev.local_position = local;
                handler.call(node_ev)
            });
        let on_surface = self.on_gesture.as_ref().and_then(|h| {
            let mut surf_ev = event;
            surf_ev.local_position = event.position;
            h.call(surf_ev)
        });
        GestureDispatch {
            on_node,
            on_surface,
        }
    }

    /// Dispatches a pen tablet tool or pad event with per-tool tip-down capture.
    pub fn dispatch_tablet(&mut self, event: TabletEvent) -> TabletDispatch<M> {
        match event {
            TabletEvent::Pad(_) => {
                let on_surface = self.on_tablet.as_ref().and_then(|h| h.call(event));
                TabletDispatch {
                    handled_by_tablet: on_surface.is_some(),
                    on_node: None,
                    on_surface,
                }
            }
            TabletEvent::Tool(tool_ev) => {
                let captured_id = match tool_ev.kind {
                    TabletToolEventKind::Down => {
                        self.tablet_captures
                            .retain(|(id, _)| *id != tool_ev.tool_id);
                        if let Some((node, _)) = hit_test_tablet(&self.hit_nodes, tool_ev.position)
                        {
                            self.tablet_captures.push((tool_ev.tool_id, node.node_id));
                            Some(node.node_id)
                        } else {
                            None
                        }
                    }
                    TabletToolEventKind::Up | TabletToolEventKind::ProximityOut => self
                        .tablet_captures
                        .iter()
                        .position(|(id, _)| *id == tool_ev.tool_id)
                        .map(|idx| self.tablet_captures.swap_remove(idx).1),
                    _ => self
                        .tablet_captures
                        .iter()
                        .find(|(id, _)| *id == tool_ev.tool_id)
                        .map(|(_, nid)| *nid),
                };

                let target = if let Some(nid) = captured_id {
                    self.hit_nodes
                        .iter()
                        .find(|n| n.node_id == nid)
                        .map(|n| (n, n.surface_point_to_local(tool_ev.position)))
                } else {
                    hit_test_tablet(&self.hit_nodes, tool_ev.position)
                };

                let has_node = target.is_some();
                let on_node = target.and_then(|(node, local)| {
                    let handler = node.handlers.on_tablet.as_ref()?;
                    let mut node_ev = tool_ev;
                    node_ev.local_position = local;
                    handler.call(TabletEvent::Tool(node_ev))
                });

                let on_surface = self.on_tablet.as_ref().and_then(|h| {
                    let mut surf_ev = tool_ev;
                    surf_ev.local_position = tool_ev.position;
                    h.call(TabletEvent::Tool(surf_ev))
                });

                TabletDispatch {
                    handled_by_tablet: has_node || on_surface.is_some(),
                    on_node,
                    on_surface,
                }
            }
        }
    }

    /// Updates hover state at `pos`, resolves cursor shape, and optionally fires `on_pointer_move`.
    pub fn dispatch_pointer_move_at(
        &mut self,
        pos: Point,
        modifiers: Modifiers,
        emit_move: bool,
    ) -> PointerMoveDispatch<M>
    where
        M: Clone,
    {
        let (hit, cursor_override) = if self.has_custom_cursors {
            hit_test_pointer_and_cursor(&self.hit_nodes, pos)
        } else {
            (hit_test(&self.hit_nodes, pos), None)
        };
        let cursor = cursor_override.unwrap_or(self.spec.cursor);
        let hovered_id = hit.map(|(n, _)| n.node_id);
        let on_node_move = if emit_move {
            hit.and_then(|(node, local)| {
                node.handlers.on_pointer_move.as_ref().and_then(|h| {
                    h.call(PointerEvent {
                        position: pos,
                        local_position: local,
                        button: None,
                        modifiers,
                    })
                })
            })
        } else {
            None
        };
        let on_surface_move = if emit_move {
            self.on_pointer_move.as_ref().and_then(|h| {
                h.call(PointerEvent {
                    position: pos,
                    local_position: pos,
                    button: None,
                    modifiers,
                })
            })
        } else {
            None
        };
        let hover = self.update_hover(hovered_id);
        PointerMoveDispatch {
            hover,
            on_node_move,
            on_surface_move,
            cursor,
        }
    }

    /// Extracts the `on_leave` message for the currently hovered node, if any.
    #[must_use]
    pub fn hovered_leave_message(&self) -> Option<M>
    where
        M: Clone,
    {
        let nid = self.hovered_node?;
        self.hit_nodes
            .iter()
            .find(|n| n.node_id == nid)
            .and_then(|n| n.handlers.on_leave.clone())
    }

    /// Extracts the `on_blur` message for the currently focused node in $O(1)$, if any.
    #[must_use]
    pub fn focused_blur_message(&self, arena: &NodeArena<M>) -> Option<M>
    where
        M: Clone,
    {
        let fid = self.focused_node?;
        arena
            .resolve(fid)
            .and_then(|l| arena.cold_props(l))
            .and_then(|c| c.on_blur.clone())
    }

    /// Re-evaluates pointer hover and cursor shape at stationary `pos`.
    pub fn reconcile_hover_and_cursor_at(
        &mut self,
        pos: Point,
    ) -> (Option<HoverTransition<M>>, CursorShape)
    where
        M: Clone,
    {
        let (hit, cursor_override) = if self.has_custom_cursors {
            hit_test_pointer_and_cursor(&self.hit_nodes, pos)
        } else {
            (hit_test(&self.hit_nodes, pos), None)
        };
        let cursor = cursor_override.unwrap_or(self.spec.cursor);
        let hovered_id = hit.map(|(n, _)| n.node_id);
        let hover = self.update_hover(hovered_id);
        (hover, cursor)
    }

    /// Updates `hovered_node` to `new_id` and returns any leave/hover messages and sound to emit.
    pub fn update_hover(&mut self, new_id: Option<NodeId>) -> Option<HoverTransition<M>>
    where
        M: Clone,
    {
        let prev_id = self.hovered_node;
        if new_id == prev_id {
            return None;
        }
        let on_leave = prev_id.and_then(|old| {
            self.hit_nodes
                .iter()
                .find(|n| n.node_id == old)
                .and_then(|n| n.handlers.on_leave.clone())
        });
        let hovered = new_id.and_then(|nid| self.hit_nodes.iter().find(|n| n.node_id == nid));
        let on_hover = hovered.and_then(|n| n.handlers.on_hover.clone());
        let on_hover_sound = hovered.and_then(|n| n.handlers.on_hover_sound);
        self.hovered_node = new_id;
        Some(HoverTransition {
            on_leave,
            on_hover,
            on_hover_sound,
        })
    }

    #[must_use]
    pub fn dirty_buffer_rects(&self) -> Vec<BufferRect> {
        let eff = self.effective_logical_size();
        let (max_w, max_h) = eff.to_buffer_ceil(self.scale);
        if self.full_redraw {
            return vec![BufferRect {
                x: 0,
                y: 0,
                width: max_w.0,
                height: max_h.0,
            }];
        }
        self.dirty_logical_rects
            .iter()
            .filter_map(|r| {
                let br = r
                    .outset(LogicalPx(1.0))
                    .to_buffer_rect(self.scale, max_w, max_h);
                if br.is_empty() { None } else { Some(br) }
            })
            .collect()
    }
}

/// Output of [`RetainedSurface::update_hover`] when the hovered node changes.
#[derive(Debug)]
pub struct HoverTransition<M> {
    pub on_leave: Option<M>,
    pub on_hover: Option<M>,
    pub on_hover_sound: Option<SoundPlay>,
}

/// Output of pointer click, press, or release dispatch on a [`RetainedSurface`].
#[derive(Debug)]
pub struct PointerDispatch<M> {
    pub on_click: Option<M>,
    pub on_pointer: Option<M>,
    pub on_surface: Option<M>,
    pub on_blur: Option<M>,
    pub on_focus: Option<M>,
    pub focus_changed: bool,
    pub ime_changed: bool,
    pub click_sound: Option<SoundPlay>,
}

impl<M> Default for PointerDispatch<M> {
    fn default() -> Self {
        Self {
            on_click: None,
            on_pointer: None,
            on_surface: None,
            on_blur: None,
            on_focus: None,
            focus_changed: false,
            ime_changed: false,
            click_sound: None,
        }
    }
}

/// Output of pointer motion + hover dispatch on a [`RetainedSurface`].
#[derive(Debug)]
pub struct PointerMoveDispatch<M> {
    pub hover: Option<HoverTransition<M>>,
    pub on_node_move: Option<M>,
    pub on_surface_move: Option<M>,
    pub cursor: CursorShape,
}

/// Output of touchscreen contact dispatch on a [`RetainedSurface`].
#[derive(Debug)]
pub struct TouchDispatch<M> {
    pub handled_by_touch: bool,
    pub on_node: Option<M>,
    pub on_surface: Option<M>,
}

/// Output of touchpad multi-finger gesture dispatch on a [`RetainedSurface`].
#[derive(Debug)]
pub struct GestureDispatch<M> {
    pub on_node: Option<M>,
    pub on_surface: Option<M>,
}

/// Output of graphics tablet tool/pad dispatch on a [`RetainedSurface`].
#[derive(Debug)]
pub struct TabletDispatch<M> {
    pub handled_by_tablet: bool,
    pub on_node: Option<M>,
    pub on_surface: Option<M>,
}

/// Output of one reconciliation pass across all declared surfaces.
#[derive(Debug)]
pub struct ReconcileReport<M> {
    pub removed_surfaces: Vec<RetainedSurfaceKey>,
    pub created_surfaces: Vec<RetainedSurfaceKey>,
    pub updated_surfaces: Vec<RetainedSurfaceKey>,
    pub skipped_memo_surfaces: usize,
    pub skipped_memo_elements: usize,
    pub retired_node_ids: Vec<NodeId>,
    pub next_animation_deadline: Option<Instant>,
    pub layout_events: Vec<M>,
    pub focus_events: Vec<M>,
    pub hover_events: Vec<M>,
}

impl<M> ReconcileReport<M> {
    pub(crate) fn merge_pass(&mut self, pass: &mut PassOutput<M>) {
        self.skipped_memo_elements += pass.skipped_memo;
        if !pass.retired_ids.is_empty() {
            self.retired_node_ids.append(&mut pass.retired_ids);
        }
        if !pass.layout_events.is_empty() {
            self.layout_events.append(&mut pass.layout_events);
        }
        if let Some(dl) = pass.next_deadline {
            self.next_animation_deadline =
                Some(self.next_animation_deadline.map_or(dl, |prev| prev.min(dl)));
        }
    }
}

impl<M> Default for ReconcileReport<M> {
    fn default() -> Self {
        Self {
            removed_surfaces: Vec::new(),
            created_surfaces: Vec::new(),
            updated_surfaces: Vec::new(),
            skipped_memo_surfaces: 0,
            skipped_memo_elements: 0,
            retired_node_ids: Vec::new(),
            next_animation_deadline: None,
            layout_events: Vec::new(),
            focus_events: Vec::new(),
            hover_events: Vec::new(),
        }
    }
}

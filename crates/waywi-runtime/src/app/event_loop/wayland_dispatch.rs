use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use crate::app::subscription_mgr::{LoopInbox, fanout_event};
use crate::geometry::{LogicalPx, Point};
use crate::input::{Key, KeyEvent, Modifiers, MouseButton, ScrollEvent};
use crate::reconcile::RetainedSurfaceKey;
use crate::wayland::{WaylandEvent, WaylandState};

use super::LoopRuntime;

fn push_message<M: Clone + 'static>(inbox: &Rc<RefCell<LoopInbox<M>>>, msg: M) {
    inbox.borrow_mut().messages.push_back(msg);
}

fn dispatch_pointer_hover_and_move<M: Clone + 'static>(
    rt: &mut LoopRuntime<M>,
    key: RetainedSurfaceKey,
    pos: Point,
    modifiers: Modifiers,
    emit_move: bool,
) -> Option<crate::input::CursorShape> {
    let mut guard = rt.inbox.borrow_mut();
    rt.core
        .dispatch_pointer_move(key, pos, modifiers, emit_move, &mut guard.messages)
        .1
}

fn dispatch_pointer_leave<M: Clone + 'static>(rt: &mut LoopRuntime<M>, key: RetainedSurfaceKey) {
    if let Some(surf) = rt.core.reconciler.surfaces.get_mut(&key)
        && let Some(tr) = surf.update_hover(None)
        && let Some(on_leave) = tr.on_leave
    {
        push_message(&rt.inbox, on_leave);
    }
}

fn dispatch_pointer_button<M: Clone + 'static>(
    rt: &mut LoopRuntime<M>,
    wl: &mut WaylandState,
    key: RetainedSurfaceKey,
    pos: Point,
    button: MouseButton,
    pressed: bool,
    modifiers: Modifiers,
) {
    let crate::reconcile::Reconciler {
        surfaces, arena, ..
    } = &mut rt.core.reconciler;
    let Some(surf) = surfaces.get_mut(&key) else {
        return;
    };
    let dispatch = if pressed {
        surf.dispatch_pointer_down_at(arena, pos, button, modifiers)
    } else {
        surf.dispatch_pointer_up_at(pos, button, modifiers)
    };
    #[cfg(feature = "ime")]
    if dispatch.ime_changed {
        wl.sync_ime_for_surface(key, &surf.spec.ime);
    }
    #[cfg(not(feature = "ime"))]
    let _ = wl;
    #[cfg(feature = "accessibility")]
    if dispatch.focus_changed {
        rt.a11y_dirty = true;
    }
    rt.core
        .dispatch_pointer_result(dispatch, &mut rt.inbox.borrow_mut().messages);
}

fn dispatch_scroll<M: Clone + 'static>(
    rt: &LoopRuntime<M>,
    key: RetainedSurfaceKey,
    event: ScrollEvent,
) {
    if let Some(surf) = rt.core.reconciler.surfaces.get(&key)
        && let Some(msg) = surf.dispatch_scroll_at(event)
    {
        push_message(&rt.inbox, msg);
    }
}

fn dispatch_keyboard_key<M: Clone + 'static>(
    rt: &mut LoopRuntime<M>,
    wl: &mut WaylandState,
    key: RetainedSurfaceKey,
    repeat: bool,
    logical_key: Key,
    modifiers: Modifiers,
    text: Option<String>,
) {
    let crate::reconcile::Reconciler {
        surfaces, arena, ..
    } = &mut rt.core.reconciler;
    let Some(surf) = surfaces.get_mut(&key) else {
        return;
    };
    let kev = KeyEvent {
        key: logical_key,
        modifiers,
        repeat,
        utf8: text.map(Into::into),
    };
    let mut out = Vec::new();
    let (_, focus_changed, ime_changed) = surf.dispatch_key(arena, kev, &mut out);
    #[cfg(feature = "ime")]
    if ime_changed {
        wl.sync_ime_for_surface(key, &surf.spec.ime);
    }
    #[cfg(not(feature = "ime"))]
    let _ = (wl, ime_changed);
    #[cfg(feature = "accessibility")]
    if focus_changed {
        rt.a11y_dirty = true;
    }
    #[cfg(not(feature = "accessibility"))]
    let _ = focus_changed;
    if !out.is_empty() {
        rt.inbox.borrow_mut().messages.extend(out);
    }
}

/// Phase 2: drain Wayland events (outputs, configures, scales, frame/buffer releases, input).
pub(crate) fn drain_wayland_events<M: Clone + 'static>(
    rt: &mut LoopRuntime<M>,
    wl: &mut WaylandState,
) {
    let mut dispatched_anim_frame = false;
    while let Some(ev) = wl.events.pop_front() {
        match ev {
            WaylandEvent::OutputsChanged => {
                wl.refresh_outputs();
                #[cfg(feature = "output-power")]
                let _ = wl.sync_output_power_subscription(
                    !rt.sub_mgr.output_power_subs.is_empty(),
                    &rt.qh,
                );
                wl.clear_frame_pending_all();
                if rt.sub_mgr.capabilities_subs.is_empty() {
                    wl.refresh_wayland_capabilities(&mut rt.core.capabilities);
                } else {
                    let prev_caps = rt.core.capabilities.clone();
                    wl.refresh_wayland_capabilities(&mut rt.core.capabilities);
                    if rt.core.capabilities != prev_caps {
                        fanout_event(
                            rt.core.capabilities.clone(),
                            &rt.sub_mgr.capabilities_subs,
                            &mut rt.inbox.borrow_mut().messages,
                        );
                    }
                }
                rt.core.memo_store.invalidate_all();
                rt.needs_view_sync = true;
            }
            WaylandEvent::CapabilitiesChanged => {
                if rt.sub_mgr.capabilities_subs.is_empty() {
                    wl.refresh_wayland_capabilities(&mut rt.core.capabilities);
                } else {
                    let prev_caps = rt.core.capabilities.clone();
                    wl.refresh_wayland_capabilities(&mut rt.core.capabilities);
                    if rt.core.capabilities != prev_caps {
                        fanout_event(
                            rt.core.capabilities.clone(),
                            &rt.sub_mgr.capabilities_subs,
                            &mut rt.inbox.borrow_mut().messages,
                        );
                    }
                }
                rt.needs_view_sync = true;
            }
            WaylandEvent::SurfaceConfigured { key, size } => {
                if rt.core.configured_sizes.insert(key, size) != Some(size) {
                    rt.core.memo_store.invalidate_surface(key.surface_key.0);
                    rt.needs_view_sync = true;
                }
            }
            WaylandEvent::SurfaceScaleChanged { key, scale } => {
                if rt.core.surface_scales.insert(key, scale) != Some(scale) {
                    rt.core.memo_store.invalidate_surface(key.surface_key.0);
                    rt.needs_view_sync = true;
                }
            }
            WaylandEvent::WindowCloseRequested { key } => {
                if let Some(surf) = rt.core.reconciler.surfaces.get(&key)
                    && let Some(msg) = &surf.on_close
                {
                    push_message(&rt.inbox, msg.clone());
                } else {
                    rt.core.quit_requested = true;
                }
            }
            WaylandEvent::PopupDismissed { key } => {
                if let Some(msg) = super::present::teardown_surface_with_popups(rt, wl, key, false)
                {
                    push_message(&rt.inbox, msg);
                }
            }
            WaylandEvent::LayerClosed { key } => {
                rt.core.memo_store.invalidate_surface(key.surface_key.0);
                if let Some(msg) = super::present::teardown_surface_with_popups(rt, wl, key, false)
                {
                    push_message(&rt.inbox, msg);
                }
            }
            WaylandEvent::ActivationToken { request_id, token } => {
                if let Some(cb) = rt.pending_activation_callbacks.remove(&request_id) {
                    push_message(&rt.inbox, cb(Ok(token)));
                }
            }
            WaylandEvent::SurfaceFrame { key } => {
                let now = Instant::now();
                let pointer_hit_seq_before = wl
                    .pointer_focus_surface
                    .filter(|&fk| fk == key)
                    .and_then(|fk| {
                        rt.core
                            .reconciler
                            .surfaces
                            .get(&fk)
                            .map(|s| s.hit_layout_seq)
                    });
                let (dirty_surfs, _, anim_msgs) = rt.core.reconciler.tick_animations_scoped(
                    crate::reconcile::AnimationTickScope::SurfaceVSync(key),
                    now,
                    &mut rt.core.renderer,
                    &rt.core.assets,
                );
                if !anim_msgs.is_empty() {
                    rt.inbox.borrow_mut().messages.extend(anim_msgs);
                }
                if let Some(prev_seq) = pointer_hit_seq_before
                    && let Some(&pos) = wl.last_pointer_pos.get(&key)
                    && rt
                        .core
                        .reconciler
                        .surfaces
                        .get(&key)
                        .is_some_and(|s| s.hit_layout_seq != prev_seq)
                {
                    let inbox = &rt.inbox;
                    if let Some(shape) = rt.core.reconcile_stationary_hover(key, pos, |msg| {
                        inbox.borrow_mut().messages.push_back(msg);
                    }) {
                        wl.apply_cursor_shape(shape);
                    }
                }
                let mut key_notified = false;
                for skey in dirty_surfs {
                    if let Some(s) = rt.core.reconciler.surfaces.get_mut(&skey) {
                        if s.input_region_dirty {
                            wl.apply_input_region(
                                skey,
                                s.spec.input_mode,
                                &s.selective_input_rects,
                            );
                            s.input_region_dirty = false;
                        }
                        if s.needs_redraw {
                            wl.notify_surface_damage(skey, &s.dirty_buffer_rects(), s.full_redraw);
                            if skey == key {
                                key_notified = true;
                            }
                        }
                    }
                }
                if !key_notified
                    && let Some(s) = rt.core.reconciler.surfaces.get(&key)
                    && s.needs_redraw
                {
                    wl.notify_surface_damage(key, &s.dirty_buffer_rects(), s.full_redraw);
                }
                if !dispatched_anim_frame && !rt.sub_mgr.animation_frame_subs.is_empty() {
                    dispatched_anim_frame = true;
                    fanout_event(
                        now,
                        &rt.sub_mgr.animation_frame_subs,
                        &mut rt.inbox.borrow_mut().messages,
                    );
                }
            }
            WaylandEvent::BufferReleased { key } => {
                if let Some(s) = rt.core.reconciler.surfaces.get_mut(&key)
                    && s.needs_redraw
                {
                    wl.notify_surface_damage(key, &s.dirty_buffer_rects(), s.full_redraw);
                }
            }
            WaylandEvent::PointerEnter {
                key,
                x,
                y,
                modifiers,
            } => {
                let pos = Point::new(LogicalPx(x), LogicalPx(y));
                if let Some(shape) = dispatch_pointer_hover_and_move(rt, key, pos, modifiers, false)
                {
                    wl.apply_cursor_shape(shape);
                }
            }
            WaylandEvent::PointerMotion {
                key,
                x,
                y,
                modifiers,
            } => {
                let pos = Point::new(LogicalPx(x), LogicalPx(y));
                if let Some(shape) = dispatch_pointer_hover_and_move(rt, key, pos, modifiers, true)
                {
                    wl.apply_cursor_shape(shape);
                }
            }
            WaylandEvent::PointerLeave { key } => dispatch_pointer_leave(rt, key),
            WaylandEvent::PointerButton {
                key,
                x,
                y,
                button,
                pressed,
                modifiers,
            } => {
                dispatch_pointer_button(
                    rt,
                    wl,
                    key,
                    Point::new(LogicalPx(x), LogicalPx(y)),
                    button,
                    pressed,
                    modifiers,
                );
            }
            WaylandEvent::PointerScroll {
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
                modifiers,
            } => {
                dispatch_scroll(
                    rt,
                    key,
                    ScrollEvent {
                        position: Point::new(LogicalPx(x), LogicalPx(y)),
                        local_position: Point::ZERO,
                        delta_x: LogicalPx(dx),
                        delta_y: LogicalPx(dy),
                        discrete_x,
                        discrete_y,
                        source,
                        stop_x,
                        stop_y,
                        modifiers,
                    },
                );
            }
            WaylandEvent::Touch { key, event } => {
                let mut guard = rt.inbox.borrow_mut();
                rt.core.dispatch_touch(key, event, &mut guard.messages);
            }
            #[cfg(feature = "pointer-gestures")]
            WaylandEvent::Gesture { key, event } => {
                let mut guard = rt.inbox.borrow_mut();
                rt.core.dispatch_gesture(key, event, &mut guard.messages);
            }
            #[cfg(feature = "tablet")]
            WaylandEvent::Tablet { key, event } => {
                let mut guard = rt.inbox.borrow_mut();
                rt.core.dispatch_tablet(key, event, &mut guard.messages);
            }
            WaylandEvent::KeyboardKey {
                key,
                pressed,
                repeat,
                logical_key,
                modifiers,
                text,
            } => {
                if pressed {
                    dispatch_keyboard_key(rt, wl, key, repeat, logical_key, modifiers, text);
                }
            }
            WaylandEvent::KeyboardLayoutChanged(info) => {
                fanout_event(
                    info,
                    &rt.sub_mgr.keyboard_layout_subs,
                    &mut rt.inbox.borrow_mut().messages,
                );
            }
            #[cfg(feature = "idle-notify")]
            WaylandEvent::Idle {
                timeout,
                input_only,
                idle,
            } => {
                let ev = if idle {
                    crate::idle::IdleEvent::Idled(timeout)
                } else {
                    crate::idle::IdleEvent::Resumed(timeout)
                };
                let mut guard = rt.inbox.borrow_mut();
                for (sub_t, sub_inp, map) in &rt.sub_mgr.idle_subs {
                    if *sub_t == timeout && *sub_inp == input_only {
                        guard.messages.push_back(map.call(ev));
                    }
                }
            }
            #[cfg(feature = "clipboard")]
            WaylandEvent::Clipboard(clip_ev) => {
                dispatch_clipboard_event(rt, clip_ev);
            }
            #[cfg(feature = "ime")]
            WaylandEvent::Ime { key, event } => {
                if matches!(event, crate::input::ImeEvent::Enter)
                    && let Some(surf) = rt.core.reconciler.surfaces.get(&key)
                {
                    wl.sync_ime_for_surface(key, &surf.spec.ime);
                }
                if let Some(surf) = rt.core.reconciler.surfaces.get(&key)
                    && let Some(ref on_ime) = surf.on_ime
                    && let Some(msg) = on_ime.call(event)
                {
                    push_message(&rt.inbox, msg);
                }
            }
            WaylandEvent::Dnd { key, event } => {
                if let Some(surf) = rt.core.reconciler.surfaces.get(&key)
                    && let Some(ref on_dnd) = surf.on_dnd
                    && let Some(msg) = on_dnd.call(event)
                {
                    push_message(&rt.inbox, msg);
                }
            }
            #[cfg(feature = "session-lock")]
            WaylandEvent::SessionLock(sl_ev) => {
                fanout_event(
                    sl_ev,
                    &rt.sub_mgr.session_lock_subs,
                    &mut rt.inbox.borrow_mut().messages,
                );
            }
            #[cfg(feature = "output-power")]
            WaylandEvent::OutputPower(op_ev) => {
                fanout_event(
                    op_ev,
                    &rt.sub_mgr.output_power_subs,
                    &mut rt.inbox.borrow_mut().messages,
                );
            }
            #[cfg(feature = "input-method")]
            WaylandEvent::InputMethod(im_ev) => {
                fanout_event(
                    im_ev,
                    &rt.sub_mgr.input_method_subs,
                    &mut rt.inbox.borrow_mut().messages,
                );
            }
            #[cfg(feature = "screencopy")]
            WaylandEvent::ScreencopyReady { request_id, raw } => {
                if rt.pending_screencopy_callbacks.contains_key(&request_id)
                    && !rt
                        .capture_streams
                        .decode_worker
                        .submit_oneshot(request_id, raw)
                    && let Some(cb) = rt.pending_screencopy_callbacks.remove(&request_id)
                {
                    push_message(
                        &rt.inbox,
                        cb(Err(crate::error::WaywiError::surface(
                            "capture decode worker failed to start",
                        ))),
                    );
                }
            }
            #[cfg(feature = "screencopy")]
            WaylandEvent::ScreencopyDone { request_id, result } => {
                if let Some(cb) = rt.pending_screencopy_callbacks.remove(&request_id) {
                    push_message(&rt.inbox, cb(result));
                }
            }
            #[cfg(feature = "screencopy")]
            WaylandEvent::CaptureStreamDmabufSlots {
                stream_id,
                generation,
                slots,
            } => {
                rt.capture_streams.on_dmabuf_slots(
                    stream_id,
                    generation,
                    slots,
                    wl,
                    &rt.qh,
                    &mut rt.core.renderer,
                );
            }
            #[cfg(feature = "screencopy")]
            WaylandEvent::CaptureStreamDmabufReady {
                stream_id,
                slot_id,
                width,
                height,
                transform,
                crop_uv,
                damage,
                presentation_time_ns,
            } => {
                let mut guard = rt.inbox.borrow_mut();
                rt.capture_streams.on_dmabuf_ready(
                    stream_id,
                    slot_id,
                    width,
                    height,
                    transform,
                    crop_uv,
                    damage,
                    presentation_time_ns,
                    wl,
                    &rt.qh,
                    &mut rt.core.renderer,
                    &mut rt.core.assets,
                    &mut rt.core.reconciler,
                    &mut guard.messages,
                );
            }
            #[cfg(feature = "screencopy")]
            WaylandEvent::CaptureStreamShmReady {
                stream_id,
                slot_id,
                frame,
            } => {
                let mut guard = rt.inbox.borrow_mut();
                rt.capture_streams.on_shm_ready(
                    stream_id,
                    slot_id,
                    frame,
                    wl,
                    &rt.qh,
                    &mut rt.core.renderer,
                    &mut rt.core.assets,
                    &mut rt.core.reconciler,
                    &mut guard.messages,
                );
            }
            #[cfg(feature = "screencopy")]
            WaylandEvent::CaptureStreamStopped { stream_id } => {
                let mut guard = rt.inbox.borrow_mut();
                rt.capture_streams.on_stream_stopped(
                    stream_id,
                    &mut rt.core.renderer,
                    &mut rt.core.assets,
                    &mut guard.messages,
                );
            }
            #[cfg(feature = "screencopy")]
            WaylandEvent::CaptureStreamError { stream_id, error } => {
                let mut guard = rt.inbox.borrow_mut();
                rt.capture_streams.on_stream_error(
                    stream_id,
                    error,
                    &mut rt.core.renderer,
                    &mut rt.core.assets,
                    &mut guard.messages,
                );
            }
            #[cfg(feature = "pointer-constraints")]
            WaylandEvent::RelativePointer { key, event } => {
                if let Some(surf) = rt.core.reconciler.surfaces.get(&key)
                    && let Some(ref on_rel) = surf.on_relative_pointer
                    && let Some(msg) = on_rel.call(event)
                {
                    push_message(&rt.inbox, msg);
                }
            }
        }
    }

    #[cfg(feature = "foreign-toplevel")]
    if !rt.sub_mgr.foreign_toplevel_subs.is_empty()
        && let Some(snap) = wl.take_foreign_toplevel_snapshot()
    {
        fanout_event(
            snap,
            &rt.sub_mgr.foreign_toplevel_subs,
            &mut rt.inbox.borrow_mut().messages,
        );
    }

    #[cfg(feature = "ext-workspace")]
    if !rt.sub_mgr.ext_workspace_subs.is_empty()
        && let Some(snap) = wl.take_ext_workspace_snapshot()
    {
        fanout_event(
            snap,
            &rt.sub_mgr.ext_workspace_subs,
            &mut rt.inbox.borrow_mut().messages,
        );
    }

    #[cfg(feature = "accessibility")]
    if rt.last_a11y_focused_surface != wl.focused_keyboard_surface {
        rt.last_a11y_focused_surface = wl.focused_keyboard_surface;
        rt.a11y_bridge.sync(
            &rt.core.reconciler.surfaces,
            &rt.core.reconciler.arena,
            wl.focused_keyboard_surface,
        );
    }
}

#[cfg(feature = "clipboard")]
fn dispatch_clipboard_event<M: Clone + 'static>(
    rt: &LoopRuntime<M>,
    clip_ev: crate::clipboard::ClipboardEvent,
) {
    use crate::clipboard::{ClipboardEvent, ClipboardSensitivePolicy, ClipboardSnapshot};

    let mut guard = rt.inbox.borrow_mut();
    for (filter_sel, policy, map) in &rt.sub_mgr.clipboard_subs {
        match (filter_sel, &clip_ev) {
            (_, ClipboardEvent::Error(_)) => {
                guard.messages.push_back(map.call(clip_ev.clone()));
            }
            (expected, ClipboardEvent::Changed(snap)) => {
                if let Some(sel) = expected
                    && *sel != snap.selection
                {
                    continue;
                }
                if snap.sensitive {
                    match policy {
                        ClipboardSensitivePolicy::Ignore => continue,
                        ClipboardSensitivePolicy::MetadataOnly => {
                            let redacted = ClipboardEvent::Changed(ClipboardSnapshot {
                                selection: snap.selection,
                                mime_types: snap.mime_types.clone(),
                                text: None,
                                bytes: Vec::new(),
                                primary_mime: None,
                                cleared: snap.cleared,
                                sensitive: true,
                                privacy_hint: snap.privacy_hint,
                            });
                            guard.messages.push_back(map.call(redacted));
                        }
                        ClipboardSensitivePolicy::ReadPayload => {
                            guard.messages.push_back(map.call(clip_ev.clone()));
                        }
                    }
                } else {
                    guard.messages.push_back(map.call(clip_ev.clone()));
                }
            }
        }
    }
}
